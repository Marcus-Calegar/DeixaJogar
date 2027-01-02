use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::net::UdpSocket;
use tokio::process::{Child, Command};
use tokio::sync::{Mutex, RwLock};
use tokio::task::JoinHandle;
use tracing::{error, info, warn};
use webrtc::track::track_local::track_local_static_rtp::TrackLocalStaticRTP;
use webrtc::rtp::extension::playout_delay_extension::PlayoutDelayExtension;
use webrtc::rtp::extension::HeaderExtension;
use webrtc::rtp::packet::Packet;
use webrtc::util::Unmarshal;

/// Pede ao navegador para exibir cada quadro assim que chegar, sem fila de suavização.
const NO_DELAY: [HeaderExtension; 1] = [HeaderExtension::PlayoutDelay(PlayoutDelayExtension {
    min_delay: 0,
    max_delay: 0,
})];

pub struct VideoPipeline {
    child: Arc<Mutex<Option<Child>>>,
    stopping: Arc<AtomicBool>,
    shared: Arc<Shared>,
    monitor_task: Mutex<Option<JoinHandle<()>>>,
    forward_task: Mutex<Option<JoinHandle<()>>>,
    tracks: Arc<RwLock<Vec<Arc<TrackLocalStaticRTP>>>>,
    encoder_name: StdMutex<&'static str>,
}

struct Shared {
    port: u16,
    settings: StdMutex<CaptureSettings>,
    /// Só uma troca de processo por vez: reinício automático ou mudança de configuração.
    swap: Mutex<()>,
    /// Fechado, nenhum pacote passa. Impede que quadros antigos escapem durante uma pausa.
    gate_closed: AtomicBool,
    nvenc_works: AtomicBool,
}

impl Shared {
    async fn spawn(&self) -> Result<(Child, &'static str), String> {
        let cfg = self.settings.lock().unwrap().clone();
        let mut nvenc_err = String::new();
        if !cfg.blank && self.nvenc_works.load(Ordering::SeqCst) {
            match spawn_and_probe_ffmpeg(self.port, true, &cfg).await {
                Ok(c) => return Ok((c, "h264_nvenc")),
                Err(e) => nvenc_err = format!("NVENC: {e}; "),
            }
        }
        spawn_and_probe_ffmpeg(self.port, false, &cfg)
            .await
            .map(|c| (c, "libx264"))
            .map_err(|e| format!("Falha ao iniciar FFmpeg ({nvenc_err}libx264: {e})"))
    }
}

/// Mantém numeração e relógio RTP contínuos entre execuções do FFmpeg.
///
/// Cada processo começa em uma sequência aleatória baixa. Sem isto o navegador trata os pacotes
/// novos como antigos e congela a imagem até a numeração alcançar o ponto anterior.
#[derive(Debug, Default)]
pub struct RtpContinuity {
    source: Option<u32>,
    seq_offset: u16,
    ts_offset: u32,
    last_seq: u16,
    last_ts: u32,
    last_at: Option<Instant>,
}

impl RtpContinuity {
    pub fn rewrite(&mut self, packet: &mut [u8], now: Instant) {
        // Pacotes RTCP do FFmpeg vão para a porta seguinte; aqui só chega RTP
        if packet.len() < 12 {
            return;
        }
        let seq = u16::from_be_bytes([packet[2], packet[3]]);
        let ts = u32::from_be_bytes([packet[4], packet[5], packet[6], packet[7]]);
        let ssrc = u32::from_be_bytes([packet[8], packet[9], packet[10], packet[11]]);

        if self.source.is_some_and(|s| s != ssrc) {
            let gap = self
                .last_at
                .map_or(Duration::ZERO, |at| now.saturating_duration_since(at));
            let ticks = (gap.as_millis() as u64 * 90).max(1) as u32;
            self.seq_offset = self.last_seq.wrapping_add(1).wrapping_sub(seq);
            self.ts_offset = self.last_ts.wrapping_add(ticks).wrapping_sub(ts);
        }
        self.source = Some(ssrc);
        self.last_seq = seq.wrapping_add(self.seq_offset);
        self.last_ts = ts.wrapping_add(self.ts_offset);
        self.last_at = Some(now);
        packet[2..4].copy_from_slice(&self.last_seq.to_be_bytes());
        packet[4..8].copy_from_slice(&self.last_ts.to_be_bytes());
    }
}

/// Parâmetros da captura, fixos durante uma execução do servidor.
#[derive(Debug, Clone)]
pub struct CaptureSettings {
    pub program: String,
    pub fps: u32,
    pub bitrate: String,
    /// `0` = resolução nativa.
    pub max_height: u32,
    /// Pausa de privacidade: a tela nem chega a ser capturada, só uma cor lisa.
    pub blank: bool,
}

/// Limita quanto um quadro grande pode estourar o bitrate: 100 ms de vídeo. Quadros-chave enormes
/// formam fila na rede e viram atraso visível. Formatos fora de `6000k`/`6M` passam como estão.
fn burst_limit(bitrate: &str) -> String {
    let (digits, kilo) = match bitrate.trim_end_matches(['k', 'K', 'm', 'M']) {
        d if bitrate.ends_with(['m', 'M']) => (d, 1000.0),
        d if bitrate.ends_with(['k', 'K']) => (d, 1.0),
        d => (d, 0.001),
    };
    match digits.parse::<f64>() {
        Ok(v) if v > 0.0 => format!("{}k", (v * kilo / 10.0).ceil().max(1.0)),
        _ => bitrate.to_string(),
    }
}

/// `max_height`: limite de altura. No NVENC só passe quando a tela for maior, pois reduzir exige
/// trazer o quadro da GPU para a CPU.
pub fn build_ffmpeg_args(
    port: u16,
    use_nvenc: bool,
    fps: u32,
    bitrate: &str,
    max_height: Option<u32>,
) -> Vec<String> {
    let dest = format!("rtp://127.0.0.1:{port}?pkt_size=1200");
    let gop = (fps / 2).max(15).to_string();
    let bufsize = burst_limit(bitrate);
    if use_nvenc {
        let mut input = format!("ddagrab=framerate={fps}:draw_mouse=1");
        if let Some(h) = max_height {
            input += &format!(",hwdownload,format=bgra,scale=-2:{h},format=nv12");
        }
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
            &bufsize,
            "-g",
            &gop,
            "-bf",
            "0",
            "-delay",
            "0",
            "-zerolatency",
            "1",
            "-fps_mode",
            "passthrough",
            "-flush_packets",
            "1",
            "-f",
            "rtp",
            &dest,
        ]
        .into_iter()
        .map(String::from)
        .collect()
    } else {
        let mut input = format!("ddagrab=framerate={fps}:draw_mouse=1,hwdownload,format=bgra");
        if let Some(h) = max_height {
            input += &format!(",scale=-2:'min({h},trunc(ih/2)*2)'");
        }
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
            "-maxrate",
            bitrate,
            "-bufsize",
            &bufsize,
            "-fps_mode",
            "passthrough",
            "-flush_packets",
            "1",
            "-f",
            "rtp",
            &dest,
        ]
        .into_iter()
        .map(String::from)
        .collect()
    }
}

/// Imagem neutra da pausa. Não cita `ddagrab`: com a pausa ligada a tela não é lida.
pub fn build_blank_args(port: u16) -> Vec<String> {
    let dest = format!("rtp://127.0.0.1:{port}?pkt_size=1200");
    "-hide_banner -loglevel warning -re -f lavfi -i color=c=0x15183f:s=1280x720:r=10 \
     -pix_fmt yuv420p -c:v libx264 -preset ultrafast -tune zerolatency -profile:v baseline \
     -g 10 -bf 0 -b:v 300k -f rtp"
        .split_whitespace()
        .map(String::from)
        .chain([dest])
        .collect()
}

impl VideoPipeline {
    pub async fn start(cfg: CaptureSettings) -> Result<Self, String> {
        let socket = UdpSocket::bind("127.0.0.1:0")
            .await
            .map_err(|e| format!("Falha ao abrir socket UDP local: {e}"))?;
        let port = socket
            .local_addr()
            .map_err(|e| format!("Falha ao ler porta UDP: {e}"))?
            .port();

        let shared = Arc::new(Shared {
            port,
            settings: StdMutex::new(cfg),
            swap: Mutex::new(()),
            gate_closed: AtomicBool::new(false),
            nvenc_works: AtomicBool::new(true),
        });
        let (initial_child, encoder_name) = shared.spawn().await?;
        let blank = shared.settings.lock().unwrap().blank;
        if !blank && encoder_name != "h264_nvenc" {
            warn!("NVENC indisponível neste PC; usando libx264 (CPU).");
            shared.nvenc_works.store(false, Ordering::SeqCst);
        }

        info!("Captura de vídeo iniciada ({encoder_name}) -> UDP 127.0.0.1:{port}");

        let child = Arc::new(Mutex::new(Some(initial_child)));
        let stopping = Arc::new(AtomicBool::new(false));
        let tracks: Arc<RwLock<Vec<Arc<TrackLocalStaticRTP>>>> =
            Arc::new(RwLock::new(Vec::new()));

        let tracks_forward = Arc::clone(&tracks);
        let shared_forward = Arc::clone(&shared);
        let forward_task = tokio::spawn(async move {
            let mut buf = vec![0u8; 2048];
            let mut logged_rx = false;
            let mut logged_tx = false;
            let mut continuity = RtpContinuity::default();
            loop {
                match socket.recv(&mut buf).await {
                    Ok(n) if n > 0 => {
                        if !logged_rx {
                            info!("Primeiro pacote RTP recebido do FFmpeg ({n} bytes)");
                            logged_rx = true;
                        }
                        if shared_forward.gate_closed.load(Ordering::SeqCst) {
                            continue;
                        }
                        continuity.rewrite(&mut buf[..n], Instant::now());
                        let list = tracks_forward.read().await;
                        if list.is_empty() {
                            continue;
                        }
                        let Ok(packet) = Packet::unmarshal(&mut &buf[..n]) else {
                            continue;
                        };
                        for track in list.iter() {
                            match track.write_rtp_with_extensions(&packet, &NO_DELAY).await {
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
        let shared_mon = Arc::clone(&shared);
        let monitor_task = tokio::spawn(async move {
            let mut backoff_ms = 500u64;
            loop {
                tokio::time::sleep(Duration::from_millis(400)).await;
                let running = {
                    let mut guard = child_mon.lock().await;
                    match guard.as_mut().map(|proc| proc.try_wait()) {
                        Some(Ok(None)) => true,
                        Some(Ok(Some(status))) => {
                            warn!("FFmpeg encerrou inesperadamente ({status}), ex.: troca de tela cheia");
                            *guard = None;
                            false
                        }
                        Some(Err(e)) => {
                            warn!("Erro ao consultar processo FFmpeg: {e}");
                            *guard = None;
                            false
                        }
                        // Tentativa anterior falhou: continua tentando até voltar ou ser parado
                        None => false,
                    }
                };
                if running {
                    backoff_ms = 500;
                    continue;
                }

                tokio::time::sleep(Duration::from_millis(backoff_ms)).await;
                if stop_mon.load(Ordering::SeqCst) {
                    break;
                }
                let _swap = shared_mon.swap.lock().await;
                // Uma mudança de configuração pode ter trazido a captura de volta nesse meio-tempo
                if child_mon.lock().await.is_some() {
                    continue;
                }
                match shared_mon.spawn().await {
                    Ok((new_child, name)) => {
                        info!("Captura FFmpeg reiniciada ({name}) -> UDP 127.0.0.1:{port}");
                        *child_mon.lock().await = Some(new_child);
                    }
                    Err(err) => {
                        backoff_ms = (backoff_ms * 2).min(4000);
                        warn!("Reinício falhou: {err}; nova tentativa em {backoff_ms}ms");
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
            shared,
            encoder_name: StdMutex::new(encoder_name),
        })
    }

    pub fn encoder_name(&self) -> &'static str {
        *self.encoder_name.lock().unwrap()
    }

    /// Troca resolução, FPS, bitrate ou pausa sem derrubar os convidados: a numeração RTP segue
    /// contínua. Ao retornar, nenhum quadro da configuração anterior será mais enviado.
    pub async fn reconfigure(&self, change: impl FnOnce(&mut CaptureSettings)) {
        let _swap = self.shared.swap.lock().await;
        change(&mut self.shared.settings.lock().unwrap());
        self.shared.gate_closed.store(true, Ordering::SeqCst);
        if let Some(mut old) = self.child.lock().await.take() {
            let _ = old.kill().await;
        }
        // Descarta o que o processo antigo deixou no buffer do sistema
        tokio::time::sleep(Duration::from_millis(40)).await;
        self.shared.gate_closed.store(false, Ordering::SeqCst);
        match self.shared.spawn().await {
            Ok((child, name)) => {
                *self.encoder_name.lock().unwrap() = name;
                *self.child.lock().await = Some(child);
            }
            // O monitor continua tentando, já com a configuração nova
            Err(e) => warn!("{e}"),
        }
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
            info!("Captura FFmpeg encerrada.");
        }
        self.tracks.write().await.clear();
    }
}

/// Lê a altura da tela capturando um quadro. Sem resposta, a captura segue na resolução nativa.
async fn screen_height(cfg: &CaptureSettings) -> Option<u32> {
    let input = format!("ddagrab=framerate={}:draw_mouse=1", cfg.fps);
    let output = Command::new(&cfg.program)
        .args(["-hide_banner", "-f", "lavfi", "-i", &input])
        .args(["-frames:v", "1", "-f", "null", "-"])
        .stdin(Stdio::null())
        .kill_on_drop(true)
        .output();
    let out = tokio::time::timeout(Duration::from_millis(1500), output)
        .await
        .ok()?
        .ok()?;
    parse_video_height(&String::from_utf8_lossy(&out.stderr))
}

/// Extrai a altura de uma linha como `Stream #0:0: Video: wrapped_avframe, d3d11, 3840x2160 [SAR 1:1]`.
pub fn parse_video_height(stderr: &str) -> Option<u32> {
    let (_, info) = stderr.lines().find_map(|l| l.split_once("Video:"))?;
    info.split([' ', ',']).find_map(|word| {
        let (w, h) = word.split_once('x')?;
        w.parse::<u32>().ok().filter(|w| *w > 0)?;
        h.parse::<u32>().ok().filter(|h| *h > 0)
    })
}

async fn spawn_and_probe_ffmpeg(
    port: u16,
    use_nvenc: bool,
    cfg: &CaptureSettings,
) -> Result<Child, String> {
    let limit = match cfg.max_height {
        _ if cfg.blank => None,
        0 => None,
        max if use_nvenc => screen_height(cfg).await.filter(|h| *h > max).map(|_| max),
        max => Some(max),
    };
    let args = if cfg.blank {
        build_blank_args(port)
    } else {
        build_ffmpeg_args(port, use_nvenc, cfg.fps, &cfg.bitrate, limit)
    };
    let mut cmd = Command::new(&cfg.program);
    cmd.kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .args(args);

    // Com o jogo ocupando a CPU, o FFmpeg não pode esperar a vez para capturar o quadro. O libx264
    // recebe uma prioridade menor porque usa vários núcleos e tiraria desempenho do jogo.
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const HIGH_PRIORITY_CLASS: u32 = 0x0000_0080;
        const ABOVE_NORMAL_PRIORITY_CLASS: u32 = 0x0000_8000;
        cmd.creation_flags(
            CREATE_NO_WINDOW
                | if use_nvenc {
                    HIGH_PRIORITY_CLASS
                } else {
                    ABOVE_NORMAL_PRIORITY_CLASS
                },
        );
    }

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
        let args = build_ffmpeg_args(5004, true, 60, "6000k", None);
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
        let args = build_ffmpeg_args(5005, false, 30, "4000k", None);
        assert!(args.iter().any(|a| a.contains("ddagrab=framerate=30")));
        assert!(args.contains(&"libx264".to_string()));
        assert!(args.contains(&"yuv420p".to_string()));
        assert!(args.contains(&"4000k".to_string()));
        let g_idx = args.iter().position(|a| a == "-g").expect("deve ter -g");
        assert_eq!(args.get(g_idx + 1).map(String::as_str), Some("15"));
        assert!(args.contains(&"rtp://127.0.0.1:5005?pkt_size=1200".to_string()));
    }

    #[test]
    fn limits_height_without_upscaling() {
        let nv = build_ffmpeg_args(1, true, 60, "6000k", Some(1080)).join(" ");
        assert!(nv.contains("hwdownload,format=bgra,scale=-2:1080,format=nv12"), "{nv}");
        let cpu = build_ffmpeg_args(1, false, 60, "6000k", Some(1080)).join(" ");
        assert!(cpu.contains("scale=-2:'min(1080,trunc(ih/2)*2)'"), "{cpu}");
        let native = build_ffmpeg_args(1, true, 60, "6000k", None).join(" ");
        assert!(!native.contains("hwdownload"), "1080p ou menos fica na GPU: {native}");
    }

    #[test]
    fn encoder_never_queues_or_bursts() {
        assert_eq!(burst_limit("6000k"), "600k");
        assert_eq!(burst_limit("10M"), "1000k");
        assert_eq!(burst_limit("4000000"), "400k");
        assert_eq!(burst_limit("estranho"), "estranho");
        for nvenc in [true, false] {
            let args = build_ffmpeg_args(1, nvenc, 60, "6000k", None).join(" ");
            for part in ["-maxrate 6000k", "-bufsize 600k", "-bf 0", "-fps_mode passthrough"] {
                assert!(args.contains(part), "nvenc={nvenc} sem {part}: {args}");
            }
        }
    }

    #[test]
    fn parses_screen_height_from_ffmpeg_output() {
        let log = "Input #0, lavfi\n  Stream #0:0: Video: wrapped_avframe, d3d11(tv, bt709), 3840x2160 [SAR 1:1 DAR 16:9], 60 fps";
        assert_eq!(parse_video_height(log), Some(2160));
        assert_eq!(parse_video_height("Error opening input"), None);
    }

    fn rtp(seq: u16, ts: u32, ssrc: u32) -> Vec<u8> {
        let mut p = vec![0x80, 96];
        p.extend(seq.to_be_bytes());
        p.extend(ts.to_be_bytes());
        p.extend(ssrc.to_be_bytes());
        p.push(0xAB);
        p
    }

    #[test]
    fn rtp_stays_continuous_across_ffmpeg_restarts() {
        let read = |p: &[u8]| {
            (
                u16::from_be_bytes([p[2], p[3]]),
                u32::from_be_bytes([p[4], p[5], p[6], p[7]]),
            )
        };
        let mut c = RtpContinuity::default();
        let t0 = Instant::now();
        let mut first = rtp(65535, 1_000_000, 1);
        c.rewrite(&mut first, t0);
        assert_eq!(read(&first), (65535, 1_000_000), "sem reinício nada muda");

        // Novo processo 2 s depois, com numeração menor
        let mut second = rtp(314, 500, 2);
        c.rewrite(&mut second, t0 + Duration::from_secs(2));
        assert_eq!(read(&second), (0, 1_180_000));
        // Perda dentro do mesmo processo continua visível para o NACK
        let mut third = rtp(317, 3500, 2);
        c.rewrite(&mut third, t0 + Duration::from_secs(2));
        assert_eq!(read(&third), (3, 1_183_000));
        assert_eq!(third[12], 0xAB);

        let mut short = [1u8, 2, 3];
        c.rewrite(&mut short, t0);
        assert_eq!(short, [1, 2, 3]);
    }

    /// Primeira execução cai, as duas seguintes falham e a quarta funciona.
    #[cfg(unix)]
    #[tokio::test]
    async fn capture_keeps_retrying_until_it_returns() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("deixajogar-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        let script = dir.join("ffmpeg");
        std::fs::write(
            &script,
            "#!/bin/sh\ncase \"$*\" in *h264_nvenc*) exit 1;; esac\n\
             echo x >> \"$0.runs\"\nn=$(wc -l < \"$0.runs\")\n\
             [ $n -eq 1 ] && exec sleep 1\n[ $n -le 3 ] && exit 1\nexec sleep 60\n",
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();

        let pipeline = VideoPipeline::start(CaptureSettings {
            program: script.to_string_lossy().into_owned(),
            fps: 30,
            bitrate: "1000k".into(),
            max_height: 0,
            blank: false,
        })
        .await
        .expect("primeira execução");

        let runs = || std::fs::read_to_string(dir.join("ffmpeg.runs")).unwrap().lines().count();
        let deadline = Instant::now() + Duration::from_secs(15);
        while !(runs() == 4 && pipeline.child.lock().await.is_some()) {
            assert!(Instant::now() < deadline, "parou de tentar após {} execuções", runs());
            tokio::time::sleep(Duration::from_millis(100)).await;
        }

        pipeline.stop().await;
        tokio::time::sleep(Duration::from_millis(1500)).await;
        assert_eq!(runs(), 4, "nada pode reiniciar depois do encerramento");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn privacy_pause_never_reads_the_screen() {
        let args = build_blank_args(5004).join(" ");
        assert!(!args.contains("ddagrab"), "{args}");
        assert!(args.contains("color=") && args.ends_with("rtp://127.0.0.1:5004?pkt_size=1200"));
    }
}
