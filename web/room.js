// A sala, do lado de quem entra. Mesmo formato de src/room.rs e src/mqtt.rs: o código vira um
// endereço e uma chave, e os recados passam criptografados por servidores públicos.
const ROOM_ALPHABET = "ABCDEFGHJKMNPQRSTUVWXYZ23456789";
const ROOM_CODE_LENGTH = 8;

const roomText = new TextEncoder();
const roomHex = (bytes) => Array.from(bytes, (b) => b.toString(16).padStart(2, "0")).join("");
const randomId = () => roomHex(crypto.getRandomValues(new Uint8Array(12)));

/** Aceita minúsculas, espaços e traço. */
const cleanCode = (text) =>
  Array.from(text.toUpperCase()).filter((c) => ROOM_ALPHABET.includes(c)).join("").slice(0, ROOM_CODE_LENGTH);

async function deriveRoomKeys(code) {
  const base = await crypto.subtle.importKey("raw", roomText.encode(code), "PBKDF2", false, ["deriveBits"]);
  const params = { name: "PBKDF2", hash: "SHA-256", salt: roomText.encode("deixajogar-v1"), iterations: 200000 };
  const bits = new Uint8Array(await crypto.subtle.deriveBits(params, base, 48 * 8));
  return {
    topic: roomHex(bits.slice(32)),
    key: await crypto.subtle.importKey("raw", bits.slice(0, 32), "AES-GCM", false, ["encrypt", "decrypt"]),
  };
}

// ---- MQTT mínimo
function mqttPacket(kind, ...parts) {
  const length = parts.reduce((n, p) => n + p.length, 0);
  const head = [kind];
  let rest = length;
  do {
    const byte = rest % 128;
    rest = Math.floor(rest / 128);
    head.push(rest ? byte | 128 : byte);
  } while (rest);
  const out = new Uint8Array(head.length + length);
  out.set(head);
  let at = head.length;
  for (const p of parts) {
    out.set(p, at);
    at += p.length;
  }
  return out;
}

function mqttString(s) {
  const body = roomText.encode(s);
  return Uint8Array.from([body.length >> 8, body.length & 255, ...body]);
}

/** Retira os pacotes completos; devolve o que sobrou. */
function mqttTake(buffer, onPacket) {
  for (;;) {
    let length = 0;
    let at = 1;
    let shift = 0;
    for (;;) {
      if (at >= buffer.length) return buffer;
      const byte = buffer[at++];
      length += (byte & 127) * 2 ** shift;
      shift += 7;
      if (byte < 128) break;
    }
    if (buffer.length < at + length) return buffer;
    onPacket(buffer[0] >> 4, buffer.slice(at, at + length));
    buffer = buffer.slice(at + length);
  }
}

class RoomLink {
  /** `onmessage(msg)` recebe recados do anfitrião, sem repetição. */
  constructor(code, guest, onmessage) {
    this.code = code;
    this.guest = guest;
    this.onmessage = onmessage;
    this.sockets = new Map();
    this.seen = new Set();
    this.closed = false;
  }

  async open() {
    [this.keys, this.servers] = await Promise.all([
      deriveRoomKeys(this.code),
      fetch("servers.json").then((r) => r.json()),
    ]);
    this.inbox = `dj1/${this.keys.topic}/g/${this.guest}`;
    this.outbox = `dj1/${this.keys.topic}/h`;
    for (const url of this.servers.brokers) this.connect(url, 1000);
    return this;
  }

  connect(url, wait) {
    if (this.closed) return;
    const ws = new WebSocket(url, "mqtt");
    ws.binaryType = "arraybuffer";
    let buffer = new Uint8Array();
    let ping = null;
    const giveUp = setTimeout(() => ws.close(), 10000);
    ws.onopen = () => {
      const id = mqttString(`dj${randomId().slice(0, 20)}`);
      ws.send(mqttPacket(0x10, mqttString("MQTT"), Uint8Array.of(4, 2, 0, 60), id));
      ping = setInterval(() => ws.send(mqttPacket(0xc0)), 25000);
    };
    ws.onmessage = ({ data }) => {
      const joined = new Uint8Array(buffer.length + data.byteLength);
      joined.set(buffer);
      joined.set(new Uint8Array(data), buffer.length);
      buffer = mqttTake(joined, (kind, body) => {
        if (kind === 2 && body[1] === 0) {
          ws.send(mqttPacket(0x82, Uint8Array.of(0, 1), mqttString(this.inbox), Uint8Array.of(0)));
        } else if (kind === 9) {
          clearTimeout(giveUp);
          wait = 1000;
          this.sockets.set(url, ws);
          this.onready?.();
        } else if (kind === 3) {
          const n = (body[0] << 8) | body[1];
          this.receive(body.slice(2 + n));
        }
      });
    };
    ws.onclose = () => {
      clearTimeout(giveUp);
      clearInterval(ping);
      this.sockets.delete(url);
      setTimeout(() => this.connect(url, Math.min(wait * 2, 15000)), wait);
    };
  }

  get online() {
    return this.sockets.size > 0;
  }

  async send(msg) {
    const iv = crypto.getRandomValues(new Uint8Array(12));
    const body = roomText.encode(JSON.stringify({ ...msg, id: randomId(), from: this.guest }));
    const additionalData = roomText.encode(this.outbox);
    const sealed = new Uint8Array(
      await crypto.subtle.encrypt({ name: "AES-GCM", iv, additionalData }, this.keys.key, body)
    );
    const packet = mqttPacket(0x30, mqttString(this.outbox), iv, sealed);
    for (const ws of this.sockets.values()) if (ws.readyState === WebSocket.OPEN) ws.send(packet);
  }

  async receive(payload) {
    let msg;
    try {
      const additionalData = roomText.encode(this.inbox);
      const params = { name: "AES-GCM", iv: payload.slice(0, 12), additionalData };
      const plain = await crypto.subtle.decrypt(params, this.keys.key, payload.slice(12));
      msg = JSON.parse(new TextDecoder().decode(plain));
    } catch (_) {
      return; // não é desta sala
    }
    if (this.closed || this.seen.has(msg.id)) return;
    this.seen.add(msg.id);
    this.onmessage(msg);
  }

  close() {
    this.closed = true;
    for (const ws of this.sockets.values()) ws.close();
  }
}
