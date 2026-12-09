//! revaanp-plugin: VST3/CLAP do Revaanp (nih-plug + egui).
//!
//! # Decisões de arquitetura (leia antes de mexer)
//!
//! - **Taxa do motor:** o DSP (`revaanp-dsp`) roda SEMPRE a 44100 Hz
//!   ([`ENGINE_SR`]). O host pode operar em qualquer taxa: este crate
//!   reamostra host->motor e motor->host com interpolação linear e estados
//!   persistentes por canal ([`LinResampler`]). Quando o host já está a
//!   44100 Hz o caminho é direto, sem cópia intermediária.
//! - **Fonte da verdade dos knobs:** os [`RevaanpParams`] nih-plug
//!   (automação + save do host). O áudio lê os params por bloco — ganhos e
//!   mixes via smoother (`next_step`, anti-zipper por bloco), o resto via
//!   `.value()` — e escreve DIRETO no [`Chain`] local (via
//!   [`apply_params_to_dsp`], espelho de `Rig::sync_dsp` com `sr = 44100`).
//!   O `Rig::sync_dsp` da UI continua existindo para consistência interna do
//!   `Rig`, mas o áudio não passa por ele.
//! - **Sincronia params<->UI:** a UI (`revaanp_ui::show`) edita apenas
//!   `Rig.current`. A cada frame o editor compara `current` com um snapshot:
//!   se a UI editou, empurra os campos para os params via `ParamSetter`
//!   (com epsilon para não republicar ruído de ida-e-volta); senão, puxa os
//!   params para o `current` (a UI segue a automação do host).
//! - **Amp/IR (não-automatizáveis):** fonte é o `Rig` (paths) + o estado
//!   persistido [`DawState`]. O áudio carrega do disco quando o path muda e
//!   usa os bytes embutidos quando o arquivo sumiu (project recall). Sem
//!   amp/IR, as etapas viram passthrough (bypass natural) com aviso em
//!   `Rig.status`.
//! - **Estado DAW:** params nih já são persistidos pelo framework; o extra
//!   (paths, labels, bytes do amp, taps da IR, nome do preset) vai num campo
//!   `#[persist]` ([`DawState`], JSON via `PersistentField`). Sem dependência
//!   nova: `std::sync::{Mutex, RwLock}` (o framework implementa
//!   `PersistentField` para ambos).
//! - **Threads/locks:** o áudio usa `try_lock` no `Rig` (nunca bloqueia o
//!   fio de áudio); o `Mutex<Chain>` só é disputado entre áudio e
//!   `initialize`/`reset` (quando o áudio está parado). `reset()` não aloca.

use egui::Context;
use nih_plug::prelude::*;
use nih_plug_egui::{create_egui_editor, EguiState};
use revaanp_dsp::tuner::{Reading, Tuner};
use revaanp_dsp::{Chain, Gen, Model, ENGINE_SR};
use revaanp_dsp::{Flavour as DspFlavour, RoomMode as DspRoomMode, RoomSize as DspRoomSize};
use revaanp_preset::{
    DriveFlavour as PresetFlavour, Preset, ReverbMode as PresetReverbMode,
    RoomSize as PresetRoomSize,
};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};

// ---------------------------------------------------------------------------
// Enums dos params (estáveis p/ automação: ids explícitos)
// ---------------------------------------------------------------------------

/// Tamanho da sala (envio pós-cab).
#[derive(Enum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum RoomSizeParam {
    #[id = "small"]
    #[name = "Small"]
    Small,
    #[id = "medium"]
    #[name = "Medium"]
    Medium,
    #[id = "large"]
    #[name = "Large"]
    Large,
}

impl RoomSizeParam {
    fn to_dsp(self) -> DspRoomSize {
        match self {
            Self::Small => DspRoomSize::Small,
            Self::Medium => DspRoomSize::Medium,
            Self::Large => DspRoomSize::Large,
        }
    }

    fn to_preset(self) -> PresetRoomSize {
        match self {
            Self::Small => PresetRoomSize::Small,
            Self::Medium => PresetRoomSize::Medium,
            Self::Large => PresetRoomSize::Large,
        }
    }

    fn from_preset(v: PresetRoomSize) -> Self {
        match v {
            PresetRoomSize::Small => Self::Small,
            PresetRoomSize::Medium => Self::Medium,
            PresetRoomSize::Large => Self::Large,
        }
    }
}

/// Modo do reverb.
#[derive(Enum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReverbModeParam {
    #[id = "hall"]
    #[name = "Hall"]
    Hall,
    #[id = "plate"]
    #[name = "Plate"]
    Plate,
}

impl ReverbModeParam {
    fn to_dsp(self) -> DspRoomMode {
        match self {
            Self::Hall => DspRoomMode::Hall,
            Self::Plate => DspRoomMode::Plate,
        }
    }

    fn to_preset(self) -> PresetReverbMode {
        match self {
            Self::Hall => PresetReverbMode::Hall,
            Self::Plate => PresetReverbMode::Plate,
        }
    }

    fn from_preset(v: PresetReverbMode) -> Self {
        match v {
            PresetReverbMode::Hall => Self::Hall,
            PresetReverbMode::Plate => Self::Plate,
        }
    }
}

// ---------------------------------------------------------------------------
// Estado extra persistido no projeto DAW (além dos params)
// ---------------------------------------------------------------------------

/// Tudo que o framework NÃO persiste via params: de onde vieram amp/IR
/// (paths + conteúdo para recall sem os arquivos) e metadados do preset.
/// Os valores dos knobs viajam nos params nih (automação + save nativos).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DawState {
    /// Incrementado a cada escrita da UI; o áudio aplica quando muda.
    pub version: u64,
    pub preset_name: String,
    pub favorite: bool,
    pub amp_path: String,
    /// Extensão original (p/ adivinhar a geração de blob cru sem header).
    pub amp_ext: String,
    pub amp_label: String,
    /// Blob amXData/cru p/ recall quando o arquivo sumiu.
    pub amp_bytes: Option<Vec<u8>>,
    pub ir_path: String,
    pub ir_label: String,
    /// Taps @44100 (máx `MAX_IR_TAPS` ≈ 16 KB) p/ recall sem o arquivo.
    pub ir_taps: Vec<f32>,
}

// ---------------------------------------------------------------------------
// Params (automação + save nativo do host)
// ---------------------------------------------------------------------------

/// Enums dos params (automação/save estáveis por `id` explícito).
/// Caráter do drive (`Flavour`).
#[derive(Enum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum DriveFlavourParam {
    #[id = "transparent"]
    #[name = "Transparent"]
    Transparent,
    #[id = "screamer"]
    #[name = "Screamer"]
    Screamer,
}

impl DriveFlavourParam {
    fn to_dsp(self) -> DspFlavour {
        match self {
            Self::Transparent => DspFlavour::Transparent,
            Self::Screamer => DspFlavour::Screamer,
        }
    }

    fn to_preset(self) -> PresetFlavour {
        match self {
            Self::Transparent => PresetFlavour::Transparent,
            Self::Screamer => PresetFlavour::Screamer,
        }
    }

    fn from_preset(v: PresetFlavour) -> Self {
        match v {
            PresetFlavour::Transparent => Self::Transparent,
            PresetFlavour::Screamer => Self::Screamer,
        }
    }
}

/// Todos os parâmetros numéricos/bool do [`Preset`] como params nih.
/// Defaults = preset de fábrica "Clean Direct" (igual ao `Rig::new`).
#[derive(Params)]
pub struct RevaanpParams {
    /// Estado extra (paths, blobs, labels). Persistido pelo framework.
    #[persist = "reva_state"]
    pub daw: RwLock<DawState>,

    #[id = "input_db"]
    pub input_db: FloatParam,
    #[id = "output_db"]
    pub output_db: FloatParam,
    #[id = "gate_thr"]
    pub gate_thr: FloatParam,
    #[id = "stereo"]
    pub stereo: BoolParam,

    #[id = "cab_on"]
    pub cab_on: BoolParam,
    #[id = "cab_level_db"]
    pub cab_level_db: FloatParam,
    #[id = "cab_lowcut"]
    pub cab_lowcut: FloatParam,
    #[id = "cab_highcut"]
    pub cab_highcut: FloatParam,
    #[id = "room_send"]
    pub room_send: FloatParam,
    #[id = "room_size"]
    pub room_size: EnumParam<RoomSizeParam>,

    #[id = "amp_on"]
    pub amp_on: BoolParam,
    #[id = "amp_gain_db"]
    pub amp_gain_db: FloatParam,
    #[id = "amp_level_db"]
    pub amp_level_db: FloatParam,

    #[id = "comp_on"]
    pub comp_on: BoolParam,
    #[id = "comp_amount"]
    pub comp_amount: FloatParam,
    #[id = "comp_level_db"]
    pub comp_level_db: FloatParam,

    #[id = "drive_on"]
    pub drive_on: BoolParam,
    #[id = "drive_gain"]
    pub drive_gain: FloatParam,
    #[id = "drive_tone"]
    pub drive_tone: FloatParam,
    #[id = "drive_volume_db"]
    pub drive_volume_db: FloatParam,
    #[id = "drive_flavour"]
    pub drive_flavour: EnumParam<DriveFlavourParam>,

    #[id = "low_freq"]
    pub low_freq: FloatParam,
    #[id = "low_gain"]
    pub low_gain: FloatParam,
    #[id = "mid_freq"]
    pub mid_freq: FloatParam,
    #[id = "mid_gain"]
    pub mid_gain: FloatParam,
    #[id = "mid_q"]
    pub mid_q: FloatParam,
    #[id = "high_freq"]
    pub high_freq: FloatParam,
    #[id = "high_gain"]
    pub high_gain: FloatParam,

    #[id = "delay_on"]
    pub delay_on: BoolParam,
    #[id = "delay_sync"]
    pub delay_sync: BoolParam,
    #[id = "delay_pingpong"]
    pub delay_pingpong: BoolParam,
    #[id = "delay_time_ms"]
    pub delay_time_ms: FloatParam,
    #[id = "delay_beats"]
    pub delay_beats: FloatParam,
    #[id = "delay_feedback"]
    pub delay_feedback: FloatParam,
    #[id = "delay_mix"]
    pub delay_mix: FloatParam,
    #[id = "delay_tone"]
    pub delay_tone: FloatParam,

    #[id = "reverb_on"]
    pub reverb_on: BoolParam,
    #[id = "reverb_mode"]
    pub reverb_mode: EnumParam<ReverbModeParam>,
    #[id = "reverb_mix"]
    pub reverb_mix: FloatParam,
    #[id = "reverb_predelay"]
    pub reverb_predelay: FloatParam,
    #[id = "reverb_decay"]
    pub reverb_decay: FloatParam,
    #[id = "reverb_lowcut"]
    pub reverb_lowcut: FloatParam,
    #[id = "reverb_highcut"]
    pub reverb_highcut: FloatParam,
}

fn db(name: &'static str, default: f32, min: f32, max: f32) -> FloatParam {
    FloatParam::new(name, default, FloatRange::Linear { min, max })
        .with_smoother(SmoothingStyle::Linear(10.0))
        .with_unit(" dB")
}

fn hz(name: &'static str, default: f32, min: f32, max: f32) -> FloatParam {
    FloatParam::new(name, default, FloatRange::Linear { min, max })
        .with_smoother(SmoothingStyle::Linear(10.0))
        .with_unit(" Hz")
}

fn ratio(name: &'static str, default: f32, max: f32) -> FloatParam {
    FloatParam::new(name, default, FloatRange::Linear { min: 0.0, max })
        .with_smoother(SmoothingStyle::Linear(10.0))
        .with_unit(" %")
}

fn plain(name: &'static str, default: f32, min: f32, max: f32, unit: &'static str) -> FloatParam {
    FloatParam::new(name, default, FloatRange::Linear { min, max })
        .with_smoother(SmoothingStyle::Linear(10.0))
        .with_unit(unit)
}

impl Default for RevaanpParams {
    fn default() -> Self {
        Self {
            daw: RwLock::new(DawState::default()),
            input_db: db("Input", 0.0, -24.0, 24.0),
            output_db: db("Output", 0.0, -24.0, 24.0),
            gate_thr: db("Gate", -70.0, -80.0, 0.0),
            stereo: BoolParam::new("Stereo", true),
            cab_on: BoolParam::new("Cab", false),
            cab_level_db: db("Cab level", 0.0, -24.0, 12.0),
            cab_lowcut: hz("Cab low-cut", 0.0, 0.0, 500.0),
            cab_highcut: hz("Cab high-cut", 20000.0, 2000.0, 20000.0),
            room_send: ratio("Room send", 0.12, 1.0),
            room_size: EnumParam::new("Room size", RoomSizeParam::Small),
            amp_on: BoolParam::new("Amp", true),
            amp_gain_db: db("Amp gain", 0.0, -24.0, 24.0),
            amp_level_db: db("Amp level", 0.0, -24.0, 12.0),
            comp_on: BoolParam::new("Comp", false),
            comp_amount: ratio("C.Amount", 0.35, 1.0),
            comp_level_db: db("C.Level", 0.0, -10.0, 10.0),
            drive_on: BoolParam::new("Drive", false),
            drive_gain: ratio("Dr.Gain", 0.5, 1.0),
            drive_tone: ratio("Dr.Tone", 0.6, 1.0),
            drive_volume_db: db("Dr.Volume", 0.0, -24.0, 12.0),
            drive_flavour: EnumParam::new("Dr.Flavour", DriveFlavourParam::Transparent),
            low_freq: hz("Low freq", 100.0, 40.0, 500.0),
            low_gain: db("Low gain", 0.0, -15.0, 15.0),
            mid_freq: hz("Mid freq", 1000.0, 200.0, 5000.0),
            mid_gain: db("Mid gain", 0.0, -15.0, 15.0),
            mid_q: plain("Mid Q", 0.7, 0.3, 4.0, ""),
            high_freq: hz("High freq", 5000.0, 1500.0, 12000.0),
            high_gain: db("High gain", 0.0, -15.0, 15.0),
            delay_on: BoolParam::new("Delay", false),
            delay_sync: BoolParam::new("D.Sync", false),
            delay_pingpong: BoolParam::new("D.Pingpong", false),
            delay_time_ms: plain("D.Time", 350.0, 1.0, 1500.0, " ms"),
            delay_beats: plain("D.Beats", 0.5, 0.25, 4.0, " b"),
            delay_feedback: ratio("D.FB", 0.25, 0.9),
            delay_mix: ratio("D.Mix", 0.2, 1.0),
            delay_tone: ratio("D.Tone", 0.5, 1.0),
            reverb_on: BoolParam::new("Reverb", true),
            reverb_mode: EnumParam::new("R.Mode", ReverbModeParam::Hall),
            reverb_mix: ratio("R.Mix", 0.25, 1.0),
            reverb_predelay: plain("R.Predelay", 10.0, 0.0, 200.0, " ms"),
            reverb_decay: ratio("R.Decay", 0.4, 0.98),
            reverb_lowcut: hz("R.Low-cut", 0.0, 0.0, 800.0),
            reverb_highcut: hz("R.High-cut", 20000.0, 1000.0, 20000.0),
        }
    }
}

// ---------------------------------------------------------------------------
// Reamostragem host <-> motor (44100)
// ---------------------------------------------------------------------------

/// Reamostra o bloco do host para o motor (44100 Hz) e de volta à taxa do host.
///
/// Uma única linha de tempo: o nº de quadros do motor é ditado pela fase de
/// saída e a entrada é consumida por um anel com fase própria — a mesma
/// matemática do app standalone, estável em qualquer taxa. O esquema anterior
/// (`m = ceil(n*ratio) + 2` com cauda de 8 amostras) acumulava deriva de ~1
/// amostra por bloco e degenerava em ruído fora de 44.1 kHz.
#[derive(Debug, Clone)]
struct RateIo {
    /// `false` = host já a 44100: caminho direto, sem anel nem fases.
    enabled: bool,
    /// Quadros do host por quadro do motor.
    in_step: f64,
    in_phase: f64,
    in_prev: [f32; 2],
    in_cur: [f32; 2],
    /// Última amostra vista (hold quando o anel esvazia).
    last: [f32; 2],
    /// Quadros do motor por quadro do host.
    out_step: f64,
    out_phase: f64,
    out_prev: [f32; 2],
    out_cur: [f32; 2],
    /// Anel de entrada do host (capacidade fixa, sem alocação em regime).
    ring: Vec<[f32; 2]>,
    head: usize,
    len: usize,
    /// Quadros descartados por anel cheio (não deve ocorrer em regime).
    dropped: u64,
    /// Afinador do sinal de entrada (pré-FX), a 44100 Hz como o motor.
    tuner: Tuner,
    /// Estado observado no último bloco de áudio.
    tuner_enabled: bool,
}

impl Default for RateIo {
    fn default() -> Self {
        Self {
            enabled: false,
            in_step: 1.0,
            in_phase: 0.0,
            in_prev: [0.0; 2],
            in_cur: [0.0; 2],
            last: [0.0; 2],
            out_step: 1.0,
            out_phase: 0.0,
            out_prev: [0.0; 2],
            out_cur: [0.0; 2],
            ring: Vec::new(),
            head: 0,
            len: 0,
            dropped: 0,
            tuner: Tuner::new(),
            tuner_enabled: false,
        }
    }
}

impl RateIo {
    /// Configura para a taxa do host; `capacity` = maior bloco do host + folga.
    fn configure(&mut self, host_sr: f64, capacity: usize) {
        self.enabled = (host_sr - ENGINE_SR as f64).abs() >= 0.5;
        self.in_step = host_sr / ENGINE_SR as f64;
        self.out_step = ENGINE_SR as f64 / host_sr;
        // Anel modesto: blocos maiores que ele são processados em fatias
        // (metade do anel por vez, p/ a sobra de um bloco nunca estourar).
        self.ring
            .resize(capacity.clamp(1024, 1 << 16), [0.0; 2]);
        self.reset();
    }

    fn reset(&mut self) {
        self.in_phase = 0.0;
        self.out_phase = 0.0;
        self.in_prev = [0.0; 2];
        self.in_cur = [0.0; 2];
        self.out_prev = [0.0; 2];
        self.out_cur = [0.0; 2];
        self.last = [0.0; 2];
        self.head = 0;
        self.len = 0;
        self.dropped = 0;
        self.tuner.reset();
    }

    /// Habilita/desabilita a análise só na fronteira do bloco de áudio.
    fn set_tuner_enabled(&mut self, enabled: bool, out: &AtomicU64) {
        if self.tuner_enabled != enabled {
            self.tuner.reset();
            self.tuner_enabled = enabled;
            if !enabled {
                out.store(Reading::default().encode(), Ordering::Relaxed);
            }
        }
    }

    /// Alimenta o afinador e publica a leitura (um átomo, sem rasgo).
    fn feed_tuner(&mut self, l: f32, r: f32, out: &AtomicU64) {
        if self.tuner_enabled {
            if let Some(rd) = self.tuner.push(0.5 * (l + r)) {
                out.store(rd.encode(), Ordering::Relaxed);
            }
        }
    }

    fn push(&mut self, l: f32, r: f32) {
        if self.ring.is_empty() {
            return; // nunca em regime (`configure` dimensiona o anel).
        }
        if self.len == self.ring.len() {
            // Anel cheio: descarta o mais antigo (não deve acontecer em regime).
            self.head = (self.head + 1) % self.ring.len();
            self.len -= 1;
            self.dropped += 1;
        }
        let idx = (self.head + self.len) % self.ring.len();
        self.ring[idx] = [l, r];
        self.len += 1;
    }

    fn pop(&mut self) -> Option<[f32; 2]> {
        if self.len == 0 {
            return None;
        }
        let v = self.ring[self.head];
        self.head = (self.head + 1) % self.ring.len();
        self.len -= 1;
        Some(v)
    }

    /// Um quadro do motor: consome o anel de entrada conforme a fase e processa.
    fn engine_frame(&mut self, dsp: &mut Chain, out: &AtomicU64) -> [f32; 2] {
        self.in_phase += self.in_step;
        while self.in_phase >= 1.0 {
            self.in_prev = self.in_cur;
            match self.pop() {
                Some(v) => {
                    self.in_cur = v;
                    self.last = v;
                }
                None => self.in_cur = self.last,
            }
            self.in_phase -= 1.0;
        }
        let t = self.in_phase as f32;
        let l = self.in_prev[0] + (self.in_cur[0] - self.in_prev[0]) * t;
        let r = self.in_prev[1] + (self.in_cur[1] - self.in_prev[1]) * t;
        // Afinador ouve a entrada pré-FX (a guitarra, não o amp distorcido).
        self.feed_tuner(l, r, out);
        let (a, b) = dsp.process(l, r);
        [a, b]
    }

    /// Processa o bloco do host in-place: empurra a entrada, gera quadros do
    /// motor sob demanda e escreve a saída reamostrada em `chans`. Fatia o
    /// bloco no tamanho do anel (um host pode mandar mais do que anunciou).
    fn process(&mut self, dsp: &mut Chain, chans: &mut [&mut [f32]], out: &AtomicU64) {
        let n = chans.iter().map(|c| c.len()).min().unwrap_or(0);
        if n == 0 || self.ring.is_empty() {
            return;
        }
        let mono = chans.len() == 1;
        let chunk = (self.ring.len() / 2).max(1);
        let mut off = 0;
        while off < n {
            let cn = (n - off).min(chunk);
            for i in off..off + cn {
                if mono {
                    let s = chans[0][i];
                    self.push(s, s);
                } else {
                    self.push(chans[0][i], chans[1][i]);
                }
            }
            for i in off..off + cn {
                self.out_phase += self.out_step;
                while self.out_phase >= 1.0 {
                    self.out_prev = self.out_cur;
                    self.out_cur = self.engine_frame(dsp, out);
                    self.out_phase -= 1.0;
                }
                let t = self.out_phase as f32;
                let l = self.out_prev[0] + (self.out_cur[0] - self.out_prev[0]) * t;
                let r = self.out_prev[1] + (self.out_cur[1] - self.out_prev[1]) * t;
                if mono {
                    chans[0][i] = 0.5 * (l + r);
                } else {
                    chans[0][i] = l;
                    chans[1][i] = r;
                }
            }
            off += cn;
        }
    }
}

// ---------------------------------------------------------------------------
// Plugin
// ---------------------------------------------------------------------------

/// Valores dos params amostrados para um bloco.
struct BlockVals {
    input_db: f32,
    output_db: f32,
    gate_thr: f32,
    stereo: bool,
    cab_on: bool,
    cab_level_db: f32,
    cab_lowcut: f32,
    cab_highcut: f32,
    room_send: f32,
    room_size: DspRoomSize,
    amp_on: bool,
    amp_gain_db: f32,
    amp_level_db: f32,
    comp_on: bool,
    comp_amount: f32,
    comp_level_db: f32,
    drive_on: bool,
    drive_gain: f32,
    drive_tone: f32,
    drive_volume_db: f32,
    drive_flavour: DspFlavour,
    low_freq: f32,
    low_gain: f32,
    mid_freq: f32,
    mid_gain: f32,
    mid_q: f32,
    high_freq: f32,
    high_gain: f32,
    delay_on: bool,
    delay_sync: bool,
    delay_pingpong: bool,
    delay_time_ms: f32,
    delay_beats: f32,
    delay_feedback: f32,
    delay_mix: f32,
    delay_tone: f32,
    reverb_on: bool,
    reverb_mode: DspRoomMode,
    reverb_mix: f32,
    reverb_predelay: f32,
    reverb_decay: f32,
    reverb_lowcut: f32,
    reverb_highcut: f32,
}

pub struct Revaanp {
    params: Arc<RevaanpParams>,
    /// Cadeia de áudio (só o fio de áudio tranca em regime; `initialize`
    /// também tranca, com o áudio parado).
    dsp: Mutex<Chain>,
    /// `Rig` vivo compartilhado com o editor (amp/IR, preset, undo).
    rig: Arc<Mutex<revaanp_ui::Rig>>,
    editor_state: Arc<EguiState>,
    host_sr: f32,
    /// Reamostragem host <-> motor (anel + fases). `enabled=false` a 44100.
    io: RateIo,
    /// Leitura do afinador (entrada pré-FX) publicada p/ o editor num átomo;
    /// o áudio escreve, a UI lê — sem lock e sem tocar nos params.
    tuner: Arc<AtomicU64>,
    /// Controle independente dos params/presets; desligado por padrão.
    tuner_enabled: Arc<AtomicBool>,
    /// Paths para os quais o DSP já está atualizado.
    amp_key: String,
    ir_key: String,
    /// Versões do [`DawState`] já aplicadas (DSP e Rig, separados para o
    /// Rig nunca forçar recarga do DSP quando o `try_lock` falha).
    dsp_version: u64,
    rig_version: u64,
}

impl Default for Revaanp {
    fn default() -> Self {
        Self {
            params: Arc::new(RevaanpParams::default()),
            dsp: Mutex::new(Chain::new()),
            rig: Arc::new(Mutex::new(revaanp_ui::Rig::new())),
            editor_state: EguiState::from_size(1000, 700),
            host_sr: ENGINE_SR,
            io: RateIo::default(),
            tuner: Arc::new(AtomicU64::new(0)),
            tuner_enabled: Arc::new(AtomicBool::new(false)),
            amp_key: String::new(),
            ir_key: String::new(),
            dsp_version: 0,
            rig_version: 0,
        }
    }
}

/// Adivinha a geração de um blob cru (sem header) pela extensão,
/// mesma regra do `Rig::load_amp`.
fn guess_gen(ext: &str) -> Gen {
    let e = ext.to_ascii_lowercase();
    if e.ends_with("am3") || e.ends_with("am3data") {
        Gen::Am3
    } else if e.ends_with("am4") || e.ends_with("am4data") {
        Gen::Am4
    } else if e.ends_with("am5") || e.ends_with("am5data") {
        Gen::Am5
    } else {
        Gen::Am2
    }
}

fn ext_of(path: &str) -> String {
    std::path::Path::new(path)
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_string()
}

/// Decodifica bytes de amp (amXData com header, ou cru com chute de geração)
/// e assenta os estados com 1500 amostras de silêncio (igual ao Rig).
fn model_from_bytes(bytes: &[u8], ext: &str) -> Option<Model> {
    let mut m = Model::load_amxdata(bytes)
        .or_else(|_| Model::load_raw(bytes, guess_gen(ext)))
        .ok()?;
    for _ in 0..1500 {
        m.process(0.0);
    }
    Some(m)
}

fn set_amp(dsp: &mut Chain, model: Option<Model>) {
    for lane in dsp.lanes.iter_mut() {
        lane.amp = model.clone();
    }
}

fn set_ir(dsp: &mut Chain, taps: &[f32]) {
    // `Ir::set` aplica o teto de taps e o corte da cauda silenciosa.
    for lane in dsp.lanes.iter_mut() {
        lane.ir.set(taps);
    }
}

/// Lê os params para um bloco: ganhos/mixes via smoother (rampa por bloco,
/// sem zipper), o resto direto. O smoother é alimentado pelo framework
/// (`update_smoother`, na taxa do host — diferença <1% p/ o motor, inaudível).
fn sample_params(p: &RevaanpParams, block_len: u32) -> BlockVals {
    let n = block_len.max(1);
    BlockVals {
        input_db: p.input_db.smoothed.next_step(n),
        output_db: p.output_db.smoothed.next_step(n),
        gate_thr: p.gate_thr.smoothed.next_step(n),
        stereo: p.stereo.value(),
        cab_on: p.cab_on.value(),
        cab_level_db: p.cab_level_db.smoothed.next_step(n),
        cab_lowcut: p.cab_lowcut.value(),
        cab_highcut: p.cab_highcut.value(),
        room_send: p.room_send.smoothed.next_step(n),
        room_size: p.room_size.value().to_dsp(),
        amp_on: p.amp_on.value(),
        amp_gain_db: p.amp_gain_db.smoothed.next_step(n),
        amp_level_db: p.amp_level_db.smoothed.next_step(n),
        comp_on: p.comp_on.value(),
        comp_amount: p.comp_amount.smoothed.next_step(n),
        comp_level_db: p.comp_level_db.smoothed.next_step(n),
        drive_on: p.drive_on.value(),
        drive_gain: p.drive_gain.smoothed.next_step(n),
        drive_tone: p.drive_tone.value(),
        drive_volume_db: p.drive_volume_db.smoothed.next_step(n),
        drive_flavour: p.drive_flavour.value().to_dsp(),
        low_freq: p.low_freq.value(),
        low_gain: p.low_gain.smoothed.next_step(n),
        mid_freq: p.mid_freq.value(),
        mid_gain: p.mid_gain.smoothed.next_step(n),
        mid_q: p.mid_q.value(),
        high_freq: p.high_freq.value(),
        high_gain: p.high_gain.smoothed.next_step(n),
        delay_on: p.delay_on.value(),
        delay_sync: p.delay_sync.value(),
        delay_pingpong: p.delay_pingpong.value(),
        delay_time_ms: p.delay_time_ms.value(),
        delay_beats: p.delay_beats.value(),
        delay_feedback: p.delay_feedback.smoothed.next_step(n),
        delay_mix: p.delay_mix.smoothed.next_step(n),
        delay_tone: p.delay_tone.value(),
        reverb_on: p.reverb_on.value(),
        reverb_mode: p.reverb_mode.value().to_dsp(),
        reverb_mix: p.reverb_mix.smoothed.next_step(n),
        reverb_predelay: p.reverb_predelay.value(),
        reverb_decay: p.reverb_decay.smoothed.next_step(n),
        reverb_lowcut: p.reverb_lowcut.value(),
        reverb_highcut: p.reverb_highcut.value(),
    }
}

/// Espelho de `Rig::sync_dsp` com `sr = ENGINE_SR` (não reutiliza o método
/// do `Rig` para não alterar o crate `ui`; a cópia é intencional).
/// Sem alocação em regime: só recomputa coeficientes; `set_size`/`reset`
/// (que realocam) só rodam quando o valor realmente mudou.
fn apply_params_to_dsp(dsp: &mut Chain, s: &BlockVals) {
    dsp.util.input_db = s.input_db;
    dsp.util.output_db = s.output_db;
    dsp.util.gate_thr = s.gate_thr;
    dsp.util.stereo = s.stereo;
    dsp.cab.on = s.cab_on;
    dsp.cab.level_db = s.cab_level_db;
    dsp.cab.lowcut = s.cab_lowcut;
    dsp.cab.highcut = s.cab_highcut;
    dsp.cab.room_send = s.room_send;
    dsp.cab.room_size = s.room_size;
    for lane in dsp.lanes.iter_mut() {
        lane.amp_on = s.amp_on;
        lane.amp_gain_db = s.amp_gain_db;
        lane.amp_level_db = s.amp_level_db;
        lane.comp.on = s.comp_on;
        lane.comp.amount = s.comp_amount;
        lane.comp.level_db = s.comp_level_db;
        lane.drive.on = s.drive_on;
        lane.drive.gain = s.drive_gain;
        lane.drive.volume_db = s.drive_volume_db;
        lane.drive.flavour = s.drive_flavour;
        lane.drive.set_tone(s.drive_tone);
        lane.eq.low_freq = s.low_freq;
        lane.eq.low_gain = s.low_gain;
        lane.eq.mid_freq = s.mid_freq;
        lane.eq.mid_gain = s.mid_gain;
        lane.eq.mid_q = s.mid_q;
        lane.eq.high_freq = s.high_freq;
        lane.eq.high_gain = s.high_gain;
        lane.eq.update(ENGINE_SR);
        lane.ir_level = 1.0;
        lane.update_cab_filters(s.cab_lowcut, s.cab_highcut, ENGINE_SR);
        lane.room.send = s.room_send;
        if lane.room.size != s.room_size {
            lane.room.set_size(s.room_size);
        }
        lane.gate.threshold_db = s.gate_thr;
    }
    // Ambiência: única e estéreo, fora das vias.
    let amb = &mut dsp.amb;
    amb.delay.on = s.delay_on;
    amb.delay.sync = s.delay_sync;
    amb.delay.pingpong = s.delay_pingpong;
    amb.delay.time_ms = s.delay_time_ms;
    amb.delay.beats = s.delay_beats;
    amb.delay.feedback = s.delay_feedback;
    amb.delay.mix = s.delay_mix;
    amb.delay.set_tone(s.delay_tone);
    if amb.reverb.mode != s.reverb_mode {
        amb.reverb.mode = s.reverb_mode;
        amb.reverb.reset();
    }
    amb.reverb.on = s.reverb_on;
    amb.reverb.mix = s.reverb_mix;
    amb.reverb.predelay_ms = s.reverb_predelay;
    amb.reverb.decay = s.reverb_decay;
    amb.reverb.lowcut = s.reverb_lowcut;
    amb.reverb.highcut = s.reverb_highcut;
    amb.reverb.update_filters();
}

impl Revaanp {
    /// Tenta carregar o amp a partir do disco (preferido) ou dos bytes
    /// embutidos no estado DAW. `None` = bypass.
    fn load_amp_source(path: &str, bytes: &Option<Vec<u8>>, ext: &str) -> Option<Model> {
        if !path.is_empty() {
            if let Ok(disk) = std::fs::read(path) {
                if let Some(m) = model_from_bytes(&disk, ext) {
                    return Some(m);
                }
            }
        }
        bytes.as_ref().and_then(|b| model_from_bytes(b, ext))
    }

    /// Tenta carregar a IR a partir do disco (preferido) ou dos taps
    /// embutidos. Vazio = bypass.
    fn load_ir_source(path: &str, embedded: &[f32]) -> Vec<f32> {
        if !path.is_empty() {
            if let Ok(taps) = revaanp_ui::wav_ir_44100(path) {
                return taps;
            }
        }
        embedded.to_vec()
    }

    /// Aplica um snapshot do [`DawState`] no DSP (amp/IR). Também espelha no
    /// `Rig.dsp` quando o lock está livre, para o Rig seguir consistente.
    fn apply_persisted_to_dsp(&mut self, snap: &DawState, rig_labels: Option<(String, String)>) {
        let amp = Self::load_amp_source(&snap.amp_path, &snap.amp_bytes, &snap.amp_ext);
        let ir = Self::load_ir_source(&snap.ir_path, &snap.ir_taps);
        if let Ok(mut dsp) = self.dsp.lock() {
            set_amp(&mut dsp, amp.clone());
            set_ir(&mut dsp, &ir);
        }
        // Status p/ a UI: só informa falta/falha, nunca sobrescreve "ok".
        let amp_wanted = !snap.amp_path.is_empty() || snap.amp_bytes.is_some();
        let ir_wanted = !snap.ir_path.is_empty() || !snap.ir_taps.is_empty();
        let status = if !amp_wanted {
            Some("sem amp: bypass — carregue um .amX na UI".to_string())
        } else if amp.is_none() {
            Some("amp ausente/ilegível: bypass".to_string())
        } else if !ir_wanted {
            Some("sem IR: cab em bypass — carregue um WAV na UI".to_string())
        } else if ir.is_empty() {
            Some("IR ausente/ilegível: bypass".to_string())
        } else {
            None
        };
        if let Ok(mut rig) = self.rig.try_lock() {
            set_amp(&mut rig.dsp, amp);
            set_ir(&mut rig.dsp, &ir);
            if let Some((amp_label, ir_label)) = rig_labels {
                if !amp_label.is_empty() {
                    rig.amp_label = amp_label;
                }
                if !ir_label.is_empty() {
                    rig.ir_label = ir_label;
                }
            }
            if let Some(s) = status {
                rig.status = s;
            }
        }
        self.amp_key = snap.amp_path.clone();
        self.ir_key = snap.ir_path.clone();
    }

    /// Sincroniza labels/metadados do [`DawState`] no `Rig` (só quando a
    /// versão mudou; sem alocação em regime). Retorna `true` se aplicou.
    fn sync_rig_from_daw(&mut self, ver: u64) -> bool {
        if ver == self.rig_version {
            return true;
        }
        let Ok(daw) = self.params.daw.read() else {
            return false;
        };
        if daw.version != ver {
            return false;
        }
        let Ok(mut rig) = self.rig.try_lock() else {
            return false;
        };
        if rig.current.name != daw.preset_name {
            rig.current.name = daw.preset_name.clone();
        }
        rig.current.favorite = daw.favorite;
        if rig.current.amp_path != daw.amp_path {
            rig.current.amp_path = daw.amp_path.clone();
        }
        if rig.current.ir_path != daw.ir_path {
            rig.current.ir_path = daw.ir_path.clone();
        }
        if !daw.amp_label.is_empty() && rig.amp_label != daw.amp_label {
            rig.amp_label = daw.amp_label.clone();
        }
        if !daw.ir_label.is_empty() && rig.ir_label != daw.ir_label {
            rig.ir_label = daw.ir_label.clone();
        }
        self.rig_version = ver;
        true
    }

    /// Garante que amp/IR do DSP acompanham UI + estado DAW.
    ///
    /// - Versão do `DawState` mudou (project load, edição com paths
    ///   persistidos): aplica do snapshot (disco preferido, bytes embutidos
    ///   como fallback). Só recarrega o DSP quando a versão muda.
    /// - Mesma versão mas paths do `Rig` diferentes das chaves (janela entre
    ///   a UI trocar o arquivo e o editor persistir): carrega do disco via
    ///   `Rig::load_amp/load_ir` (reusa labels/status) e espelha no DSP; se o
    ///   disco falhar, tenta os bytes embutidos, senão bypass + status.
    fn maybe_apply_state(&mut self) {
        let ver = match self.params.daw.read() {
            Ok(d) => d.version,
            Err(_) => return,
        };
        if ver != self.dsp_version {
            let snap = match self.params.daw.read() {
                Ok(d) => d.clone(),
                Err(_) => return,
            };
            let labels = (!snap.amp_label.is_empty() || !snap.ir_label.is_empty())
                .then(|| (snap.amp_label.clone(), snap.ir_label.clone()));
            self.apply_persisted_to_dsp(&snap, labels);
            self.dsp_version = ver;
            self.sync_rig_from_daw(ver);
            return;
        }
        if ver != self.rig_version {
            self.sync_rig_from_daw(ver);
        }
        let need = match self.rig.try_lock() {
            Ok(rig) => rig.current.amp_path != self.amp_key || rig.current.ir_path != self.ir_key,
            Err(_) => false,
        };
        if !need {
            return;
        }
        let Ok(mut rig) = self.rig.try_lock() else {
            return;
        };
        let amp_path = rig.current.amp_path.clone();
        let ir_path = rig.current.ir_path.clone();
        if amp_path != self.amp_key {
            if amp_path.is_empty() {
                // UI limpou (preset sem amp): bypass imediato, sem som preso.
                if let Ok(mut dsp) = self.dsp.lock() {
                    set_amp(&mut dsp, None);
                }
                set_amp(&mut rig.dsp, None);
                rig.amp_label = "(nenhum)".into();
            } else if rig.load_amp(&amp_path) {
                let model = rig.dsp.lanes[0].amp.clone();
                if let Ok(mut dsp) = self.dsp.lock() {
                    set_amp(&mut dsp, model);
                }
            } else {
                // Disco falhou: tenta bytes embutidos, senão bypass + status.
                let fb = match self.params.daw.read() {
                    Ok(d) => d.amp_bytes.clone(),
                    Err(_) => None,
                };
                let ext = ext_of(&amp_path);
                let model = fb.as_ref().and_then(|b| model_from_bytes(b, &ext));
                if model.is_some() {
                    rig.status = "amp embutido (arquivo ausente)".into();
                } else {
                    rig.status = format!("amp ausente: bypass ({})", amp_path);
                }
                let m2 = model.clone();
                if let Ok(mut dsp) = self.dsp.lock() {
                    set_amp(&mut dsp, model);
                }
                set_amp(&mut rig.dsp, m2);
            }
            self.amp_key = amp_path;
        }
        if ir_path != self.ir_key {
            if ir_path.is_empty() {
                if let Ok(mut dsp) = self.dsp.lock() {
                    set_ir(&mut dsp, &[]);
                }
                set_ir(&mut rig.dsp, &[]);
                rig.ir_label = "(nenhum)".into();
            } else if rig.load_ir(&ir_path) {
                if let Ok(taps) = revaanp_ui::wav_ir_44100(&ir_path) {
                    if let Ok(mut dsp) = self.dsp.lock() {
                        set_ir(&mut dsp, &taps);
                    }
                }
            } else {
                let fb = match self.params.daw.read() {
                    Ok(d) => d.ir_taps.clone(),
                    Err(_) => Vec::new(),
                };
                if fb.is_empty() {
                    rig.status = format!("IR ausente: bypass ({})", ir_path);
                } else {
                    rig.status = "IR embutida (arquivo ausente)".into();
                }
                if let Ok(mut dsp) = self.dsp.lock() {
                    set_ir(&mut dsp, &fb);
                }
                set_ir(&mut rig.dsp, &fb);
            }
            self.ir_key = ir_path;
        }
    }
}

impl Plugin for Revaanp {
    const NAME: &'static str = "Revaanp";
    const VENDOR: &'static str = "Revaanp";
    const URL: &'static str = "";
    const EMAIL: &'static str = "";
    const VERSION: &'static str = "0.1.0";

    const AUDIO_IO_LAYOUTS: &'static [AudioIOLayout] = &[
        AudioIOLayout {
            main_input_channels: NonZeroU32::new(2),
            main_output_channels: NonZeroU32::new(2),
            aux_input_ports: &[],
            aux_output_ports: &[],
            names: PortNames::const_default(),
        },
        AudioIOLayout {
            main_input_channels: NonZeroU32::new(1),
            main_output_channels: NonZeroU32::new(1),
            ..AudioIOLayout::const_default()
        },
    ];

    const MIDI_INPUT: MidiConfig = MidiConfig::None;
    const SAMPLE_ACCURATE_AUTOMATION: bool = false;

    type SysExMessage = ();
    type BackgroundTask = ();

    fn params(&self) -> Arc<dyn Params> {
        self.params.clone()
    }

    fn initialize(
        &mut self,
        _audio_io_layout: &AudioIOLayout,
        buffer_config: &BufferConfig,
        _context: &mut impl InitContext<Self>,
    ) -> bool {
        let sr = buffer_config.sample_rate;
        if !sr.is_finite() || sr <= 0.0 {
            return false;
        }
        self.host_sr = sr;
        // Anel + fases dimensionados aqui; em `process` não há alocação.
        let max_n = buffer_config.max_buffer_size.max(1) as usize;
        self.io.configure(sr as f64, max_n + 16);
        // O DSP de áudio filtra na taxa do MOTOR (nunca na do host).
        if let Ok(mut dsp) = self.dsp.lock() {
            dsp.set_sr(ENGINE_SR);
        }
        // O Rig acompanha a taxa do host (consistência da UI; inaudível).
        if let Ok(mut rig) = self.rig.try_lock() {
            rig.set_sr(sr);
        }
        // Project load: o estado já foi restaurado neste ponto (garantia do
        // framework); aplica amp/IR vindos do DawState.
        self.maybe_apply_state();
        if let Ok(rig) = self.rig.try_lock() {
            let no_amp = rig.current.amp_path.is_empty() && rig.dsp.lanes[0].amp.is_none();
            if no_amp && rig.status.is_empty() {
                drop(rig);
                if let Ok(mut rig) = self.rig.try_lock() {
                    rig.status = "sem amp/IR: bypass — carregue arquivos na UI".into();
                }
            }
        }
        true
    }

    fn reset(&mut self) {
        if let Ok(mut dsp) = self.dsp.lock() {
            dsp.reset();
        }
        self.io.reset();
        self.tuner
            .store(Reading::default().encode(), Ordering::Relaxed);
    }

    fn process(
        &mut self,
        buffer: &mut Buffer,
        _aux: &mut AuxiliaryBuffers,
        context: &mut impl ProcessContext<Self>,
    ) -> ProcessStatus {
        let n = buffer.samples();
        if n == 0 {
            return ProcessStatus::Normal;
        }
        if buffer.channels() == 0 {
            return ProcessStatus::Normal;
        }

        self.maybe_apply_state();
        self.io.set_tuner_enabled(
            self.tuner_enabled.load(Ordering::Relaxed),
            &self.tuner,
        );

        let vals = sample_params(&self.params, n as u32);
        let mut dsp = match self.dsp.lock() {
            Ok(g) => g,
            Err(_) => return ProcessStatus::Error("dsp lock poisoned"),
        };
        apply_params_to_dsp(&mut dsp, &vals);
        // Tempo do host (sync usa BPM; livre usa tap).
        if vals.delay_sync {
            if let Some(t) = context.transport().tempo {
                dsp.amb.delay.set_bpm(t as f32);
            }
        }

        if !self.io.enabled {
            // Host já a 44100: caminho direto, sem cópia intermediária.
            let chans = buffer.as_slice();
            if chans.len() == 1 {
                let ch = &mut chans[0];
                for s in ch.iter_mut() {
                    self.io.feed_tuner(*s, *s, &self.tuner);
                    *s = dsp.process(*s, *s).0;
                }
            } else {
                let (left, right) = chans.split_at_mut(1);
                let (l, r) = (&mut left[0], &mut right[0]);
                for i in 0..n {
                    self.io.feed_tuner(l[i], r[i], &self.tuner);
                    let (a, b) = dsp.process(l[i], r[i]);
                    l[i] = a;
                    r[i] = b;
                }
            }
            return ProcessStatus::Normal;
        }

        // Reamostragem host<->motor (44100) por streaming: uma única linha de
        // tempo, sem pressuposto de alinhamento por bloco (ver `RateIo`).
        let chans = buffer.as_slice();
        self.io.process(&mut dsp, chans, &self.tuner);
        ProcessStatus::Normal
    }

    fn editor(&mut self, _async_executor: AsyncExecutor<Self>) -> Option<Box<dyn Editor>> {
        let params = self.params.clone();
        let rig = self.rig.clone();
        let tuner = self.tuner.clone();
        let tuner_enabled = self.tuner_enabled.clone();
        // O `Rig` nasce com os defaults; o host restaura o projeto antes de
        // abrir o editor. Alinha os metadados (amp/IR/preset) com o `DawState`
        // restaurado JÁ aqui: sem isso a UI publica os defaults por cima do
        // projeto e o próximo save perde amp/IR/preset.
        let state = match rig.lock() {
            Ok(mut r) => EditorSync::open(&params, &mut r),
            Err(_) => EditorSync::new(),
        };
        create_egui_editor(
            self.editor_state.clone(),
            state,
            move |ctx: &Context, _state: &mut EditorSync| {
                // Mesma pele do standalone (paleta, Plex, espaçamento).
                revaanp_ui::style::install(ctx);
            },
            move |ctx: &Context, setter: &ParamSetter, state: &mut EditorSync| {
                let Ok(mut rig) = rig.lock() else {
                    return;
                };
                // O host pode restaurar/trocar o estado com o editor já aberto
                // (load do projeto, recall de preset, duplicar track). Alinha
                // metadados E knobs antes de desenhar.
                state.before_ui(&params, &mut rig);
                // Afinador: leitura publicada pelo áudio (fora dos params).
                rig.tuner = if rig.tuner_enabled {
                    Reading::decode(tuner.load(Ordering::Relaxed))
                } else {
                    Reading::default()
                };
                revaanp_ui::show(ctx, &mut rig);
                tuner_enabled.store(rig.tuner_enabled, Ordering::Relaxed);
                if state.knobs_from_ui(&rig) {
                    push_to_params(&params, setter, &rig.current);
                } else {
                    pull_to_current(&params, &mut rig.current);
                }
                state.after_ui(&params, &mut rig);
            },
        )
    }
}

/// Estado do editor (vive na thread da UI): snapshot do `Rig` p/ detectar
/// edição da UI e último estado de metadados espelhado do [`DawState`].
struct EditorSync {
    last: Preset,
    daw_paths: (String, String),
    daw_meta: (String, bool),
    /// Versão do [`DawState`] já espelhada no `Rig` (`None` = nunca).
    daw_version: Option<u64>,
}

impl EditorSync {
    fn new() -> Self {
        Self {
            last: Preset::default(),
            daw_paths: (String::new(), String::new()),
            daw_meta: (String::new(), false),
            daw_version: None,
        }
    }

    /// Abertura do editor: alinha com o projeto restaurado e tira o snapshot.
    fn open(params: &RevaanpParams, rig: &mut revaanp_ui::Rig) -> Self {
        let mut s = Self::new();
        s.before_ui(params, rig);
        s
    }

    /// Antes de desenhar: alinha o `Rig` com o projeto restaurado pelo host.
    /// Quando o host (re)carrega um estado, os params mandam nos knobs — puxa
    /// na hora, para o quadro não publicar os valores velhos da UI por cima do
    /// que ele acabou de restaurar (era o que zerava os knobs da track
    /// duplicada no Reaper, mantendo amp/IR no estado persistido).
    fn before_ui(&mut self, params: &RevaanpParams, rig: &mut revaanp_ui::Rig) {
        if self.align_meta(params, rig) {
            pull_to_current(params, &mut rig.current);
        }
        self.last = rig.current.clone();
    }

    /// Depois de desenhar: snapshot p/ o quadro seguinte e metadados do
    /// projeto (nome/favorito/paths do amp e da IR) quando mudam.
    fn after_ui(&mut self, params: &RevaanpParams, rig: &mut revaanp_ui::Rig) {
        self.last = rig.current.clone();
        self.persist_meta(params, rig);
    }

    /// A UI mexeu em algum knob desde o quadro anterior? Só conta o que viaja
    /// em params; metadado é tratado por `persist_meta` (e o host manda nele).
    fn knobs_from_ui(&self, rig: &revaanp_ui::Rig) -> bool {
        !rig.current.same_knobs(&self.last)
    }

    /// Metadados do [`DawState`] -> `Rig` (project load ou recall do host).
    /// Só age quando a versão muda, para não desfazer edição da própria UI.
    /// Devolve `true` quando alinhou (o host restaurou um estado novo).
    fn align_meta(&mut self, params: &RevaanpParams, rig: &mut revaanp_ui::Rig) -> bool {
        let Ok(daw) = params.daw.read() else {
            return false;
        };
        if self.daw_version == Some(daw.version) {
            return false;
        }
        // Nome/labels vazios não apagam o que a UI mostra (projeto novo).
        if !daw.preset_name.is_empty() && rig.current.name != daw.preset_name {
            rig.current.name = daw.preset_name.clone();
        }
        rig.current.favorite = daw.favorite;
        if rig.current.amp_path != daw.amp_path {
            rig.current.amp_path = daw.amp_path.clone();
        }
        if rig.current.ir_path != daw.ir_path {
            rig.current.ir_path = daw.ir_path.clone();
        }
        if !daw.amp_label.is_empty() && rig.amp_label != daw.amp_label {
            rig.amp_label = daw.amp_label.clone();
        }
        if !daw.ir_label.is_empty() && rig.ir_label != daw.ir_label {
            rig.ir_label = daw.ir_label.clone();
        }
        // Snapshot = o que a UI já reflete: só edição real persiste depois.
        self.daw_paths = (rig.current.amp_path.clone(), rig.current.ir_path.clone());
        self.daw_meta = (rig.current.name.clone(), rig.current.favorite);
        self.daw_version = Some(daw.version);
        true
    }

    /// `Rig` -> [`DawState`] quando nome/paths/favorito mudam. Versiona por
    /// evento discreto (nunca por slider); o áudio aplica quando a versão muda.
    fn persist_meta(&mut self, params: &RevaanpParams, rig: &mut revaanp_ui::Rig) {
        let cur = &rig.current;
        if cur.amp_path == self.daw_paths.0
            && cur.ir_path == self.daw_paths.1
            && cur.name == self.daw_meta.0
            && cur.favorite == self.daw_meta.1
        {
            return;
        }
        // Blob (amXData/cru) e taps p/ recall quando os arquivos sumirem.
        let amp_bytes = if cur.amp_path.is_empty() {
            None
        } else {
            std::fs::read(&cur.amp_path).ok()
        };
        let ir_taps = if cur.ir_path.is_empty() {
            Vec::new()
        } else {
            revaanp_ui::wav_ir_44100(&cur.ir_path).unwrap_or_default()
        };
        if let Ok(mut d) = params.daw.write() {
            d.version = d.version.wrapping_add(1);
            d.preset_name = cur.name.clone();
            d.favorite = cur.favorite;
            d.amp_path = cur.amp_path.clone();
            d.amp_ext = ext_of(&cur.amp_path);
            d.amp_label = rig.amp_label.clone();
            d.amp_bytes = amp_bytes;
            d.ir_path = cur.ir_path.clone();
            d.ir_label = rig.ir_label.clone();
            d.ir_taps = ir_taps;
            self.daw_version = Some(d.version);
        }
        self.daw_paths = (cur.amp_path.clone(), cur.ir_path.clone());
        self.daw_meta = (cur.name.clone(), cur.favorite);
    }
}

/// Igualdade com tolerância (evita republicar ruído de ida-e-volta
/// param->normalizado->param a cada frame, o que marcaria o projeto como
/// "sujo" sem parar e impediria a UI de seguir a automação do host).
fn feq(a: f32, b: f32) -> bool {
    (a - b).abs() <= 1e-4 * a.abs().max(b.abs()).max(1.0)
}

/// UI -> params (só campos que mudaram de verdade).
fn push_to_params(p: &RevaanpParams, setter: &ParamSetter, cur: &Preset) {
    macro_rules! f {
        ($param:expr, $v:expr) => {
            if !feq($param.value(), $v) {
                setter.set_parameter($param, $v);
            }
        };
    }
    macro_rules! b {
        ($param:expr, $v:expr) => {
            if $param.value() != $v {
                setter.set_parameter($param, $v);
            }
        };
    }
    f!(&p.input_db, cur.input_db);
    f!(&p.output_db, cur.output_db);
    f!(&p.gate_thr, cur.gate_thr);
    b!(&p.stereo, cur.stereo);
    b!(&p.amp_on, cur.amp_on);
    b!(&p.cab_on, cur.cab_on);
    f!(&p.cab_level_db, cur.cab_level_db);
    f!(&p.cab_lowcut, cur.cab_lowcut);
    f!(&p.cab_highcut, cur.cab_highcut);
    f!(&p.room_send, cur.room_send);
    if p.room_size.value() != RoomSizeParam::from_preset(cur.room_size) {
        setter.set_parameter(&p.room_size, RoomSizeParam::from_preset(cur.room_size));
    }
    f!(&p.amp_gain_db, cur.amp_gain_db);
    f!(&p.amp_level_db, cur.amp_level_db);
    b!(&p.comp_on, cur.comp.on);
    f!(&p.comp_amount, cur.comp.amount);
    f!(&p.comp_level_db, cur.comp.level_db);
    b!(&p.drive_on, cur.drive.on);
    f!(&p.drive_gain, cur.drive.gain);
    f!(&p.drive_tone, cur.drive.tone);
    f!(&p.drive_volume_db, cur.drive.volume_db);
    if p.drive_flavour.value() != DriveFlavourParam::from_preset(cur.drive.flavour) {
        setter.set_parameter(
            &p.drive_flavour,
            DriveFlavourParam::from_preset(cur.drive.flavour),
        );
    }
    f!(&p.low_freq, cur.eq.low_freq);
    f!(&p.low_gain, cur.eq.low_gain);
    f!(&p.mid_freq, cur.eq.mid_freq);
    f!(&p.mid_gain, cur.eq.mid_gain);
    f!(&p.mid_q, cur.eq.mid_q);
    f!(&p.high_freq, cur.eq.high_freq);
    f!(&p.high_gain, cur.eq.high_gain);
    b!(&p.delay_on, cur.delay.on);
    b!(&p.delay_sync, cur.delay.sync);
    b!(&p.delay_pingpong, cur.delay.pingpong);
    f!(&p.delay_time_ms, cur.delay.time_ms);
    f!(&p.delay_beats, cur.delay.beats);
    f!(&p.delay_feedback, cur.delay.feedback);
    f!(&p.delay_mix, cur.delay.mix);
    f!(&p.delay_tone, cur.delay.tone);
    b!(&p.reverb_on, cur.reverb.on);
    if p.reverb_mode.value() != ReverbModeParam::from_preset(cur.reverb.mode) {
        setter.set_parameter(
            &p.reverb_mode,
            ReverbModeParam::from_preset(cur.reverb.mode),
        );
    }
    f!(&p.reverb_mix, cur.reverb.mix);
    f!(&p.reverb_predelay, cur.reverb.predelay_ms);
    f!(&p.reverb_decay, cur.reverb.decay);
    f!(&p.reverb_lowcut, cur.reverb.lowcut);
    f!(&p.reverb_highcut, cur.reverb.highcut);
}

/// Params (host) -> UI (preserva nome/favorito/paths: não são params).
fn pull_to_current(p: &RevaanpParams, cur: &mut Preset) {
    cur.input_db = p.input_db.value();
    cur.output_db = p.output_db.value();
    cur.gate_thr = p.gate_thr.value();
    cur.stereo = p.stereo.value();
    cur.amp_on = p.amp_on.value();
    cur.cab_on = p.cab_on.value();
    cur.cab_level_db = p.cab_level_db.value();
    cur.cab_lowcut = p.cab_lowcut.value();
    cur.cab_highcut = p.cab_highcut.value();
    cur.room_send = p.room_send.value();
    cur.room_size = p.room_size.value().to_preset();
    cur.amp_gain_db = p.amp_gain_db.value();
    cur.amp_level_db = p.amp_level_db.value();
    cur.comp.on = p.comp_on.value();
    cur.comp.amount = p.comp_amount.value();
    cur.comp.level_db = p.comp_level_db.value();
    cur.drive.on = p.drive_on.value();
    cur.drive.gain = p.drive_gain.value();
    cur.drive.tone = p.drive_tone.value();
    cur.drive.volume_db = p.drive_volume_db.value();
    cur.drive.flavour = p.drive_flavour.value().to_preset();
    cur.eq.low_freq = p.low_freq.value();
    cur.eq.low_gain = p.low_gain.value();
    cur.eq.mid_freq = p.mid_freq.value();
    cur.eq.mid_gain = p.mid_gain.value();
    cur.eq.mid_q = p.mid_q.value();
    cur.eq.high_freq = p.high_freq.value();
    cur.eq.high_gain = p.high_gain.value();
    cur.delay.on = p.delay_on.value();
    cur.delay.sync = p.delay_sync.value();
    cur.delay.pingpong = p.delay_pingpong.value();
    cur.delay.time_ms = p.delay_time_ms.value();
    cur.delay.beats = p.delay_beats.value();
    cur.delay.feedback = p.delay_feedback.value();
    cur.delay.mix = p.delay_mix.value();
    cur.delay.tone = p.delay_tone.value();
    cur.reverb.on = p.reverb_on.value();
    cur.reverb.mode = p.reverb_mode.value().to_preset();
    cur.reverb.mix = p.reverb_mix.value();
    cur.reverb.predelay_ms = p.reverb_predelay.value();
    cur.reverb.decay = p.reverb_decay.value();
    cur.reverb.lowcut = p.reverb_lowcut.value();
    cur.reverb.highcut = p.reverb_highcut.value();
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Melhor correlação normalizada de `out` contra `signal` (mesmo tamanho),
    /// varrendo lags — mede se a forma de onda saiu intacta (não só o nível).
    fn best_corr(out: &[f32], signal: &[f32], max_lag: usize) -> (f32, usize) {
        let n = out.len().min(signal.len());
        let mut best = (f32::MIN, 0usize);
        for lag in 0..=max_lag {
            let m = n - lag;
            let (mut sa, mut sb, mut sab) = (0.0f64, 0.0f64, 0.0f64);
            for i in 0..m {
                let a = out[i] as f64;
                let b = signal[i + lag] as f64;
                sa += a * a;
                sb += b * b;
                sab += a * b;
            }
            let c = (sab / (sa.sqrt() * sb.sqrt()).max(1e-30)) as f32;
            if c > best.0 {
                best = (c, lag);
            }
        }
        best
    }

    /// Roda `RateIo` + `Chain` (sem host) com um seno de 220 Hz amostrado na
    /// taxa do host. Blocos variam de tamanho (`blocks` circular). Devolve
    /// (melhor correlação com a entrada, rms de saída) ignorando o transiente.
    ///
    /// A correlação — não o nível — é o que pega o bug antigo: o `m =
    /// ceil(n*ratio)+2` detonava a forma de onda (deriva por bloco) mesmo
    /// mantendo o rms perto do esperado.
    fn run_rate_io(host_sr: f64, blocks: &[usize], total: usize) -> (f32, f32) {
        let mut io = RateIo::default();
        io.configure(host_sr, 4096);
        let mut chain = Chain::new();
        chain.set_sr(ENGINE_SR);
        let cap = blocks.iter().copied().max().unwrap_or(1).max(1);
        let (mut l, mut r) = (vec![0.0f32; cap], vec![0.0f32; cap]);
        let mut phase = 0.0f64;
        let step = std::f64::consts::TAU * 220.0 / host_sr;
        let (mut input_all, mut out_all) = (Vec::new(), Vec::new());
        let tuner = AtomicU64::new(0);
        let mut produced = 0usize;
        let mut bi = 0usize;
        while produced < total {
            let n = blocks[bi % blocks.len()].min(total - produced);
            for i in 0..n {
                let v = phase.sin() as f32 * 0.5;
                phase += step;
                l[i] = v;
                r[i] = v;
            }
            input_all.extend_from_slice(&l[..n]);
            {
                let mut chans: [&mut [f32]; 2] = [&mut l[..n], &mut r[..n]];
                io.process(&mut chain, &mut chans, &tuner);
            }
            out_all.extend_from_slice(&l[..n]);
            produced += n;
            bi += 1;
        }
        assert_eq!(io.dropped, 0, "anel de entrada transbordou");
        let start = total / 10;
        let (corr, _) = best_corr(&out_all[start..], &input_all[start..], 32);
        let rms = (out_all[start..].iter().map(|x| x * x).sum::<f32>()
            / out_all[start..].len() as f32)
            .sqrt();
        (corr, rms)
    }

    /// O afinador do plugin vê a entrada pré-FX pelo caminho reamostrado: a
    /// senoide de 220 Hz entra a 48 kHz e sai publicada como A3.
    #[test]
    fn afinador_publica_a_entrada_reamostrada() {
        let mut io = RateIo::default();
        io.configure(48000.0, 4096);
        let mut chain = Chain::new();
        chain.set_sr(ENGINE_SR);
        let out = AtomicU64::new(0);
        io.set_tuner_enabled(true, &out);
        let (mut l, mut r) = (vec![0.0f32; 512], vec![0.0f32; 512]);
        let mut phase = 0.0f64;
        let step = std::f64::consts::TAU * 220.0 / 48000.0;
        for _ in 0..80 {
            for i in 0..512 {
                let v = phase.sin() as f32 * 0.3;
                phase += step;
                l[i] = v;
                r[i] = v;
            }
            let mut chans: [&mut [f32]; 2] = [&mut l[..], &mut r[..]];
            io.process(&mut chain, &mut chans, &out);
        }
        let rd = Reading::decode(out.load(Ordering::Relaxed));
        assert!(rd.voiced(), "sem leitura do afinador");
        let cents = 1200.0 * (rd.hz / 220.0).log2();
        assert!(cents.abs() < 2.0, "leitura {:.2} Hz ({cents:+.2} cents)", rd.hz);
        io.set_tuner_enabled(false, &out);
        assert_eq!(io.tuner.reading(), Reading::default());
        assert_eq!(Reading::decode(out.load(Ordering::Relaxed)), Reading::default());
    }

    #[test]
    fn afinador_desligado_nao_analisa_entrada() {
        let mut io = RateIo::default();
        let out = AtomicU64::new(Reading::default().encode());
        for i in 0..8192 {
            let x = (i as f32 * 440.0 / ENGINE_SR * std::f32::consts::TAU).sin();
            io.feed_tuner(x, x, &out);
        }
        assert_eq!(io.tuner.reading(), Reading::default());
        assert_eq!(Reading::decode(out.load(Ordering::Relaxed)), Reading::default());
    }

    /// Onda intacta em qualquer taxa (antes dava ruído fora de 44.1 kHz) e com
    /// blocos de tamanhos variados/pequenos.
    #[test]
    fn rate_io_preserva_onda_em_qualquer_taxa() {
        let block_sets: [&[usize]; 4] =
            [&[512], &[1, 2, 3, 7, 64, 1024], &[256, 896], &[8192]];
        for &sr in &[44100.0f64, 48000.0, 88200.0, 96000.0, 176400.0, 192000.0] {
            for blocks in block_sets {
                let (corr, rms) = run_rate_io(sr, blocks, 44100);
                println!("sr={sr} blocks={blocks:?} corr={corr:.4} rms={rms:.4}");
                assert!(
                    rms_ok(rms),
                    "nível fora do esperado em sr={sr} ({blocks:?}): rms={rms}"
                );
                assert!(
                    corr > 0.98,
                    "forma de onda corrompida em sr={sr} ({blocks:?}): corr={corr}"
                );
            }
        }
    }

    fn rms_ok(rms: f32) -> bool {
        (0.2..0.6).contains(&rms)
    }

    #[test]
    fn rate_io_so_liga_fora_de_44100() {
        let mut io = RateIo::default();
        io.configure(44100.0, 1024);
        assert!(!io.enabled);
        io.configure(48000.0, 1024);
        assert!(io.enabled);
        io.configure(44100.0, 1024);
        assert!(!io.enabled);
    }

    /// Estado de projeto restaurado pelo host (params + `DawState`).
    fn daw_de_projeto() -> (RevaanpParams, EditorSync, revaanp_ui::Rig) {
        let params = RevaanpParams::default();
        {
            let mut d = params.daw.write().unwrap();
            d.version = 7;
            d.preset_name = "Lead".into();
            d.favorite = true;
            d.amp_path = "/tmp/revaanp-x.am3".into();
            d.amp_ext = "am3".into();
            d.amp_label = "x.am3".into();
            d.ir_path = "/tmp/revaanp-y.wav".into();
            d.ir_label = "y.wav".into();
            d.amp_bytes = Some(vec![1, 2, 3]);
            d.ir_taps = vec![0.1, 0.2, 0.3];
        }
        // `Rig` cru, como num projeto recém-carregado sem áudio processado.
        let mut rig = revaanp_ui::Rig::empty_for_tests();
        let sync = EditorSync::open(&params, &mut rig);
        (params, sync, rig)
    }

    /// Regressão: abrir o editor depois do host restaurar o projeto não pode
    /// publicar os defaults da UI por cima do amp/IR/preset salvos.
    #[test]
    fn editor_aberto_apos_load_preserva_amp_ir_do_projeto() {
        let (params, mut sync, mut rig) = daw_de_projeto();
        assert_eq!(rig.current.amp_path, "/tmp/revaanp-x.am3");
        assert_eq!(rig.current.ir_path, "/tmp/revaanp-y.wav");
        assert_eq!(rig.current.name, "Lead");
        assert!(rig.current.favorite);

        // Frame sem edição da UI: puxa params e não reescreve o projeto.
        pull_to_current(&params, &mut rig.current);
        sync.after_ui(&params, &mut rig);

        let d = params.daw.read().unwrap();
        assert_eq!(d.version, 7, "sem edição da UI, a versão não muda");
        assert_eq!(d.amp_path, "/tmp/revaanp-x.am3");
        assert_eq!(d.ir_path, "/tmp/revaanp-y.wav");
        assert_eq!(d.preset_name, "Lead");
        assert_eq!(d.amp_bytes.as_deref(), Some(&[1u8, 2, 3][..]));
        drop(d);
        // O pull de params preserva os metadados.
        assert_eq!(rig.current.amp_path, "/tmp/revaanp-x.am3");
        assert_eq!(rig.current.name, "Lead");
    }

    /// Recall do host com o editor já aberto: metadados novos entram no `Rig`
    /// e a UI não devolve os antigos.
    #[test]
    fn recall_do_host_com_editor_aberto_chega_no_rig() {
        let (params, mut sync, mut rig) = daw_de_projeto();
        {
            let mut d = params.daw.write().unwrap();
            d.version += 1;
            d.preset_name = "Clean".into();
            d.amp_path = "/tmp/revaanp-z.am3".into();
            d.ir_path.clear();
            d.ir_taps.clear();
        }
        sync.before_ui(&params, &mut rig);
        assert_eq!(rig.current.name, "Clean");
        assert_eq!(rig.current.amp_path, "/tmp/revaanp-z.am3");
        assert!(rig.current.ir_path.is_empty());
        // Frame: sem edição da UI nada é republicado.
        assert!(!sync.knobs_from_ui(&rig));
        pull_to_current(&params, &mut rig.current);
        sync.after_ui(&params, &mut rig);
        let d = params.daw.read().unwrap();
        assert_eq!(d.version, 8);
        assert_eq!(d.amp_path, "/tmp/revaanp-z.am3");
        assert_eq!(d.preset_name, "Clean");
    }

    /// Regressão (Reaper: duplicar a track zerava os knobs e mantinha o
    /// amp/IR): alinhar metadado do projeto não pode contar como edição de
    /// knob, senão o quadro publica os valores velhos da UI por cima do que o
    /// host restaurou.
    #[test]
    fn metadado_do_host_nao_conta_como_edicao_de_knob() {
        let (params, mut sync, mut rig) = daw_de_projeto();
        pull_to_current(&params, &mut rig.current);
        sync.last = rig.current.clone();

        // Host restaura outro estado, com o editor aberto: só o metadado muda
        // (o `Rig` fica com os knobs do quadro anterior, como no instante em
        // que o Reaper duplica a track).
        {
            let mut d = params.daw.write().unwrap();
            d.version += 1;
            d.preset_name = "Duplicada".into();
            d.amp_path = "/tmp/revaanp-d.am3".into();
        }
        assert!(sync.align_meta(&params, &mut rig), "restore detectado");
        assert_eq!(rig.current.amp_path, "/tmp/revaanp-d.am3");
        assert!(
            !sync.knobs_from_ui(&rig),
            "metadado do projeto não é edição de knob"
        );
    }

    /// Restore do host com o editor aberto: os knobs velhos da UI não podem
    /// voltar para os params (era o que zerava a track duplicada no Reaper).
    #[test]
    fn restore_do_host_nao_devolve_knobs_velhos_da_ui() {
        let (params, mut sync, mut rig) = daw_de_projeto();
        // A UI estava com valores que o host vai substituir (como no instante
        // em que o Reaper restaura o estado / duplica a track).
        rig.current.input_db = -12.0;
        rig.current.cab_on = true;
        {
            let mut d = params.daw.write().unwrap();
            d.version += 1;
            d.preset_name = "Duplicada".into();
            d.amp_path = "/tmp/revaanp-d.am3".into();
        }

        sync.before_ui(&params, &mut rig);
        // Knobs voltam a seguir o host e o quadro não publica nada.
        assert_eq!(
            rig.current.input_db,
            params.input_db.value(),
            "knob do host"
        );
        assert_eq!(rig.current.cab_on, params.cab_on.value());
        assert_eq!(rig.current.name, "Duplicada");
        assert_eq!(rig.current.amp_path, "/tmp/revaanp-d.am3");
        assert!(!sync.knobs_from_ui(&rig), "quadro não publica knobs velhos");
        sync.after_ui(&params, &mut rig);

        // Os params restaurados ficaram intactos e o projeto também.
        assert_eq!(params.input_db.value(), 0.0);
        assert!(!params.cab_on.value());
        let d = params.daw.read().unwrap();
        assert_eq!(d.version, 8, "sem edição da UI, nada a persistir");
        assert_eq!(d.amp_path, "/tmp/revaanp-d.am3");
        assert_eq!(d.preset_name, "Duplicada");
    }

    /// Edição da UI (knob) tem que seguir sendo publicada nos params.
    #[test]
    fn edicao_de_knob_da_ui_publica_nos_params() {
        let (_params, sync, mut rig) = daw_de_projeto();
        assert!(!sync.knobs_from_ui(&rig));
        rig.current.input_db = 4.5;
        assert!(sync.knobs_from_ui(&rig), "edição de knob da UI é detectada");
    }

    /// Os pedais são knobs como os outros: mexer neles tem que publicar nos
    /// params do host (automação/save) e chegar no DSP da cadeia.
    #[test]
    fn pedais_da_ui_publicam_nos_params_e_no_dsp() {
        let (_params, sync, mut rig) = daw_de_projeto();
        assert!(!sync.knobs_from_ui(&rig));
        rig.current.comp.on = true;
        rig.current.drive.on = true;
        assert!(sync.knobs_from_ui(&rig), "pedal da UI é edição de knob");

        // Caminho dos params → DSP (mesmo de `Revaanp::process`).
        let mut vals = sample_params(&RevaanpParams::default(), 64);
        vals.comp_on = true;
        vals.comp_amount = 0.9;
        vals.comp_level_db = 3.0;
        vals.drive_on = true;
        vals.drive_gain = 0.8;
        vals.drive_tone = 0.2;
        vals.drive_volume_db = -4.0;
        vals.drive_flavour = DspFlavour::Screamer;
        let mut dsp = Chain::new();
        apply_params_to_dsp(&mut dsp, &vals);
        for lane in dsp.lanes.iter() {
            assert!(lane.comp.on && lane.drive.on);
            assert!((lane.comp.amount - 0.9).abs() < 1e-6);
            assert!((lane.comp.level_db - 3.0).abs() < 1e-6);
            assert!((lane.drive.gain - 0.8).abs() < 1e-6);
            assert!((lane.drive.tone() - 0.2).abs() < 1e-6);
            assert!((lane.drive.volume_db + 4.0).abs() < 1e-6);
            assert_eq!(lane.drive.flavour, DspFlavour::Screamer);
        }
    }

    /// Os pedais vêm desligados dos params (é o default de fábrica), com o
    /// mesmo caráter "transparente" do preset.
    #[test]
    fn pedais_vem_desligados_dos_params() {
        let params = RevaanpParams::default();
        let mut cur = Preset {
            comp: revaanp_preset::CompParams {
                on: true,
                amount: 0.1,
                level_db: 9.0,
            },
            drive: revaanp_preset::DriveParams {
                on: true,
                gain: 0.1,
                tone: 0.9,
                volume_db: 5.0,
                flavour: PresetFlavour::Screamer,
            },
            ..Preset::default()
        };
        pull_to_current(&params, &mut cur);
        assert_eq!(cur.comp, revaanp_preset::CompParams::default());
        assert_eq!(cur.drive, revaanp_preset::DriveParams::default());
        assert!(!cur.comp.on && !cur.drive.on, "params default: desligados");
    }

    /// O checkbox "Amp ativo" é um knob: precisa ir para os params e para o
    /// DSP. Antes ele vivia só no `Rig.dsp`, então o projeto reabria com o amp
    /// ligado mesmo depois de desligá-lo.
    #[test]
    fn bypass_do_amp_da_ui_publica_nos_params_e_no_dsp() {
        let (params, sync, mut rig) = daw_de_projeto();
        assert!(!sync.knobs_from_ui(&rig));
        rig.current.amp_on = false;
        assert!(sync.knobs_from_ui(&rig), "checkbox do amp é edição de knob");

        let mut vals = sample_params(&params, 64);
        vals.amp_on = false;
        let mut dsp = Chain::new();
        apply_params_to_dsp(&mut dsp, &vals);
        for lane in dsp.lanes.iter() {
            assert!(!lane.amp_on, "param do host precisa desligar o amp");
        }
    }

    /// Projeto restaurado com o amp desligado: o param manda no `Rig` e o amp
    /// carregado do `DawState` não pode religar o bypass.
    #[test]
    fn restore_do_projeto_preserva_amp_desligado() {
        // Como se o host tivesse restaurado o projeto com o param desligado.
        let params = RevaanpParams {
            amp_on: BoolParam::new("Amp", false),
            ..Default::default()
        };
        let mut rig = revaanp_ui::Rig::empty_for_tests();
        let mut sync = EditorSync::new();
        sync.daw_version = Some(0);
        rig.current.amp_on = true;
        {
            let mut d = params.daw.write().unwrap();
            d.version = 1;
        }

        sync.before_ui(&params, &mut rig);
        assert!(!rig.current.amp_on, "restore do host restaura o bypass");
        assert!(!sync.knobs_from_ui(&rig), "restore não publica knob velho");

        let vals = sample_params(&params, 64);
        assert!(!vals.amp_on);
    }

    /// Edição da UI (carregar amp) precisa versionar e persistir no projeto.
    #[test]
    fn edicao_da_ui_persiste_amp_no_projeto() {
        let (params, mut sync, mut rig) = daw_de_projeto();
        rig.current.amp_path = "/nao/existe.am7".into();
        sync.persist_meta(&params, &mut rig);
        let d = params.daw.read().unwrap();
        assert_eq!(d.version, 8);
        assert_eq!(d.amp_path, "/nao/existe.am7");
        assert_eq!(d.amp_ext, "am7");
        assert!(d.amp_bytes.is_none(), "arquivo ausente: só o path");
        // Sem novas edições, o frame seguinte não versiona de novo.
        drop(d);
        sync.persist_meta(&params, &mut rig);
        assert_eq!(params.daw.read().unwrap().version, 8);
    }
}

impl ClapPlugin for Revaanp {
    const CLAP_ID: &'static str = "com.revaanp.revaanp";
    const CLAP_DESCRIPTION: Option<&'static str> = Some("Revaanp amp sim");
    const CLAP_MANUAL_URL: Option<&'static str> = None;
    const CLAP_SUPPORT_URL: Option<&'static str> = None;
    const CLAP_FEATURES: &'static [ClapFeature] = &[
        ClapFeature::AudioEffect,
        ClapFeature::Stereo,
        ClapFeature::Mono,
        ClapFeature::Distortion,
    ];
}

impl Vst3Plugin for Revaanp {
    const VST3_CLASS_ID: [u8; 16] = *b"RevaanpAmpSim000";
    const VST3_SUBCATEGORIES: &'static [Vst3SubCategory] = &[Vst3SubCategory::Fx];
}

nih_export_vst3!(Revaanp);
nih_export_clap!(Revaanp);
