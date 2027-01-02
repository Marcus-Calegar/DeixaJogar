use crate::capture::VideoPipeline;
use crate::gamepad::{GamepadMessage, Rumble, SequenceGate};
use crate::state::{AppState, ConnectionEnd, HostEvent};
use axum::extract::ws::{Message, WebSocket};
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use std::net::IpAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{broadcast, mpsc, Mutex};
use tracing::{debug, info, warn};
use webrtc::api::interceptor_registry::register_default_interceptors;
use webrtc::api::media_engine::{MediaEngine, MIME_TYPE_H264, MIME_TYPE_OPUS};
use webrtc::api::setting_engine::SettingEngine;
use webrtc::api::{APIBuilder, API};
use webrtc::data_channel::data_channel_message::DataChannelMessage;
use webrtc::data_channel::RTCDataChannel;
use webrtc::ice::network_type::NetworkType;
use webrtc::ice_transport::ice_candidate::RTCIceCandidateInit;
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

pub fn sanitize_ice_candidate_init(mut init: RTCIceCandidateInit) -> RTCIceCandidateInit {
    if init.sdp_mid.as_deref() == Some("") {
        init.sdp_mid = None;
    }
    if init.sdp_mline_index.is_none() {
        init.sdp_mline_index = Some(0);
    }
    init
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
    setting_engine.set_network_types(vec![NetworkType::Udp4]);
    setting_engine.set_ip_filter(Box::new(is_usable_ice_ipv4));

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
        sdp_fmtp_line: "minptime=10;stereo=1;sprop-stereo=1".to_owned(),
        rtcp_feedback: vec![],
    }
}

/// O som vai em outro `stream` de propósito: no mesmo, o navegador atrasaria o vídeo para
/// sincronizar os dois.
pub fn create_audio_track() -> Arc<TrackLocalStaticRTP> {
    Arc::new(TrackLocalStaticRTP::new(
        opus_capability(),
        "audio".to_owned(),
        "deixajogar-som".to_owned(),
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

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ClientSignal {
    Offer { sdp: String },
    Candidate { candidate: RTCIceCandidateInit },
    Ping { ts: f64 },
    Leave,
}

#[derive(Debug, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ServerSignal {
    Answer { sdp: String },
    Candidate { candidate: RTCIceCandidateInit },
    Pong { ts: f64 },
    EncoderInfo { encoder: String },
    SessionEnded { reason: String },
    Replaced,
    Seat { controller: usize },
    Paused { paused: bool },
    Error { message: String },
}

pub async fn handle_signal_ws(socket: WebSocket, state: Arc<AppState>, session_token: String) {
    let (mut ws_sender, mut ws_receiver) = socket.split();
    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<ServerSignal>();

    let mut writer_task = tokio::spawn(async move {
        while let Some(msg) = out_rx.recv().await {
            if let Ok(json) = serde_json::to_string(&msg) {
                if ws_sender.send(Message::Text(json.into())).await.is_err() {
                    break;
                }
            }
        }
    });

    let api = match build_webrtc_api() {
        Ok(api) => api,
        Err(message) => {
            let _ = out_tx.send(ServerSignal::Error { message });
            drop(out_tx);
            let _ = writer_task.await;
            return;
        }
    };

    let pc = match api.new_peer_connection(RTCConfiguration::default()).await {
        Ok(pc) => Arc::new(pc),
        Err(e) => {
            let _ = out_tx.send(ServerSignal::Error {
                message: format!("Falha ao criar PeerConnection: {e}"),
            });
            drop(out_tx);
            let _ = writer_task.await;
            return;
        }
    };

    // Vira a conexão corrente da sessão (permite Kill Switch imediato e troca de conexão)
    let Some((conn_id, slot, mut end_rx)) = state.attach_connection(&session_token, &pc).await else {
        let _ = out_tx.send(ServerSignal::SessionEnded {
            reason: "Sessão inválida ou encerrada.".to_string(),
        });
        let _ = pc.close().await;
        drop(out_tx);
        let _ = writer_task.await;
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
            drop(out_tx);
            let _ = writer_task.await;
            return;
        }
    };

    // Task obrigatória para drenar pacotes RTCP (evita travamentos/timeouts)
    tokio::spawn(async move {
        let mut rtcp_buf = vec![0u8; 1500];
        while let Ok((_, _)) = rtp_sender.read(&mut rtcp_buf).await {}
    });

    let audio_track = create_audio_track();
    match pc
        .add_track(Arc::clone(&audio_track) as Arc<dyn TrackLocal + Send + Sync>)
        .await
    {
        Ok(sender) => {
            tokio::spawn(async move {
                let mut buf = vec![0u8; 1500];
                while sender.read(&mut buf).await.is_ok() {}
            });
            state.audio.add_track(Arc::clone(&audio_track)).await;
        }
        // Sem som ainda dá para jogar
        Err(e) => warn!("Convidado sem som: {e}"),
    }

    let _ = out_tx.send(ServerSignal::Seat { controller: slot + 2 });
    let mut media_rx = state.media.subscribe();
    let mut told_paused = media_rx.borrow_and_update().paused;
    let _ = out_tx.send(ServerSignal::Paused { paused: told_paused });

    // Inicia ou reutiliza pipeline FFmpeg e conecta o track
    let encoder_name = {
        let mut cap_guard = state.capture.lock().await;
        if cap_guard.is_none() {
            match VideoPipeline::start(state.capture_settings()).await
            {
                Ok(p) => {
                    *cap_guard = Some(p);
                }
                Err(err) => {
                    warn!("Pipeline de vídeo não pôde iniciar: {err}");
                    let _ = out_tx.send(ServerSignal::Error { message: err });
                }
            }
        }
        if let Some(pipeline) = cap_guard.as_ref() {
            pipeline.add_track(Arc::clone(&video_track)).await;
            Some(pipeline.encoder_name().to_string())
        } else {
            None
        }
    };

    if let Some(encoder) = encoder_name {
        let _ = out_tx.send(ServerSignal::EncoderInfo { encoder });
    }

    // Trickle ICE do servidor para o navegador (sanitizando sdpMid vazio)
    let out_ice = out_tx.clone();
    pc.on_ice_candidate(Box::new(move |candidate| {
        let out_ice = out_ice.clone();
        Box::pin(async move {
            if let Some(c) = candidate {
                if let Ok(init) = c.to_json() {
                    let sanitized = sanitize_ice_candidate_init(init);
                    debug!("Enviando ICE candidate: {}", sanitized.candidate);
                    let _ = out_ice.send(ServerSignal::Candidate {
                        candidate: sanitized,
                    });
                }
            }
        })
    }));

    // DataChannel do controle virtual ("gamepad")
    let state_dc = Arc::clone(&state);
    pc.on_data_channel(Box::new(move |dc: Arc<RTCDataChannel>| {
        let label = dc.label().to_owned();
        let state_inner = Arc::clone(&state_dc);
        Box::pin(async move {
            if label != "gamepad" {
                debug!("DataChannel ignorado: {label}");
                return;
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
                        state_msg.gamepad.update(slot, packet.clone());
                        // Telemetria throttled (~30 Hz) para o dashboard do host
                        let mut last = last_emit.lock().await;
                        if last.elapsed() >= Duration::from_millis(33) {
                            *last = Instant::now();
                            let _ = state_msg.host_tx.send(HostEvent::GamepadState {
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
                }
                RTCPeerConnectionState::Failed | RTCPeerConnectionState::Closed => {
                    let _ = done_tx_pc
                        .try_send(format!("Conexão WebRTC encerrada ({s})"));
                }
                _ => {}
            }
        })
    }));

    // Fila de ICE candidates que chegarem antes do set_remote_description
    let mut pending_candidates: Vec<RTCIceCandidateInit> = Vec::new();
    let mut remote_desc_set = false;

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
            Ok(()) = media_rx.changed() => {
                let paused = media_rx.borrow_and_update().paused;
                if paused != told_paused {
                    told_paused = paused;
                    let _ = out_tx.send(ServerSignal::Paused { paused });
                }
            }
            maybe_msg = ws_receiver.next() => {
                let Some(Ok(msg)) = maybe_msg else {
                    break;
                };
                let text = match msg {
                    Message::Text(t) => t.to_string(),
                    Message::Close(_) => break,
                    Message::Ping(_) | Message::Pong(_) | Message::Binary(_) => continue,
                };

                let signal: ClientSignal = match serde_json::from_str(&text) {
                    Ok(s) => s,
                    Err(e) => {
                        debug!("Mensagem de sinalização inválida: {e}");
                        continue;
                    }
                };

                match signal {
                    ClientSignal::Ping { ts } => {
                        let _ = out_tx.send(ServerSignal::Pong { ts });
                    }
                    ClientSignal::Leave => {
                        state.leave_session(conn_id).await;
                    }
                    ClientSignal::Offer { sdp } => {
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
                        remote_desc_set = true;

                        for cand in pending_candidates.drain(..) {
                            let cand = sanitize_ice_candidate_init(cand);
                            if let Err(e) = pc.add_ice_candidate(cand).await {
                                warn!("Erro ao aplicar ICE candidate enfileirado: {e}");
                            }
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
                    ClientSignal::Candidate { candidate } => {
                        let candidate = sanitize_ice_candidate_init(candidate);
                        if remote_desc_set {
                            if let Err(e) = pc.add_ice_candidate(candidate).await {
                                warn!("Erro ao adicionar ICE candidate: {e}");
                            }
                        } else {
                            pending_candidates.push(candidate);
                        }
                    }
                }
            }
        }
    }

    // Limpeza ao encerrar WebSocket / sessão
    state.audio.remove_track(&audio_track).await;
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

    // Callbacks do PeerConnection ainda seguram cópias de `out_tx`: não espere por elas para sempre
    drop(out_tx);
    if tokio::time::timeout(Duration::from_millis(500), &mut writer_task)
        .await
        .is_err()
    {
        writer_task.abort();
    }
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
    fn test_sanitize_ice_candidate_replaces_empty_sdp_mid() {
        let raw = RTCIceCandidateInit {
            candidate: "candidate:1 1 UDP 2130706431 100.64.0.10 50000 typ host".to_string(),
            sdp_mid: Some("".to_string()),
            sdp_mline_index: None,
            username_fragment: None,
        };
        let sanitized = sanitize_ice_candidate_init(raw);
        assert_eq!(sanitized.sdp_mid, None);
        assert_eq!(sanitized.sdp_mline_index, Some(0));

        let with_mid = RTCIceCandidateInit {
            candidate: "candidate:2 1 UDP 2130706431 192.168.1.10 50001 typ host".to_string(),
            sdp_mid: Some("0".to_string()),
            sdp_mline_index: Some(0),
            username_fragment: None,
        };
        let kept = sanitize_ice_candidate_init(with_mid);
        assert_eq!(kept.sdp_mid, Some("0".to_string()));
        assert_eq!(kept.sdp_mline_index, Some(0));
    }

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
                assert!(ip.is_ipv4(), "Esperado apenas IPv4, recebeu: {line}");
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
