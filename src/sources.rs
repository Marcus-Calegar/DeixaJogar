//! O que dá para mostrar (telas e janelas) e quais programas estão fazendo som.
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Screen,
    Window,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Source {
    pub kind: Kind,
    /// Identificador do Windows (HMONITOR ou HWND).
    pub id: i64,
    pub title: String,
    pub width: u32,
    pub height: u32,
    pub primary: bool,
    /// Atualização da tela em Hz, quando conhecida.
    pub hz: Option<u32>,
    /// Programa dono da janela, para já escolher o som dele.
    #[serde(skip)]
    pub exe: String,
}

impl Source {
    /// Largura e altura do vídeo: nunca maior que a fonte, sempre par. `0` mantém a fonte.
    pub fn fit(&self, max_height: u32) -> (u32, u32) {
        let (w, h) = (self.width.max(2), self.height.max(2));
        if max_height == 0 || h <= max_height {
            return (w & !1, h & !1);
        }
        let scaled = (w as u64 * max_height as u64 / h as u64) as u32;
        (scaled.max(2) & !1, max_height & !1)
    }
}

/// Programa com som aberto no Windows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SoundApp {
    /// Nome do executável em minúsculas: identifica o programa entre aberturas.
    pub exe: String,
    pub name: String,
    /// Processo principal; a captura inclui os filhos dele.
    pub pid: u32,
}

#[cfg_attr(not(windows), allow(dead_code))]
/// Nome amigável de programas comuns; os outros usam o título da janela ou o do executável.
pub fn friendly_name(exe: &str, window_title: Option<&str>) -> String {
    let known = match exe {
        "chrome.exe" => "Google Chrome",
        "msedge.exe" => "Microsoft Edge",
        "firefox.exe" => "Firefox",
        "opera.exe" => "Opera",
        "brave.exe" => "Brave",
        "discord.exe" => "Discord",
        "spotify.exe" => "Spotify",
        "whatsapp.exe" | "whatsapp.root.exe" => "WhatsApp",
        "steam.exe" | "steamwebhelper.exe" => "Steam",
        _ => "",
    };
    if !known.is_empty() {
        return known.to_string();
    }
    if let Some(title) = window_title.map(str::trim).filter(|t| !t.is_empty()) {
        return title.chars().take(40).collect();
    }
    let stem = exe.strip_suffix(".exe").unwrap_or(exe);
    let mut chars = stem.chars();
    chars.next().map_or_else(String::new, |c| c.to_uppercase().chain(chars).collect())
}

/// Ao mostrar a tela inteira, conversa e navegador ficam de fora até o dono liberar.
pub fn is_private_sound(exe: &str) -> bool {
    const PRIVATE: [&str; 15] = [
        "discord.exe", "discordptb.exe", "discordcanary.exe", "whatsapp.exe", "whatsapp.root.exe",
        "telegram.exe", "ms-teams.exe", "teams.exe", "zoom.exe", "chrome.exe", "msedge.exe",
        "firefox.exe", "opera.exe", "brave.exe", "spotify.exe",
    ];
    PRIVATE.contains(&exe)
}

/// Situação da janela mostrada.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Presence {
    Visible,
    Minimized,
    Gone,
}

/// O jogo fechou a janela e abriu outra (do lançador para o jogo, troca de resolução): acha a nova
/// pelo mesmo programa, preferindo a maior.
pub fn replacement(old: &Source, list: &[Source]) -> Option<Source> {
    list.iter()
        .filter(|s| s.kind == Kind::Window && !s.exe.is_empty() && s.exe == old.exe)
        .max_by_key(|s| s.width as u64 * s.height as u64)
        .cloned()
}

#[cfg(windows)]
pub use real::{area_on_desktop, presence, sound_apps, sources};
#[cfg(not(windows))]
pub use fake::{presence, sound_apps, sources};

/// Fora do Windows não há captura: estas fontes fixas permitem testar o resto do app.
#[cfg(not(windows))]
mod fake {
    use super::*;

    pub fn sources() -> Vec<Source> {
        let size = std::env::var("E2E_SCREEN").unwrap_or_else(|_| "1280x720".into());
        let (w, h) = size.split_once('x').unwrap_or(("1280", "720"));
        let (width, height) = (w.parse().unwrap_or(1280), h.parse().unwrap_or(720));
        let make = |kind, id, title: &str, exe: &str| Source {
            kind,
            id,
            title: title.into(),
            width,
            height,
            primary: id == 1,
            hz: (kind == Kind::Screen).then_some(60),
            exe: exe.into(),
        };
        vec![
            make(Kind::Screen, 1, "Tela 1", ""),
            make(Kind::Window, 77, "Jogo de teste", "jogo.exe"),
            make(Kind::Window, 78, "Conversa particular", "discord.exe"),
        ]
    }

    pub fn presence(source: &Source) -> Presence {
        let asked = std::env::var("E2E_WINDOW_FILE").ok().and_then(|f| std::fs::read_to_string(f).ok());
        match asked.as_deref().map(str::trim) {
            Some("minimizada") if source.kind == Kind::Window => Presence::Minimized,
            _ => Presence::Visible,
        }
    }

    pub fn sound_apps() -> Result<Vec<SoundApp>, String> {
        Ok([("jogo.exe", "Jogo de teste", 440), ("chrome.exe", "Google Chrome", 1000), ("discord.exe", "Discord", 2000)]
            .map(|(exe, name, pid)| SoundApp { exe: exe.into(), name: name.into(), pid })
            .to_vec())
    }
}

#[cfg(windows)]
mod real {
    use super::*;
    use std::collections::HashMap;
    use std::mem::{size_of, zeroed};
    use windows_sys::core::BOOL;
    use windows_sys::Win32::Foundation::{CloseHandle, HWND, LPARAM, POINT, RECT};
    use windows_sys::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
    use windows_sys::Win32::Graphics::Gdi::{
        ClientToScreen, EnumDisplayMonitors, EnumDisplaySettingsW, GetMonitorInfoW, DEVMODEW, ENUM_CURRENT_SETTINGS,
        HDC, HMONITOR, MONITORINFO, MONITORINFOEXW,
    };
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetClientRect, GetWindow, GetWindowLongPtrW, GetWindowTextW,
        GetWindowThreadProcessId, IsIconic, IsWindow, IsWindowVisible, GWL_EXSTYLE, GW_OWNER, WS_EX_TOOLWINDOW,
    };

    fn text(wide: &[u16]) -> String {
        let end = wide.iter().position(|c| *c == 0).unwrap_or(wide.len());
        String::from_utf16_lossy(&wide[..end])
    }

    /// pid -> (pai, executável em minúsculas)
    fn processes() -> HashMap<u32, (u32, String)> {
        let mut out = HashMap::new();
        // SAFETY: estrutura com tamanho preenchido, percorrida como a API documenta.
        unsafe {
            let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if snap.is_null() || snap as isize == -1 {
                return out;
            }
            let mut entry: PROCESSENTRY32W = zeroed();
            entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;
            let mut more = Process32FirstW(snap, &mut entry);
            while more != 0 {
                let exe = text(&entry.szExeFile).to_lowercase();
                out.insert(entry.th32ProcessID, (entry.th32ParentProcessID, exe));
                more = Process32NextW(snap, &mut entry);
            }
            CloseHandle(snap);
        }
        out
    }

    /// Navegadores e jogos tocam som em processos filhos: sobe até o primeiro com o mesmo nome.
    fn root_of(pid: u32, all: &HashMap<u32, (u32, String)>) -> u32 {
        let Some((_, exe)) = all.get(&pid) else {
            return pid;
        };
        let mut current = pid;
        for _ in 0..16 {
            match all.get(&current).and_then(|(parent, _)| Some((*parent, all.get(parent)?))) {
                Some((parent, (_, name))) if name == exe && parent != current => current = parent,
                _ => break,
            }
        }
        current
    }

    pub fn presence(source: &Source) -> Presence {
        if source.kind == Kind::Screen {
            return Presence::Visible;
        }
        let w = source.id as HWND;
        // SAFETY: consultas por identificador; um inválido só responde "não".
        unsafe {
            if IsWindow(w) == 0 {
                Presence::Gone
            } else if IsIconic(w) != 0 {
                Presence::Minimized
            } else {
                Presence::Visible
            }
        }
    }

    /// Posição e tamanho atuais, em pixels, no conjunto de todas as telas.
    pub fn area_on_desktop(source: &Source) -> Option<(i32, i32, i32, i32)> {
        // SAFETY: estruturas zeradas, com tamanho informado onde a API pede.
        unsafe {
            if source.kind == Kind::Window {
                let w = source.id as HWND;
                let mut r: RECT = zeroed();
                let mut corner = POINT { x: 0, y: 0 };
                let ok = GetClientRect(w, &mut r) != 0 && ClientToScreen(w, &mut corner) != 0;
                return (ok && r.right > 0).then_some((corner.x, corner.y, r.right, r.bottom));
            }
            let mut info: MONITORINFO = zeroed();
            info.cbSize = size_of::<MONITORINFO>() as u32;
            let r = (GetMonitorInfoW(source.id as HMONITOR, &mut info) != 0).then_some(info.rcMonitor)?;
            Some((r.left, r.top, r.right - r.left, r.bottom - r.top))
        }
    }

    fn screens() -> Vec<Source> {
        unsafe extern "system" fn each(m: HMONITOR, _: HDC, _: *mut RECT, out: LPARAM) -> BOOL {
            // SAFETY: `out` é o vetor passado em `screens`, vivo durante toda a enumeração.
            unsafe {
                let list = &mut *(out as *mut Vec<Source>);
                let mut info: MONITORINFOEXW = zeroed();
                info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
                if GetMonitorInfoW(m, (&raw mut info).cast::<MONITORINFO>()) == 0 {
                    return 1;
                }
                let mut mode: DEVMODEW = zeroed();
                mode.dmSize = size_of::<DEVMODEW>() as u16;
                let known = EnumDisplaySettingsW(info.szDevice.as_ptr(), ENUM_CURRENT_SETTINGS, &mut mode) != 0;
                let r = info.monitorInfo.rcMonitor;
                // O modo traz pixels reais; o retângulo pode vir reduzido pela escala do Windows
                let (width, height) = if known {
                    (mode.dmPelsWidth, mode.dmPelsHeight)
                } else {
                    ((r.right - r.left) as u32, (r.bottom - r.top) as u32)
                };
                list.push(Source {
                    kind: Kind::Screen,
                    id: m as i64,
                    title: String::new(),
                    width,
                    height,
                    primary: info.monitorInfo.dwFlags & 1 == 1,
                    hz: (known && mode.dmDisplayFrequency > 1).then_some(mode.dmDisplayFrequency),
                    exe: String::new(),
                });
            }
            1
        }
        let mut list: Vec<Source> = Vec::new();
        // SAFETY: a função de retorno só usa o ponteiro durante esta chamada.
        unsafe { EnumDisplayMonitors(std::ptr::null_mut(), std::ptr::null(), Some(each), &raw mut list as LPARAM) };
        list.sort_by_key(|s| !s.primary);
        for (i, s) in list.iter_mut().enumerate() {
            s.title = format!("Tela {}", i + 1);
        }
        list
    }

    /// (janela, título, pid, largura, altura), da que está na frente para trás.
    fn windows() -> Vec<(i64, String, u32, u32, u32)> {
        type Found = Vec<(i64, String, u32, u32, u32)>;
        unsafe extern "system" fn each(w: HWND, out: LPARAM) -> BOOL {
            // SAFETY: `out` é o vetor passado em `windows`, vivo durante toda a enumeração.
            unsafe {
                let list = &mut *(out as *mut Found);
                let tool = GetWindowLongPtrW(w, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW != 0;
                if IsWindowVisible(w) == 0 || IsIconic(w) != 0 || tool || !GetWindow(w, GW_OWNER).is_null() {
                    return 1;
                }
                // Apps da loja suspensos aparecem como visíveis, mas estão "encobertos"
                let mut cloaked = 0u32;
                DwmGetWindowAttribute(w, DWMWA_CLOAKED as u32, (&raw mut cloaked).cast(), 4);
                let mut buf = [0u16; 256];
                let n = GetWindowTextW(w, buf.as_mut_ptr(), buf.len() as i32);
                let mut r: RECT = zeroed();
                GetClientRect(w, &mut r);
                if cloaked != 0 || n == 0 || r.right < 160 || r.bottom < 120 {
                    return 1;
                }
                let mut pid = 0;
                GetWindowThreadProcessId(w, &mut pid);
                list.push((w as i64, text(&buf), pid, r.right as u32, r.bottom as u32));
            }
            1
        }
        let mut list: Found = Vec::new();
        // SAFETY: a função de retorno só usa o ponteiro durante esta chamada.
        unsafe { EnumWindows(Some(each), &raw mut list as LPARAM) };
        list
    }

    pub fn sources() -> Vec<Source> {
        let all = processes();
        let mut list = screens();
        for (id, title, pid, width, height) in windows() {
            let exe = all.get(&pid).map_or_else(String::new, |(_, exe)| exe.clone());
            // A própria janela do app e partes do Windows não interessam a ninguém
            let ours = title == "DeixaJogar" || title.ends_with("Querem jogar!");
            if ours || ["textinputhost.exe", "applicationframehost.exe"].contains(&exe.as_str()) || title == "Program Manager" {
                continue;
            }
            list.push(Source { kind: Kind::Window, id, title, width, height, primary: false, hz: None, exe });
        }
        list
    }

    pub fn sound_apps() -> Result<Vec<SoundApp>, String> {
        use wasapi::{DeviceEnumerator, Direction, SessionState};
        let err = |e: wasapi::WasapiError| e.to_string();
        #[allow(deprecated)]
        let _ = wasapi::initialize_mta();
        let device = DeviceEnumerator::new()
            .and_then(|e| e.get_default_device(Direction::Render))
            .map_err(err)?;
        let sessions = device
            .get_iaudiosessionmanager()
            .and_then(|m| m.get_audiosessionenumerator())
            .map_err(err)?;
        let all = processes();
        let titles = windows();
        let mut out: Vec<SoundApp> = Vec::new();
        for i in 0..sessions.get_count().map_err(err)? {
            let Ok(session) = sessions.get_session(i) else { continue };
            if matches!(session.get_state(), Ok(SessionState::Expired)) {
                continue;
            }
            let pid = session.get_process_id().unwrap_or(0);
            let Some((_, exe)) = all.get(&pid) else { continue };
            // pid 0 são os avisos do próprio Windows
            if pid == 0 || exe == "deixajogar.exe" || out.iter().any(|a| a.exe == *exe) {
                continue;
            }
            let root = root_of(pid, &all);
            let title = titles.iter().find(|t| root_of(t.2, &all) == root).map(|t| t.1.as_str());
            out.push(SoundApp {
                name: friendly_name(exe, title),
                exe: exe.clone(),
                pid: root,
            });
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn src(width: u32, height: u32) -> Source {
        Source { kind: Kind::Screen, id: 1, title: String::new(), width, height, primary: true, hz: None, exe: String::new() }
    }

    #[test]
    fn video_never_grows_and_is_always_even() {
        assert_eq!(src(3840, 2160).fit(1080), (1920, 1080));
        assert_eq!(src(3840, 2160).fit(0), (3840, 2160), "Fonte mantém tudo");
        assert_eq!(src(1280, 720).fit(1440), (1280, 720));
        assert_eq!(src(1367, 769).fit(0), (1366, 768));
        assert_eq!(src(3440, 1440).fit(1080), (2580, 1080));
    }

    #[test]
    fn names_people_recognize() {
        assert_eq!(friendly_name("chrome.exe", Some("video qualquer - YouTube")), "Google Chrome");
        assert_eq!(friendly_name("ittakestwo.exe", Some("It Takes Two")), "It Takes Two");
        assert_eq!(friendly_name("jogo.exe", None), "Jogo");
        assert!(is_private_sound("discord.exe") && !is_private_sound("jogo.exe"));
    }

    #[test]
    fn follows_the_game_to_its_new_window() {
        let win = |id, exe: &str, width| Source { kind: Kind::Window, id, exe: exe.into(), ..src(width, 720) };
        let list = [src(1920, 1080), win(1, "outro.exe", 1900), win(2, "jogo.exe", 300), win(3, "jogo.exe", 1280)];
        assert_eq!(replacement(&win(9, "jogo.exe", 1280), &list).unwrap().id, 3);
        assert!(replacement(&win(9, "fechado.exe", 1280), &list).is_none());
        assert!(replacement(&src(1920, 1080), &list).is_none());
    }

    /// Roda de verdade no Windows do GitHub.
    #[test]
    fn listing_does_not_crash() {
        let list = sources();
        println!("{list:#?}");
        assert!(list.iter().any(|s| s.kind == Kind::Screen && s.width > 0));
        println!("{:?}", sound_apps());
    }
}
