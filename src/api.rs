use crate::games::{launch_game, GameEntry};
use crate::rtc::handle_signal_ws;
use crate::requests::{JoinRequest, RequestStatus};
use crate::diagnostics;
use crate::security;
use crate::state::{
    extract_tailscale_name, is_local_host, now_ms, ActiveSessionInfo, AppState, HostEvent,
    LobbyEvent, MediaState,
};
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{ConnectInfo, Path, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::middleware;
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::stream::SplitStream;
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use std::net::SocketAddr;
use std::sync::Arc;
use tokio::fs;
use tokio::sync::broadcast::error::RecvError;
use tower_http::services::ServeDir;
use tracing::{info, warn};
use uuid::Uuid;

#[derive(Debug, Serialize)]
struct MeResponse {
    name: Option<String>,
    tailscale_user: bool,
    is_host: bool,
    status: String,
    active_game: Option<String>,
    vigem_ready: bool,
    tailscale_url: String,
}

#[derive(Debug, Deserialize)]
struct CreateRequestPayload {
    guest_name: String,
    game_id: String,
}

#[derive(Debug, Serialize)]
struct CreateRequestResponse {
    request: JoinRequest,
    /// Entregue só nesta resposta; identifica o dono do pedido.
    secret: String,
}

#[derive(Debug, Deserialize)]
struct RequestSecretPayload {
    secret: String,
}

#[derive(Debug, Serialize)]
struct RequestStatusResponse {
    status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
}

#[derive(Debug, Serialize)]
struct HostStateResponse {
    pending_requests: Vec<JoinRequest>,
    sessions: Vec<ActiveSessionInfo>,
    max_guests: usize,
    media: MediaState,
    vigem_ready: bool,
    tailscale_url: String,
    tailscale_command: String,
    games_count: usize,
    port: u16,
}

#[derive(Debug, Deserialize)]
struct ApprovePayload {
    #[serde(default = "default_true")]
    launch_game: bool,
}

fn default_true() -> bool {
    true
}

/// Ajustes ao vivo; campos ausentes ficam como estão.
#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct MediaPayload {
    paused: Option<bool>,
    audio: Option<bool>,
    fps: Option<u32>,
    bitrate_kbps: Option<u32>,
    max_height: Option<u32>,
}

impl MediaPayload {
    fn is_valid(&self) -> bool {
        self.fps.is_none_or(|v| (15..=120).contains(&v))
            && self.bitrate_kbps.is_none_or(|v| (500..=50_000).contains(&v))
            && self
                .max_height
                .is_none_or(|v| v == 0 || ((240..=4320).contains(&v) && v % 2 == 0))
    }
}

#[derive(Debug, Serialize)]
struct ApproveResponse {
    session: ActiveSessionInfo,
    launch_error: Option<String>,
}

#[derive(Debug, Deserialize)]
struct RejectPayload {
    #[serde(default)]
    reason: Option<String>,
}

const SESSION_COOKIE: &str = "deixajogar_session";

fn session_cookie(headers: &HeaderMap) -> Option<&str> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(name, _)| *name == SESSION_COOKIE)
        .map(|(_, value)| value)
}

fn json_error(status: StatusCode, message: &str) -> Response {
    (status, Json(serde_json::json!({ "error": message }))).into_response()
}

pub fn build_router(state: Arc<AppState>) -> Router {
    Router::new()
        // Painel do host (protegido por is_local_host antes do ServeDir)
        .route("/host", get(serve_host_html))
        .route("/host.html", get(serve_host_html))
        .route("/host.js", get(serve_host_js))
        // API pública (acessível pelos amigos via Tailscale)
        .route("/api/me", get(api_me))
        .route("/api/games", get(api_games))
        .route("/api/requests", post(api_create_request))
        .route("/api/requests/{id}/status", post(api_request_status))
        .route("/api/requests/{id}/cancel", post(api_cancel_request))
        .route("/api/session", get(api_session))
        // API exclusiva do anfitrião (somente 127.0.0.1 sem headers de proxy)
        .route("/api/host/state", get(api_host_state))
        .route(
            "/api/host/requests/{id}/approve",
            post(api_host_approve_request),
        )
        .route(
            "/api/host/requests/{id}/reject",
            post(api_host_reject_request),
        )
        .route("/api/host/session/stop", post(api_host_stop_session))
        .route("/api/host/sessions/{id}/stop", post(api_host_stop_one))
        .route("/api/host/media", post(api_host_media))
        .route("/api/host/diagnostics", get(api_host_diagnostics))
        // WebSockets
        .route("/ws/lobby", get(ws_lobby))
        .route("/ws/host", get(ws_host))
        .route("/ws/signal", get(ws_signal))
        // Interface web estática
        .fallback_service(ServeDir::new("web"))
        .layer(middleware::from_fn_with_state(
            Arc::clone(&state),
            security::guard,
        ))
        .with_state(state)
}

fn forbidden_host_only() -> Response {
    (
        StatusCode::FORBIDDEN,
        "Acesso negado: o painel do anfitrião só pode ser aberto localmente neste PC.",
    )
        .into_response()
}

async fn serve_host_html(
    headers: HeaderMap,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
) -> Response {
    if !is_local_host(&headers, addr) {
        return forbidden_host_only();
    }
    match fs::read_to_string("web-host/host.html").await {
        Ok(html) => Html(html).into_response(),
        Err(_) => (StatusCode::NOT_FOUND, "web-host/host.html não encontrado").into_response(),
    }
}

async fn serve_host_js(
    headers: HeaderMap,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
) -> Response {
    if !is_local_host(&headers, addr) {
        return forbidden_host_only();
    }
    match fs::read_to_string("web-host/host.js").await {
        Ok(js) => (
            [(header::CONTENT_TYPE, "application/javascript; charset=utf-8")],
            js,
        )
            .into_response(),
        Err(_) => (StatusCode::NOT_FOUND, "web-host/host.js não encontrado").into_response(),
    }
}

async fn api_me(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
) -> Json<MeResponse> {
    let ts_name = extract_tailscale_name(&headers, addr);
    let tailscale_user = ts_name.is_some();
    let is_host = is_local_host(&headers, addr);
    let LobbyEvent::StatusChanged {
        status,
        active_game,
        ..
    } = state.lobby_snapshot().await
    else {
        unreachable!("o retrato do lobby é sempre StatusChanged")
    };

    Json(MeResponse {
        name: ts_name,
        tailscale_user,
        is_host,
        status,
        active_game,
        vigem_ready: state.gamepad.is_driver_available(),
        tailscale_url: state.config.tailscale_url.clone(),
    })
}

async fn api_games(State(state): State<Arc<AppState>>) -> Json<Vec<GameEntry>> {
    Json(state.games.clone())
}

async fn api_create_request(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    Json(payload): Json<CreateRequestPayload>,
) -> Response {
    let fallback_name = extract_tailscale_name(&headers, addr).unwrap_or_default();
    let guest_name = if payload.guest_name.trim().is_empty() {
        fallback_name
    } else {
        payload.guest_name.trim().to_string()
    };

    if guest_name.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": "Informe seu nome antes de solicitar." })),
        )
            .into_response();
    }

    let guest_name: String = guest_name.chars().take(60).collect();

    let Some(game) = state.games.iter().find(|g| g.id == payload.game_id) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": "Jogo não encontrado no catálogo." })),
        )
            .into_response();
    };

    let secret = Uuid::new_v4().to_string();
    let req = JoinRequest {
        id: Uuid::new_v4().to_string(),
        secret: secret.clone(),
        guest_name,
        game_id: game.id.clone(),
        game_name: game.name.clone(),
        created_at_ms: now_ms(),
    };

    info!(
        "Nova solicitação de '{}' para '{}'",
        req.guest_name, req.game_name
    );

    if !state.requests.write().await.add(req.clone()) {
        return json_error(
            StatusCode::TOO_MANY_REQUESTS,
            "Há pedidos demais aguardando o anfitrião. Tente novamente em alguns minutos.",
        );
    }

    let _ = state.host_tx.send(HostEvent::RequestAdded {
        request: req.clone(),
    });
    state.emit_state_snapshot().await;

    let body = CreateRequestResponse { request: req, secret };
    (StatusCode::CREATED, Json(body)).into_response()
}

/// Resultado de um pedido, visível apenas para quem tem o segredo. Se aprovado, entrega a
/// autorização em cookie HttpOnly: ela não aparece em URL, log, JSON nem no canal do lobby.
async fn api_request_status(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(payload): Json<RequestSecretPayload>,
) -> Response {
    let Some(status) = state.requests.read().await.status(&id, &payload.secret) else {
        return json_error(StatusCode::NOT_FOUND, "Pedido não encontrado.");
    };

    let (status, reason, token) = match status {
        RequestStatus::Pending => ("pending", None, None),
        RequestStatus::Rejected { reason } => ("rejected", Some(reason), None),
        RequestStatus::Expired => ("expired", None, None),
        RequestStatus::Cancelled => ("cancelled", None, None),
        RequestStatus::Approved { session_id } => {
            match state.sessions_info().await.into_iter().find(|s| s.id == session_id) {
                Some(s) => ("approved", None, Some(s.token)),
                None => ("ended", None, None),
            }
        }
    };

    let mut res = Json(RequestStatusResponse { status, reason }).into_response();
    if let Some(token) = token {
        let https = headers
            .get("x-forwarded-proto")
            .is_some_and(|v| v.as_bytes().eq_ignore_ascii_case(b"https"));
        let secure = if https { "; Secure" } else { "" };
        let cookie = format!("{SESSION_COOKIE}={token}; Path=/; HttpOnly; SameSite=Strict{secure}");
        if let Ok(value) = cookie.parse() {
            res.headers_mut().insert(header::SET_COOKIE, value);
        }
    }
    res
}

async fn api_cancel_request(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(payload): Json<RequestSecretPayload>,
) -> Response {
    let cancelled = state
        .requests
        .write()
        .await
        .cancel(&id, &payload.secret, now_ms());
    if !cancelled {
        return json_error(StatusCode::NOT_FOUND, "Pedido não encontrado.");
    }
    state.emit_state_snapshot().await;
    Json(serde_json::json!({ "ok": true })).into_response()
}

/// Permite ao player distinguir "sessão acabou" de "rede caiu".
async fn api_session(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let active = has_active_session(&state, session_cookie(&headers)).await;
    Json(serde_json::json!({ "active": active })).into_response()
}

async fn has_active_session(state: &AppState, token: Option<&str>) -> bool {
    let Some(token) = token else {
        return false;
    };
    state.sessions_info().await.iter().any(|s| s.token == token)
}

async fn api_host_state(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
) -> Response {
    if !is_local_host(&headers, addr) {
        return forbidden_host_only();
    }

    let pending_requests = state.requests.read().await.pending().to_vec();

    Json(HostStateResponse {
        pending_requests,
        sessions: state.sessions_info().await,
        max_guests: state.config.max_guests,
        media: state.media.borrow().clone(),
        vigem_ready: state.gamepad.is_driver_available(),
        tailscale_url: state.config.tailscale_url.clone(),
        tailscale_command: state.config.tailscale_serve_command(),
        games_count: state.games.len(),
        port: state.config.port,
    })
    .into_response()
}

async fn api_host_approve_request(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    Path(id): Path<String>,
    body: Option<Json<ApprovePayload>>,
) -> Response {
    if !is_local_host(&headers, addr) {
        return forbidden_host_only();
    }

    let should_launch = body.map(|b| b.launch_game).unwrap_or(true);

    // Conferido antes de retirar da fila: o pedido continua lá para quando abrir vaga
    if state.is_full().await {
        return json_error(
            StatusCode::CONFLICT,
            "A sala está cheia. Encerre a vaga de alguém antes de aceitar.",
        );
    }

    let Some(removed_req) = state.requests.write().await.take(&id, now_ms()) else {
        return json_error(StatusCode::NOT_FOUND, "Solicitação não encontrada.");
    };

    let mut launch_error = None;
    if should_launch {
        if let Some(entry) = state.games.iter().find(|g| g.id == removed_req.game_id) {
            if entry.launch_uri.is_some() {
                if let Err(err) = launch_game(entry) {
                    warn!("Falha ao abrir jogo: {err}");
                    launch_error = Some(err);
                }
            }
        }
    }

    let info = ActiveSessionInfo {
        id: Uuid::new_v4().to_string(),
        token: Uuid::new_v4().to_string(),
        guest_name: removed_req.guest_name.clone(),
        game_id: removed_req.game_id.clone(),
        game_name: removed_req.game_name.clone(),
        started_at_ms: now_ms(),
        connected: false,
        controller: 0, // definido pela vaga
    };
    let Some(info) = state.start_session(info).await else {
        // Duas aprovações ao mesmo tempo disputaram a última vaga
        let reason = "A sala encheu agora há pouco.".to_string();
        let mut requests = state.requests.write().await;
        requests.resolve(&removed_req.id, RequestStatus::Rejected { reason });
        return json_error(StatusCode::CONFLICT, "A sala está cheia.");
    };
    info!(
        "Solicitação aprovada: '{}' -> '{}' (Controle {})",
        info.guest_name, info.game_name, info.controller
    );

    state.requests.write().await.resolve(
        &removed_req.id,
        RequestStatus::Approved {
            session_id: info.id.clone(),
        },
    );
    let _ = state.lobby_tx.send(LobbyEvent::RequestUpdated {
        request_id: removed_req.id,
    });
    state.emit_state_snapshot().await;

    Json(ApproveResponse {
        session: info,
        launch_error,
    })
    .into_response()
}

async fn api_host_reject_request(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    Path(id): Path<String>,
    body: Option<Json<RejectPayload>>,
) -> Response {
    if !is_local_host(&headers, addr) {
        return forbidden_host_only();
    }

    let Some(removed_req) = state.requests.write().await.take(&id, now_ms()) else {
        return json_error(StatusCode::NOT_FOUND, "Solicitação não encontrada.");
    };


    let reason = body
        .and_then(|Json(b)| b.reason)
        .unwrap_or_else(|| "O anfitrião recusou a solicitação agora.".to_string());

    info!("Solicitação recusada: '{}'", removed_req.guest_name);

    state
        .requests
        .write()
        .await
        .resolve(&removed_req.id, RequestStatus::Rejected { reason });
    let _ = state.lobby_tx.send(LobbyEvent::RequestUpdated {
        request_id: removed_req.id,
    });
    state.emit_state_snapshot().await;

    Json(serde_json::json!({ "ok": true })).into_response()
}

async fn api_host_stop_session(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
) -> Response {
    if !is_local_host(&headers, addr) {
        return forbidden_host_only();
    }

    let stopped = state
        .stop_all_sessions("Sessão encerrada pelo anfitrião.")
        .await;
    info!("Kill Switch acionado (sessão encerrada: {stopped})");
    Json(serde_json::json!({ "ok": true, "stopped": stopped })).into_response()
}

async fn api_host_stop_one(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    Path(id): Path<String>,
) -> Response {
    if !is_local_host(&headers, addr) {
        return forbidden_host_only();
    }
    if !state.stop_session(&id, "O anfitrião encerrou sua vaga.").await {
        return json_error(StatusCode::NOT_FOUND, "Essa pessoa já saiu.");
    }
    Json(serde_json::json!({ "ok": true })).into_response()
}

/// Pausa de privacidade, som e qualidade, sem derrubar ninguém.
async fn api_host_media(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    Json(new): Json<MediaPayload>,
) -> Response {
    if !is_local_host(&headers, addr) {
        return forbidden_host_only();
    }
    if !new.is_valid() {
        return json_error(StatusCode::BAD_REQUEST, "Valor de qualidade fora do permitido.");
    }
    state
        .change_media(|m| {
            m.paused = new.paused.unwrap_or(m.paused);
            m.audio = new.audio.unwrap_or(m.audio);
            m.fps = new.fps.unwrap_or(m.fps);
            m.max_height = new.max_height.unwrap_or(m.max_height);
            if let Some(kbps) = new.bitrate_kbps {
                m.bitrate = format!("{kbps}k");
            }
        })
        .await;
    Json(state.media.borrow().clone()).into_response()
}

async fn api_host_diagnostics(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
) -> Response {
    if !is_local_host(&headers, addr) {
        return forbidden_host_only();
    }
    let checks = diagnostics::run(
        state.gamepad.is_driver_available(),
        state.config.port,
        &state.config.tailscale_serve_command(),
    )
    .await;
    Json(checks).into_response()
}

async fn ws_lobby(ws: WebSocketUpgrade, State(state): State<Arc<AppState>>) -> Response {
    ws.on_upgrade(move |socket| handle_lobby_ws(socket, state))
}

async fn handle_lobby_ws(socket: WebSocket, state: Arc<AppState>) {
    let rx = state.lobby_tx.subscribe();
    forward_events(socket, rx, || state.lobby_snapshot()).await;
}

async fn ws_host(
    ws: WebSocketUpgrade,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
) -> Response {
    if !is_local_host(&headers, addr) {
        return forbidden_host_only();
    }
    ws.on_upgrade(move |socket| handle_host_ws(socket, state))
}

async fn handle_host_ws(socket: WebSocket, state: Arc<AppState>) {
    let rx: tokio::sync::broadcast::Receiver<HostEvent> = state.host_tx.subscribe();
    forward_events(socket, rx, || state.host_snapshot()).await;
}

/// Envia um retrato inicial e repassa os eventos. Se o navegador ficar para trás e perder
/// eventos, manda um retrato novo em vez de silenciar o painel.
async fn forward_events<T, F, Fut>(
    socket: WebSocket,
    mut rx: tokio::sync::broadcast::Receiver<T>,
    snapshot: F,
) where
    T: Serialize + Clone,
    F: Fn() -> Fut,
    Fut: std::future::Future<Output = T>,
{
    let (mut sender, mut receiver) = socket.split();
    let mut event = snapshot().await;
    loop {
        if let Ok(json) = serde_json::to_string(&event) {
            if sender.send(Message::Text(json.into())).await.is_err() {
                return;
            }
        }
        event = tokio::select! {
            received = rx.recv() => match received {
                Ok(e) => e,
                Err(RecvError::Lagged(_)) => snapshot().await,
                Err(RecvError::Closed) => return,
            },
            _ = wait_close(&mut receiver) => return,
        };
    }
}

async fn wait_close(receiver: &mut SplitStream<WebSocket>) {
    while let Some(Ok(msg)) = receiver.next().await {
        if matches!(msg, Message::Close(_)) {
            break;
        }
    }
}

async fn ws_signal(
    ws: WebSocketUpgrade,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    let token = session_cookie(&headers).map(str::to_string);
    if !has_active_session(&state, token.as_deref()).await {
        return (
            StatusCode::UNAUTHORIZED,
            "Autorização de jogo ausente ou expirada.",
        )
            .into_response();
    }
    ws.on_upgrade(move |socket| handle_signal_ws(socket, state, token.unwrap_or_default()))
}

#[cfg(test)]
#[path = "api_tests.rs"]
mod tests;
