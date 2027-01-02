mod api;
mod audio;
mod capture;
mod config;
mod diagnostics;
mod gamepad;
mod games;
mod requests;
mod rtc;
mod security;
mod state;

use crate::api::build_router;
use crate::config::{load_dotenv_file, AppConfig};
use crate::gamepad::VirtualGamepadController;
use crate::games::discover_games;
use crate::state::AppState;
use std::net::{IpAddr, SocketAddr};
use std::path::Path;
use std::sync::Arc;
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() {
    enter_project_dir();
    load_dotenv_file(Path::new(".env"));

    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("info,webrtc=warn,webrtc_ice=warn,webrtc_dtls=warn"));
    tracing_subscriber::fmt().with_env_filter(filter).init();

    let cfg = AppConfig::from_env();
    let catalog = discover_games(Path::new(&cfg.games_file), &cfg.extra_steam_paths);
    let gamepad = Arc::new(VirtualGamepadController::new());
    let vigem_status = if gamepad.is_driver_available() {
        "OK (Xbox 360 virtual ativo)"
    } else {
        "AUSENTE (modo telemetria — instale: winget install Nefarius.ViGEmBus)"
    };

    let ts_cmd = cfg.tailscale_serve_command();
    let ts_url = cfg.tailscale_url.clone();
    let port = cfg.port;
    let bind_ip: IpAddr = cfg
        .bind_addr
        .parse()
        .expect("bind_addr já validado em AppConfig");

    let state = Arc::new(AppState::new(catalog, gamepad, cfg));
    state.spawn_request_expiry();
    let app = build_router(Arc::clone(&state));

    let addr = SocketAddr::from((bind_ip, port));
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .expect("Falha ao abrir porta TCP do servidor");

    println!();
    println!("============================================================");
    println!("  DeixaJogar - Host WebRTC + Controle 2 (Rust)");
    println!("============================================================");
    println!("  Painel do Anfitriao : http://127.0.0.1:{port}/host.html");
    println!("  Lobby (Local)       : http://127.0.0.1:{port}/");
    println!("  Driver ViGEmBus     : {vigem_status}");
    println!("  Tailscale Serve     : {ts_cmd}");
    println!("  Link para amigos    : {ts_url}");
    println!("============================================================");
    println!();

    let server = axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    );
    // Não espera os WebSockets fecharem: com o painel aberto, isso nunca terminaria
    tokio::select! {
        result = async { server.await } => result.expect("Erro no servidor HTTP"),
        _ = shutdown_signal() => {
            state.stop_all_sessions("O anfitrião fechou o DeixaJogar.").await;
            // Tempo para o aviso chegar ao convidado
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        }
    }
}

/// O site e o `.env` ficam ao lado do projeto. Aberto por atalho ou duplo clique, o programa começa
/// em outra pasta: procura a certa subindo a partir do executável.
fn enter_project_dir() {
    if Path::new("web/index.html").is_file() {
        return;
    }
    let found = std::env::current_exe().ok().and_then(|exe| {
        exe.ancestors()
            .skip(1)
            .find(|dir| dir.join("web/index.html").is_file())
            .map(Path::to_path_buf)
    });
    if let Some(dir) = found {
        let _ = std::env::set_current_dir(dir);
    } else {
        eprintln!("Não achei a pasta web/. Deixe o executável dentro da pasta do projeto.");
    }
}

async fn shutdown_signal() {
    let _ = tokio::signal::ctrl_c().await;
    println!("\nEncerrando DeixaJogar...");
}
