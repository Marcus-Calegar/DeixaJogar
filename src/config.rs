//! Ajustes internos. Ninguém precisa mexer aqui para jogar: servem para testes e casos especiais.
use crate::audio::AudioSource;
use serde::Deserialize;
use std::path::PathBuf;

/// 60 existe para monitores comuns; o padrão é 120.
pub const MIN_FPS: u32 = 60;
pub const DEFAULT_FPS: u32 = 120;
pub const MAX_FPS: u32 = 240;

#[derive(Debug, Clone)]
pub struct AppConfig {
    pub brokers: Vec<String>,
    pub stun: Vec<String>,
    pub audio: AudioSource,
    pub fps: u32,
    pub max_height: u32,
    /// Por quanto tempo a vaga sobrevive a uma queda involuntária do amigo.
    pub reconnect_secs: u64,
    pub max_guests: usize,
    /// Porta fixa; sem ela, usa a primeira livre a partir de 7878.
    pub port: Option<u16>,
    /// Abre a janela do app e encerra quando ela fecha.
    pub window: bool,
    pub data_dir: PathBuf,
}

#[derive(Deserialize)]
struct Servers {
    brokers: Vec<String>,
    stun: Vec<String>,
}

impl AppConfig {
    pub fn from_vars(get: impl Fn(&str) -> Option<String>) -> Self {
        let servers: Servers = serde_json::from_str(include_str!("../web/servers.json"))
            .expect("web/servers.json é embutido e testado");
        let list = |k: &str, default: Vec<String>| match get(k) {
            Some(v) => v.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect(),
            None => default,
        };
        let data_dir = get("DEIXAJOGAR_DATA")
            .map(PathBuf::from)
            .or_else(|| get("LOCALAPPDATA").map(|d| PathBuf::from(d).join("DeixaJogar")))
            .or_else(|| get("HOME").map(|d| PathBuf::from(d).join(".local/share/deixajogar")))
            .unwrap_or_else(std::env::temp_dir);
        Self {
            brokers: list("DEIXAJOGAR_BROKERS", servers.brokers),
            stun: list("DEIXAJOGAR_STUN", servers.stun),
            audio: match get("DEIXAJOGAR_AUDIO").as_deref() {
                Some("off") => AudioSource::Off,
                Some("tom") => AudioSource::Tone,
                _ => AudioSource::System,
            },
            fps: get("DEIXAJOGAR_FPS")
                .and_then(|v| v.parse().ok())
                .unwrap_or(DEFAULT_FPS)
                .clamp(MIN_FPS, MAX_FPS),
            max_height: 1080,
            reconnect_secs: get("DEIXAJOGAR_RECONNECT_SECS")
                .and_then(|v| v.parse().ok())
                .unwrap_or(30),
            max_guests: crate::gamepad::MAX_PADS,
            port: get("DEIXAJOGAR_PORT").and_then(|v| v.parse().ok()),
            window: get("DEIXAJOGAR_WINDOW").as_deref() != Some("off"),
            data_dir,
        }
    }
}

impl Default for AppConfig {
    fn default() -> Self {
        Self::from_vars(|_| None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn works_with_nothing_configured() {
        let c = AppConfig::default();
        assert_eq!((c.fps, c.max_height, c.max_guests), (120, 1080, 3));
        assert!(c.brokers.len() >= 2, "um servidor fora do ar não pode parar o app");
        assert!(c.brokers.iter().all(|b| b.starts_with("wss://")));
        assert!(c.stun.iter().all(|s| s.starts_with("stun:")));
    }

    #[test]
    fn fps_stays_in_range() {
        let fps = |v: &str| AppConfig::from_vars(|k| (k == "DEIXAJOGAR_FPS").then(|| v.to_string())).fps;
        assert_eq!([fps("30"), fps("60"), fps("999"), fps("x")], [60, 60, 240, 120]);
    }
}
