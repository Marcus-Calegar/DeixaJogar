use std::process::Stdio;
use crate::sources::{self, Kind, Presence, Source};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::net::UdpSocket;
use tokio::process::{Child, Command};
use tokio::sync::{mpsc, watch, Mutex, RwLock};
use tokio::task::JoinHandle;
use tracing::{info, warn};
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
    send_task: Mutex<Option<JoinHandle<()>>>,
    tracks: Arc<RwLock<Vec<Arc<TrackLocalStaticRTP>>>>,
    encoder: StdMutex<Encoder>,
}

struct Shared {
    port: u16,
    settings: StdMutex<CaptureSettings>,
    /// Só uma troca de processo por vez: reinício automático ou mudança de configuração.
    swap: Mutex<()>,
    /// Fechado, nenhum pacote passa. Impede que quadros antigos escapem durante uma pausa.
    gate_closed: AtomicBool,
    packets: AtomicU64,
    kbps: AtomicU64,
    /// Combinação que funcionou: reinícios não caem para uma pior por um tropeço passageiro.
    attempt: StdMutex<Option<(Grab, Encoder)>>,
    last_packet: StdMutex<Instant>,
    health: watch::Sender<Health>,
}

/// Situação da captura, para o amigo saber se a imagem parada é defeito ou só um jogo parado.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Health {
    pub down: bool,
    pub steady: bool,
    /// A janela mostrada está minimizada: não há imagem para enviar.
    pub minimized: bool,
}

/// Primeira combinação que vale tentar: as que já falharam neste PC não são tentadas de novo.
static FIRST_ATTEMPT: AtomicUsize = AtomicUsize::new(0);

impl Shared {
    async fn spawn(&self) -> Result<(Child, Encoder), String> {
        let cfg = {
            let mut cfg = self.settings.lock().unwrap();
            if !cfg.blank && sources::presence(&cfg.source) == Presence::Gone {
                if let Some(new) = sources::replacement(&cfg.source, &sources::sources()) {
                    info!("O jogo trocou de janela; acompanhando a nova.");
                    cfg.source = new;
                }
            }
            cfg.clone()
        };
        self.kbps.store(cfg.bitrate.trim_end_matches('k').parse().unwrap_or(20_000), Ordering::Relaxed);
        let steady = is_steady(&cfg);
        let known = *self.attempt.lock().unwrap();
        let attempts: Vec<_> = match known {
            _ if cfg.blank => vec![ATTEMPTS[ATTEMPTS.len() - 1]],
            // Trocar de tela cheia derruba a captura por um instante. Insistir na mesma combinação:
            // trocar aqui deixaria o resto da partida no processador ou na captura antiga
            Some(works) => vec![works],
            None => ATTEMPTS[FIRST_ATTEMPT.load(Ordering::SeqCst)..].to_vec(),
        };
        let mut errors = Vec::new();
        for attempt in attempts {
            match self.spawn_with(attempt, &cfg).await {
                Ok(child) => {
                    if !cfg.blank {
                        *self.attempt.lock().unwrap() = Some(attempt);
                        let i = ATTEMPTS.iter().position(|a| *a == attempt).unwrap_or(0);
                        FIRST_ATTEMPT.store(i, Ordering::SeqCst);
                    }
                    self.health.send_modify(|h| {
                        h.down = false;
                        h.steady = steady;
                    });
                    return Ok((child, attempt.1));
                }
                Err(e) => errors.push(format!("{attempt:?}: {e}")),
            }
        }
        self.health.send_modify(|h| {
            h.down = true;
            h.steady = steady;
        });
        Err(format!("O vídeo não iniciou ({})", errors.join("; ")))
    }

    /// Pronto assim que o primeiro pacote chega; falha assim que o processo cai.
    async fn spawn_with(&self, attempt: (Grab, Encoder), cfg: &CaptureSettings) -> Result<Child, String> {
        let before = self.packets.load(Ordering::SeqCst);
        let mut child = spawn_ffmpeg(self.port, attempt, cfg)?;
        for _ in 0..75 {
            tokio::time::sleep(Duration::from_millis(20)).await;
            if let Ok(Some(status)) = child.try_wait() {
                return Err(format!("parou ({status})"));
            }
            if self.packets.load(Ordering::SeqCst) > before {
                break;
            }
        }
        // Vivo e sem pacotes: janela parada ou PC lento. O monitor cuida se cair depois
        Ok(child)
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
    /// `0` = resolução da fonte.
    pub max_height: u32,
    pub source: Source,
    /// Pausa de privacidade: a tela nem chega a ser capturada, só uma cor lisa.
    pub blank: bool,
}

/// Limita quanto um quadro grande pode estourar o bitrate: 40 ms de vídeo. Quadros-chave enormes
/// formam fila na rede e viram atraso visível. Formatos fora de `6000k`/`6M` passam como estão.
fn burst_limit(bitrate: &str) -> String {
    let (digits, kilo) = match bitrate.trim_end_matches(['k', 'K', 'm', 'M']) {
        d if bitrate.ends_with(['m', 'M']) => (d, 1000.0),
        d if bitrate.ends_with(['k', 'K']) => (d, 1.0),
        d => (d, 0.001),
    };
    match digits.parse::<f64>() {
        Ok(v) if v > 0.0 => format!("{}k", (v * kilo / 25.0).ceil().max(1.0)),
        _ => bitrate.to_string(),
    }
}

/// Codificadores H.264, do mais leve para o jogo ao mais pesado.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Encoder {
    Nvidia,
    Amd,
    Intel,
    Cpu,
}

/// De onde vem a imagem.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Grab {
    /// Captura moderna, pela placa de vídeo.
    Gpu,
    /// Método antigo do Windows: lento, mas funciona sem placa ou com driver quebrado.
    Gdi,
}

/// Combinações na ordem em que são tentadas.
const ATTEMPTS: [(Grab, Encoder); 5] = [
    (Grab::Gpu, Encoder::Nvidia),
    (Grab::Gpu, Encoder::Amd),
    (Grab::Gpu, Encoder::Intel),
    (Grab::Gpu, Encoder::Cpu),
    (Grab::Gdi, Encoder::Cpu),
];

impl Encoder {
    pub fn label(self) -> &'static str {
        match self {
            Encoder::Nvidia => "Placa NVIDIA",
            Encoder::Amd => "Placa AMD",
            Encoder::Intel => "Vídeo Intel",
            Encoder::Cpu => "Processador",
        }
    }

    fn args(self) -> &'static str {
        match self {
            Encoder::Nvidia => "-c:v h264_nvenc -preset p1 -tune ull -profile:v baseline -rc cbr -delay 0 -zerolatency 1 -forced-idr 1",
            Encoder::Amd => "-c:v h264_amf -usage ultralowlatency -quality speed -profile:v constrained_baseline -rc cbr",
            Encoder::Intel => "-c:v h264_qsv -preset veryfast -profile:v baseline -async_depth 1",
            Encoder::Cpu => "-pix_fmt yuv420p -c:v libx264 -preset ultrafast -tune zerolatency -profile:v baseline",
        }
    }

    /// NVIDIA e AMD leem o quadro direto da placa; os outros precisam dele na memória comum.
    fn reads_gpu(self) -> bool {
        matches!(self, Encoder::Nvidia | Encoder::Amd)
    }
}

/// A tela principal em tamanho original sai por `ddagrab`, que mantém o ritmo mesmo parada.
/// O resto sai por `gfxcapture`, que pega uma janela só e já redimensiona na placa de vídeo.
pub fn is_steady(cfg: &CaptureSettings) -> bool {
    let s = &cfg.source;
    cfg.blank || (s.kind == Kind::Screen && s.primary && s.fit(cfg.max_height) == s.fit(0))
}

fn capture_filter(cfg: &CaptureSettings) -> String {
    let (fps, s) = (cfg.fps, &cfg.source);
    if is_steady(cfg) {
        return format!("ddagrab=framerate={fps}:draw_mouse=1");
    }
    let target = match s.kind {
        Kind::Screen => "hmonitor",
        Kind::Window => "hwnd",
    };
    let (w, h) = s.fit(cfg.max_height);
    format!(
        "gfxcapture={target}={}:max_framerate={fps}:width={w}:height={h}:resize_mode=scale_aspect",
        s.id
    )
}

/// Entrada do `gdigrab`. Só alcança a tela principal e janelas.
fn gdi_input(cfg: &CaptureSettings) -> Vec<String> {
    let target = match cfg.source.kind {
        Kind::Screen => "desktop".to_string(),
        Kind::Window => format!("hwnd={}", cfg.source.id),
    };
    let fps = cfg.fps.to_string();
    ["-f", "gdigrab", "-draw_mouse", "1", "-framerate", &fps, "-i", &target]
        .map(String::from)
        .to_vec()
}

fn input_args(grab: Grab, encoder: Encoder, cfg: &CaptureSettings) -> Vec<String> {
    if grab == Grab::Gdi {
        let (w, h) = cfg.source.fit(cfg.max_height);
        let scale = ["-vf".to_string(), // `fps` fixa a taxa: o FFmpeg não consegue estimá-la aqui e erraria a conta do bitrate
            format!("fps={},scale={w}:{h}:flags=fast_bilinear", cfg.fps)];
        return [gdi_input(cfg), scale.to_vec()].concat();
    }
    let mut input = capture_filter(cfg);
    if !encoder.reads_gpu() {
        input += ",hwdownload,format=bgra";
        // Janelas têm largura qualquer, e o H.264 exige medidas pares
        input += ",scale=trunc(iw/2)*2:trunc(ih/2)*2";
        if encoder == Encoder::Intel {
            input += ",format=nv12";
        }
    }
    vec!["-f".into(), "lavfi".into(), "-i".into(), input]
}

pub fn build_ffmpeg_args(
    port: u16,
    (grab, encoder): (Grab, Encoder),
    cfg: &CaptureSettings,
) -> Vec<String> {
    let gop = cfg.fps / 2; // meio segundo para se recuperar de uma perda
    let (bitrate, bufsize) = (&cfg.bitrate, burst_limit(&cfg.bitrate));
    let tail = format!(
        "{} -b:v {bitrate} -maxrate {bitrate} -bufsize {bufsize} -g {gop} -force_key_frames expr:gte(t,n_forced*0.5) -bf 0 \
         -fps_mode passthrough -flush_packets 1 -f rtp rtp://127.0.0.1:{port}?pkt_size=1200",
        encoder.args()
    );
    "-hide_banner -loglevel warning"
        .split(' ')
        .map(String::from)
        .chain(input_args(grab, encoder, cfg))
        .chain(tail.split_whitespace().map(String::from))
        .collect()
}

/// Um quadro pequeno em JPEG para a pessoa reconhecer a tela ou a janela.
pub fn thumbnail_args(source: &Source, grab: Grab) -> Vec<String> {
    let small = CaptureSettings {
        program: String::new(),
        fps: 30,
        bitrate: String::new(),
        max_height: 180,
        source: source.clone(),
        blank: false,
    };
    let input = match grab {
        Grab::Gpu => {
            let filter = format!("{},hwdownload,format=bgra", capture_filter(&small));
            vec!["-f".into(), "lavfi".into(), "-i".into(), filter]
        }
        Grab::Gdi => gdi_input(&small),
    };
    ["-hide_banner", "-loglevel", "error"]
        .map(String::from)
        .into_iter()
        .chain(input)
        .chain("-frames:v 1 -vf scale=-2:180 -q:v 5 -f mjpeg -".split(' ').map(String::from))
        .collect()
}

/// Entrada do vídeo que vem do FFmpeg. Um quadro completo chega de uma vez, com dezenas de pacotes, e
/// o espaço padrão do Windows (64 KB) não comporta: o excesso sumia e a imagem do amigo apagava.
fn open_video_socket() -> std::io::Result<UdpSocket> {
    let socket = socket2::Socket::new(socket2::Domain::IPV4, socket2::Type::DGRAM, None)?;
    // O sistema pode dar menos que o pedido; vale o maior que aceitar
    for size in [16 << 20, 8 << 20, 4 << 20, 1 << 20] {
        if socket.set_recv_buffer_size(size).is_ok() {
            break;
        }
    }
    socket.set_nonblocking(true)?;
    socket.bind(&std::net::SocketAddr::from(([127, 0, 0, 1], 0)).into())?;
    UdpSocket::from_std(socket.into())
}

/// Espalha os pacotes de um quadro grande por alguns milissegundos. Todos de uma vez lotam a fila do
/// roteador, que descarta o excesso. Quadros comuns passam sem espera nenhuma.
struct Pacer {
    bytes_per_ms: f64,
    budget: f64,
    at: Instant,
}

impl Pacer {
    /// Tanto pode sair de uma vez, sem espera.
    const BURST: f64 = 24_000.0;

    fn new() -> Self {
        Self { bytes_per_ms: 1.0, budget: Self::BURST, at: Instant::now() }
    }

    /// Quanto esperar antes de enviar `bytes`.
    fn wait(&mut self, bytes: usize, bitrate_kbps: f64, now: Instant) -> Duration {
        // 5x a média: um quadro completo leva poucos milissegundos a mais
        self.bytes_per_ms = (bitrate_kbps * 5.0 / 8.0).max(1000.0);
        let passed = now.saturating_duration_since(self.at).as_secs_f64() * 1000.0;
        self.at = now;
        self.budget = (self.budget + passed * self.bytes_per_ms).min(Self::BURST) - bytes as f64;
        if self.budget >= 0.0 {
            return Duration::ZERO;
        }
        // O relógio só acorda a cada 1 ms: abaixo disso, acumula para a próxima
        let ms = -self.budget / self.bytes_per_ms;
        if ms < 1.0 { Duration::ZERO } else { Duration::from_secs_f64(ms / 1000.0) }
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
        let socket = open_video_socket().map_err(|e| format!("Falha ao abrir socket UDP local: {e}"))?;
        let port = socket
            .local_addr()
            .map_err(|e| format!("Falha ao ler porta UDP: {e}"))?
            .port();

        let (health, _) = watch::channel(Health {
            down: false,
            steady: true,
            minimized: false,
        });
        let shared = Arc::new(Shared {
            port,
            settings: StdMutex::new(cfg),
            swap: Mutex::new(()),
            gate_closed: AtomicBool::new(false),
            packets: AtomicU64::new(0),
            kbps: AtomicU64::new(0),
            attempt: StdMutex::new(None),
            last_packet: StdMutex::new(Instant::now()),
            health,
        });
        let child = Arc::new(Mutex::new(None));
        let stopping = Arc::new(AtomicBool::new(false));
        let tracks: Arc<RwLock<Vec<Arc<TrackLocalStaticRTP>>>> =
            Arc::new(RwLock::new(Vec::new()));

        let tracks_forward = Arc::clone(&tracks);
        let shared_forward = Arc::clone(&shared);
        // Uma tarefa só recebe, para nunca deixar a entrada encher; outra envia, no ritmo certo
        let (queue_tx, mut queue) = mpsc::unbounded_channel::<Packet>();
        let forward_task = tokio::spawn(async move {
            let mut buf = vec![0u8; 2048];
            let mut continuity = RtpContinuity::default();
            loop {
                let n = match socket.recv(&mut buf).await {
                    Ok(n) => n,
                    Err(e) => {
                        warn!("Leitura do vídeo falhou: {e}");
                        tokio::time::sleep(Duration::from_millis(5)).await;
                        continue;
                    }
                };
                shared_forward.packets.fetch_add(1, Ordering::SeqCst);
                *shared_forward.last_packet.lock().unwrap() = Instant::now();
                if n == 0 || shared_forward.gate_closed.load(Ordering::SeqCst) {
                    continue;
                }
                continuity.rewrite(&mut buf[..n], Instant::now());
                if let Ok(packet) = Packet::unmarshal(&mut &buf[..n]) {
                    if queue_tx.send(packet).is_err() {
                        break;
                    }
                }
            }
        });
        let shared_send = Arc::clone(&shared);
        let send_task = tokio::spawn(async move {
            let mut pacer = Pacer::new();
            while let Some(packet) = queue.recv().await {
                // Fila longa é atraso: se o envio não acompanha, vale mais soltar tudo
                if queue.len() < 400 {
                    let kbps = shared_send.kbps.load(Ordering::Relaxed) as f64;
                    let wait = pacer.wait(packet.payload.len() + 60, kbps, Instant::now());
                    if !wait.is_zero() {
                        tokio::time::sleep(wait).await;
                    }
                }
                // Depois de fechar para a pausa, nem o que estava na fila pode sair
                if shared_send.gate_closed.load(Ordering::SeqCst) {
                    continue;
                }
                for track in tracks_forward.read().await.iter() {
                    if let Err(e) = track.write_rtp_with_extensions(&packet, &NO_DELAY).await {
                        tracing::debug!("Pacote de vídeo não enviado: {e}");
                    }
                }
            }
        });

        // O encaminhador já está de pé: é ele quem avisa que o primeiro pacote chegou
        let (initial_child, encoder) = match shared.spawn().await {
            Ok(started) => started,
            Err(e) => {
                forward_task.abort();
                send_task.abort();
                return Err(e);
            }
        };
        info!("Captura iniciada ({}).", encoder.label());
        *child.lock().await = Some(initial_child);

        // Monitora quedas do ddagrab (ex.: troca para tela cheia ao abrir Balatro) e reinicia
        let child_mon = Arc::clone(&child);
        let stop_mon = Arc::clone(&stopping);
        let shared_mon = Arc::clone(&shared);
        let monitor_task = tokio::spawn(async move {
            let mut backoff_ms = 300u64;
            let mut failures = 0;
            loop {
                tokio::time::sleep(Duration::from_millis(400)).await;
                let running = {
                    let mut guard = child_mon.lock().await;
                    match guard.as_mut().map(|proc| proc.try_wait()) {
                        Some(Ok(None)) => true,
                        Some(Ok(Some(status))) => {
                            warn!("FFmpeg encerrou inesperadamente ({status}), ex.: troca de tela cheia");
                            *guard = None;
                            shared_mon.health.send_modify(|h| h.down = true);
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
                let (minimized, back) = {
                    let cfg = shared_mon.settings.lock().unwrap();
                    let now = !cfg.blank && sources::presence(&cfg.source) == Presence::Minimized;
                    (now, shared_mon.health.borrow().minimized && !now)
                };
                shared_mon.health.send_if_modified(|h| {
                    let changed = h.minimized != minimized;
                    h.minimized = minimized;
                    changed
                });
                if running && !back {
                    backoff_ms = 300;
                    continue;
                }
                if back {
                    // Restaurada: recomeça para entregar já um quadro completo
                    if let Some(mut old) = child_mon.lock().await.take() {
                        let _ = old.kill().await;
                    }
                    backoff_ms = 0;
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
                    Ok((new_child, encoder)) => {
                        info!("Captura reiniciada ({}).", encoder.label());
                        *child_mon.lock().await = Some(new_child);
                        failures = 0;
                    }
                    Err(err) => {
                        backoff_ms = (backoff_ms.max(300) * 2).min(4000);
                        failures += 1;
                        // Muito tempo sem voltar não é tropeço: a placa mudou ou o driver caiu
                        if failures == 6 {
                            *shared_mon.attempt.lock().unwrap() = None;
                            FIRST_ATTEMPT.store(0, Ordering::SeqCst);
                        }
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
            send_task: Mutex::new(Some(send_task)),
            tracks,
            shared,
            encoder: StdMutex::new(encoder),
        })
    }

    pub fn encoder(&self) -> Encoder {
        *self.encoder.lock().unwrap()
    }

    pub fn health(&self) -> watch::Receiver<Health> {
        self.shared.health.subscribe()
    }

    /// Janela parada não gera quadros: quem acabou de entrar não veria nada. Recomeçar a captura
    /// sempre entrega um quadro completo.
    pub async fn refresh_if_still(&self) {
        let still = self.shared.last_packet.lock().unwrap().elapsed() > Duration::from_millis(700);
        if still && !self.shared.health.borrow().steady {
            self.reconfigure(|_| {}).await;
        }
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
            Ok((child, encoder)) => {
                *self.encoder.lock().unwrap() = encoder;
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
        for task in [&self.forward_task, &self.send_task] {
            if let Some(task) = task.lock().await.take() {
                task.abort();
            }
        }
        if let Some(mut child) = self.child.lock().await.take() {
            let _ = child.kill().await;
            let _ = child.wait().await;
            info!("Captura FFmpeg encerrada.");
        }
        self.tracks.write().await.clear();
    }
}

fn spawn_ffmpeg(port: u16, attempt: (Grab, Encoder), cfg: &CaptureSettings) -> Result<Child, String> {
    let args = if cfg.blank {
        build_blank_args(port)
    } else {
        build_ffmpeg_args(port, attempt, cfg)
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
                | if attempt.1 != Encoder::Cpu {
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

    Ok(child)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(kind: Kind, primary: bool, height: u32, max_height: u32) -> CaptureSettings {
        CaptureSettings {
            program: "ffmpeg".into(),
            fps: 120,
            bitrate: "20000k".into(),
            max_height,
            source: Source {
                kind,
                id: 4242,
                title: String::new(),
                width: height * 16 / 9,
                height,
                primary,
                hz: None,
                exe: String::new(),
            },
            blank: false,
        }
    }

    #[test]
    fn every_encoder_is_tuned_for_low_latency() {
        for (grab, e) in ATTEMPTS {
            let a = build_ffmpeg_args(5004, (grab, e), &cfg(Kind::Screen, true, 1080, 1080)).join(" ");
            let rate = if grab == Grab::Gpu { "framerate=120" } else { "-framerate 120" };
            for part in [rate, "-g 60", "-bf 0", "-maxrate 20000k", "-bufsize 800k", "-fps_mode passthrough"] {
                assert!(a.contains(part), "{e:?} sem {part}: {a}");
            }
            assert!(a.ends_with("rtp://127.0.0.1:5004?pkt_size=1200"), "{a}");
            assert_eq!(a.contains("hwdownload"), grab == Grab::Gpu && !e.reads_gpu(), "{a}");
        }
        assert_eq!(burst_limit("10M"), "400k");
        assert_eq!(burst_limit("estranho"), "estranho");
    }

    /// O defeito da tela que sumia: no Windows, o espaço padrão perdia parte de cada quadro completo.
    #[tokio::test]
    async fn a_big_frame_arrives_whole() {
        let ours = open_video_socket().unwrap();
        let sender = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        for i in 0..400u16 {
            let mut p = [0u8; 1200];
            p[..2].copy_from_slice(&i.to_be_bytes());
            sender.send_to(&p, ours.local_addr().unwrap()).unwrap();
        }
        let mut buf = [0u8; 2048];
        for i in 0..400u16 {
            let got = tokio::time::timeout(Duration::from_secs(1), ours.recv(&mut buf)).await;
            assert!(got.is_ok(), "sumiram {} de 400 pacotes", 400 - i);
            assert_eq!(u16::from_be_bytes([buf[0], buf[1]]), i);
        }
    }

    #[test]
    fn pacing_spreads_big_frames_and_ignores_normal_ones() {
        let t = Instant::now();
        let mut p = Pacer::new();
        // Quadro comum de 120 FPS a 20 Mbps: uns 21 KB
        let normal: Duration = (0..18).map(|_| p.wait(1200, 20_000.0, t)).sum();
        assert_eq!(normal, Duration::ZERO);
        // Quadro completo de 100 KB, com o relógio andando só nas esperas
        let (mut p, mut now) = (Pacer::new(), t);
        for _ in 0..83 {
            now += p.wait(1200, 20_000.0, now);
        }
        let took = now - t;
        assert!(took > Duration::from_millis(3) && took < Duration::from_millis(9), "{took:?}");
    }

    #[test]
    fn a_window_is_captured_alone() {
        let c = cfg(Kind::Window, false, 1440, 1080);
        let a = build_ffmpeg_args(1, (Grab::Gpu, Encoder::Nvidia), &c).join(" ");
        assert!(a.contains("gfxcapture=hwnd=4242:max_framerate=120:width=1920:height=1080"), "{a}");
        assert!(!a.contains("ddagrab"), "a tela inteira não pode vazar: {a}");
        let old = build_ffmpeg_args(1, (Grab::Gdi, Encoder::Cpu), &c).join(" ");
        assert!(old.contains("-i hwnd=4242") && !old.contains("desktop"), "{old}");
        assert!(!is_steady(&c));
    }

    #[test]
    fn screens_use_the_right_path() {
        assert!(is_steady(&cfg(Kind::Screen, true, 1080, 0)));
        let reduced = cfg(Kind::Screen, true, 2160, 1080);
        assert!(build_ffmpeg_args(1, (Grab::Gpu, Encoder::Amd), &reduced).join(" ").contains("hmonitor=4242"));
        let second = cfg(Kind::Screen, false, 1080, 0);
        assert!(build_ffmpeg_args(1, (Grab::Gpu, Encoder::Cpu), &second).join(" ").contains("hmonitor=4242"));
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
            "#!/bin/sh\ncase \"$*\" in *libx264*) ;; *) exit 1;; esac\n\
             echo x >> \"$0.runs\"\nn=$(wc -l < \"$0.runs\")\n\
             [ $n -eq 1 ] && exec sleep 3\n[ $n -le 3 ] && exit 1\nexec sleep 60\n",
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();

        let pipeline = VideoPipeline::start(CaptureSettings {
            program: script.to_string_lossy().into_owned(),
            ..cfg(Kind::Screen, true, 1080, 0)
        })
        .await
        .expect("primeira execução");

        let runs = || std::fs::read_to_string(dir.join("ffmpeg.runs")).unwrap().lines().count();
        let deadline = Instant::now() + Duration::from_secs(25);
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
