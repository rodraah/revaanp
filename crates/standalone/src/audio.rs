//! Camada de áudio do standalone: enumeração de dispositivos, streams cpal,
//! reamostragem e o motor DSP compartilhado.
//!
//! O motor ([`revaanp_dsp::Chain`]) roda fixo a 44100 Hz
//! ([`revaanp_dsp::ENGINE_SR`]). Dispositivos podem operar em outras taxas; a
//! conversão device<->motor usa interpolação linear com estados persistentes,
//! independentes por direção (entrada e saída).
//!
//! Entrada e saída são streams cpal separados (podem ser devices diferentes).
//! O callback de entrada empurra quadros p/ um anel SPSC sem locks; o de saída
//! consome o anel, aplica os comandos pendentes da UI, reamostra p/ 44100,
//! processa o [`Chain`] quadro a quadro e reamostra p/ a taxa do dispositivo.
//! O caminho de áudio nunca bloqueia: o anel e os estados são pré-alocados e a
//! UI fala com o motor por uma [`CmdQueue`] consumida no início de cada bloco
//! (se a fila estiver em uso naquele instante, os comandos ficam p/ o bloco
//! seguinte — não existe mais descarte de áudio por contenção de lock).

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{
    BufferSize, DeviceId, FromSample, HostId, Sample, SampleFormat, SizedSample, Stream,
    StreamConfig,
};
use revaanp_dsp::tuner::Tuner;
use revaanp_dsp::{Chain, Flavour, Lane, Model, RoomMode, RoomSize, ENGINE_SR};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

/// Taxa nativa do motor, em Hz.
pub const MOTOR_SR: f64 = ENGINE_SR as f64;

/// Taxas oferecidas no seletor quando suportadas pelo dispositivo.
const TAXAS_COMUNS: [u32; 11] = [
    8000, 11025, 16000, 22050, 32000, 44100, 48000, 88200, 96000, 176400, 192000,
];

// ---------------- enumeração ----------------

/// Dispositivo de entrada ou saída com as taxas utilizáveis.
#[derive(Debug, Clone)]
pub struct DeviceDesc {
    /// Identificador estável (`DeviceId` em string) p/ reencontrar o device.
    pub id: String,
    /// Nome legível p/ exibir.
    pub display: String,
    pub is_default: bool,
    /// Taxas (Hz) suportadas, ordenadas. Inclui ao menos a taxa padrão.
    pub rates: Vec<u32>,
    pub default_rate: u32,
    /// Resumo curto p/ exibir ("estéreo · 44100–192000 Hz").
    pub summary: String,
}

/// Hosts de áudio disponíveis no sistema.
pub fn available_host_ids() -> Vec<HostId> {
    cpal::available_hosts()
}

fn collect_ranges(device: &cpal::Device, input: bool) -> Vec<cpal::SupportedStreamConfigRange> {
    if input {
        device
            .supported_input_configs()
            .map(|it| it.collect())
            .unwrap_or_default()
    } else {
        device
            .supported_output_configs()
            .map(|it| it.collect())
            .unwrap_or_default()
    }
}

/// Nome legível do dispositivo (descrição; id como fallback).
fn display_name(dev: &cpal::Device) -> (String, String) {
    let id = dev
        .id()
        .map(|i| i.to_string())
        .unwrap_or_else(|_| "?".to_string());
    let display = dev
        .description()
        .map(|d| d.to_string())
        .unwrap_or_else(|_| id.clone());
    (id, display)
}

/// Lista dispositivos de entrada (ou saída) de um host.
pub fn list_devices(host_id: HostId, input: bool) -> Vec<DeviceDesc> {
    let Ok(host) = cpal::host_from_id(host_id) else {
        return Vec::new();
    };
    let default_id: Option<String> = if input {
        host.default_input_device()
    } else {
        host.default_output_device()
    }
    .and_then(|d| d.id().ok())
    .map(|i| i.to_string());
    let devs = if input {
        host.input_devices()
    } else {
        host.output_devices()
    };
    let Ok(devs) = devs else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for dev in devs {
        let (id, display) = display_name(&dev);
        let ranges = collect_ranges(&dev, input);
        if ranges.is_empty() {
            continue;
        }
        let mut rates: Vec<u32> = TAXAS_COMUNS
            .into_iter()
            .filter(|r| {
                ranges
                    .iter()
                    .any(|c| c.min_sample_rate() <= *r && *r <= c.max_sample_rate())
            })
            .collect();
        // Extremos do device, só se forem sensatos (evita "1 Hz"/u32::MAX de
        // ranges genéricos como pulse/null).
        for c in &ranges {
            for r in [c.min_sample_rate(), c.max_sample_rate()] {
                if (8000..=384000).contains(&r) {
                    rates.push(r);
                }
            }
        }
        let default_rate = (if input {
            dev.default_input_config()
        } else {
            dev.default_output_config()
        })
        .map(|c| c.sample_rate())
        .unwrap_or(44100);
        rates.push(default_rate);
        rates.sort_unstable();
        rates.dedup();
        let max_ch = ranges.iter().map(|c| c.channels()).max().unwrap_or(0);
        let ch_txt: String = match max_ch {
            0 => "?".into(),
            1 => "mono".into(),
            2 => "estéreo".into(),
            n => format!("{n} canais"),
        };
        let (lo, hi) = (
            ranges
                .iter()
                .map(|c| c.min_sample_rate())
                .min()
                .unwrap_or(0),
            ranges
                .iter()
                .map(|c| c.max_sample_rate())
                .max()
                .unwrap_or(0),
        );
        out.push(DeviceDesc {
            id: id.clone(),
            display,
            is_default: default_id.as_deref() == Some(&id),
            rates,
            default_rate,
            summary: format!("{ch_txt} · {lo}–{hi} Hz"),
        });
    }
    out.sort_by(|a, b| {
        b.is_default
            .cmp(&a.is_default)
            .then_with(|| a.display.cmp(&b.display))
    });
    // Desambigua descrições repetidas (subdevices ALSA) com o id.
    let mut seen = std::collections::HashSet::new();
    let mut dup = std::collections::HashSet::new();
    for d in &out {
        if !seen.insert(d.display.clone()) {
            dup.insert(d.display.clone());
        }
    }
    for d in &mut out {
        if dup.contains(&d.display) {
            d.display = format!("{} [{}]", d.display, d.id);
        }
    }
    out
}

/// Índice inicial do seletor de taxa: 44100 se houver, senão a taxa padrão.
pub fn default_rate_idx(rates: &[u32], default_rate: u32) -> usize {
    rates
        .iter()
        .position(|&r| r == 44100)
        .or_else(|| rates.iter().position(|&r| r == default_rate))
        .unwrap_or(0)
}

// ---------------- estado compartilhado ----------------

/// Contadores/erros compartilhados entre UI e callbacks.
pub struct Shared {
    /// Quadros do motor processados (44100/s enquanto a saída roda). Relógio
    /// monotônico p/ tap-tempo.
    pub clock: AtomicU64,
    /// Quadros de entrada descartados (anel cheio).
    pub in_dropped: AtomicU64,
    /// Quadros do motor gerados sem dados novos na entrada.
    pub in_held: AtomicU64,
    /// Quadros descartados para ressincronizar a latência (pós-overrun).
    pub in_resync: AtomicU64,
    /// Profundidade do anel (quadros de entrada) na última callback de saída.
    pub in_depth: AtomicU64,
    /// Leitura do afinador (entrada pré-FX) publicada pelo motor, empacotada
    /// por `Reading::encode` num só átomo (UI lê, áudio escreve).
    pub tuner: AtomicU64,
    /// Controle UI → áudio; desligado evita executar a análise YIN.
    pub tuner_enabled: AtomicBool,
    /// Primeiro erro de stream desde a última leitura da UI. Disputado só pelo
    /// callback de erro (raro, `try_lock`) e pela UI (leitura esporádica).
    pub stream_error: Mutex<Option<String>>,
}

/// Anel SPSC de quadros estéreo na taxa do dispositivo. Produtor: callback de
/// entrada; consumidor: callback de saída. Capacidade em potência de 2,
/// cheio => descarta o quadro novo (contabilizado em `in_dropped`).
struct FrameRing {
    /// Quadro empacotado: `l.to_bits() as u64 | (r.to_bits() as u64) << 32`.
    buf: Box<[AtomicU64]>,
    /// `capacidade - 1` (p/ indexar) e limite de cheio.
    mask: usize,
    /// Posição do consumidor (saída), publicada com Release.
    head: AtomicUsize,
    /// Posição do produtor (entrada), publicada com Release.
    tail: AtomicUsize,
}

impl FrameRing {
    fn with_capacity(frames: usize) -> Self {
        let cap = frames.max(64).next_power_of_two();
        let buf = (0..cap)
            .map(|_| AtomicU64::new(0))
            .collect::<Vec<_>>()
            .into_boxed_slice();
        Self {
            buf,
            mask: cap - 1,
            head: AtomicUsize::new(0),
            tail: AtomicUsize::new(0),
        }
    }

    /// Produtor (entrada): escreve um quadro. `false` = anel cheio.
    fn push(&self, l: f32, r: f32) -> bool {
        let t = self.tail.load(Ordering::Relaxed);
        let h = self.head.load(Ordering::Acquire);
        // Mantém 1 slot livre: len >= cap-1 => cheio (evita alias com o head).
        if t.wrapping_sub(h) >= self.mask {
            return false;
        }
        let v = l.to_bits() as u64 | ((r.to_bits() as u64) << 32);
        self.buf[t & self.mask].store(v, Ordering::Relaxed);
        self.tail.store(t.wrapping_add(1), Ordering::Release);
        true
    }

    /// Consumidor (saída): próximo quadro, se houver.
    fn pop(&self) -> Option<(f32, f32)> {
        let h = self.head.load(Ordering::Relaxed);
        let t = self.tail.load(Ordering::Acquire);
        if h == t {
            return None;
        }
        let v = self.buf[h & self.mask].load(Ordering::Relaxed);
        self.head.store(h.wrapping_add(1), Ordering::Release);
        Some((f32::from_bits(v as u32), f32::from_bits((v >> 32) as u32)))
    }

    fn is_empty(&self) -> bool {
        self.head.load(Ordering::Relaxed) == self.tail.load(Ordering::Relaxed)
    }

    /// Quadros disponíveis (consumidor lê; valor aproximado).
    fn len(&self) -> usize {
        let h = self.head.load(Ordering::Relaxed);
        let t = self.tail.load(Ordering::Acquire);
        t.wrapping_sub(h)
    }

    /// Consumidor: descarta até `n` quadros sem processar (ressincronização de
    /// latência). Devolve quantos foram de fato descartados.
    fn skip(&self, n: usize) -> usize {
        let h = self.head.load(Ordering::Relaxed);
        let t = self.tail.load(Ordering::Acquire);
        let n = n.min(t.wrapping_sub(h));
        if n > 0 {
            self.head.store(h.wrapping_add(n), Ordering::Release);
        }
        n
    }
}

/// Alvo da profundidade do anel, em blocos de saída (o mínimo que a callback
/// consome; é também a latência mínima segura).
const RING_TARGET: f64 = 1.0;

/// Folga tolerada acima do alvo (fração do bloco) sem contar como backlog.
const RING_SLACK: f64 = 0.5;

/// Persistência mínima do backlog para descartar, em quadros do motor (~2 s).
/// Jitter de um device pode durar centenas de ms; um overrun de saída, para
/// sempre. É essa diferença que separa um do outro.
const RING_OVER_FRAMES: f64 = 2.0 * 44100.0;

/// Ajuste fino máximo do passo de entrada: 0,1% ≈ 1,7 cent (inaudível),
/// suficiente para corrigir 1 bloco em ~5 s sem clique.
const RING_STEER: f64 = 0.001;

/// Um passo do controle de fluxo: (backlog acumulado, quadros a descartar).
/// `depth`/`target` em quadros de entrada; `engine_frames` é a duração desta
/// callback em quadros do motor.
fn ring_step(depth: f64, target: f64, over: f64, engine_frames: f64) -> (f64, usize) {
    let over = if depth > target * (1.0 + RING_SLACK) {
        over + engine_frames
    } else {
        0.0
    };
    if over >= RING_OVER_FRAMES {
        (0.0, (depth - target) as usize)
    } else {
        (over, 0)
    }
}

/// Parâmetros por via (espelho escalar de [`revaanp_dsp::Lane`]).
#[derive(Debug, Clone, Copy)]
pub struct LaneParams {
    pub amp_on: bool,
    pub amp_gain_db: f32,
    pub amp_level_db: f32,
    pub comp_on: bool,
    pub comp_amount: f32,
    pub comp_level_db: f32,
    pub drive_on: bool,
    pub drive_gain: f32,
    pub drive_tone: f32,
    pub drive_volume_db: f32,
    pub drive_flavour: Flavour,
    pub eq_low_freq: f32,
    pub eq_low_gain: f32,
    pub eq_mid_freq: f32,
    pub eq_mid_gain: f32,
    pub eq_mid_q: f32,
    pub eq_high_freq: f32,
    pub eq_high_gain: f32,
    pub ir_level: f32,
    pub room_send: f32,
    pub room_size: RoomSize,
    pub gate_thr: f32,
}

/// Snapshot da ambiência (fora do núcleo mono; sempre estéreo).
#[derive(Debug, Clone, Copy)]
pub struct AmbParams {
    pub delay_on: bool,
    pub delay_sync: bool,
    pub delay_pingpong: bool,
    pub delay_time_ms: f32,
    pub delay_beats: f32,
    pub delay_feedback: f32,
    pub delay_mix: f32,
    pub delay_tone: f32,
    pub reverb_mode: RoomMode,
    pub reverb_on: bool,
    pub reverb_mix: f32,
    pub reverb_predelay_ms: f32,
    pub reverb_decay: f32,
    pub reverb_lowcut: f32,
    pub reverb_highcut: f32,
}

/// Snapshot completo dos parâmetros (scalars; `Copy`, sem alocação).
#[derive(Debug, Clone, Copy)]
pub struct Params {
    pub input_db: f32,
    pub output_db: f32,
    pub gate_thr: f32,
    pub stereo: bool,
    pub cab_on: bool,
    pub cab_level_db: f32,
    pub cab_lowcut: f32,
    pub cab_highcut: f32,
    pub room_send: f32,
    pub room_size: RoomSize,
    pub lanes: [LaneParams; 2],
    pub amb: AmbParams,
}

impl Params {
    /// Extrai o snapshot do `Chain`-espelho do `Rig` (mantido em dia por
    /// `Rig::sync_dsp` a cada frame).
    pub fn from_chain(c: &Chain) -> Self {
        fn lane(l: &Lane) -> LaneParams {
            LaneParams {
                amp_on: l.amp_on,
                amp_gain_db: l.amp_gain_db,
                amp_level_db: l.amp_level_db,
                comp_on: l.comp.on,
                comp_amount: l.comp.amount,
                comp_level_db: l.comp.level_db,
                drive_on: l.drive.on,
                drive_gain: l.drive.gain,
                drive_tone: l.drive.tone(),
                drive_volume_db: l.drive.volume_db,
                drive_flavour: l.drive.flavour,
                eq_low_freq: l.eq.low_freq,
                eq_low_gain: l.eq.low_gain,
                eq_mid_freq: l.eq.mid_freq,
                eq_mid_gain: l.eq.mid_gain,
                eq_mid_q: l.eq.mid_q,
                eq_high_freq: l.eq.high_freq,
                eq_high_gain: l.eq.high_gain,
                ir_level: l.ir_level,
                room_send: l.room.send,
                room_size: l.room.size,
                gate_thr: l.gate.threshold_db,
            }
        }
        let a = &c.amb;
        Self {
            input_db: c.util.input_db,
            output_db: c.util.output_db,
            gate_thr: c.util.gate_thr,
            stereo: c.util.stereo,
            cab_on: c.cab.on,
            cab_level_db: c.cab.level_db,
            cab_lowcut: c.cab.lowcut,
            cab_highcut: c.cab.highcut,
            room_send: c.cab.room_send,
            room_size: c.cab.room_size,
            lanes: [lane(&c.lanes[0]), lane(&c.lanes[1])],
            amb: AmbParams {
                delay_on: a.delay.on,
                delay_sync: a.delay.sync,
                delay_pingpong: a.delay.pingpong,
                delay_time_ms: a.delay.time_ms,
                delay_beats: a.delay.beats,
                delay_feedback: a.delay.feedback,
                delay_mix: a.delay.mix,
                delay_tone: a.delay.tone,
                reverb_mode: a.reverb.mode,
                reverb_on: a.reverb.on,
                reverb_mix: a.reverb.mix,
                reverb_predelay_ms: a.reverb.predelay_ms,
                reverb_decay: a.reverb.decay,
                reverb_lowcut: a.reverb.lowcut,
                reverb_highcut: a.reverb.highcut,
            },
        }
    }
}

/// Comandos UI → motor (aplicados no início do bloco de saída).
pub enum Cmd {
    /// Snapshot dos parâmetros (scalars).
    Params(Params),
    /// Modelos amX por via (já clonados fora da thread de áudio).
    Amp(Box<[Option<Model>; 2]>),
    /// Taps de IR @44100 compartilhados pelas vias (máx. `MAX_IR_TAPS`).
    Ir(Vec<f32>),
    /// Dois toques de tap-tempo (quadros do relógio do motor).
    Tap { prev: u64, now: u64 },
    /// Tom de 440 Hz por ~1 s.
    Beep,
}

/// Fila de comandos UI→motor. A UI pode esperar no `push` (barato); o motor
/// consome com `try_lock` e nunca espera — se a fila estiver em uso, os
/// comandos são aplicados no bloco seguinte.
pub struct CmdQueue {
    q: Mutex<VecDeque<Cmd>>,
}

impl CmdQueue {
    fn new() -> Self {
        Self {
            q: Mutex::new(VecDeque::new()),
        }
    }

    /// Enfileira um comando (descarta o mais antigo se a fila crescer demais).
    pub fn push(&self, c: Cmd) {
        if let Ok(mut q) = self.q.lock() {
            if q.len() >= 256 {
                q.pop_front();
            }
            q.push_back(c);
        }
    }

    /// Motor: tira a fila inteira p/ aplicar; `None` se a UI está empurrando.
    fn take(&self) -> Option<VecDeque<Cmd>> {
        self.q.try_lock().ok().map(|mut q| std::mem::take(&mut *q))
    }
}

/// Aplica o snapshot no Chain do motor (espelho de `Rig::sync_dsp`, que é
/// aplicado no `Rig` pela UI; reexecuta o que depende de coeficientes).
fn apply_params(dst: &mut Chain, p: &Params) {
    dst.util.input_db = p.input_db;
    dst.util.output_db = p.output_db;
    dst.util.gate_thr = p.gate_thr;
    dst.util.stereo = p.stereo;
    dst.cab.on = p.cab_on;
    dst.cab.level_db = p.cab_level_db;
    dst.cab.lowcut = p.cab_lowcut;
    dst.cab.highcut = p.cab_highcut;
    dst.cab.room_send = p.room_send;
    dst.cab.room_size = p.room_size;
    for (d, s) in dst.lanes.iter_mut().zip(p.lanes.iter()) {
        d.amp_on = s.amp_on;
        d.amp_gain_db = s.amp_gain_db;
        d.amp_level_db = s.amp_level_db;
        d.comp.on = s.comp_on;
        d.comp.amount = s.comp_amount;
        d.comp.level_db = s.comp_level_db;
        d.drive.on = s.drive_on;
        d.drive.gain = s.drive_gain;
        d.drive.volume_db = s.drive_volume_db;
        d.drive.flavour = s.drive_flavour;
        d.drive.set_tone(s.drive_tone);
        d.eq.low_freq = s.eq_low_freq;
        d.eq.low_gain = s.eq_low_gain;
        d.eq.mid_freq = s.eq_mid_freq;
        d.eq.mid_gain = s.eq_mid_gain;
        d.eq.mid_q = s.eq_mid_q;
        d.eq.high_freq = s.eq_high_freq;
        d.eq.high_gain = s.eq_high_gain;
        d.eq.update(ENGINE_SR);
        d.ir_level = s.ir_level;
        d.update_cab_filters(p.cab_lowcut, p.cab_highcut, ENGINE_SR);
        d.room.send = s.room_send;
        if d.room.size != s.room_size {
            d.room.set_size(s.room_size);
        }
        d.gate.threshold_db = s.gate_thr;
    }
    // Ambiência: única e estéreo, fora das vias.
    let a = &mut dst.amb;
    a.delay.on = p.amb.delay_on;
    a.delay.sync = p.amb.delay_sync;
    a.delay.pingpong = p.amb.delay_pingpong;
    a.delay.time_ms = p.amb.delay_time_ms;
    a.delay.beats = p.amb.delay_beats;
    a.delay.feedback = p.amb.delay_feedback;
    a.delay.mix = p.amb.delay_mix;
    a.delay.set_tone(p.amb.delay_tone);
    if a.reverb.mode != p.amb.reverb_mode {
        a.reverb.mode = p.amb.reverb_mode;
        a.reverb.reset();
    }
    a.reverb.on = p.amb.reverb_on;
    a.reverb.mix = p.amb.reverb_mix;
    a.reverb.predelay_ms = p.amb.reverb_predelay_ms;
    a.reverb.decay = p.amb.reverb_decay;
    a.reverb.lowcut = p.amb.reverb_lowcut;
    a.reverb.highcut = p.amb.reverb_highcut;
    a.reverb.update_filters();
}

/// Motor + estados de reamostragem. Vive exclusivamente no callback de saída.
struct EngineState {
    chain: Chain,
    last_l: f32,
    last_r: f32,
    // Reamostrador entrada (device -> motor). `in_step_base` é o passo nominal;
    // `in_step` é ajustado ±0,1% pelo controle de fluxo do anel.
    in_step: f64,
    in_step_base: f64,
    in_phase: f64,
    in_prev_l: f32,
    in_prev_r: f32,
    in_cur_l: f32,
    in_cur_r: f32,
    // Reamostrador saída (motor -> device).
    out_step: f64,
    out_phase: f64,
    out_prev_l: f32,
    out_prev_r: f32,
    out_cur_l: f32,
    out_cur_r: f32,
    // Tom de teste: quadros do motor restantes + fase.
    test_left: u64,
    test_phase: f64,
    // Controle de fluxo do anel de entrada.
    ring_over: f64,
    /// Afinador do sinal de entrada (pré-FX, mono L+R). Só publica leitura.
    tuner: Tuner,
    /// Estado observado no último bloco de saída.
    tuner_enabled: bool,
}

impl EngineState {
    fn new(in_rate: u32, out_rate: u32) -> Self {
        let mut chain = Chain::new();
        chain.set_sr(ENGINE_SR);
        Self {
            chain,
            last_l: 0.0,
            last_r: 0.0,
            in_step: in_rate as f64 / MOTOR_SR,
            in_step_base: in_rate as f64 / MOTOR_SR,
            in_phase: 0.0,
            in_prev_l: 0.0,
            in_prev_r: 0.0,
            in_cur_l: 0.0,
            in_cur_r: 0.0,
            out_step: MOTOR_SR / out_rate.max(1) as f64,
            out_phase: 0.0,
            out_prev_l: 0.0,
            out_prev_r: 0.0,
            out_cur_l: 0.0,
            out_cur_r: 0.0,
            test_left: 0,
            test_phase: 0.0,
            ring_over: 0.0,
            tuner: Tuner::new(),
            tuner_enabled: false,
        }
    }

    /// Atualiza o estado do afinador sem alocar nem bloquear o callback.
    fn set_tuner_enabled(&mut self, enabled: bool, shared: &Shared) {
        if self.tuner_enabled != enabled {
            self.tuner.reset();
            self.tuner_enabled = enabled;
            if !enabled {
                shared
                    .tuner
                    .store(revaanp_dsp::tuner::Reading::default().encode(), Ordering::Relaxed);
            }
        }
    }

    /// Controle de fluxo do anel, alvo ~1 bloco de saída. Sem isto, um overrun
    /// de saída deixa quadros sobrando e a latência sobe — e nunca volta.
    ///
    /// Descarte só com backlog *persistente* (~2 s), que é o que distingue um
    /// overrun de um pico de jitter do device. O resto é corrigido a ±0,1% no
    /// passo de entrada, sem clique.
    fn ring_control(&mut self, ring: &FrameRing, shared: &Shared, frames: usize) {
        let target = (frames as f64 * RING_TARGET * self.in_step_base * self.out_step).max(32.0);
        let depth = ring.len() as f64;
        shared.in_depth.store(depth as u64, Ordering::Relaxed);

        let engine_frames = frames as f64 * self.out_step;
        let (over, skip) = ring_step(depth, target, self.ring_over, engine_frames);
        self.ring_over = over;
        if skip > 0 {
            let n = ring.skip(skip);
            shared.in_resync.fetch_add(n as u64, Ordering::Relaxed);
            self.in_step = self.in_step_base;
        } else {
            let err = ((depth - target) / target).clamp(-1.0, 1.0);
            self.in_step = self.in_step_base * (1.0 + err * RING_STEER);
        }
    }

    fn apply_cmd(&mut self, c: Cmd) {
        match c {
            Cmd::Params(p) => apply_params(&mut self.chain, &p),
            Cmd::Amp(mut models) => {
                for (lane, m) in self.chain.lanes.iter_mut().zip(models.iter_mut()) {
                    lane.amp = m.take();
                }
            }
            Cmd::Ir(taps) => {
                for lane in self.chain.lanes.iter_mut() {
                    lane.ir.set(&taps);
                }
            }
            Cmd::Tap { prev, now } => {
                self.chain.amb.delay.tap_tempo(prev);
                self.chain.amb.delay.tap_tempo(now);
            }
            Cmd::Beep => {
                self.test_left = MOTOR_SR as u64;
                self.test_phase = 0.0;
            }
        }
    }

    /// Um quadro do motor (44100 Hz): reamostra a entrada, processa o Chain.
    fn engine_frame(&mut self, ring: &FrameRing, shared: &Shared) -> (f32, f32) {
        let dry = ring.is_empty();
        self.in_phase += self.in_step;
        while self.in_phase >= 1.0 {
            self.in_prev_l = self.in_cur_l;
            self.in_prev_r = self.in_cur_r;
            match ring.pop() {
                Some((l, r)) => {
                    self.in_cur_l = l;
                    self.in_cur_r = r;
                    self.last_l = l;
                    self.last_r = r;
                }
                None => {
                    self.in_cur_l = self.last_l;
                    self.in_cur_r = self.last_r;
                }
            }
            self.in_phase -= 1.0;
        }
        if dry {
            shared.in_held.fetch_add(1, Ordering::Relaxed);
        }
        let t = self.in_phase as f32;
        let l = self.in_prev_l + (self.in_cur_l - self.in_prev_l) * t;
        let r = self.in_prev_r + (self.in_cur_r - self.in_prev_r) * t;
        // Afinador ouve a entrada pré-FX (a guitarra, não o amp distorcido).
        if self.tuner_enabled {
            if let Some(rd) = self.tuner.push(0.5 * (l + r)) {
                shared.tuner.store(rd.encode(), Ordering::Relaxed);
            }
        }
        let (mut ol, mut or) = self.chain.process(l, r);
        shared.clock.fetch_add(1, Ordering::Relaxed);
        if self.test_left > 0 {
            self.test_left -= 1;
            let s = (self.test_phase * std::f64::consts::TAU).sin() as f32 * 0.3;
            self.test_phase = (self.test_phase + 440.0 / MOTOR_SR) % 1.0;
            ol = s;
            or = s;
        }
        (ol, or)
    }
}

// ---------------- callbacks (sem lock nem alocação no caminho quente) ----------------

fn run_input<T>(data: &[T], ring: &FrameRing, shared: &Shared, channels: usize)
where
    T: SizedSample,
    f32: FromSample<T>,
{
    let mut dropped = 0u64;
    for frame in data.chunks(channels.max(1)) {
        if frame.len() < channels {
            break;
        }
        let l = f32::from_sample(frame[0]);
        let r = if channels > 1 {
            f32::from_sample(frame[1])
        } else {
            l
        };
        if !ring.push(l, r) {
            dropped += 1;
        }
    }
    if dropped > 0 {
        shared.in_dropped.fetch_add(dropped, Ordering::Relaxed);
    }
}

fn run_output<T>(
    data: &mut [T],
    st: &mut EngineState,
    ring: &FrameRing,
    cmds: &CmdQueue,
    shared: &Shared,
    channels: usize,
) where
    T: SizedSample + FromSample<f32>,
{
    let tuner_enabled = shared.tuner_enabled.load(Ordering::Relaxed);
    st.set_tuner_enabled(tuner_enabled, shared);
    // Comandos pendentes da UI (aplicados antes de renderizar o bloco).
    if let Some(mut pending) = cmds.take() {
        while let Some(c) = pending.pop_front() {
            st.apply_cmd(c);
        }
    }
    // Controle de fluxo do anel: alvo ~1 bloco. Sem isto, um overrun de saída
    // deixa quadros sobrando e a latência sobe — e nunca volta.
    let frames = data.len() / channels.max(1);
    if frames > 0 {
        st.ring_control(ring, shared, frames);
    }
    let silence = || T::from_sample(0.0);
    for frame in data.chunks_mut(channels.max(1)) {
        st.out_phase += st.out_step;
        while st.out_phase >= 1.0 {
            st.out_prev_l = st.out_cur_l;
            st.out_prev_r = st.out_cur_r;
            let (l, r) = st.engine_frame(ring, shared);
            st.out_cur_l = l;
            st.out_cur_r = r;
            st.out_phase -= 1.0;
        }
        let t = st.out_phase as f32;
        let l = st.out_prev_l + (st.out_cur_l - st.out_prev_l) * t;
        let r = st.out_prev_r + (st.out_cur_r - st.out_prev_r) * t;
        if channels == 1 {
            if let Some(s) = frame.first_mut() {
                *s = T::from_sample(((l + r) * 0.5).clamp(-1.0, 1.0));
            }
        } else {
            if let Some(s) = frame.first_mut() {
                *s = T::from_sample(l.clamp(-1.0, 1.0));
            }
            if let Some(s) = frame.get_mut(1) {
                *s = T::from_sample(r.clamp(-1.0, 1.0));
            }
            for s in frame.iter_mut().skip(2) {
                *s = silence();
            }
        }
    }
}

/// Erro de stream: guarda mensagem p/ a UI ler (`try_lock`; se a UI estiver
/// lendo, a mensagem se perde — erro é raro e informativo).
fn err_fn(shared: &Arc<Shared>, label: &'static str) -> impl FnMut(cpal::Error) + Send + 'static {
    let shared = Arc::clone(shared);
    move |e: cpal::Error| {
        if let Ok(mut slot) = shared.stream_error.try_lock() {
            if slot.is_none() {
                *slot = Some(format!("{label}: {e}"));
            }
        }
    }
}

// ---------------- construção das streams ----------------

/// Seleção de dispositivo feita na tela de config.
#[derive(Debug, Clone)]
pub struct DeviceSel {
    /// `DeviceId` em string (embute o host).
    pub id: String,
    /// Nome legível p/ mensagens.
    pub display: String,
}

/// Streams ativas. `Drop` encerra o áudio.
pub struct EngineHandle {
    _in: Option<Stream>,
    _out: Stream,
    pub shared: Arc<Shared>,
    /// Fila UI→motor (parâmetros, amp, IR, tap, beep).
    pub cmds: Arc<CmdQueue>,
    pub in_label: String,
    pub out_label: String,
    pub in_rate: u32,
    pub out_rate: u32,
    /// Aviso não-fatal (ex.: entrada indisponível, saída segue com silêncio).
    pub in_warn: Option<String>,
}

impl EngineHandle {
    /// Tom de 440 Hz por 1 s na saída (via comando p/ o motor).
    pub fn beep(&self) {
        self.cmds.push(Cmd::Beep);
    }

    /// Par de toques de tap-tempo (quadros do relógio do motor).
    pub fn tap(&self, prev: u64, now: u64) {
        self.cmds.push(Cmd::Tap { prev, now });
    }
}

fn find_device(sel: &DeviceSel, input: bool) -> Result<cpal::Device, String> {
    let id: DeviceId = sel
        .id
        .parse()
        .map_err(|_| format!("dispositivo \"{}\" inválido", sel.display))?;
    let host = cpal::host_from_id(id.host()).map_err(|e| format!("host indisponível: {e}"))?;
    let devs = if input {
        host.input_devices()
    } else {
        host.output_devices()
    }
    .map_err(|e| format!("não foi listar dispositivos: {e}"))?;
    devs.into_iter()
        .find_map(|d| match d.id() {
            Ok(i) if i.to_string() == sel.id => Some(d),
            _ => None,
        })
        .ok_or_else(|| format!("dispositivo \"{}\" não encontrado", sel.display))
}

/// Canais + formato extraídos de um intervalo suportado que contenha a taxa.
/// Prefere estéreo, aceita mono, por fim qualquer contagem.
fn pick_channels(
    device: &cpal::Device,
    input: bool,
    rate: u32,
) -> Result<(usize, SampleFormat), String> {
    let ranges = collect_ranges(device, input);
    let contains = |c: &cpal::SupportedStreamConfigRange| {
        c.min_sample_rate() <= rate && rate <= c.max_sample_rate()
    };
    for pref in [2u16, 1] {
        if let Some(c) = ranges.iter().find(|c| c.channels() == pref && contains(c)) {
            if c.sample_format().is_dsd() {
                return Err("formato DSD não suportado".to_string());
            }
            return Ok((pref as usize, c.sample_format()));
        }
    }
    if let Some(c) = ranges.iter().find(|c| contains(c)) {
        if c.sample_format().is_dsd() {
            return Err("formato DSD não suportado".to_string());
        }
        return Ok((c.channels() as usize, c.sample_format()));
    }
    Err(format!("taxa de {rate} Hz não suportada pelo dispositivo"))
}

/// Taxas e canais que o callback de saída precisa (agrupados p/ a assinatura
/// não passar do limite do clippy).
struct StreamSpec {
    in_rate: u32,
    out_rate: u32,
    channels: usize,
}

fn build_output(
    device: &cpal::Device,
    fmt: SampleFormat,
    cfg: StreamConfig,
    shared: &Arc<Shared>,
    ring: &Arc<FrameRing>,
    cmds: &Arc<CmdQueue>,
    spec: StreamSpec,
) -> Result<Stream, String> {
    let StreamSpec {
        in_rate,
        out_rate,
        channels,
    } = spec;
    // Cada braço monomorfiza o callback p/ o tipo de amostra do device; o
    // `EngineState` é movido p/ dentro do closure (dono exclusivo).
    macro_rules! arm {
        ($T:ty) => {{
            let sh = Arc::clone(shared);
            let eh = Arc::clone(shared);
            let ring = Arc::clone(ring);
            let cmds = Arc::clone(cmds);
            let mut st = EngineState::new(in_rate, out_rate);
            device
                .build_output_stream::<$T, _, _>(
                    cfg.clone(),
                    move |data, _| run_output::<$T>(data, &mut st, &ring, &cmds, &sh, channels),
                    err_fn(&eh, "saída"),
                    None,
                )
                .map_err(|e| e.to_string())
        }};
    }
    match fmt {
        SampleFormat::I8 => arm!(i8),
        SampleFormat::I16 => arm!(i16),
        SampleFormat::I24 => arm!(cpal::I24),
        SampleFormat::I32 => arm!(i32),
        SampleFormat::I64 => arm!(i64),
        SampleFormat::U8 => arm!(u8),
        SampleFormat::U16 => arm!(u16),
        SampleFormat::U24 => arm!(cpal::U24),
        SampleFormat::U32 => arm!(u32),
        SampleFormat::U64 => arm!(u64),
        SampleFormat::F32 => arm!(f32),
        SampleFormat::F64 => arm!(f64),
        fmt => Err(format!("formato de amostra {fmt} não suportado")),
    }
}

fn build_input(
    device: &cpal::Device,
    fmt: SampleFormat,
    cfg: StreamConfig,
    shared: &Arc<Shared>,
    ring: &Arc<FrameRing>,
    channels: usize,
) -> Result<Stream, String> {
    macro_rules! arm {
        ($T:ty) => {{
            let sh = Arc::clone(shared);
            let eh = Arc::clone(shared);
            let ring = Arc::clone(ring);
            device
                .build_input_stream::<$T, _, _>(
                    cfg.clone(),
                    move |data, _| run_input::<$T>(data, &ring, &sh, channels),
                    err_fn(&eh, "entrada"),
                    None,
                )
                .map_err(|e| e.to_string())
        }};
    }
    match fmt {
        SampleFormat::I8 => arm!(i8),
        SampleFormat::I16 => arm!(i16),
        SampleFormat::I24 => arm!(cpal::I24),
        SampleFormat::I32 => arm!(i32),
        SampleFormat::I64 => arm!(i64),
        SampleFormat::U8 => arm!(u8),
        SampleFormat::U16 => arm!(u16),
        SampleFormat::U24 => arm!(cpal::U24),
        SampleFormat::U32 => arm!(u32),
        SampleFormat::U64 => arm!(u64),
        SampleFormat::F32 => arm!(f32),
        SampleFormat::F64 => arm!(f64),
        fmt => Err(format!("formato de amostra {fmt} não suportado")),
    }
}

fn buf_cfg(buffer: Option<u32>) -> BufferSize {
    match buffer {
        Some(n) => BufferSize::Fixed(n),
        None => BufferSize::Default,
    }
}

/// Conecta entrada+saída. A saída é obrigatória; se a entrada falhar, conecta
/// só a saída (silêncio na entrada) e devolve o motivo em `in_warn`.
pub fn connect(
    in_sel: &DeviceSel,
    out_sel: &DeviceSel,
    in_rate: u32,
    out_rate: u32,
    buffer: Option<u32>,
) -> Result<EngineHandle, String> {
    let in_dev = find_device(in_sel, true)?;
    let out_dev = find_device(out_sel, false)?;
    let (out_ch, out_fmt) = pick_channels(&out_dev, false, out_rate)
        .map_err(|e| format!("saída ({}): {e}", out_sel.display))?;
    let out_cfg = StreamConfig {
        channels: out_ch as u16,
        sample_rate: out_rate,
        buffer_size: buf_cfg(buffer),
    };
    let shared = Arc::new(Shared {
        clock: AtomicU64::new(0),
        in_dropped: AtomicU64::new(0),
        in_held: AtomicU64::new(0),
        in_resync: AtomicU64::new(0),
        in_depth: AtomicU64::new(0),
        tuner: AtomicU64::new(0),
        tuner_enabled: AtomicBool::new(false),
        stream_error: Mutex::new(None),
    });
    // Capacidade de 1 s de entrada: folga p/ rajadas; o alvo real (~1 bloco) é
    // mantido pelo controle de fluxo no callback de saída (cheio => descarta).
    let ring = Arc::new(FrameRing::with_capacity(in_rate as usize));
    let cmds = Arc::new(CmdQueue::new());
    let out_stream = build_output(
        &out_dev,
        out_fmt,
        out_cfg,
        &shared,
        &ring,
        &cmds,
        StreamSpec {
            in_rate,
            out_rate,
            channels: out_ch,
        },
    )
    .map_err(|e| format!("saída ({}): {e}", out_sel.display))?;

    let mut in_warn = None;
    let mut in_stream = None;
    match pick_channels(&in_dev, true, in_rate) {
        Ok((in_ch, in_fmt)) => {
            let in_cfg = StreamConfig {
                channels: in_ch as u16,
                sample_rate: in_rate,
                buffer_size: buf_cfg(buffer),
            };
            match build_input(&in_dev, in_fmt, in_cfg, &shared, &ring, in_ch) {
                Ok(s) => match s.play() {
                    Ok(()) => in_stream = Some(s),
                    Err(e) => {
                        in_warn = Some(format!(
                            "entrada ({}): {e}. Seguindo só com a saída.",
                            in_sel.display
                        ));
                    }
                },
                Err(e) => {
                    in_warn = Some(format!(
                        "entrada ({}): {e}. Seguindo só com a saída (silêncio).",
                        in_sel.display
                    ));
                }
            }
        }
        Err(e) => {
            in_warn = Some(format!(
                "entrada ({}): {e}. Seguindo só com a saída (silêncio).",
                in_sel.display
            ));
        }
    }

    if let Err(e) = out_stream.play() {
        return Err(format!("saída ({}): {e}", out_sel.display));
    }
    Ok(EngineHandle {
        _in: in_stream,
        _out: out_stream,
        shared,
        cmds,
        in_label: in_sel.display.clone(),
        out_label: out_sel.display.clone(),
        in_rate,
        out_rate,
        in_warn,
    })
}

// ---------------- tom de teste sem áudio ativo ----------------

/// Stream transiente p/ "Testar" com o motor desligado. `Drop` encerra.
pub struct TestHandle {
    _stream: Stream,
    pub until: std::time::Instant,
    pub label: String,
}

fn run_beep<T>(data: &mut [T], pos: &AtomicU64, channels: usize, rate: u32)
where
    T: SizedSample + FromSample<f32>,
{
    for frame in data.chunks_mut(channels.max(1)) {
        let n = pos.fetch_add(1, Ordering::Relaxed);
        let v = if n < rate as u64 {
            (n as f64 * 440.0 * std::f64::consts::TAU / rate as f64).sin() as f32 * 0.3
        } else {
            0.0
        };
        for s in frame.iter_mut() {
            *s = T::from_sample(v);
        }
    }
}

/// Toca 440 Hz por 1 s no dispositivo de saída (sem precisar conectar).
pub fn beep_transient(
    out_sel: &DeviceSel,
    out_rate: u32,
    buffer: Option<u32>,
) -> Result<TestHandle, String> {
    let device = find_device(out_sel, false)?;
    let (channels, fmt) =
        pick_channels(&device, false, out_rate).map_err(|e| format!("saída: {e}"))?;
    let cfg = StreamConfig {
        channels: channels as u16,
        sample_rate: out_rate,
        buffer_size: buf_cfg(buffer),
    };
    let pos = Arc::new(AtomicU64::new(0));
    macro_rules! arm {
        ($T:ty) => {{
            let p = Arc::clone(&pos);
            device
                .build_output_stream::<$T, _, _>(
                    cfg.clone(),
                    move |data, _| run_beep::<$T>(data, &p, channels, out_rate),
                    |e: cpal::Error| eprintln!("revaanp: erro no teste: {e}"),
                    None,
                )
                .map_err(|e| format!("saída ({}): {e}", out_sel.display))
        }};
    }
    let stream: Stream = (match fmt {
        SampleFormat::I8 => arm!(i8),
        SampleFormat::I16 => arm!(i16),
        SampleFormat::I24 => arm!(cpal::I24),
        SampleFormat::I32 => arm!(i32),
        SampleFormat::I64 => arm!(i64),
        SampleFormat::U8 => arm!(u8),
        SampleFormat::U16 => arm!(u16),
        SampleFormat::U24 => arm!(cpal::U24),
        SampleFormat::U32 => arm!(u32),
        SampleFormat::U64 => arm!(u64),
        SampleFormat::F32 => arm!(f32),
        SampleFormat::F64 => arm!(f64),
        fmt => return Err(format!("formato de amostra {fmt} não suportado")),
    })?;
    stream
        .play()
        .map_err(|e| format!("saída ({}): {e}", out_sel.display))?;
    Ok(TestHandle {
        _stream: stream,
        until: std::time::Instant::now() + std::time::Duration::from_millis(1200),
        label: out_sel.display.clone(),
    })
}

/// Conecta os dispositivos padrão, roda alguns segundos e relata contadores.
/// Exercita enumeração + streams + reamostragem sem janela (`--smoke-test`).
pub fn smoke_test(millis: u64) -> i32 {
    let Some(host) = available_host_ids().first().copied() else {
        eprintln!("smoke: nenhum backend de áudio");
        return 1;
    };
    let pick = |input: bool| -> Option<(DeviceSel, u32)> {
        let mut devs = list_devices(host, input);
        if devs.is_empty() {
            return None;
        }
        devs.sort_by(|a, b| {
            b.is_default
                .cmp(&a.is_default)
                .then_with(|| a.display.cmp(&b.display))
        });
        let d = devs.into_iter().next()?;
        let rate = d
            .rates
            .iter()
            .find(|&&r| r == 44100)
            .copied()
            .unwrap_or(d.default_rate);
        Some((
            DeviceSel {
                id: d.id,
                display: d.display,
            },
            rate,
        ))
    };
    let out = pick(false);
    let inp = pick(true);
    let (out_sel, out_rate) = match out {
        Some(o) => o,
        None => {
            eprintln!("smoke: nenhuma saída");
            return 1;
        }
    };
    // Sem entrada: testa só a saída (o connect já tolera isso).
    let (in_sel, in_rate) = inp.unwrap_or((out_sel.clone(), out_rate));
    println!(
        "smoke: in \"{}\" ({} Hz) → out \"{}\" ({} Hz)",
        in_sel.display, in_rate, out_sel.display, out_rate
    );
    match connect(&in_sel, &out_sel, in_rate, out_rate, None) {
        Ok(h) => {
            if let Some(w) = &h.in_warn {
                println!("smoke: aviso: {w}");
            }
            // Tom de teste pelo motor p/ exercitar também a saída.
            h.beep();
            // `REVAANP_DBG_RING=1` mostra a profundidade do anel (latência) e os
            // eventos de hold/resync a cada 200 ms.
            let t0 = std::time::Instant::now();
            let dbg = std::env::var("REVAANP_DBG_RING").is_ok();
            let (mut last_hold, mut last_resync) = (0u64, 0u64);
            while t0.elapsed() < std::time::Duration::from_millis(millis) {
                std::thread::sleep(std::time::Duration::from_millis(200));
                if dbg {
                    let s = &h.shared;
                    let d = s.in_depth.load(Ordering::Relaxed);
                    let hd = s.in_held.load(Ordering::Relaxed);
                    let rs = s.in_resync.load(Ordering::Relaxed);
                    println!(
                        "  t={:4.1}s anel={:5.1}ms hold=+{} resync=+{}",
                        t0.elapsed().as_secs_f64(),
                        d as f64 * 1000.0 / h.in_rate.max(1) as f64,
                        hd - last_hold,
                        rs - last_resync
                    );
                    last_hold = hd;
                    last_resync = rs;
                }
            }
            let s = &h.shared;
            let depth = s.in_depth.load(Ordering::Relaxed);
            println!(
                "smoke: clock={} quadros ({:.1} s) in_drop={} in_hold={} resync={} anel={:.1}ms err={:?}",
                s.clock.load(Ordering::Relaxed),
                s.clock.load(Ordering::Relaxed) as f64 / MOTOR_SR,
                s.in_dropped.load(Ordering::Relaxed),
                s.in_held.load(Ordering::Relaxed),
                s.in_resync.load(Ordering::Relaxed),
                depth as f64 * 1000.0 / h.in_rate.max(1) as f64,
                s.stream_error.lock().ok().and_then(|e| e.clone()),
            );
            0
        }
        Err(e) => {
            eprintln!("smoke: {e}");
            1
        }
    }
}

/// Lista hosts/dispositivos na saída padrão (`--list-devices`).
pub fn print_device_list() {
    let hosts = available_host_ids();
    if hosts.is_empty() {
        println!("nenhum backend de áudio disponível");
        return;
    }
    for h in hosts {
        println!("host: {}", h.name());
        for input in [true, false] {
            println!("  {}:", if input { "entradas" } else { "saídas" });
            let devs = list_devices(h, input);
            if devs.is_empty() {
                println!("    (nenhum)");
            }
            for d in devs {
                let def = if d.is_default { " [padrão]" } else { "" };
                println!(
                    "    - {}{} ({}; padrão {} Hz)\n      taxas: {}",
                    d.display,
                    def,
                    d.summary,
                    d.default_rate,
                    d.rates
                        .iter()
                        .map(|r| r.to_string())
                        .collect::<Vec<_>>()
                        .join(" "),
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// O snapshot (`Params`/`LaneParams`) é um espelho manual do `Chain`: se
    /// um campo novo não entrar aqui, o standalone nunca o aplica no motor.
    #[test]
    fn snapshot_espelha_os_pedais() {
        let mut src = Chain::new();
        for l in src.lanes.iter_mut() {
            l.comp.on = true;
            l.comp.amount = 0.75;
            l.comp.level_db = 4.5;
            l.drive.on = true;
            l.drive.gain = 0.9;
            l.drive.volume_db = -3.0;
            l.drive.flavour = Flavour::Screamer;
            l.drive.set_tone(0.15);
        }

        let p = Params::from_chain(&src);
        let mut dst = Chain::new();
        apply_params(&mut dst, &p);

        let l = &dst.lanes[0];
        assert!(l.comp.on && (l.comp.amount - 0.75).abs() < 1e-6);
        assert!((l.comp.level_db - 4.5).abs() < 1e-6);
        assert!(l.drive.on && (l.drive.gain - 0.9).abs() < 1e-6);
        assert!((l.drive.volume_db + 3.0).abs() < 1e-6);
        assert_eq!(l.drive.flavour, Flavour::Screamer);
        assert!((l.drive.tone() - 0.15).abs() < 1e-6);
        // A segunda via vai junto (mesmo snapshot escalar).
        assert!(dst.lanes[1].comp.on && dst.lanes[1].drive.on);
        assert_eq!(dst.lanes[1].drive.flavour, Flavour::Screamer);
    }

    #[test]
    fn ring_fifo_ordem_e_cheio() {
        let r = FrameRing::with_capacity(64);
        assert!(r.is_empty());
        // Mais quadros que a capacidade: os excedentes são descartados.
        for i in 0..1000 {
            r.push(i as f32, -(i as f32));
        }
        let mut expect = 0usize;
        while let Some((l, rr)) = r.pop() {
            assert_eq!(l, expect as f32);
            assert_eq!(rr, -(expect as f32));
            expect += 1;
        }
        // Capacidade útil = cap - 1 (1 slot de guarda).
        assert_eq!(expect, 63);
        assert!(r.is_empty());
        // Depois de esvaziar, volta a aceitar.
        assert!(r.push(7.0, 8.0));
        assert_eq!(r.pop(), Some((7.0, 8.0)));
        assert_eq!(r.pop(), None);
    }

    #[test]
    fn ring_len_e_skip() {
        let r = FrameRing::with_capacity(64);
        for i in 0..20 {
            assert!(r.push(i as f32, 0.0));
        }
        assert_eq!(r.len(), 20);
        assert_eq!(r.skip(5), 5);
        assert_eq!(r.len(), 15);
        assert_eq!(r.pop(), Some((5.0, 0.0)));
        // skip maior que o disponível descarta só o que existe.
        assert_eq!(r.skip(100), 14);
        assert!(r.is_empty());
        assert_eq!(r.pop(), None);
    }

    #[test]
    fn fluxo_do_anel_mantem_o_bloco() {
        let t = 256.0;
        // No alvo: nada a fazer, sem acúmulo.
        assert_eq!(ring_step(t, t, 0.0, 1.0), (0.0, 0));
        // Um callback acima do limiar: acumula, mas NÃO descarta (jitter).
        assert_eq!(ring_step(1.6 * t, t, 0.0, 1.0), (1.0, 0));
        // Backlog persistiu ~2 s: descarta o excedente e zera o acúmulo.
        assert_eq!(ring_step(1.6 * t, t, RING_OVER_FRAMES, 1.0), (0.0, 153));
        // Voltou para dentro da folga: zera o acúmulo (sem falso positivo).
        assert_eq!(ring_step(1.4 * t, t, 50000.0, 1.0), (0.0, 0));
        // Backlog de 1 s: descarta tudo menos 1 bloco.
        assert_eq!(
            ring_step(44100.0, t, RING_OVER_FRAMES, 1.0),
            (0.0, 43844)
        );
    }

    #[test]
    fn backlog_persistente_volta_ao_alvo() {
        // Simula um overrun de saída: a entrada repõe um bloco por callback, mas
        // sobram 3 blocos parados no anel. O controlador deve devolver ao alvo
        // (~1 bloco) depois da janela de persistência — e não antes.
        let sr = 48000u32;
        let block = 256usize;
        let mut st = EngineState::new(sr, sr);
        let shared = new_shared();
        let ring = FrameRing::with_capacity(sr as usize);
        for i in 0..3 * block {
            assert!(ring.push(i as f32, 0.0));
        }
        let mut x = 0.0f32;
        let step = |ring: &FrameRing, x: &mut f32| {
            for _ in 0..block {
                assert!(ring.push(*x, 0.0));
                *x += 1.0;
            }
            for _ in 0..block {
                ring.pop();
            }
        };
        // 1 s: backlog ainda não é persistente o bastante ⇒ não descarta.
        for _ in 0..(sr as usize / block) {
            step(&ring, &mut x);
            st.ring_control(&ring, &shared, block);
        }
        assert_eq!(ring.len(), 3 * block, "descartou cedo demais");
        assert_eq!(shared.in_resync.load(Ordering::Relaxed), 0);
        // Mais 1,5 s: passou da janela ⇒ devolve o excedente de uma vez.
        for _ in 0..(3 * sr as usize / (2 * block)) {
            step(&ring, &mut x);
            st.ring_control(&ring, &shared, block);
        }
        assert_eq!(ring.len(), block, "não voltou ao alvo");
        assert!(shared.in_resync.load(Ordering::Relaxed) > 0);
        // Em regime com profundidade no alvo: nenhum descarte novo.
        let antes = shared.in_resync.load(Ordering::Relaxed);
        for _ in 0..(sr as usize / block) {
            step(&ring, &mut x);
            st.ring_control(&ring, &shared, block);
        }
        assert_eq!(shared.in_resync.load(Ordering::Relaxed), antes);
        assert_eq!(ring.len(), block);
    }

    fn new_shared() -> Shared {
        Shared {
            clock: AtomicU64::new(0),
            in_dropped: AtomicU64::new(0),
            in_held: AtomicU64::new(0),
            in_resync: AtomicU64::new(0),
            in_depth: AtomicU64::new(0),
            tuner: AtomicU64::new(0),
            tuner_enabled: AtomicBool::new(false),
            stream_error: Mutex::new(None),
        }
    }

    #[test]
    fn ring_wrap_around() {
        let r = FrameRing::with_capacity(64);
        for round in 0..20 {
            for i in 0..50 {
                assert!(r.push(round as f32, i as f32));
            }
            for i in 0..50 {
                assert_eq!(r.pop(), Some((round as f32, i as f32)));
            }
            assert!(r.is_empty());
        }
    }

    /// O afinador do standalone publica a entrada pré-FX no átomo: uma
    /// senoide de A2 no anel vira "A2" na UI, sem passar pelo amp/IR.
    #[test]
    fn afinador_publica_a_entrada() {
        let shared = new_shared();
        shared.tuner_enabled.store(true, Ordering::Relaxed);
        let ring = FrameRing::with_capacity(44100);
        let mut st = EngineState::new(44100, 44100);
        st.set_tuner_enabled(true, &shared);
        let n = 22050; // 0,5 s
        for i in 0..n {
            let ph = i as f64 * 110.0 / 44100.0;
            let s = (ph * std::f64::consts::TAU).sin() as f32 * 0.3;
            assert!(ring.push(s, s));
        }
        // 1 amostra do device = 1 quadro do motor nesta taxa.
        for _ in 0..n {
            st.engine_frame(&ring, &shared);
        }
        let rd = revaanp_dsp::tuner::Reading::decode(shared.tuner.load(Ordering::Relaxed));
        assert!(rd.voiced(), "sem leitura do afinador");
        let cents = 1200.0 * (rd.hz / 110.0).log2();
        assert!(cents.abs() < 2.0, "leitura {:.2} Hz ({cents:+.2} cents)", rd.hz);
        st.set_tuner_enabled(false, &shared);
        assert_eq!(
            st.tuner.reading(),
            revaanp_dsp::tuner::Reading::default()
        );
        assert_eq!(
            revaanp_dsp::tuner::Reading::decode(shared.tuner.load(Ordering::Relaxed)),
            revaanp_dsp::tuner::Reading::default()
        );
    }

    #[test]
    fn afinador_desligado_nao_analisa_entrada() {
        let shared = new_shared();
        let ring = FrameRing::with_capacity(44100);
        let mut st = EngineState::new(44100, 44100);
        for i in 0..8192 {
            let ph = i as f64 * 440.0 / 44100.0;
            let s = (ph * std::f64::consts::TAU).sin() as f32 * 0.3;
            assert!(ring.push(s, s));
        }
        for _ in 0..8192 {
            st.engine_frame(&ring, &shared);
        }
        assert_eq!(st.tuner.reading(), revaanp_dsp::tuner::Reading::default());
        assert_eq!(
            revaanp_dsp::tuner::Reading::decode(shared.tuner.load(Ordering::Relaxed)),
            revaanp_dsp::tuner::Reading::default()
        );
    }

    #[test]
    fn cmd_queue_roundtrip() {
        let q = CmdQueue::new();
        assert!(q.take().is_some());
        q.push(Cmd::Tap { prev: 1, now: 2 });
        let mut got = q.take().expect("fila disponível");
        assert!(matches!(
            got.pop_front(),
            Some(Cmd::Tap { prev: 1, now: 2 })
        ));
        assert!(got.pop_front().is_none());
        // Fila esvaziada pelo take anterior: continua utilizável.
        q.push(Cmd::Beep);
        assert!(q.take().is_some());
    }
}
