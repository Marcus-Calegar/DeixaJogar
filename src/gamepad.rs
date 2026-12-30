use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::Arc;
use std::thread;
use tracing::{info, warn};
use vigem_client::{Client, TargetId, XButtons, XGamepad, Xbox360Wired};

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

enum GamepadCmd {
    PlugIn,
    Update(GamepadPacket),
    Unplug,
}

pub struct VirtualGamepadController {
    tx: Sender<GamepadCmd>,
    driver_available: Arc<AtomicBool>,
    plugged_in: Arc<AtomicBool>,
}

impl VirtualGamepadController {
    pub fn new() -> Self {
        let (tx, rx) = mpsc::channel::<GamepadCmd>();
        let (ready_tx, ready_rx) = mpsc::sync_channel::<bool>(1);
        let driver_available = Arc::new(AtomicBool::new(false));
        let plugged_in = Arc::new(AtomicBool::new(false));

        let driver_flag = Arc::clone(&driver_available);
        let plugged_flag = Arc::clone(&plugged_in);

        thread::Builder::new()
            .name("vigem-gamepad".to_string())
            .spawn(move || {
                // Sondagem inicial do driver ViGEmBus
                let initial_ok = Client::connect().is_ok();
                driver_flag.store(initial_ok, Ordering::SeqCst);
                let _ = ready_tx.send(initial_ok);

                if initial_ok {
                    info!("Driver ViGEmBus detectado! Controle 2 Xbox 360 disponível.");
                } else {
                    warn!("Driver ViGEmBus não encontrado. Rodando em modo telemetria (sem injeção no Windows).");
                }

                let mut target: Option<Xbox360Wired<Client>> = None;

                while let Ok(cmd) = rx.recv() {
                    match cmd {
                        GamepadCmd::PlugIn => {
                            if target.is_some() {
                                continue;
                            }
                            match Client::connect() {
                                Ok(client) => {
                                    driver_flag.store(true, Ordering::SeqCst);
                                    let mut pad =
                                        Xbox360Wired::new(client, TargetId::XBOX360_WIRED);
                                    if let Err(e) = pad.plugin() {
                                        warn!("Falha ao plugar controle virtual: {e:?}");
                                        continue;
                                    }
                                    if let Err(e) = pad.wait_ready() {
                                        warn!("Controle virtual não ficou pronto: {e:?}");
                                        continue;
                                    }
                                    info!("Controle 2 virtual (Xbox 360) plugado no Windows!");
                                    plugged_flag.store(true, Ordering::SeqCst);
                                    target = Some(pad);
                                }
                                Err(_) => {
                                    driver_flag.store(false, Ordering::SeqCst);
                                }
                            }
                        }
                        GamepadCmd::Update(pkt) => {
                            if let Some(pad) = target.as_mut() {
                                let report = map_packet_to_xgamepad(&pkt);
                                if let Err(e) = pad.update(&report) {
                                    warn!("Falha ao atualizar controle virtual: {e:?}");
                                }
                            }
                        }
                        GamepadCmd::Unplug => {
                            if let Some(mut pad) = target.take() {
                                // Zera estado antes de desplugar para não deixar botão preso
                                let _ = pad.update(&XGamepad::default());
                                drop(pad);
                                plugged_flag.store(false, Ordering::SeqCst);
                                info!("Controle 2 virtual desplugado.");
                            }
                        }
                    }
                }

                if let Some(mut pad) = target.take() {
                    let _ = pad.update(&XGamepad::default());
                }
                plugged_flag.store(false, Ordering::SeqCst);
            })
            .expect("Falha ao criar thread de controle virtual");

        let _ = ready_rx.recv();

        Self {
            tx,
            driver_available,
            plugged_in,
        }
    }

    pub fn is_driver_available(&self) -> bool {
        self.driver_available.load(Ordering::SeqCst)
    }

    #[allow(dead_code)]
    pub fn is_plugged_in(&self) -> bool {
        self.plugged_in.load(Ordering::SeqCst)
    }

    pub fn plug_in(&self) {
        let _ = self.tx.send(GamepadCmd::PlugIn);
    }

    pub fn update(&self, packet: GamepadPacket) {
        let _ = self.tx.send(GamepadCmd::Update(packet));
    }

    pub fn unplug(&self) {
        let _ = self.tx.send(GamepadCmd::Unplug);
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
}
