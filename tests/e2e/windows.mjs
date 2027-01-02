// Ensaio em Windows de verdade: o executável final, download e driver reais, captura real de tela e
// janela, e os servidores públicos reais. Roda no GitHub Actions (precisa de internet).
import { execSync, spawnSync } from "node:child_process";
import { join } from "node:path";
import assert from "node:assert/strict";
import { Host, chromium, overlay, sleep, until, watching } from "./harness.mjs";

const args = ["--autoplay-policy=no-user-gesture-required"];
const browser = await chromium.launch({ args });
// Janela colorida que faz o papel do jogo
const game = await chromium.launch({ headless: false, args: [...args, "--window-size=900,640", "--window-position=40,40"] });
const scene = await (await game.newContext({ viewport: null })).newPage();
await scene.setContent(`<title>Jogo de Ensaio</title><body style="margin:0;background:#00c800;overflow:hidden">
  <canvas width=60 height=60></canvas><script>
  const g=document.querySelector("canvas").getContext("2d");let n=0;
  (function f(){g.fillStyle=n++%2?"#00c800":"#00c000";g.fillRect(0,0,60,60);requestAnimationFrame(f)})()</script>`);

const host = await Host.start(browser, 21000, {
  DEIXAJOGAR_BROKERS: undefined,
  DEIXAJOGAR_STUN: undefined,
  DEIXAJOGAR_AUDIO: undefined,
});
const step = (name) => console.log(`ok      ${name}`);
try {
  const code = await host.open();
  step(`código ${code.length} letras pelos servidores públicos`);

  await until("vídeo preparado", async () => (await host.state()).setup.video.state === "ready", 240000);
  step("o app baixou e preparou o FFmpeg sozinho");

  const list = await (await fetch(`${host.url}/api/sources`)).json();
  console.log(list.map((s) => `        ${s.kind}: ${s.title} (${s.width}x${s.height}${s.hz ? `, ${s.hz} Hz` : ""})`).join("\n"));
  const target = list.find((s) => s.title.startsWith("Jogo de Ensaio"));
  assert.ok(target, "a janela do jogo não apareceu na lista");
  step("lista de telas e janelas");

  // A captura moderna exige placa de vídeo. Aqui não há, então vale a simulada do Windows (WARP):
  // confere se as opções do gfxcapture existem e pegam a janela certa.
  const ffmpeg = join(host.env.DEIXAJOGAR_DATA, "ffmpeg.exe");
  for (const adapter of ["0", "1"]) {
    const filter = `gfxcapture=hwnd=${target.id}:max_framerate=120:width=640:height=456:resize_mode=scale_aspect,hwdownload,format=bgra,scale=1:1`;
    const run = spawnSync(ffmpeg, ["-hide_banner", "-loglevel", "error", "-init_hw_device", `d3d11va=gpu:${adapter}`, "-filter_hw_device", "gpu",
      "-f", "lavfi", "-i", filter, "-frames:v", "3", "-f", "rawvideo", "-pix_fmt", "rgb24", "-"], { timeout: 15000 });
    console.log(`        gfxcapture na placa ${adapter}: saída ${run.status}, cor ${JSON.stringify([...run.stdout.slice(-3)])} ${run.stderr.toString().trim().split("\n")[0].slice(0, 160)}`);
  }

  const page = await host.knock(await host.context());
  await host.accept();
  await page.waitForURL("**/play.html");
  await until("vídeo da tela", () => watching(page), 40000);
  step(`tela inteira ao vivo (${await page.textContent("#encoderText")})`);

  await host.panel.evaluate((id) => post("/api/media", { source: ["window", id] }), target.id);
  const color = () =>
    page.evaluate(() => {
      const v = document.getElementById("remoteVideo");
      const c = new OffscreenCanvas(1, 1).getContext("2d");
      c.drawImage(v, v.videoWidth * 0.5, v.videoHeight * 0.7, 2, 2, 0, 0, 1, 1);
      return [...c.getImageData(0, 0, 1, 1).data].slice(0, 3);
    });
  await until("só a janela do jogo", async () => {
    const [r, g, b] = await color();
    return g > 150 && r < 70 && b < 70;
  }, 20000);
  step("janela escolhida ao vivo");

  const thumb = await fetch(`${host.url}/api/sources/window/${target.id}/thumbnail`);
  assert.equal(thumb.headers.get("content-type"), "image/jpeg");
  step("miniatura da janela");

  await host.panel.evaluate(`post("/api/setup/controller")`);
  await until("driver", async () => {
    const s = (await host.state()).setup.controller;
    if (s.state === "failed") throw new Error(s.message);
    return s.state === "ready";
  }, 180000);
  step("o app instalou o controle virtual sozinho");

  // O Windows precisa enxergar um controle Xbox plugado pelo app
  const pads = () => execSync(`powershell -NoProfile -Command "(Get-PnpDevice -PresentOnly | Where-Object { $_.InstanceId -like 'USB\\VID_045E&PID_028E*' } | Measure-Object).Count"`).toString().trim();
  await until("controle no Windows", async () => Number(pads()) >= 1, 30000);
  step("Windows reconhece o controle do amigo");

  console.log("        sons:", JSON.stringify((await host.state()).sounds));
  await page.click("#leaveBtn");
  await until("controle retirado", async () => Number(pads()) === 0, 30000);
  step("sair desliga o controle");
} catch (e) {
  console.log(`FALHOU  ${e.stack}\n--- registro do app\n${host.log.slice(-6000)}`);
  process.exitCode = 1;
} finally {
  await host.stop();
  await game.close();
  await browser.close();
}
process.exit();
