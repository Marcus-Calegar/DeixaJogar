//! Testes das rotas reais por TCP, incluindo os cabeçalhos que um navegador hostil enviaria.
use super::*;
use crate::config::AppConfig;
use crate::gamepad::VirtualGamepadController;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

struct Server {
    addr: SocketAddr,
    state: Arc<AppState>,
}

struct Reply {
    status: u16,
    head: String,
    body: String,
}

impl Reply {
    fn json(&self) -> serde_json::Value {
        serde_json::from_str(&self.body).unwrap_or_else(|_| panic!("não é JSON: {}", self.body))
    }
    fn cookie(&self) -> Option<String> {
        self.head
            .lines()
            .find_map(|l| l.strip_prefix("set-cookie: "))
            .map(str::to_string)
    }
}

impl Server {
    async fn start() -> Self {
        let games = vec![GameEntry {
            id: "g1".into(),
            name: "Jogo".into(),
            source: "custom".into(),
            launch_uri: Some("/caminho/local/segredo.exe".into()),
        }];
        let state = Arc::new(AppState::new(
            games,
            Arc::new(VirtualGamepadController::new()),
            AppConfig::default(),
        ));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = build_router(Arc::clone(&state));
        tokio::spawn(async move {
            axum::serve(
                listener,
                app.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .await
        });
        Self { addr, state }
    }

    /// `extra` substitui o cabeçalho Host se contiver um.
    async fn send(&self, method: &str, path: &str, extra: &[(&str, &str)], body: &str) -> Reply {
        let mut req = format!("{method} {path} HTTP/1.1\r\n");
        if !extra.iter().any(|(k, _)| *k == "Host") {
            req += &format!("Host: {}\r\n", self.addr);
        }
        let upgrade = extra.iter().any(|(k, _)| *k == "Upgrade");
        if !upgrade {
            req += "Connection: close\r\n";
        }
        if !body.is_empty() {
            req += "Content-Type: application/json\r\n";
        }
        for (k, v) in extra {
            req += &format!("{k}: {v}\r\n");
        }
        req += &format!("Content-Length: {}\r\n\r\n{body}", body.len());

        let mut tcp = TcpStream::connect(self.addr).await.unwrap();
        tcp.write_all(req.as_bytes()).await.unwrap();
        let mut raw = Vec::new();
        let mut buf = [0u8; 4096];
        loop {
            let n = tcp.read(&mut buf).await.unwrap();
            raw.extend(&buf[..n]);
            // Em pedidos de WebSocket a conexão pode continuar aberta: basta o cabeçalho
            let headers_done = raw.windows(4).any(|w| w == b"\r\n\r\n");
            if n == 0 || (upgrade && headers_done) {
                break;
            }
        }
        let text = String::from_utf8_lossy(&raw).into_owned();
        let (head, body) = text.split_once("\r\n\r\n").unwrap();
        Reply {
            status: head[9..12].parse().unwrap(),
            head: head.to_string(),
            body: body.to_string(),
        }
    }

    async fn ws(&self, path: &str, extra: &[(&str, &str)]) -> u16 {
        let mut all = vec![
            ("Connection", "Upgrade"),
            ("Upgrade", "websocket"),
            ("Sec-WebSocket-Version", "13"),
            ("Sec-WebSocket-Key", "dGhlIHNhbXBsZSBub25jZQ=="),
        ];
        all.extend(extra);
        self.send("GET", path, &all, "").await.status
    }

    /// Cria um pedido e devolve (id, corpo com o segredo).
    async fn ask(&self) -> (String, String) {
        let r = self
            .send("POST", "/api/requests", &[], r#"{"guest_name":"Ana","game_id":"g1"}"#)
            .await;
        assert_eq!(r.status, 201, "{}", r.body);
        let j = r.json();
        let secret = serde_json::json!({ "secret": j["secret"] }).to_string();
        (j["request"]["id"].as_str().unwrap().to_string(), secret)
    }

    async fn approve(&self, id: &str, extra: &[(&str, &str)]) -> Reply {
        let path = format!("/api/host/requests/{id}/approve");
        self.send("POST", &path, extra, r#"{"launch_game":false}"#).await
    }

    async fn status(&self, id: &str, body: &str) -> Reply {
        self.send("POST", &format!("/api/requests/{id}/status"), &[], body).await
    }
}

#[tokio::test]
async fn other_sites_cannot_drive_the_host_panel() {
    let s = Server::start().await;
    let (id, _) = s.ask().await;
    for origin in ["https://atacante.example", "http://127.0.0.1:1", "null"] {
        let evil = [("Origin", origin)];
        assert_eq!(s.ws("/ws/host", &evil).await, 403, "{origin}");
        assert_eq!(s.ws("/ws/lobby", &evil).await, 403, "{origin}");
        assert_eq!(s.ws("/ws/signal", &evil).await, 403, "{origin}");
        assert_eq!(s.approve(&id, &evil).await.status, 403, "{origin}");
        let stop = s.send("POST", "/api/host/session/stop", &evil, "").await;
        assert_eq!(stop.status, 403, "{origin}");
        let media = s.send("POST", "/api/host/media", &evil, r#"{"paused":false}"#).await;
        assert_eq!(media.status, 403, "{origin}");
    }
    assert!(s.state.sessions_info().await.is_empty());

    let own = format!("http://{}", s.addr);
    assert_eq!(s.ws("/ws/host", &[("Origin", &own)]).await, 101);
    assert_eq!(s.approve(&id, &[("Origin", &own)]).await.status, 200);
}

#[tokio::test]
async fn dns_rebinding_is_refused() {
    let s = Server::start().await;
    for path in ["/", "/api/host/state", "/host.html"] {
        let r = s.send("GET", path, &[("Host", "atacante.example")], "").await;
        assert_eq!(r.status, 421, "{path}");
    }
    // Nome do Tailscale serve o lobby, mas nunca o painel
    let ts = [("Host", "seu-pc.sua-tailnet.ts.net:8443")];
    assert_eq!(s.send("GET", "/", &ts, "").await.status, 200);
    assert_eq!(s.send("GET", "/api/host/state", &ts, "").await.status, 403);
}

#[tokio::test]
async fn host_files_have_no_alternate_path() {
    let s = Server::start().await;
    let proxied = [("X-Forwarded-For", "100.64.0.20")];
    for path in [
        "/host.html",
        "/host%2Ehtml",
        "/host%2Ejs",
        "/%68ost.html",
        "/HOST.HTML",
        "/./host.html",
        "//host.html",
        "/..%2Fweb-host%2Fhost.html",
        "/%2e%2e/web-host/host.js",
    ] {
        let r = s.send("GET", path, &proxied, "").await;
        assert!([400, 403, 404].contains(&r.status), "{path} -> {}", r.status);
    }
    let local = s.send("GET", "/host.html", &[], "").await;
    assert_eq!(local.status, 200);
    assert!(local.head.contains("x-frame-options: DENY"), "{}", local.head);
}

#[tokio::test]
async fn only_the_approved_guest_gets_the_authorization() {
    let s = Server::start().await;
    let mut lobby = s.state.lobby_tx.subscribe();
    let (ana, ana_secret) = s.ask().await;
    let (bia, bia_secret) = s.ask().await;

    let approved = s.approve(&ana, &[]).await;
    let token = s.state.sessions_info().await[0].token.clone();
    assert!(!approved.body.contains(&token));

    // O canal coletivo só avisa que houve mudança
    while let Ok(event) = lobby.try_recv() {
        let json = serde_json::to_string(&event).unwrap();
        assert!(!json.contains(&token) && !json.contains("secret"), "{json}");
    }

    assert_eq!(s.status(&ana, &bia_secret).await.status, 404);
    let other = s.status(&bia, &bia_secret).await;
    assert_eq!(other.json()["status"], "pending");
    assert!(other.cookie().is_none());

    let mine = s.status(&ana, &ana_secret).await;
    assert_eq!(mine.json()["status"], "approved");
    assert!(!mine.body.contains(&token));
    let cookie = mine.cookie().expect("cookie");
    assert!(cookie.contains("HttpOnly") && cookie.contains("SameSite=Strict"), "{cookie}");

    let pair = cookie.split(';').next().unwrap();
    assert_eq!(s.ws("/ws/signal", &[("Cookie", pair)]).await, 101);
    assert_eq!(s.ws("/ws/signal", &[]).await, 401);
    assert_eq!(s.ws(&format!("/ws/signal?session={token}"), &[]).await, 401);

    // Encerrar revoga de imediato
    s.send("POST", "/api/host/session/stop", &[], "").await;
    assert_eq!(s.ws("/ws/signal", &[("Cookie", pair)]).await, 401);
    assert_eq!(s.status(&ana, &ana_secret).await.json()["status"], "ended");
}

#[tokio::test]
async fn cookie_is_secure_behind_https() {
    let s = Server::start().await;
    let (id, secret) = s.ask().await;
    s.approve(&id, &[]).await;
    let path = format!("/api/requests/{id}/status");
    let r = s
        .send("POST", &path, &[("X-Forwarded-Proto", "https")], &secret)
        .await;
    assert!(r.cookie().unwrap().contains("; Secure"));
}

#[tokio::test]
async fn guest_sees_rejection_and_can_cancel() {
    let s = Server::start().await;
    let (id, secret) = s.ask().await;
    let path = format!("/api/host/requests/{id}/reject");
    s.send("POST", &path, &[], r#"{"reason":"Agora não"}"#).await;
    let j = s.status(&id, &secret).await.json();
    assert_eq!((j["status"].as_str(), j["reason"].as_str()), (Some("rejected"), Some("Agora não")));

    let (id, secret) = s.ask().await;
    let cancel = format!("/api/requests/{id}/cancel");
    assert_eq!(s.send("POST", &cancel, &[], r#"{"secret":"x"}"#).await.status, 404);
    assert_eq!(s.send("POST", &cancel, &[], &secret).await.status, 200);
    assert!(s.state.requests.read().await.pending().is_empty());
}

#[tokio::test]
async fn public_games_hide_launch_paths() {
    let s = Server::start().await;
    let r = s.send("GET", "/api/games", &[], "").await;
    assert_eq!(r.json()[0]["name"], "Jogo");
    assert!(!r.body.contains("segredo.exe"), "{}", r.body);
}

#[tokio::test]
async fn lagging_browser_gets_a_fresh_snapshot() {
    let s = Server::start().await;
    let mut tcp = TcpStream::connect(s.addr).await.unwrap();
    let req = format!(
        "GET /ws/host HTTP/1.1\r\nHost: {}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\
         Sec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n",
        s.addr
    );
    tcp.write_all(req.as_bytes()).await.unwrap();
    while s.state.host_tx.receiver_count() == 0 {
        tokio::task::yield_now().await;
    }
    // Muito além da capacidade do canal, sem dar tempo de repassar
    for _ in 0..1000 {
        let _ = s.state.host_tx.send(HostEvent::GamepadState {
            controller: 2,
            packet: Default::default(),
        });
    }
    s.ask().await;

    let mut seen = Vec::new();
    let mut buf = [0u8; 8192];
    let found = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let n = tcp.read(&mut buf).await.unwrap();
            assert!(n > 0, "o painel foi desconectado");
            seen.extend(&buf[..n]);
            if String::from_utf8_lossy(&seen).contains("\"guest_name\":\"Ana\"") {
                break;
            }
        }
    })
    .await;
    assert!(found.is_ok(), "o painel ficou mudo após perder eventos");
}

#[tokio::test]
async fn room_fills_up_and_the_extra_request_waits() {
    let s = Server::start().await;
    let mut ids = Vec::new();
    for _ in 0..4 {
        ids.push(s.ask().await.0);
    }
    for (i, id) in ids[..3].iter().enumerate() {
        let r = s.approve(id, &[]).await;
        assert_eq!(r.json()["session"]["controller"], i + 2, "{}", r.body);
    }
    assert_eq!(s.approve(&ids[3], &[]).await.status, 409);
    assert_eq!(s.state.requests.read().await.pending().len(), 1, "o pedido segue na fila");
    assert_eq!(s.send("GET", "/api/me", &[], "").await.json()["status"], "busy");

    let bia = s.state.sessions_info().await[1].id.clone();
    let stop = format!("/api/host/sessions/{bia}/stop");
    assert_eq!(s.send("POST", &stop, &[], "").await.status, 200);
    assert_eq!(s.send("POST", &stop, &[], "").await.status, 404);
    assert_eq!(s.approve(&ids[3], &[]).await.json()["session"]["controller"], 3);
}

#[tokio::test]
async fn host_changes_media_within_limits() {
    let s = Server::start().await;
    let set = |body: &'static str| s.send("POST", "/api/host/media", &[], body);
    let j = set(r#"{"fps":30,"bitrate_kbps":4000,"max_height":720}"#).await.json();
    assert_eq!((j["fps"].as_u64(), j["bitrate"].as_str()), (Some(30), Some("4000k")));
    assert_eq!(set(r#"{"paused":true}"#).await.json()["fps"], 30, "o resto não muda");
    for bad in [
        r#"{"fps":500}"#,
        r#"{"bitrate_kbps":1}"#,
        r#"{"max_height":721}"#,
        r#"{"bitrate":"6000k -i segredo"}"#,
    ] {
        assert!(set(bad).await.status >= 400, "{bad}");
    }
    let ts = [("X-Forwarded-For", "100.64.0.20")];
    for (method, path) in [("POST", "/api/host/media"), ("GET", "/api/host/diagnostics")] {
        let body = if method == "POST" { r#"{"paused":false}"# } else { "" };
        assert_eq!(s.send(method, path, &ts, body).await.status, 403, "{path}");
    }
    assert!(s.state.media.borrow().paused, "convidado não pode tirar a pausa");
}
