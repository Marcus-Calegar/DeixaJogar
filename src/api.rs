use crate::games::{launch_game, GameEntry};
use crate::rtc::handle_signal_ws;
use crate::state::{
    extract_tailscale_name, is_local_host, now_ms, ActiveSession, ActiveSessionInfo, AppState,
    HostEvent, JoinRequest, LobbyEvent,
};
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{ConnectInfo, Path, Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use std::net::SocketAddr;
use std::sync::Arc;
use tokio::fs;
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
}

#[derive(Debug, Serialize)]
struct HostStateResponse {
    pending_requests: Vec<JoinRequest>,
    active_session: Option<ActiveSessionInfo>,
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

#[derive(Debug, Serialize)]
struct ApproveResponse {
    session: ActiveSessionInfo,
    play_url: String,
    launch_error: Option<String>,
}

#[derive(Debug, Deserialize)]
struct RejectPayload {
    #[serde(default)]
    reason: Option<String>,
}

#[derive(Debug, Deserialize)]
struct SignalQuery {
    session: String,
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
        // WebSockets
        .route("/ws/lobby", get(ws_lobby))
        .route("/ws/host", get(ws_host))
        .route("/ws/signal", get(ws_signal))
        // Interface web estática
        .fallback_service(ServeDir::new("web"))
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
    match fs::read_to_string("web/host.html").await {
        Ok(html) => Html(html).into_response(),
        Err(_) => (StatusCode::NOT_FOUND, "web/host.html não encontrado").into_response(),
    }
}

async fn serve_host_js(
    headers: HeaderMap,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
) -> Response {
    if !is_local_host(&headers, addr) {
        return forbidden_host_only();
    }
    match fs::read_to_string("web/host.js").await {
        Ok(js) => (
            [(header::CONTENT_TYPE, "application/javascript; charset=utf-8")],
            js,
        )
            .into_response(),
        Err(_) => (StatusCode::NOT_FOUND, "web/host.js não encontrado").into_response(),
    }
}

async fn api_me(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
) -> Json<MeResponse> {
    let ts_name = extract_tailscale_name(&headers);
    let tailscale_user = ts_name.is_some();
    let is_host = is_local_host(&headers, addr);
    let active = state.active_session.read().await;
    let status = if active.is_some() {
        "busy".to_string()
    } else {
        "available".to_string()
    };
    let active_game = active.as_ref().map(|s| s.info.game_name.clone());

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
    Json(payload): Json<CreateRequestPayload>,
) -> Response {
    let fallback_name = extract_tailscale_name(&headers).unwrap_or_default();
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

    let req = JoinRequest {
        id: Uuid::new_v4().to_string(),
        guest_name,
        game_id: game.id.clone(),
        game_name: game.name.clone(),
        created_at_ms: now_ms(),
    };

    info!(
        "Nova solicitação de '{}' para '{}'",
        req.guest_name, req.game_name
    );

    {
        let mut pending = state.pending_requests.write().await;
        pending.push(req.clone());
    }

    let _ = state.host_tx.send(HostEvent::RequestAdded {
        request: req.clone(),
    });
    state.emit_state_snapshot().await;

    (StatusCode::CREATED, Json(CreateRequestResponse { request: req })).into_response()
}

async fn api_host_state(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
) -> Response {
    if !is_local_host(&headers, addr) {
        return forbidden_host_only();
    }

    let pending_requests = state.pending_requests.read().await.clone();
    let active_session = state.active_session.read().await.as_ref().map(|s| s.info.clone());

    Json(HostStateResponse {
        pending_requests,
        active_session,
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

    let removed_req = {
        let mut pending = state.pending_requests.write().await;
        let Some(pos) = pending.iter().position(|r| r.id == id) else {
            return (
                StatusCode::NOT_FOUND,
                Json(serde_json::json!({ "error": "Solicitação não encontrada." })),
            )
                .into_response();
        };
        pending.remove(pos)
    };

    // Encerra sessão anterior, se existir
    state
        .stop_active_session("Nova sessão iniciada pelo anfitrião.")
        .await;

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

    // Tenta plugar o Controle 2 virtual (no-op seguro se ViGEmBus ainda não estiver instalado)
    state.gamepad.plug_in();

    let token = Uuid::new_v4().to_string();
    let info = ActiveSessionInfo {
        id: Uuid::new_v4().to_string(),
        token: token.clone(),
        guest_name: removed_req.guest_name.clone(),
        game_id: removed_req.game_id.clone(),
        game_name: removed_req.game_name.clone(),
        started_at_ms: now_ms(),
        connected: false,
    };

    {
        let mut active = state.active_session.write().await;
        *active = Some(ActiveSession {
            info: info.clone(),
            peer_connection: None,
            rtc_connected: false,
        });
    }

    let play_url = format!("/play.html?session={}", token);
    info!(
        "Solicitação aprovada: '{}' -> '{}' ({})",
        info.guest_name, info.game_name, play_url
    );

    let _ = state.lobby_tx.send(LobbyEvent::RequestApproved {
        request_id: removed_req.id,
        session_token: token,
        game_name: info.game_name.clone(),
        play_url: play_url.clone(),
    });
    state.emit_state_snapshot().await;

    Json(ApproveResponse {
        session: info,
        play_url,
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

    let removed_req = {
        let mut pending = state.pending_requests.write().await;
        let Some(pos) = pending.iter().position(|r| r.id == id) else {
            return (
                StatusCode::NOT_FOUND,
                Json(serde_json::json!({ "error": "Solicitação não encontrada." })),
            )
                .into_response();
        };
        pending.remove(pos)
    };

    let reason = body
        .and_then(|Json(b)| b.reason)
        .unwrap_or_else(|| "O anfitrião recusou a solicitação agora.".to_string());

    info!("Solicitação recusada: '{}'", removed_req.guest_name);

    let _ = state.lobby_tx.send(LobbyEvent::RequestRejected {
        request_id: removed_req.id,
        reason,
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
        .stop_active_session("Sessão encerrada pelo anfitrião.")
        .await;
    info!("Kill Switch acionado (sessão encerrada: {stopped})");
    Json(serde_json::json!({ "ok": true, "stopped": stopped })).into_response()
}

async fn ws_lobby(ws: WebSocketUpgrade, State(state): State<Arc<AppState>>) -> Response {
    ws.on_upgrade(move |socket| handle_lobby_ws(socket, state))
}

async fn handle_lobby_ws(socket: WebSocket, state: Arc<AppState>) {
    let (mut sender, mut receiver) = socket.split();
    let mut rx = state.lobby_tx.subscribe();

    // Envia status inicial imediatamente
    {
        let active = state.active_session.read().await;
        let initial = LobbyEvent::StatusChanged {
            status: if active.is_some() {
                "busy".to_string()
            } else {
                "available".to_string()
            },
            active_game: active.as_ref().map(|s| s.info.game_name.clone()),
            vigem_ready: state.gamepad.is_driver_available(),
        };
        if let Ok(json) = serde_json::to_string(&initial) {
            let _ = sender.send(Message::Text(json.into())).await;
        }
    }

    let send_task = tokio::spawn(async move {
        while let Ok(event) = rx.recv().await {
            if let Ok(json) = serde_json::to_string(&event) {
                if sender.send(Message::Text(json.into())).await.is_err() {
                    break;
                }
            }
        }
    });

    while let Some(Ok(msg)) = receiver.next().await {
        if matches!(msg, Message::Close(_)) {
            break;
        }
    }

    send_task.abort();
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
    let (mut sender, mut receiver) = socket.split();
    let mut rx = state.host_tx.subscribe();

    // Envia snapshot inicial
    {
        let pending = state.pending_requests.read().await.clone();
        let active = state.active_session.read().await.as_ref().map(|s| s.info.clone());
        let initial = HostEvent::StateChanged {
            pending_requests: pending,
            active_session: active,
            vigem_ready: state.gamepad.is_driver_available(),
        };
        if let Ok(json) = serde_json::to_string(&initial) {
            let _ = sender.send(Message::Text(json.into())).await;
        }
    }

    let send_task = tokio::spawn(async move {
        while let Ok(event) = rx.recv().await {
            if let Ok(json) = serde_json::to_string(&event) {
                if sender.send(Message::Text(json.into())).await.is_err() {
                    break;
                }
            }
        }
    });

    while let Some(Ok(msg)) = receiver.next().await {
        if matches!(msg, Message::Close(_)) {
            break;
        }
    }

    send_task.abort();
}

async fn ws_signal(
    ws: WebSocketUpgrade,
    State(state): State<Arc<AppState>>,
    Query(query): Query<SignalQuery>,
) -> Response {
    let token_valid = {
        let active = state.active_session.read().await;
        active
            .as_ref()
            .map(|s| s.info.token == query.session)
            .unwrap_or(false)
    };

    if !token_valid {
        return (
            StatusCode::UNAUTHORIZED,
            "Token de sessão inválido ou expirado.",
        )
            .into_response();
    }

    let token = query.session;
    ws.on_upgrade(move |socket| handle_signal_ws(socket, state, token))
}
