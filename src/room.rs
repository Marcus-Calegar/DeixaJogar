//! A sala: um código curto que liga dois computadores pela internet.
//!
//! O código nunca sai do PC. Dele saem um endereço (tópico) e uma chave; os recados passam por
//! servidores públicos já criptografados, e servem só para os dois lados se acharem. Vídeo, som e
//! controle vão direto de um PC ao outro por WebRTC.
use crate::rtc::{self, ClientSignal, ServerSignal};
use crate::state::{AppState, JoinRequest};
use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM};
use ring::rand::{SecureRandom, SystemRandom};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet, VecDeque};
use std::num::NonZeroU32;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{broadcast, mpsc};
use tracing::{debug, info};

/// Sem 0/O, 1/I/L: o código é ditado por voz.
const ALPHABET: &[u8] = b"ABCDEFGHJKMNPQRSTUVWXYZ23456789";
pub const CODE_LEN: usize = 8;
const ITERATIONS: u32 = 200_000;
const MAX_REQUESTS: usize = 20;
const GONE_AFTER: Duration = Duration::from_secs(25);

pub fn new_code() -> String {
    let rng = SystemRandom::new();
    let mut code = String::new();
    while code.len() < CODE_LEN {
        let mut b = [0u8; 1];
        rng.fill(&mut b).expect("sem fonte de aleatoriedade");
        // Descarta a sobra para todas as letras terem a mesma chance
        if (b[0] as usize) < 256 / ALPHABET.len() * ALPHABET.len() {
            code.push(ALPHABET[b[0] as usize % ALPHABET.len()] as char);
        }
    }
    code
}

/// Chave e endereço derivados do código. A derivação é lenta de propósito, contra tentativa e erro.
pub struct Keys {
    pub topic: String,
    key: LessSafeKey,
}

impl Keys {
    pub fn derive(code: &str) -> Self {
        let mut out = [0u8; 48];
        ring::pbkdf2::derive(
            ring::pbkdf2::PBKDF2_HMAC_SHA256,
            NonZeroU32::new(ITERATIONS).unwrap(),
            b"deixajogar-v1",
            code.as_bytes(),
            &mut out,
        );
        let topic = out[32..].iter().map(|b| format!("{b:02x}")).collect();
        let key = UnboundKey::new(&AES_256_GCM, &out[..32]).expect("chave de 32 bytes");
        Self {
            topic,
            key: LessSafeKey::new(key),
        }
    }

    pub fn host_topic(&self) -> String {
        format!("dj1/{}/h", self.topic)
    }

    fn guest_topic(&self, guest: &str) -> String {
        format!("dj1/{}/g/{guest}", self.topic)
    }

    /// O tópico entra como dado autenticado: um recado não pode ser desviado para outro destino.
    pub fn seal(&self, topic: &str, msg: &Value) -> Vec<u8> {
        let mut nonce = [0u8; 12];
        SystemRandom::new()
            .fill(&mut nonce)
            .expect("sem fonte de aleatoriedade");
        let mut data = msg.to_string().into_bytes();
        let n = Nonce::assume_unique_for_key(nonce);
        self.key
            .seal_in_place_append_tag(n, Aad::from(topic.as_bytes()), &mut data)
            .expect("recado pequeno");
        [nonce.to_vec(), data].concat()
    }

    pub fn open(&self, topic: &str, payload: &[u8]) -> Option<Value> {
        let (nonce, data) = payload.split_at_checked(12)?;
        let n = Nonce::try_assume_unique_for_key(nonce).ok()?;
        let mut data = data.to_vec();
        let plain = self
            .key
            .open_in_place(n, Aad::from(topic.as_bytes()), &mut data)
            .ok()?;
        serde_json::from_slice(plain).ok()
    }
}

#[derive(Debug, Deserialize)]
struct Envelope {
    /// Único por recado: o mesmo chega por vários servidores.
    id: String,
    from: String,
    #[serde(flatten)]
    msg: GuestMessage,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum GuestMessage {
    /// Repetido até ter resposta.
    Hello { name: String },
    Offer { token: String, offer: String, sdp: String },
    Leave { token: String },
    /// Pede para usar teclado e mouse.
    AskInput { token: String },
}

/// Sala aberta. Soltar o valor fecha a sala e invalida o código.
pub struct Room {
    pub code: String,
    _alive: mpsc::Sender<()>,
}

struct Link {
    keys: Keys,
    out: broadcast::Sender<(String, Vec<u8>)>,
}

impl Link {
    fn send(&self, guest: &str, mut msg: Value) {
        msg["id"] = json!(uuid::Uuid::new_v4().simple().to_string());
        let topic = self.keys.guest_topic(guest);
        let payload = self.keys.seal(&topic, &msg);
        let _ = self.out.send((topic, payload));
    }
}

impl Room {
    pub async fn open(state: Arc<AppState>) -> Self {
        let code = new_code();
        let for_keys = code.clone();
        let keys = tokio::task::spawn_blocking(move || Keys::derive(&for_keys))
            .await
            .expect("derivação da chave");
        let (alive, closed) = mpsc::channel(1);
        let (out, _) = broadcast::channel(256);
        let (in_tx, in_rx) = mpsc::channel(256);
        let online = Arc::new(AtomicUsize::new(0));

        for url in state.config.brokers.clone() {
            let (topic, in_tx, out) = (keys.host_topic(), in_tx.clone(), out.clone());
            let (state, online) = (Arc::clone(&state), Arc::clone(&online));
            tokio::spawn(async move {
                let up = std::sync::atomic::AtomicBool::new(false);
                crate::mqtt::run(url, topic, in_tx, out, |now| {
                    if up.swap(now, Ordering::SeqCst) != now {
                        if now {
                            online.fetch_add(1, Ordering::SeqCst);
                        } else {
                            online.fetch_sub(1, Ordering::SeqCst);
                        }
                        state.set_online(online.load(Ordering::SeqCst) > 0);
                    }
                })
                .await;
            });
        }
        drop(in_tx);
        let link = Arc::new(Link { keys, out });
        tokio::spawn(serve(state, link, in_rx, closed));
        info!("Sala aberta.");
        Self {
            code,
            _alive: alive,
        }
    }
}

/// Último convite de conexão de cada amigo, para repetir a resposta se ela se perder.
struct Peer {
    offer: String,
    answer: Arc<std::sync::Mutex<Option<String>>>,
    /// Manter este lado vivo mantém a conexão aberta.
    _signals: mpsc::UnboundedSender<ClientSignal>,
}

async fn serve(
    state: Arc<AppState>,
    link: Arc<Link>,
    mut incoming: mpsc::Receiver<Vec<u8>>,
    mut closed: mpsc::Receiver<()>,
) {
    let host_topic = link.keys.host_topic();
    let mut seen: HashSet<String> = HashSet::new();
    let mut order: VecDeque<String> = VecDeque::new();
    let mut peers: HashMap<String, Peer> = HashMap::new();
    let mut decisions = state.decisions.subscribe();
    // Quem espera dá sinal a cada poucos segundos; sem sinal, desistiu ou fechou a janela
    let mut waiting: HashMap<String, Instant> = HashMap::new();
    let mut sweep = tokio::time::interval(Duration::from_secs(5));

    loop {
        let payload = tokio::select! {
            p = incoming.recv() => match p { Some(p) => p, None => break },
            Ok((guest, reply)) = decisions.recv() => {
                link.send(&guest, reply);
                continue;
            }
            _ = closed.recv() => break,
            _ = sweep.tick() => {
                let gone: Vec<String> = waiting
                    .iter()
                    .filter(|(_, at)| at.elapsed() > GONE_AFTER)
                    .map(|(guest, _)| guest.clone())
                    .collect();
                for guest in gone {
                    waiting.remove(&guest);
                    state.remove_request(&guest).await;
                }
                continue;
            }
        };
        let Some(env) = link
            .keys
            .open(&host_topic, &payload)
            .and_then(|v| serde_json::from_value::<Envelope>(v).ok())
        else {
            debug!("Recado ignorado: não é desta sala.");
            continue;
        };
        if !seen.insert(env.id.clone()) {
            continue;
        }
        order.push_back(env.id);
        if order.len() > 2000 {
            order.pop_front().map(|old| seen.remove(&old));
        }

        let guest = env.from;
        // Vira parte de um tópico: não pode trazer curingas nem barras
        if guest.len() > 40 || !guest.bytes().all(|b| b.is_ascii_alphanumeric()) {
            continue;
        }
        match env.msg {
            GuestMessage::Hello { name } => {
                waiting.insert(guest.clone(), Instant::now());
                let name: String = name.trim().chars().filter(|c| !c.is_control()).take(24).collect();
                let name = if name.is_empty() { "Amigo".into() } else { name };
                if let Some(reply) = greet(&state, &guest, name).await {
                    link.send(&guest, reply);
                }
            }
            GuestMessage::Offer { token, offer, sdp } => {
                if let Some(p) = peers.get(&guest).filter(|p| p.offer == offer) {
                    if let Some(sdp) = p.answer.lock().unwrap().clone() {
                        link.send(&guest, json!({"type": "answer", "offer": offer, "sdp": sdp}));
                    }
                    continue;
                }
                if !state.has_token(&token).await {
                    let reason = "Essa partida já terminou.";
                    link.send(&guest, json!({"type": "session_ended", "offer": offer, "reason": reason}));
                    continue;
                }
                let peer = start_peer(&state, &link, guest.clone(), token, offer, sdp);
                peers.insert(guest, peer);
            }
            GuestMessage::AskInput { token } => state.ask_typing(&token).await,
            GuestMessage::Leave { token } => {
                state.leave_by_token(&token).await;
                state.remove_request(&guest).await;
                peers.remove(&guest);
            }
        }
    }
    info!("Sala fechada.");
}

/// Registra o pedido (ou repete a situação dele).
async fn greet(state: &Arc<AppState>, guest: &str, name: String) -> Option<Value> {
    if let Some(token) = state.token_of_guest(guest).await {
        return Some(json!({"type": "accepted", "token": token}));
    }
    let mut requests = state.requests.write().await;
    if !requests.iter().any(|r| r.guest == guest) {
        if requests.len() >= MAX_REQUESTS {
            return Some(json!({"type": "rejected", "reason": "Tem gente demais na fila."}));
        }
        requests.push(JoinRequest {
            guest: guest.to_string(),
            name: name.clone(),
        });
        drop(requests);
        info!("{name} quer entrar.");
        state.notify_request(&name);
        state.emit().await;
    }
    Some(json!({"type": "waiting"}))
}

fn start_peer(
    state: &Arc<AppState>,
    link: &Arc<Link>,
    guest: String,
    token: String,
    offer: String,
    sdp: String,
) -> Peer {
    let (signals, signals_rx) = mpsc::unbounded_channel();
    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<ServerSignal>();
    let answer = Arc::new(std::sync::Mutex::new(None));
    let _ = signals.send(ClientSignal::Offer { sdp });

    let (link, kept, offer_id) = (Arc::clone(link), Arc::clone(&answer), offer.clone());
    tokio::spawn(async move {
        while let Some(signal) = out_rx.recv().await {
            if let ServerSignal::Answer { sdp } = &signal {
                *kept.lock().unwrap() = Some(sdp.clone());
            }
            if let Ok(mut msg) = serde_json::to_value(&signal) {
                msg["offer"] = json!(offer_id);
                link.send(&guest, msg);
            }
        }
    });
    tokio::spawn(rtc::run_peer(Arc::clone(state), token, out_tx, signals_rx));
    Peer {
        offer,
        answer,
        _signals: signals,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_are_easy_to_dictate_and_varied() {
        let codes: HashSet<String> = (0..500).map(|_| new_code()).collect();
        assert_eq!(codes.len(), 500);
        for c in codes {
            assert_eq!(c.len(), CODE_LEN);
            assert!(c.chars().all(|c| !"01OIL".contains(c)), "{c}");
        }
    }

    #[test]
    fn only_the_same_code_opens_the_message() {
        let a = Keys::derive("K7MPRXQ9");
        let same = Keys::derive("K7MPRXQ9");
        let other = Keys::derive("K7MPRXQ8");
        assert_eq!(a.topic, same.topic);
        assert_ne!(a.topic, other.topic);
        assert!(!a.topic.contains("K7MP"), "o código não pode aparecer no endereço");

        let msg = json!({"type": "hello", "name": "Ana"});
        let sealed = a.seal("dj1/x/h", &msg);
        assert!(!String::from_utf8_lossy(&sealed).contains("Ana"));
        assert_eq!(same.open("dj1/x/h", &sealed), Some(msg));
        assert_eq!(other.open("dj1/x/h", &sealed), None);
        assert_eq!(a.open("dj1/x/g/1", &sealed), None, "recado desviado");
        let mut bad = sealed.clone();
        *bad.last_mut().unwrap() ^= 1;
        assert_eq!(a.open("dj1/x/h", &bad), None);
        assert_eq!(a.open("dj1/x/h", b"curto"), None);
    }

    /// O navegador faz a mesma conta em web/room.js; este valor fixo garante que continuem iguais.
    #[test]
    fn derivation_matches_the_browser() {
        assert_eq!(Keys::derive("ABCDEFGH").topic, include_str!("../tests/topic-ABCDEFGH.txt").trim());
    }
}
