//! Som separado por programa. Cada programa com som ganha uma faixa própria (WASAPI por processo,
//! em Opus): quem mostra escolhe quais saem do PC, e cada amigo escolhe quais quer ouvir.
use bytes::Bytes;
use crate::sources::{self, is_private_sound, SoundApp};
use serde::Serialize;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::thread;
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, watch, RwLock};
use tracing::{debug, info, warn};
use webrtc::rtp::header::Header;
use webrtc::rtp::packet::Packet;
use webrtc::track::track_local::track_local_static_rtp::TrackLocalStaticRTP;
use webrtc::track::track_local::TrackLocalWriter;

pub const SAMPLE_RATE: usize = 48_000;
pub const CHANNELS: usize = 2;
/// Blocos de 10 ms: metade do usual em chamadas, para somar menos atraso.
pub const FRAME: usize = SAMPLE_RATE / 100;
/// Alto de propósito: perto do vídeo é pouco, e música e efeitos saem sem perda audível.
const BITRATE: i32 = 320_000;
/// Faixas combinadas de início com o navegador; cada programa ligado ocupa uma.
pub const SLOTS: usize = 6;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioSource {
    /// Programas de verdade.
    System,
    /// Um tom por programa fictício, para testes.
    Tone,
    Off,
}

pub struct OpusEncoder(*mut unsafe_libopus::OpusEncoder);

impl OpusEncoder {
    pub fn new() -> Result<Self, String> {
        let mut error = 0;
        // SAFETY: parâmetros válidos pela documentação da libopus; o ponteiro é checado abaixo.
        let ptr = unsafe {
            unsafe_libopus::opus_encoder_create(
                SAMPLE_RATE as i32,
                CHANNELS as i32,
                unsafe_libopus::OPUS_APPLICATION_RESTRICTED_LOWDELAY,
                &mut error,
            )
        };
        if ptr.is_null() || error != 0 {
            return Err(format!("Opus não iniciou (código {error})"));
        }
        // SAFETY: `ptr` é um encoder válido e cada pedido recebe um i32, como a API exige.
        unsafe {
            unsafe_libopus::opus_encoder_ctl!(ptr, unsafe_libopus::OPUS_SET_BITRATE_REQUEST, BITRATE);
            unsafe_libopus::opus_encoder_ctl!(ptr, unsafe_libopus::OPUS_SET_COMPLEXITY_REQUEST, 10);
        }
        Ok(Self(ptr))
    }

    /// `pcm` precisa ter exatamente um bloco intercalado (`FRAME * CHANNELS`).
    pub fn encode(&mut self, pcm: &[f32]) -> Result<Bytes, String> {
        assert_eq!(pcm.len(), FRAME * CHANNELS);
        let mut out = [0u8; 1275];
        // SAFETY: os tamanhos informados são os dos buffers passados.
        let n = unsafe {
            unsafe_libopus::opus_encode_float(
                self.0,
                pcm.as_ptr(),
                FRAME as i32,
                out.as_mut_ptr(),
                out.len() as i32,
            )
        };
        if n < 0 {
            return Err(format!("Opus falhou (código {n})"));
        }
        Ok(Bytes::copy_from_slice(&out[..n as usize]))
    }
}

impl Drop for OpusEncoder {
    fn drop(&mut self) {
        // SAFETY: o ponteiro veio de `opus_encoder_create` e só é liberado aqui.
        unsafe { unsafe_libopus::opus_encoder_destroy(self.0) }
    }
}

/// Junta amostras soltas em blocos de 10 ms e mantém o relógio RTP fiel ao tempo real, inclusive
/// depois de silêncio (o Windows não entrega nada enquanto nada toca).
struct Framer {
    samples: Vec<f32>,
    timestamp: u32,
    last_at: Option<Instant>,
}

impl Framer {
    fn new() -> Self {
        Self {
            samples: Vec::with_capacity(FRAME * CHANNELS * 4),
            timestamp: 0,
            last_at: None,
        }
    }

    /// Devolve os blocos completos com o timestamp de cada um.
    fn push(&mut self, pcm: &[f32], now: Instant) -> Vec<(u32, Vec<f32>)> {
        if let Some(last) = self.last_at {
            let gap = now.saturating_duration_since(last);
            if gap > Duration::from_millis(100) {
                self.samples.clear();
                self.timestamp = self
                    .timestamp
                    .wrapping_add((gap.as_millis() as u32).wrapping_mul(SAMPLE_RATE as u32 / 1000));
            }
        }
        self.last_at = Some(now);
        self.samples.extend_from_slice(pcm);
        let size = FRAME * CHANNELS;
        let mut out = Vec::new();
        while self.samples.len() >= size {
            out.push((self.timestamp, self.samples.drain(..size).collect()));
            self.timestamp = self.timestamp.wrapping_add(FRAME as u32);
        }
        out
    }
}

/// Uma faixa combinada com o navegador. Programas entram e saem dela, mas para quem ouve é sempre o
/// mesmo fluxo: numeração e relógio seguem contínuos, senão os pacotes novos pareceriam velhos.
#[derive(Default)]
struct Lane {
    tracks: RwLock<Vec<Arc<TrackLocalStaticRTP>>>,
    clock: StdMutex<LaneClock>,
}

#[derive(Default)]
struct LaneClock {
    sequence: u16,
    timestamp: u32,
    at: Option<Instant>,
}

impl LaneClock {
    /// Quanto somar ao relógio de uma captura que começa agora.
    fn offset(&self, now: Instant) -> u32 {
        let gap = self.at.map_or(0, |at| now.saturating_duration_since(at).as_millis() as u32);
        self.timestamp.wrapping_add(gap.max(10).wrapping_mul(SAMPLE_RATE as u32 / 1000))
    }

    fn stamp(&mut self, timestamp: u32, now: Instant) -> u16 {
        self.sequence = self.sequence.wrapping_add(1);
        self.timestamp = timestamp;
        self.at = Some(now);
        self.sequence
    }
}

/// Programa na lista de quem mostra.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AppSound {
    pub exe: String,
    pub name: String,
    /// O dono do PC deixa este som sair.
    pub on: bool,
    /// Faixa em uso, quando está sendo enviado.
    pub slot: Option<usize>,
}

struct Running {
    exe: String,
    pid: u32,
    stop: Arc<AtomicBool>,
}

#[derive(Default)]
struct Control {
    /// O que o dono escolheu na mão; o resto segue a regra automática.
    choices: HashMap<String, bool>,
    /// Mostrando uma janela: só o som dela sai sozinho.
    window_exe: Option<String>,
    running: [Option<Running>; SLOTS],
    listeners: usize,
}

pub struct AudioHub {
    source: AudioSource,
    lanes: [Arc<Lane>; SLOTS],
    muted: Arc<AtomicBool>,
    control: StdMutex<Control>,
    pub apps: watch::Sender<Vec<AppSound>>,
}

/// Este Windows não separa o som por programa (anterior ao 10 versão 2004).
static ONLY_SYSTEM: AtomicBool = AtomicBool::new(false);
const WHOLE_PC: &str = "*";

impl AudioHub {
    pub fn new(source: AudioSource) -> Self {
        Self {
            source,
            lanes: Default::default(),
            muted: Arc::default(),
            control: StdMutex::default(),
            apps: watch::channel(Vec::new()).0,
        }
    }

    /// Com mudo, nada é codificado nem enviado.
    pub fn set_muted(&self, muted: bool) {
        self.muted.store(muted, Ordering::SeqCst);
    }

    /// Trocou o que está sendo mostrado: as escolhas antigas não valem para a fonte nova.
    pub fn follow(&self, window_exe: Option<String>) {
        let mut c = self.control.lock().unwrap();
        c.choices.clear();
        c.window_exe = window_exe;
    }

    pub fn choose(&self, exe: &str, on: bool) {
        self.control.lock().unwrap().choices.insert(exe.to_string(), on);
    }

    fn is_on(c: &Control, exe: &str) -> bool {
        if let Some(on) = c.choices.get(exe) {
            return *on;
        }
        match &c.window_exe {
            Some(window) => window == exe,
            None => !is_private_sound(exe),
        }
    }

    /// Lista os programas, liga e desliga capturas. Chamado a cada segundo e após cada escolha.
    pub fn refresh(&self) {
        if self.source == AudioSource::Off {
            return;
        }
        let found = if ONLY_SYSTEM.load(Ordering::SeqCst) {
            Ok(vec![SoundApp {
                exe: WHOLE_PC.into(),
                name: "Som do PC inteiro".into(),
                pid: 0,
            }])
        } else {
            sources::sound_apps()
        };
        let found = match found {
            Ok(f) => f,
            Err(e) => return debug!("Lista de sons indisponível: {e}"),
        };
        let mut c = self.control.lock().unwrap();
        let wanted: Vec<&SoundApp> = found.iter().filter(|a| Self::is_on(&c, &a.exe)).collect();

        for slot in c.running.iter_mut() {
            let keep = slot.as_ref().is_none_or(|r| wanted.iter().any(|a| a.exe == r.exe && a.pid == r.pid));
            if !keep {
                slot.take().unwrap().stop.store(true, Ordering::SeqCst);
            }
        }
        if c.listeners == 0 {
            for r in c.running.iter_mut().filter_map(Option::take) {
                r.stop.store(true, Ordering::SeqCst);
            }
        } else {
            for app in wanted {
                let already = c.running.iter().flatten().any(|r| r.exe == app.exe);
                let free = c.running.iter().position(Option::is_none);
                if let (false, Some(i)) = (already, free) {
                    let stop = Arc::new(AtomicBool::new(false));
                    let (lane, muted) = (Arc::clone(&self.lanes[i]), Arc::clone(&self.muted));
                    spawn_capture(self.source, app.clone(), lane, muted, Arc::clone(&stop));
                    c.running[i] = Some(Running {
                        exe: app.exe.clone(),
                        pid: app.pid,
                        stop,
                    });
                }
            }
        }
        let view: Vec<AppSound> = found
            .iter()
            .map(|a| AppSound {
                exe: a.exe.clone(),
                name: a.name.clone(),
                on: Self::is_on(&c, &a.exe),
                slot: c.running.iter().position(|r| r.as_ref().is_some_and(|r| r.exe == a.exe)),
            })
            .collect();
        drop(c);
        self.apps.send_if_modified(|old| {
            let changed = *old != view;
            *old = view;
            changed
        });
    }

    pub async fn add_listener(&self, tracks: &[Arc<TrackLocalStaticRTP>]) {
        for (lane, track) in self.lanes.iter().zip(tracks) {
            lane.tracks.write().await.push(Arc::clone(track));
        }
        self.control.lock().unwrap().listeners += 1;
    }

    pub async fn remove_listener(&self, tracks: &[Arc<TrackLocalStaticRTP>]) {
        for (lane, track) in self.lanes.iter().zip(tracks) {
            lane.tracks.write().await.retain(|t| !Arc::ptr_eq(t, track));
        }
        self.control.lock().unwrap().listeners -= 1;
    }
}

/// Faixas que o amigo pode ouvir agora, com o nome de cada programa.
pub fn audible(apps: &[AppSound]) -> Vec<(usize, String)> {
    let mut list: Vec<_> = apps.iter().filter_map(|a| Some((a.slot?, a.name.clone()))).collect();
    list.sort();
    list
}

fn spawn_capture(
    source: AudioSource,
    app: SoundApp,
    lane: Arc<Lane>,
    muted: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
) {
    // Fila curta: se a rede travar, perder 80 ms de som é melhor que acumular atraso
    let (tx, mut rx) = mpsc::channel::<(u32, Bytes)>(8);

    // `refresh` roda fora das tarefas do tokio, mas sempre dentro do runtime
    tokio::runtime::Handle::current().spawn(async move {
        let offset = lane.clock.lock().unwrap().offset(Instant::now());
        while let Some((timestamp, payload)) = rx.recv().await {
            let timestamp = timestamp.wrapping_add(offset);
            let sequence_number = lane.clock.lock().unwrap().stamp(timestamp, Instant::now());
            let packet = Packet {
                header: Header {
                    version: 2,
                    sequence_number,
                    timestamp,
                    ..Default::default()
                },
                payload,
            };
            for track in lane.tracks.read().await.iter() {
                let _ = track.write_rtp(&packet).await;
            }
        }
    });

    let spawned = thread::Builder::new()
        .name("som".into())
        .spawn(move || {
            let mut encoder = match OpusEncoder::new() {
                Ok(e) => e,
                Err(e) => return warn!("Som indisponível: {e}"),
            };
            keep_on_time();
            let mut framer = Framer::new();
            let mut silent = 0u32;
            let mut on_pcm = |pcm: &[f32]| {
                for (timestamp, block) in framer.push(pcm, Instant::now()) {
                    silent = if block.iter().all(|v| v.abs() < 1e-5) { silent + 1 } else { 0 };
                    // Programa aberto mas calado há meio segundo não gasta internet
                    if silent > 50 || muted.load(Ordering::SeqCst) {
                        continue;
                    }
                    match encoder.encode(&block) {
                        Ok(data) => drop(tx.try_send((timestamp, data))),
                        Err(e) => warn!("{e}"),
                    }
                }
            };
            info!("Enviando o som de {}.", app.name);
            while !stop.load(Ordering::SeqCst) {
                let result = match source {
                    AudioSource::Tone => play_tone(app.pid as f32, &stop, &mut on_pcm),
                    _ if app.exe == WHOLE_PC => capture_windows_sound(None, &stop, &mut on_pcm),
                    _ => capture_windows_sound(Some(app.pid), &stop, &mut on_pcm),
                };
                if let Err(e) = result {
                    warn!("Som de {} interrompido: {e}", app.name);
                    thread::sleep(Duration::from_secs(1));
                }
            }
            info!("Parou o som de {}.", app.name);
        });
    if let Err(e) = spawned {
        warn!("Som indisponível: {e}");
    }
}

/// O jogo ocupa o processador, e som atrasado estala: esta thread passa na frente.
fn keep_on_time() {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Threading::{
            GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_TIME_CRITICAL,
        };
        // SAFETY: ajuste da própria thread, que passa quase todo o tempo esperando.
        unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL) };
    }
}

fn play_tone(hz: f32, stop: &AtomicBool, on_pcm: &mut dyn FnMut(&[f32])) -> Result<(), String> {
    let start = Instant::now();
    let mut n = 0usize;
    while !stop.load(Ordering::SeqCst) {
        let block: Vec<f32> = (n * FRAME..(n + 1) * FRAME)
            .flat_map(|i| {
                // Recomeça a cada segundo: a conta em f32 perderia precisão
                let t = (i % SAMPLE_RATE) as f32 / SAMPLE_RATE as f32;
                let v = (t * hz * std::f32::consts::TAU).sin() * 0.2;
                // Um lado mais baixo que o outro: o teste confere que chega em estéreo
                [v, v * 0.25]
            })
            .collect();
        on_pcm(&block);
        n += 1;
        let next = start + Duration::from_millis(10 * n as u64);
        thread::sleep(next.saturating_duration_since(Instant::now()));
    }
    Ok(())
}

#[cfg(not(windows))]
fn capture_windows_sound(
    _: Option<u32>,
    _: &AtomicBool,
    _: &mut dyn FnMut(&[f32]),
) -> Result<(), String> {
    Err("captura de som só existe no Windows".into())
}

/// `pid` captura só aquele programa (e os processos filhos); sem ele, o PC inteiro.
#[cfg(windows)]
fn capture_windows_sound(
    pid: Option<u32>,
    stop: &AtomicBool,
    on_pcm: &mut dyn FnMut(&[f32]),
) -> Result<(), String> {
    use wasapi::{AudioClient, DeviceEnumerator, Direction, SampleType, StreamMode, WaveFormat};
    let text = |e: wasapi::WasapiError| e.to_string();

    // Pode já estar iniciado nesta thread, após uma tentativa anterior
    // (a função indicada no aviso exigiria depender direto do windows-core)
    #[allow(deprecated)]
    let _ = wasapi::initialize_mta();
    let format = WaveFormat::new(32, 32, SampleType::Float, SAMPLE_RATE, CHANNELS, None);
    let mode = StreamMode::EventsShared {
        autoconvert: true,
        buffer_duration_hns: 0,
    };
    let enumerator = DeviceEnumerator::new().map_err(text)?;
    let default_id = || {
        enumerator
            .get_default_device(Direction::Render)
            .and_then(|d| d.get_id())
    };
    let started_on = default_id().ok();
    let mut client = match pid {
        Some(pid) => {
            let opened = AudioClient::new_application_loopback_client(pid, true).join();
            opened.inspect_err(|_| {
                info!("Este Windows não separa o som por programa; enviando tudo junto.");
                ONLY_SYSTEM.store(true, Ordering::SeqCst);
            })
        }
        // Abrir uma saída no sentido de captura é o modo loopback
        None => enumerator
            .get_default_device(Direction::Render)
            .and_then(|d| d.get_iaudioclient()),
    }
    .map_err(text)?;
    client
        .initialize_client(&format, Direction::Capture, mode, None)
        .map_err(text)?;
    let event = client.set_get_eventhandle().map_err(text)?;
    let capture = client.get_audiocaptureclient().map_err(text)?;
    client.start_stream().map_err(text)?;

    let mut raw = std::collections::VecDeque::<u8>::new();
    let mut checked = Instant::now();
    while !stop.load(Ordering::SeqCst) {
        while capture.get_next_packet_size().map_err(text)?.unwrap_or(0) > 0 {
            capture.read_from_device_to_deque(&mut raw).map_err(text)?;
        }
        if !raw.is_empty() {
            let bytes = raw.make_contiguous();
            let pcm: Vec<f32> = bytes
                .as_chunks::<4>()
                .0
                .iter()
                .map(|b| f32::from_le_bytes(*b))
                .collect();
            raw.clear();
            on_pcm(&pcm);
        }
        if checked.elapsed() > Duration::from_secs(2) {
            checked = Instant::now();
            // Só o som do PC inteiro é preso a uma saída; o de um programa acompanha sozinho
            if pid.is_none() && default_id().ok() != started_on {
                info!("Saída de som trocada; acompanhando a nova.");
                break;
            }
        }
        // Acorda assim que houver som novo, sem ficar conferindo
        let _ = event.wait_for_event(100);
    }
    let _ = client.stop_stream();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(len: usize) -> Vec<f32> {
        (0..len)
            .flat_map(|i| {
                let v = (i as f32 * 440.0 * std::f32::consts::TAU / 48_000.0).sin() * 0.5;
                [v, v]
            })
            .collect()
    }

    #[test]
    fn opus_round_trip_keeps_the_sound() {
        let mut enc = OpusEncoder::new().unwrap();
        let pcm = tone(FRAME * 20);
        let mut err = 0;
        let mut energy = 0.0f32;
        // SAFETY: decoder criado e destruído aqui, com buffers do tamanho informado.
        unsafe {
            let dec = unsafe_libopus::opus_decoder_create(48_000, 2, &mut err);
            assert_eq!(err, 0);
            for block in pcm.chunks(FRAME * 2) {
                let data = enc.encode(block).unwrap();
                assert!(data.len() > 20 && data.len() < 700, "{} bytes", data.len());
                let mut out = vec![0f32; FRAME * 2];
                let n = unsafe_libopus::opus_decode_float(
                    dec,
                    data.as_ptr(),
                    data.len() as i32,
                    out.as_mut_ptr(),
                    FRAME as i32,
                    0,
                );
                assert_eq!(n as usize, FRAME);
                energy = out.iter().map(|v| v * v).sum::<f32>() / out.len() as f32;
            }
            unsafe_libopus::opus_decoder_destroy(dec);
        }
        assert!((energy - 0.125).abs() < 0.03, "energia {energy}");
    }

    #[test]
    fn clock_follows_real_time_across_silence() {
        let mut f = Framer::new();
        let t0 = Instant::now();
        // Pedaços que não batem com o tamanho do bloco
        assert!(f.push(&tone(300), t0).is_empty());
        let got = f.push(&tone(700), t0 + Duration::from_millis(15));
        assert_eq!(got.iter().map(|b| b.0).collect::<Vec<_>>(), [0, 480]);
        assert!(got.iter().all(|b| b.1.len() == FRAME * CHANNELS));
        // 3 s sem som: o próximo bloco nasce 3 s depois, sem sobra velha misturada
        let later = f.push(&tone(480), t0 + Duration::from_millis(3015));
        assert_eq!(later.len(), 1);
        assert_eq!(later[0].0, 960 + 3000 * 48);
    }

    #[test]
    fn a_lane_stays_continuous_when_programs_change() {
        let mut c = LaneClock::default();
        let t = Instant::now();
        let first = c.offset(t);
        assert_eq!(c.stamp(first, t), 1);
        assert_eq!(c.stamp(first + 480, t), 2);
        // Outro programa assume a faixa 2 s depois
        let next = c.offset(t + Duration::from_secs(2));
        assert_eq!(next, first + 480 + 96_000);
        assert_eq!(c.stamp(next, t), 3);
    }

    #[cfg(not(windows))]
    fn on_now(hub: &AudioHub) -> Vec<(String, bool)> {
        hub.refresh();
        hub.apps.borrow().iter().map(|a| (a.exe.clone(), a.on)).collect()
    }

    #[cfg(not(windows))]
    #[tokio::test]
    async fn only_the_right_sounds_leave_the_pc() {
        let hub = AudioHub::new(AudioSource::Tone);
        let of = |list: &[(&str, bool)]| list.iter().map(|(e, on)| (e.to_string(), *on)).collect::<Vec<_>>();
        // Tela inteira: jogo sim; navegador e conversa, não
        assert_eq!(on_now(&hub), of(&[("jogo.exe", true), ("chrome.exe", false), ("discord.exe", false)]));
        hub.choose("chrome.exe", true);
        assert!(on_now(&hub)[1].1);
        // Trocou para uma janela: só o som dela, e a escolha antiga não vale mais
        hub.follow(Some("discord.exe".into()));
        assert_eq!(on_now(&hub), of(&[("jogo.exe", false), ("chrome.exe", false), ("discord.exe", true)]));
        assert!(hub.apps.borrow().iter().all(|a| a.slot.is_none()), "sem ninguém ouvindo, nada é capturado");

        hub.add_listener(&[]).await;
        hub.choose("jogo.exe", true);
        hub.refresh();
        let heard = audible(&hub.apps.borrow());
        assert_eq!(heard.iter().map(|h| h.1.as_str()).collect::<Vec<_>>(), ["Jogo de teste", "Discord"]);
        hub.choose("jogo.exe", false);
        hub.refresh();
        assert_eq!(audible(&hub.apps.borrow()).len(), 1);
        hub.remove_listener(&[]).await;
        hub.refresh();
        assert!(audible(&hub.apps.borrow()).is_empty());
    }
}
