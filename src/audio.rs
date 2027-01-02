//! Som do jogo: captura o que sai nas caixas do PC (WASAPI loopback), codifica em Opus e distribui
//! para os convidados. Roda em thread própria: um problema no som nunca para o vídeo ou o controle.
use bytes::Bytes;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::thread;
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, RwLock};
use tracing::{info, warn};
use webrtc::rtp::header::Header;
use webrtc::rtp::packet::Packet;
use webrtc::track::track_local::track_local_static_rtp::TrackLocalStaticRTP;
use webrtc::track::track_local::TrackLocalWriter;

pub const SAMPLE_RATE: usize = 48_000;
pub const CHANNELS: usize = 2;
/// Blocos de 10 ms: metade do usual em chamadas, para somar menos atraso.
pub const FRAME: usize = SAMPLE_RATE / 100;
const BITRATE: i32 = 128_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioSource {
    /// Tudo o que o Windows está tocando.
    System,
    /// Tom contínuo, para testar o caminho até o convidado sem depender de um jogo.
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

type Tracks = Arc<RwLock<Vec<Arc<TrackLocalStaticRTP>>>>;

/// Liga a captura com o primeiro convidado e desliga quando o último sai.
pub struct AudioHub {
    source: AudioSource,
    tracks: Tracks,
    muted: Arc<AtomicBool>,
    stop: StdMutex<Option<Arc<AtomicBool>>>,
}

impl AudioHub {
    pub fn new(source: AudioSource) -> Self {
        Self {
            source,
            tracks: Arc::default(),
            muted: Arc::default(),
            stop: StdMutex::new(None),
        }
    }

    /// Com mudo, nada é codificado nem enviado.
    pub fn set_muted(&self, muted: bool) {
        self.muted.store(muted, Ordering::SeqCst);
    }

    pub async fn add_track(&self, track: Arc<TrackLocalStaticRTP>) {
        self.tracks.write().await.push(track);
        let mut stop = self.stop.lock().unwrap();
        if stop.is_none() && self.source != AudioSource::Off {
            let flag = Arc::new(AtomicBool::new(false));
            spawn_capture(
                self.source,
                Arc::clone(&self.tracks),
                Arc::clone(&self.muted),
                Arc::clone(&flag),
            );
            *stop = Some(flag);
        }
    }

    pub async fn remove_track(&self, track: &Arc<TrackLocalStaticRTP>) {
        let mut list = self.tracks.write().await;
        list.retain(|t| !Arc::ptr_eq(t, track));
        if list.is_empty() {
            if let Some(flag) = self.stop.lock().unwrap().take() {
                flag.store(true, Ordering::SeqCst);
            }
        }
    }
}

fn spawn_capture(
    source: AudioSource,
    tracks: Tracks,
    muted: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
) {
    // Fila curta: se a rede travar, perder 80 ms de som é melhor que acumular atraso
    let (tx, mut rx) = mpsc::channel::<(u32, Bytes)>(8);

    tokio::spawn(async move {
        let mut sequence_number: u16 = 0;
        while let Some((timestamp, payload)) = rx.recv().await {
            let packet = Packet {
                header: Header {
                    version: 2,
                    sequence_number,
                    timestamp,
                    ..Default::default()
                },
                payload,
            };
            sequence_number = sequence_number.wrapping_add(1);
            for track in tracks.read().await.iter() {
                let _ = track.write_rtp(&packet).await;
            }
        }
    });

    let spawned = thread::Builder::new()
        .name("audio-capture".into())
        .spawn(move || {
            let mut encoder = match OpusEncoder::new() {
                Ok(e) => e,
                Err(e) => return warn!("Som do jogo indisponível: {e}"),
            };
            let mut framer = Framer::new();
            let mut on_pcm = |pcm: &[f32]| {
                for (timestamp, block) in framer.push(pcm, Instant::now()) {
                    if muted.load(Ordering::SeqCst) {
                        continue;
                    }
                    match encoder.encode(&block) {
                        Ok(data) => drop(tx.try_send((timestamp, data))),
                        Err(e) => warn!("{e}"),
                    }
                }
            };
            while !stop.load(Ordering::SeqCst) {
                let result = match source {
                    AudioSource::Tone => play_tone(&stop, &mut on_pcm),
                    _ => capture_system(&stop, &mut on_pcm),
                };
                if let Err(e) = result {
                    // Fone desconectado, troca de saída...: tenta de novo sem incomodar o vídeo
                    warn!("Captura de som interrompida: {e}");
                    thread::sleep(Duration::from_secs(2));
                }
            }
            info!("Captura de som encerrada.");
        });
    if let Err(e) = spawned {
        warn!("Som do jogo indisponível: {e}");
    }
}

fn play_tone(stop: &AtomicBool, on_pcm: &mut dyn FnMut(&[f32])) -> Result<(), String> {
    let start = Instant::now();
    let mut n = 0usize;
    while !stop.load(Ordering::SeqCst) {
        let block: Vec<f32> = (n * FRAME..(n + 1) * FRAME)
            .flat_map(|i| {
                let v = (i as f32 * 440.0 * std::f32::consts::TAU / SAMPLE_RATE as f32).sin() * 0.2;
                [v, v]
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
fn capture_system(_: &AtomicBool, _: &mut dyn FnMut(&[f32])) -> Result<(), String> {
    thread::sleep(Duration::from_secs(2));
    Err("captura do som do sistema só existe no Windows".into())
}

#[cfg(windows)]
fn capture_system(stop: &AtomicBool, on_pcm: &mut dyn FnMut(&[f32])) -> Result<(), String> {
    use wasapi::{DeviceEnumerator, Direction, SampleType, StreamMode, WaveFormat};
    let text = |e: wasapi::WasapiError| e.to_string();

    // Pode já estar iniciado nesta thread, após uma tentativa anterior
    // (a função indicada no aviso exigiria depender direto do windows-core)
    #[allow(deprecated)]
    let _ = wasapi::initialize_mta();
    let enumerator = DeviceEnumerator::new().map_err(text)?;
    let device = enumerator
        .get_default_device(Direction::Render)
        .map_err(text)?;
    let device_id = device.get_id().map_err(text)?;
    let mut client = device.get_iaudioclient().map_err(text)?;
    let format = WaveFormat::new(32, 32, SampleType::Float, SAMPLE_RATE, CHANNELS, None);
    // Abrir uma saída no sentido de captura é o modo loopback; o Windows converte a taxa
    let mode = StreamMode::PollingShared {
        autoconvert: true,
        buffer_duration_hns: 500_000,
    };
    client
        .initialize_client(&format, Direction::Capture, mode, None)
        .map_err(text)?;
    let capture = client.get_audiocaptureclient().map_err(text)?;
    client.start_stream().map_err(text)?;
    info!("Som do jogo: capturando a saída padrão do Windows.");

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
            let current = enumerator
                .get_default_device(Direction::Render)
                .and_then(|d| d.get_id())
                .map_err(text)?;
            if current != device_id {
                info!("Saída de som trocada; acompanhando a nova.");
                break;
            }
        }
        thread::sleep(Duration::from_millis(4));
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
                assert!(data.len() > 20 && data.len() < 400, "{} bytes", data.len());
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
}
