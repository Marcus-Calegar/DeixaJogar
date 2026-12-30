use std::collections::HashMap;
use std::fs;
use std::path::Path;

pub const DEFAULT_PORT: u16 = 7878;
pub const DEFAULT_BIND: &str = "0.0.0.0";
pub const DEFAULT_TAILSCALE_URL: &str = "https://seu-pc.sua-tailnet.ts.net:8443";
pub const DEFAULT_TAILSCALE_HTTPS_PORT: u16 = 8443;
pub const DEFAULT_GAMES_FILE: &str = "games.json";
pub const DEFAULT_VIDEO_FPS: u32 = 60;
pub const DEFAULT_VIDEO_BITRATE: &str = "6000k";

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
            cfg.bind_addr = b.to_string();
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
        assert_eq!(cfg.bind_addr, "0.0.0.0");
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
}
