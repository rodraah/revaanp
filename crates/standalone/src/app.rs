//! App eframe do standalone: tela de config de áudio + tela principal (Rig).
//!
//! O [`Rig`] (revaanp-ui) é o dono dos parâmetros na thread de UI; o motor de
//! áudio tem seu próprio `Chain` dentro do callback de saída, alimentado por
//! comandos ([`Cmd`]) enfileirados a cada frame por [`RevaanpApp::sync_audio`].
//! O caminho de áudio nunca bloqueia; comandos pendentes ficam p/ o próximo
//! bloco.
//!
//! A última config de áudio fica em [`crate::config`]: ao abrir, o app
//! reconecta sozinho e vai direto p/ o rig; se algo da config não existir mais
//! (device/taxa), cai na tela de config já preenchida com o motivo.

use crate::audio::{
    available_host_ids, beep_transient, connect, default_rate_idx, list_devices, Cmd, DeviceDesc,
    DeviceSel, EngineHandle, Params, TestHandle,
};
use crate::config::{self, AudioConfig};
use cpal::HostId;
use egui::{Color32, RichText};
use revaanp_dsp::tuner::Reading;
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
        Box::new(|cc| {
            // Mesma pele do editor do plugin (paleta, Plex, espaçamento).
            revaanp_ui::style::install(&cc.egui_ctx);
            Ok(Box::new(RevaanpApp::new()) as Box<dyn eframe::App>)
        }),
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

/// Seleção resolvida a partir da config salva (índices da enumeração atual).
#[derive(Debug, Clone, PartialEq, Eq)]
struct Resolved {
    in_sel: usize,
    in_rate: usize,
    out_sel: usize,
    out_rate: usize,
    buf_sel: usize,
    /// Itens salvos que não existem mais (vazio ⇒ config aplicável).
    faltando: Vec<String>,
}

/// Host embutido no id de um dispositivo salvo (o `DeviceId` carrega o host).
fn host_of(device_id: &str) -> Option<HostId> {
    device_id.parse::<cpal::DeviceId>().ok().map(|i| i.host())
}

/// Casa a config salva com a enumeração atual — por id e por taxa, porque os
/// índices mudam entre sessões. `cur` é o ponto de partida (o padrão já
/// escolhido por `refresh_devices`), mantido quando o item salvo sumiu.
fn resolve_saved(
    saved: &AudioConfig,
    in_devices: &[DeviceDesc],
    out_devices: &[DeviceDesc],
    buf_opts: &[Option<u32>],
    cur: &Resolved,
) -> Resolved {
    let mut r = Resolved {
        buf_sel: 0,
        faltando: Vec::new(),
        ..cur.clone()
    };
    match config::device_index(out_devices, &saved.out_id) {
        Some(i) => {
            r.out_sel = i;
            match config::rate_index(&out_devices[i].rates, saved.out_rate) {
                Some(rate) => r.out_rate = rate,
                None => r
                    .faltando
                    .push(format!("taxa de saída {} Hz", saved.out_rate)),
            }
        }
        None => r.faltando.push(format!("saída \"{}\"", saved.out_display)),
    }
    match config::device_index(in_devices, &saved.in_id) {
        Some(i) => {
            r.in_sel = i;
            match config::rate_index(&in_devices[i].rates, saved.in_rate) {
                Some(rate) => r.in_rate = rate,
                None => r
                    .faltando
                    .push(format!("taxa de entrada {} Hz", saved.in_rate)),
            }
        }
        None => r.faltando.push(format!("entrada \"{}\"", saved.in_display)),
    }
    // Buffer fora da lista (arquivo antigo/editado) cai no "Padrão", sem drama:
    // não é motivo para deixar de reconectar.
    r.buf_sel = config::buffer_index(buf_opts, saved.buffer).unwrap_or(0);
    r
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
            return app;
        }
        app.refresh_devices();
        // Última config salva: reconecta sozinho e abre o rig. Qualquer item que
        // não exista mais (device desplugado, taxa extinta) cai na tela de
        // config com o motivo, com o que deu p/ recuperar já selecionado.
        if let Some(saved) = config::load() {
            match app.apply_saved(&saved) {
                Ok(()) => app.do_connect(),
                Err(why) => app.cfg_error = format!("config salva ignorada — {why}"),
            }
        }
        app
    }

    /// Aplica a config salva na seleção atual — por id e por taxa, já que os
    /// índices da enumeração mudam entre sessões. `Err` lista o que sumiu.
    fn apply_saved(&mut self, saved: &AudioConfig) -> Result<(), String> {
        // O host vem embutido no id do dispositivo salvo.
        if let Some(h) = host_of(&saved.out_id).and_then(|h| self.hosts.iter().position(|x| *x == h))
        {
            if h != self.host_sel {
                self.host_sel = h;
                self.refresh_devices();
            }
        }
        let cur = Resolved {
            in_sel: self.in_sel,
            in_rate: self.in_rate,
            out_sel: self.out_sel,
            out_rate: self.out_rate,
            buf_sel: self.buf_sel,
            faltando: Vec::new(),
        };
        let r = resolve_saved(saved, &self.in_devices, &self.out_devices, &BUF_OPTIONS, &cur);
        self.in_sel = r.in_sel;
        self.in_rate = r.in_rate;
        self.out_sel = r.out_sel;
        self.out_rate = r.out_rate;
        self.buf_sel = r.buf_sel;
        if r.faltando.is_empty() {
            Ok(())
        } else {
            Err(format!("{} indisponível(is) agora", r.faltando.join(", ")))
        }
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
                let warn = h.in_warn.clone();
                if let Some(w) = &warn {
                    msg.push_str("\naviso: ");
                    msg.push_str(w);
                }
                self.cfg_info = msg;
                self.engine = Some(h);
                // Motor novo: força reenvio de amp/IR no próximo frame.
                self.last_amp = "\0(forçar)".to_string();
                self.last_ir = "\0(forçar)".to_string();
                self.audio_note.clear();
                // O rig não mostra `cfg_info`: repete o aviso da entrada lá.
                if let Some(w) = warn {
                    self.audio_note = format!("aviso: {w}");
                }
                self.view = View::Main;
                // Guarda a seleção p/ reconectar sozinho na próxima abertura.
                let cfg = AudioConfig {
                    in_id: in_sel.id.clone(),
                    in_display: in_sel.display.clone(),
                    in_rate,
                    out_id: out_sel.id.clone(),
                    out_display: out_sel.display.clone(),
                    out_rate,
                    buffer: BUF_OPTIONS[self.buf_sel],
                };
                if let Err(e) = config::save(&cfg) {
                    self.audio_note = format!("não consegui salvar a config de áudio — {e}");
                }
            }
            Err(e) => self.cfg_error = e,
        }
    }

    fn do_disconnect(&mut self) {
        self.engine = None;
        self.last_tap = None;
        self.cfg_info = "áudio desconectado".to_string();
        // Desconectar é uma escolha: o próximo start não reconecta sozinho.
        config::clear();
    }

    fn do_test(&mut self) {
        self.cfg_error.clear();
        if let Some(e) = &self.engine {
            e.beep();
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

    /// Tap-tempo no delay do motor via comando. O motor aplica o par
    /// (anterior, atual) em quadros do relógio monotônico e estima o BPM.
    fn do_tap(&mut self) {
        let Some(e) = &self.engine else {
            self.audio_note = "conecte o áudio primeiro".to_string();
            return;
        };
        let now = e.shared.clock.load(Ordering::Relaxed);
        let prev = self.last_tap.unwrap_or(now);
        e.tap(prev, now);
        self.last_tap = Some(now);
        self.audio_note = "tap registrado".to_string();
    }

    /// Espelha o Rig no motor por comandos (aplicados no início do bloco de
    /// saída). Parâmetros vão todo frame (scalars, sem alocação); amp e IR só
    /// quando o caminho muda (clonagem/leitura de disco fora da thread de
    /// áudio).
    fn sync_audio(&mut self) {
        let Some(e) = &self.engine else {
            return;
        };
        e.shared
            .tuner_enabled
            .store(self.rig.tuner_enabled, Ordering::Relaxed);
        e.cmds.push(Cmd::Params(Params::from_chain(&self.rig.dsp)));
        if self.last_amp != self.rig.current.amp_path {
            self.last_amp = self.rig.current.amp_path.clone();
            let models = Box::new([
                self.rig.dsp.lanes[0].amp.clone(),
                self.rig.dsp.lanes[1].amp.clone(),
            ]);
            e.cmds.push(Cmd::Amp(models));
        }
        if self.last_ir != self.rig.current.ir_path {
            self.last_ir = self.rig.current.ir_path.clone();
            if !self.rig.current.ir_path.is_empty() {
                match revaanp_ui::wav_ir_44100(&self.rig.current.ir_path) {
                    Ok(taps) => {
                        e.cmds.push(Cmd::Ir(taps));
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
        if let Ok(mut slot) = e.shared.stream_error.try_lock() {
            if let Some(err) = slot.take() {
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
                            e.beep();
                            self.audio_note = "tom de 440 Hz por 1 s na saída".to_string();
                        }
                    }
                    if let Some(e) = &self.engine {
                        let t = e.shared.clock.load(Ordering::Relaxed) as f64 / ENGINE_SR as f64;
                        let drop = e.shared.in_dropped.load(Ordering::Relaxed);
                        let hold = e.shared.in_held.load(Ordering::Relaxed);
                        let resync = e.shared.in_resync.load(Ordering::Relaxed);
                        let depth = e.shared.in_depth.load(Ordering::Relaxed);
                        let lat = depth as f64 * 1000.0 / e.in_rate.max(1) as f64;
                        ui.label(format!(
                            "t={t:.1}s · anel {lat:.1}ms · perdas in:{drop}/{hold} · resync:{resync}"
                        ));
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
        self.rig.tuner = if self.rig.tuner_enabled {
            match &self.engine {
                Some(e) => Reading::decode(e.shared.tuner.load(Ordering::Relaxed)),
                None => Reading::default(),
            }
        } else {
            Reading::default()
        };
        revaanp_ui::show(ctx, &mut self.rig);
        self.sync_audio();
        self.poll_stream_error();
        ctx.request_repaint_after(Duration::from_millis(250));
    }
}

impl eframe::App for RevaanpApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // O eframe reaplica o tema do sistema; o estilo do app é reafirmado
        // todo frame (as fontes entram uma vez só, ver `revaanp_ui::style`).
        revaanp_ui::style::install(ctx);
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

#[cfg(test)]
mod tests {
    use super::*;

    const BUF: [Option<u32>; 3] = [None, Some(256), Some(512)];

    fn dev(id: &str, rates: &[u32]) -> DeviceDesc {
        DeviceDesc {
            id: id.to_string(),
            display: format!("Dev {id}"),
            is_default: false,
            rates: rates.to_vec(),
            default_rate: rates.first().copied().unwrap_or(44100),
            summary: String::new(),
        }
    }

    fn saved() -> AudioConfig {
        AudioConfig {
            in_id: "alsa:hw:1,0".to_string(),
            in_display: "Dev alsa:hw:1,0".to_string(),
            in_rate: 48000,
            out_id: "alsa:hw:0,0".to_string(),
            out_display: "Dev alsa:hw:0,0".to_string(),
            out_rate: 44100,
            buffer: Some(256),
        }
    }

    fn cur() -> Resolved {
        Resolved {
            in_sel: 0,
            in_rate: 0,
            out_sel: 0,
            out_rate: 0,
            buf_sel: 0,
            faltando: Vec::new(),
        }
    }

    /// Config salva casa por id e por taxa — não por posição na lista.
    #[test]
    fn resolve_casa_por_id_e_taxa() {
        let ins = [dev("alsa:hw:1,0", &[44100, 48000])];
        let outs = [
            dev("alsa:hw:9,9", &[44100]),
            dev("alsa:hw:0,0", &[44100, 48000]),
        ];
        let r = resolve_saved(&saved(), &ins, &outs, &BUF, &cur());
        assert_eq!((r.in_sel, r.in_rate), (0, 1));
        assert_eq!((r.out_sel, r.out_rate), (1, 0));
        assert_eq!(r.buf_sel, 1);
        assert!(r.faltando.is_empty());
    }

    /// Device sumido ou taxa extinta viram aviso (e a tela de config abre).
    #[test]
    fn resolve_avisa_device_e_taxa_que_sumiram() {
        let ins = [dev("placa-nova", &[48000])];
        let outs = [dev("alsa:hw:0,0", &[48000])];
        let r = resolve_saved(&saved(), &ins, &outs, &BUF, &cur());
        // A saída existe, mas 44100 Hz não: mantém o índice atual.
        assert_eq!((r.out_sel, r.out_rate), (0, 0));
        assert_eq!(r.faltando.len(), 2, "{:?}", r.faltando);
        assert!(r.faltando.iter().any(|f| f.contains("entrada")));
        assert!(r.faltando.iter().any(|f| f.contains("44100")));
    }

    /// Buffer desconhecido não impede reconectar: cai no "Padrão".
    #[test]
    fn resolve_buffer_desconhecido_cai_no_padrao() {
        let mut s = saved();
        s.buffer = Some(64);
        let ins = [dev("alsa:hw:1,0", &[48000])];
        let outs = [dev("alsa:hw:0,0", &[44100])];
        let r = resolve_saved(&s, &ins, &outs, &BUF, &cur());
        assert_eq!(r.buf_sel, 0);
        assert!(r.faltando.is_empty());
    }
}
