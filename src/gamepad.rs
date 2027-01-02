use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};
use tokio::sync::broadcast;
use tracing::{info, warn};
#[cfg(windows)]
use vigem_client::{Client, TargetId, XButtons, XGamepad, Xbox360Wired};
#[cfg(not(windows))]
use xinput_types::{XButtons, XGamepad};

/// O Windows aceita 4 controles XInput; o primeiro é do anfitrião.
pub const MAX_PADS: usize = 3;

/// Vibração pedida pelo jogo para o controle de uma vaga (0 = Controle 2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rumble {
    pub slot: usize,
    pub strong: u8,
    pub weak: u8,
}

/// Sem pacotes por este tempo, o controle volta ao neutro (rede caiu, aba em segundo plano...).
pub const SILENCE_LIMIT: Duration = Duration::from_millis(300);

/// Tipos equivalentes aos do `vigem-client`, que só compila no Windows. Permitem testar o restante
/// do servidor em outros sistemas; lá o controle roda sempre em modo telemetria.
#[cfg(not(windows))]
mod xinput_types {
    #[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
    pub struct XButtons {
        pub raw: u16,
    }
    impl XButtons {
        pub const UP: u16 = 0x0001;
        pub const DOWN: u16 = 0x0002;
        pub const LEFT: u16 = 0x0004;
        pub const RIGHT: u16 = 0x0008;
        pub const START: u16 = 0x0010;
        pub const BACK: u16 = 0x0020;
        pub const LTHUMB: u16 = 0x0040;
        pub const RTHUMB: u16 = 0x0080;
        pub const LB: u16 = 0x0100;
        pub const RB: u16 = 0x0200;
        pub const GUIDE: u16 = 0x0400;
        pub const A: u16 = 0x1000;
        pub const B: u16 = 0x2000;
        pub const X: u16 = 0x4000;
        pub const Y: u16 = 0x8000;
    }
    #[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
    pub struct XGamepad {
        pub buttons: XButtons,
        pub left_trigger: u8,
        pub right_trigger: u8,
        pub thumb_lx: i16,
        pub thumb_ly: i16,
        pub thumb_rx: i16,
        pub thumb_ry: i16,
    }
}

// Bitmask compatível com o mapeamento W3C Standard Gamepad enviado pelo navegador
pub const BIT_A: u16 = 1 << 0;
pub const BIT_B: u16 = 1 << 1;
pub const BIT_X: u16 = 1 << 2;
pub const BIT_Y: u16 = 1 << 3;
pub const BIT_LB: u16 = 1 << 4;
pub const BIT_RB: u16 = 1 << 5;
pub const BIT_BACK: u16 = 1 << 6;
pub const BIT_START: u16 = 1 << 7;
pub const BIT_LTHUMB: u16 = 1 << 8;
pub const BIT_RTHUMB: u16 = 1 << 9;
pub const BIT_UP: u16 = 1 << 10;
pub const BIT_DOWN: u16 = 1 << 11;
pub const BIT_LEFT: u16 = 1 << 12;
pub const BIT_RIGHT: u16 = 1 << 13;
pub const BIT_GUIDE: u16 = 1 << 14;

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct GamepadPacket {
    #[serde(default)]
    pub buttons: u16,
    #[serde(default)]
    pub lt: u8,
    #[serde(default)]
    pub rt: u8,
    #[serde(default)]
    pub lx: f32,
    #[serde(default)]
    pub ly: f32,
    #[serde(default)]
    pub rx: f32,
    #[serde(default)]
    pub ry: f32,
}

/// Mensagem do DataChannel: estado do controle + número de sequência.
#[derive(Debug, Deserialize)]
pub struct GamepadMessage {
    #[serde(default)]
    pub seq: Option<u32>,
    #[serde(flatten)]
    pub packet: GamepadPacket,
}

/// O canal não garante ordem: descarta pacotes repetidos ou mais antigos que o último aplicado.
#[derive(Debug, Default)]
pub struct SequenceGate {
    last: Option<u32>,
}

impl SequenceGate {
    pub fn accept(&mut self, seq: Option<u32>) -> bool {
        let (Some(new), Some(last)) = (seq, self.last) else {
            self.last = seq.or(self.last);
            // Depois de ver pacotes numerados, um sem número não tem como ser ordenado
            return seq.is_some() || self.last.is_none();
        };
        let newer = (new.wrapping_sub(last) as i32) > 0;
        if newer {
            self.last = Some(new);
        }
        newer
    }
}

/// Controle virtual já plugado. Soltar o valor (`drop`) despluga.
trait VirtualPad {
    fn apply(&mut self, report: &XGamepad) -> Result<(), String>;
}

enum PlugError {
    DriverMissing,
    #[cfg_attr(not(windows), allow(dead_code))]
    Failed(String),
}

type RumbleSink = broadcast::Sender<Rumble>;
type Connector =
    Box<dyn FnMut(usize, &RumbleSink) -> Result<Box<dyn VirtualPad>, PlugError> + Send>;

#[cfg(windows)]
impl VirtualPad for Xbox360Wired<Client> {
    fn apply(&mut self, report: &XGamepad) -> Result<(), String> {
        self.update(report).map_err(|e| format!("{e:?}"))
    }
}

#[cfg(windows)]
fn driver_present() -> bool {
    Client::connect().is_ok()
}

#[cfg(windows)]
fn plug_real_pad(slot: usize, rumble: &RumbleSink) -> Result<Box<dyn VirtualPad>, PlugError> {
    let client = Client::connect().map_err(|_| PlugError::DriverMissing)?;
    let mut pad = Xbox360Wired::new(client, TargetId::XBOX360_WIRED);
    pad.plugin()
        .map_err(|e| PlugError::Failed(format!("falha ao plugar: {e:?}")))?;
    pad.wait_ready()
        .map_err(|e| PlugError::Failed(format!("não ficou pronto: {e:?}")))?;
    match pad.request_notification() {
        // A thread termina sozinha quando o controle é desplugado
        Ok(request) => {
            let rumble = rumble.clone();
            request.spawn_thread(move |_, n| {
                let _ = rumble.send(Rumble {
                    slot,
                    strong: n.large_motor,
                    weak: n.small_motor,
                });
            });
        }
        Err(e) => warn!("Controle sem vibração: {e:?}"),
    }
    Ok(Box::new(pad))
}

#[cfg(not(windows))]
fn driver_present() -> bool {
    false
}

#[cfg(not(windows))]
fn plug_real_pad(_: usize, _: &RumbleSink) -> Result<Box<dyn VirtualPad>, PlugError> {
    Err(PlugError::DriverMissing)
}

enum GamepadCmd {
    PlugIn(usize),
    Update(usize, GamepadPacket),
    Neutral(usize),
    Unplug(usize),
}

pub struct VirtualGamepadController {
    tx: Sender<GamepadCmd>,
    driver_available: Arc<AtomicBool>,
    #[cfg_attr(not(test), allow(dead_code))]
    plugged_in: Arc<[AtomicBool; MAX_PADS]>,
    rumble: RumbleSink,
}

impl VirtualGamepadController {
    pub fn new() -> Self {
        let present = driver_present();
        if present {
            info!("Driver ViGEmBus detectado! Controles Xbox 360 virtuais disponíveis.");
        } else {
            warn!("Driver ViGEmBus não encontrado. Rodando em modo telemetria (sem injeção no Windows).");
        }
        Self::with_connector(present, Box::new(plug_real_pad))
    }

    fn with_connector(present: bool, connect: Connector) -> Self {
        let (tx, rx) = mpsc::channel::<GamepadCmd>();
        let driver_available = Arc::new(AtomicBool::new(present));
        let plugged_in: Arc<[AtomicBool; MAX_PADS]> = Arc::default();
        let (rumble, _) = broadcast::channel(64);
        let sink = rumble.clone();
        let driver_flag = Arc::clone(&driver_available);
        let plugged_flag = Arc::clone(&plugged_in);

        thread::Builder::new()
            .name("vigem-gamepad".to_string())
            .spawn(move || run_pad_thread(rx, connect, &sink, &driver_flag, &plugged_flag))
            .expect("Falha ao criar thread de controle virtual");

        Self {
            tx,
            driver_available,
            plugged_in,
            rumble,
        }
    }

    /// Confere de novo se o driver existe (ele pode ter acabado de ser instalado).
    pub fn recheck_driver(&self) -> bool {
        let present = driver_present();
        self.driver_available.store(present, Ordering::SeqCst);
        present
    }

    #[cfg(test)]
    pub fn is_plugged_in(&self, slot: usize) -> bool {
        self.plugged_in[slot].load(Ordering::SeqCst)
    }

    pub fn subscribe_rumble(&self) -> broadcast::Receiver<Rumble> {
        self.rumble.subscribe()
    }

    pub fn plug_in(&self, slot: usize) {
        let _ = self.tx.send(GamepadCmd::PlugIn(slot));
    }

    pub fn update(&self, slot: usize, packet: GamepadPacket) {
        let _ = self.tx.send(GamepadCmd::Update(slot, packet));
    }

    /// Solta todos os botões sem desplugar o controle.
    pub fn neutralize(&self, slot: usize) {
        let _ = self.tx.send(GamepadCmd::Neutral(slot));
    }

    pub fn unplug(&self, slot: usize) {
        let _ = self.tx.send(GamepadCmd::Unplug(slot));
    }
}

#[derive(Default)]
struct PadSlot {
    pad: Option<Box<dyn VirtualPad>>,
    /// Prazo para soltar os botões; `None` quando o controle já está neutro.
    release_at: Option<Instant>,
    /// Próxima tentativa de plugar e quantas ainda restam. Logo após instalar o driver, o Windows
    /// leva alguns segundos preparando o aparelho e recusa as primeiras.
    retry: Option<(Instant, u8)>,
}

/// Espera entre tentativas de plugar, e quantas são.
const PLUG_RETRY: (Duration, u8) = (Duration::from_millis(1500), 12);

impl PadSlot {
    fn apply(&mut self, report: &XGamepad) {
        if let Some(Err(e)) = self.pad.as_mut().map(|p| p.apply(report)) {
            warn!("Falha ao atualizar controle virtual: {e}");
        }
        self.release_at = (*report != XGamepad::default()).then(|| Instant::now() + SILENCE_LIMIT);
    }
}

fn run_pad_thread(
    rx: Receiver<GamepadCmd>,
    mut connect: Connector,
    rumble: &RumbleSink,
    driver_flag: &AtomicBool,
    plugged: &[AtomicBool; MAX_PADS],
) {
    let mut slots: [PadSlot; MAX_PADS] = Default::default();
    let neutral = XGamepad::default();

    loop {
        let cmd = match slots.iter().flat_map(|s| [s.release_at, s.retry.map(|r| r.0)]).flatten().min() {
            None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
            Some(at) => rx.recv_timeout(at.saturating_duration_since(Instant::now())),
        };
        // Checado a cada volta: os pacotes de um convidado não podem adiar o prazo de outro
        let now = Instant::now();
        let fresh = match &cmd {
            Ok(GamepadCmd::Update(slot, _)) => Some(*slot),
            _ => None,
        };
        for (i, s) in slots.iter_mut().enumerate() {
            if fresh != Some(i) && s.release_at.is_some_and(|at| at <= now) {
                s.apply(&neutral);
            }
        }
        let asked = match &cmd {
            Ok(GamepadCmd::PlugIn(slot)) => Some(*slot),
            _ => None,
        };
        for (i, s) in slots.iter_mut().enumerate() {
            let left = match s.retry {
                _ if asked == Some(i) => PLUG_RETRY.1,
                Some((at, left)) if at <= now => left,
                _ => continue,
            };
            s.retry = None;
            if s.pad.is_some() {
                continue;
            }
            match connect(i, rumble) {
                Ok(p) => {
                    info!("Controle {} plugado no Windows.", i + 2);
                    driver_flag.store(true, Ordering::SeqCst);
                    plugged[i].store(true, Ordering::SeqCst);
                    s.pad = Some(p);
                }
                // Sem driver não adianta insistir: a instalação avisa quando terminar
                Err(PlugError::DriverMissing) => driver_flag.store(false, Ordering::SeqCst),
                Err(PlugError::Failed(e)) => {
                    warn!("Controle {}: {e}", i + 2);
                    if left > 0 {
                        s.retry = Some((Instant::now() + PLUG_RETRY.0, left - 1));
                    }
                }
            }
        }
        match cmd {
            Ok(GamepadCmd::PlugIn(_)) => {}
            Ok(GamepadCmd::Update(i, pkt)) => slots[i].apply(&map_packet_to_xgamepad(&pkt)),
            Ok(GamepadCmd::Neutral(i)) => slots[i].apply(&neutral),
            Ok(GamepadCmd::Unplug(i)) => {
                // Zera estado antes de desplugar para não deixar botão preso
                slots[i].apply(&neutral);
                slots[i].retry = None;
                if slots[i].pad.take().is_some() {
                    plugged[i].store(false, Ordering::SeqCst);
                    info!("Controle {} virtual desplugado.", i + 2);
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    for s in &mut slots {
        s.apply(&neutral);
    }
}

pub fn axis_to_i16(v: f32, invert: bool) -> i16 {
    if v.is_nan() || v.is_infinite() {
        return 0;
    }
    let clamped = if invert { -v } else { v }.clamp(-1.0, 1.0);
    if clamped >= 0.0 {
        (clamped * 32767.0).round() as i16
    } else {
        (clamped * 32768.0).round() as i16
    }
}

pub fn map_packet_to_xgamepad(pkt: &GamepadPacket) -> XGamepad {
    let mut raw: u16 = 0;
    let b = pkt.buttons;

    if b & BIT_UP != 0 {
        raw |= XButtons::UP;
    }
    if b & BIT_DOWN != 0 {
        raw |= XButtons::DOWN;
    }
    if b & BIT_LEFT != 0 {
        raw |= XButtons::LEFT;
    }
    if b & BIT_RIGHT != 0 {
        raw |= XButtons::RIGHT;
    }
    if b & BIT_START != 0 {
        raw |= XButtons::START;
    }
    if b & BIT_BACK != 0 {
        raw |= XButtons::BACK;
    }
    if b & BIT_LTHUMB != 0 {
        raw |= XButtons::LTHUMB;
    }
    if b & BIT_RTHUMB != 0 {
        raw |= XButtons::RTHUMB;
    }
    if b & BIT_LB != 0 {
        raw |= XButtons::LB;
    }
    if b & BIT_RB != 0 {
        raw |= XButtons::RB;
    }
    if b & BIT_GUIDE != 0 {
        raw |= XButtons::GUIDE;
    }
    if b & BIT_A != 0 {
        raw |= XButtons::A;
    }
    if b & BIT_B != 0 {
        raw |= XButtons::B;
    }
    if b & BIT_X != 0 {
        raw |= XButtons::X;
    }
    if b & BIT_Y != 0 {
        raw |= XButtons::Y;
    }

    // Na W3C Gamepad API, eixo Y = -1.0 é CIMA e +1.0 é BAIXO.
    // No XInput (Xbox 360), thumb_ly/ry = +32767 é CIMA e -32768 é BAIXO.
    XGamepad {
        buttons: XButtons { raw },
        left_trigger: pkt.lt,
        right_trigger: pkt.rt,
        thumb_lx: axis_to_i16(pkt.lx, false),
        thumb_ly: axis_to_i16(pkt.ly, true),
        thumb_rx: axis_to_i16(pkt.rx, false),
        thumb_ry: axis_to_i16(pkt.ry, true),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inverts_y_axes_from_w3c_to_xinput() {
        let up = GamepadPacket {
            ly: -1.0,
            ry: -1.0,
            lx: 1.0,
            rx: -1.0,
            ..Default::default()
        };
        let mapped = map_packet_to_xgamepad(&up);
        assert!(mapped.thumb_ly > 30000, "ly=-1 deve virar cima positivo");
        assert!(mapped.thumb_ry > 30000, "ry=-1 deve virar cima positivo");
        assert_eq!(mapped.thumb_lx, 32767);
        assert_eq!(mapped.thumb_rx, -32768);

        let down = GamepadPacket {
            ly: 1.0,
            ry: 1.0,
            ..Default::default()
        };
        let mapped_down = map_packet_to_xgamepad(&down);
        assert!(mapped_down.thumb_ly < -30000, "ly=1 deve virar baixo negativo");
        assert!(mapped_down.thumb_ry < -30000, "ry=1 deve virar baixo negativo");
    }

    #[test]
    fn maps_buttons_and_triggers() {
        let pkt = GamepadPacket {
            buttons: BIT_A | BIT_Y | BIT_LB | BIT_START | BIT_UP,
            lt: 120,
            rt: 255,
            ..Default::default()
        };
        let mapped = map_packet_to_xgamepad(&pkt);
        assert_ne!(mapped.buttons.raw & XButtons::A, 0);
        assert_ne!(mapped.buttons.raw & XButtons::Y, 0);
        assert_ne!(mapped.buttons.raw & XButtons::LB, 0);
        assert_ne!(mapped.buttons.raw & XButtons::START, 0);
        assert_ne!(mapped.buttons.raw & XButtons::UP, 0);
        assert_eq!(mapped.buttons.raw & XButtons::B, 0);
        assert_eq!(mapped.left_trigger, 120);
        assert_eq!(mapped.right_trigger, 255);
    }

    #[test]
    fn clamps_and_handles_nan() {
        assert_eq!(axis_to_i16(f32::NAN, true), 0);
        assert_eq!(axis_to_i16(f32::INFINITY, false), 0);
        assert_eq!(axis_to_i16(2.5, false), 32767);
        assert_eq!(axis_to_i16(-2.5, false), -32768);
    }

    struct FakePad(Sender<u16>);
    impl VirtualPad for FakePad {
        fn apply(&mut self, r: &XGamepad) -> Result<(), String> {
            self.0.send(r.buttons.raw).map_err(|e| e.to_string())
        }
    }

    fn fake_controller() -> (VirtualGamepadController, Receiver<u16>) {
        let (tx, rx) = mpsc::channel();
        let ctl = VirtualGamepadController::with_connector(
            true,
            Box::new(move |slot, rumble| {
                let _ = rumble.send(Rumble { slot, strong: 200, weak: 10 });
                Ok(Box::new(FakePad(tx.clone())))
            }),
        );
        ctl.plug_in(0);
        (ctl, rx)
    }

    fn press_a() -> GamepadPacket {
        GamepadPacket {
            buttons: BIT_A,
            ..Default::default()
        }
    }

    #[test]
    fn releases_buttons_when_packets_stop() {
        let (ctl, rx) = fake_controller();
        ctl.update(0, press_a());
        assert_eq!(rx.recv_timeout(Duration::from_secs(2)), Ok(XButtons::A));
        assert_eq!(rx.recv_timeout(Duration::from_secs(2)), Ok(0), "deve soltar sozinho");
        assert!(rx.recv_timeout(SILENCE_LIMIT * 2).is_err(), "solta uma vez só");
        assert!(ctl.is_plugged_in(0), "o controle continua plugado");
    }

    #[test]
    fn heartbeat_keeps_the_button_held() {
        let (ctl, rx) = fake_controller();
        for _ in 0..12 {
            ctl.update(0, press_a());
            thread::sleep(Duration::from_millis(50));
        }
        assert!(rx.try_iter().all(|b| b == XButtons::A), "600 ms com pacotes não soltam");
    }

    #[test]
    fn unplug_releases_first() {
        let (ctl, rx) = fake_controller();
        ctl.update(0, press_a());
        ctl.unplug(0);
        assert_eq!(rx.recv_timeout(Duration::from_secs(2)), Ok(XButtons::A));
        assert_eq!(rx.recv_timeout(Duration::from_secs(2)), Ok(0));
    }

    #[test]
    fn old_and_repeated_packets_are_ignored() {
        let mut g = SequenceGate::default();
        assert!(g.accept(Some(10)));
        assert!(!g.accept(Some(10)));
        assert!(!g.accept(Some(9)));
        assert!(g.accept(Some(12)));
        assert!(!g.accept(None));
        let mut wrap = SequenceGate {
            last: Some(u32::MAX),
        };
        assert!(wrap.accept(Some(0)));
        let mut legacy = SequenceGate::default();
        assert!(legacy.accept(None) && legacy.accept(None));
    }

    #[test]
    fn parses_numbered_message() {
        let m: GamepadMessage =
            serde_json::from_str(r#"{"seq":7,"buttons":1,"lt":255,"rt":0,"lx":0.5,"ly":-1}"#).unwrap();
        assert_eq!(m.seq, Some(7));
        assert_eq!((m.packet.buttons, m.packet.lt, m.packet.ly), (1, 255, -1.0));
    }

    #[test]
    fn keeps_trying_while_windows_prepares_the_device() {
        let (tx, rx) = mpsc::channel();
        let mut failures = 2;
        let ctl = VirtualGamepadController::with_connector(
            true,
            Box::new(move |_, _| {
                if failures > 0 {
                    failures -= 1;
                    return Err(PlugError::Failed("ainda não".into()));
                }
                Ok(Box::new(FakePad(tx.clone())))
            }),
        );
        ctl.plug_in(0);
        thread::sleep(Duration::from_millis(300));
        assert!(!ctl.is_plugged_in(0));
        thread::sleep(PLUG_RETRY.0 * 2);
        assert!(ctl.is_plugged_in(0), "deveria ter insistido");
        ctl.update(0, press_a());
        assert_eq!(rx.recv_timeout(Duration::from_secs(2)), Ok(XButtons::A));
    }

    #[test]
    fn each_guest_has_an_independent_pad() {
        let (ctl, rx) = fake_controller();
        let mut rumble = ctl.subscribe_rumble();
        ctl.plug_in(1);
        ctl.update(0, press_a());
        assert_eq!(rx.recv_timeout(Duration::from_secs(2)), Ok(XButtons::A));
        // O convidado 2 segue mandando pacotes; o 1 sumiu e precisa ser solto no prazo
        let b = GamepadPacket {
            buttons: BIT_B,
            ..Default::default()
        };
        for _ in 0..10 {
            ctl.update(1, b.clone());
            thread::sleep(Duration::from_millis(50));
        }
        let seen: Vec<u16> = rx.try_iter().collect();
        assert_eq!(seen.iter().filter(|v| **v == 0).count(), 1, "{seen:?}");
        ctl.unplug(0);
        ctl.update(1, b);
        thread::sleep(Duration::from_millis(50));
        assert!(!ctl.is_plugged_in(0) && ctl.is_plugged_in(1));
        let slots: Vec<usize> = std::iter::from_fn(|| rumble.try_recv().ok()).map(|r| r.slot).collect();
        assert!(slots.contains(&1), "{slots:?}");
    }
}
