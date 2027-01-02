//! A janela do app: o Edge (que já vem no Windows) em modo aplicativo, sem abas nem endereço.
use crate::state::AppState;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};
use tracing::{info, warn};

pub fn open(url: &str, data_dir: &Path) {
    let roots = ["ProgramFiles(x86)", "ProgramFiles", "LOCALAPPDATA"];
    let apps = [r"Microsoft\Edge\Application\msedge.exe", r"Google\Chrome\Application\chrome.exe"];
    let browser = apps.iter().find_map(|app| {
        roots
            .iter()
            .filter_map(std::env::var_os)
            .map(|r| Path::new(&r).join(app))
            .find(|p| p.is_file())
    });
    let result = match browser {
        Some(exe) => Command::new(exe)
            .arg(format!("--app={url}"))
            // Perfil só do app: não mistura com a navegação da pessoa e permite som sem clique
            .arg(format!("--user-data-dir={}", data_dir.join("janela").display()))
            .args(["--autoplay-policy=no-user-gesture-required", "--no-first-run"])
            .args(["--no-default-browser-check", "--disable-background-mode", "--window-size=1180,820"])
            // Quem joga minimiza esta janela: ela precisa continuar acordada
            .args(["--disable-background-timer-throttling", "--disable-renderer-backgrounding"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn(),
        None if cfg!(windows) => Command::new("cmd").args(["/C", "start", "", url]).spawn(),
        None => Command::new("xdg-open").arg(url).spawn(),
    };
    if let Err(e) = result {
        warn!("Não consegui abrir a janela ({e}). Abra {url} no navegador.");
    }
}

/// Termina quando a janela é fechada. Recarregar a página não conta.
pub async fn wait_closed(state: &AppState) {
    const GRACE: Duration = Duration::from_secs(6);
    // A primeira abertura em um PC lento pode demorar
    let mut deadline = Instant::now() + Duration::from_secs(120);
    loop {
        tokio::time::sleep(Duration::from_secs(1)).await;
        if state.windows.load(Ordering::SeqCst) > 0 {
            deadline = Instant::now() + GRACE;
        } else if Instant::now() > deadline {
            info!("Janela fechada.");
            return;
        }
    }
}
