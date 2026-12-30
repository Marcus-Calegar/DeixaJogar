use crate::capture::VideoPipeline;
use crate::config::AppConfig;
use crate::gamepad::{GamepadPacket, VirtualGamepadController};
use crate::games::GameEntry;
use axum::http::HeaderMap;
use serde::{Deserialize, Serialize};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::sync::{broadcast, Mutex, RwLock};
use webrtc::peer_connection::RTCPeerConnection;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JoinRequest {
    pub id: String,
    pub guest_name: String,
    pub game_id: String,
    pub game_name: String,
    pub created_at_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActiveSessionInfo {
    pub id: String,
    pub token: String,
    pub guest_name: String,
    pub game_id: String,
    pub game_name: String,
    pub started_at_ms: u64,
    pub connected: bool,
}

pub struct ActiveSession {
    pub info: ActiveSessionInfo,
    pub peer_connection: Option<Arc<RTCPeerConnection>>,
    pub rtc_connected: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum HostEvent {
    StateChanged {
        pending_requests: Vec<JoinRequest>,
        active_session: Option<ActiveSessionInfo>,
        vigem_ready: bool,
    },
    RequestAdded {
        request: JoinRequest,
    },
    GamepadState {
        packet: GamepadPacket,
    },
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum LobbyEvent {
    StatusChanged {
        status: String,
        active_game: Option<String>,
        vigem_ready: bool,
    },
    RequestApproved {
        request_id: String,
        session_token: String,
        game_name: String,
        play_url: String,
    },
    RequestRejected {
        request_id: String,
        reason: String,
    },
    SessionEnded {
        session_token: String,
        reason: String,
    },
}

pub struct AppState {
    pub games: Vec<GameEntry>,
    pub pending_requests: RwLock<Vec<JoinRequest>>,
    pub active_session: RwLock<Option<ActiveSession>>,
    pub gamepad: Arc<VirtualGamepadController>,
    pub capture: Arc<Mutex<Option<VideoPipeline>>>,
    pub host_tx: broadcast::Sender<HostEvent>,
    pub lobby_tx: broadcast::Sender<LobbyEvent>,
    pub config: AppConfig,
}

impl AppState {
    pub fn new(
        games: Vec<GameEntry>,
        gamepad: Arc<VirtualGamepadController>,
        config: AppConfig,
    ) -> Self {
        let (host_tx, _) = broadcast::channel(128);
        let (lobby_tx, _) = broadcast::channel(128);
        Self {
            games,
            pending_requests: RwLock::new(Vec::new()),
            active_session: RwLock::new(None),
            gamepad,
            capture: Arc::new(Mutex::new(None)),
            host_tx,
            lobby_tx,
            config,
        }
    }

    pub async fn emit_state_snapshot(&self) {
        let pending = self.pending_requests.read().await.clone();
        let active = self.active_session.read().await.as_ref().map(|s| s.info.clone());
        let vigem_ready = self.gamepad.is_driver_available();
        let status = if active.is_some() {
            "busy".to_string()
        } else {
            "available".to_string()
        };
        let active_game = active.as_ref().map(|s| s.game_name.clone());

        let _ = self.host_tx.send(HostEvent::StateChanged {
            pending_requests: pending,
            active_session: active,
            vigem_ready,
        });
        let _ = self.lobby_tx.send(LobbyEvent::StatusChanged {
            status,
            active_game,
            vigem_ready,
        });
    }

    pub async fn stop_active_session(&self, reason: &str) -> bool {
        let removed = {
            let mut active = self.active_session.write().await;
            active.take()
        };

        // Para captura FFmpeg
        let pipeline = {
            let mut cap = self.capture.lock().await;
            cap.take()
        };
        if let Some(p) = pipeline {
            p.stop().await;
        }

        // Desplugga controle virtual imediatamente
        self.gamepad.unplug();

        if let Some(session) = removed {
            if let Some(pc) = session.peer_connection {
                let _ = pc.close().await;
            }
            let _ = self.lobby_tx.send(LobbyEvent::SessionEnded {
                session_token: session.info.token,
                reason: reason.to_string(),
            });
            self.emit_state_snapshot().await;
            true
        } else {
            false
        }
    }
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

/// Retorna true SOMENTE para conexões diretas de loopback sem headers de proxy/Tailscale.
/// Garante que amigos acessando via `tailscale serve` nunca acessem `/host.html`, `/api/host/*` ou `/ws/host`.
pub fn is_local_host(headers: &HeaderMap, addr: SocketAddr) -> bool {
    if !addr.ip().is_loopback() {
        return false;
    }

    const PROXY_HEADERS: [&str; 4] = [
        "tailscale-user-login",
        "tailscale-user-name",
        "x-forwarded-for",
        "forwarded",
    ];

    for h in PROXY_HEADERS {
        if headers.contains_key(h) {
            return false;
        }
    }

    true
}

pub fn extract_tailscale_name(headers: &HeaderMap) -> Option<String> {
    headers
        .get("tailscale-user-name")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            headers
                .get("tailscale-user-login")
                .and_then(|v| v.to_str().ok())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

    fn loopback_v4() -> SocketAddr {
        SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 50000)
    }

    #[test]
    fn allows_pure_loopback_v4_and_v6() {
        let headers = HeaderMap::new();
        assert!(is_local_host(&headers, loopback_v4()));
        let v6 = SocketAddr::new(IpAddr::V6(Ipv6Addr::LOCALHOST), 50000);
        assert!(is_local_host(&headers, v6));
    }

    #[test]
    fn blocks_loopback_with_tailscale_or_proxy_headers() {
        let mut h1 = HeaderMap::new();
        h1.insert(
            "tailscale-user-login",
            HeaderValue::from_static("amigo@example.com"),
        );
        assert!(!is_local_host(&h1, loopback_v4()));

        let mut h2 = HeaderMap::new();
        h2.insert("tailscale-user-name", HeaderValue::from_static("Amigo"));
        assert!(!is_local_host(&h2, loopback_v4()));

        let mut h3 = HeaderMap::new();
        h3.insert("x-forwarded-for", HeaderValue::from_static("100.64.0.20"));
        assert!(!is_local_host(&h3, loopback_v4()));

        let mut h4 = HeaderMap::new();
        h4.insert("forwarded", HeaderValue::from_static("for=100.64.0.20"));
        assert!(!is_local_host(&h4, loopback_v4()));
    }

    #[test]
    fn blocks_external_ip() {
        let headers = HeaderMap::new();
        let ext = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(100, 64, 0, 20)), 50000);
        assert!(!is_local_host(&headers, ext));
    }
}
