// Testes ponta a ponta: servidor real + Chromium + vídeo sintético (Linux, com ffmpeg instalado).
// Uso: cargo build && node tests/e2e/run.mjs [filtro]
import { execSync } from "node:child_process";
import { createServer } from "node:http";
import { rmSync, writeFileSync } from "node:fs";
import assert from "node:assert/strict";
import { Host, chromium, frames, overlay, sleep, until, watching } from "./harness.mjs";

const tests = {
  async "só o convidado aprovado recebe a autorização"(h) {
    const spyContext = await h.context();
    const spy = await h.guest(spyContext, "Bia");
    const heard = await spy.evaluateHandle(`(() => {
      const heard = [];
      const w = new WebSocket("ws://" + location.host + "/ws/lobby");
      w.onmessage = (e) => heard.push(e.data);
      return new Promise((r) => (w.onopen = () => r(heard)));
    })()`);
    const anaContext = await h.context();
    const ana = await h.play(anaContext);

    const token = (await anaContext.cookies()).find((c) => c.name === "deixajogar_session");
    assert.ok(token?.httpOnly && token.sameSite === "Strict");
    assert.equal(new URL(ana.url()).search, "", "nada de credencial na URL");
    const messages = await heard.jsonValue();
    assert.ok(messages.some((m) => m.includes("request_updated")));
    assert.ok(!messages.join().includes(token.value), "credencial vazou no lobby");
    assert.ok(!JSON.stringify(await h.state()).includes(token.value));
    assert.ok(!h.log.includes(token.value), "credencial no log");

    await spy.goto(`${h.url}/play.html`);
    await until("Bia barrada", async () => (await overlay(spy)) === "Sessão encerrada");
    assert.ok(await watching(ana));
  },

  async "cancelar no lobby retira o pedido"(h) {
    const page = await h.guest(await h.context());
    await page.reload();
    await until("espera retomada", () => page.isVisible("#waitModal"));
    await page.click("#closeModalBtn");
    await until("fila vazia", async () => (await h.state()).pending_requests.length === 0);
  },

  async "recarregar e cair voltam à mesma partida; Sair encerra"(h) {
    const page = await h.play(await h.context());
    const id = (await h.state()).active_session.id;
    await page.reload();
    await until("vídeo após recarregar", () => watching(page));

    await page.evaluate("ws.close()");
    await until("aviso", async () => (await overlay(page)) === "Reconectando...", 3000);
    await until("vídeo após queda", () => watching(page));

    await page.evaluate("connectionLost('teste')");
    await page.click("#retryBtn");
    await until("vídeo após Tentar Novamente", () => watching(page));
    assert.equal((await h.state()).active_session.id, id);

    await page.click("#leaveBtn");
    await until("sessão encerrada já", async () => !(await h.state()).active_session, 3000);
  },

  async "segunda aba assume sem derrubar a partida"(h) {
    const context = await h.context();
    const first = await h.play(context);
    const second = await context.newPage();
    await second.goto(`${h.url}/play.html`);
    await until("vídeo na segunda", () => watching(second));
    await until("aviso na primeira", async () => (await overlay(first)) === "Aberto em outra aba");
    await sleep(2500);
    assert.ok(await watching(second));
    assert.equal((await h.state()).active_session.connected, true);
  },

  async "imagem volta rápido quando a captura reinicia"(h) {
    const page = await h.play(await h.context());
    // Antes da correção, a demora crescia com o tempo de partida (12 s -> ~10 s congelado)
    await sleep(12000);
    const before = await frames(page);
    h.killCapture();
    await sleep(500);
    const mark = await frames(page);
    assert.ok(mark >= before);
    const ms = await until("quadros novos", async () => (await frames(page)) > mark + 3, 6000);
    console.log(`    imagem voltou em ~${ms + 500} ms`);
  },

  async "captura falhando avisa o convidado e se recupera"(h) {
    const page = await h.play(await h.context());
    writeFileSync(h.failFlag, "");
    h.killCapture();
    await until("aviso", async () => (await overlay(page)) === "A imagem parou", 14000);
    assert.ok(await page.isVisible("#retryBtn"));
    rmSync(h.failFlag);
    await until("vídeo de volta", () => watching(page), 12000);
  },

  async "encerrar no painel corta o convidado"(h) {
    const page = await h.play(await h.context());
    const panel = await (await h.context()).newPage();
    await panel.goto(`${h.url}/host.html`);
    await panel.click("#killBtn");
    await until("aviso", async () => (await overlay(page)) === "Sessão encerrada", 3000);
    await sleep(1500);
    assert.equal((await h.state()).active_session, null);
    assert.throws(() => execSync(`pgrep -P ${h.proc.pid}`), "FFmpeg deveria ter parado");
  },

  async "Ctrl+C avisa o convidado e não deixa FFmpeg rodando"(h) {
    const page = await h.play(await h.context());
    const panel = await (await h.context()).newPage();
    await panel.goto(`${h.url}/host.html`);
    const children = execSync(`pgrep -P ${h.proc.pid}`).toString().trim().split("\n");
    h.proc.kill("SIGINT");
    await until("aviso", async () => (await overlay(page)) === "Sessão encerrada", 3000);
    await until("processo encerrado", () => h.proc.exitCode !== null, 4000);
    for (const pid of children) assert.throws(() => process.kill(Number(pid), 0), "FFmpeg órfão");
  },

  async "controle na tela completo e acessível em tela cheia"(h) {
    const page = await h.play(await h.context({ viewport: { width: 360, height: 800 } }));
    const panel = await (await h.context()).newPage();
    await panel.goto(`${h.url}/host.html`);
    // Sem placa de vídeo, compilar o 3D ocupa o painel por alguns segundos
    await until("painel pronto", () => panel.evaluate("!!window.monitor3d"), 15000);
    await sleep(500);
    await page.click("#toggleVPadBtn");

    const covered = () =>
      page.evaluate(() =>
        [...document.querySelectorAll(".vpad-btn, .vpad-stick, #leaveBtn, #fullscreenBtn")]
          .filter((el) => {
            const b = el.getBoundingClientRect();
            const hit = document.elementFromPoint(b.x + b.width / 2, b.y + b.height / 2);
            return !hit || !el.contains(hit) || b.left < 0 || b.right > innerWidth || b.top < 0;
          })
          .map((el) => el.textContent.trim() || el.dataset.stick)
      );
    assert.deepEqual(await covered(), [], "360x800");
    await page.click("#fullscreenBtn");
    await until("tela cheia", () => page.evaluate("!!document.fullscreenElement"));
    assert.deepEqual(await covered(), [], "tela cheia");
    await page.click("#fullscreenBtn");
    await until("fim da tela cheia", () => page.evaluate("!document.fullscreenElement"));
    await page.setViewportSize({ width: 740, height: 360 });
    assert.deepEqual(await covered(), [], "740x360");

    const resting = await page.locator(".virtual-pad").boundingBox();
    const hold = async (selector, dx, dy, check) => {
      const b = await page.locator(selector).boundingBox();
      await page.mouse.move(b.x + b.width / 2, b.y + b.height / 2);
      await page.mouse.down();
      await page.mouse.move(b.x + b.width / 2 + dx, b.y + b.height / 2 + dy);
      const during = await page.locator(".virtual-pad").boundingBox();
      assert.deepEqual(during, resting, "o controle não pode pular ao apertar");
      await until(`${selector} no painel`, () => panel.evaluate(check), 3000);
      await page.mouse.up();
    };
    await hold('[data-bit="1"]', 0, 0, `!!document.querySelector('[data-viz-bit="1"].active')`);
    await hold('[data-trigger="rt"]', 0, 0, `rtBar.style.width === "100%"`);
    await hold('[data-stick="l"]', 0, -50, `/- 2\\d[.\\d]*px\\)\\)$/.test(lStickDot.style.transform)`);
    await until("tudo solto", () =>
      panel.evaluate(`!document.querySelector("[data-viz-bit].active") && rtBar.style.width === "0%"`)
    );
  },

  async "durante o jogo nada disputa a GPU nem segura quadros"(h) {
    // Com animações permitidas, como em um navegador comum
    const context = await h.context({ reducedMotion: "no-preference" });
    const page = await h.guest(context);
    await h.approve();
    const requested = [];
    page.on("request", (r) => requested.push(r.url()));
    await page.waitForURL("**/play.html");
    await until("vídeo", () => watching(page));
    assert.ok(!requested.some((u) => /scene|three/.test(u)), "3D carregado no player");
    assert.equal(await page.evaluate(`document.querySelectorAll("canvas").length`), 0);
    const running = () => page.evaluate(`document.getAnimations().filter((a) => a.playState === "running").length`);
    await until("animações paradas", async () => (await running()) === 0, 2000);
    const sdp = await page.evaluate("pc.remoteDescription.sdp");
    assert.match(sdp, /playout-delay/, "exibição imediata não foi negociada");

    // Uma mudança no controle sai logo e é repetida, sem esperar o próximo envio periódico
    const sent = await page.evaluate(async () => {
      const times = [];
      const send = dc.send.bind(dc);
      dc.send = (d) => {
        if (JSON.parse(d).buttons === 1) times.push(performance.now());
        send(d);
      };
      const start = performance.now();
      document.querySelector('[data-bit="1"]').dispatchEvent(new PointerEvent("pointerdown"));
      await new Promise((r) => setTimeout(r, 200));
      return times.map((t) => t - start);
    });
    assert.ok(sent[0] < 5, `toque levou ${sent[0]} ms para sair`);
    assert.ok(sent.filter((t) => t < 45).length >= 3, `sem repetição rápida: ${sent}`);
  },

  async "lobby em 3D carrega e o painel só desenha quando precisa"(h) {
    const context = await h.context({ reducedMotion: "no-preference" });
    const errors = [];
    const lobby = await context.newPage();
    lobby.on("pageerror", (e) => errors.push(e.message));
    await lobby.goto(h.url);
    await until("cena 3D", () => lobby.evaluate(`document.body.classList.contains("has-3d")`), 15000);
    await lobby.close();

    const panel = await context.newPage();
    panel.on("pageerror", (e) => errors.push(e.message));
    await panel.addInitScript(() => {
      window.draws = 0;
      const raf = window.requestAnimationFrame.bind(window);
      window.requestAnimationFrame = (f) => (window.draws++, raf(f));
    });
    await panel.goto(`${h.url}/host.html`);
    await until("controle 3D", () => panel.evaluate("!!window.monitor3d && draws > 0"), 15000);
    await sleep(1000);
    await panel.evaluate("draws = 0");
    await sleep(1000);
    assert.equal(await panel.evaluate("draws"), 0, "painel parado não pode gastar GPU do jogo");
    await panel.evaluate(`monitor3d.apply({ buttons: 1, lt: 0, rt: 0, lx: 0, ly: 0, rx: 0, ry: 0 })`);
    await until("desenha ao receber comando", () => panel.evaluate("draws > 0"), 2000);
    assert.deepEqual(errors, []);
  },

  async "tela maior que 1080p é reduzida"(h) {
    const page = await h.play(await h.context());
    await until("resolução", () => page.evaluate(`remoteVideo.videoHeight === 1080`));
    assert.equal(await page.evaluate("remoteVideo.videoWidth"), 1920);
  },

  async "outro site não controla o anfitrião"(h) {
    await h.guest(await h.context());
    const site = createServer((_, res) => {
      res.setHeader("Content-Type", "text/html");
      res.end("<h1>outro site</h1>");
    }).listen(0);
    try {
      const evil = await (await h.context()).newPage();
      await evil.goto(`http://localhost:${site.address().port}/`);
      const sockets = await evil.evaluate(
        (base) =>
          Promise.all(
            ["/ws/host", "/ws/lobby"].map(
              (path) =>
                new Promise((r) => {
                  const w = new WebSocket(base.replace("http", "ws") + path);
                  w.onopen = () => r("aberto");
                  w.onerror = () => r("recusado");
                })
            )
          ),
        h.url
      );
      assert.deepEqual(sockets, ["recusado", "recusado"]);
      const [req] = (await h.state()).pending_requests;
      await evil.evaluate(
        (url) => fetch(url, { method: "POST", mode: "no-cors" }),
        `${h.url}/api/host/requests/${req.id}/approve`
      );
      assert.equal((await h.state()).active_session, null);
      assert.equal((await h.state()).pending_requests.length, 1);
    } finally {
      site.close();
    }
  },
};
const environments = {
  "tela maior que 1080p é reduzida": { E2E_SCREEN: "2560x1440" },
};

const queue = Object.entries(tests).filter(([name]) => name.includes(process.argv[2] ?? ""));
const browser = await chromium.launch();
let port = 18100 + (process.pid % 1000) * 20;
let failed = 0;
async function worker() {
  for (let next; (next = queue.shift()); ) {
    const [name, run] = next;
    const start = Date.now();
    let host;
    try {
      host = await Host.start(browser, port++, environments[name]);
      await run(host);
      const video = host.videoMs ? `, vídeo em ${(host.videoMs / 1000).toFixed(1)}s` : "";
      console.log(`ok      ${name} (${((Date.now() - start) / 1000).toFixed(1)}s${video})`);
    } catch (e) {
      failed++;
      console.log(`FALHOU  ${name}\n${e.stack}\n--- log do servidor\n${host?.log.slice(-3000)}`);
    } finally {
      await host?.stop();
    }
  }
}
await Promise.all([worker(), worker(), worker()]);
await browser.close();
console.log(failed ? `${failed} falha(s)` : "Todos os testes ponta a ponta passaram.");
process.exit(failed ? 1 : 0);
