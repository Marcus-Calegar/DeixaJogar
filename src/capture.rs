use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::net::UdpSocket;
use tokio::process::{Child, Command};
use tokio::sync::{Mutex, RwLock};
use tokio::task::JoinHandle;
use tracing::{error, info, warn};
use webrtc::track::track_local::track_local_static_rtp::TrackLocalStaticRTP;
use webrtc::track::track_local::TrackLocalWriter;

pub struct VideoPipeline {
    child: Arc<Mutex<Option<Child>>>,
    stopping: Arc<AtomicBool>,
    monitor_task: Mutex<Option<JoinHandle<()>>>,
    forward_task: Mutex<Option<JoinHandle<()>>>,
    tracks: Arc<RwLock<Vec<Arc<TrackLocalStaticRTP>>>>,
    encoder_name: String,
}

pub fn build_ffmpeg_args(port: u16, use_nvenc: bool, fps: u32, bitrate: &str) -> Vec<String> {
    let dest = format!("rtp://127.0.0.1:{port}?pkt_size=1200");
    let gop = (fps / 2).max(15).to_string();
    if use_nvenc {
        let input = format!("ddagrab=framerate={fps}:draw_mouse=1");
        [
            "-hide_banner",
            "-loglevel",
            "warning",
            "-f",
            "lavfi",
            "-i",
            &input,
            "-c:v",
            "h264_nvenc",
            "-preset",
            "p1",
            "-tune",
            "ull",
            "-profile:v",
            "baseline",
            "-rc",
            "cbr",
            "-b:v",
            bitrate,
            "-maxrate",
            bitrate,
            "-bufsize",
            "1500k",
            "-g",
            &gop,
            "-bf",
            "0",
            "-delay",
            "0",
            "-zerolatency",
            "1",
            "-f",
            "rtp",
            &dest,
        ]
        .into_iter()
        .map(String::from)
        .collect()
    } else {
        let input = format!("ddagrab=framerate={fps}:draw_mouse=1,hwdownload,format=bgra");
        [
            "-hide_banner",
            "-loglevel",
            "warning",
            "-f",
            "lavfi",
            "-i",
            &input,
            "-pix_fmt",
            "yuv420p",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-tune",
            "zerolatency",
            "-profile:v",
            "baseline",
            "-g",
            &gop,
            "-bf",
            "0",
            "-b:v",
            bitrate,
            "-f",
            "rtp",
            &dest,
        ]
        .into_iter()
        .map(String::from)
        .collect()
    }
}

impl VideoPipeline {
    pub async fn start(fps: u32, bitrate: String) -> Result<Self, String> {
        let socket = UdpSocket::bind("127.0.0.1:0")
            .await
            .map_err(|e| format!("Falha ao abrir socket UDP local: {e}"))?;
        let port = socket
            .local_addr()
            .map_err(|e| format!("Falha ao ler porta UDP: {e}"))?
            .port();

        let (initial_child, encoder_name) = match spawn_and_probe_ffmpeg(port, true, fps, &bitrate).await {
            Ok(c) => (c, "h264_nvenc".to_string()),
            Err(nvenc_err) => {
                warn!("NVENC falhou ({nvenc_err}), tentando fallback libx264...");
                let c = spawn_and_probe_ffmpeg(port, false, fps, &bitrate)
                    .await
                    .map_err(|cpu_err| {
                        format!("Falha ao iniciar FFmpeg (NVENC: {nvenc_err}; libx264: {cpu_err})")
                    })?;
                (c, "libx264".to_string())
            }
        };

        info!("Captura de vídeo iniciada (ddagrab + {encoder_name}) -> UDP 127.0.0.1:{port}");

        let child = Arc::new(Mutex::new(Some(initial_child)));
        let stopping = Arc::new(AtomicBool::new(false));
        let tracks: Arc<RwLock<Vec<Arc<TrackLocalStaticRTP>>>> =
            Arc::new(RwLock::new(Vec::new()));

        let tracks_forward = Arc::clone(&tracks);
        let forward_task = tokio::spawn(async move {
            let mut buf = vec![0u8; 2048];
            let mut logged_rx = false;
            let mut logged_tx = false;
            loop {
                match socket.recv(&mut buf).await {
                    Ok(n) if n > 0 => {
                        if !logged_rx {
                            info!("Primeiro pacote RTP recebido do FFmpeg ({n} bytes)");
                            logged_rx = true;
                        }
                        let list = tracks_forward.read().await;
                        if list.is_empty() {
                            continue;
                        }
                        let packet = &buf[..n];
                        for track in list.iter() {
                            match track.write(packet).await {
                                Ok(written) => {
                                    if !logged_tx && written > 0 {
                                        info!(
                                            "Primeiro pacote RTP enviado ao track WebRTC ({written} bytes)"
                                        );
                                        logged_tx = true;
                                    }
                                }
                                Err(err) => {
                                    let msg = err.to_string();
                                    if !msg.contains("closed") {
                                        tracing::debug!("Erro ao enviar pacote RTP: {msg}");
                                    }
                                }
                            }
                        }
                    }
                    Ok(_) => {}
                    Err(e) => {
                        error!("Erro no socket UDP RTP: {e}");
                        break;
                    }
                }
            }
        });

        // Monitora quedas do ddagrab (ex.: troca para tela cheia ao abrir Balatro) e reinicia
        let child_mon = Arc::clone(&child);
        let stop_mon = Arc::clone(&stopping);
        let tracks_mon = Arc::clone(&tracks);
        let prefer_nvenc = encoder_name == "h264_nvenc";
        let monitor_task = tokio::spawn(async move {
            let mut backoff_ms = 500u64;
            loop {
                tokio::time::sleep(Duration::from_millis(400)).await;
                if stop_mon.load(Ordering::SeqCst) {
                    break;
                }
                let exited = {
                    let mut guard = child_mon.lock().await;
                    if let Some(proc) = guard.as_mut() {
                        match proc.try_wait() {
                            Ok(Some(status)) => {
                                *guard = None;
                                Some(status)
                            }
                            Ok(None) => {
                                backoff_ms = 500;
                                None
                            }
                            Err(e) => {
                                warn!("Erro ao consultar processo FFmpeg: {e}");
                                *guard = None;
                                None
                            }
                        }
                    } else {
                        None
                    }
                };

                if let Some(status) = exited {
                    if stop_mon.load(Ordering::SeqCst) || tracks_mon.read().await.is_empty() {
                        break;
                    }
                    warn!(
                        "FFmpeg encerrou inesperadamente ({status}); reiniciando captura em {backoff_ms}ms (ex.: troca de tela cheia)..."
                    );
                    tokio::time::sleep(Duration::from_millis(backoff_ms)).await;
                    if stop_mon.load(Ordering::SeqCst) {
                        break;
                    }
                    let restarted = match spawn_and_probe_ffmpeg(port, prefer_nvenc, fps, &bitrate).await {
                        Ok(c) => Some((c, if prefer_nvenc { "h264_nvenc" } else { "libx264" })),
                        Err(err) if prefer_nvenc => {
                            warn!("Reinicio NVENC falhou ({err}), tentando libx264...");
                            spawn_and_probe_ffmpeg(port, false, fps, &bitrate)
                                .await
                                .ok()
                                .map(|c| (c, "libx264"))
                        }
                        Err(err) => {
                            warn!("Reinicio FFmpeg falhou: {err}");
                            None
                        }
                    };
                    if let Some((new_child, name)) = restarted {
                        info!("Captura FFmpeg reiniciada ({name}) -> UDP 127.0.0.1:{port}");
                        *child_mon.lock().await = Some(new_child);
                        backoff_ms = 500;
                    } else {
                        backoff_ms = (backoff_ms * 2).min(2000);
                    }
                }
            }
        });

        Ok(Self {
            child,
            stopping,
            monitor_task: Mutex::new(Some(monitor_task)),
            forward_task: Mutex::new(Some(forward_task)),
            tracks,
            encoder_name,
        })
    }

    pub fn encoder_name(&self) -> &str {
        &self.encoder_name
    }

    pub async fn add_track(&self, track: Arc<TrackLocalStaticRTP>) {
        self.tracks.write().await.push(track);
    }

    pub async fn remove_track(&self, track: &Arc<TrackLocalStaticRTP>) {
        let mut list = self.tracks.write().await;
        list.retain(|t| !Arc::ptr_eq(t, track));
    }

    pub async fn track_count(&self) -> usize {
        self.tracks.read().await.len()
    }

    pub async fn stop(&self) {
        self.stopping.store(true, Ordering::SeqCst);
        if let Some(task) = self.monitor_task.lock().await.take() {
            task.abort();
        }
        if let Some(task) = self.forward_task.lock().await.take() {
            task.abort();
        }
        if let Some(mut child) = self.child.lock().await.take() {
            let _ = child.kill().await;
            let _ = child.wait().await;
            info!("Captura FFmpeg ({}) encerrada.", self.encoder_name);
        }
        self.tracks.write().await.clear();
    }
}

async fn spawn_and_probe_ffmpeg(
    port: u16,
    use_nvenc: bool,
    fps: u32,
    bitrate: &str,
) -> Result<Child, String> {
    let args = build_ffmpeg_args(port, use_nvenc, fps, bitrate);
    let mut cmd = Command::new("ffmpeg");
    cmd.kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .args(args);

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Não foi possível executar ffmpeg: {e}"))?;

    if let Some(stderr) = child.stderr.take() {
        tokio::spawn(async move {
            let mut lines = BufReader::new(stderr).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if !line.trim().is_empty() {
                    warn!("ffmpeg: {line}");
                }
            }
        });
    }

    // Espera breve para detectar falha imediata (ex.: driver/encoder indisponível)
    tokio::time::sleep(Duration::from_millis(600)).await;
    match child.try_wait() {
        Ok(Some(status)) => Err(format!("ffmpeg encerrou prematuramente ({status})")),
        Ok(None) => Ok(child),
        Err(e) => Err(format!("Erro ao checar status do ffmpeg: {e}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_ffmpeg_nvenc_args_use_low_latency_and_fast_keyframes() {
        let args = build_ffmpeg_args(5004, true, 60, "6000k");
        assert!(args.iter().any(|a| a.contains("ddagrab=framerate=60")));
        assert!(args.contains(&"h264_nvenc".to_string()));
        assert!(args.contains(&"baseline".to_string()));
        assert!(args.contains(&"6000k".to_string()));
        let g_idx = args.iter().position(|a| a == "-g").expect("deve ter -g");
        assert_eq!(args.get(g_idx + 1).map(String::as_str), Some("30"));
        assert!(args.contains(&"rtp://127.0.0.1:5004?pkt_size=1200".to_string()));
        assert!(args.contains(&"-zerolatency".to_string()));
    }

    #[test]
    fn test_ffmpeg_x264_fallback_args() {
        let args = build_ffmpeg_args(5005, false, 30, "4000k");
        assert!(args.iter().any(|a| a.contains("ddagrab=framerate=30")));
        assert!(args.contains(&"libx264".to_string()));
        assert!(args.contains(&"yuv420p".to_string()));
        assert!(args.contains(&"4000k".to_string()));
        let g_idx = args.iter().position(|a| a == "-g").expect("deve ter -g");
        assert_eq!(args.get(g_idx + 1).map(String::as_str), Some("15"));
        assert!(args.contains(&"rtp://127.0.0.1:5005?pkt_size=1200".to_string()));
    }
}
