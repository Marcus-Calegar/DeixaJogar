// Mede a latência real: da "tela" do anfitrião até o quadro ser exibido no navegador, e do botão
// até o pacote sair. Sem rede no meio, então os números são o atraso que o próprio app adiciona.
// Uso: cargo build --release && DEIXAJOGAR_BIN=target/release/deixajogar node tests/e2e/latency.mjs
import { Host, chromium, sleep } from "./harness.mjs";

const fps = process.env.FPS || "120";
const seconds = Number(process.env.SECONDS_MEASURED || 10);
const browser = await chromium.launch({ args: ["--autoplay-policy=no-user-gesture-required"] });
const host = await Host.start(browser, 17000 + (process.pid % 900), {
  E2E_CLOCK: fps,
  DEIXAJOGAR_AUDIO: process.env.AUDIO || "tom", // com som, como numa partida
  DEIXAJOGAR_FPS: fps,
});
const stats = (list) => {
  const s = [...list].sort((a, b) => a - b);
  const at = (q) => s[Math.min(s.length - 1, Math.floor(s.length * q))]?.toFixed(1);
  return { p50: at(0.5), p95: at(0.95), max: s.at(-1)?.toFixed(1), n: s.length };
};
try {
  const page = await host.play(await host.context());
  await sleep(2000);
  const video = await page.evaluate(async (ms) => {
    const v = document.getElementById("remoteVideo");
    const c = new OffscreenCanvas(16, 1).getContext("2d", { willReadFrequently: true });
    const out = [];
    const end = performance.now() + ms;
    await new Promise((done) => {
      const onFrame = () => {
        const now = Date.now() & 0xffff;
        c.drawImage(v, 0, 24, 1280, 16, 0, 0, 16, 1);
        const px = c.getImageData(0, 0, 16, 1).data;
        let t = 0;
        for (let bit = 0; bit < 16; bit++) if (px[bit * 4] > 128) t |= 1 << bit;
        out.push((now - t) & 0xffff);
        if (performance.now() < end) v.requestVideoFrameCallback(onFrame);
        else done();
      };
      v.requestVideoFrameCallback(onFrame);
    });
    return out;
  }, seconds * 1000);

  // Controle físico simulado: muda em instantes que não coincidem com a tela
  const input = await page.evaluate(async () => {
    const pad = {
      connected: true, mapping: "standard", index: 0, id: "teste", axes: [0, 0, 0, 0],
      buttons: Array.from({ length: 17 }, () => ({ pressed: false, value: 0 })),
    };
    navigator.getGamepads = () => [pad];
    const send = dc.send.bind(dc);
    let changedAt = null;
    const out = [];
    dc.send = (data) => {
      const text = typeof data === "string" ? data : new TextDecoder().decode(data);
      if (changedAt !== null && (JSON.parse(text).buttons & 1) === (pad.buttons[0].pressed ? 1 : 0)) {
        out.push(performance.now() - changedAt);
        changedAt = null;
      }
      send(data);
    };
    for (let i = 0; i < 80; i++) {
      await new Promise((r) => setTimeout(r, 41 + (i % 13)));
      pad.buttons[0].pressed = !pad.buttons[0].pressed;
      changedAt = performance.now();
    }
    return out;
  });
  console.log(`vídeo (captura -> exibição) ${fps} fps, ms:`, stats(video));
  console.log("botão -> pacote enviado, ms:", stats(input));
} finally {
  await host.stop();
  await browser.close();
}
