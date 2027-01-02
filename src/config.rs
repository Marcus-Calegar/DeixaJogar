use crate::audio::AudioSource;
use crate::security::host_name;
use std::collections::HashMap;
use std::fs;
use std::path::Path;

pub const DEFAULT_PORT: u16 = 7878;
pub const DEFAULT_BIND: &str = "127.0.0.1";
pub const DEFAULT_TAILSCALE_URL: &str = "https://seu-pc.sua-tailnet.ts.net:8443";
pub const DEFAULT_TAILSCALE_HTTPS_PORT: u16 = 8443;
pub const DEFAULT_GAMES_FILE: &str = "games.json";
pub const DEFAULT_VIDEO_FPS: u32 = 60;
pub const DEFAULT_VIDEO_BITRATE: &str = "6000k";
pub const DEFAULT_VIDEO_MAX_HEIGHT: u32 = 1080;
pub const DEFAULT_RECONNECT_SECS: u64 = 30;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppConfig {
    pub port: u16,
    pub bind_addr: String,
    pub tailscale_url: String,
    pub tailscale_https_port: u16,
    pub games_file: String,
    pub extra_steam_paths: Vec<String>,
    pub video_fps: u32,
    pub video_bitrate: String,
    /// Altura máxima do vídeo enviado; `0` mantém a resolução nativa da tela.
    pub video_max_height: u32,
    /// Por quanto tempo a autorização sobrevive a uma queda involuntária do convidado.
    pub reconnect_secs: u64,
    /// Nomes extras aceitos no cabeçalho `Host` (o da URL do Tailscale entra sozinho).
    pub allowed_hosts: Vec<String>,
    pub audio: AudioSource,
    /// Quantos amigos jogam ao mesmo tempo (Controles 2, 3 e 4).
    pub max_guests: usize,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            port: DEFAULT_PORT,
            bind_addr: DEFAULT_BIND.to_string(),
            tailscale_url: DEFAULT_TAILSCALE_URL.to_string(),
            tailscale_https_port: DEFAULT_TAILSCALE_HTTPS_PORT,
            games_file: DEFAULT_GAMES_FILE.to_string(),
            extra_steam_paths: Vec::new(),
            video_fps: DEFAULT_VIDEO_FPS,
            video_bitrate: DEFAULT_VIDEO_BITRATE.to_string(),
            video_max_height: DEFAULT_VIDEO_MAX_HEIGHT,
            reconnect_secs: DEFAULT_RECONNECT_SECS,
            allowed_hosts: Vec::new(),
            audio: AudioSource::System,
            max_guests: crate::gamepad::MAX_PADS,
        }
    }
}

/// Faz parse de linhas de um arquivo `.env` ignorando comentários e linhas vazias.
pub fn parse_dotenv(content: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, val)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        if key.is_empty() {
            continue;
        }
        let mut val = val.trim().to_string();
        if (val.starts_with('"') && val.ends_with('"') && val.len() >= 2)
            || (val.starts_with('\'') && val.ends_with('\'') && val.len() >= 2)
        {
            val = val[1..val.len() - 1].to_string();
        }
        map.insert(key.to_string(), val);
    }
    map
}

/// Carrega variáveis de um arquivo `.env` sem sobrescrever variáveis já definidas no sistema.
pub fn load_dotenv_file(path: &Path) {
    let Ok(content) = fs::read_to_string(path) else {
        return;
    };
    for (k, v) in parse_dotenv(&content) {
        if std::env::var_os(&k).is_none() {
            std::env::set_var(&k, &v);
        }
    }
}

impl AppConfig {
    pub fn from_map(vars: &HashMap<String, String>) -> Self {
        let mut cfg = Self::default();

        if let Some(p) = vars.get("DEIXAJOGAR_PORT").and_then(|s| s.parse::<u16>().ok()) {
            cfg.port = p;
        }
        if let Some(b) = vars
            .get("DEIXAJOGAR_BIND")
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
        {
            if b.parse::<std::net::IpAddr>().is_ok() {
                cfg.bind_addr = b.to_string();
            } else {
                tracing::warn!("DEIXAJOGAR_BIND inválido ('{b}'); usando {DEFAULT_BIND}");
            }
        }
        if let Some(u) = vars
            .get("DEIXAJOGAR_TAILSCALE_URL")
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
        {
            cfg.tailscale_url = u.to_string();
        }
        if let Some(p) = vars
            .get("DEIXAJOGAR_TAILSCALE_HTTPS_PORT")
            .and_then(|s| s.parse::<u16>().ok())
        {
            cfg.tailscale_https_port = p;
        }
        if let Some(g) = vars
            .get("DEIXAJOGAR_GAMES_FILE")
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
        {
            cfg.games_file = g.to_string();
        }
        if let Some(paths) = vars.get("DEIXAJOGAR_STEAM_PATHS") {
            cfg.extra_steam_paths = paths
                .split(';')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();
        }
        if let Some(fps) = vars
            .get("DEIXAJOGAR_VIDEO_FPS")
            .and_then(|s| s.parse::<u32>().ok())
            .filter(|&f| (15..=120).contains(&f))
        {
            cfg.video_fps = fps;
        }
        if let Some(br) = vars
            .get("DEIXAJOGAR_VIDEO_BITRATE")
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
        {
            cfg.video_bitrate = br.to_string();
        }
        if let Some(h) = vars
            .get("DEIXAJOGAR_VIDEO_MAX_HEIGHT")
            .and_then(|s| s.trim().parse::<u32>().ok())
            .filter(|&h| h == 0 || (240..=4320).contains(&h))
        {
            cfg.video_max_height = h & !1; // H.264 4:2:0 exige altura par
        }
        if let Some(secs) = vars
            .get("DEIXAJOGAR_RECONNECT_SECS")
            .and_then(|s| s.trim().parse::<u64>().ok())
            .filter(|s| (1..=600).contains(s))
        {
            cfg.reconnect_secs = secs;
        }
        match vars.get("DEIXAJOGAR_AUDIO").map(|s| s.trim().to_lowercase()).as_deref() {
            Some("off" | "0" | "nao" | "não") => cfg.audio = AudioSource::Off,
            Some("tom") => cfg.audio = AudioSource::Tone,
            _ => {}
        }
        if let Some(n) = vars
            .get("DEIXAJOGAR_MAX_GUESTS")
            .and_then(|s| s.trim().parse::<usize>().ok())
            .filter(|n| (1..=crate::gamepad::MAX_PADS).contains(n))
        {
            cfg.max_guests = n;
        }
        if let Some(hosts) = vars.get("DEIXAJOGAR_ALLOWED_HOSTS") {
            cfg.allowed_hosts = hosts
                .split([';', ','])
                .map(host_name)
                .filter(|h| !h.is_empty())
                .collect();
        }
        if let Some((_, rest)) = cfg.tailscale_url.split_once("://") {
            cfg.allowed_hosts
                .push(host_name(rest.split('/').next().unwrap_or("")));
        }

        cfg
    }

    pub fn from_env() -> Self {
        let vars: HashMap<String, String> = std::env::vars().collect();
        Self::from_map(&vars)
    }

    pub fn tailscale_serve_command(&self) -> String {
        format!(
            "tailscale serve --bg --https={} http://127.0.0.1:{}",
            self.tailscale_https_port, self.port
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_dotenv_comments_and_quotes() {
        let raw = r#"
# Comentário
DEIXAJOGAR_PORT=8080
DEIXAJOGAR_TAILSCALE_URL="https://exemplo.tailnet.ts.net:9443"
DEIXAJOGAR_VIDEO_BITRATE='4500k'
INVALID_LINE_WITHOUT_EQUALS
"#;
        let parsed = parse_dotenv(raw);
        assert_eq!(parsed.get("DEIXAJOGAR_PORT").map(String::as_str), Some("8080"));
        assert_eq!(
            parsed.get("DEIXAJOGAR_TAILSCALE_URL").map(String::as_str),
            Some("https://exemplo.tailnet.ts.net:9443")
        );
        assert_eq!(
            parsed.get("DEIXAJOGAR_VIDEO_BITRATE").map(String::as_str),
            Some("4500k")
        );
        assert!(!parsed.contains_key("INVALID_LINE_WITHOUT_EQUALS"));
    }

    #[test]
    fn builds_config_with_safe_generic_defaults() {
        let empty = HashMap::new();
        let cfg = AppConfig::from_map(&empty);
        assert_eq!(cfg.port, 7878);
        assert_eq!(cfg.bind_addr, "127.0.0.1", "a rede local só entra por escolha explícita");
        assert_eq!(cfg.tailscale_url, "https://seu-pc.sua-tailnet.ts.net:8443");
        assert_eq!(cfg.tailscale_https_port, 8443);
        assert_eq!(cfg.video_fps, 60);
        assert_eq!(cfg.video_bitrate, "6000k");
        assert!(cfg.extra_steam_paths.is_empty());
        assert_eq!(
            cfg.tailscale_serve_command(),
            "tailscale serve --bg --https=8443 http://127.0.0.1:7878"
        );
    }

    #[test]
    fn overrides_config_from_env_map() {
        let mut map = HashMap::new();
        map.insert("DEIXAJOGAR_PORT".to_string(), "9000".to_string());
        map.insert("DEIXAJOGAR_TAILSCALE_HTTPS_PORT".to_string(), "9443".to_string());
        map.insert(
            "DEIXAJOGAR_TAILSCALE_URL".to_string(),
            "https://host.exemplo.ts.net:9443".to_string(),
        );
        map.insert(
            "DEIXAJOGAR_STEAM_PATHS".to_string(),
            r"D:\SteamLibrary;E:\Games\Steam".to_string(),
        );
        map.insert("DEIXAJOGAR_VIDEO_FPS".to_string(), "30".to_string());
        map.insert("DEIXAJOGAR_VIDEO_BITRATE".to_string(), "4000k".to_string());

        let cfg = AppConfig::from_map(&map);
        assert_eq!(cfg.port, 9000);
        assert_eq!(cfg.tailscale_https_port, 9443);
        assert_eq!(cfg.tailscale_url, "https://host.exemplo.ts.net:9443");
        assert_eq!(
            cfg.extra_steam_paths,
            vec![r"D:\SteamLibrary".to_string(), r"E:\Games\Steam".to_string()]
        );
        assert_eq!(cfg.video_fps, 30);
        assert_eq!(cfg.video_bitrate, "4000k");
        assert_eq!(
            cfg.tailscale_serve_command(),
            "tailscale serve --bg --https=9443 http://127.0.0.1:9000"
        );
    }

    #[test]
    fn invalid_bind_never_opens_to_the_network() {
        let cfg = |v: &str| {
            AppConfig::from_map(&HashMap::from([("DEIXAJOGAR_BIND".to_string(), v.to_string())]))
        };
        assert_eq!(cfg("127.0.0.l").bind_addr, "127.0.0.1");
        assert_eq!(cfg("0.0.0.0").bind_addr, "0.0.0.0");
    }

    #[test]
    fn reads_video_height_reconnect_and_hosts() {
        let map: HashMap<String, String> = [
            ("DEIXAJOGAR_VIDEO_MAX_HEIGHT", "0"),
            ("DEIXAJOGAR_RECONNECT_SECS", "45"),
            ("DEIXAJOGAR_ALLOWED_HOSTS", "Jogos.exemplo.com:443; outro.exemplo.com"),
            ("DEIXAJOGAR_TAILSCALE_URL", "https://pc.exemplo.com:8443/"),
        ]
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .into();
        let cfg = AppConfig::from_map(&map);
        assert_eq!(cfg.video_max_height, 0);
        assert_eq!(cfg.reconnect_secs, 45);
        assert_eq!(
            cfg.allowed_hosts,
            ["jogos.exemplo.com", "outro.exemplo.com", "pc.exemplo.com"]
        );
        assert_eq!(AppConfig::default().video_max_height, 1080);
    }

    #[test]
    fn reads_audio_and_room_size() {
        let cfg = |k: &str, v: &str| {
            AppConfig::from_map(&HashMap::from([(k.to_string(), v.to_string())]))
        };
        assert_eq!(cfg("X", "").audio, AudioSource::System);
        assert_eq!(cfg("DEIXAJOGAR_AUDIO", "off").audio, AudioSource::Off);
        assert_eq!(cfg("DEIXAJOGAR_AUDIO", "tom").audio, AudioSource::Tone);
        assert_eq!(cfg("X", "").max_guests, 3);
        assert_eq!(cfg("DEIXAJOGAR_MAX_GUESTS", "1").max_guests, 1);
        assert_eq!(cfg("DEIXAJOGAR_MAX_GUESTS", "9").max_guests, 3, "XInput só vai até 4");
    }
}
