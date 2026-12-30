use crate::capture::VideoPipeline;
use crate::config::AppConfig;
use crate::gamepad::{GamepadPacket, VirtualGamepadController};
use crate::games::GameEntry;
use crate::requests::{JoinRequest, RequestBook};
use crate::security::{host_name, is_loopback_name};
use axum::http::{header, HeaderMap};
use serde::Serialize;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::{broadcast, oneshot, Mutex, RwLock};
use webrtc::peer_connection::RTCPeerConnection;

#[derive(Debug, Clone, Serialize)]
pub struct ActiveSessionInfo {
    pub id: String,
    /// Credencial do convidado: fica no servidor e no cookie HttpOnly, nunca em JSON ou log.
    #[serde(skip)]
    pub token: String,
    pub guest_name: String,
    pub game_id: String,
    pub game_name: String,
    pub started_at_ms: u64,
    pub connected: bool,
}

/// Motivo pelo qual o servidor encerrou uma conexão de sinalização.
#[derive(Debug, PartialEq, Eq)]
pub enum ConnectionEnd {
    /// O mesmo convidado abriu outra conexão; esta não pode mexer mais na sessão.
    Replaced,
    SessionEnded(String),
}

pub struct ActiveConnection {
    pub id: u64,
    pub peer_connection: Arc<RTCPeerConnection>,
    end_tx: oneshot::Sender<ConnectionEnd>,
}

pub struct ActiveSession {
    pub info: ActiveSessionInfo,
    pub connection: Option<ActiveConnection>,
    /// Última conexão que caiu: só o prazo dela pode encerrar a sessão.
    last_dropped: u64,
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

/// Eventos enviados a TODOS no lobby. Não coloque aqui credenciais nem resultados de pedidos.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum LobbyEvent {
    StatusChanged {
        status: String,
        active_game: Option<String>,
        vigem_ready: bool,
    },
    /// Aviso para o dono do pedido consultar o resultado com o segredo dele.
    RequestUpdated { request_id: String },
}

pub struct AppState {
    pub games: Vec<GameEntry>,
    pub requests: RwLock<RequestBook>,
    pub active_session: RwLock<Option<ActiveSession>>,
    pub gamepad: Arc<VirtualGamepadController>,
    pub capture: Arc<Mutex<Option<VideoPipeline>>>,
    pub host_tx: broadcast::Sender<HostEvent>,
    pub lobby_tx: broadcast::Sender<LobbyEvent>,
    pub config: AppConfig,
    next_connection: AtomicU64,
    /// Conexão que manda no Controle 2 agora (0 = nenhuma).
    current_connection: AtomicU64,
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
            requests: RwLock::new(RequestBook::default()),
            active_session: RwLock::new(None),
            gamepad,
            capture: Arc::new(Mutex::new(None)),
            host_tx,
            lobby_tx,
            config,
            next_connection: AtomicU64::new(1),
            current_connection: AtomicU64::new(0),
        }
    }

    pub async fn host_snapshot(&self) -> HostEvent {
        HostEvent::StateChanged {
            pending_requests: self.requests.read().await.pending().to_vec(),
            active_session: self.session_info().await,
            vigem_ready: self.gamepad.is_driver_available(),
        }
    }

    pub async fn lobby_snapshot(&self) -> LobbyEvent {
        let active_game = self.session_info().await.map(|s| s.game_name);
        LobbyEvent::StatusChanged {
            status: if active_game.is_some() { "busy" } else { "available" }.to_string(),
            active_game,
            vigem_ready: self.gamepad.is_driver_available(),
        }
    }

    pub async fn emit_state_snapshot(&self) {
        let _ = self.host_tx.send(self.host_snapshot().await);
        let _ = self.lobby_tx.send(self.lobby_snapshot().await);
    }

    pub async fn session_info(&self) -> Option<ActiveSessionInfo> {
        self.active_session.read().await.as_ref().map(|s| s.info.clone())
    }

    /// Instala a sessão recém-aprovada e pluga o Controle 2.
    pub async fn start_session(&self, info: ActiveSessionInfo) {
        let mut active = self.active_session.write().await;
        self.gamepad.plug_in();
        *active = Some(ActiveSession {
            info,
            connection: None,
            last_dropped: 0,
        });
    }

    /// Torna esta a conexão corrente da sessão e avisa a anterior de que foi substituída.
    /// Retorna `None` se o token não corresponde à sessão ativa.
    pub async fn attach_connection(
        &self,
        token: &str,
        pc: &Arc<RTCPeerConnection>,
    ) -> Option<(u64, oneshot::Receiver<ConnectionEnd>)> {
        let mut active = self.active_session.write().await;
        let session = active.as_mut().filter(|s| s.info.token == token)?;

        let id = self.next_connection.fetch_add(1, Ordering::SeqCst);
        let (end_tx, end_rx) = oneshot::channel();
        let old = session.connection.replace(ActiveConnection {
            id,
            peer_connection: Arc::clone(pc),
            end_tx,
        });
        session.info.connected = false;
        self.current_connection.store(id, Ordering::SeqCst);
        self.gamepad.neutralize();
        if let Some(old) = old {
            // A própria conexão antiga fecha seu PeerConnection ao receber o aviso
            let _ = old.end_tx.send(ConnectionEnd::Replaced);
        }
        Some((id, end_rx))
    }

    pub fn is_current_connection(&self, id: u64) -> bool {
        self.current_connection.load(Ordering::SeqCst) == id
    }

    pub async fn mark_connected(&self, id: u64) {
        if let Some(s) = self.active_session.write().await.as_mut() {
            if s.connection.as_ref().is_some_and(|c| c.id == id) {
                s.info.connected = true;
            }
        }
        self.emit_state_snapshot().await;
    }

    /// Queda involuntária: solta os botões e mantém a autorização por `reconnect_secs`.
    /// Uma conexão que já foi substituída não altera nada.
    pub async fn detach_connection(self: &Arc<Self>, id: u64) {
        {
            let mut active = self.active_session.write().await;
            let Some(s) = active
                .as_mut()
                .filter(|s| s.connection.as_ref().is_some_and(|c| c.id == id))
            else {
                return;
            };
            s.connection = None;
            s.info.connected = false;
            s.last_dropped = id;
            self.current_connection.store(0, Ordering::SeqCst);
            self.gamepad.neutralize();
        }
        self.emit_state_snapshot().await;

        let state = Arc::clone(self);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(state.config.reconnect_secs)).await;
            state
                .stop_session_if("O convidado desconectou.", |s| {
                    s.connection.is_none() && s.last_dropped == id
                })
                .await;
        });
    }

    /// O convidado clicou em Sair: encerra sem esperar o prazo de reconexão.
    pub async fn leave_session(&self, id: u64) {
        self.stop_session_if("O convidado saiu.", |s| {
            s.connection.as_ref().is_some_and(|c| c.id == id)
        })
        .await;
    }

    pub async fn stop_active_session(&self, reason: &str) -> bool {
        self.stop_session_if(reason, |_| true).await
    }

    async fn stop_session_if(
        &self,
        reason: &str,
        should_stop: impl FnOnce(&ActiveSession) -> bool,
    ) -> bool {
        let session = {
            let mut active = self.active_session.write().await;
            if !active.as_ref().is_some_and(should_stop) {
                return false;
            }
            self.current_connection.store(0, Ordering::SeqCst);
            // Solta e despluga o controle antes de qualquer espera
            self.gamepad.unplug();
            active.take()
        };

        if let Some(conn) = session.and_then(|s| s.connection) {
            let _ = conn
                .end_tx
                .send(ConnectionEnd::SessionEnded(reason.to_string()));
            let _ = tokio::time::timeout(Duration::from_secs(2), conn.peer_connection.close()).await;
        }

        let pipeline = {
            let mut cap = self.capture.lock().await;
            // Se outra sessão já começou, a captura em uso é dela
            if self.active_session.read().await.is_none() {
                cap.take()
            } else {
                None
            }
        };
        if let Some(p) = pipeline {
            p.stop().await;
        }
        self.emit_state_snapshot().await;
        true
    }

    /// Expira periodicamente pedidos abandonados.
    pub fn spawn_request_expiry(self: &Arc<Self>) {
        let state = Arc::clone(self);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(15)).await;
                let changed = state.requests.write().await.prune(now_ms());
                if changed {
                    state.emit_state_snapshot().await;
                }
            }
        });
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

    // Um domínio externo apontado para 127.0.0.1 (DNS rebinding) não é o painel local
    match headers.get(header::HOST) {
        Some(host) => host.to_str().is_ok_and(|h| is_loopback_name(&host_name(h))),
        None => true,
    }
}

/// Só confia nos cabeçalhos quando a conexão vem do proxy local; pela rede qualquer um os forja.
pub fn extract_tailscale_name(headers: &HeaderMap, addr: SocketAddr) -> Option<String> {
    if !addr.ip().is_loopback() {
        return None;
    }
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

    #[test]
    fn blocks_rebound_host_and_ignores_forged_identity() {
        let mut h = HeaderMap::new();
        h.insert("host", HeaderValue::from_static("atacante.example"));
        assert!(!is_local_host(&h, loopback_v4()));
        h.insert("host", HeaderValue::from_static("localhost:7878"));
        assert!(is_local_host(&h, loopback_v4()));

        h.insert("tailscale-user-name", HeaderValue::from_static("Amigo"));
        let lan = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(192, 168, 1, 10)), 50000);
        assert_eq!(extract_tailscale_name(&h, lan), None);
        assert_eq!(extract_tailscale_name(&h, loopback_v4()).as_deref(), Some("Amigo"));
    }

    async fn state_with_session(reconnect_secs: u64) -> Arc<AppState> {
        let config = AppConfig {
            reconnect_secs,
            ..Default::default()
        };
        let state = Arc::new(AppState::new(
            vec![],
            Arc::new(VirtualGamepadController::new()),
            config,
        ));
        state
            .start_session(ActiveSessionInfo {
                id: "s1".into(),
                token: "token-secreto".into(),
                guest_name: "Ana".into(),
                game_id: "g".into(),
                game_name: "Jogo".into(),
                started_at_ms: 0,
                connected: false,
            })
            .await;
        state
    }

    async fn peer() -> Arc<RTCPeerConnection> {
        let api = crate::rtc::build_webrtc_api().unwrap();
        Arc::new(api.new_peer_connection(Default::default()).await.unwrap())
    }

    #[tokio::test]
    async fn replaced_connection_cannot_end_the_new_one() {
        let state = state_with_session(1).await;
        let (a, a_end) = state.attach_connection("token-secreto", &peer().await).await.unwrap();
        let (b, _b_end) = state.attach_connection("token-secreto", &peer().await).await.unwrap();
        assert_eq!(a_end.await.unwrap(), ConnectionEnd::Replaced);

        // Limpeza atrasada de A, inclusive após o prazo de reconexão
        state.detach_connection(a).await;
        state.leave_session(a).await;
        tokio::time::sleep(Duration::from_millis(1300)).await;
        assert!(state.is_current_connection(b));
        assert!(state.session_info().await.is_some());
    }

    #[tokio::test]
    async fn drop_keeps_authorization_for_the_grace_period_only() {
        let state = state_with_session(1).await;
        let (a, _e) = state.attach_connection("token-secreto", &peer().await).await.unwrap();
        state.detach_connection(a).await;
        let (b, _e) = state
            .attach_connection("token-secreto", &peer().await)
            .await
            .expect("deve poder voltar dentro do prazo");
        tokio::time::sleep(Duration::from_millis(1300)).await;
        assert!(state.session_info().await.is_some(), "o prazo de A não vale para B");

        state.detach_connection(b).await;
        tokio::time::sleep(Duration::from_millis(1300)).await;
        assert!(state.session_info().await.is_none());
        assert!(state.attach_connection("token-secreto", &peer().await).await.is_none());
    }

    #[tokio::test]
    async fn stop_and_leave_revoke_immediately() {
        let state = state_with_session(60).await;
        let (_, end) = state.attach_connection("token-secreto", &peer().await).await.unwrap();
        assert!(state.attach_connection("outro", &peer().await).await.is_none());
        assert!(state.stop_active_session("fim").await);
        assert_eq!(end.await.unwrap(), ConnectionEnd::SessionEnded("fim".into()));
        assert!(state.attach_connection("token-secreto", &peer().await).await.is_none());
    }

    #[tokio::test]
    async fn events_never_carry_the_session_token() {
        let state = state_with_session(1).await;
        let host = serde_json::to_string(&state.host_snapshot().await).unwrap();
        let lobby = serde_json::to_string(&state.lobby_snapshot().await).unwrap();
        assert!(!host.contains("token"), "{host}");
        assert!(!lobby.contains("token"), "{lobby}");
    }
}
