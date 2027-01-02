use crate::audio;
use crate::capture::Health;
use crate::input;
use crate::gamepad::{GamepadMessage, Rumble, SequenceGate};
use crate::state::{AppState, ConnectionEnd, UiEvent};
use serde::Serialize;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{broadcast, mpsc, watch, Mutex};
use tracing::{debug, info, warn};
use webrtc::api::interceptor_registry::register_default_interceptors;
use webrtc::api::media_engine::{MediaEngine, MIME_TYPE_H264, MIME_TYPE_OPUS};
use webrtc::api::setting_engine::SettingEngine;
use webrtc::api::{APIBuilder, API};
use webrtc::data_channel::data_channel_message::DataChannelMessage;
use webrtc::data_channel::RTCDataChannel;
use webrtc::ice::network_type::NetworkType;
use webrtc::ice_transport::ice_server::RTCIceServer;
use webrtc::interceptor::registry::Registry;
use webrtc::peer_connection::configuration::RTCConfiguration;
use webrtc::peer_connection::peer_connection_state::RTCPeerConnectionState;
use webrtc::peer_connection::sdp::session_description::RTCSessionDescription;
use webrtc::rtp_transceiver::rtp_codec::{
    RTCRtpCodecCapability, RTCRtpCodecParameters, RTCRtpHeaderExtensionCapability, RTPCodecType,
};
use webrtc::rtp_transceiver::RTCPFeedback;
use webrtc::track::track_local::track_local_static_rtp::TrackLocalStaticRTP;
use webrtc::track::track_local::TrackLocal;

/// Extensão que controla quanto o navegador segura cada quadro antes de exibir.
const PLAYOUT_DELAY_URI: &str = "http://www.webrtc.org/experiments/rtp-hdrext/playout-delay";

const H264_PROFILES: &[(&str, u8)] = &[
    (
        "level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=42e01f",
        96,
    ),
    (
        "level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=42001f",
        102,
    ),
    (
        "level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=42e02a",
        104,
    ),
    (
        "level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=64001f",
        114,
    ),
    (
        "level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=64002a",
        120,
    ),
    (
        "level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=640032",
        123,
    ),
];

pub fn is_usable_ice_ipv4(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            !v4.is_loopback() && !v4.is_link_local() && !v4.is_unspecified() && !v4.is_multicast()
        }
        IpAddr::V6(_) => false,
    }
}

/// IPv6 público entra: muitas operadoras dividem o IPv4 entre clientes, e por ele a ligação direta
/// nem sempre fecha. Endereços locais e temporários de túnel ficam de fora.
pub fn is_usable_ice_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(_) => is_usable_ice_ipv4(ip),
        IpAddr::V6(v6) => (v6.segments()[0] & 0xE000) == 0x2000,
    }
}

fn ice_config(stun: &[String]) -> RTCConfiguration {
    RTCConfiguration {
        ice_servers: stun
            .iter()
            .map(|url| RTCIceServer {
                urls: vec![url.clone()],
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    }
}

pub fn build_webrtc_api() -> Result<API, String> {
    let mut media_engine = MediaEngine::default();
    let video_rtcp_feedback = vec![
        RTCPFeedback {
            typ: "goog-remb".to_owned(),
            parameter: "".to_owned(),
        },
        RTCPFeedback {
            typ: "ccm".to_owned(),
            parameter: "fir".to_owned(),
        },
        RTCPFeedback {
            typ: "nack".to_owned(),
            parameter: "".to_owned(),
        },
        RTCPFeedback {
            typ: "nack".to_owned(),
            parameter: "pli".to_owned(),
        },
    ];

    for &(fmtp, pt) in H264_PROFILES {
        media_engine
            .register_codec(
                RTCRtpCodecParameters {
                    capability: RTCRtpCodecCapability {
                        mime_type: MIME_TYPE_H264.to_owned(),
                        clock_rate: 90000,
                        channels: 0,
                        sdp_fmtp_line: fmtp.to_owned(),
                        rtcp_feedback: video_rtcp_feedback.clone(),
                    },
                    payload_type: pt,
                    ..Default::default()
                },
                RTPCodecType::Video,
            )
            .map_err(|e| format!("Falha ao registrar codec H.264 ({fmtp}): {e}"))?;
    }

    media_engine
        .register_codec(
            RTCRtpCodecParameters {
                capability: opus_capability(),
                payload_type: 111,
                ..Default::default()
            },
            RTPCodecType::Audio,
        )
        .map_err(|e| format!("Falha ao registrar Opus: {e}"))?;

    media_engine
        .register_header_extension(
            RTCRtpHeaderExtensionCapability {
                uri: PLAYOUT_DELAY_URI.to_owned(),
            },
            RTPCodecType::Video,
            None,
        )
        .map_err(|e| format!("Falha ao registrar playout-delay: {e}"))?;

    let mut setting_engine = SettingEngine::default();
    setting_engine.set_network_types(vec![NetworkType::Udp4, NetworkType::Udp6]);
    setting_engine.set_ip_filter(Box::new(is_usable_ice_ip));

    let mut registry = Registry::new();
    registry = register_default_interceptors(registry, &mut media_engine)
        .map_err(|e| format!("Falha ao registrar interceptors WebRTC: {e}"))?;

    Ok(APIBuilder::new()
        .with_media_engine(media_engine)
        .with_interceptor_registry(registry)
        .with_setting_engine(setting_engine)
        .build())
}

fn opus_capability() -> RTCRtpCodecCapability {
    RTCRtpCodecCapability {
        mime_type: MIME_TYPE_OPUS.to_owned(),
        clock_rate: 48000,
        channels: 2,
        sdp_fmtp_line: "minptime=10;stereo=1;sprop-stereo=1;maxaveragebitrate=510000".to_owned(),
        rtcp_feedback: vec![],
    }
}

/// O som vai em outro `stream` de propósito: no mesmo, o navegador atrasaria o vídeo para
/// sincronizar os dois.
pub fn create_audio_track(slot: usize) -> Arc<TrackLocalStaticRTP> {
    Arc::new(TrackLocalStaticRTP::new(
        opus_capability(),
        format!("som{slot}"),
        format!("deixajogar-som{slot}"),
    ))
}

pub fn create_video_track() -> Arc<TrackLocalStaticRTP> {
    Arc::new(TrackLocalStaticRTP::new(
        RTCRtpCodecCapability {
            mime_type: MIME_TYPE_H264.to_owned(),
            clock_rate: 90000,
            channels: 0,
            sdp_fmtp_line: "".to_owned(),
            rtcp_feedback: vec![],
        },
        "video".to_owned(),
        "deixajogar-stream".to_owned(),
    ))
}

#[derive(Debug)]
pub enum ClientSignal {
    Offer { sdp: String },
}

#[derive(Debug, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerSignal {
    Answer { sdp: String },
    EncoderInfo { encoder: String },
    /// Programas que dá para ouvir, pela faixa de som de cada um.
    Sounds { list: Vec<(usize, String)> },
    /// `down`: a captura caiu e está voltando. `steady`: parar de chegar imagem é defeito.
    Capture { down: bool, steady: bool, minimized: bool },
    /// Teclado e mouse liberados pelo dono do PC.
    Input { on: bool },
    SessionEnded { reason: String },
    Replaced,
    Seat { controller: usize },
    Paused { paused: bool },
    Error { message: String },
}

/// Uma conexão de um amigo, do convite até cair. Os recados vão e vêm pela sala (`room.rs`);
/// `signals` fechado significa que a sala acabou.
pub async fn run_peer(
    state: Arc<AppState>,
    session_token: String,
    out_tx: mpsc::UnboundedSender<ServerSignal>,
    mut signals: mpsc::UnboundedReceiver<ClientSignal>,
) {
    let api = match build_webrtc_api() {
        Ok(api) => api,
        Err(message) => {
            let _ = out_tx.send(ServerSignal::Error { message });
            return;
        }
    };

    let pc = match api.new_peer_connection(ice_config(&state.config.stun)).await {
        Ok(pc) => Arc::new(pc),
        Err(e) => {
            let _ = out_tx.send(ServerSignal::Error {
                message: format!("Falha ao criar PeerConnection: {e}"),
            });
            return;
        }
    };

    // Vira a conexão corrente da sessão (permite Kill Switch imediato e troca de conexão)
    let Some((conn_id, slot, mut end_rx)) = state.attach_connection(&session_token, &pc).await else {
        let _ = out_tx.send(ServerSignal::SessionEnded {
            reason: "Sessão inválida ou encerrada.".to_string(),
        });
        let _ = pc.close().await;
        return;
    };

    // Track de vídeo H.264 compatível com qualquer perfil negociado pelo navegador
    let video_track = create_video_track();

    let rtp_sender = match pc
        .add_track(Arc::clone(&video_track) as Arc<dyn TrackLocal + Send + Sync>)
        .await
    {
        Ok(sender) => sender,
        Err(e) => {
            let _ = out_tx.send(ServerSignal::Error {
                message: format!("Falha ao adicionar track de vídeo: {e}"),
            });
            let _ = pc.close().await;
            state.detach_connection(conn_id).await;
            return;
        }
    };

    // Task obrigatória para drenar pacotes RTCP (evita travamentos/timeouts)
    tokio::spawn(async move {
        let mut rtcp_buf = vec![0u8; 1500];
        while let Ok((_, _)) = rtp_sender.read(&mut rtcp_buf).await {}
    });

    let audio_tracks: Vec<_> = (0..audio::SLOTS).map(create_audio_track).collect();
    for track in &audio_tracks {
        match pc
            .add_track(Arc::clone(track) as Arc<dyn TrackLocal + Send + Sync>)
            .await
        {
            Ok(sender) => {
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 1500];
                    while sender.read(&mut buf).await.is_ok() {}
                });
            }
            // Sem som ainda dá para jogar
            Err(e) => warn!("Amigo sem uma das faixas de som: {e}"),
        }
    }
    state.audio.add_listener(&audio_tracks).await;
    state.refresh_sounds().await;
    let mut sounds_rx = state.audio.apps.subscribe();
    let mut told_sounds = audio::audible(&sounds_rx.borrow_and_update());
    let _ = out_tx.send(ServerSignal::Sounds { list: told_sounds.clone() });

    let _ = out_tx.send(ServerSignal::Seat { controller: slot + 2 });
    let _ = out_tx.send(ServerSignal::Input { on: state.can_type(slot) });
    let mut media_rx = state.media.subscribe();
    let mut told_paused = media_rx.borrow_and_update().paused;
    let _ = out_tx.send(ServerSignal::Paused { paused: told_paused });

    // Inicia ou reutiliza pipeline FFmpeg e conecta o track
    let mut health_rx = None;
    let encoder_name = match state.ensure_capture().await {
        Ok(()) => match state.capture.lock().await.as_ref() {
            Some(pipeline) => {
                pipeline.add_track(Arc::clone(&video_track)).await;
                health_rx = Some(pipeline.health());
                Some(pipeline.encoder().label().to_string())
            }
            None => None,
        },
        Err(message) => {
            warn!("Vídeo não pôde iniciar: {message}");
            let _ = out_tx.send(ServerSignal::Error { message });
            None
        }
    };

    if let Some(encoder) = encoder_name {
        let _ = out_tx.send(ServerSignal::EncoderInfo { encoder });
    }
    if let Some(rx) = health_rx.as_mut() {
        let h = *rx.borrow_and_update();
        let _ = out_tx.send(ServerSignal::Capture { down: h.down, steady: h.steady, minimized: h.minimized });
    }

    // DataChannel do controle virtual ("gamepad")
    let state_dc = Arc::clone(&state);
    pc.on_data_channel(Box::new(move |dc: Arc<RTCDataChannel>| {
        let label = dc.label().to_owned();
        let state_inner = Arc::clone(&state_dc);
        Box::pin(async move {
            match label.as_str() {
                "gamepad" => {}
                "input" | "mouse" => return serve_input(state_inner, dc, conn_id, slot),
                "report" => return serve_reports(state_inner, dc, conn_id, slot),
                _ => return debug!("DataChannel ignorado: {label}"),
            }
            info!("DataChannel 'gamepad' conectado!");

            tokio::spawn(forward_rumble(
                Arc::clone(&dc),
                state_inner.gamepad.subscribe_rumble(),
                slot,
            ));

            let gate = Arc::new(std::sync::Mutex::new(SequenceGate::default()));
            let last_emit = Arc::new(Mutex::new(Instant::now() - Duration::from_secs(1)));
            dc.on_message(Box::new(move |msg: DataChannelMessage| {
                let state_msg = Arc::clone(&state_inner);
                let last_emit = Arc::clone(&last_emit);
                let gate = Arc::clone(&gate);
                Box::pin(async move {
                    // Conexão substituída ou encerrada perde o controle na hora
                    if !state_msg.is_current_connection(conn_id) || state_msg.media.borrow().paused {
                        return;
                    }
                    if let Ok(GamepadMessage { seq, packet }) = serde_json::from_slice(&msg.data) {
                        if !gate.lock().unwrap().accept(seq) {
                            return;
                        }
                        state_msg.input.alive(slot);
                        state_msg.gamepad.update(slot, packet.clone());
                        // Telemetria throttled (~30 Hz) para o dashboard do host
                        let mut last = last_emit.lock().await;
                        if last.elapsed() >= Duration::from_millis(33) {
                            *last = Instant::now();
                            let _ = state_msg.ui.send(UiEvent::Gamepad {
                                controller: slot + 2,
                                packet,
                            });
                        }
                    }
                })
            }));
        })
    }));

    // Monitoramento de estado da conexão WebRTC
    let state_conn = Arc::clone(&state);
    let (done_tx_pc, mut done_rx) = mpsc::channel::<String>(1);
    pc.on_peer_connection_state_change(Box::new(move |s: RTCPeerConnectionState| {
        let state_conn = Arc::clone(&state_conn);
        let done_tx_pc = done_tx_pc.clone();
        Box::pin(async move {
            info!("Estado WebRTC: {s}");
            match s {
                RTCPeerConnectionState::Connected => {
                    state_conn.mark_connected(conn_id).await;
                    if let Some(pipeline) = state_conn.capture.lock().await.as_ref() {
                        pipeline.refresh_if_still().await;
                    }
                }
                RTCPeerConnectionState::Failed | RTCPeerConnectionState::Closed => {
                    let _ = done_tx_pc
                        .try_send(format!("Conexão WebRTC encerrada ({s})"));
                }
                _ => {}
            }
        })
    }));

    loop {
        tokio::select! {
            end = &mut end_rx => {
                let _ = out_tx.send(match end {
                    Ok(ConnectionEnd::Replaced) => ServerSignal::Replaced,
                    Ok(ConnectionEnd::SessionEnded(reason)) => ServerSignal::SessionEnded { reason },
                    Err(_) => ServerSignal::SessionEnded { reason: "Sessão encerrada.".to_string() },
                });
                break;
            }
            _ = done_rx.recv() => {
                break;
            }
            Ok(()) = sounds_rx.changed() => {
                let now = audio::audible(&sounds_rx.borrow_and_update());
                if now != told_sounds {
                    told_sounds = now.clone();
                    let _ = out_tx.send(ServerSignal::Sounds { list: now });
                }
            }
            Some(h) = next_health(&mut health_rx) => {
                let _ = out_tx.send(ServerSignal::Capture { down: h.down, steady: h.steady, minimized: h.minimized });
            }
            Ok(()) = media_rx.changed() => {
                let paused = media_rx.borrow_and_update().paused;
                if paused != told_paused {
                    told_paused = paused;
                    let _ = out_tx.send(ServerSignal::Paused { paused });
                }
            }
            signal = signals.recv() => {
                match signal {
                    None => break,
                    Some(ClientSignal::Offer { sdp }) => {
                        let offer = match RTCSessionDescription::offer(sdp) {
                            Ok(o) => o,
                            Err(e) => {
                                let _ = out_tx.send(ServerSignal::Error {
                                    message: format!("SDP Offer inválido: {e}"),
                                });
                                continue;
                            }
                        };
                        if let Err(e) = pc.set_remote_description(offer).await {
                            let _ = out_tx.send(ServerSignal::Error {
                                message: format!("Erro ao aplicar SDP Offer: {e}"),
                            });
                            continue;
                        }
                        match pc.create_answer(None).await {
                            Ok(answer) => {
                                let mut gather_complete = pc.gathering_complete_promise().await;
                                if let Err(e) = pc.set_local_description(answer).await {
                                    let _ = out_tx.send(ServerSignal::Error {
                                        message: format!("Erro ao aplicar SDP Answer: {e}"),
                                    });
                                    continue;
                                }
                                let _ = tokio::time::timeout(
                                    Duration::from_secs(3),
                                    gather_complete.recv(),
                                )
                                .await;

                                let final_sdp = pc
                                    .local_description()
                                    .await
                                    .map(|d| d.sdp)
                                    .unwrap_or_default();
                                let cand_count = final_sdp
                                    .lines()
                                    .filter(|l| l.starts_with("a=candidate:"))
                                    .count();
                                let codec_line = final_sdp
                                    .lines()
                                    .find(|l| l.contains("H264/90000"))
                                    .unwrap_or("desconhecido");
                                let fmtp_line = final_sdp
                                    .lines()
                                    .find(|l| l.starts_with("a=fmtp:"))
                                    .unwrap_or("");
                                info!(
                                    "Enviando SDP Answer com {cand_count} candidate(s) IPv4 | {codec_line} | {fmtp_line}"
                                );
                                let _ = out_tx.send(ServerSignal::Answer { sdp: final_sdp });
                            }
                            Err(e) => {
                                let _ = out_tx.send(ServerSignal::Error {
                                    message: format!("Erro ao criar SDP Answer: {e}"),
                                });
                            }
                        }
                    }
                }
            }
        }
    }

    // Limpeza ao encerrar WebSocket / sessão
    state.audio.remove_listener(&audio_tracks).await;
    state.refresh_sounds().await;
    {
        let mut cap_guard = state.capture.lock().await;
        if let Some(pipeline) = cap_guard.as_ref() {
            pipeline.remove_track(&video_track).await;
            if pipeline.track_count().await == 0 {
                if let Some(p) = cap_guard.take() {
                    p.stop().await;
                }
            }
        }
    }

    let _ = pc.close().await;

    // Só tem efeito se esta ainda for a conexão corrente: solta os botões e abre o prazo de retorno
    state.detach_connection(conn_id).await;

}

/// Teclado e mouse. "input" chega sempre e em ordem (teclas e cliques); "mouse" é o movimento, que
/// prefere ser rápido a ser completo.
fn serve_input(state: Arc<AppState>, dc: Arc<RTCDataChannel>, conn_id: u64, slot: usize) {
    if dc.label() == "input" {
        let (state, dc) = (Arc::clone(&state), Arc::clone(&dc));
        tokio::spawn(async move {
            let mut told = None;
            while state.is_current_connection(conn_id) {
                tokio::time::sleep(Duration::from_millis(100)).await;
                if !state.can_type(slot) {
                    told = None;
                    continue;
                }
                let visible = input::cursor_visible();
                if told != Some(visible) && dc.send_text(format!(r#"{{"cursor":{visible}}}"#)).await.is_ok() {
                    told = Some(visible);
                }
            }
        });
    }
    dc.on_message(Box::new(move |msg: DataChannelMessage| {
        let state = Arc::clone(&state);
        Box::pin(async move {
            // Conferido a cada evento: tirar a permissão vale no mesmo instante
            if !state.is_current_connection(conn_id) || !state.can_type(slot) || state.media.borrow().paused {
                return;
            }
            match serde_json::from_slice::<input::Event>(&msg.data) {
                Ok(event) => state.input.send(slot, event),
                Err(e) => debug!("Entrada ignorada: {e}"),
            }
        })
    }));
}

/// O navegador do amigo conta, a cada segundo, como a imagem está chegando.
fn serve_reports(state: Arc<AppState>, dc: Arc<RTCDataChannel>, conn_id: u64, slot: usize) {
    dc.on_message(Box::new(move |msg: DataChannelMessage| {
        let state = Arc::clone(&state);
        Box::pin(async move {
            if let Ok(report) = serde_json::from_slice(&msg.data) {
                if state.is_current_connection(conn_id) {
                    state.network_report(slot, report).await;
                }
            }
        })
    }));
}

async fn next_health(rx: &mut Option<watch::Receiver<Health>>) -> Option<Health> {
    if let Some(r) = rx {
        if r.changed().await.is_ok() {
            return Some(*r.borrow_and_update());
        }
    }
    // Captura encerrada ou nunca iniciada: nada mais a avisar
    std::future::pending().await
}

/// Leva a vibração do jogo ao navegador do jogador certo. O canal pode perder pacotes, então o
/// estado é repetido enquanto vibra e algumas vezes depois de parar.
async fn forward_rumble(dc: Arc<RTCDataChannel>, mut rx: broadcast::Receiver<Rumble>, slot: usize) {
    let mut state = (0u8, 0u8);
    let mut repeats = 0u8;
    loop {
        let wait = tokio::time::sleep(Duration::from_millis(100));
        tokio::select! {
            event = rx.recv() => match event {
                Ok(r) if r.slot == slot => {
                    state = (r.strong, r.weak);
                    repeats = 3;
                }
                Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(_) => return,
            },
            _ = wait, if state != (0, 0) || repeats > 0 => repeats = repeats.saturating_sub(1),
        }
        let msg = format!(r#"{{"rumble":[{},{}]}}"#, state.0, state.1);
        if dc.send_text(msg).await.is_err() {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
    use webrtc::rtp_transceiver::rtp_transceiver_direction::RTCRtpTransceiverDirection;
    use webrtc::rtp_transceiver::RTCRtpTransceiverInit;

    #[test]
    fn test_is_usable_ice_ipv4_filters_invalid_and_ipv6() {
        // Válidos: Tailscale (RFC 6598), LAN (RFC 1918) e documentação (RFC 5737)
        assert!(is_usable_ice_ipv4(IpAddr::V4(Ipv4Addr::new(100, 64, 0, 10))));
        assert!(is_usable_ice_ipv4(IpAddr::V4(Ipv4Addr::new(192, 168, 1, 10))));
        assert!(is_usable_ice_ipv4(IpAddr::V4(Ipv4Addr::new(198, 51, 100, 10))));

        // Inválidos: loopback, link-local APIPA, unspecified, multicast e qualquer IPv6
        assert!(!is_usable_ice_ipv4(IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1))));
        assert!(!is_usable_ice_ipv4(IpAddr::V4(Ipv4Addr::new(169, 254, 14, 130))));
        assert!(!is_usable_ice_ipv4(IpAddr::V4(Ipv4Addr::new(0, 0, 0, 0))));
        assert!(!is_usable_ice_ipv4(IpAddr::V4(Ipv4Addr::new(224, 0, 0, 1))));
        assert!(!is_usable_ice_ipv4(IpAddr::V6(Ipv6Addr::LOCALHOST)));
        assert!(!is_usable_ice_ipv4(IpAddr::V6(
            "fe80::1".parse().unwrap()
        )));
        assert!(!is_usable_ice_ipv4(IpAddr::V6(
            "2804:2488::1".parse().unwrap()
        )));
    }

    /// No Windows, falhava: o pacote para a porta fechada derrubava a leitura seguinte.
    #[tokio::test]
    async fn a_closed_port_does_not_deafen_the_connection() {
        use tokio::net::UdpSocket;
        use webrtc::util::Conn;
        let closed = {
            let s = UdpSocket::bind("127.0.0.1:0").await.unwrap();
            s.local_addr().unwrap()
        };
        let ours = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let friend = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        for _ in 0..3 {
            let _ = UdpSocket::send_to(&ours, b"alguem ai?", closed).await;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        friend.send_to(b"oi", ours.local_addr().unwrap()).await.unwrap();
        let mut buf = [0u8; 16];
        let (n, _) = tokio::time::timeout(Duration::from_secs(2), Conn::recv_from(&ours, &mut buf))
            .await
            .expect("ficou surdo")
            .expect("leitura falhou");
        assert_eq!(&buf[..n], b"oi");
    }

    #[test]
    fn public_ipv6_is_used_but_local_is_not() {
        let ok = |s: &str| is_usable_ice_ip(s.parse().unwrap());
        assert!(ok("2001:db8::1") && ok("2804:14c::1") && ok("192.168.1.10"));
        assert!(!ok("fe80::1") && !ok("::1") && !ok("fd00::1") && !ok("127.0.0.1"));
    }

    async fn run_offer_answer_for_profile(fmtp: &str) {
        let mut client_me = MediaEngine::default();
        client_me
            .register_codec(
                RTCRtpCodecParameters {
                    capability: RTCRtpCodecCapability {
                        mime_type: MIME_TYPE_H264.to_owned(),
                        clock_rate: 90000,
                        channels: 0,
                        sdp_fmtp_line: fmtp.to_owned(),
                        rtcp_feedback: vec![],
                    },
                    payload_type: 102,
                    ..Default::default()
                },
                RTPCodecType::Video,
            )
            .expect("client codec");
        let client_api = APIBuilder::new().with_media_engine(client_me).build();
        let client_pc = client_api
            .new_peer_connection(RTCConfiguration::default())
            .await
            .expect("client pc");
        client_pc
            .add_transceiver_from_kind(
                RTPCodecType::Video,
                Some(RTCRtpTransceiverInit {
                    direction: RTCRtpTransceiverDirection::Recvonly,
                    send_encodings: vec![],
                }),
            )
            .await
            .expect("transceiver");
        let _dc = client_pc
            .create_data_channel("gamepad", None)
            .await
            .expect("dc");
        let offer = client_pc.create_offer(None).await.expect("offer");
        client_pc
            .set_local_description(offer.clone())
            .await
            .expect("set local offer");

        let server_api = build_webrtc_api().expect("server api");
        let server_pc = server_api
            .new_peer_connection(RTCConfiguration::default())
            .await
            .expect("server pc");
        let track = create_video_track();
        server_pc
            .add_track(Arc::clone(&track) as Arc<dyn TrackLocal + Send + Sync>)
            .await
            .expect("add_track should succeed");

        server_pc
            .set_remote_description(offer)
            .await
            .expect("server set remote offer");
        let mut gather_complete = server_pc.gathering_complete_promise().await;
        let answer = server_pc.create_answer(None).await.expect("create answer");
        server_pc
            .set_local_description(answer)
            .await
            .expect("set local answer");
        let _ = tokio::time::timeout(Duration::from_secs(3), gather_complete.recv()).await;

        let local = server_pc
            .local_description()
            .await
            .expect("local desc after gather");
        let sdp = local.sdp.clone();

        assert!(sdp.contains("H264/90000"), "SDP sem H264/90000 para {fmtp}");
        assert!(
            sdp.contains("m=video ") && !sdp.contains("m=video 0 "),
            "m=video rejeitado para {fmtp}:\n{sdp}"
        );

        let candidate_lines: Vec<&str> = sdp
            .lines()
            .filter(|l| l.starts_with("a=candidate:"))
            .collect();
        assert!(
            !candidate_lines.is_empty(),
            "Answer sem a=candidate IPv4 embutidos:\n{sdp}"
        );
        for line in &candidate_lines {
            assert!(!line.contains("169.254."), "Candidate APIPA inesperado: {line}");
            let parts: Vec<&str> = line.split_whitespace().collect();
            if parts.len() >= 5 {
                let ip: IpAddr = parts[4].parse().expect("IP válido no candidate");
                assert!(is_usable_ice_ip(ip), "Endereço que o amigo não alcança: {line}");
            }
        }

        // Garante que o cliente aceita a Answer do servidor
        client_pc
            .set_remote_description(local)
            .await
            .expect("client deve aceitar Answer do servidor");

        let _ = server_pc.close().await;
        let _ = client_pc.close().await;
    }

    #[tokio::test]
    async fn test_webrtc_answer_negotiates_h264_and_embeds_ipv4_candidates() {
        // Perfil típico do Android Chrome (42001f) e perfil Constrained Baseline (42e01f)
        run_offer_answer_for_profile("level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=42001f").await;
        run_offer_answer_for_profile("level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=42e01f").await;
    }
}
