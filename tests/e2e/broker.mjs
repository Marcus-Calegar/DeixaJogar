// Servidor de recados (MQTT sobre WebSocket) mínimo para os testes não dependerem da internet.
import { createServer } from "node:http";
import { createRequire } from "node:module";
const { WebSocketServer } = createRequire(import.meta.url)("ws");

export function startBroker() {
  const http = createServer();
  const wss = new WebSocketServer({ server: http, handleProtocols: () => "mqtt" });
  const clients = new Map(); // socket -> tópicos
  const traffic = []; // tudo o que um curioso no servidor público veria
  const send = (ws, kind, body) => {
    const head = [kind];
    let n = body.length;
    do {
      const b = n % 128;
      n = Math.floor(n / 128);
      head.push(n ? b | 128 : b);
    } while (n);
    ws.send(Buffer.concat([Buffer.from(head), body]));
  };
  wss.on("connection", (ws) => {
    clients.set(ws, new Set());
    let buf = Buffer.alloc(0);
    ws.on("close", () => clients.delete(ws));
    ws.on("message", (data) => {
      buf = Buffer.concat([buf, data]);
      for (;;) {
        let len = 0, at = 1, shift = 0, done = false;
        while (at < buf.length) {
          const b = buf[at++];
          len += (b & 127) * 2 ** shift;
          shift += 7;
          if (b < 128) { done = true; break; }
        }
        if (!done || buf.length < at + len) return;
        const kind = buf[0] >> 4, body = buf.subarray(at, at + len);
        buf = buf.subarray(at + len);
        if (kind === 1) send(ws, 0x20, Buffer.from([0, 0]));
        else if (kind === 12) send(ws, 0xd0, Buffer.alloc(0));
        else if (kind === 8) {
          const n = body.readUInt16BE(2);
          clients.get(ws).add(body.subarray(4, 4 + n).toString());
          send(ws, 0x90, Buffer.from([body[0], body[1], 0]));
        } else if (kind === 3) {
          const topic = body.subarray(2, 2 + body.readUInt16BE(0)).toString();
          traffic.push({ topic, body: Buffer.from(body) });
          for (const [c, topics] of clients) if (topics.has(topic)) send(c, 0x30, body);
        }
      }
    });
  });
  return new Promise((resolve) =>
    http.listen(0, "127.0.0.1", () =>
      resolve({
        url: `ws://127.0.0.1:${http.address().port}/mqtt`,
        traffic,
        drop: () => [...clients.keys()].forEach((c) => c.terminate()),
        stop: () => (wss.close(), http.closeAllConnections(), http.close()),
      })
    )
  );
}
