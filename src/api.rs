//! Ponte entre a janela do app e o motor. Tudo aqui é local; ver `security.rs`.
use crate::config::{MAX_FPS, MIN_FPS};
use crate::capture::{thumbnail_args, Grab};
use crate::security;
use crate::setup::{self, Part};
use crate::sources::{self, Kind, Source};
use crate::state::{AppState, UiEvent};
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, State};
use axum::http::{header, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{middleware, Json, Router};
use serde::Deserialize;
use serde_json::json;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::Semaphore;

macro_rules! assets {
    ($($name:literal => $mime:literal),* $(,)?) => {
        /// O site vai dentro do executável: um arquivo só para mandar ao amigo.
        const ASSETS: &[(&str, &str, &[u8])] = &[
            $(($name, $mime, include_bytes!(concat!("../web/", $name)))),*
        ];
    };
}

assets! {
    "index.html" => "text/html; charset=utf-8",
    "play.html" => "text/html; charset=utf-8",
    "styles.css" => "text/css; charset=utf-8",
    "app.js" => "text/javascript; charset=utf-8",
    "player.js" => "text/javascript; charset=utf-8",
    "room.js" => "text/javascript; charset=utf-8",
    "pad-setup.js" => "text/javascript; charset=utf-8",
    "keyboard.js" => "text/javascript; charset=utf-8",
    "gamepad.js" => "text/javascript; charset=utf-8",
    "scene.js" => "text/javascript; charset=utf-8",
    "icon.svg" => "image/svg+xml",
    "vendor/three.min.js" => "text/javascript; charset=utf-8",
    "vendor/unbounded.woff2" => "font/woff2",
    "vendor/figtree.woff2" => "font/woff2",
    "vendor/LICENSES.md" => "text/plain; charset=utf-8",
}

pub fn build_router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/ws/app", get(ws_app))
        .route("/servers.json", get(servers))
        .route("/api/room/open", post(room_open))
        .route("/api/room/close", post(room_close))
        .route("/api/requests/{guest}/accept", post(request_accept))
        .route("/api/requests/{guest}/reject", post(request_reject))
        .route("/api/sessions/{id}/stop", post(session_stop))
        .route("/api/sessions/{id}/typing/{on}", post(session_typing))
        .route("/api/media", post(media))
        .route("/api/sources", get(source_list))
        .route("/api/sources/{kind}/{id}/thumbnail", get(thumbnail))
        .route("/api/sounds", post(sound_choice))
        .route("/api/setup/{part}", post(setup_install))
        .fallback(asset)
        .layer(middleware::from_fn(security::guard))
        .with_state(state)
}

async fn asset(uri: Uri) -> Response {
    let path = match uri.path().trim_start_matches('/') {
        "" => "index.html",
        p => p,
    };
    match ASSETS.iter().find(|(name, ..)| *name == path) {
        Some((_, mime, body)) => ([(header::CONTENT_TYPE, *mime)], *body).into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

fn ok() -> Response {
    Json(json!({ "ok": true })).into_response()
}

fn fail(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({ "error": message }))).into_response()
}

/// Mesma lista do arquivo `web/servers.json`, já com ajustes de teste aplicados.
async fn servers(State(state): State<Arc<AppState>>) -> Response {
    Json(json!({ "brokers": state.config.brokers, "stun": state.config.stun })).into_response()
}

async fn room_open(State(state): State<Arc<AppState>>) -> Response {
    // Um clique só: o que faltar para o vídeo começa a baixar junto
    setup::install(&state, Part::Video);
    state.open_room().await;
    ok()
}

async fn room_close(State(state): State<Arc<AppState>>) -> Response {
    state.close_room().await;
    ok()
}

async fn request_accept(State(state): State<Arc<AppState>>, Path(guest): Path<String>) -> Response {
    match state.accept(&guest).await {
        Ok(()) => ok(),
        Err(message) => fail(StatusCode::CONFLICT, message),
    }
}

async fn request_reject(State(state): State<Arc<AppState>>, Path(guest): Path<String>) -> Response {
    state.reject(&guest).await;
    ok()
}

async fn session_stop(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> Response {
    state.stop_session(&id, "Seu amigo encerrou a partida.").await;
    ok()
}

async fn session_typing(
    State(state): State<Arc<AppState>>,
    Path((id, on)): Path<(String, bool)>,
) -> Response {
    state.set_typing(&id, on).await;
    ok()
}

async fn setup_install(State(state): State<Arc<AppState>>, Path(part): Path<String>) -> Response {
    let part = match part.as_str() {
        "video" => Part::Video,
        "controller" => Part::Controller,
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    setup::install(&state, part);
    ok()
}

/// Ajustes ao vivo; campos ausentes ficam como estão.
#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct MediaPayload {
    paused: Option<bool>,
    audio: Option<bool>,
    fps: Option<u32>,
    max_height: Option<u32>,
    /// (tipo, identificador) de um item de `/api/sources`.
    source: Option<(Kind, i64)>,
}

async fn media(State(state): State<Arc<AppState>>, Json(new): Json<MediaPayload>) -> Response {
    let valid = new.fps.is_none_or(|v| (MIN_FPS..=MAX_FPS).contains(&v))
        && new.max_height.is_none_or(|v| v == 0 || ((240..=4320).contains(&v) && v % 2 == 0));
    if !valid {
        return fail(StatusCode::BAD_REQUEST, "Valor fora do permitido.");
    }
    let source = match new.source {
        None => None,
        // Só vale o que existe agora: a página não inventa o que capturar
        Some((kind, id)) => match find_source(kind, id).await {
            Some(s) => Some(s),
            None => return fail(StatusCode::NOT_FOUND, "Essa janela foi fechada. Escolha outra."),
        },
    };
    state
        .change_media(|m| {
            m.paused = new.paused.unwrap_or(m.paused);
            m.audio = new.audio.unwrap_or(m.audio);
            m.fps = new.fps.unwrap_or(m.fps);
            m.max_height = new.max_height.unwrap_or(m.max_height);
            if let Some(s) = source {
                m.source = s;
            }
        })
        .await;
    ok()
}

async fn all_sources() -> Vec<Source> {
    tokio::task::spawn_blocking(sources::sources).await.unwrap_or_default()
}

async fn find_source(kind: Kind, id: i64) -> Option<Source> {
    all_sources().await.into_iter().find(|s| s.kind == kind && s.id == id)
}

async fn source_list() -> Response {
    Json(all_sources().await).into_response()
}

async fn thumbnail(State(state): State<Arc<AppState>>, Path((kind, id)): Path<(Kind, i64)>) -> Response {
    let Some(source) = find_source(kind, id).await else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let program = state.capture_settings().program;
    // Poucas por vez: o jogo está rodando neste PC
    static TURN: Semaphore = Semaphore::const_new(2);
    let _turn = TURN.acquire().await;
    for grab in [Grab::Gpu, Grab::Gdi] {
        let output = setup::quiet(&program).args(thumbnail_args(&source, grab)).output();
        if let Ok(Ok(out)) = tokio::time::timeout(Duration::from_secs(4), output).await {
            if out.stdout.starts_with(&[0xFF, 0xD8]) {
                return ([(header::CONTENT_TYPE, "image/jpeg")], out.stdout).into_response();
            }
        }
    }
    StatusCode::NO_CONTENT.into_response()
}

#[derive(Deserialize)]
struct SoundChoice {
    exe: String,
    on: bool,
}

async fn sound_choice(State(state): State<Arc<AppState>>, Json(c): Json<SoundChoice>) -> Response {
    state.audio.choose(&c.exe, c.on);
    state.refresh_sounds().await;
    ok()
}

async fn ws_app(ws: WebSocketUpgrade, State(state): State<Arc<AppState>>) -> Response {
    ws.on_upgrade(move |socket| serve_window(socket, state))
}

/// Retrato inicial e depois cada mudança. Se a janela ficar para trás, recebe um retrato novo.
async fn serve_window(mut socket: WebSocket, state: Arc<AppState>) {
    let mut rx = state.ui.subscribe();
    state.windows.fetch_add(1, Ordering::SeqCst);
    let mut event = UiEvent::State(Box::new(state.snapshot().await));
    loop {
        let json = serde_json::to_string(&event).expect("evento serializável");
        if socket.send(Message::Text(json.into())).await.is_err() {
            break;
        }
        event = tokio::select! {
            e = rx.recv() => match e {
                Ok(e) => e,
                Err(RecvError::Lagged(_)) => UiEvent::State(Box::new(state.snapshot().await)),
                Err(RecvError::Closed) => break,
            },
            m = socket.recv() => match m {
                Some(Ok(Message::Close(_)) | Err(_)) | None => break,
                // A janela só escuta; comandos vão por POST
                Some(Ok(_)) => continue,
            },
        };
    }
    state.windows.fetch_sub(1, Ordering::SeqCst);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AppConfig;
    use crate::gamepad::VirtualGamepadController;
    use std::net::SocketAddr;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};

    async fn start() -> (SocketAddr, Arc<AppState>) {
        let config = AppConfig {
            brokers: vec![],
            ..Default::default()
        };
        let state = Arc::new(AppState::new(Arc::new(VirtualGamepadController::new()), config));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = build_router(Arc::clone(&state));
        tokio::spawn(async move {
            axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>()).await
        });
        (addr, state)
    }

    async fn send(addr: SocketAddr, method: &str, path: &str, extra: &str, body: &str) -> u16 {
        let host = if extra.contains("Host:") { String::new() } else { format!("Host: {addr}\r\n") };
        let req = format!(
            "{method} {path} HTTP/1.1\r\n{host}{extra}Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        let mut tcp = TcpStream::connect(addr).await.unwrap();
        tcp.write_all(req.as_bytes()).await.unwrap();
        let mut head = [0u8; 12];
        tcp.read_exact(&mut head).await.unwrap();
        String::from_utf8_lossy(&head[9..]).parse().unwrap()
    }

    const WS: &str = "Connection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n";

    #[tokio::test(flavor = "multi_thread")]
    async fn only_the_app_window_gets_in() {
        let (addr, state) = start().await;
        for evil in [
            "Origin: https://atacante.example\r\n",
            "Origin: null\r\n",
            "Host: atacante.example\r\n",
        ] {
            for path in ["/api/room/open", "/api/media", "/api/setup/controller"] {
                assert_eq!(send(addr, "POST", path, evil, "{}").await, 403, "{evil}{path}");
            }
            assert_eq!(send(addr, "GET", "/ws/app", &format!("{evil}{WS}"), "").await, 403, "{evil}");
        }
        assert!(state.snapshot().await.code.is_none());

        let own = format!("Origin: http://{addr}\r\n");
        assert_eq!(send(addr, "GET", "/ws/app", &format!("{own}{WS}"), "").await, 101);
        assert_eq!(send(addr, "POST", "/api/media", &own, r#"{"paused":true}"#).await, 200);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn site_is_inside_the_program() {
        let (addr, _) = start().await;
        for (name, ..) in ASSETS {
            assert_eq!(send(addr, "GET", &format!("/{name}"), "", "").await, 200, "{name}");
        }
        assert_eq!(send(addr, "GET", "/", "", "").await, 200);
        for bad in ["/../Cargo.toml", "/%2e%2e/Cargo.toml", "/nada"] {
            assert_eq!(send(addr, "GET", bad, "", "").await, 404, "{bad}");
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn quality_stays_in_range() {
        let (addr, state) = start().await;
        assert_eq!(state.media.borrow().fps, 120);
        for bad in [r#"{"fps":30}"#, r#"{"fps":500}"#, r#"{"max_height":721}"#, r#"{"x":1}"#] {
            assert!(send(addr, "POST", "/api/media", "", bad).await >= 400, "{bad}");
        }
        assert_eq!(send(addr, "POST", "/api/media", "", r#"{"fps":240}"#).await, 200);
        assert_eq!(state.media.borrow().fps, 240);
        assert_eq!(send(addr, "POST", "/api/media", "", r#"{"source":["window",-5]}"#).await, 404);
    }
}
