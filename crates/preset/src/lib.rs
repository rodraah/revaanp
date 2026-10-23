//! revaanp-preset: presets de usuário + fábrica, serializados em JSON.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Tamanho da sala (room).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RoomSize {
    Small,
    #[default]
    Medium,
    Large,
}

/// Modo do reverb.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ReverbMode {
    #[default]
    Hall,
    Plate,
}

/// Parâmetros da EQ (3 bandas).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct EqParams {
    pub low_freq: f32,
    pub low_gain: f32,
    pub mid_freq: f32,
    pub mid_gain: f32,
    pub mid_q: f32,
    pub high_freq: f32,
    pub high_gain: f32,
}

impl Default for EqParams {
    fn default() -> Self {
        Self {
            low_freq: 100.0,
            low_gain: 0.0,
            mid_freq: 1000.0,
            mid_gain: 0.0,
            mid_q: 0.7,
            high_freq: 5000.0,
            high_gain: 0.0,
        }
    }
}

/// Caráter do drive (controle "Flavour").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DriveFlavour {
    /// Drive transparente (JHS Morning Glory).
    #[default]
    Transparent,
    /// Tube-screamer.
    Screamer,
}

/// Parâmetros do compressor pré-amp.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct CompParams {
    pub on: bool,
    /// 0..1 — quantidade de compressão.
    pub amount: f32,
    /// Ganho de compensação (dB) somado ao automático.
    pub level_db: f32,
}

impl Default for CompParams {
    fn default() -> Self {
        Self {
            on: false,
            amount: 0.35,
            level_db: 0.0,
        }
    }
}

/// Parâmetros do drive pré-amp.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct DriveParams {
    pub on: bool,
    /// 0..1 — pré-ganho (0 → +18/+24 dB, conforme o flavour).
    pub gain: f32,
    /// 0..1 — timbre (800 Hz → 8 kHz).
    pub tone: f32,
    pub volume_db: f32,
    pub flavour: DriveFlavour,
}

impl Default for DriveParams {
    fn default() -> Self {
        Self {
            on: false,
            gain: 0.5,
            tone: 0.6,
            volume_db: 0.0,
            flavour: DriveFlavour::Transparent,
        }
    }
}

/// Parâmetros do delay.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct DelayParams {
    pub on: bool,
    pub sync: bool,
    pub pingpong: bool,
    pub time_ms: f32,
    pub beats: f32,
    pub feedback: f32,
    pub mix: f32,
    pub tone: f32,
}

impl Default for DelayParams {
    fn default() -> Self {
        Self {
            on: false,
            sync: false,
            pingpong: false,
            time_ms: 350.0,
            beats: 0.5,
            feedback: 0.25,
            mix: 0.2,
            tone: 0.5,
        }
    }
}

/// Parâmetros do reverb.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct ReverbParams {
    pub on: bool,
    pub mode: ReverbMode,
    pub mix: f32,
    pub predelay_ms: f32,
    pub decay: f32,
    pub lowcut: f32,
    pub highcut: f32,
}

impl Default for ReverbParams {
    fn default() -> Self {
        Self {
            on: false,
            mode: ReverbMode::Hall,
            mix: 0.2,
            predelay_ms: 20.0,
            decay: 0.5,
            lowcut: 0.0,
            highcut: 20000.0,
        }
    }
}

fn default_true() -> bool {
    true
}

/// Preset completo da cadeia.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct Preset {
    pub version: u32,
    pub name: String,
    pub favorite: bool,
    pub amp_path: String,
    /// Bypass do amp. Presets antigos (sem o campo) vêm com o amp ligado.
    #[serde(default = "default_true")]
    pub amp_on: bool,
    #[serde(default)]
    pub amp_gain_db: f32,
    #[serde(default)]
    pub amp_level_db: f32,
    /// Pedais pré-amp (`#[serde(default)]`: presets antigos seguem válidos).
    #[serde(default)]
    pub comp: CompParams,
    #[serde(default)]
    pub drive: DriveParams,
    pub eq: EqParams,
    pub cab_on: bool,
    pub ir_path: String,
    pub cab_level_db: f32,
    pub cab_lowcut: f32,
    pub cab_highcut: f32,
    pub room_send: f32,
    pub room_size: RoomSize,
    pub delay: DelayParams,
    pub reverb: ReverbParams,
    pub gate_thr: f32,
    pub input_db: f32,
    pub output_db: f32,
    pub stereo: bool,
}

impl Default for Preset {
    fn default() -> Self {
        Self {
            version: 1,
            name: String::new(),
            favorite: false,
            amp_path: String::new(),
            amp_on: true,
            amp_gain_db: 0.0,
            amp_level_db: 0.0,
            comp: CompParams::default(),
            drive: DriveParams::default(),
            eq: EqParams::default(),
            cab_on: false,
            ir_path: String::new(),
            cab_level_db: 0.0,
            cab_lowcut: 0.0,
            cab_highcut: 20000.0,
            room_send: 0.0,
            room_size: RoomSize::Medium,
            delay: DelayParams::default(),
            reverb: ReverbParams::default(),
            gate_thr: -80.0,
            input_db: 0.0,
            output_db: 0.0,
            stereo: false,
        }
    }
}

impl Preset {
    /// 3 presets de fábrica com amp/IR vazios.
    pub fn factory_init() -> Vec<Preset> {
        vec![
            Preset {
                version: 1,
                name: "Clean Direct".to_string(),
                favorite: false,
                amp_path: String::new(),
                amp_on: true,
                amp_gain_db: 0.0,
                amp_level_db: 0.0,
                comp: CompParams::default(),
                drive: DriveParams::default(),
                eq: EqParams::default(),
                cab_on: false,
                ir_path: String::new(),
                cab_level_db: 0.0,
                cab_lowcut: 0.0,
                cab_highcut: 20000.0,
                room_send: 0.12,
                room_size: RoomSize::Small,
                delay: DelayParams {
                    on: false,
                    ..DelayParams::default()
                },
                reverb: ReverbParams {
                    on: true,
                    mode: ReverbMode::Hall,
                    mix: 0.25,
                    predelay_ms: 10.0,
                    decay: 0.4,
                    lowcut: 0.0,
                    highcut: 20000.0,
                },
                gate_thr: -70.0,
                input_db: 0.0,
                output_db: 0.0,
                stereo: false,
            },
            Preset {
                version: 1,
                name: "Crunch".to_string(),
                favorite: false,
                amp_path: String::new(),
                amp_on: true,
                amp_gain_db: 0.0,
                amp_level_db: 0.0,
                comp: CompParams::default(),
                drive: DriveParams::default(),
                eq: EqParams {
                    low_freq: 120.0,
                    low_gain: 1.5,
                    mid_freq: 800.0,
                    mid_gain: 3.0,
                    mid_q: 0.8,
                    high_freq: 4500.0,
                    high_gain: 1.0,
                },
                cab_on: false,
                ir_path: String::new(),
                cab_level_db: 0.0,
                cab_lowcut: 0.0,
                cab_highcut: 20000.0,
                room_send: 0.12,
                room_size: RoomSize::Medium,
                delay: DelayParams {
                    on: false,
                    ..DelayParams::default()
                },
                reverb: ReverbParams {
                    on: true,
                    mode: ReverbMode::Hall,
                    mix: 0.18,
                    predelay_ms: 15.0,
                    decay: 0.45,
                    lowcut: 0.0,
                    highcut: 20000.0,
                },
                gate_thr: -55.0,
                input_db: 2.0,
                output_db: 0.0,
                stereo: false,
            },
            Preset {
                version: 1,
                name: "Lead".to_string(),
                favorite: false,
                amp_path: String::new(),
                amp_on: true,
                amp_gain_db: 0.0,
                amp_level_db: 0.0,
                comp: CompParams::default(),
                drive: DriveParams::default(),
                eq: EqParams {
                    low_freq: 120.0,
                    low_gain: 1.0,
                    mid_freq: 900.0,
                    mid_gain: 4.0,
                    mid_q: 0.9,
                    high_freq: 5000.0,
                    high_gain: 2.0,
                },
                cab_on: false,
                ir_path: String::new(),
                cab_level_db: 0.0,
                cab_lowcut: 0.0,
                cab_highcut: 20000.0,
                room_send: 0.18,
                room_size: RoomSize::Large,
                delay: DelayParams {
                    on: true,
                    sync: false,
                    pingpong: false,
                    time_ms: 380.0,
                    beats: 0.5,
                    feedback: 0.35,
                    mix: 0.25,
                    tone: 0.6,
                },
                reverb: ReverbParams {
                    on: true,
                    mode: ReverbMode::Plate,
                    mix: 0.28,
                    predelay_ms: 20.0,
                    decay: 0.6,
                    lowcut: 0.0,
                    highcut: 20000.0,
                },
                gate_thr: -50.0,
                input_db: 3.0,
                output_db: 1.0,
                stereo: false,
            },
        ]
    }

    /// Igualdade apenas dos campos espelhados nos params do host (knobs).
    /// O resto (`version`/`name`/`favorite`/paths de amp/IR) é metadado do
    /// projeto, que vive no estado persistido e não pode influenciar a
    /// decisão "a UI mandou" do editor: alinhar metadado não é editar knob.
    pub fn same_knobs(&self, other: &Self) -> bool {
        let mut a = self.clone();
        let mut b = other.clone();
        a.strip_meta();
        b.strip_meta();
        a == b
    }

    /// Zera o metadado (o que não viaja em params) para comparação de knobs.
    fn strip_meta(&mut self) {
        self.version = 0;
        self.name.clear();
        self.favorite = false;
        self.amp_path.clear();
        self.ir_path.clear();
    }
}

fn sanitize_name(name: &str) -> String {
    let trimmed = name.trim();
    let mapped: String = trimmed
        .chars()
        .map(|c| match c {
            'A'..='Z' | 'a'..='z' | '0'..='9' | '-' | '_' | ' ' => c,
            _ => '_',
        })
        .collect();
    let out = mapped.trim().to_string();
    if out.is_empty() {
        "preset".to_string()
    } else {
        out
    }
}

/// Loja de presets: fábrica (memória) + usuário (disco).
#[derive(Debug)]
pub struct PresetStore {
    pub factory: Vec<Preset>,
    pub user: Vec<Preset>,
    pub dir: PathBuf,
}

impl PresetStore {
    /// Store vazio em memória (fallback quando o disco falha; testes).
    pub fn empty() -> Self {
        Self {
            factory: Preset::factory_init(),
            user: Vec::new(),
            dir: PathBuf::new(),
        }
    }

    pub fn new() -> std::io::Result<Self> {
        let base = directories::ProjectDirs::from("com", "revaanp", "Revaanp")
            .map(|d| d.config_dir().to_path_buf())
            .ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    "could not determine config dir",
                )
            })?;
        let dir = base.join("presets");
        std::fs::create_dir_all(&dir)?;
        let user = Self::load_from(&dir);
        Ok(Self {
            factory: Preset::factory_init(),
            user,
            dir,
        })
    }

    fn load_from(dir: &Path) -> Vec<Preset> {
        let mut out = Vec::new();
        let Ok(entries) = std::fs::read_dir(dir) else {
            return out;
        };
        let mut files: Vec<PathBuf> = entries
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| {
                p.extension()
                    .and_then(|s| s.to_str())
                    .map(|s| s.eq_ignore_ascii_case("json"))
                    .unwrap_or(false)
            })
            .collect();
        files.sort();
        for path in files {
            if let Ok(data) = std::fs::read_to_string(&path) {
                if let Ok(p) = serde_json::from_str::<Preset>(&data) {
                    out.push(p);
                }
            }
        }
        out
    }

    pub fn save_user(&mut self, p: &Preset) -> std::io::Result<()> {
        if self.factory.iter().any(|factory| factory.name == p.name) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "user preset name conflicts with a factory preset",
            ));
        }
        std::fs::create_dir_all(&self.dir)?;
        let path = self.dir.join(format!("{}.json", sanitize_name(&p.name)));
        let json = serde_json::to_string_pretty(p)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e.to_string()))?;
        std::fs::write(path, json)?;
        if let Some(existing) = self.user.iter_mut().find(|u| u.name == p.name) {
            *existing = p.clone();
        } else {
            self.user.push(p.clone());
            self.user.sort_by(|a, b| a.name.cmp(&b.name));
        }
        Ok(())
    }

    pub fn delete_user(&mut self, name: &str) -> std::io::Result<()> {
        if self.factory.iter().any(|p| p.name == name) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "cannot delete factory preset",
            ));
        }
        let pos = self
            .user
            .iter()
            .position(|p| p.name == name)
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, "preset not found"))?;
        self.user.remove(pos);
        let path = self.dir.join(format!("{}.json", sanitize_name(name)));
        match std::fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
        }
    }

    pub fn get(&self, name: &str) -> Option<&Preset> {
        self.user
            .iter()
            .find(|p| p.name == name)
            .or_else(|| self.factory.iter().find(|p| p.name == name))
    }

    pub fn list_names(&self) -> Vec<String> {
        self.factory
            .iter()
            .chain(self.user.iter())
            .map(|p| p.name.clone())
            .collect()
    }
}

/// Quantos amps/IRs recentes são lembrados.
pub const RECENT_MAX: usize = 5;

/// Últimos amps/IRs escolhidos.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct Recent {
    #[serde(default)]
    pub amps: Vec<String>,
    #[serde(default)]
    pub irs: Vec<String>,
}

/// Lista de recentes com persistência própria (`config_dir()/recent.json`).
///
/// Fica fora dos presets de propósito: o preset guarda o rig, enquanto os
/// recentes são do usuário e valem entre presets, projetos e sessões.
#[derive(Debug)]
pub struct RecentStore {
    pub recent: Recent,
    path: Option<PathBuf>,
}

impl RecentStore {
    /// Sem disco (testes e fallback quando não há diretório de config).
    pub fn empty() -> Self {
        Self {
            recent: Recent::default(),
            path: None,
        }
    }

    /// Carrega do disco; arquivo ausente ou corrompido vira lista vazia.
    pub fn new() -> Self {
        match recent_path() {
            Some(path) => Self::from_file(path),
            None => Self::empty(),
        }
    }

    /// Lê de um caminho específico (também usado nos testes).
    pub fn from_file(path: PathBuf) -> Self {
        let recent = std::fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        Self {
            recent,
            path: Some(path),
        }
    }

    /// Grava a lista (best-effort: sem caminho, não faz nada).
    pub fn save(&self) -> std::io::Result<()> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let json = serde_json::to_string_pretty(&self.recent)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e.to_string()))?;
        std::fs::write(path, json)
    }

    pub fn push_amp(&mut self, path: &str) {
        push_recent(&mut self.recent.amps, path);
    }

    pub fn push_ir(&mut self, path: &str) {
        push_recent(&mut self.recent.irs, path);
    }
}

impl Default for RecentStore {
    /// Mesmo que [`RecentStore::empty`]: `new()` vai ao disco, o `Default` não.
    fn default() -> Self {
        Self::empty()
    }
}

/// Põe no topo, sem duplicar, mantendo no máximo [`RECENT_MAX`].
fn push_recent(list: &mut Vec<String>, path: &str) {
    let path = path.trim();
    if path.is_empty() {
        return;
    }
    list.retain(|p| p != path);
    list.insert(0, path.to_string());
    list.truncate(RECENT_MAX);
}

/// Caminho do arquivo (`config_dir()/recent.json`).
pub fn recent_path() -> Option<PathBuf> {
    directories::ProjectDirs::from("com", "revaanp", "Revaanp")
        .map(|d| d.config_dir().join("recent.json"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn full_preset() -> Preset {
        Preset {
            version: 1,
            name: "Full/Test: preset *?".to_string(),
            favorite: true,
            amp_path: "/tmp/amp.amXData".to_string(),
            amp_on: false,
            amp_gain_db: 4.0,
            amp_level_db: -1.5,
            comp: CompParams {
                on: true,
                amount: 0.8,
                level_db: 6.0,
            },
            drive: DriveParams {
                on: true,
                gain: 0.7,
                tone: 0.3,
                volume_db: -4.5,
                flavour: DriveFlavour::Screamer,
            },
            eq: EqParams {
                low_freq: 120.0,
                low_gain: 2.5,
                mid_freq: 800.0,
                mid_gain: -1.5,
                mid_q: 0.9,
                high_freq: 4500.0,
                high_gain: 3.0,
            },
            cab_on: true,
            ir_path: "/tmp/ir.wav".to_string(),
            cab_level_db: -3.0,
            cab_lowcut: 80.0,
            cab_highcut: 12000.0,
            room_send: 0.35,
            room_size: RoomSize::Large,
            delay: DelayParams {
                on: true,
                sync: true,
                pingpong: true,
                time_ms: 375.0,
                beats: 0.75,
                feedback: 0.4,
                mix: 0.3,
                tone: 0.7,
            },
            reverb: ReverbParams {
                on: true,
                mode: ReverbMode::Plate,
                mix: 0.4,
                predelay_ms: 25.0,
                decay: 0.65,
                lowcut: 100.0,
                highcut: 8000.0,
            },
            gate_thr: -45.0,
            input_db: 1.5,
            output_db: -2.0,
            stereo: true,
        }
    }

    fn unique_temp_dir() -> PathBuf {
        let since = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!(
            "revaanp_preset_test_{}_{}",
            std::process::id(),
            since
        ))
    }

    /// Presets gravados antes dos pedais (sem `comp`/`drive`) continuam
    /// carregando, com os pedais desligados.
    #[test]
    fn json_antigo_carrega_com_os_pedais_desligados() {
        let json = r#"{
            "version": 1,
            "name": "Antigo",
            "favorite": false,
            "amp_path": "",
            "eq": {
                "low_freq": 100.0, "low_gain": 0.0, "mid_freq": 1000.0,
                "mid_gain": 0.0, "mid_q": 0.7, "high_freq": 5000.0, "high_gain": 0.0
            },
            "cab_on": false,
            "ir_path": "",
            "cab_level_db": 0.0,
            "cab_lowcut": 0.0,
            "cab_highcut": 20000.0,
            "room_send": 0.0,
            "room_size": "medium",
            "delay": {
                "on": false, "sync": false, "pingpong": false, "time_ms": 350.0,
                "beats": 0.5, "feedback": 0.25, "mix": 0.2, "tone": 0.5
            },
            "reverb": {
                "on": false, "mode": "hall", "mix": 0.2, "predelay_ms": 20.0,
                "decay": 0.5, "lowcut": 0.0, "highcut": 20000.0
            },
            "gate_thr": -80.0,
            "input_db": 0.0,
            "output_db": 0.0,
            "stereo": false
        }"#;
        let p: Preset = serde_json::from_str(json).expect("preset antigo deve carregar");
        assert_eq!(p.comp, CompParams::default());
        assert_eq!(p.drive, DriveParams::default());
        assert!(!p.comp.on && !p.drive.on, "pedais devem vir desligados");
        assert!(p.amp_on, "preset antigo sem o campo mantém o amp ligado");
    }

    #[test]
    fn presets_de_fabrica_sao_mono() {
        // Ambiência é sempre estéreo; o flag `stereo` só liga duas vias de
        // amp/IR, e o padrão de fábrica é uma via só.
        for p in Preset::factory_init() {
            assert!(!p.stereo, "preset de fábrica em estéreo: {}", p.name);
        }
    }

    #[test]
    fn serde_roundtrip_full() {
        let p = full_preset();
        let json = serde_json::to_string(&p).expect("serialize");
        let back: Preset = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(p, back);
    }

    #[test]
    fn save_load_via_tempdir() {
        let dir = unique_temp_dir();
        std::fs::create_dir_all(&dir).expect("create tempdir");
        let mut store = PresetStore {
            factory: Preset::factory_init(),
            user: Vec::new(),
            dir: dir.clone(),
        };
        let p = full_preset();
        store.save_user(&p).expect("save");

        // Recarrega do disco como PresetStore::new faz.
        let loaded = PresetStore::load_from(&dir);
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0], p);

        // Confere o arquivo esperado (nome sanitizado).
        let expected = dir.join("Full_Test_ preset __.json");
        assert!(expected.exists(), "arquivo sanitizado ausente");
        let raw = std::fs::read_to_string(&expected).expect("read");
        let back: Preset = serde_json::from_str(&raw).expect("parse");
        assert_eq!(back, p);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn delete_factory_returns_error() {
        let dir = unique_temp_dir();
        let mut store = PresetStore {
            factory: Preset::factory_init(),
            user: Vec::new(),
            dir,
        };
        let name = store.factory[0].name.clone();
        let err = store.delete_user(&name).expect_err("deveria falhar");
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
    }

    #[test]
    fn recentes_dedupam_e_guardam_so_cinco() {
        let mut r = RecentStore::empty();
        for n in 1..=7 {
            r.push_amp(&format!("/amps/{n}.am3"));
        }
        assert_eq!(r.recent.amps.len(), RECENT_MAX);
        assert_eq!(r.recent.amps[0], "/amps/7.am3");

        // Repetir um caminho sobe ele para o topo, sem duplicar.
        r.push_amp("/amps/3.am3");
        assert_eq!(r.recent.amps[0], "/amps/3.am3");
        assert_eq!(r.recent.amps.len(), RECENT_MAX);
        assert_eq!(
            r.recent.amps.iter().filter(|p| *p == "/amps/3.am3").count(),
            1
        );

        r.push_ir("/irs/a.wav");
        assert_eq!(r.recent.irs, ["/irs/a.wav"]);

        // Caminho vazio não entra na lista.
        r.push_amp("   ");
        assert_eq!(r.recent.amps.len(), RECENT_MAX);
    }

    #[test]
    fn recentes_vao_e_voltam_do_disco() {
        let path = unique_temp_dir().join("recent.json");
        let mut r = RecentStore::from_file(path.clone());
        r.push_amp("/amps/a.am3");
        r.push_ir("/irs/b.wav");
        r.save().expect("salvar recentes");

        let back = RecentStore::from_file(path.clone());
        assert_eq!(back.recent, r.recent);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn recentes_corrompidos_viram_lista_vazia() {
        let path = unique_temp_dir().join("recent.json");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "{ isso não é json").unwrap();
        let r = RecentStore::from_file(path.clone());
        assert_eq!(r.recent, Recent::default());
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }
}
