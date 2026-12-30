use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use tracing::{info, warn};

pub const CURRENT_SCREEN_ID: &str = "current_screen";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct GameEntry {
    pub id: String,
    pub name: String,
    pub source: String,
    /// Caminho/URI local do anfitrião: nunca vai para o catálogo público.
    #[serde(skip_serializing)]
    pub launch_uri: Option<String>,
}

#[derive(Debug, Deserialize)]
struct CustomGameEntry {
    id: Option<String>,
    name: String,
    #[serde(default)]
    launch_uri: Option<String>,
    #[serde(default)]
    executable: Option<String>,
}

pub fn discover_games(custom_games_path: &Path, extra_steam_paths: &[String]) -> Vec<GameEntry> {
    let mut games = vec![GameEntry {
        id: CURRENT_SCREEN_ID.to_string(),
        name: "Tela Atual (Co-op / Controle 2)".to_string(),
        source: "screen".to_string(),
        launch_uri: None,
    }];

    let mut seen_ids = HashSet::new();
    seen_ids.insert(CURRENT_SCREEN_ID.to_string());

    let mut steam_games = discover_steam_games(extra_steam_paths);
    steam_games.sort_by_key(|g| g.name.to_lowercase());
    for game in steam_games {
        if seen_ids.insert(game.id.clone()) {
            games.push(game);
        }
    }

    for custom in load_custom_games(custom_games_path) {
        if seen_ids.insert(custom.id.clone()) {
            games.push(custom);
        }
    }

    info!("Catálogo carregado com {} opção(ões)", games.len());
    games
}

fn discover_steam_games(extra_steam_paths: &[String]) -> Vec<GameEntry> {
    let vdf_candidates = [
        r"C:\Program Files (x86)\Steam\steamapps\libraryfolders.vdf",
        r"C:\Program Files\Steam\steamapps\libraryfolders.vdf",
    ];

    let mut library_paths = Vec::new();
    let mut seen_paths = HashSet::new();

    for candidate in &vdf_candidates {
        let path = Path::new(candidate);
        if path.is_file() {
            if let Ok(content) = fs::read_to_string(path) {
                for lib in parse_library_folders(&content) {
                    let key = lib.to_lowercase();
                    if seen_paths.insert(key) {
                        library_paths.push(PathBuf::from(lib));
                    }
                }
            }
        }
    }

    for extra in extra_steam_paths {
        let path = PathBuf::from(extra);
        let key = extra.to_lowercase();
        if path.join("steamapps").is_dir() && seen_paths.insert(key) {
            library_paths.push(path);
        }
    }

    let mut results = Vec::new();
    let mut seen_appids = HashSet::new();

    for lib in library_paths {
        let steamapps = lib.join("steamapps");
        let Ok(entries) = fs::read_dir(&steamapps) else {
            continue;
        };
        for entry in entries.flatten() {
            let file_name = entry.file_name();
            let name_str = file_name.to_string_lossy();
            if !(name_str.starts_with("appmanifest_") && name_str.ends_with(".acf")) {
                continue;
            }
            let Ok(content) = fs::read_to_string(entry.path()) else {
                continue;
            };
            if let Some(game) = parse_app_manifest(&content) {
                if is_ignored_steam_entry(&game.name) {
                    continue;
                }
                if seen_appids.insert(game.id.clone()) {
                    results.push(game);
                }
            }
        }
    }

    results
}

fn load_custom_games(path: &Path) -> Vec<GameEntry> {
    if !path.is_file() {
        return Vec::new();
    }
    let Ok(raw) = fs::read_to_string(path) else {
        warn!("Não foi possível ler {}", path.display());
        return Vec::new();
    };
    let Ok(parsed) = serde_json::from_str::<Vec<CustomGameEntry>>(&raw) else {
        warn!("Formato inválido em {}", path.display());
        return Vec::new();
    };

    parsed
        .into_iter()
        .enumerate()
        .map(|(idx, item)| {
            let id = item
                .id
                .unwrap_or_else(|| format!("custom_{}", idx + 1));
            let launch_uri = item.launch_uri.or(item.executable);
            GameEntry {
                id,
                name: item.name,
                source: "custom".to_string(),
                launch_uri,
            }
        })
        .collect()
}

pub fn parse_library_folders(vdf: &str) -> Vec<String> {
    let mut paths = Vec::new();
    for line in vdf.lines() {
        let tokens = extract_quoted_tokens(line);
        if tokens.len() >= 2 && tokens[0].eq_ignore_ascii_case("path") {
            let normalized = tokens[1].replace("\\\\", "\\");
            if !normalized.is_empty() {
                paths.push(normalized);
            }
        }
    }
    paths
}

pub fn parse_app_manifest(acf: &str) -> Option<GameEntry> {
    let mut appid = None;
    let mut name = None;

    for line in acf.lines() {
        let tokens = extract_quoted_tokens(line);
        if tokens.len() >= 2 {
            if tokens[0].eq_ignore_ascii_case("appid") && appid.is_none() {
                appid = Some(tokens[1].clone());
            } else if tokens[0].eq_ignore_ascii_case("name") && name.is_none() {
                name = Some(tokens[1].clone());
            }
        }
    }

    let appid = appid?;
    let name = name?;
    if appid.is_empty() || name.is_empty() || !appid.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }

    Some(GameEntry {
        id: format!("steam_{}", appid),
        name,
        source: "steam".to_string(),
        launch_uri: Some(format!("steam://rungameid/{}", appid)),
    })
}

fn is_ignored_steam_entry(name: &str) -> bool {
    let lower = name.to_lowercase();
    lower.contains("steamworks common redistributables")
        || lower.starts_with("proton ")
        || lower.starts_with("proton-")
        || lower.contains("steam linux runtime")
        || lower.contains("steam controller configs")
}

fn extract_quoted_tokens(line: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut chars = line.chars().peekable();

    while let Some(c) = chars.next() {
        if c == '"' {
            let mut token = String::new();
            while let Some(inner) = chars.next() {
                if inner == '\\' {
                    if let Some(&next) = chars.peek() {
                        if next == '"' || next == '\\' {
                            token.push(next);
                            chars.next();
                            continue;
                        }
                    }
                }
                if inner == '"' {
                    break;
                }
                token.push(inner);
            }
            tokens.push(token);
        }
    }

    tokens
}

/// Abre um jogo apenas se vier do catálogo confiável do host (steam://rungameid/<n> ou executável existente).
pub fn launch_game(entry: &GameEntry) -> Result<(), String> {
    let Some(uri) = entry.launch_uri.as_deref() else {
        return Ok(());
    };

    if let Some(id_part) = uri.strip_prefix("steam://rungameid/") {
        if id_part.is_empty() || !id_part.chars().all(|c| c.is_ascii_digit()) {
            return Err("URI Steam inválida".to_string());
        }
        info!("Abrindo jogo Steam: {} ({})", entry.name, uri);
        Command::new("cmd")
            .args(["/C", "start", "", uri])
            .spawn()
            .map_err(|e| format!("Falha ao abrir Steam URI: {e}"))?;
        return Ok(());
    }

    let path = Path::new(uri);
    if path.is_file() {
        info!("Abrindo executável customizado: {} ({})", entry.name, uri);
        let mut cmd = Command::new(path);
        if let Some(parent) = path.parent() {
            cmd.current_dir(parent);
        }
        cmd.spawn()
            .map_err(|e| format!("Falha ao abrir jogo: {e}"))?;
        return Ok(());
    }

    Err(format!("Caminho de jogo não encontrado: {uri}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_library_folders_vdf() {
        let sample = r#"
"libraryfolders"
{
    "0"
    {
        "path"		"C:\\Program Files (x86)\\Steam"
        "label"		""
    }
    "1"
    {
        "path"		"F:\\SteamLibrary"
    }
}
"#;
        let libs = parse_library_folders(sample);
        assert_eq!(
            libs,
            vec![
                r"C:\Program Files (x86)\Steam".to_string(),
                r"F:\SteamLibrary".to_string()
            ]
        );
    }

    #[test]
    fn parses_app_manifest_acf() {
        let acf = r#"
"AppState"
{
    "appid"		"1426210"
    "Universe"		"1"
    "name"		"It Takes Two"
    "StateFlags"		"4"
}
"#;
        let game = parse_app_manifest(acf).expect("deveria parsear");
        assert_eq!(game.id, "steam_1426210");
        assert_eq!(game.name, "It Takes Two");
        assert_eq!(game.source, "steam");
        assert_eq!(game.launch_uri.as_deref(), Some("steam://rungameid/1426210"));
    }

    #[test]
    fn ignores_redistributables() {
        assert!(is_ignored_steam_entry("Steamworks Common Redistributables"));
        assert!(is_ignored_steam_entry("Proton 9.0"));
        assert!(!is_ignored_steam_entry("Cuphead"));
    }

    #[test]
    fn public_catalog_hides_local_paths() {
        let game = GameEntry {
            id: "custom_1".into(),
            name: "RetroArch".into(),
            source: "custom".into(),
            launch_uri: Some(r"C:\Jogos\retroarch.exe".into()),
        };
        let json = serde_json::to_string(&game).unwrap();
        assert!(!json.contains("launch_uri") && !json.contains("retroarch.exe"), "{json}");
    }
}
