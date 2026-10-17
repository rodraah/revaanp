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
use revaanp_dsp::{Chain, Gen, Model, ENGINE_SR};
use revaanp_dsp::{RoomMode as DspRoomMode, RoomSize as DspRoomSize};
use revaanp_preset::{Preset, ReverbMode as PresetReverbMode, RoomSize as PresetRoomSize};
use serde::{Deserialize, Serialize};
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
    /// Taps @44100 (máx 16384 ≈ 64 KB) p/ recall sem o arquivo.
    pub ir_taps: Vec<f32>,
}

// ---------------------------------------------------------------------------
// Params (automação + save nativo do host)
// ---------------------------------------------------------------------------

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

    #[id = "amp_gain_db"]
    pub amp_gain_db: FloatParam,
    #[id = "amp_level_db"]
    pub amp_level_db: FloatParam,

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
            amp_gain_db: db("Amp gain", 0.0, -24.0, 24.0),
            amp_level_db: db("Amp level", 0.0, -24.0, 12.0),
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
// Reamostrador linear com estado (host <-> 44100)
// ---------------------------------------------------------------------------

/// Interpolador linear por streaming: produz sempre exatamente `out.len()`
/// amostras a partir do fluxo `carry ++ input`, retendo 1..8 amostras.
/// Borda além do disponível repete a última amostra (seguro, raro — ver
/// cálculo de `M` em [`Revaanp::process`]). Sem alocação: cauda em array fixo.
#[derive(Debug, Clone)]
struct LinResampler {
    /// Amostras de entrada por amostra de saída.
    step: f64,
    /// Posição fracionária de leitura (relativa ao início de `carry`).
    pos: f64,
    /// Cauda não consumida do bloco anterior (1..8 amostras válidas).
    carry: [f32; 8],
    carry_len: usize,
}

impl Default for LinResampler {
    fn default() -> Self {
        Self {
            step: 1.0,
            pos: 0.0,
            carry: [0.0; 8],
            carry_len: 0,
        }
    }
}

impl LinResampler {
    fn configure(&mut self, step: f64) {
        self.step = step;
        self.pos = 0.0;
        self.carry_len = 0;
    }

    fn reset(&mut self) {
        self.pos = 0.0;
        self.carry_len = 0;
    }

    /// `out.len() >= 1` (invariante do chamador; com `out` vazio nada faz).
    fn process(&mut self, input: &[f32], out: &mut [f32]) {
        if out.is_empty() {
            return;
        }
        let c = self.carry_len;
        let total = c + input.len();
        if total == 0 {
            out.fill(0.0);
            self.pos = 0.0;
            return;
        }
        let last =
            input
                .last()
                .copied()
                .unwrap_or_else(|| if c > 0 { self.carry[c - 1] } else { 0.0 });
        let at = |carry: &[f32; 8], i: usize| -> f32 {
            if i < c {
                carry[i]
            } else {
                input.get(i - c).copied().unwrap_or(last)
            }
        };
        let mut p = self.pos;
        for o in out.iter_mut() {
            let i = p as usize;
            let f = (p - i as f64) as f32;
            let a = at(&self.carry, i);
            *o = a + (at(&self.carry, i + 1) - a) * f;
            p += self.step;
        }
        // Retém a partir do início da última saída (garante 1..8 amostras).
        let mut k = (p - self.step).floor().max(0.0) as usize;
        k = k.min(total.saturating_sub(1));
        if total > 8 {
            k = k.max(total - 8);
        }
        let mut tail = [0.0f32; 8];
        let nk = (total - k).min(8);
        for (d, s) in tail.iter_mut().zip((k..k + nk).map(|i| at(&self.carry, i))) {
            *d = s;
        }
        self.carry = tail;
        self.carry_len = nk;
        self.pos = p - k as f64;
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
    amp_gain_db: f32,
    amp_level_db: f32,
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
    /// Amostras de motor por amostra do host (ENGINE_SR/host_sr).
    ratio: f64,
    /// `true` quando o host já roda a 44100 (sem reamostragem).
    passthrough: bool,
    rs_in: [LinResampler; 2],
    rs_out: [LinResampler; 2],
    /// Scratch @taxa do motor, dimensionado em `initialize`.
    eng_in: [Vec<f32>; 2],
    eng_out: [Vec<f32>; 2],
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
            ratio: 1.0,
            passthrough: true,
            rs_in: [LinResampler::default(), LinResampler::default()],
            rs_out: [LinResampler::default(), LinResampler::default()],
            eng_in: [Vec::new(), Vec::new()],
            eng_out: [Vec::new(), Vec::new()],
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
        lane.amp_on = true;
    }
}

fn set_ir(dsp: &mut Chain, taps: &[f32]) {
    let mut taps = taps.to_vec();
    if taps.len() > 16384 {
        taps.truncate(16384);
    }
    for lane in dsp.lanes.iter_mut() {
        lane.ir.set(&taps);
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
        amp_gain_db: p.amp_gain_db.smoothed.next_step(n),
        amp_level_db: p.amp_level_db.smoothed.next_step(n),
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
        lane.amp_gain_db = s.amp_gain_db;
        lane.amp_level_db = s.amp_level_db;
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
        lane.delay.on = s.delay_on;
        lane.delay.sync = s.delay_sync;
        lane.delay.pingpong = s.delay_pingpong;
        lane.delay.time_ms = s.delay_time_ms;
        lane.delay.beats = s.delay_beats;
        lane.delay.feedback = s.delay_feedback;
        lane.delay.mix = s.delay_mix;
        lane.delay.set_tone(s.delay_tone);
        if lane.reverb.mode != s.reverb_mode {
            lane.reverb.mode = s.reverb_mode;
            lane.reverb.reset();
        }
        lane.reverb.on = s.reverb_on;
        lane.reverb.mix = s.reverb_mix;
        lane.reverb.predelay_ms = s.reverb_predelay;
        lane.reverb.decay = s.reverb_decay;
        lane.reverb.lowcut = s.reverb_lowcut;
        lane.reverb.highcut = s.reverb_highcut;
        lane.reverb.update_filters();
        lane.gate.threshold_db = s.gate_thr;
    }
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
            if let Ok(mut taps) = revaanp_ui::wav_mono_44100(path) {
                if taps.len() > 16384 {
                    taps.truncate(16384);
                }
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
                if let Ok(taps) = revaanp_ui::wav_mono_44100(&ir_path) {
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
        self.ratio = ENGINE_SR as f64 / sr as f64;
        self.passthrough = (sr - ENGINE_SR).abs() < 0.5;
        // Scratch dimensionado para o maior bloco do host (+folga p/ o M com
        // teto). `resize` aqui; em `process` não há alocação em regime.
        let max_n = buffer_config.max_buffer_size.max(1) as usize;
        let m_max = if self.passthrough {
            max_n
        } else {
            (max_n as f64 * self.ratio).ceil() as usize + 8
        }
        .max(8);
        for v in self.eng_in.iter_mut().chain(self.eng_out.iter_mut()) {
            v.resize(m_max, 0.0);
        }
        let step_in = 1.0 / self.ratio;
        let step_out = self.ratio;
        for r in self.rs_in.iter_mut() {
            r.configure(step_in);
        }
        for r in self.rs_out.iter_mut() {
            r.configure(step_out);
        }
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
        for r in self.rs_in.iter_mut().chain(self.rs_out.iter_mut()) {
            r.reset();
        }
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

        let vals = sample_params(&self.params, n as u32);
        let mut dsp = match self.dsp.lock() {
            Ok(g) => g,
            Err(_) => return ProcessStatus::Error("dsp lock poisoned"),
        };
        apply_params_to_dsp(&mut dsp, &vals);
        // Espelha bypass do amp + tempo do host (sync usa BPM; livre usa tap).
        if let Ok(rig) = self.rig.try_lock() {
            let on = rig.dsp.lanes[0].amp_on;
            for lane in dsp.lanes.iter_mut() {
                lane.amp_on = on;
            }
        }
        if vals.delay_sync {
            if let Some(t) = context.transport().tempo {
                for lane in dsp.lanes.iter_mut() {
                    lane.delay.set_bpm(t as f32);
                }
            }
        }

        if self.passthrough {
            let chans = buffer.as_slice();
            if chans.len() == 1 {
                let ch = &mut chans[0];
                for s in ch.iter_mut() {
                    *s = dsp.process(*s, *s, ENGINE_SR).0;
                }
            } else {
                let (left, right) = chans.split_at_mut(1);
                let (l, r) = (&mut left[0], &mut right[0]);
                for i in 0..n {
                    let (a, b) = dsp.process(l[i], r[i], ENGINE_SR);
                    l[i] = a;
                    r[i] = b;
                }
            }
            return ProcessStatus::Normal;
        }

        // Bloco @motor: M garante folga p/ a saída exata de N (a cauda com
        // clamp só aparece em casos extremos; ver LinResampler).
        if self.eng_in[0].is_empty() {
            // `initialize` ainda não rodou; não há scratch dimensionado.
            return ProcessStatus::Error("not initialized");
        }
        let cap = self.eng_in[0].len().max(8);
        let m = ((n as f64 * self.ratio).ceil() as usize + 2)
            .max(1)
            .min(cap);
        // Empresta scratch + resamplers sem alias (splits manuais).
        let (eng_in_l, eng_in_r) = {
            let (l, r) = self.eng_in.split_at_mut(1);
            (&mut l[0], &mut r[0])
        };
        let (eng_out_l, eng_out_r) = {
            let (l, r) = self.eng_out.split_at_mut(1);
            (&mut l[0], &mut r[0])
        };
        let (rs_in_l, rs_in_r) = {
            let (l, r) = self.rs_in.split_at_mut(1);
            (&mut l[0], &mut r[0])
        };
        let (rs_out_l, rs_out_r) = {
            let (l, r) = self.rs_out.split_at_mut(1);
            (&mut l[0], &mut r[0])
        };

        let chans = buffer.as_slice();
        if chans.len() == 1 {
            rs_in_l.process(chans[0], &mut eng_in_l[..m]);
            for j in 0..m {
                eng_out_l[j] = dsp.process(eng_in_l[j], eng_in_l[j], ENGINE_SR).0;
            }
            rs_out_l.process(&eng_out_l[..m], chans[0]);
        } else {
            let (left, right) = chans.split_at_mut(1);
            rs_in_l.process(left[0], &mut eng_in_l[..m]);
            rs_in_r.process(right[0], &mut eng_in_r[..m]);
            for j in 0..m {
                let (a, b) = dsp.process(eng_in_l[j], eng_in_r[j], ENGINE_SR);
                eng_out_l[j] = a;
                eng_out_r[j] = b;
            }
            rs_out_l.process(&eng_out_l[..m], left[0]);
            rs_out_r.process(&eng_out_r[..m], right[0]);
            // Canais extras (se o host insistir): deixa intocados.
        }
        ProcessStatus::Normal
    }

    fn editor(&mut self, _async_executor: AsyncExecutor<Self>) -> Option<Box<dyn Editor>> {
        let params = self.params.clone();
        let rig = self.rig.clone();
        let last = match rig.lock() {
            Ok(r) => r.current.clone(),
            Err(_) => Preset::default(),
        };
        let (daw_paths, daw_meta) = match params.daw.read() {
            Ok(d) => (
                (d.amp_path.clone(), d.ir_path.clone()),
                (d.preset_name.clone(), d.favorite),
            ),
            Err(_) => ((String::new(), String::new()), (String::new(), false)),
        };
        let state = EditorSync {
            rig,
            last,
            daw_paths,
            daw_meta,
        };
        create_egui_editor(
            self.editor_state.clone(),
            state,
            move |ctx: &Context, _state: &mut EditorSync| {
                ctx.set_visuals(egui::Visuals::dark());
            },
            move |ctx: &Context, setter: &ParamSetter, state: &mut EditorSync| {
                let Ok(mut rig) = state.rig.lock() else {
                    return;
                };
                revaanp_ui::show(ctx, &mut rig);
                if rig.current != state.last {
                    push_to_params(&params, setter, &rig.current);
                    state.last = rig.current.clone();
                } else {
                    pull_to_current(&params, &mut rig.current);
                    state.last = rig.current.clone();
                }
                // Persiste amp/IR p/ o projeto DAW quando paths/nome mudam.
                // (Só aqui: versiona por evento discreto, nunca por slider.)
                let cur = &rig.current;
                if cur.amp_path != state.daw_paths.0
                    || cur.ir_path != state.daw_paths.1
                    || cur.name != state.daw_meta.0
                    || cur.favorite != state.daw_meta.1
                {
                    let amp_bytes = if cur.amp_path.is_empty() {
                        None
                    } else {
                        std::fs::read(&cur.amp_path).ok()
                    };
                    let ir_taps = if cur.ir_path.is_empty() {
                        Vec::new()
                    } else {
                        revaanp_ui::wav_mono_44100(&cur.ir_path)
                            .map(|mut t| {
                                if t.len() > 16384 {
                                    t.truncate(16384);
                                }
                                t
                            })
                            .unwrap_or_default()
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
                    }
                    state.daw_paths = (cur.amp_path.clone(), cur.ir_path.clone());
                    state.daw_meta = (cur.name.clone(), cur.favorite);
                }
            },
        )
    }
}

/// Estado do editor (vive na thread da UI): Rig compartilhado + snapshot
/// para detectar edição + último estado persistido.
struct EditorSync {
    rig: Arc<Mutex<revaanp_ui::Rig>>,
    last: Preset,
    daw_paths: (String, String),
    daw_meta: (String, bool),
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
    cur.cab_on = p.cab_on.value();
    cur.cab_level_db = p.cab_level_db.value();
    cur.cab_lowcut = p.cab_lowcut.value();
    cur.cab_highcut = p.cab_highcut.value();
    cur.room_send = p.room_send.value();
    cur.room_size = p.room_size.value().to_preset();
    cur.amp_gain_db = p.amp_gain_db.value();
    cur.amp_level_db = p.amp_level_db.value();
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
