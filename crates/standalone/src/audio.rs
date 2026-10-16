//! Camada de áudio do standalone: enumeração de dispositivos, streams cpal,
//! reamostragem e o motor DSP compartilhado.
//!
//! O motor ([`revaanp_dsp::Chain`]) roda fixo a 44100 Hz
//! ([`revaanp_dsp::ENGINE_SR`]). Dispositivos podem operar em outras taxas; a
//! conversão device<->motor usa interpolação linear com estados persistentes,
//! independentes por direção (entrada e saída).
//!
//! Entrada e saída são streams cpal separados (podem ser devices diferentes).
//! O callback de entrada empurra quadros p/ uma FIFO; o de saída consome a
//! FIFO, reamostra p/ 44100, processa o [`Chain`] quadro a quadro e reamostra
//! p/ a taxa do dispositivo. Nada é alocado no caminho quente: FIFO e estados
//! são pré-alocados; os callbacks usam `try_lock` (em contenção, a entrada
//! descarta o período e a saída emite silêncio).

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{
    BufferSize, DeviceId, FromSample, HostId, Sample, SampleFormat, SizedSample, Stream,
    StreamConfig,
};
use revaanp_dsp::{Chain, ENGINE_SR};
use std::sync::atomic::{AtomicU64, Ordering};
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

/// Contadores e motor compartilhados entre UI e callbacks.
pub struct Shared {
    pub state: Mutex<EngineState>,
    /// Quadros do motor processados (44100/s enquanto a saída roda). Relógio
    /// monotônico p/ tap-tempo.
    pub clock: AtomicU64,
    /// Quadros de entrada descartados (FIFO cheia).
    pub in_dropped: AtomicU64,
    /// Quadros do motor gerados sem dados novos na entrada.
    pub in_held: AtomicU64,
    /// Períodos de saída com `try_lock` falho (silêncio emitido).
    pub out_glitch: AtomicU64,
    /// Períodos de entrada com `try_lock` falho (período descartado).
    pub in_glitch: AtomicU64,
}

/// Motor + FIFOs + estados de reamostragem. Pré-alocado em [`EngineState::new`].
pub struct EngineState {
    pub chain: Chain,
    // FIFO de entrada em taxa do dispositivo (quadros estéreo intercalados).
    fifo: Vec<f32>,
    fifo_cap: usize,
    fifo_r: usize,
    fifo_w: usize,
    fifo_len: usize,
    last_l: f32,
    last_r: f32,
    // Reamostrador entrada (device -> motor).
    in_step: f64,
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
    pub test_left: u64,
    test_phase: f64,
    /// Primeiro erro de stream desde a última leitura da UI.
    pub stream_error: Option<String>,
}

impl EngineState {
    pub fn new(in_rate: u32, out_rate: u32) -> Self {
        let mut chain = Chain::new();
        chain.set_sr(ENGINE_SR);
        // ~1 s de áudio de entrada; cheio => descarta o mais antigo.
        let cap = (in_rate.max(8000) as usize).max(64);
        Self {
            chain,
            fifo: vec![0.0; cap * 2],
            fifo_cap: cap,
            fifo_r: 0,
            fifo_w: 0,
            fifo_len: 0,
            last_l: 0.0,
            last_r: 0.0,
            in_step: in_rate as f64 / MOTOR_SR,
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
            stream_error: None,
        }
    }

    /// Empurra um quadro (taxa do dispositivo). Retorna `true` se descartou o
    /// mais antigo (FIFO cheia).
    fn push_input(&mut self, l: f32, r: f32) -> bool {
        let mut dropped = false;
        if self.fifo_len == self.fifo_cap {
            self.fifo_r = (self.fifo_r + 1) % self.fifo_cap;
            self.fifo_len -= 1;
            dropped = true;
        }
        let p = self.fifo_w * 2;
        self.fifo[p] = l;
        self.fifo[p + 1] = r;
        self.fifo_w = (self.fifo_w + 1) % self.fifo_cap;
        self.fifo_len += 1;
        dropped
    }

    /// Próximo quadro (taxa do dispositivo); vazia => repete o último.
    fn pop_input(&mut self) -> (f32, f32) {
        if self.fifo_len == 0 {
            return (self.last_l, self.last_r);
        }
        let p = self.fifo_r * 2;
        let v = (self.fifo[p], self.fifo[p + 1]);
        self.fifo_r = (self.fifo_r + 1) % self.fifo_cap;
        self.fifo_len -= 1;
        self.last_l = v.0;
        self.last_r = v.1;
        v
    }

    /// Um quadro do motor (44100 Hz): reamostra a entrada, processa o Chain.
    fn engine_frame(&mut self, shared: &Shared) -> (f32, f32) {
        let dry = self.fifo_len == 0;
        self.in_phase += self.in_step;
        while self.in_phase >= 1.0 {
            self.in_prev_l = self.in_cur_l;
            self.in_prev_r = self.in_cur_r;
            let (l, r) = self.pop_input();
            self.in_cur_l = l;
            self.in_cur_r = r;
            self.in_phase -= 1.0;
        }
        if dry {
            shared.in_held.fetch_add(1, Ordering::Relaxed);
        }
        let t = self.in_phase as f32;
        let l = self.in_prev_l + (self.in_cur_l - self.in_prev_l) * t;
        let r = self.in_prev_r + (self.in_cur_r - self.in_prev_r) * t;
        let (mut ol, mut or) = self.chain.process(l, r, ENGINE_SR);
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

// ---------------- callbacks (sem alocação no caminho quente) ----------------

fn run_input<T>(data: &[T], shared: &Arc<Shared>, channels: usize)
where
    T: SizedSample,
    f32: FromSample<T>,
{
    let Ok(mut st) = shared.state.try_lock() else {
        shared.in_glitch.fetch_add(1, Ordering::Relaxed);
        return;
    };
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
        if st.push_input(l, r) {
            dropped += 1;
        }
    }
    if dropped > 0 {
        shared.in_dropped.fetch_add(dropped, Ordering::Relaxed);
    }
}

fn run_output<T>(data: &mut [T], shared: &Arc<Shared>, channels: usize)
where
    T: SizedSample + FromSample<f32>,
{
    let silence = || T::from_sample(0.0);
    let Ok(mut st) = shared.state.try_lock() else {
        shared.out_glitch.fetch_add(1, Ordering::Relaxed);
        for s in data.iter_mut() {
            *s = silence();
        }
        return;
    };
    for frame in data.chunks_mut(channels.max(1)) {
        st.out_phase += st.out_step;
        while st.out_phase >= 1.0 {
            st.out_prev_l = st.out_cur_l;
            st.out_prev_r = st.out_cur_r;
            let (l, r) = st.engine_frame(shared);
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

/// Erro de stream: guarda mensagem p/ a UI ler (aloca só no erro, fora do
/// caminho quente).
fn err_fn(shared: &Arc<Shared>, label: &'static str) -> impl FnMut(cpal::Error) + Send + 'static {
    let shared = Arc::clone(shared);
    move |e: cpal::Error| {
        if let Ok(mut st) = shared.state.try_lock() {
            if st.stream_error.is_none() {
                st.stream_error = Some(format!("{label}: {e}"));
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
    pub in_label: String,
    pub out_label: String,
    pub in_rate: u32,
    pub out_rate: u32,
    /// Aviso não-fatal (ex.: entrada indisponível, saída segue com silêncio).
    pub in_warn: Option<String>,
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

fn build_output(
    device: &cpal::Device,
    fmt: SampleFormat,
    cfg: StreamConfig,
    shared: &Arc<Shared>,
    channels: usize,
) -> Result<Stream, String> {
    // Cada braço monomorfiza o callback p/ o tipo de amostra do device.
    macro_rules! arm {
        ($T:ty) => {{
            let sh = Arc::clone(shared);
            let eh = Arc::clone(&sh);
            device
                .build_output_stream::<$T, _, _>(
                    cfg.clone(),
                    move |data, _| run_output::<$T>(data, &sh, channels),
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
    channels: usize,
) -> Result<Stream, String> {
    macro_rules! arm {
        ($T:ty) => {{
            let sh = Arc::clone(shared);
            let eh = Arc::clone(&sh);
            device
                .build_input_stream::<$T, _, _>(
                    cfg.clone(),
                    move |data, _| run_input::<$T>(data, &sh, channels),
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
        state: Mutex::new(EngineState::new(in_rate, out_rate)),
        clock: AtomicU64::new(0),
        in_dropped: AtomicU64::new(0),
        in_held: AtomicU64::new(0),
        out_glitch: AtomicU64::new(0),
        in_glitch: AtomicU64::new(0),
    });
    let out_stream = build_output(&out_dev, out_fmt, out_cfg, &shared, out_ch)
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
            match build_input(&in_dev, in_fmt, in_cfg, &shared, in_ch) {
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
        in_label: in_sel.display.clone(),
        out_label: out_sel.display.clone(),
        in_rate,
        out_rate,
        in_warn,
    })
}

/// Liga o tom de teste no motor (440 Hz por 1 s na saída). Requer áudio ativo.
pub fn beep_on_engine(shared: &Arc<Shared>) {
    if let Ok(mut st) = shared.state.lock() {
        st.test_left = MOTOR_SR as u64;
        st.test_phase = 0.0;
    }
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
            beep_on_engine(&h.shared);
            std::thread::sleep(std::time::Duration::from_millis(millis));
            let s = &h.shared;
            println!(
                "smoke: clock={} quadros ({:.1} s) in_drop={} in_hold={} out_glitch={} in_glitch={} err={:?}",
                s.clock.load(Ordering::Relaxed),
                s.clock.load(Ordering::Relaxed) as f64 / MOTOR_SR,
                s.in_dropped.load(Ordering::Relaxed),
                s.in_held.load(Ordering::Relaxed),
                s.out_glitch.load(Ordering::Relaxed),
                s.in_glitch.load(Ordering::Relaxed),
                s.state.lock().ok().and_then(|st| st.stream_error.clone()),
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
