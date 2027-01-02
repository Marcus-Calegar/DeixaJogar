//! DeixaJogar: um código e seu amigo joga no seu PC.
// Sem janela preta: quem aparece é a janela do app.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod api;
mod audio;
mod capture;
mod config;
mod gamepad;
mod input;
mod mqtt;
mod network;
mod room;
mod rtc;
mod security;
mod setup;
mod sources;
mod state;
mod window;

use crate::config::AppConfig;
use crate::gamepad::VirtualGamepadController;
use crate::state::AppState;
use std::net::SocketAddr;
use std::sync::Arc;
use tokio::net::TcpListener;
use tracing::info;
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() {
    let config = AppConfig::from_vars(|k| std::env::var(k).ok());
    start_log(&config);
    window::prepare_windows();
    window::tie_children_to_app();
    // O pós-quântico do aviso exigiria outra biblioteca em C; os recados já têm criptografia própria
    #[allow(deprecated)]
    rustls::crypto::ring::default_provider()
        .install_default()
        .expect("criptografia iniciada uma vez só");

    let listener = bind(config.port).await;
    let addr = listener.local_addr().expect("porta local");
    let gamepad = Arc::new(VirtualGamepadController::new());
    let state = Arc::new(AppState::new(gamepad, config));
    setup::detect(&state).await;
    state.watch_sounds();

    let app = api::build_router(Arc::clone(&state));
    let url = format!("http://{addr}/");
    println!("DeixaJogar em {url}");
    info!("Janela em {url}");
    let window = state.config.window.then(|| window::open(&url, &state.config.data_dir)).flatten();

    let server = axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>());
    tokio::select! {
        result = async { server.await } => result.expect("servidor local"),
        _ = tokio::signal::ctrl_c() => {}
        _ = window::wait_closed(&state, window), if state.config.window => {}
    }
    state.close_room().await;
}

/// Porta estável entre aberturas: o navegador guarda nome e configuração do controle por endereço.
async fn bind(fixed: Option<u16>) -> TcpListener {
    let ports = match fixed {
        Some(p) => p..p + 1,
        None => 7878..7890,
    };
    for port in ports.chain(fixed.is_none().then_some(0)) {
        if let Ok(l) = TcpListener::bind(("127.0.0.1", port)).await {
            return l;
        }
    }
    panic!("nenhuma porta local livre");
}

/// Sem janela preta, o registro vai para um arquivo que a pessoa pode mandar se algo der errado.
fn start_log(config: &AppConfig) {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| {
        EnvFilter::new("info,webrtc=warn,webrtc_ice=error,webrtc_dtls=warn,webrtc_mdns=error")
    });
    let log = tracing_subscriber::fmt().with_env_filter(filter);
    let path = config.data_dir.join("registro.txt");
    let file = std::fs::create_dir_all(&config.data_dir).and_then(|_| {
        // O da vez passada fica guardado: quem reabre o app depois de um problema não o apaga
        let _ = std::fs::rename(&path, config.data_dir.join("registro-anterior.txt"));
        std::fs::File::create(&path)
    });
    match file {
        Ok(f) if config.window => log.with_ansi(false).with_writer(std::sync::Mutex::new(f)).init(),
        _ => log.init(),
    }
    // Sem janela preta, uma quebra não deixaria rastro nenhum
    std::panic::set_hook(Box::new(|e| tracing::error!("Quebra interna: {e}")));
}
