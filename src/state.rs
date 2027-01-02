use crate::audio::{AppSound, AudioHub};
use crate::capture::{CaptureSettings, VideoPipeline};
use crate::config::AppConfig;
use crate::gamepad::{GamepadPacket, VirtualGamepadController, MAX_PADS};
use crate::input::RemoteInput;
use crate::network::{Report, Throttle};
use crate::room::Room;
use crate::setup::{Part, SetupState, Status};
use crate::sources::{self, Kind, Source};
use serde::Serialize;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;
use tokio::sync::{broadcast, oneshot, watch, Mutex, RwLock};
use webrtc::peer_connection::RTCPeerConnection;

#[derive(Debug, Clone, Serialize)]
pub struct ActiveSessionInfo {
    pub id: String,
    /// Identificação do navegador do amigo na sala.
    #[serde(skip)]
    pub guest: String,
    /// Credencial da vaga: só vai para o amigo aceito, nunca para a janela ou o log.
    #[serde(skip)]
    pub token: String,
    pub guest_name: String,
    pub connected: bool,
    /// Número do controle no jogo: 2, 3 ou 4.
    pub controller: usize,
    pub typing: Typing,
}

/// Teclado e mouse do amigo: desligado até o dono do PC liberar.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Typing {
    #[default]
    Off,
    Asked,
    On,
}

impl ActiveSessionInfo {
    fn slot(&self) -> usize {
        self.controller - 2
    }
}

/// O que o anfitrião ajusta durante a partida.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MediaState {
    pub paused: bool,
    pub audio: bool,
    pub fps: u32,
    /// Altura do vídeo; `0` é "Fonte": igual ao que está sendo mostrado.
    pub max_height: u32,
    pub source: Source,
}

impl MediaState {
    /// Internet necessária para a qualidade escolhida: cresce com os pixels e, bem menos, com os
    /// quadros, porque em 240 FPS cada quadro muda pouco.
    pub fn bitrate_kbps(&self) -> u32 {
        let (w, h) = self.source.fit(self.max_height);
        let pixels = (w * h) as f64 / (1920.0 * 1080.0);
        let rate = self.fps as f64 / 120.0;
        let kbps = 20_000.0 * pixels.powf(0.75) * rate.powf(0.6);
        (kbps as u32).clamp(4_000, 80_000) / 500 * 500
    }
}

/// Motivo pelo qual o servidor encerrou uma conexão de sinalização.
#[derive(Debug, PartialEq, Eq)]
pub enum ConnectionEnd {
    /// O mesmo convidado abriu outra conexão; esta não pode mexer mais na sessão.
    Replaced,
    SessionEnded(String),
}

pub struct ActiveConnection {
    pub id: u64,
    pub peer_connection: Arc<RTCPeerConnection>,
    end_tx: oneshot::Sender<ConnectionEnd>,
}

pub struct ActiveSession {
    pub info: ActiveSessionInfo,
    pub connection: Option<ActiveConnection>,
    /// Última conexão que caiu: só o prazo dela pode encerrar a sessão.
    last_dropped: u64,
}

/// Amigo esperando o "Aceitar".
#[derive(Debug, Clone, Serialize)]
pub struct JoinRequest {
    pub guest: String,
    pub name: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Snapshot {
    pub code: Option<String>,
    /// Ligado a pelo menos um servidor de recados: o código já funciona.
    pub online: bool,
    pub requests: Vec<JoinRequest>,
    pub sessions: Vec<ActiveSessionInfo>,
    pub media: MediaState,
    pub bitrate_kbps: u32,
    /// Menos que 1: a internet de alguém não deu conta e a qualidade foi reduzida.
    pub throttle: f64,
    pub sounds: Vec<AppSound>,
    pub setup: SetupState,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum UiEvent {
    State(Box<Snapshot>),
    /// Alguém acabou de pedir para entrar (toca o aviso).
    Knock { name: String },
    Gamepad { controller: usize, packet: GamepadPacket },
}

pub struct AppState {
    pub config: AppConfig,
    pub ui: broadcast::Sender<UiEvent>,
    /// Janelas abertas; quando chega a zero o app se encerra.
    pub windows: AtomicUsize,
    pub room: Mutex<Option<Room>>,
    /// Abrir e fechar um de cada vez: um clique rápido não pode abrir uma sala que está fechando.
    room_change: Mutex<()>,
    online: AtomicBool,
    /// Respostas do anfitrião a caminho dos amigos: (amigo, recado).
    pub decisions: broadcast::Sender<(String, Value)>,
    pub requests: RwLock<Vec<JoinRequest>>,
    pub sessions: RwLock<Vec<ActiveSession>>,
    pub gamepad: Arc<VirtualGamepadController>,
    pub capture: Arc<Mutex<Option<VideoPipeline>>>,
    pub audio: AudioHub,
    pub media: watch::Sender<MediaState>,
    pub setup: watch::Sender<SetupState>,
    pub ffmpeg: StdMutex<Option<PathBuf>>,
    pub input: RemoteInput,
    typing: [AtomicBool; MAX_PADS],
    throttle: StdMutex<Throttle>,
    next_connection: AtomicU64,
    /// Conexão que manda em cada controle agora (0 = nenhuma).
    current: [AtomicU64; MAX_PADS],
}

impl AppState {
    pub fn new(gamepad: Arc<VirtualGamepadController>, config: AppConfig) -> Self {
        let (media, _) = watch::channel(MediaState {
            paused: false,
            audio: config.audio != crate::audio::AudioSource::Off,
            fps: config.fps,
            max_height: config.max_height,
            source: main_screen(),
        });
        let input = RemoteInput::new(media.borrow().source.clone());
        let (setup, _) = watch::channel(SetupState {
            video: Status::Ready,
            controller: Status::Ready,
        });
        Self {
            ui: broadcast::channel(256).0,
            windows: AtomicUsize::new(0),
            room: Mutex::default(),
            room_change: Mutex::default(),
            online: AtomicBool::new(false),
            decisions: broadcast::channel(64).0,
            requests: RwLock::default(),
            sessions: RwLock::default(),
            gamepad,
            capture: Arc::default(),
            audio: AudioHub::new(config.audio),
            input,
            typing: Default::default(),
            throttle: StdMutex::default(),
            media,
            setup,
            ffmpeg: StdMutex::new(None),
            config,
            next_connection: AtomicU64::new(1),
            current: Default::default(),
        }
    }

    pub async fn snapshot(&self) -> Snapshot {
        Snapshot {
            code: self.room.lock().await.as_ref().map(|r| r.code.clone()),
            online: self.online.load(Ordering::SeqCst),
            requests: self.requests.read().await.clone(),
            sessions: self.sessions_info().await,
            bitrate_kbps: self.bitrate_kbps(),
            throttle: self.throttle.lock().unwrap().factor(),
            media: self.media.borrow().clone(),
            sounds: self.audio.apps.borrow().clone(),
            setup: self.setup.borrow().clone(),
        }
    }

    pub async fn emit(&self) {
        let _ = self.ui.send(UiEvent::State(Box::new(self.snapshot().await)));
    }

    // ---------------------------------------------------------------- sala

    pub async fn open_room(self: &Arc<Self>) {
        let _turn = self.room_change.lock().await;
        if self.room.lock().await.is_some() {
            return;
        }
        let room = Room::open(Arc::clone(self)).await;
        *self.room.lock().await = Some(room);
        self.emit().await;
    }

    /// Fecha a sala: o código deixa de valer e todos saem.
    pub async fn close_room(&self) {
        let _turn = self.room_change.lock().await;
        self.stop_all_sessions("Seu amigo encerrou a partida.").await;
        for r in self.requests.write().await.drain(..) {
            self.reply(&r.guest, json!({"type": "rejected", "reason": "Seu amigo fechou a sala."}));
        }
        // Dá tempo de os avisos saírem antes de desligar os servidores
        tokio::time::sleep(Duration::from_millis(300)).await;
        *self.room.lock().await = None;
        self.online.store(false, Ordering::SeqCst);
        self.media.send_modify(|m| m.paused = false);
        self.emit().await;
    }

    pub fn set_online(self: &Arc<Self>, online: bool) {
        if self.online.swap(online, Ordering::SeqCst) != online {
            let state = Arc::clone(self);
            tokio::spawn(async move { state.emit().await });
        }
    }

    fn reply(&self, guest: &str, msg: Value) {
        let _ = self.decisions.send((guest.to_string(), msg));
    }

    pub fn notify_request(&self, name: &str) {
        let _ = self.ui.send(UiEvent::Knock { name: name.to_string() });
    }

    pub async fn remove_request(&self, guest: &str) -> Option<JoinRequest> {
        let removed = {
            let mut list = self.requests.write().await;
            let pos = list.iter().position(|r| r.guest == guest)?;
            list.remove(pos)
        };
        self.emit().await;
        Some(removed)
    }

    pub async fn accept(self: &Arc<Self>, guest: &str) -> Result<(), &'static str> {
        if self.sessions.read().await.len() >= self.config.max_guests {
            return Err("A sala está cheia. Tire alguém antes de aceitar.");
        }
        let request = self.remove_request(guest).await.ok_or("Essa pessoa desistiu.")?;
        let info = ActiveSessionInfo {
            id: uuid::Uuid::new_v4().to_string(),
            guest: request.guest.clone(),
            token: uuid::Uuid::new_v4().to_string(),
            guest_name: request.name,
            connected: false,
            controller: 0, // definido pela vaga
            typing: Typing::Off,
        };
        let info = self.start_session(info).await.ok_or("A sala está cheia.")?;
        self.reply(guest, json!({"type": "accepted", "token": info.token}));
        // Aceito que nunca chega a conectar não pode ocupar a vaga para sempre
        let (state, id) = (Arc::clone(self), info.id.clone());
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(90)).await;
            state
                .stop_sessions("A conexão não fechou a tempo.", |s| {
                    s.info.id == id && s.connection.is_none() && s.last_dropped == 0
                })
                .await;
        });
        // Adianta a captura enquanto o amigo se conecta: ele entra um segundo antes
        let state = Arc::clone(self);
        tokio::spawn(async move {
            let _ = state.ensure_capture().await;
            // Se ele desistiu nesse meio-tempo, não deixa a tela sendo lida à toa
            if state.sessions.read().await.is_empty() {
                if let Some(p) = state.capture.lock().await.take() {
                    p.stop().await;
                }
            }
        });
        self.emit().await;
        Ok(())
    }

    pub async fn reject(&self, guest: &str) {
        if self.remove_request(guest).await.is_some() {
            self.reply(guest, json!({"type": "rejected", "reason": "Seu amigo não pode jogar agora."}));
        }
    }

    pub async fn token_of_guest(&self, guest: &str) -> Option<String> {
        let sessions = self.sessions.read().await;
        sessions.iter().find(|s| s.info.guest == guest).map(|s| s.info.token.clone())
    }

    pub async fn has_token(&self, token: &str) -> bool {
        self.sessions.read().await.iter().any(|s| s.info.token == token)
    }

    /// Terminou de instalar algo com a partida já em andamento: põe para funcionar na hora.
    pub async fn setup_finished(&self, part: Part) {
        match part {
            Part::Controller => {
                for s in self.sessions.read().await.iter() {
                    self.gamepad.plug_in(s.info.slot());
                }
            }
            // Quem entrou antes do vídeo existir refaz a conexão
            Part::Video => {
                for s in self.sessions.read().await.iter() {
                    self.reply(&s.info.guest, json!({"type": "retry"}));
                }
            }
        }
    }

    pub async fn sessions_info(&self) -> Vec<ActiveSessionInfo> {
        let mut list: Vec<_> = self.sessions.read().await.iter().map(|s| s.info.clone()).collect();
        list.sort_by_key(|s| s.controller);
        list
    }

    /// Ocupa a primeira vaga livre e pluga o controle dela. `None` se a sala está cheia.
    pub async fn start_session(&self, mut info: ActiveSessionInfo) -> Option<ActiveSessionInfo> {
        let mut sessions = self.sessions.write().await;
        let slot = (0..self.config.max_guests)
            .find(|slot| !sessions.iter().any(|s| s.info.slot() == *slot))?;
        info.controller = slot + 2;
        self.gamepad.plug_in(slot);
        sessions.push(ActiveSession {
            info: info.clone(),
            connection: None,
            last_dropped: 0,
        });
        Some(info)
    }

    /// Torna esta a conexão corrente da sessão e avisa a anterior de que foi substituída.
    /// Devolve o id da conexão e a vaga, ou `None` se o token não é de nenhuma sessão.
    pub async fn attach_connection(
        &self,
        token: &str,
        pc: &Arc<RTCPeerConnection>,
    ) -> Option<(u64, usize, oneshot::Receiver<ConnectionEnd>)> {
        let mut sessions = self.sessions.write().await;
        let session = sessions.iter_mut().find(|s| s.info.token == token)?;

        let id = self.next_connection.fetch_add(1, Ordering::SeqCst);
        let slot = session.info.slot();
        let (end_tx, end_rx) = oneshot::channel();
        let old = session.connection.replace(ActiveConnection {
            id,
            peer_connection: Arc::clone(pc),
            end_tx,
        });
        session.info.connected = false;
        self.current[slot].store(id, Ordering::SeqCst);
        self.gamepad.neutralize(slot);
        if let Some(old) = old {
            // A própria conexão antiga fecha seu PeerConnection ao receber o aviso
            let _ = old.end_tx.send(ConnectionEnd::Replaced);
        }
        Some((id, slot, end_rx))
    }

    pub fn is_current_connection(&self, id: u64) -> bool {
        self.current.iter().any(|c| c.load(Ordering::SeqCst) == id)
    }

    pub async fn mark_connected(&self, id: u64) {
        for s in self.sessions.write().await.iter_mut() {
            if s.connection.as_ref().is_some_and(|c| c.id == id) {
                s.info.connected = true;
            }
        }
        self.emit().await;
    }

    /// Queda involuntária: solta os botões e mantém a autorização por `reconnect_secs`.
    /// Uma conexão que já foi substituída não altera nada.
    pub async fn detach_connection(self: &Arc<Self>, id: u64) {
        {
            let mut sessions = self.sessions.write().await;
            let Some(s) = sessions
                .iter_mut()
                .find(|s| s.connection.as_ref().is_some_and(|c| c.id == id))
            else {
                return;
            };
            s.connection = None;
            s.info.connected = false;
            s.last_dropped = id;
            self.current[s.info.slot()].store(0, Ordering::SeqCst);
            self.gamepad.neutralize(s.info.slot());
            self.input.release(s.info.slot());
        }
        self.emit().await;

        let state = Arc::clone(self);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(state.config.reconnect_secs)).await;
            state
                .stop_sessions("O convidado desconectou.", |s| {
                    s.connection.is_none() && s.last_dropped == id
                })
                .await;
        });
    }

    /// O amigo clicou em Sair: encerra sem esperar o prazo de reconexão.
    pub async fn leave_by_token(&self, token: &str) {
        self.stop_sessions("Você saiu.", |s| s.info.token == token).await;
    }

    pub async fn stop_session(&self, session_id: &str, reason: &str) -> bool {
        self.stop_sessions(reason, |s| s.info.id == session_id).await
    }

    pub async fn stop_all_sessions(&self, reason: &str) -> bool {
        self.stop_sessions(reason, |_| true).await
    }

    async fn stop_sessions(
        &self,
        reason: &str,
        should_stop: impl Fn(&ActiveSession) -> bool,
    ) -> bool {
        let stopped: Vec<ActiveSession> = {
            let mut sessions = self.sessions.write().await;
            let (stopped, kept) = std::mem::take(&mut *sessions)
                .into_iter()
                .partition(|s| should_stop(s));
            *sessions = kept;
            for s in &stopped {
                // Solta e despluga o controle antes de qualquer espera
                self.current[s.info.slot()].store(0, Ordering::SeqCst);
                self.gamepad.unplug(s.info.slot());
                self.stop_typing(s.info.slot());
            }
            stopped
        };
        if stopped.is_empty() {
            return false;
        }

        let mut closing = Vec::new();
        for conn in stopped.into_iter().filter_map(|s| s.connection) {
            let _ = conn
                .end_tx
                .send(ConnectionEnd::SessionEnded(reason.to_string()));
            let pc = conn.peer_connection;
            closing.push(tokio::spawn(async move {
                let _ = tokio::time::timeout(Duration::from_secs(2), pc.close()).await;
            }));
        }
        for c in closing {
            let _ = c.await;
        }

        let pipeline = {
            let mut cap = self.capture.lock().await;
            // Com alguém ainda na sala, a captura continua para os outros
            if self.sessions.read().await.is_empty() {
                cap.take()
            } else {
                None
            }
        };
        if let Some(p) = pipeline {
            p.stop().await;
        }
        self.emit().await;
        true
    }

    // ---------------------------------------------------------------- teclado e mouse

    pub fn can_type(&self, slot: usize) -> bool {
        self.typing[slot].load(Ordering::SeqCst)
    }

    fn stop_typing(&self, slot: usize) {
        self.typing[slot].store(false, Ordering::SeqCst);
        self.input.release(slot);
    }

    /// O amigo pediu. Só vira aviso na tela do dono; nada é liberado aqui.
    pub async fn ask_typing(&self, token: &str) {
        let mut name = None;
        for s in self.sessions.write().await.iter_mut() {
            if s.info.token == token && s.info.typing == Typing::Off {
                s.info.typing = Typing::Asked;
                name = Some(s.info.guest_name.clone());
            }
        }
        if let Some(name) = name {
            self.notify_request(&name);
            self.emit().await;
        }
    }

    pub async fn set_typing(&self, session_id: &str, on: bool) {
        for s in self.sessions.write().await.iter_mut().filter(|s| s.info.id == session_id) {
            s.info.typing = if on { Typing::On } else { Typing::Off };
            if on {
                self.typing[s.info.slot()].store(true, Ordering::SeqCst);
            } else {
                self.stop_typing(s.info.slot());
            }
            self.reply(&s.info.guest, json!({"type": "input", "on": on}));
        }
        self.emit().await;
    }

    // ---------------------------------------------------------------- qualidade conforme a internet

    fn bitrate_kbps(&self) -> u32 {
        let full = self.media.borrow().bitrate_kbps() as f64;
        (full * self.throttle.lock().unwrap().factor()).max(2_000.0) as u32
    }

    pub async fn network_report(&self, slot: usize, report: Report) {
        if self.media.borrow().paused {
            return;
        }
        let changed = self.throttle.lock().unwrap().hear(slot, report, std::time::Instant::now());
        if !changed {
            return;
        }
        let kbps = self.bitrate_kbps();
        tracing::info!("Internet: vídeo agora em {} Mbps.", kbps / 1000);
        let settings = self.capture_settings();
        if let Some(pipeline) = self.capture.lock().await.as_ref() {
            pipeline.reconfigure(|s| *s = settings).await;
        }
        self.emit().await;
    }

    pub fn capture_settings(&self) -> CaptureSettings {
        let m = self.media.borrow();
        CaptureSettings {
            program: self.ffmpeg.lock().unwrap().as_ref().map_or_else(
                || "ffmpeg".to_string(),
                |p| p.to_string_lossy().into_owned(),
            ),
            fps: m.fps,
            bitrate: format!("{}k", self.bitrate_kbps()),
            source: m.source.clone(),
            max_height: m.max_height,
            blank: m.paused,
        }
    }

    pub async fn refresh_sounds(&self) {
        // Conversar com o Windows pode demorar: não segura as outras tarefas
        tokio::task::block_in_place(|| self.audio.refresh());
    }

    /// Acompanha programas que abrem e fecham enquanto a sala existe.
    pub fn watch_sounds(self: &Arc<Self>) {
        let state = Arc::clone(self);
        tokio::spawn(async move {
            let mut changed = state.audio.apps.subscribe();
            let mut tick = tokio::time::interval(Duration::from_millis(1000));
            loop {
                tokio::select! {
                    _ = tick.tick() => {
                        if state.room.lock().await.is_some() {
                            state.refresh_sounds().await;
                        }
                    }
                    Ok(()) = changed.changed() => state.emit().await,
                }
            }
        });
    }

    /// Liga a captura se ainda não estiver ligada.
    pub async fn ensure_capture(&self) -> Result<(), String> {
        let mut capture = self.capture.lock().await;
        if capture.is_none() {
            *capture = Some(VideoPipeline::start(self.capture_settings()).await?);
        }
        Ok(())
    }

    /// Aplica um ajuste do anfitrião. A pausa corta controle e som antes de trocar a imagem.
    pub async fn change_media(&self, change: impl FnOnce(&mut MediaState)) {
        let before = self.media.borrow().clone();
        self.media.send_modify(change);
        let after = self.media.borrow().clone();

        self.audio.set_muted(after.paused || !after.audio);
        if before.source != after.source {
            self.input.aim(after.source.clone());
            self.throttle.lock().unwrap().restart();
            let window = after.source.kind == Kind::Window;
            self.audio.follow(window.then(|| after.source.exe.clone()));
            self.refresh_sounds().await;
        }
        if after.paused {
            for slot in 0..MAX_PADS {
                self.gamepad.neutralize(slot);
                self.input.release(slot);
            }
        }
        let picture = |m: &MediaState| (m.paused, m.fps, m.source.clone(), m.max_height);
        if picture(&before) != picture(&after) {
            if let Some(pipeline) = self.capture.lock().await.as_ref() {
                let settings = self.capture_settings();
                pipeline.reconfigure(|s| *s = settings).await;
            }
        }
        self.emit().await;
    }
}

/// Ponto de partida até a pessoa escolher outra coisa.
fn main_screen() -> Source {
    let list = sources::sources();
    list.iter().find(|s| s.primary).or(list.first()).cloned().unwrap_or(Source {
        kind: Kind::Screen,
        id: 0,
        title: "Tela 1".into(),
        width: 1920,
        height: 1080,
        primary: true,
        hz: None,
        exe: String::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn state_with_session(reconnect_secs: u64) -> Arc<AppState> {
        let config = AppConfig {
            reconnect_secs,
            ..Default::default()
        };
        let state = Arc::new(AppState::new(Arc::new(VirtualGamepadController::new()), config));
        state
            .start_session(ActiveSessionInfo {
                id: "s1".into(),
                guest: "g1".into(),
                token: "token-secreto".into(),
                guest_name: "Ana".into(),
                connected: false,
                controller: 0,
                typing: Typing::Off,
            })
            .await
            .expect("há vaga");
        state
    }

    async fn peer() -> Arc<RTCPeerConnection> {
        let api = crate::rtc::build_webrtc_api().unwrap();
        Arc::new(api.new_peer_connection(Default::default()).await.unwrap())
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn replaced_connection_cannot_end_the_new_one() {
        let state = state_with_session(1).await;
        let (a, _, a_end) = state.attach_connection("token-secreto", &peer().await).await.unwrap();
        let (b, _, _b_end) = state.attach_connection("token-secreto", &peer().await).await.unwrap();
        assert_eq!(a_end.await.unwrap(), ConnectionEnd::Replaced);

        // Limpeza atrasada de A, inclusive após o prazo de reconexão
        state.detach_connection(a).await;
        
        tokio::time::sleep(Duration::from_millis(1300)).await;
        assert!(state.is_current_connection(b));
        assert!(!state.sessions_info().await.is_empty());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn drop_keeps_authorization_for_the_grace_period_only() {
        let state = state_with_session(1).await;
        let (a, _, _e) = state.attach_connection("token-secreto", &peer().await).await.unwrap();
        state.detach_connection(a).await;
        let (b, _, _e) = state
            .attach_connection("token-secreto", &peer().await)
            .await
            .expect("deve poder voltar dentro do prazo");
        tokio::time::sleep(Duration::from_millis(1300)).await;
        assert!(!state.sessions_info().await.is_empty(), "o prazo de A não vale para B");

        state.detach_connection(b).await;
        tokio::time::sleep(Duration::from_millis(1300)).await;
        assert!(state.sessions_info().await.is_empty());
        assert!(state.attach_connection("token-secreto", &peer().await).await.is_none());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn stop_and_leave_revoke_immediately() {
        let state = state_with_session(60).await;
        let (_, _, end) = state.attach_connection("token-secreto", &peer().await).await.unwrap();
        assert!(state.attach_connection("outro", &peer().await).await.is_none());
        assert!(state.stop_all_sessions("fim").await);
        assert_eq!(end.await.unwrap(), ConnectionEnd::SessionEnded("fim".into()));
        assert!(state.attach_connection("token-secreto", &peer().await).await.is_none());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn events_never_carry_the_session_token() {
        let state = state_with_session(1).await;
        let json = serde_json::to_string(&state.snapshot().await).unwrap();
        assert!(json.contains("Ana") && !json.contains("token"), "{json}");
    }

    fn guest(name: &str) -> ActiveSessionInfo {
        ActiveSessionInfo {
            id: name.into(),
            guest: name.into(),
            token: format!("token-{name}"),
            guest_name: name.into(),
            connected: false,
            controller: 0,
            typing: Typing::Off,
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn room_holds_three_and_reuses_the_freed_seat() {
        let state = state_with_session(60).await;
        let bia = state.start_session(guest("bia")).await.unwrap();
        let caio = state.start_session(guest("caio")).await.unwrap();
        assert_eq!((bia.controller, caio.controller), (3, 4));
        assert!(state.start_session(guest("davi")).await.is_none());

        let (caio_conn, slot, mut caio_end) =
            state.attach_connection("token-caio", &peer().await).await.unwrap();
        assert_eq!(slot, 2);

        // Sai quem está no meio; os outros nem percebem
        assert!(state.stop_session("bia", "fim").await);
        assert!(state.is_current_connection(caio_conn));
        assert!(caio_end.try_recv().is_err());
        let davi = state.start_session(guest("davi")).await.unwrap();
        assert_eq!(davi.controller, 3);
        assert_eq!(state.sessions_info().await.len(), 3);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn pause_survives_until_the_host_resumes() {
        let state = state_with_session(60).await;
        state.change_media(|m| m.paused = true).await;
        assert!(state.capture_settings().blank);
        state.stop_all_sessions("fim").await;
        state.start_session(guest("bia")).await.unwrap();
        assert!(state.capture_settings().blank, "trocar de convidado não pode mostrar a tela");
        state.change_media(|m| m.paused = false).await;
        assert!(!state.capture_settings().blank);
    }

    async fn knock(state: &AppState, guest: &str) {
        state.requests.write().await.push(JoinRequest {
            guest: guest.into(),
            name: guest.into(),
        });
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn accept_gives_a_private_token_and_full_room_keeps_the_queue() {
        let state = state_with_session(60).await;
        let mut replies = state.decisions.subscribe();
        for g in ["bia", "caio", "davi"] {
            knock(&state, g).await;
        }
        state.accept("bia").await.unwrap();
        let (to, msg) = replies.recv().await.unwrap();
        assert_eq!((to.as_str(), msg["type"].as_str()), ("bia", Some("accepted")));
        assert_eq!(state.token_of_guest("bia").await.as_deref(), msg["token"].as_str());
        state.accept("caio").await.unwrap();
        assert!(state.accept("davi").await.is_err());
        assert_eq!(state.requests.read().await.len(), 1, "o pedido continua na fila");
        state.reject("davi").await;
        assert!(state.accept("davi").await.is_err());

        let token = state.token_of_guest("bia").await.unwrap();
        state.leave_by_token(&token).await;
        assert!(!state.has_token(&token).await);
        assert_eq!(state.sessions_info().await.len(), 2);
    }

    #[test]
    fn bitrate_follows_the_picture() {
        let m = |height, fps| {
            let mut source = main_screen();
            (source.width, source.height) = (3840, 2160);
            MediaState { paused: false, audio: true, fps, max_height: height, source }.bitrate_kbps()
        };
        assert_eq!(m(1080, 120), 20_000);
        assert!(m(720, 120) < 12_000 && m(720, 120) > 8_000);
        assert!(m(1440, 120) > 28_000 && m(0, 120) > m(1440, 120));
        assert!(m(1080, 240) > 28_000 && m(1080, 240) < 40_000);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn typing_needs_the_owner_and_ends_with_the_seat() {
        let state = state_with_session(60).await;
        let mut replies = state.decisions.subscribe();
        assert!(!state.can_type(0));
        state.ask_typing("outro token").await;
        assert_eq!(state.sessions_info().await[0].typing, Typing::Off);
        state.ask_typing("token-secreto").await;
        assert_eq!(state.sessions_info().await[0].typing, Typing::Asked);
        assert!(!state.can_type(0), "pedir não libera");
        state.set_typing("s1", true).await;
        assert!(state.can_type(0) && !state.can_type(1));
        assert_eq!(replies.recv().await.unwrap().1, json!({"type": "input", "on": true}));
        state.stop_session("s1", "fim").await;
        assert!(!state.can_type(0), "a vaga seguinte não herda a permissão");
    }
}
