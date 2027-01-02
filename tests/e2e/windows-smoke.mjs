// Smoke test real no Windows: sobe o deixajogar.exe com FFmpeg real,
// pede acesso no lobby, aprova no painel e verifica se o video chega no /play.html.
// Uso: node tests/e2e/windows-smoke.mjs
import { spawn } from "node:child_process";
import { createRequire } from "node:module";
import { existsSync, mkdirSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const { chromium } = createRequire(import.meta.url)("playwright");
const here = dirname(fileURLToPath(import.meta.url));
const root = resolve(here, "../..");
const logsDir = join(root, "logs");
mkdirSync(logsDir, { recursive: true });
const serverLogPath = join(logsDir, "smoke-server.log");

const binary =
  process.env.DEIXAJOGAR_BIN || join(root, "target", "release", "deixajogar.exe");
if (!existsSync(binary)) {
  throw new Error(`Executavel nao encontrado: ${binary}. Rode cargo build --release`);
}

const port = Number(process.env.SMOKE_PORT || 7899);
const baseUrl = `http://127.0.0.1:${port}`;
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

async function until(what, fn, ms = 15000) {
  const start = Date.now();
  let last;
  while (Date.now() - start < ms) {
    try {
      last = await fn();
      if (last) return { value: last, ms: Date.now() - start };
    } catch (e) {
      last = e.message;
    }
    await sleep(200);
  }
  return { error: `timeout ${ms}ms esperando ${what} (ultimo: ${JSON.stringify(last)})` };
}

const report = [];
const mark = (stage, ok, detail = "") => {
  report.push({ stage, ok, detail });
  console.log(`${ok ? "[OK]  " : "[FAIL]"} ${stage}${detail ? " — " + detail : ""}`);
};

let serverLog = "";
const proc = spawn(binary, {
  cwd: root,
  env: {
    ...process.env,
    DEIXAJOGAR_PORT: String(port),
    DEIXAJOGAR_BIND: "127.0.0.1",
    DEIXAJOGAR_AUDIO: process.env.DEIXAJOGAR_AUDIO || "off",
    RUST_LOG: "debug,webrtc=info",
    NO_COLOR: "1",
  },
});
for (const s of [proc.stdout, proc.stderr]) {
  s.on("data", (d) => {
    serverLog += d.toString();
  });
}

let browser;
try {
  const up = await until("server /api/me", async () => {
    const r = await fetch(`${baseUrl}/api/me`);
    return r.ok;
  }, 15000);
  mark("Servidor no ar", !up.error, up.error || `${up.ms}ms`);
  if (up.error) throw new Error(up.error);

  const launchOpts = process.env.CHROME_CHANNEL
    ? { channel: process.env.CHROME_CHANNEL, headless: process.env.HEADLESS !== "0" }
    : { headless: process.env.HEADLESS !== "0" };
  browser = await chromium.launch(launchOpts);

  const guestCtx = await browser.newContext({ reducedMotion: "reduce" });
  const hostCtx = await browser.newContext({ reducedMotion: "reduce" });
  const guest = await guestCtx.newPage();
  const host = await hostCtx.newPage();

  const consoleLogs = [];
  guest.on("console", (m) => consoleLogs.push(`[guest:${m.type()}] ${m.text()}`));
  guest.on("pageerror", (e) => consoleLogs.push(`[guest:pageerror] ${e.message}`));
  host.on("console", (m) => consoleLogs.push(`[host:${m.type()}] ${m.text()}`));

  await host.goto(`${baseUrl}/host.html`);
  await guest.goto(baseUrl);
  await guest.fill("#guestNameInput", "SmokeTest");
  await guest.click("#quickPlayBtn");

  const reqCreated = await until("pedido na fila", async () => {
    const st = await (await fetch(`${baseUrl}/api/host/state`)).json();
    return st.pending_requests.find((r) => r.guest_name === "SmokeTest");
  }, 10000);
  mark("Pedido criado", !reqCreated.error, reqCreated.error || `id=${reqCreated.value.id} (${reqCreated.ms}ms)`);
  if (reqCreated.error) throw new Error(reqCreated.error);

  await guest.waitForSelector("#waitModal:not(.hidden)", { timeout: 5000 });

  // Aprova pelo painel (ou via API se o botao nao estiver visivel)
  const approveRes = await fetch(`${baseUrl}/api/host/requests/${reqCreated.value.id}/approve`, {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ launch_game: false }),
  });
  mark("Pedido aprovado", approveRes.ok, `HTTP ${approveRes.status}`);
  if (!approveRes.ok) throw new Error(await approveRes.text());

  const playLoaded = await until("URL /play.html", () => guest.url().includes("/play.html"), 10000);
  mark("Play carregado", !playLoaded.error, playLoaded.error || guest.url());
  if (playLoaded.error) throw new Error(playLoaded.error);

  // Coleta estado WebRTC / stats por ate 15s
  let lastStats = null;
  let sdpOk = false;
  let iceOk = false;
  let bytesOk = false;
  let framesOk = false;
  let videoOk = false;
  let firstTime = null;
  const start = Date.now();

  while (Date.now() - start < 15000) {
    lastStats = await guest.evaluate(async () => {
      const v = document.querySelector("video");
      const out = {
        pcState: typeof pc !== "undefined" && pc ? pc.connectionState : null,
        iceState: typeof pc !== "undefined" && pc ? pc.iceConnectionState : null,
        sigState: typeof pc !== "undefined" && pc ? pc.signalingState : null,
        hasRemoteDesc: typeof pc !== "undefined" && pc ? Boolean(pc.remoteDescription) : false,
        videoWidth: v ? v.videoWidth : 0,
        videoHeight: v ? v.videoHeight : 0,
        currentTime: v ? v.currentTime : 0,
        readyState: v ? v.readyState : 0,
        paused: v ? v.paused : true,
        overlay:
          typeof overlayMsg !== "undefined" && overlayMsg.classList.contains("hidden")
            ? null
            : typeof overlayTitle !== "undefined"
            ? overlayTitle.textContent
            : null,
        bytesReceived: 0,
        packetsReceived: 0,
        framesDecoded: 0,
        framesReceived: 0,
        codec: null,
      };
      if (typeof pc !== "undefined" && pc) {
        const stats = await pc.getStats();
        const codecs = new Map();
        stats.forEach((r) => {
          if (r.type === "codec") codecs.set(r.id, r.mimeType);
        });
        stats.forEach((r) => {
          if (r.type === "inbound-rtp" && r.kind === "video") {
            out.bytesReceived = r.bytesReceived || 0;
            out.packetsReceived = r.packetsReceived || 0;
            out.framesDecoded = r.framesDecoded || 0;
            out.framesReceived = r.framesReceived || 0;
            out.codec = codecs.get(r.codecId) || null;
          }
        });
      }
      return out;
    });

    if (lastStats.hasRemoteDesc) sdpOk = true;
    if (lastStats.iceState === "connected" || lastStats.iceState === "completed") iceOk = true;
    if (lastStats.bytesReceived > 0) bytesOk = true;
    if (lastStats.framesDecoded > 0) framesOk = true;
    if (lastStats.videoWidth > 0) {
      if (firstTime === null) firstTime = lastStats.currentTime;
      if (lastStats.currentTime > firstTime) videoOk = true;
    }
    if (videoOk && framesOk) break;
    await sleep(500);
  }

  mark("SDP answer recebida", sdpOk, `sigState=${lastStats?.sigState}`);
  mark("ICE conectado", iceOk, `iceState=${lastStats?.iceState}, pcState=${lastStats?.pcState}`);
  mark(
    "RTP bytes recebidos",
    bytesOk,
    `bytes=${lastStats?.bytesReceived}, packets=${lastStats?.packetsReceived}, codec=${lastStats?.codec}`
  );
  mark(
    "Frames decodificados",
    framesOk,
    `decoded=${lastStats?.framesDecoded}, received=${lastStats?.framesReceived}`
  );
  mark(
    "Video renderizando",
    videoOk,
    `${lastStats?.videoWidth}x${lastStats?.videoHeight}, currentTime=${lastStats?.currentTime?.toFixed(2)}, overlay=${lastStats?.overlay}`
  );

  console.log("\n--- Console do navegador ---");
  for (const line of consoleLogs) console.log(line);
  if (consoleLogs.length === 0) console.log("(vazio)");

  if (!framesOk || !videoOk) {
    process.exitCode = 1;
  }
} finally {
  if (browser) await browser.close();
  if (proc.exitCode === null) {
    proc.kill();
    await sleep(500);
  }
  writeFileSync(serverLogPath, serverLog, "utf8");
  console.log(`\nLog completo do servidor salvo em: ${serverLogPath}`);
}
