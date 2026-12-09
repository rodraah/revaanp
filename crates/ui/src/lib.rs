//! revaanp-ui: telas egui 0.31 compartilhadas (standalone + editor do plugin).
//! O host (standalone/plugin) possui um [`Rig`] e chama [`show`] todo frame.
//!
//! Estilo visual (paleta, tipografia, espaçamento) fica em [`style`]; os ícones
//! desenhados, em [`icons`]. Ver `docs/UI.md`.
use egui::{Context, Ui};
use icons::{Icon, IconButton};
use revaanp_dsp::tuner::{note_from_hz, Reading};
use revaanp_dsp::{Chain, Gen, Model};
use revaanp_preset::{Preset, PresetStore, RecentStore};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, TryRecvError};
use std::time::{Duration, Instant};

pub mod icons;
pub mod style;

fn cv_room(s: revaanp_preset::RoomSize) -> revaanp_dsp::RoomSize {
    match s {
        revaanp_preset::RoomSize::Small => revaanp_dsp::RoomSize::Small,
        revaanp_preset::RoomSize::Medium => revaanp_dsp::RoomSize::Medium,
        revaanp_preset::RoomSize::Large => revaanp_dsp::RoomSize::Large,
    }
}

fn cv_rmode(s: revaanp_preset::ReverbMode) -> revaanp_dsp::RoomMode {
    match s {
        revaanp_preset::ReverbMode::Hall => revaanp_dsp::RoomMode::Hall,
        revaanp_preset::ReverbMode::Plate => revaanp_dsp::RoomMode::Plate,
    }
}

fn cv_flavour(s: revaanp_preset::DriveFlavour) -> revaanp_dsp::Flavour {
    match s {
        revaanp_preset::DriveFlavour::Transparent => revaanp_dsp::Flavour::Transparent,
        revaanp_preset::DriveFlavour::Screamer => revaanp_dsp::Flavour::Screamer,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    PreFx,
    Amp,
    Cab,
    Delay,
    Reverb,
}

/// Estado serializável p/ undo/redo (espelha Preset + tela atual).
#[derive(Debug, Clone)]
pub struct Snap {
    pub preset: Preset,
    pub screen: Screen,
}

pub struct Rig {
    pub dsp: Chain,
    pub store: PresetStore,
    pub current: Preset,
    pub current_is_factory: bool,
    pub screen: Screen,
    pub amp_label: String,
    pub ir_label: String,
    /// Últimos amps/IRs escolhidos (persistidos entre sessões).
    pub recent: RecentStore,
    undo: Vec<Snap>,
    redo: Vec<Snap>,
    clean: Preset, // estado no momento do último push (p/ coalescer undo)
    dirty_since: Option<(Instant, u64)>,
    seq: u64,
    pub sr: f32, // taxa do host; motor amX segue 44100 + reamostra fora
    pub locked: HashSet<String>,
    pub lock_on: bool,
    pub status: String,
    /// Leitura do afinador publicada pelo host antes de [`show`] (`hz = 0` =
    /// sem sinal). Não é estado de preset: só exibição.
    pub tuner: Reading,
    /// O afinador só analisa áudio quando ativado; não é estado de preset.
    pub tuner_enabled: bool,
    last_tap: Option<Instant>,
    amp_dir_files: Vec<String>,
    amp_dir_pos: usize,
    ir_dir_files: Vec<String>,
    ir_dir_pos: usize,
    /// Seleção de arquivo em andamento (o diálogo roda em outra thread).
    pick: Option<PickJob>,
}

/// Qual arquivo o usuário pediu no seletor (define filtro e destino).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PickKind {
    Amp,
    Ir,
}

/// Pedido de seleção em andamento. O `rfd` bloqueia a thread que o chama, então
/// o diálogo roda numa thread própria e o resultado chega por este canal —
/// a UI nunca fica "não respondendo" enquanto a janela de arquivos está aberta.
struct PickJob {
    kind: PickKind,
    rx: Receiver<Option<PathBuf>>,
}

/// Abre o diálogo do sistema numa thread própria e devolve o pedido pendente.
fn spawn_pick(kind: PickKind) -> PickJob {
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        let dlg = rfd::FileDialog::new();
        let dlg = match kind {
            PickKind::Amp => dlg.add_filter("amX", AMP_EXTS),
            PickKind::Ir => dlg.add_filter("IR", IR_EXTS),
        };
        // Se o canal sumiu (UI fechou), o resultado é descartado.
        let _ = tx.send(dlg.pick_file());
    });
    PickJob { kind, rx }
}

impl Rig {
    pub fn new() -> Self {
        let store = PresetStore::new().unwrap_or_else(|_| PresetStore::empty());
        let mut r = Self::with_store(store);
        r.recent = RecentStore::new();
        r
    }

    /// `Rig` vazio, sem tocar no diretório de config do usuário. Para testes
    /// de outros crates (standalone/plugin) que exercitam a sincronia da UI.
    #[doc(hidden)]
    pub fn empty_for_tests() -> Self {
        Self::with_store(PresetStore::empty())
    }

    /// Constrói com um store já pronto (testes usam [`PresetStore::empty`]).
    fn with_store(store: PresetStore) -> Self {
        let current = store.factory.first().cloned().unwrap_or_default();
        let mut r = Self {
            dsp: Chain::new(),
            store,
            current: current.clone(),
            current_is_factory: true,
            screen: Screen::Amp,
            amp_label: "(nenhum)".into(),
            ir_label: "(nenhum)".into(),
            recent: RecentStore::empty(),
            undo: Vec::new(),
            redo: Vec::new(),
            clean: current,
            dirty_since: None,
            seq: 0,
            sr: 44100.0,
            locked: HashSet::new(),
            lock_on: false,
            status: String::new(),
            tuner: Reading::default(),
            tuner_enabled: false,
            last_tap: None,
            amp_dir_files: Vec::new(),
            amp_dir_pos: 0,
            ir_dir_files: Vec::new(),
            ir_dir_pos: 0,
            pick: None,
        };
        r.apply(&r.current.clone(), true);
        r.undo.clear();
        r
    }

    fn push_state(&mut self, s: Preset) {
        self.undo.push(Snap {
            preset: s,
            screen: self.screen,
        });
        if self.undo.len() > 100 {
            self.undo.remove(0);
        }
        self.redo.clear();
        self.clean = self.current.clone();
        self.dirty_since = None;
        self.seq += 1;
    }

    pub fn push_undo(&mut self) {
        let s = self.current.clone();
        self.push_state(s);
    }

    /// Chamado no fim do frame: coalesce edições contínuas (sliders).
    fn coalesce(&mut self) {
        if self.current == self.clean {
            self.dirty_since = None;
            return;
        }
        match self.dirty_since {
            None => {
                self.dirty_since = Some((Instant::now(), self.seq));
            }
            Some((t, sq)) if sq == self.seq && t.elapsed().as_secs_f32() > 1.5 => {
                let s = self.clean.clone();
                self.push_state(s);
            }
            Some(_) => {
                // push discreto no meio da edição: recomeça a contagem
                self.dirty_since = Some((Instant::now(), self.seq));
            }
        }
    }

    pub fn undo(&mut self) {
        if let Some(s) = self.undo.pop() {
            self.redo.push(Snap {
                preset: self.current.clone(),
                screen: self.screen,
            });
            self.apply(&s.preset, false);
            self.screen = s.screen;
            self.clean = self.current.clone();
            self.dirty_since = None;
            self.seq += 1;
        }
    }

    pub fn redo(&mut self) {
        if let Some(s) = self.redo.pop() {
            self.undo.push(Snap {
                preset: self.current.clone(),
                screen: self.screen,
            });
            self.apply(&s.preset, false);
            self.screen = s.screen;
            self.clean = self.current.clone();
            self.dirty_since = None;
            self.seq += 1;
        }
    }

    /// Carrega captura (amXData, legacy ou cru). Atualiza label + lista da
    /// pasta, sem mexer no bypass (`amp_on`); recall usa este caminho.
    pub fn load_amp(&mut self, path: &str) -> bool {
        let bytes = match std::fs::read(path) {
            Ok(b) => b,
            Err(e) => {
                self.status = format!("amp: {}", e);
                return false;
            }
        };
        let m = Model::load_amxdata(&bytes).or_else(|_| Model::load_raw(&bytes, guess_gen(path)));
        match m {
            Ok(mut model) => {
                for _ in 0..1500 {
                    model.process(0.0);
                }
                let gen = model.generation();
                self.dsp.lanes[0].amp = Some(model);
                // estéreo: duplica coeficientes com estados independentes
                self.dsp.lanes[1].amp = self.dsp.lanes[0].amp.clone();
                if let Some(a) = self.dsp.lanes[1].amp.as_mut() {
                    a.reset();
                }
                self.current.amp_path = path.to_string();
                self.amp_label = format!("{:?} {}", gen, short_name(path));
                self.refresh_amp_dir(path);
                self.remember_amp(path);
                self.status = "amp ok".into();
                true
            }
            Err(e) => {
                self.status = format!("amp: {}", e);
                false
            }
        }
    }

    /// Carrega o amp e liga o bypass (ação explícita da UI, não recall).
    pub fn load_amp_and_enable(&mut self, path: &str) -> bool {
        if !self.load_amp(path) {
            return false;
        }
        self.current.amp_on = true;
        self.sync_dsp();
        true
    }

    /// Carrega IR WAV (máx [`revaanp_dsp::MAX_IR_TAPS`] taps, sem cauda
    /// silenciosa).
    pub fn load_ir(&mut self, path: &str) -> bool {
        match wav_ir_44100(path) {
            Ok(taps) => {
                for l in self.dsp.lanes.iter_mut() {
                    l.ir.set(&taps);
                }
                self.current.ir_path = path.to_string();
                self.ir_label = short_name(path).to_string();
                self.refresh_ir_dir(path);
                self.remember_ir(path);
                self.status = format!("ir ok ({} taps)", taps.len());
                true
            }
            Err(e) => {
                self.status = format!("ir: {}", e);
                false
            }
        }
    }

    fn refresh_amp_dir(&mut self, path: &str) {
        self.amp_dir_files = sib_files(path, AMP_EXTS);
        self.amp_dir_pos = self
            .amp_dir_files
            .iter()
            .position(|p| p == path)
            .unwrap_or(0);
    }

    fn refresh_ir_dir(&mut self, path: &str) {
        self.ir_dir_files = sib_files(path, IR_EXTS);
        self.ir_dir_pos = self
            .ir_dir_files
            .iter()
            .position(|p| p == path)
            .unwrap_or(0);
    }

    /// Guarda o amp na lista de recentes. Falha de escrita é best-effort: a
    /// lista é conveniência, não pode impedir o amp de tocar.
    fn remember_amp(&mut self, path: &str) {
        self.recent.push_amp(path);
        let _ = self.recent.save();
    }

    fn remember_ir(&mut self, path: &str) {
        self.recent.push_ir(path);
        let _ = self.recent.save();
    }

    pub fn browse_amp(&mut self, dir: i32) {
        if self.amp_dir_files.is_empty() {
            return;
        }
        let n = self.amp_dir_files.len() as i32;
        self.amp_dir_pos = (self.amp_dir_pos as i32 + dir).rem_euclid(n) as usize;
        let p = self.amp_dir_files[self.amp_dir_pos].clone();
        self.push_undo();
        self.load_amp_and_enable(&p);
    }

    pub fn browse_ir(&mut self, dir: i32) {
        if self.ir_dir_files.is_empty() {
            return;
        }
        let n = self.ir_dir_files.len() as i32;
        self.ir_dir_pos = (self.ir_dir_pos as i32 + dir).rem_euclid(n) as usize;
        let p = self.ir_dir_files[self.ir_dir_pos].clone();
        self.push_undo();
        self.load_ir(&p);
    }

    /// Inicia a escolha de arquivo (ignora se já há uma em andamento). O diálogo
    /// abre numa thread própria e o resultado é coletado por [`Self::poll_pick`].
    pub fn start_pick(&mut self, kind: PickKind) {
        if self.pick.is_some() {
            return;
        }
        self.status = match kind {
            PickKind::Amp => "escolhendo amp (amX)…".into(),
            PickKind::Ir => "escolhendo IR…".into(),
        };
        self.pick = Some(spawn_pick(kind));
    }

    /// Coleta o resultado do diálogo — chamado todo frame e **nunca bloqueia**.
    pub fn poll_pick(&mut self) {
        let res = match self.pick.as_ref().map(|j| j.rx.try_recv()) {
            None => return,
            Some(Ok(v)) => v,
            Some(Err(TryRecvError::Empty)) => return,
            // Thread do diálogo caiu sem responder: trata como cancelado.
            Some(Err(TryRecvError::Disconnected)) => None,
        };
        let Some(job) = self.pick.take() else {
            return;
        };
        let Some(path) = res else {
            self.status = "seleção cancelada".into();
            return;
        };
        let p = path.to_string_lossy().to_string();
        self.push_undo();
        match job.kind {
            PickKind::Amp => {
                self.load_amp_and_enable(&p);
            }
            PickKind::Ir => {
                self.load_ir(&p);
            }
        }
    }

    /// `true` enquanto um diálogo de arquivo está aberto.
    pub fn picking(&self) -> bool {
        self.pick.is_some()
    }

    /// Dois toques definem o tempo livre do delay (sem depender do transporte do host).
    pub fn tap_tempo(&mut self) {
        let now = Instant::now();
        if let Some(last) = self.last_tap {
            let ms = now.duration_since(last).as_secs_f32() * 1000.0;
            if (150.0..=3000.0).contains(&ms) {
                self.push_undo();
                self.current.delay.time_ms = ms;
                self.current.delay.sync = false;
                self.status = format!("tap: {:.0} ms ({:.1} BPM)", ms, 60000.0 / ms);
            } else {
                self.status = "tap ignorado (intervalo esperado 150–3000 ms)".into();
            }
        } else {
            self.status = "toque novamente para definir o tempo".into();
        }
        self.last_tap = Some(now);
    }

    /// Aplica preset respeitando o lock da barra superior.
    pub fn apply(&mut self, p: &Preset, _initial: bool) {
        let locked_paths = self.lock_on && self.locked.contains("amp");
        let locked_ir = self.lock_on && self.locked.contains("ir");
        let old_amp = self.current.amp_path.clone();
        let old_ir = self.current.ir_path.clone();
        self.current = p.clone();
        if locked_paths {
            self.current.amp_path = old_amp;
        }
        if locked_ir {
            self.current.ir_path = old_ir;
        }
        self.sync_dsp();
        if !locked_paths && !self.current.amp_path.is_empty() {
            self.load_amp(&self.current.amp_path.clone());
        }
        if !locked_ir && !self.current.ir_path.is_empty() {
            self.load_ir(&self.current.ir_path.clone());
        }
    }

    /// Empurra parâmetros p/ o DSP (todo frame; sem realloc no caminho quente).
    pub fn sync_dsp(&mut self) {
        let sr = self.sr;
        let p = self.current.clone();
        self.dsp.util.input_db = p.input_db;
        self.dsp.util.output_db = p.output_db;
        self.dsp.util.gate_thr = p.gate_thr;
        self.dsp.util.stereo = p.stereo;
        self.dsp.cab.on = p.cab_on;
        self.dsp.cab.level_db = p.cab_level_db;
        self.dsp.cab.lowcut = p.cab_lowcut;
        self.dsp.cab.highcut = p.cab_highcut;
        self.dsp.cab.room_send = p.room_send;
        self.dsp.cab.room_size = cv_room(p.room_size);
        for l in self.dsp.lanes.iter_mut() {
            l.amp_on = p.amp_on;
            l.comp.on = p.comp.on;
            l.comp.amount = p.comp.amount;
            l.comp.level_db = p.comp.level_db;
            l.drive.on = p.drive.on;
            l.drive.gain = p.drive.gain;
            l.drive.volume_db = p.drive.volume_db;
            l.drive.flavour = cv_flavour(p.drive.flavour);
            l.drive.set_tone(p.drive.tone);
            l.amp_gain_db = p.amp_gain_db;
            l.amp_level_db = p.amp_level_db;
            l.eq.low_freq = p.eq.low_freq;
            l.eq.low_gain = p.eq.low_gain;
            l.eq.mid_freq = p.eq.mid_freq;
            l.eq.mid_gain = p.eq.mid_gain;
            l.eq.mid_q = p.eq.mid_q;
            l.eq.high_freq = p.eq.high_freq;
            l.eq.high_gain = p.eq.high_gain;
            l.eq.update(sr);
            l.ir_level = 1.0;
            l.update_cab_filters(p.cab_lowcut, p.cab_highcut, sr);
            l.room.send = p.room_send;
            let rs = cv_room(p.room_size);
            if l.room.size != rs {
                l.room.set_size(rs);
            }
            l.gate.threshold_db = p.gate_thr;
        }
        // Ambiência é única e estéreo (fora do núcleo mono).
        let a = &mut self.dsp.amb;
        a.delay.on = p.delay.on;
        a.delay.sync = p.delay.sync;
        a.delay.pingpong = p.delay.pingpong;
        a.delay.time_ms = p.delay.time_ms;
        a.delay.beats = p.delay.beats;
        a.delay.feedback = p.delay.feedback;
        a.delay.mix = p.delay.mix;
        a.delay.set_tone(p.delay.tone);
        let rm = cv_rmode(p.reverb.mode);
        if a.reverb.mode != rm {
            a.reverb.mode = rm;
            a.reverb.reset();
        }
        a.reverb.on = p.reverb.on;
        a.reverb.mix = p.reverb.mix;
        a.reverb.predelay_ms = p.reverb.predelay_ms;
        a.reverb.decay = p.reverb.decay;
        a.reverb.lowcut = p.reverb.lowcut;
        a.reverb.highcut = p.reverb.highcut;
        a.reverb.update_filters();
    }

    /// Troca taxa do host (recalcula filtros; motor amX segue 44100).
    pub fn set_sr(&mut self, sr: f32) {
        self.sr = sr;
        self.dsp.set_sr(sr);
        self.sync_dsp();
    }
}

/// Extensões de amp aceitas. O filtro do seletor de arquivos (portal/GTK) casa
/// de forma sensível a maiúsculas e os `.amXData` do usuário usam `D` maiúsculo
/// (`Nome.am3Data`), por isso listamos as duas grafias.
pub const AMP_EXTS: &[&str] = &[
    "am2", "am3", "am4", "am5", "am2data", "am3data", "am4data", "am5data", "am2Data", "am3Data",
    "am4Data", "am5Data",
];

/// Extensões de IR aceitas (filtro do seletor e navegação por `Icon::Anterior`/`Icon::Proximo`).
pub const IR_EXTS: &[&str] = &["wav", "aif", "aiff", "flac"];

/// Geração de um blob cru (sem header) pela extensão, ignorando caixa e o
/// sufixo `Data` (ex.: `.am4Data` → Am4).
fn guess_gen(path: &str) -> Gen {
    let lower = path.to_ascii_lowercase();
    let base = lower.strip_suffix("data").unwrap_or(&lower);
    if base.ends_with("am3") {
        Gen::Am3
    } else if base.ends_with("am4") {
        Gen::Am4
    } else if base.ends_with("am5") {
        Gen::Am5
    } else {
        Gen::Am2
    }
}

fn short_name(p: &str) -> &str {
    p.rsplit('/').next().unwrap_or(p)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guess_gen_data_sufixo_e_caixa() {
        assert!(matches!(guess_gen("X.am2Data"), Gen::Am2));
        assert!(matches!(guess_gen("X.am3Data"), Gen::Am3));
        assert!(matches!(guess_gen("X.AM3DATA"), Gen::Am3));
        assert!(matches!(guess_gen("/a/b/X.am4data"), Gen::Am4));
        assert!(matches!(guess_gen("X.am5Data"), Gen::Am5));
        assert!(matches!(guess_gen("X.am3"), Gen::Am3));
        assert!(matches!(guess_gen("X.am4"), Gen::Am4));
        assert!(matches!(guess_gen("X.wav"), Gen::Am2));
    }

    #[test]
    fn amp_exts_cobrem_as_duas_grafias() {
        for e in ["am3data", "am3Data", "am4Data", "am2Data", "am5Data", "am3"] {
            assert!(AMP_EXTS.contains(&e), "faltando extensão {e}");
        }
    }

    /// Texto/cor do afinador: nota + cents, com as faixas de cor.
    #[test]
    fn afinador_mostra_nota_e_cents() {
        let (t, cor) = tuner_text(Reading {
            hz: 110.0,
            conf: 1.0,
        });
        assert_eq!(t, "A2 0¢");
        assert_eq!(cor, style::AFINADO);

        // +10 cents de A2 → âmbar.
        let desafinada = 110.0 * 2f32.powf(10.0 / 1200.0);
        let (t, cor) = tuner_text(Reading {
            hz: desafinada,
            conf: 1.0,
        });
        assert_eq!(t, "A2 +10¢");
        assert_eq!(cor, style::SINAL);

        // Bem fora da nota: mesma nota (30 cents), em cinza.
        let (t, cor) = tuner_text(Reading {
            hz: 110.0 * 2f32.powf(30.0 / 1200.0),
            conf: 1.0,
        });
        assert_eq!(t, "A2 +30¢");
        assert_eq!(cor, style::TINTA2);

        // Aguda com desvio negativo.
        let b4 = 493.8833 * 2f32.powf(-5.0 / 1200.0);
        let (t, _) = tuner_text(Reading { hz: b4, conf: 1.0 });
        assert_eq!(t, "B4 -5¢");

        // Sem sinal.
        let (t, _) = tuner_text(Reading::default());
        assert_eq!(t, "—");
    }

    /// O host (standalone/plugin) pode não instalar o estilo; `show` garante.
    #[test]
    fn show_instala_o_estilo_do_app() {
        let ctx = Context::default();
        let mut r = Rig::empty_for_tests();
        let _ = ctx.run(Default::default(), |ctx| show(ctx, &mut r));
        assert_eq!(ctx.style().visuals.panel_fill, style::CHASSI);
        assert_eq!(
            ctx.style().text_styles[&egui::TextStyle::Heading].size,
            style::TAM_TITULO
        );
    }

    /// Os pedais da barra superior (preset/tela) têm que chegar no DSP.
    #[test]
    fn pedais_chegam_no_dsp() {
        let mut r = rig_for_test();
        r.current.comp = revaanp_preset::CompParams {
            on: true,
            amount: 0.9,
            level_db: 3.0,
        };
        r.current.drive = revaanp_preset::DriveParams {
            on: true,
            gain: 0.8,
            tone: 0.2,
            volume_db: -2.5,
            flavour: revaanp_preset::DriveFlavour::Screamer,
        };
        r.sync_dsp();
        for lane in r.dsp.lanes.iter() {
            assert!(lane.comp.on && lane.drive.on);
            assert!((lane.comp.amount - 0.9).abs() < 1e-6);
            assert!((lane.comp.level_db - 3.0).abs() < 1e-6);
            assert!((lane.drive.gain - 0.8).abs() < 1e-6);
            assert!((lane.drive.tone() - 0.2).abs() < 1e-6);
            assert!((lane.drive.volume_db + 2.5).abs() < 1e-6);
            assert_eq!(lane.drive.flavour, revaanp_dsp::Flavour::Screamer);
        }
        // A tela PRE-FX tem que desenhar sem pânico (comp e drive lado a lado).
        let ctx = Context::default();
        r.screen = Screen::PreFx;
        let _ = ctx.run(Default::default(), |ctx| show(ctx, &mut r));
    }

    /// A barra inferior (com o afinador) tem que caber no editor do plugin
    /// (1000 px) — folga de 984 px para o conteúdo, já descontadas as bordas
    /// do painel. Sem isso o undo/redo e o Lock eram cortados.
    #[test]
    fn barra_inferior_cabe_no_editor_do_plugin() {
        let ctx = Context::default();
        style::install(&ctx);
        let _ = ctx.run(Default::default(), |_| {});
        let mut r = rig_for_test();
        assert!(!r.tuner_enabled);
        r.tuner = Reading {
            hz: 110.0,
            conf: 1.0,
        };
        r.tuner_enabled = true;
        let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(2000.0, 40.0));
        let mut ui = Ui::new(
            ctx.clone(),
            egui::Id::new("barra_util"),
            egui::UiBuilder::new()
                .max_rect(rect)
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
        );
        bar_util(&mut ui, &mut r);
        let largura = ui.min_rect().width();
        assert!(
            largura <= 960.0,
            "barra inferior com {largura:.0} px não cabe em 984 px"
        );
    }

    /// Rig sem tocar no diretório de config do usuário.
    fn rig_for_test() -> Rig {
        Rig::with_store(PresetStore::empty())
    }

    /// O diálogo roda fora da UI: nada acontece até o resultado chegar, e a
    /// falta de resposta não pode travar a interface.
    #[test]
    fn pick_conclui_so_quando_chega_o_resultado() {
        let mut r = rig_for_test();
        let (tx, rx) = channel();
        r.pick = Some(PickJob {
            kind: PickKind::Amp,
            rx,
        });
        assert!(r.picking());
        r.poll_pick();
        assert!(r.picking(), "sem resposta não pode concluir o pedido");
        tx.send(None).unwrap();
        r.poll_pick();
        assert!(!r.picking());
        assert!(r.status.contains("cancelad"), "status={}", r.status);
    }

    /// Thread do diálogo morrendo sem responder não deixa o pedido preso
    /// (senão o botão "Carregar…" ficaria desabilitado para sempre).
    #[test]
    fn pick_thread_morta_libera_o_pedido() {
        let mut r = rig_for_test();
        let (tx, rx) = channel::<Option<PathBuf>>();
        r.pick = Some(PickJob {
            kind: PickKind::Ir,
            rx,
        });
        drop(tx);
        r.poll_pick();
        assert!(!r.picking());
    }

    /// Caminho inválido é reportado no status (sem pânico) e a troca é desfazível.
    #[test]
    fn pick_com_caminho_invalido_avisa_e_libera() {
        let mut r = rig_for_test();
        let (tx, rx) = channel();
        r.pick = Some(PickJob {
            kind: PickKind::Amp,
            rx,
        });
        tx.send(Some(PathBuf::from("/nao/existe/xyz.am3Data")))
            .unwrap();
        let undo_antes = r.undo.len();
        r.poll_pick();
        assert!(!r.picking());
        assert!(r.status.starts_with("amp:"), "status={}", r.status);
        assert_eq!(r.undo.len(), undo_antes + 1);
    }

    /// Um WAV PCM16 mono minúsculo, só para exercitar a carga de IR.
    fn tiny_wav(path: &std::path::Path) {
        frames_wav(path, 8);
    }

    /// WAV mono 16 bits a 44,1 kHz com `frames` amostras em rampa (0, 1, 2…),
    /// p/ checar alinhamento/truncamento da IR.
    fn frames_wav(path: &std::path::Path, frames: u32) {
        let vals: Vec<i16> = (0..frames).map(|i| i as i16).collect();
        values_wav(path, &vals);
    }

    /// WAV mono 16 bits a 44,1 kHz com os valores dados.
    fn values_wav(path: &std::path::Path, vals: &[i16]) {
        let data_len = vals.len() as u32 * 2;
        let mut v = Vec::new();
        v.extend_from_slice(b"RIFF");
        v.extend_from_slice(&(36 + data_len).to_le_bytes());
        v.extend_from_slice(b"WAVEfmt ");
        v.extend_from_slice(&16u32.to_le_bytes());
        v.extend_from_slice(&1u16.to_le_bytes()); // PCM
        v.extend_from_slice(&1u16.to_le_bytes()); // mono
        v.extend_from_slice(&44100u32.to_le_bytes());
        v.extend_from_slice(&(44100u32 * 2).to_le_bytes());
        v.extend_from_slice(&2u16.to_le_bytes());
        v.extend_from_slice(&16u16.to_le_bytes());
        v.extend_from_slice(b"data");
        v.extend_from_slice(&data_len.to_le_bytes());
        for s in vals {
            v.extend_from_slice(&s.to_le_bytes());
        }
        std::fs::write(path, v).unwrap();
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let since = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!("revaanp_ui_{tag}_{}_{}", std::process::id(), since))
    }

    /// Carregar amp/IR alimenta a lista de recentes — e a lista é do Rig, não
    /// do preset (sobrevive à troca de preset).
    #[test]
    fn carregar_amp_e_ir_lembra_nos_recentes() {
        let dir = temp_dir("recent");
        std::fs::create_dir_all(&dir).unwrap();
        let amp = dir.join("teste.am3");
        std::fs::write(&amp, vec![0u8; 6144]).unwrap();
        let ir = dir.join("teste.wav");
        tiny_wav(&ir);

        let mut r = rig_for_test();
        let amp_s = amp.to_string_lossy().to_string();
        let ir_s = ir.to_string_lossy().to_string();
        assert!(r.load_amp(&amp_s), "status={}", r.status);
        assert!(r.load_ir(&ir_s), "status={}", r.status);
        assert_eq!(r.recent.recent.amps, [amp_s]);
        assert_eq!(r.recent.recent.irs, [ir_s]);

        // As duas telas desenham com o menu preenchido.
        let ctx = Context::default();
        for screen in [Screen::Amp, Screen::Cab] {
            r.screen = screen;
            let _ = ctx.run(Default::default(), |ctx| show(ctx, &mut r));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// IR acima do teto é truncada **no fim** (mantém o começo, sem deslocar):
    /// o motor e o estado guardam no máximo `MAX_IR_TAPS`.
    #[test]
    fn ir_acima_do_teto_trunca_no_fim() {
        let dir = temp_dir("ir_teto");
        std::fs::create_dir_all(&dir).unwrap();
        let ir = dir.join("longa.wav");
        frames_wav(&ir, (revaanp_dsp::MAX_IR_TAPS + 500) as u32);

        let mut r = rig_for_test();
        assert!(r.load_ir(&ir.to_string_lossy()), "status={}", r.status);
        let lane = &mut r.dsp.lanes[0];
        assert_eq!(lane.ir.len(), revaanp_dsp::MAX_IR_TAPS);
        // O 1º tap da IR é a amostra 0 do WAV (rampa): sem deslocamento.
        for i in 0..4 {
            let x = if i == 0 { 1.0 } else { 0.0 };
            let y = lane.ir.process(x);
            assert!((y - i as f32 / 32768.0).abs() < 1e-6, "tap {i}: {y}");
        }
        assert!(r.status.contains("4096 taps"), "status={}", r.status);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Cauda silenciosa não chega nem no motor nem no estado carregado: o
    /// status e os taps guardados mostram o tamanho útil.
    #[test]
    fn ir_cauda_silenciosa_e_cortada() {
        let dir = temp_dir("ir_cauda");
        std::fs::create_dir_all(&dir).unwrap();
        let ir = dir.join("curta.wav");
        // 100 amostras de conteúdo + 400 de silêncio (IR exportada longa).
        let mut vals: Vec<i16> = (1..=100).collect();
        vals.resize(500, 0);
        values_wav(&ir, &vals);

        let mut r = rig_for_test();
        assert!(r.load_ir(&ir.to_string_lossy()), "status={}", r.status);
        assert!(r.status.contains("100 taps"), "status={}", r.status);
        assert_eq!(r.dsp.lanes[0].ir.len(), 100);
        // O começo continua no lugar.
        assert!((r.dsp.lanes[0].ir.process(1.0) - 1.0 / 32768.0).abs() < 1e-6);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Recall de preset não pode religar o amp só porque ele tem um arquivo:
    /// o `amp_on` salvo no preset manda.
    #[test]
    fn recall_de_preset_respeita_bypass_do_amp() {
        let dir = temp_dir("amp_on");
        std::fs::create_dir_all(&dir).unwrap();
        let amp = dir.join("teste.am3");
        std::fs::write(&amp, vec![0u8; 6144]).unwrap();

        let mut r = rig_for_test();
        let amp_s = amp.to_string_lossy().to_string();
        assert!(r.load_amp_and_enable(&amp_s), "status={}", r.status);
        assert!(r.current.amp_on);

        let mut p = r.current.clone();
        p.amp_on = false;
        r.apply(&p, false);
        assert!(!r.current.amp_on, "preset manda no bypass do amp");
        assert!(!r.dsp.lanes[0].amp_on);
        assert!(!r.dsp.lanes[1].amp_on);

        let _ = std::fs::remove_dir_all(&dir);
    }
}

fn sib_files(path: &str, exts: &[&str]) -> Vec<String> {
    let dir = match std::path::Path::new(path).parent() {
        Some(d) => d.to_path_buf(),
        None => return Vec::new(),
    };
    let mut out = Vec::new();
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let pp = e.path();
            if let Some(ex) = pp.extension().and_then(|s| s.to_str()) {
                if exts.iter().any(|w| ex.eq_ignore_ascii_case(w)) {
                    out.push(pp.to_string_lossy().to_string());
                }
            }
        }
    }
    out.sort();
    out
}

/// Lê WAV mono PCM16/24/32f → f32 @44100 (reamostra linear se preciso).
/// Lê uma IR pronta para o motor: WAV mono reamostrado a 44,1 kHz, no teto de
/// [`revaanp_dsp::MAX_IR_TAPS`] e sem a cauda silenciosa. É o único caminho de
/// carga de IR — standalone, editores e recall passam por aqui.
pub fn wav_ir_44100(path: &str) -> Result<Vec<f32>, String> {
    let mut taps = wav_mono_44100(path)?;
    taps.truncate(revaanp_dsp::MAX_IR_TAPS);
    taps.truncate(revaanp_dsp::trim_ir_tail(&taps));
    Ok(taps)
}

pub fn wav_mono_44100(path: &str) -> Result<Vec<f32>, String> {
    let d = std::fs::read(path).map_err(|e| e.to_string())?;
    if d.len() < 44 || &d[0..4] != b"RIFF" || &d[8..12] != b"WAVE" {
        return Err("não é WAV".into());
    }
    let (mut fmt, mut ch, mut sr, mut bits) = (0, 0, 0, 0);
    let (mut dlen, mut dpos) = (0, 0);
    let mut i = 12;
    while i + 8 <= d.len() {
        let sz = u32::from_le_bytes([d[i + 4], d[i + 5], d[i + 6], d[i + 7]]) as usize;
        if &d[i..i + 4] == b"fmt " {
            fmt = u16::from_le_bytes([d[i + 8], d[i + 9]]) as i32;
            ch = u16::from_le_bytes([d[i + 10], d[i + 11]]) as i32;
            sr = u32::from_le_bytes([d[i + 12], d[i + 13], d[i + 14], d[i + 15]]) as i32;
            bits = u16::from_le_bytes([d[i + 22], d[i + 23]]) as i32;
        } else if &d[i..i + 4] == b"data" {
            dlen = sz;
            dpos = i + 8;
            break;
        }
        i += 8 + sz + (sz & 1);
    }
    if dpos == 0 || (fmt != 1 && fmt != 3) || (bits != 16 && bits != 24 && bits != 32) {
        return Err("formato não suportado".into());
    }
    let bps = bits as usize / 8;
    let nfr = dlen / (bps * ch as usize);
    let mut o = Vec::with_capacity(nfr);
    for k in 0..nfr {
        let mut s = 0.0;
        for c in 0..ch as usize {
            let p = dpos + (k * ch as usize + c) * bps;
            let v = if bits == 16 {
                i16::from_le_bytes([d[p], d[p + 1]]) as f64 / 32768.0
            } else if bits == 24 {
                let mut x = (d[p] as i32) | ((d[p + 1] as i32) << 8) | ((d[p + 2] as i32) << 16);
                if x & 0x800000 != 0 {
                    x |= !0xffffff;
                }
                x as f64 / 8388608.0
            } else {
                f32::from_le_bytes([d[p], d[p + 1], d[p + 2], d[p + 3]]) as f64
            };
            s += v;
        }
        o.push((s / ch as f64) as f32);
    }
    if sr != 44100 && sr > 0 {
        let no = (nfr as f64 * 44100.0 / sr as f64) as usize;
        let mut r = Vec::with_capacity(no);
        for k in 0..no {
            let pos = k as f64 * sr as f64 / 44100.0;
            let j = pos as usize;
            let fr = (pos - j as f64) as f32;
            let a = o[j.min(nfr - 1)];
            let b = o[(j + 1).min(nfr - 1)];
            r.push(a + (b - a) * fr);
        }
        return Ok(r);
    }
    Ok(o)
}

// ---------------- telas ----------------

fn db_slider(ui: &mut Ui, label: &str, v: &mut f32, min: f32, max: f32) {
    ui.horizontal(|ui| {
        ui.label(label);
        ui.add(egui::Slider::new(v, min..=max).suffix(" dB").step_by(0.5));
    });
}

fn pct_slider(ui: &mut Ui, label: &str, v: &mut f32, max: f32) {
    ui.horizontal(|ui| {
        ui.label(label);
        ui.add(egui::Slider::new(v, 0.0..=max));
    });
}

/// Tela do pré-amp: compressor à esquerda, drive à direita (é o `PRE-FX` do
/// layout novo; aqui ainda como aba enquanto a fase 3 não vem).
fn screen_prefx(ui: &mut Ui, r: &mut Rig) {
    ui.heading("Pré-FX — pedais");
    ui.label("Antes do amp, depois do gate.");
    ui.separator();
    let p = &mut r.current;
    ui.columns(2, |cols| {
        let comp = &mut p.comp;
        cols[0].strong("Compressor");
        cols[0].checkbox(&mut comp.on, "Ativo");
        pct_slider(&mut cols[0], "Comp", &mut comp.amount, 1.0);
        db_slider(&mut cols[0], "Level", &mut comp.level_db, -10.0, 10.0);

        let drive = &mut p.drive;
        cols[1].strong("Drive");
        cols[1].checkbox(&mut drive.on, "Ativo");
        pct_slider(&mut cols[1], "Gain", &mut drive.gain, 1.0);
        pct_slider(&mut cols[1], "Timbre", &mut drive.tone, 1.0);
        db_slider(&mut cols[1], "Volume", &mut drive.volume_db, -24.0, 12.0);
        cols[1].horizontal(|ui| {
            ui.label("Flavour");
            ui.selectable_value(
                &mut drive.flavour,
                revaanp_preset::DriveFlavour::Transparent,
                "Transparente",
            );
            ui.selectable_value(
                &mut drive.flavour,
                revaanp_preset::DriveFlavour::Screamer,
                "Screamer",
            );
        });
    });
}

/// Menu com os últimos amps/IRs escolhidos (no máximo 5, persistidos entre
/// sessões em `recent.json`). O item atual fica marcado.
fn recent_menu(ui: &mut Ui, r: &mut Rig, kind: PickKind) {
    let (paths, current) = match kind {
        PickKind::Amp => (r.recent.recent.amps.clone(), r.current.amp_path.clone()),
        PickKind::Ir => (r.recent.recent.irs.clone(), r.current.ir_path.clone()),
    };
    ui.menu_button("Recentes", |ui| {
        if paths.is_empty() {
            ui.label("(nenhum ainda)");
            return;
        }
        for path in &paths {
            let resp = ui
                .selectable_label(*path == current, short_name(path))
                .on_hover_text(path);
            if resp.clicked() {
                ui.close_menu();
                r.push_undo();
                match kind {
                    PickKind::Amp => {
                        r.load_amp_and_enable(path);
                    }
                    PickKind::Ir => {
                        r.load_ir(path);
                    }
                }
                break;
            }
        }
    });
}

fn screen_amp(ui: &mut Ui, r: &mut Rig) {
    ui.heading("Amplificador");
    let busy = r.picking();
    ui.horizontal(|ui| {
        ui.label(format!("Arquivo: {}", r.amp_label));
        if ui.add(IconButton::new(Icon::Anterior)).clicked() {
            r.push_undo();
            r.browse_amp(-1);
        }
        if ui.add(IconButton::new(Icon::Proximo)).clicked() {
            r.push_undo();
            r.browse_amp(1);
        }
        if ui.add_enabled(!busy, egui::Button::new("Carregar…")).clicked() {
            r.start_pick(PickKind::Amp);
        }
        recent_menu(ui, r, PickKind::Amp);
        if busy {
            ui.spinner();
        }
    });
    let p = &mut r.current;
    ui.checkbox(&mut p.amp_on, "Amp ativo");
    db_slider(ui, "Ganho", &mut p.amp_gain_db, -24.0, 24.0);
    ui.separator();
    ui.label("EQ semi-paramétrica");
    egui::Grid::new("eq").show(ui, |ui| {
        ui.label("Low");
        ui.add(egui::Slider::new(&mut p.eq.low_freq, 40.0..=500.0).suffix(" Hz"));
        ui.add(egui::Slider::new(&mut p.eq.low_gain, -15.0..=15.0).suffix(" dB"));
        ui.end_row();
        ui.label("Mid");
        ui.add(egui::Slider::new(&mut p.eq.mid_freq, 200.0..=5000.0).suffix(" Hz"));
        ui.add(egui::Slider::new(&mut p.eq.mid_gain, -15.0..=15.0).suffix(" dB"));
        ui.add(egui::Slider::new(&mut p.eq.mid_q, 0.3..=4.0));
        ui.end_row();
        ui.label("High");
        ui.add(egui::Slider::new(&mut p.eq.high_freq, 1500.0..=12000.0).suffix(" Hz"));
        ui.add(egui::Slider::new(&mut p.eq.high_gain, -15.0..=15.0).suffix(" dB"));
        ui.end_row();
    });
    ui.separator();
    db_slider(ui, "Nível de saída", &mut p.amp_level_db, -24.0, 12.0);
}

fn screen_cab(ui: &mut Ui, r: &mut Rig) {
    ui.heading("Gabinete (IR)");
    let busy = r.picking();
    ui.horizontal(|ui| {
        ui.label(format!("IR: {}", r.ir_label));
        if ui.add(IconButton::new(Icon::Anterior)).clicked() {
            r.push_undo();
            r.browse_ir(-1);
        }
        if ui.add(IconButton::new(Icon::Proximo)).clicked() {
            r.push_undo();
            r.browse_ir(1);
        }
        if ui.add_enabled(!busy, egui::Button::new("Carregar…")).clicked() {
            r.start_pick(PickKind::Ir);
        }
        recent_menu(ui, r, PickKind::Ir);
        if busy {
            ui.spinner();
        }
    });
    let p = &mut r.current;
    ui.checkbox(&mut p.cab_on, "Cab ativo");
    db_slider(ui, "Nível", &mut p.cab_level_db, -24.0, 12.0);
    ui.horizontal(|ui| {
        ui.label("Low-cut");
        ui.add(egui::Slider::new(&mut p.cab_lowcut, 0.0..=500.0).suffix(" Hz"));
        ui.label("High-cut");
        ui.add(egui::Slider::new(&mut p.cab_highcut, 2000.0..=20000.0).suffix(" Hz"));
    });
    ui.separator();
    ui.label("Ambiência de sala (envio pós-cab)");
    pct_slider(ui, "Envio", &mut p.room_send, 1.0);
    ui.horizontal(|ui| {
        ui.label("Sala");
        ui.selectable_value(&mut p.room_size, revaanp_preset::RoomSize::Small, "Small");
        ui.selectable_value(&mut p.room_size, revaanp_preset::RoomSize::Medium, "Medium");
        ui.selectable_value(&mut p.room_size, revaanp_preset::RoomSize::Large, "Large");
    });
}

fn screen_delay(ui: &mut Ui, r: &mut Rig) {
    ui.heading("Delay");
    let p = &mut r.current;
    ui.checkbox(&mut p.delay.on, "Ativo");
    ui.checkbox(&mut p.delay.sync, "Sync tempo (DAW/BPM)");
    ui.checkbox(&mut p.delay.pingpong, "Ping-pong");
    if p.delay.sync {
        ui.horizontal(|ui| {
            ui.label("Tempo");
            ui.add(egui::Slider::new(&mut p.delay.beats, 0.25..=4.0).suffix(" batidas"));
        });
    } else {
        ui.horizontal(|ui| {
            ui.label("Tempo");
            ui.add(egui::Slider::new(&mut p.delay.time_ms, 1.0..=1500.0).suffix(" ms"));
        });
    }
    pct_slider(ui, "Feedback", &mut p.delay.feedback, 0.9);
    pct_slider(ui, "Mix", &mut p.delay.mix, 1.0);
    pct_slider(ui, "Timbre", &mut p.delay.tone, 1.0);
    if ui.button("Tap tempo").clicked() {
        r.tap_tempo();
    }
}

fn screen_reverb(ui: &mut Ui, r: &mut Rig) {
    ui.heading("Reverb");
    let p = &mut r.current;
    ui.checkbox(&mut p.reverb.on, "Ativo");
    ui.horizontal(|ui| {
        ui.label("Modo");
        ui.selectable_value(&mut p.reverb.mode, revaanp_preset::ReverbMode::Hall, "Hall");
        ui.selectable_value(
            &mut p.reverb.mode,
            revaanp_preset::ReverbMode::Plate,
            "Plate",
        );
    });
    pct_slider(ui, "Mix", &mut p.reverb.mix, 1.0);
    ui.horizontal(|ui| {
        ui.label("Pré-delay");
        ui.add(egui::Slider::new(&mut p.reverb.predelay_ms, 0.0..=200.0).suffix(" ms"));
    });
    pct_slider(ui, "Decaimento", &mut p.reverb.decay, 0.98);
    ui.horizontal(|ui| {
        ui.label("Corte graves");
        ui.add(egui::Slider::new(&mut p.reverb.lowcut, 0.0..=800.0).suffix(" Hz"));
        ui.label("Corte agudos");
        ui.add(egui::Slider::new(&mut p.reverb.highcut, 1000.0..=20000.0).suffix(" Hz"));
    });
}

fn bar_preset(ui: &mut Ui, r: &mut Rig) {
    ui.horizontal(|ui| {
        if ui.add(IconButton::new(Icon::Anterior)).clicked() {
            step_preset(r, -1);
        }
        // seletor
        let names = r.store.list_names();
        let mut sel = r.current.name.clone();
        egui::ComboBox::from_id_salt("preset_cb")
            .selected_text(&sel)
            .show_ui(ui, |ui| {
                for n in &names {
                    ui.selectable_value(&mut sel, n.clone(), n);
                }
            });
        if sel != r.current.name {
            r.push_undo();
            if let Some(p) = r.store.get(&sel) {
                let p = p.clone();
                r.current_is_factory = r.store.factory.iter().any(|f| f.name == sel);
                r.apply(&p, false);
            }
        }
        if ui.add(IconButton::new(Icon::Proximo)).clicked() {
            step_preset(r, 1);
        }
        // favorito
        let fav = r.current.favorite;
        if ui
            .add(IconButton::new(Icon::Favorito).marcado(fav))
            .clicked()
        {
            r.push_undo();
            r.current.favorite = !fav;
        }
        if ui.button("Salvar").clicked() {
            if r.current_is_factory {
                r.status = "fábrica: use Salvar como".into();
            } else {
                match r.store.save_user(&r.current) {
                    Ok(()) => r.status = "preset salvo".into(),
                    Err(e) => r.status = format!("salvar: {}", e),
                }
            }
        }
        if ui.button("Salvar como…").clicked() {
            if r.current.name.trim().is_empty() {
                r.status = "informe um nome antes de salvar".into();
            } else {
                r.push_undo();
                match r.store.save_user(&r.current) {
                    Ok(()) => {
                        r.current_is_factory = false;
                        r.status = "preset salvo como usuário".into();
                    }
                    Err(e) => r.status = format!("salvar como: {}", e),
                }
            }
        }
    });
    // linha de nome p/ salvar-como + editar/excluir (usuário)
    ui.horizontal(|ui| {
        ui.label("Nome:");
        let mut nm = r.current.name.clone();
        if ui.text_edit_singleline(&mut nm).changed() {
            r.current.name = nm;
        }
        if !r.current_is_factory {
            if ui.button("Excluir").clicked() {
                let n = r.current.name.clone();
                match r.store.delete_user(&n) {
                    Ok(()) => {
                        r.status = "preset excluído".into();
                        if let Some(p) = r.store.factory.first() {
                            let p = p.clone();
                            r.current = p;
                            r.current_is_factory = true;
                            r.apply(&r.current.clone(), false);
                        }
                    }
                    Err(e) => r.status = format!("excluir: {}", e),
                }
            }
        } else {
            ui.label("(fábrica: protegido)");
        }
    });
}

/// Texto e cor da leitura do afinador: nota + desvio em cents, ou "—" sem
/// sinal. Verde até 3 cents, âmbar até 10, cinza acima — o ponteiro mostra a
/// direção do desvio.
fn tuner_text(rd: Reading) -> (String, egui::Color32) {
    match note_from_hz(rd.hz) {
        Some(n) => {
            let c = n.cents.round() as i32;
            let txt = if c == 0 {
                format!("{}{} 0¢", n.name, n.octave)
            } else {
                format!("{}{} {:+}¢", n.name, n.octave, c)
            };
            let cor = if c.abs() <= 3 {
                style::AFINADO
            } else if c.abs() <= 10 {
                style::SINAL
            } else {
                style::TINTA2
            };
            (txt, cor)
        }
        None => ("—".to_string(), style::TINTA3),
    }
}

/// Leitura compacta do afinador na barra de utilidades: nota/cents + ponteiro
/// de ±50 cents. Quem alimenta `r.tuner` é o host (áudio), não a UI.
fn tuner_readout(ui: &mut Ui, rd: Reading) {
    let (txt, cor) = tuner_text(rd);
    let resp = ui.label(
        egui::RichText::new(txt)
            .font(style::fonte_mono(style::TAM_GRAFADO))
            .color(cor),
    );
    let dica = if rd.voiced() {
        format!(
            "Afinador (A4 = 440 Hz): {:.2} Hz · confiança {:.0}%",
            rd.hz,
            rd.conf * 100.0
        )
    } else {
        "Afinador (A4 = 440 Hz): toque uma corda".to_string()
    };
    resp.on_hover_text(dica);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(56.0, 14.0), egui::Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }
    let p = ui.painter();
    p.rect_filled(rect, egui::CornerRadius::same(3), style::RASGO);
    let cx = rect.center().x;
    let (topo, base) = (rect.top() + 2.0, rect.bottom() - 2.0);
    p.line_segment(
        [egui::pos2(cx, topo), egui::pos2(cx, base)],
        egui::Stroke::new(1.0_f32, style::FIO),
    );
    if let Some(n) = note_from_hz(rd.hz) {
        let meia = rect.width() * 0.5 - 4.0;
        let x = cx + (n.cents / 50.0).clamp(-1.0, 1.0) * meia;
        p.circle_filled(egui::pos2(x, rect.center().y), 3.5, cor);
    }
}

fn step_preset(r: &mut Rig, dir: i32) {
    let names = r.store.list_names();
    if names.is_empty() {
        return;
    }
    let pos = names.iter().position(|n| *n == r.current.name).unwrap_or(0) as i32;
    let nx = (pos + dir).rem_euclid(names.len() as i32) as usize;
    r.push_undo();
    if let Some(p) = r.store.get(&names[nx]) {
        let p = p.clone();
        r.current_is_factory = r.store.factory.iter().any(|f| f.name == names[nx]);
        r.apply(&p, false);
    }
}

fn bar_util(ui: &mut Ui, r: &mut Rig) {
    ui.separator();
    // Sliders do estilo padrão (150) não cabem na barra: a soma passa da
    // largura do editor do plugin (1000) e corta undo/redo/Lock.
    ui.spacing_mut().slider_width = 100.0;
    ui.spacing_mut().item_spacing.x = 4.0;
    ui.horizontal(|ui| {
        let p = &mut r.current;
        ui.label("In");
        ui.add(egui::Slider::new(&mut p.input_db, -24.0..=24.0).suffix(" dB"));
        ui.label("Gate");
        ui.add(egui::Slider::new(&mut p.gate_thr, -80.0..=0.0).suffix(" dB"));
        ui.label("Out");
        ui.add(egui::Slider::new(&mut p.output_db, -24.0..=24.0).suffix(" dB"));
        ui.checkbox(&mut p.stereo, "Estéreo").on_hover_text(
            "Processa L e R em vias separadas de amp/IR. O padrão é mono (uma via) — \
             os efeitos de ambiência são sempre estéreo.",
        );
        ui.separator();
        ui.checkbox(&mut r.tuner_enabled, "Tuner")
            .on_hover_text("Ativa a leitura da afinação do sinal de entrada.");
        if r.tuner_enabled {
            tuner_readout(ui, r.tuner);
        }
        if ui.add(IconButton::new(Icon::Desfazer)).clicked() {
            r.undo();
        }
        if ui.add(IconButton::new(Icon::Refazer)).clicked() {
            r.redo();
        }
        ui.checkbox(&mut r.lock_on, "Lock amp/IR");
        if r.lock_on {
            r.locked.insert("amp".into());
            r.locked.insert("ir".into());
        } else {
            r.locked.clear();
        }
    });
    if !r.status.is_empty() {
        ui.label(&r.status);
    }
}

/// Desenha a UI completa. Chamar todo frame; `changed` indica edição p/ undo.
pub fn show(ctx: &Context, r: &mut Rig) {
    // O host pode trocar o estilo do contexto (tema do sistema, load do
    // projeto); reaplicar aqui garante a mesma cara nos dois hosts.
    style::install(ctx);
    // Resultado do seletor de arquivos (o diálogo roda em outra thread).
    r.poll_pick();
    if r.picking() {
        // Mantém o repaint vivo enquanto o diálogo está aberto.
        ctx.request_repaint_after(Duration::from_millis(100));
    }
    egui::TopBottomPanel::top("top").show(ctx, |ui| {
        ui.horizontal(|ui| {
            ui.selectable_value(&mut r.screen, Screen::PreFx, "Pré-FX");
            ui.selectable_value(&mut r.screen, Screen::Amp, "Amp");
            ui.selectable_value(&mut r.screen, Screen::Cab, "Cab");
            ui.selectable_value(&mut r.screen, Screen::Delay, "Delay");
            ui.selectable_value(&mut r.screen, Screen::Reverb, "Reverb");
        });
        bar_preset(ui, r);
    });
    egui::TopBottomPanel::bottom("util").show(ctx, |ui| {
        bar_util(ui, r);
    });
    egui::CentralPanel::default().show(ctx, |ui| {
        match r.screen {
            Screen::PreFx => screen_prefx(ui, r),
            Screen::Amp => screen_amp(ui, r),
            Screen::Cab => screen_cab(ui, r),
            Screen::Delay => screen_delay(ui, r),
            Screen::Reverb => screen_reverb(ui, r),
        }
        r.sync_dsp();
        r.coalesce();
    });
}
