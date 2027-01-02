//! O mínimo de MQTT 3.1.1 (QoS 0) sobre WebSocket para trocar recados curtos por um servidor
//! público. O conteúdo já chega aqui criptografado; ver `room.rs`.
use futures_util::{SinkExt, StreamExt};
use std::time::Duration;
use tokio::sync::{broadcast, mpsc};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::Message;

fn packet(kind: u8, body: &[u8]) -> Vec<u8> {
    let mut out = vec![kind];
    let mut len = body.len();
    loop {
        let byte = (len % 128) as u8;
        len /= 128;
        out.push(if len > 0 { byte | 0x80 } else { byte });
        if len == 0 {
            break;
        }
    }
    out.extend_from_slice(body);
    out
}

fn string(s: &str) -> Vec<u8> {
    let mut v = (s.len() as u16).to_be_bytes().to_vec();
    v.extend_from_slice(s.as_bytes());
    v
}

fn connect(client_id: &str) -> Vec<u8> {
    let mut b = string("MQTT");
    b.extend([4, 2, 0, 60]); // versão 3.1.1, sessão limpa, keep-alive de 60 s
    b.extend(string(client_id));
    packet(0x10, &b)
}

fn subscribe(topic: &str) -> Vec<u8> {
    let mut b = vec![0, 1];
    b.extend(string(topic));
    b.push(0);
    packet(0x82, &b)
}

fn publish(topic: &str, payload: &[u8]) -> Vec<u8> {
    let mut b = string(topic);
    b.extend_from_slice(payload);
    packet(0x30, &b)
}

#[derive(Debug, PartialEq, Eq)]
enum Incoming {
    Connected(bool),
    Subscribed,
    Publish(String, Vec<u8>),
    Other,
}

/// Retira um pacote completo do começo do buffer. Um quadro WebSocket pode trazer vários ou meio.
fn take(buf: &mut Vec<u8>) -> Option<Incoming> {
    let kind = *buf.first()?;
    let (mut len, mut shift, mut pos) = (0usize, 0, 1);
    loop {
        let byte = *buf.get(pos)?;
        len |= ((byte & 0x7F) as usize) << shift;
        pos += 1;
        shift += 7;
        if byte & 0x80 == 0 || shift > 21 {
            break;
        }
    }
    if buf.len() < pos + len {
        return None;
    }
    let body: Vec<u8> = buf.drain(..pos + len).skip(pos).collect();
    Some(match kind >> 4 {
        2 => Incoming::Connected(body.get(1) == Some(&0)),
        9 => Incoming::Subscribed,
        3 if body.len() >= 2 => {
            let n = u16::from_be_bytes([body[0], body[1]]) as usize;
            // Só assinamos com QoS 0, então não há identificador depois do tópico
            match body.get(2..2 + n).map(|t| String::from_utf8_lossy(t).into_owned()) {
                Some(topic) => Incoming::Publish(topic, body[2 + n..].to_vec()),
                None => Incoming::Other,
            }
        }
        _ => Incoming::Other,
    })
}

/// Mantém a conexão com um servidor até o canal de saída fechar. `online` recebe cada mudança.
pub async fn run(
    url: String,
    topic: String,
    incoming: mpsc::Sender<Vec<u8>>,
    outgoing: broadcast::Sender<(String, Vec<u8>)>,
    online: impl Fn(bool),
) {
    let mut wait = 1;
    loop {
        match session(&url, &topic, &incoming, outgoing.subscribe(), &online).await {
            Ok(()) => wait = 1,
            Err(e) => tracing::debug!("Servidor de recados {url}: {e}"),
        }
        online(false);
        if incoming.is_closed() {
            return;
        }
        tokio::time::sleep(Duration::from_secs(wait)).await;
        wait = (wait * 2).min(20);
    }
}

async fn session(
    url: &str,
    topic: &str,
    incoming: &mpsc::Sender<Vec<u8>>,
    mut outgoing: broadcast::Receiver<(String, Vec<u8>)>,
    online: &impl Fn(bool),
) -> Result<(), String> {
    let err = |e: tokio_tungstenite::tungstenite::Error| e.to_string();
    let mut request = url.into_client_request().map_err(err)?;
    request
        .headers_mut()
        .insert("Sec-WebSocket-Protocol", "mqtt".parse().unwrap());
    let connecting = tokio_tungstenite::connect_async(request);
    let (ws, _) = tokio::time::timeout(Duration::from_secs(10), connecting)
        .await
        .map_err(|_| "sem resposta")?
        .map_err(err)?;
    let (mut tx, mut rx) = ws.split();
    let id = format!("dj{}", uuid::Uuid::new_v4().simple());
    tx.send(Message::binary(connect(&id[..22]))).await.map_err(err)?;

    let mut buf = Vec::new();
    let mut ping = tokio::time::interval(Duration::from_secs(25));
    let mut last_seen = tokio::time::Instant::now();
    loop {
        tokio::select! {
            msg = rx.next() => {
                let msg = msg.ok_or("conexão fechada")?.map_err(err)?;
                last_seen = tokio::time::Instant::now();
                if let Message::Binary(data) = msg {
                    buf.extend_from_slice(&data);
                }
                while let Some(p) = take(&mut buf) {
                    match p {
                        Incoming::Connected(true) => {
                            tx.send(Message::binary(subscribe(topic))).await.map_err(err)?;
                        }
                        Incoming::Connected(false) => return Err("recusado".into()),
                        Incoming::Subscribed => online(true),
                        Incoming::Publish(_, payload) => {
                            if incoming.send(payload).await.is_err() {
                                return Ok(());
                            }
                        }
                        Incoming::Other => {}
                    }
                }
            }
            out = outgoing.recv() => match out {
                Ok((topic, payload)) => {
                    tx.send(Message::binary(publish(&topic, &payload))).await.map_err(err)?;
                }
                Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(_) => return Ok(()),
            },
            _ = ping.tick() => {
                if last_seen.elapsed() > Duration::from_secs(70) {
                    return Err("conexão muda".into());
                }
                tx.send(Message::binary(packet(0xC0, &[]))).await.map_err(err)?;
            }
            _ = incoming.closed() => return Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packets_round_trip_even_when_split() {
        let big = vec![7u8; 9000];
        let mut wire = publish("dj1/a/h", &big);
        wire.extend(publish("dj1/a/h", b"oi"));
        let mut buf = Vec::new();
        let mut got = Vec::new();
        for chunk in wire.chunks(1000) {
            buf.extend_from_slice(chunk);
            while let Some(p) = take(&mut buf) {
                got.push(p);
            }
        }
        assert_eq!(
            got,
            [
                Incoming::Publish("dj1/a/h".into(), big),
                Incoming::Publish("dj1/a/h".into(), b"oi".to_vec())
            ]
        );
        assert!(buf.is_empty());
    }

    #[test]
    fn handles_control_packets_and_garbage() {
        let mut b = vec![0x20, 2, 0, 0, 0x90, 3, 0, 1, 0, 0xD0, 0];
        assert_eq!(take(&mut b), Some(Incoming::Connected(true)));
        assert_eq!(take(&mut b), Some(Incoming::Subscribed));
        assert_eq!(take(&mut b), Some(Incoming::Other));
        assert_eq!(take(&mut b), None);
        // Tamanho de tópico maior que o pacote não pode derrubar o programa
        assert_eq!(take(&mut vec![0x30, 2, 0xFF, 0xFF]), Some(Incoming::Other));
    }
}
