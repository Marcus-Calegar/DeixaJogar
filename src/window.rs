//! A janela do app: o Edge (que já vem no Windows) em modo aplicativo, sem abas nem endereço.
use crate::state::AppState;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};
use tracing::{info, warn};

/// Amarra tudo o que o app abrir à vida dele. Mesmo se ele for fechado à força, o Windows encerra
/// junto a captura de tela: ninguém continua sendo filmado sem saber.
#[cfg(windows)]
pub fn tie_children_to_app() {
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
        SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    // SAFETY: estrutura zerada e com o tamanho informado. O identificador do grupo fica aberto de
    // propósito: é o fechamento dele, no fim do processo, que encerra os filhos.
    let ok = unsafe {
        let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        !job.is_null()
            && SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                (&raw const info).cast(),
                std::mem::size_of_val(&info) as u32,
            ) != 0
            && AssignProcessToJobObject(job, GetCurrentProcess()) != 0
    };
    if !ok {
        warn!("Não consegui amarrar os processos filhos ao app.");
    }
}

#[cfg(not(windows))]
pub fn tie_children_to_app() {}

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
