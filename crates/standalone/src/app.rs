//! App eframe do standalone: tela de config de áudio + tela principal (Rig).
//!
//! O [`Rig`] (revaanp-ui) é o dono dos parâmetros na thread de UI; o motor de
//! áudio tem seu próprio [`Chain`] (atrás de `Mutex`) alimentado a cada frame
//! por [`RevaanpApp::sync_audio`]. Cadeia quente nunca bloqueia: os callbacks
//! usam `try_lock`.

use crate::audio::{
    available_host_ids, beep_on_engine, beep_transient, connect, default_rate_idx, list_devices,
    DeviceDesc, DeviceSel, EngineHandle, TestHandle,
};
use cpal::HostId;
use egui::{Color32, RichText};
use revaanp_dsp::ENGINE_SR;
use revaanp_ui::Rig;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

pub fn run() {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([1120.0, 780.0]),
        ..Default::default()
    };
    if let Err(e) = eframe::run_native(
        "Revaanp",
        options,
        Box::new(|_cc| Ok(Box::new(RevaanpApp::new()) as Box<dyn eframe::App>)),
    ) {
        eprintln!("revaanp: falha ao abrir a janela: {e}");
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum View {
    Config,
    Main,
}

const BUF_OPTIONS: [Option<u32>; 8] = [
    None,
    Some(64),
    Some(128),
    Some(256),
    Some(512),
    Some(1024),
    Some(2048),
    Some(4096),
];

fn buf_label(b: Option<u32>) -> String {
    match b {
        None => "Padrão".to_string(),
        Some(n) => format!("{n}"),
    }
}

struct RevaanpApp {
    view: View,
    hosts: Vec<HostId>,
    host_sel: usize,
    in_devices: Vec<DeviceDesc>,
    in_sel: usize,
    in_rate: usize,
    out_devices: Vec<DeviceDesc>,
    out_sel: usize,
    out_rate: usize,
    buf_sel: usize,
    cfg_error: String,
    cfg_info: String,
    rig: Rig,
    engine: Option<EngineHandle>,
    test: Option<TestHandle>,
    last_amp: String,
    last_ir: String,
    last_tap: Option<u64>,
    audio_note: String,
}

impl RevaanpApp {
    fn new() -> Self {
        let hosts = available_host_ids();
        let mut rig = Rig::new();
        rig.set_sr(ENGINE_SR);
        let mut app = Self {
            view: View::Config,
            hosts,
            host_sel: 0,
            in_devices: Vec::new(),
            in_sel: 0,
            in_rate: 0,
            out_devices: Vec::new(),
            out_sel: 0,
            out_rate: 0,
            buf_sel: 0,
            cfg_error: String::new(),
            cfg_info: String::new(),
            rig,
            engine: None,
            test: None,
            last_amp: String::new(),
            last_ir: String::new(),
            last_tap: None,
            audio_note: String::new(),
        };
        if app.hosts.is_empty() {
            app.cfg_error = "nenhum backend de áudio disponível neste sistema".to_string();
        } else {
            app.refresh_devices();
        }
        app
    }

    fn host(&self) -> Option<HostId> {
        self.hosts.get(self.host_sel).copied()
    }

    /// Re-enumera dispositivos do host atual, preservando a seleção por nome.
    fn refresh_devices(&mut self) {
        let Some(h) = self.host() else {
            return;
        };
        let keep_in = self.in_devices.get(self.in_sel).map(|d| d.id.clone());
        let keep_out = self.out_devices.get(self.out_sel).map(|d| d.id.clone());
        self.in_devices = list_devices(h, true);
        self.out_devices = list_devices(h, false);
        self.in_sel = keep_in
            .and_then(|n| self.in_devices.iter().position(|d| d.id == n))
            .unwrap_or_else(|| {
                self.in_devices
                    .iter()
                    .position(|d| d.is_default)
                    .unwrap_or(0)
            });
        self.out_sel = keep_out
            .and_then(|n| self.out_devices.iter().position(|d| d.id == n))
            .unwrap_or_else(|| {
                self.out_devices
                    .iter()
                    .position(|d| d.is_default)
                    .unwrap_or(0)
            });
        self.in_rate = self
            .in_devices
            .get(self.in_sel)
            .map(|d| default_rate_idx(&d.rates, d.default_rate))
            .unwrap_or(0);
        self.out_rate = self
            .out_devices
            .get(self.out_sel)
            .map(|d| default_rate_idx(&d.rates, d.default_rate))
            .unwrap_or(0);
        if self.in_devices.is_empty() && self.out_devices.is_empty() {
            self.cfg_error = format!(
                "nenhum dispositivo no host {} (verifique ALSA/PipeWire)",
                h.name()
            );
        }
    }

    fn do_connect(&mut self) {
        self.cfg_error.clear();
        let (Some(in_d), Some(out_d)) = (
            self.in_devices.get(self.in_sel),
            self.out_devices.get(self.out_sel),
        ) else {
            self.cfg_error = "selecione os dispositivos de entrada e saída".to_string();
            return;
        };
        let in_rate = in_d
            .rates
            .get(self.in_rate)
            .copied()
            .unwrap_or(in_d.default_rate);
        let out_rate = out_d
            .rates
            .get(self.out_rate)
            .copied()
            .unwrap_or(out_d.default_rate);
        let in_sel = DeviceSel {
            id: in_d.id.clone(),
            display: in_d.display.clone(),
        };
        let out_sel = DeviceSel {
            id: out_d.id.clone(),
            display: out_d.display.clone(),
        };
        match connect(
            &in_sel,
            &out_sel,
            in_rate,
            out_rate,
            BUF_OPTIONS[self.buf_sel],
        ) {
            Ok(h) => {
                let mut msg = format!(
                    "conectado: {} ({} Hz) → {} ({} Hz)",
                    h.in_label, h.in_rate, h.out_label, h.out_rate
                );
                if let Some(w) = &h.in_warn {
                    msg.push_str("\naviso: ");
                    msg.push_str(w);
                }
                self.cfg_info = msg;
                self.engine = Some(h);
                // Motor novo: força reenvio de amp/IR no próximo frame.
                self.last_amp = "\0(forçar)".to_string();
                self.last_ir = "\0(forçar)".to_string();
                self.audio_note.clear();
                self.view = View::Main;
            }
            Err(e) => self.cfg_error = e,
        }
    }

    fn do_disconnect(&mut self) {
        self.engine = None;
        self.last_tap = None;
        self.cfg_info = "áudio desconectado".to_string();
    }

    fn do_test(&mut self) {
        self.cfg_error.clear();
        if let Some(e) = &self.engine {
            beep_on_engine(&e.shared);
            self.cfg_info = "tom de 440 Hz por 1 s na saída".to_string();
        } else {
            let Some(out_d) = self.out_devices.get(self.out_sel) else {
                self.cfg_error = "selecione o dispositivo de saída".to_string();
                return;
            };
            let out_rate = out_d
                .rates
                .get(self.out_rate)
                .copied()
                .unwrap_or(out_d.default_rate);
            let sel = DeviceSel {
                id: out_d.id.clone(),
                display: out_d.display.clone(),
            };
            match beep_transient(&sel, out_rate, BUF_OPTIONS[self.buf_sel]) {
                Ok(h) => {
                    self.cfg_info = format!("tocando 440 Hz por 1 s em \"{}\"…", h.label);
                    self.test = Some(h);
                }
                Err(e) => self.cfg_error = e,
            }
        }
    }

    /// Tap-tempo no delay do motor, com o relógio monotônico de quadros.
    /// [`revaanp_dsp::Delay::tap_tempo`] guarda o último instante num
    /// `thread_local`; todas as chamadas partem daqui (thread de UI), e cada
    /// via recebe o par (anterior, atual) p/ estimar o mesmo BPM.
    fn do_tap(&mut self) {
        let Some(e) = &self.engine else {
            self.audio_note = "conecte o áudio primeiro".to_string();
            return;
        };
        let now = e.shared.clock.load(Ordering::Relaxed);
        if let Ok(mut st) = e.shared.state.lock() {
            for lane in st.chain.lanes.iter_mut() {
                if let Some(p) = self.last_tap {
                    lane.delay.tap_tempo(p);
                }
                lane.delay.tap_tempo(now);
            }
        }
        self.last_tap = Some(now);
        self.audio_note = "tap registrado".to_string();
    }

    /// Espelha rig.dsp (já sincronizado pelo `show`) no Chain do motor.
    /// Amp (Modelo) é clonado e IR é recarregado só quando o caminho muda.
    fn sync_audio(&mut self) {
        let Some(e) = &self.engine else {
            return;
        };
        let Ok(mut st) = e.shared.state.lock() else {
            return;
        };
        let src = &self.rig.dsp;
        let dst = &mut st.chain;
        dst.util.input_db = src.util.input_db;
        dst.util.output_db = src.util.output_db;
        dst.util.gate_thr = src.util.gate_thr;
        dst.util.stereo = src.util.stereo;
        dst.cab.on = src.cab.on;
        dst.cab.level_db = src.cab.level_db;
        dst.cab.lowcut = src.cab.lowcut;
        dst.cab.highcut = src.cab.highcut;
        dst.cab.room_send = src.cab.room_send;
        dst.cab.room_size = src.cab.room_size;
        let sr = self.rig.sr;
        for i in 0..2 {
            let s = &src.lanes[i];
            let d = &mut dst.lanes[i];
            d.amp_on = s.amp_on;
            d.eq.low_freq = s.eq.low_freq;
            d.eq.low_gain = s.eq.low_gain;
            d.eq.mid_freq = s.eq.mid_freq;
            d.eq.mid_gain = s.eq.mid_gain;
            d.eq.mid_q = s.eq.mid_q;
            d.eq.high_freq = s.eq.high_freq;
            d.eq.high_gain = s.eq.high_gain;
            d.eq.update(sr);
            d.ir_level = s.ir_level;
            d.update_cab_filters(
                self.rig.current.cab_lowcut,
                self.rig.current.cab_highcut,
                sr,
            );
            d.room.send = s.room.send;
            if d.room.size != s.room.size {
                d.room.set_size(s.room.size);
            }
            d.delay.on = s.delay.on;
            d.delay.sync = s.delay.sync;
            d.delay.pingpong = s.delay.pingpong;
            d.delay.time_ms = s.delay.time_ms;
            d.delay.beats = s.delay.beats;
            d.delay.feedback = s.delay.feedback;
            d.delay.mix = s.delay.mix;
            d.delay.set_tone(s.delay.tone);
            if d.reverb.mode != s.reverb.mode {
                d.reverb.mode = s.reverb.mode;
                d.reverb.reset();
            }
            d.reverb.on = s.reverb.on;
            d.reverb.mix = s.reverb.mix;
            d.reverb.predelay_ms = s.reverb.predelay_ms;
            d.reverb.decay = s.reverb.decay;
            d.reverb.lowcut = s.reverb.lowcut;
            d.reverb.highcut = s.reverb.highcut;
            d.gate.threshold_db = s.gate.threshold_db;
        }
        if self.last_amp != self.rig.current.amp_path {
            self.last_amp = self.rig.current.amp_path.clone();
            for i in 0..2 {
                dst.lanes[i].amp = src.lanes[i].amp.clone();
            }
        }
        if self.last_ir != self.rig.current.ir_path {
            self.last_ir = self.rig.current.ir_path.clone();
            if !self.rig.current.ir_path.is_empty() {
                match revaanp_ui::wav_mono_44100(&self.rig.current.ir_path) {
                    Ok(mut taps) => {
                        if taps.len() > 16384 {
                            taps.truncate(16384);
                        }
                        for l in dst.lanes.iter_mut() {
                            l.ir.set(&taps);
                        }
                    }
                    Err(err) => {
                        self.audio_note = format!("IR: {err}");
                    }
                }
            }
        }
    }

    /// Lê (e limpa) o erro de stream p/ exibir.
    fn poll_stream_error(&mut self) {
        let Some(e) = &self.engine else {
            return;
        };
        if let Ok(mut st) = e.shared.state.lock() {
            if let Some(err) = st.stream_error.take() {
                self.audio_note = format!("erro de áudio — {err}");
            }
        }
    }
}

/// ComboBox p/ índice; devolve `true` se a seleção mudou.
fn combo_idx(ui: &mut egui::Ui, id: &str, label: &str, cur: &mut usize, opts: &[String]) -> bool {
    let txt = opts
        .get(*cur)
        .cloned()
        .unwrap_or_else(|| "(nenhum)".to_string());
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.label(label);
        egui::ComboBox::from_id_salt(id)
            .selected_text(txt)
            .show_ui(ui, |ui| {
                for (i, o) in opts.iter().enumerate() {
                    changed |= ui.selectable_value(cur, i, o).changed();
                }
            });
    });
    changed
}

impl RevaanpApp {
    fn show_config(&mut self, ctx: &egui::Context) {
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.heading("Revaanp — Áudio");
            ui.label("Escolha os dispositivos e conecte para abrir o rig.");
            ui.separator();

            let host_names: Vec<String> = self.hosts.iter().map(|h| h.name().to_string()).collect();
            if combo_idx(ui, "host", "Host", &mut self.host_sel, &host_names) {
                self.refresh_devices();
            }
            if ui.button("⟳ Atualizar dispositivos").clicked() {
                self.refresh_devices();
            }
            ui.separator();

            // Entrada
            let in_names: Vec<String> = self
                .in_devices
                .iter()
                .map(|d| {
                    if d.is_default {
                        format!("{} (padrão)", d.display)
                    } else {
                        d.display.clone()
                    }
                })
                .collect();
            if combo_idx(ui, "in_dev", "Entrada", &mut self.in_sel, &in_names) {
                self.in_rate = self
                    .in_devices
                    .get(self.in_sel)
                    .map(|d| default_rate_idx(&d.rates, d.default_rate))
                    .unwrap_or(0);
            }
            if let Some(d) = self.in_devices.get(self.in_sel) {
                let rates: Vec<String> = d.rates.iter().map(|r| format!("{r} Hz")).collect();
                combo_idx(ui, "in_rate", "Taxa (entrada)", &mut self.in_rate, &rates);
                ui.label(&d.summary);
            }

            // Saída
            let out_names: Vec<String> = self
                .out_devices
                .iter()
                .map(|d| {
                    if d.is_default {
                        format!("{} (padrão)", d.display)
                    } else {
                        d.display.clone()
                    }
                })
                .collect();
            if combo_idx(ui, "out_dev", "Saída", &mut self.out_sel, &out_names) {
                self.out_rate = self
                    .out_devices
                    .get(self.out_sel)
                    .map(|d| default_rate_idx(&d.rates, d.default_rate))
                    .unwrap_or(0);
            }
            if let Some(d) = self.out_devices.get(self.out_sel) {
                let rates: Vec<String> = d.rates.iter().map(|r| format!("{r} Hz")).collect();
                combo_idx(ui, "out_rate", "Taxa (saída)", &mut self.out_rate, &rates);
                ui.label(&d.summary);
            }

            let buf_names: Vec<String> = BUF_OPTIONS.iter().map(|b| buf_label(*b)).collect();
            combo_idx(ui, "buf", "Buffer", &mut self.buf_sel, &buf_names);
            ui.label("Buffer “Padrão” deixa a decisão com o sistema.");
            ui.separator();

            ui.horizontal(|ui| {
                let label = if self.engine.is_some() {
                    "Reconectar"
                } else {
                    "Conectar"
                };
                if ui.button(label).clicked() {
                    self.do_connect();
                }
                if self.engine.is_some() && ui.button("Desconectar").clicked() {
                    self.do_disconnect();
                }
                if ui.button("Testar (440 Hz)").clicked() {
                    self.do_test();
                }
            });
            if self.engine.is_some() {
                ui.label("Alterou algo? Clique Reconectar para aplicar.");
            }
            if !self.cfg_info.is_empty() {
                ui.label(&self.cfg_info);
            }
            if !self.cfg_error.is_empty() {
                ui.label(RichText::new(&self.cfg_error).color(Color32::LIGHT_RED));
            }
            ui.separator();
            ui.label(format!(
                "Motor interno: {} Hz (reamostragem automática)",
                ENGINE_SR
            ));
        });
    }

    fn show_main(&mut self, ctx: &egui::Context) {
        let go_config = {
            let mut go = false;
            egui::TopBottomPanel::top("standalone_top").show(ctx, |ui| {
                ui.horizontal(|ui| {
                    if ui.button("Áudio…").clicked() {
                        go = true;
                    }
                    if ui.button("Tap tempo").clicked() {
                        self.do_tap();
                    }
                    if ui.button("Testar (440 Hz)").clicked() {
                        if let Some(e) = &self.engine {
                            beep_on_engine(&e.shared);
                            self.audio_note = "tom de 440 Hz por 1 s na saída".to_string();
                        }
                    }
                    if let Some(e) = &self.engine {
                        let t = e.shared.clock.load(Ordering::Relaxed) as f64 / ENGINE_SR as f64;
                        let drop = e.shared.in_dropped.load(Ordering::Relaxed);
                        let hold = e.shared.in_held.load(Ordering::Relaxed);
                        let og = e.shared.out_glitch.load(Ordering::Relaxed);
                        let ig = e.shared.in_glitch.load(Ordering::Relaxed);
                        ui.label(format!("t={t:.1}s · perdas in:{drop}/{hold} out:{og}/{ig}"));
                    }
                });
                if !self.audio_note.is_empty() {
                    ui.label(RichText::new(&self.audio_note).color(Color32::YELLOW));
                }
            });
            go
        };
        if go_config {
            self.view = View::Config;
            return;
        }
        revaanp_ui::show(ctx, &mut self.rig);
        self.sync_audio();
        self.poll_stream_error();
        ctx.request_repaint_after(Duration::from_millis(250));
    }
}

impl eframe::App for RevaanpApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if self
            .test
            .as_ref()
            .is_some_and(|t| Instant::now() >= t.until)
        {
            self.test = None;
            self.cfg_info = "teste concluído".to_string();
        }
        if self.test.is_some() {
            ctx.request_repaint_after(Duration::from_millis(200));
        }
        match self.view {
            View::Config => self.show_config(ctx),
            View::Main => self.show_main(ctx),
        }
    }
}
