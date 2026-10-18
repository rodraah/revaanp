//! Persistência da config de áudio do standalone.
//!
//! A seleção da tela de áudio (dispositivos, taxas e buffer) vai para
//! `config_dir()/audio.json` — mesma convenção da loja de presets — para o app
//! reconectar sozinho ao abrir. Se a config não servir mais (device ausente,
//! taxa extinta), o app volta para a tela de config com o motivo.
//!
//! O host sai do próprio id do dispositivo salvo (o `DeviceId` embute o host),
//! então não é preciso guardá-lo à parte.

use crate::audio::DeviceDesc;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Seleção salva da tela de áudio (tudo por valor, não por índice: a ordem
/// enumerada muda entre sessões).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AudioConfig {
    pub in_id: String,
    pub in_display: String,
    pub in_rate: u32,
    pub out_id: String,
    pub out_display: String,
    pub out_rate: u32,
    /// Buffer em quadros; `None` = decisão do sistema.
    #[serde(default)]
    pub buffer: Option<u32>,
}

/// Caminho do arquivo (`config_dir()/audio.json`).
pub fn path() -> Option<PathBuf> {
    directories::ProjectDirs::from("com", "revaanp", "Revaanp")
        .map(|d| d.config_dir().join("audio.json"))
}

/// Lê a config salva. Ausente, ilegível ou inválida ⇒ `None` (abre no padrão).
pub fn load() -> Option<AudioConfig> {
    load_from(&path()?)
}

/// Salva a config, criando o diretório se preciso.
pub fn save(cfg: &AudioConfig) -> std::io::Result<()> {
    let path = path().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "diretório de config indisponível",
        )
    })?;
    save_to(&path, cfg)
}

pub fn load_from(path: &Path) -> Option<AudioConfig> {
    let data = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&data).ok()
}

pub fn save_to(path: &Path, cfg: &AudioConfig) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let json = serde_json::to_string_pretty(cfg)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e.to_string()))?;
    std::fs::write(path, json)
}

/// Remove a config salva: o próximo start abre a tela de config. Usado quando o
/// usuário desconecta de propósito (a última alteração foi "sem áudio").
pub fn clear() {
    if let Some(p) = path() {
        let _ = std::fs::remove_file(p);
    }
}

/// Índice do dispositivo de id `id` na lista enumerada.
pub fn device_index(devices: &[DeviceDesc], id: &str) -> Option<usize> {
    devices.iter().position(|d| d.id == id)
}

/// Índice da taxa `want` na lista do dispositivo.
pub fn rate_index(rates: &[u32], want: u32) -> Option<usize> {
    rates.iter().position(|&r| r == want)
}

/// Índice do buffer `want` nas opções oferecidas na tela de config.
pub fn buffer_index(opts: &[Option<u32>], want: Option<u32>) -> Option<usize> {
    opts.iter().position(|b| *b == want)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_path(name: &str) -> PathBuf {
        let since = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!(
            "revaanp_standalone_test_{}_{}/{}",
            std::process::id(),
            since,
            name
        ))
    }

    fn cfg() -> AudioConfig {
        AudioConfig {
            in_id: "alsa:hw:1,0".to_string(),
            in_display: "Placa [alsa:hw:1,0]".to_string(),
            in_rate: 48000,
            out_id: "alsa:hw:0,0".to_string(),
            out_display: "Placa".to_string(),
            out_rate: 44100,
            buffer: Some(256),
        }
    }

    fn device(id: &str, rates: &[u32]) -> DeviceDesc {
        DeviceDesc {
            id: id.to_string(),
            display: id.to_string(),
            is_default: false,
            rates: rates.to_vec(),
            default_rate: rates.first().copied().unwrap_or(44100),
            summary: String::new(),
        }
    }

    #[test]
    fn salva_e_le_de_volta() {
        let path = temp_path("audio.json");
        save_to(&path, &cfg()).expect("salvar");
        assert_eq!(load_from(&path), Some(cfg()));
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn ausente_ou_corrompido_vira_none() {
        let path = temp_path("nao_existe/audio.json");
        assert_eq!(load_from(&path), None);
        let path = temp_path("corrompido.json");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "{ isso não é json").unwrap();
        assert_eq!(load_from(&path), None);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    /// Config antiga, sem o campo `buffer`, ainda precisa carregar.
    #[test]
    fn json_sem_buffer_carrega() {
        let json = r#"{
          "in_id": "a", "in_display": "A", "in_rate": 44100,
          "out_id": "b", "out_display": "B", "out_rate": 48000
        }"#;
        let loaded: AudioConfig = serde_json::from_str(json).expect("json antigo");
        assert_eq!(loaded.buffer, None);
        assert_eq!(loaded.out_rate, 48000);
    }

    #[test]
    fn indices_acham_por_valor_e_desistem() {
        let devs = [
            device("alsa:hw:0,0", &[44100, 48000]),
            device("alsa:hw:1,0", &[48000]),
        ];
        assert_eq!(device_index(&devs, "alsa:hw:1,0"), Some(1));
        assert_eq!(device_index(&devs, "alsa:hw:9,9"), None);
        assert_eq!(rate_index(&devs[0].rates, 48000), Some(1));
        assert_eq!(rate_index(&devs[0].rates, 96000), None);
        let opts = [None, Some(128), Some(256)];
        assert_eq!(buffer_index(&opts, Some(256)), Some(2));
        assert_eq!(buffer_index(&opts, None), Some(0));
        assert_eq!(buffer_index(&opts, Some(64)), None);
    }
}
