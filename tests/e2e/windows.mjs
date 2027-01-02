// Ensaio em Windows de verdade: o executável final, download e driver reais, captura real de tela e
// janela, e os servidores públicos reais. Roda no GitHub Actions (precisa de internet).
import { execSync, spawn, spawnSync } from "node:child_process";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { readFileSync } from "node:fs";
import assert from "node:assert/strict";
import { Host, binary, chromium, sleep, until, watching } from "./harness.mjs";

const browser = await chromium.launch({ args: ["--autoplay-policy=no-user-gesture-required"] });
const typed = join(tmpdir(), "dj-digitado.txt");
const clicked = join(tmpdir(), "dj-clique.txt");
// Janela verde que faz o papel do jogo. Sem placa de vídeo, só janelas clássicas são capturáveis.
const form = `
  Add-Type -AssemblyName System.Windows.Forms, System.Drawing
  $f = New-Object Windows.Forms.Form -Property @{ Text='Jogo de Ensaio'; Width=900; Height=640; StartPosition='Manual'; Left=60; Top=60; TopMost=$true }
  $f.BackColor = [Drawing.Color]::FromArgb(0, 200, 0)
  $b = New-Object Windows.Forms.Label -Property @{ Width=60; Height=60 }; $f.Controls.Add($b)
  $x = New-Object Windows.Forms.TextBox -Property @{ Left=100; Top=10; Width=300 }; $f.Controls.Add($x); $f.ActiveControl = $x
  $x.Add_TextChanged({ [IO.File]::WriteAllText($env:DJ_TYPED, $x.Text) })
  $f.Add_MouseDown({ param($s, $e) [IO.File]::WriteAllText($env:DJ_CLICK, "$($e.Button) $([math]::Round($e.X / $f.ClientSize.Width, 2)) $([math]::Round($e.Y / $f.ClientSize.Height, 2))") })
  $n = 0; $t = New-Object Windows.Forms.Timer -Property @{ Interval=15 }
  $t.Add_Tick({ $script:n++; $b.BackColor = [Drawing.Color]::FromArgb(0, 150 + ($script:n % 2) * 40, 0) }); $t.Start()
  [void]$f.ShowDialog()`;
const game = spawn("powershell", ["-NoProfile", "-STA", "-Command", form], { stdio: "ignore", env: { ...process.env, DJ_TYPED: typed, DJ_CLICK: clicked } });
await sleep(6000);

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

  const times = [];
  for (let i = 0; i < 8; i++) {
    await page.evaluate("connectionLost('ensaio')");
    await sleep(200);
    times.push(await until("reconexão", () => watching(page), 15000));
  }
  step(`8 reconexões seguidas, em ${times.map((t) => (t / 1000).toFixed(1)).join(", ")} s`);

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
    if (g > 150 && r < 70 && b < 70) return true;
    throw new Error(`cor ${[r, g, b]}`);
  }, 20000);
  step("janela escolhida ao vivo");

  const lost = () => page.evaluate(`(async () => { let v; (await pc.getStats()).forEach((r) => { if (r.type === "inbound-rtp" && r.kind === "video") v = [r.packetsReceived, r.packetsLost]; }); return v; })()`);
  const [got0, lost0] = await lost();
  await sleep(6000);
  const [got1, lost1] = await lost();
  console.log(`        ${got1 - got0} pacotes, ${lost1 - lost0} perdidos`);
  assert.equal(lost1 - lost0, 0, "pacotes perdidos dentro do próprio PC");
  step("vídeo sem perda nenhuma");

  await page.click("#keyboardBtn");
  await host.panel.locator(".request button", { hasText: "Liberar" }).click();
  await until("liberado", () => page.evaluate(`document.body.classList.contains("typing")`));
  const box = await page.locator("#remoteVideo").boundingBox();
  const size = await page.evaluate("[remoteVideo.videoWidth, remoteVideo.videoHeight]");
  const scale = Math.min(box.width / size[0], box.height / size[1]);
  const point = (x, y) => [box.x + box.width / 2 + (x - 0.5) * size[0] * scale, box.y + box.height / 2 + (y - 0.5) * size[1] * scale];
  await page.mouse.click(...point(0.25, 0.75));
  const read = (f) => { try { return readFileSync(f, "utf8"); } catch (_) { return ""; } };
  await until("clique", () => /^Left/.test(read(clicked)), 8000);
  const [, cx, cy] = read(clicked).replaceAll(",", ".").split(" ").map(Number);
  assert.ok(Math.abs(cx - 0.25) < 0.03 && Math.abs(cy - 0.75) < 0.03, `clique caiu em ${cx}, ${cy}`);
  step(`clique cai no lugar certo (${cx}, ${cy})`);
  await page.keyboard.press("KeyO");
  await page.keyboard.press("KeyI");
  await until("texto", () => read(typed) === "oi", 8000).catch((e) => { throw new Error(`${e.message} digitado: "${read(typed)}"`); });
  step("o que o amigo digita aparece no Windows");
  await page.keyboard.press("Control+Alt+KeyQ");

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
  await until("controle no Windows", async () => Number(pads()) >= 1, 45000).catch((e) => {
    console.log(execSync(`powershell -NoProfile -Command "Get-PnpDevice | Where-Object { $_.InstanceId -match 'VID_045E|VIGEM|Nefarius' -or $_.FriendlyName -match 'Virtual Gamepad|Xbox' } | Format-List Status,Problem,ProblemDescription,FriendlyName,InstanceId; Get-WindowsDriver -Online -ErrorAction SilentlyContinue | Where-Object OriginalFileName -match 'xusb|vigem' | Format-List OriginalFileName; Test-Path C:\\Windows\\INF\\xusb22.inf"`).toString());
    throw e;
  });
  step("Windows reconhece o controle do amigo");

  console.log("        sons:", JSON.stringify((await host.state()).sounds));
  await page.click("#leaveBtn");
  await until("controle retirado", async () => Number(pads()) === 0, 30000);
  step("sair desliga o controle");

  // Fechado à força (travou, Gerenciador de Tarefas): nada pode continuar capturando a tela
  const again = await host.knock(await host.context(), "Bia");
  await host.accept("Bia");
  await again.waitForURL("**/play.html");
  await until("vídeo de novo", () => watching(again), 40000);
  const captures = () => spawnSync("tasklist", ["/FI", "IMAGENAME eq ffmpeg.exe", "/NH"]).stdout.toString().match(/ffmpeg\.exe/g)?.length ?? 0;
  assert.ok(captures() > 0);
  host.proc.kill("SIGKILL");
  await until("captura encerrada junto", () => captures() === 0, 8000);
  step("fechar à força também encerra a captura");

  // Como a pessoa abre: dois cliques, sem nenhum ajuste. Abre a janela e fecha junto com ela.
  const data = join(host.dir, "janela");
  const app = spawn(binary, { env: { ...process.env, DEIXAJOGAR_DATA: data, DEIXAJOGAR_PORT: "21500" }, stdio: "ignore" });
  const edges = () => Number(execSync(`powershell -NoProfile -Command "(Get-CimInstance Win32_Process -Filter \\"Name='msedge.exe'\\" | Where-Object { $_.CommandLine -like '*--app=http://127.0.0.1:21500*' } | Measure-Object).Count"`).toString());
  await until("janela do app", () => edges() > 0, 40000);
  await sleep(6000);
  assert.equal(app.exitCode, null, "o app fechou sozinho");
  const text = readFileSync(join(data, "registro.txt"), "utf8");
  assert.ok(text.includes("Janela em"), text);
  step("dois cliques abrem a janela do app");
  execSync(`powershell -NoProfile -Command "Get-Process msedge | Where-Object MainWindowTitle -like '*DeixaJogar*' | ForEach-Object { [void]$_.CloseMainWindow() }"`);
  await until("app encerrado", () => app.exitCode !== null, 30000);
  step("fechar a janela fecha o app");

  const needs = readFileSync(binary).toString("latin1").match(/vcruntime\d+\.dll|msvcp\d+\.dll/gi) ?? [];
  assert.deepEqual(needs, [], "pediria instalação extra num PC limpo");
  step("não depende de nada instalado");
} catch (e) {
  console.log(`FALHOU  ${e.stack}\n--- registro do app\n${host.log.slice(-6000)}`);
  process.exitCode = 1;
} finally {
  game.kill();
  await host.stop();
  await browser.close();
}
process.exit();
