//! A janela do app: o Edge (que já vem no Windows) em modo aplicativo, sem abas nem endereço.
use crate::state::AppState;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};
use tracing::{info, warn};

/// Medidas em pixels reais (com a escala do Windows em 150%, o mouse cairia no lugar errado) e
/// relógio de 1 ms (o padrão de 15 ms seguraria os pacotes de vídeo).
#[cfg(windows)]
pub fn prepare_windows() {
    use windows_sys::Win32::Media::timeBeginPeriod;
    use windows_sys::Win32::UI::HiDpi::{
        SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
    };
    // SAFETY: ajustes do próprio processo, feitos uma vez na abertura.
    unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        timeBeginPeriod(1);
    }
}

#[cfg(not(windows))]
pub fn prepare_windows() {}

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

/// Pergunta ao Windows se a janela do app ainda existe, mesmo minimizada. O processo do navegador não
/// serve de prova: ele entrega a janela a outro, ou continua vivo depois de fechada.
#[cfg(windows)]
fn is_on_screen() -> bool {
    use windows_sys::Win32::Foundation::{HWND, LPARAM};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetClassNameW, GetWindowTextW, IsWindowVisible,
    };
    unsafe extern "system" fn check(w: HWND, found: LPARAM) -> i32 {
        let (mut class, mut title) = ([0u16; 64], [0u16; 128]);
        // SAFETY: os tamanhos informados são os dos próprios vetores.
        let (c, t) = unsafe {
            if IsWindowVisible(w) == 0 {
                return 1;
            }
            (
                GetClassNameW(w, class.as_mut_ptr(), class.len() as i32),
                GetWindowTextW(w, title.as_mut_ptr(), title.len() as i32),
            )
        };
        let text = |v: &[u16], n: i32| String::from_utf16_lossy(&v[..n.max(0) as usize]);
        if text(&class, c).starts_with("Chrome_WidgetWin") && is_our_title(&text(&title, t)) {
            // SAFETY: aponta para o `bool` de quem chamou, vivo durante toda a busca.
            unsafe { *(found as *mut bool) = true };
            return 0;
        }
        1
    }
    let mut found = false;
    // SAFETY: a função acima tem a assinatura pedida e só roda durante esta chamada.
    unsafe { EnumWindows(Some(check), &raw mut found as LPARAM) };
    found
}

#[cfg(not(windows))]
fn is_on_screen() -> bool {
    false
}

/// Todas as páginas do app começam assim; a do GitHub, aberta no navegador, não.
#[cfg(any(windows, test))]
fn is_our_title(title: &str) -> bool {
    title.starts_with("DeixaJogar")
}

/// O app só se encerra com certeza de que ninguém o está usando. Página sem contato não basta: ela
/// recarrega, troca de tela e o Windows a adormece. Já aconteceu de fechar no meio da partida.
fn is_abandoned(pages: usize, window_open: Option<bool>, playing: bool, quiet: Duration) -> bool {
    pages == 0
        && match window_open {
            Some(open) => !open && quiet > Duration::from_secs(4),
            // Nunca vimos a janela (outro navegador): só o tempo diz, e sem partida em curso
            None => !playing && quiet > Duration::from_secs(600),
        }
}

/// Termina quando a janela é fechada.
pub async fn wait_closed(state: &AppState) {
    let mut window_seen = false;
    let mut seen = Instant::now();
    loop {
        tokio::time::sleep(Duration::from_secs(1)).await;
        let pages = state.windows.load(Ordering::SeqCst);
        if pages > 0 {
            seen = Instant::now();
        }
        let on_screen = is_on_screen();
        window_seen |= on_screen;
        let open = window_seen.then_some(on_screen);
        let playing = !state.sessions.read().await.is_empty();
        if is_abandoned(pages, open, playing, seen.elapsed()) {
            info!("Janela fechada.");
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn never_closes_during_a_match() {
        let long = Duration::from_secs(3600);
        assert!(!is_abandoned(0, Some(true), false, long), "janela aberta, página adormecida");
        assert!(!is_abandoned(0, None, true, long), "alguém jogando");
        assert!(!is_abandoned(1, Some(false), false, long));
        assert!(!is_abandoned(0, Some(false), false, Duration::from_secs(2)), "recarregando");
        assert!(is_abandoned(0, Some(false), true, Duration::from_secs(5)), "fechou a janela");
        assert!(is_abandoned(0, None, false, long));
    }

    /// Se uma página mudar de título, o app deixaria de reconhecer a própria janela.
    #[test]
    fn every_page_is_recognized_as_ours() {
        for page in [include_str!("../web/index.html"), include_str!("../web/play.html")] {
            let title = page.split("<title>").nth(1).unwrap().split('<').next().unwrap();
            assert!(is_our_title(title), "{title}");
        }
        for script in [include_str!("../web/app.js"), include_str!("../web/player.js")] {
            for line in script.lines().filter(|l| l.contains("document.title =")) {
                assert_eq!(line.matches("\"DeixaJogar").count() + line.matches("`DeixaJogar").count(), 2, "{line}");
            }
        }
        assert!(!is_our_title("GitHub - Marcus-Calegar/DeixaJogar"));
    }
}
