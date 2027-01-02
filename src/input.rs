//! Teclado e mouse do amigo neste PC. Só funciona para quem o dono liberou, e solta tudo se a
//! permissão, a conexão ou a partida acabar.
use crate::gamepad::MAX_PADS;
use crate::sources::Source;
use serde::Deserialize;
use std::collections::BTreeSet;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Sem nenhum sinal do amigo por este tempo, as teclas são soltas.
const SILENCE: Duration = Duration::from_millis(800);

/// Onde está o mouse: ponto na imagem (0 a 1) ou, com o jogo prendendo o cursor, o total andado
/// desde o começo. O total faz um pacote perdido não custar nada: o seguinte já traz tudo.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(untagged)]
pub enum Pointer {
    At { x: f64, y: f64 },
    Total { tx: f64, ty: f64 },
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum Event {
    /// Tecla física, pelo nome do navegador (`KeyA`, `Enter`...).
    Key { code: String, down: bool },
    /// 0 esquerdo, 1 meio, 2 direito, 3 e 4 laterais. Leva a posição, para clicar no lugar certo.
    Button { button: u8, down: bool, at: Pointer },
    Wheel { x: f64, y: f64 },
    Move { seq: u32, at: Pointer },
    /// A janela do amigo perdeu o foco.
    Clear,
}

pub trait Backend: Send {
    /// Confere se o que será digitado cai no lugar certo. `false` descarta o evento.
    fn ready(&mut self, target: &Source) -> bool;
    fn key(&mut self, scan: u16, extended: bool, down: bool);
    fn button(&mut self, button: u8, down: bool);
    fn wheel(&mut self, x: i32, y: i32);
    fn move_to(&mut self, target: &Source, x: f64, y: f64);
    fn move_by(&mut self, dx: i32, dy: i32);
}

enum Cmd {
    Event(usize, Event),
    Alive(usize),
    Release(usize),
}

pub struct RemoteInput {
    tx: Sender<Cmd>,
    target: Arc<Mutex<Source>>,
}

impl RemoteInput {
    pub fn new(target: Source) -> Self {
        Self::with_backend(target, Box::new(backend::System))
    }

    fn with_backend(target: Source, backend: Box<dyn Backend>) -> Self {
        let (tx, rx) = mpsc::channel();
        let target = Arc::new(Mutex::new(target));
        let shared = Arc::clone(&target);
        std::thread::Builder::new()
            .name("teclado".into())
            .spawn(move || run(rx, backend, &shared))
            .expect("thread de teclado");
        Self { tx, target }
    }

    pub fn aim(&self, source: Source) {
        *self.target.lock().unwrap() = source;
    }

    pub fn send(&self, slot: usize, event: Event) {
        let _ = self.tx.send(Cmd::Event(slot, event));
    }

    /// Qualquer pacote do amigo prova que ele continua lá.
    pub fn alive(&self, slot: usize) {
        let _ = self.tx.send(Cmd::Alive(slot));
    }

    pub fn release(&self, slot: usize) {
        let _ = self.tx.send(Cmd::Release(slot));
    }
}

#[derive(Default)]
struct Guest {
    keys: BTreeSet<(u16, bool)>,
    buttons: BTreeSet<u8>,
    seen: Option<Instant>,
    last_seq: Option<u32>,
    total: Option<(f64, f64)>,
}

impl Guest {
    fn release(&mut self, out: &mut dyn Backend) {
        for (scan, extended) in std::mem::take(&mut self.keys) {
            out.key(scan, extended, false);
        }
        for b in std::mem::take(&mut self.buttons) {
            out.button(b, false);
        }
        self.total = None;
        self.last_seq = None;
    }

    fn point(&mut self, at: Pointer, target: &Source, out: &mut dyn Backend) {
        match at {
            Pointer::At { x, y } if x.is_finite() && y.is_finite() => {
                self.total = None;
                out.move_to(target, x.clamp(0.0, 1.0), y.clamp(0.0, 1.0));
            }
            Pointer::Total { tx, ty } if tx.is_finite() && ty.is_finite() => {
                // O primeiro só marca o ponto de partida
                let (px, py) = self.total.unwrap_or((tx, ty));
                let (dx, dy) = ((tx - px).trunc(), (ty - py).trunc());
                self.total = Some((px + dx, py + dy));
                // Um salto absurdo é contagem recomeçada, não movimento
                if (dx != 0.0 || dy != 0.0) && dx.abs() < 5000.0 && dy.abs() < 5000.0 {
                    out.move_by(dx as i32, dy as i32);
                }
            }
            _ => {}
        }
    }
}

fn run(rx: Receiver<Cmd>, mut out: Box<dyn Backend>, target: &Mutex<Source>) {
    let mut guests: [Guest; MAX_PADS] = Default::default();
    loop {
        let cmd = match rx.recv_timeout(Duration::from_millis(200)) {
            Ok(c) => Some(c),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => break,
        };
        let now = Instant::now();
        if let Some(Cmd::Alive(i) | Cmd::Event(i, _)) = &cmd {
            guests[*i].seen = Some(now);
        }
        for g in &mut guests {
            let holding = !g.keys.is_empty() || !g.buttons.is_empty();
            if holding && g.seen.is_none_or(|at| now.duration_since(at) > SILENCE) {
                g.release(&mut *out);
            }
        }
        match cmd {
            Some(Cmd::Release(i)) => guests[i].release(&mut *out),
            Some(Cmd::Event(i, event)) => {
                let source = target.lock().unwrap().clone();
                apply(&mut guests[i], event, &source, &mut *out);
            }
            _ => {}
        }
    }
    for g in &mut guests {
        g.release(&mut *out);
    }
}

fn apply(g: &mut Guest, event: Event, target: &Source, out: &mut dyn Backend) {
    // Soltar vale sempre; apertar e mover, só no alvo certo
    let releasing = matches!(
        event,
        Event::Key { down: false, .. } | Event::Button { down: false, .. } | Event::Clear
    );
    if !releasing && !out.ready(target) {
        return;
    }
    match event {
        Event::Key { code, down } => {
            let Some(key) = scan_code(&code) else { return };
            if down {
                g.keys.insert(key);
            } else if !g.keys.remove(&key) {
                return;
            }
            out.key(key.0, key.1, down);
        }
        Event::Button { button, down, at } if button < 5 => {
            g.point(at, target, out);
            if down {
                g.buttons.insert(button);
            } else if !g.buttons.remove(&button) {
                return;
            }
            out.button(button, down);
        }
        Event::Button { .. } => {}
        Event::Wheel { x, y } => {
            let step = |v: f64| if v.is_finite() { v.clamp(-1200.0, 1200.0) as i32 } else { 0 };
            out.wheel(step(x), step(y));
        }
        Event::Move { seq, at } => {
            // O canal do movimento não garante ordem: posição velha não pode puxar o mouse de volta
            if g.last_seq.is_some_and(|last| (seq.wrapping_sub(last) as i32) <= 0) {
                return;
            }
            g.last_seq = Some(seq);
            g.point(at, target, out);
        }
        Event::Clear => g.release(out),
    }
}

/// Posição física da tecla (conjunto 1) e se é das "estendidas". Jogos leem a posição, e o teclado
/// de quem recebe decide a letra: ABNT2 com ABNT2 funciona sem ajuste.
pub fn scan_code(code: &str) -> Option<(u16, bool)> {
    const LETTERS: [u16; 26] = [
        0x1E, 0x30, 0x2E, 0x20, 0x12, 0x21, 0x22, 0x23, 0x17, 0x24, 0x25, 0x26, 0x32, 0x31, 0x18, 0x19,
        0x10, 0x13, 0x1F, 0x14, 0x16, 0x2F, 0x11, 0x2D, 0x15, 0x2C,
    ];
    if let Some([c @ b'A'..=b'Z']) = code.strip_prefix("Key").map(str::as_bytes) {
        return Some((LETTERS[(c - b'A') as usize], false));
    }
    if let Some([c @ b'0'..=b'9']) = code.strip_prefix("Digit").map(str::as_bytes) {
        return Some((if *c == b'0' { 0x0B } else { (c - b'1') as u16 + 2 }, false));
    }
    if let Some([c @ b'0'..=b'9']) = code.strip_prefix("Numpad").map(str::as_bytes) {
        const PAD: [u16; 10] = [0x52, 0x4F, 0x50, 0x51, 0x4B, 0x4C, 0x4D, 0x47, 0x48, 0x49];
        return Some((PAD[(c - b'0') as usize], false));
    }
    if let Some(n) = code.strip_prefix('F').and_then(|n| n.parse::<u16>().ok()) {
        return match n {
            1..=10 => Some((0x3A + n, false)),
            11 | 12 => Some((0x57 + n - 11, false)),
            _ => None,
        };
    }
    Some(match code {
        "Escape" => (0x01, false),
        "Minus" => (0x0C, false),
        "Equal" => (0x0D, false),
        "Backspace" => (0x0E, false),
        "Tab" => (0x0F, false),
        "BracketLeft" => (0x1A, false),
        "BracketRight" => (0x1B, false),
        "Enter" => (0x1C, false),
        "ControlLeft" => (0x1D, false),
        "Semicolon" => (0x27, false),
        "Quote" => (0x28, false),
        "Backquote" => (0x29, false),
        "ShiftLeft" => (0x2A, false),
        "Backslash" => (0x2B, false),
        "Comma" => (0x33, false),
        "Period" => (0x34, false),
        "Slash" => (0x35, false),
        "ShiftRight" => (0x36, false),
        "NumpadMultiply" => (0x37, false),
        "AltLeft" => (0x38, false),
        "Space" => (0x39, false),
        "CapsLock" => (0x3A, false),
        "ScrollLock" => (0x46, false),
        "NumpadSubtract" => (0x4A, false),
        "NumpadAdd" => (0x4E, false),
        "NumpadDecimal" => (0x53, false),
        "IntlBackslash" => (0x56, false),
        // "/ ?" do ABNT2 e o ponto do teclado numérico brasileiro
        "IntlRo" => (0x73, false),
        "NumpadComma" => (0x7E, false),
        "NumpadEnter" => (0x1C, true),
        "ControlRight" => (0x1D, true),
        "NumpadDivide" => (0x35, true),
        "PrintScreen" => (0x37, true),
        "AltRight" => (0x38, true),
        "NumLock" => (0x45, true),
        "Home" => (0x47, true),
        "ArrowUp" => (0x48, true),
        "PageUp" => (0x49, true),
        "ArrowLeft" => (0x4B, true),
        "ArrowRight" => (0x4D, true),
        "End" => (0x4F, true),
        "ArrowDown" => (0x50, true),
        "PageDown" => (0x51, true),
        "Insert" => (0x52, true),
        "Delete" => (0x53, true),
        "MetaLeft" => (0x5B, true),
        "MetaRight" => (0x5C, true),
        "ContextMenu" => (0x5D, true),
        _ => return None,
    })
}

/// O jogo esconde o cursor quando usa o mouse para a câmera. O navegador do amigo precisa saber,
/// para prender o mouse dele também.
pub fn cursor_visible() -> bool {
    backend::cursor_visible()
}

#[cfg(not(windows))]
mod backend {
    use super::*;

    /// Sem Windows não há onde digitar: registra, para os testes conferirem.
    pub struct System;

    impl Backend for System {
        fn ready(&mut self, _: &Source) -> bool {
            true
        }
        fn key(&mut self, scan: u16, extended: bool, down: bool) {
            tracing::info!("entrada: tecla {scan:#x} {extended} {down}");
        }
        fn button(&mut self, button: u8, down: bool) {
            tracing::info!("entrada: botão {button} {down}");
        }
        fn wheel(&mut self, x: i32, y: i32) {
            tracing::info!("entrada: roda {x} {y}");
        }
        fn move_to(&mut self, _: &Source, x: f64, y: f64) {
            tracing::info!("entrada: ponto {x:.2} {y:.2}");
        }
        fn move_by(&mut self, dx: i32, dy: i32) {
            tracing::info!("entrada: andou {dx} {dy}");
        }
    }

    pub fn cursor_visible() -> bool {
        std::env::var_os("E2E_CURSOR_HIDDEN").is_none()
    }
}

#[cfg(windows)]
mod backend {
    use super::*;
    use crate::sources::{area_on_desktop, Kind};
    use std::mem::{size_of, zeroed};
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetAncestor, GetCursorInfo, GetForegroundWindow, GetSystemMetrics, SetForegroundWindow,
        CURSORINFO, CURSOR_SHOWING, GA_ROOT, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN,
        SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
    };

    pub struct System;

    fn send(input: INPUT) {
        // SAFETY: uma estrutura completa, com o tamanho dela informado.
        unsafe { SendInput(1, &input, size_of::<INPUT>() as i32) };
    }

    fn mouse(dx: i32, dy: i32, data: i32, flags: u32) {
        send(INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx,
                    dy,
                    mouseData: data as _,
                    dwFlags: flags,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        });
    }

    impl Backend for System {
        fn ready(&mut self, target: &Source) -> bool {
            if target.kind == Kind::Screen {
                return true;
            }
            // Mostrando só uma janela, o amigo só mexe nela: o que ele digita não pode cair em outra
            let window = target.id as HWND;
            // SAFETY: consultas e troca de foco por identificador; um inválido só faz falhar.
            unsafe {
                let focused = || GetAncestor(GetForegroundWindow(), GA_ROOT) == window;
                focused() || {
                    SetForegroundWindow(window);
                    focused()
                }
            }
        }

        fn key(&mut self, scan: u16, extended: bool, down: bool) {
            let mut flags = KEYEVENTF_SCANCODE;
            if extended {
                flags |= KEYEVENTF_EXTENDEDKEY;
            }
            if !down {
                flags |= KEYEVENTF_KEYUP;
            }
            send(INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: 0,
                        wScan: scan,
                        dwFlags: flags,
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            });
        }

        fn button(&mut self, button: u8, down: bool) {
            let (flags, data) = match (button, down) {
                (0, true) => (MOUSEEVENTF_LEFTDOWN, 0),
                (0, false) => (MOUSEEVENTF_LEFTUP, 0),
                (1, true) => (MOUSEEVENTF_MIDDLEDOWN, 0),
                (1, false) => (MOUSEEVENTF_MIDDLEUP, 0),
                (2, true) => (MOUSEEVENTF_RIGHTDOWN, 0),
                (2, false) => (MOUSEEVENTF_RIGHTUP, 0),
                (n, true) => (MOUSEEVENTF_XDOWN, n as i32 - 2),
                (n, false) => (MOUSEEVENTF_XUP, n as i32 - 2),
            };
            mouse(0, 0, data, flags);
        }

        fn wheel(&mut self, x: i32, y: i32) {
            // No navegador, positivo é para baixo; no Windows, para cima
            if y != 0 {
                mouse(0, 0, -y, MOUSEEVENTF_WHEEL);
            }
            if x != 0 {
                mouse(0, 0, x, MOUSEEVENTF_HWHEEL);
            }
        }

        fn move_to(&mut self, target: &Source, x: f64, y: f64) {
            let Some((left, top, width, height)) = area_on_desktop(target) else {
                return;
            };
            // SAFETY: leitura de medidas do sistema.
            let (ox, oy, w, h) = unsafe {
                (
                    GetSystemMetrics(SM_XVIRTUALSCREEN),
                    GetSystemMetrics(SM_YVIRTUALSCREEN),
                    GetSystemMetrics(SM_CXVIRTUALSCREEN),
                    GetSystemMetrics(SM_CYVIRTUALSCREEN),
                )
            };
            // O Windows quer a posição de 0 a 65535 no conjunto de todas as telas
            let scale = |pos: f64, start: i32, size: i32| {
                ((pos - start as f64) * 65535.0 / (size - 1).max(1) as f64).round() as i32
            };
            let px = left as f64 + x * (width - 1).max(0) as f64;
            let py = top as f64 + y * (height - 1).max(0) as f64;
            mouse(
                scale(px, ox, w),
                scale(py, oy, h),
                0,
                MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
            );
        }

        fn move_by(&mut self, dx: i32, dy: i32) {
            mouse(dx, dy, 0, MOUSEEVENTF_MOVE);
        }
    }

    pub fn cursor_visible() -> bool {
        // SAFETY: estrutura zerada e com o tamanho informado.
        unsafe {
            let mut info: CURSORINFO = zeroed();
            info.cbSize = size_of::<CURSORINFO>() as u32;
            GetCursorInfo(&mut info) == 0 || info.flags & CURSOR_SHOWING != 0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sources::Kind;

    #[derive(Clone, Default)]
    struct Log(Arc<Mutex<Vec<String>>>, bool);

    impl Backend for Log {
        fn ready(&mut self, _: &Source) -> bool {
            !self.1
        }
        fn key(&mut self, scan: u16, _: bool, down: bool) {
            self.0.lock().unwrap().push(format!("k{scan:x}{}", if down { '+' } else { '-' }));
        }
        fn button(&mut self, b: u8, down: bool) {
            self.0.lock().unwrap().push(format!("b{b}{}", if down { '+' } else { '-' }));
        }
        fn wheel(&mut self, x: i32, y: i32) {
            self.0.lock().unwrap().push(format!("w{x},{y}"));
        }
        fn move_to(&mut self, _: &Source, x: f64, y: f64) {
            self.0.lock().unwrap().push(format!("@{x},{y}"));
        }
        fn move_by(&mut self, dx: i32, dy: i32) {
            self.0.lock().unwrap().push(format!("~{dx},{dy}"));
        }
    }

    fn source() -> Source {
        Source { kind: Kind::Screen, id: 1, title: String::new(), width: 1920, height: 1080, primary: true, hz: None, exe: String::new() }
    }

    fn event(json: &str) -> Event {
        serde_json::from_str(json).unwrap()
    }

    fn play(wrong_window: bool, events: &[&str]) -> Vec<String> {
        let log = Log(Arc::default(), wrong_window);
        let mut out = log.clone();
        let mut g = Guest::default();
        for e in events {
            apply(&mut g, event(e), &source(), &mut out);
        }
        let list = log.0.lock().unwrap().clone();
        list
    }

    const A_DOWN: &str = r#"{"t":"key","code":"KeyA","down":true}"#;

    #[test]
    fn knows_the_brazilian_keyboard() {
        assert_eq!(scan_code("KeyW"), Some((0x11, false)));
        assert_eq!(scan_code("Digit0"), Some((0x0B, false)));
        assert_eq!(scan_code("Semicolon"), Some((0x27, false)), "ç no ABNT2");
        assert_eq!(scan_code("IntlRo"), Some((0x73, false)));
        assert_eq!(scan_code("ArrowUp"), Some((0x48, true)));
        assert_eq!(scan_code("Numpad8"), Some((0x48, false)), "não é a seta");
        assert_eq!(scan_code("F12"), Some((0x58, false)));
        for bad in ["F13", "Key", "KeyÇ", "Numpad", "BrowserHome", ""] {
            assert_eq!(scan_code(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_lost_move_costs_nothing_and_an_old_one_is_ignored() {
        let m = |seq: u32, x: i32| format!(r#"{{"t":"move","seq":{seq},"at":{{"tx":{x},"ty":0}}}}"#);
        // O pacote 2 (total 10) se perdeu; o 3 traz o total. O 2 chega atrasado e não vale
        let list = play(false, &[&m(1, 0), &m(3, 25), &m(2, 10), &m(4, 30)]);
        assert_eq!(list, ["~25,0", "~5,0"]);
    }

    #[test]
    fn click_lands_where_the_mouse_was() {
        let list = play(false, &[
            r#"{"t":"button","button":0,"down":true,"at":{"x":0.5,"y":0.25}}"#,
            r#"{"t":"button","button":0,"down":false,"at":{"x":2,"y":-1}}"#,
            r#"{"t":"button","button":9,"down":true,"at":{"x":0,"y":0}}"#,
        ]);
        assert_eq!(list, ["@0.5,0.25", "b0+", "@1,0", "b0-"]);
    }

    #[test]
    fn nothing_is_typed_in_another_window() {
        assert!(play(true, &[A_DOWN, r#"{"t":"wheel","x":0,"y":100}"#]).is_empty());
    }

    #[test]
    fn everything_is_released_when_the_friend_goes_silent_or_loses_permission() {
        let log = Log::default();
        let input = RemoteInput::with_backend(source(), Box::new(log.clone()));
        input.send(0, event(A_DOWN));
        input.send(1, event(r#"{"t":"key","code":"KeyB","down":true}"#));
        for _ in 0..12 {
            std::thread::sleep(Duration::from_millis(100));
            input.alive(1);
        }
        assert_eq!(*log.0.lock().unwrap(), ["k1e+", "k30+", "k1e-"], "só o que sumiu é solto");
        input.release(1);
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(log.0.lock().unwrap().last().unwrap(), "k30-");
    }
}
