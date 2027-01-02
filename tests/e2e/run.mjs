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
    await until("painel conectado", async () => (await panel.textContent("#hostConnBadge")).includes("Conectado"));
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

  async "sem placa de vídeo o 3D se desliga e tudo funciona"(h) {
    // O Chromium de teste não tem GPU: é exatamente esse caso
    const context = await h.context({ reducedMotion: "no-preference" });
    const lobby = await h.guest(context);
    await sleep(1500);
    assert.equal(await lobby.evaluate(`document.body.classList.contains("has-3d")`), false);
    const panel = await context.newPage();
    await panel.goto(`${h.url}/host.html`);
    await until("canvas retirado", async () => (await panel.locator("#padMonitor").count()) === 0);
    await panel.click('[data-action="approve"]');
    await until("convidado dentro", async () => !!(await h.state()).active_session);
  },

  async "lobby em 3D carrega e o painel só desenha quando precisa"(h) {
    const context = await h.context({ reducedMotion: "no-preference" });
    await context.addInitScript(() => localStorage.setItem("deixajogar_3d", "sempre"));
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

  async "pausa esconde a tela de verdade e volta sozinha"(h) {
    const page = await h.play(await h.context());
    const id = (await h.state()).active_session.id;
    // Cor média do vídeo recebido: a tela de teste é colorida, a pausa é um azul liso
    const color = () =>
      page.evaluate(() => {
        const c = new OffscreenCanvas(8, 8).getContext("2d");
        c.drawImage(document.getElementById("remoteVideo"), 0, 0, 8, 8);
        const d = c.getImageData(0, 0, 8, 8).data;
        let far = 0;
        for (let i = 0; i < d.length; i += 4) {
          far = Math.max(far, Math.abs(d[i] - 21), Math.abs(d[i + 1] - 24), Math.abs(d[i + 2] - 63));
        }
        return far;
      });
    assert.ok((await color()) > 60, "antes da pausa a tela aparece");

    await h.post("/api/host/media", { paused: true });
    await until("aviso", async () => (await overlay(page)) === "Pausa rapidinha", 3000);
    await until("imagem neutra", async () => (await color()) < 14, 4000);
    const ffmpeg = execSync(`ps -o args= --ppid ${h.proc.pid}`).toString();
    assert.ok(!ffmpeg.includes("testsrc2"), "a tela ainda está sendo capturada");
    // Nem reiniciar a captura nem recarregar a página pode revelar a tela
    h.killCapture();
    await page.reload();
    await until("imagem neutra de novo", async () => (await frames(page)) > 3 && (await color()) < 14);
    assert.equal(await overlay(page), "Pausa rapidinha");

    await h.post("/api/host/media", { paused: false });
    await until("jogo de volta", async () => (await watching(page)) && (await color()) > 60, 8000);
    assert.equal((await h.state()).active_session.id, id);
  },

  async "três amigos jogam juntos com uma captura só"(h) {
    const ana = await h.play(await h.context(), "Ana");
    const bia = await h.play(await h.context(), "Bia");
    const caio = await h.play(await h.context(), "Caio");
    const captures = () => execSync(`pgrep -c -P ${h.proc.pid}`).toString().trim();
    assert.equal(captures(), "1");
    assert.deepEqual((await h.state()).sessions.map((s) => [s.guest_name, s.controller]), [["Ana", 2], ["Bia", 3], ["Caio", 4]]);

    const panel = await (await h.context()).newPage();
    await panel.goto(`${h.url}/host.html`);
    await until("três vagas no painel", async () => (await panel.locator(".seat").count()) === 3);
    for (const p of [ana, caio]) await p.evaluate("window.samePc = pc");
    await panel.locator(".seat", { hasText: "Bia" }).locator("button").click();
    await until("Bia fora", async () => (await overlay(bia)) === "Sessão encerrada", 4000);
    for (const p of [ana, caio]) {
      await until("os outros continuam", () => watching(p), 4000);
      assert.ok(await p.evaluate("window.samePc === pc && pc.connectionState === 'connected'"), "sem reconectar");
    }
    assert.equal(captures(), "1");

    // O monitor mostra só o controle escolhido
    await panel.locator(".seat", { hasText: "Caio" }).click();
    await caio.evaluate("virtualButtonsMask = 1");
    await until("A do Caio", () => panel.evaluate(`!!document.querySelector('[data-viz-bit="1"].active')`), 3000);
    await panel.locator(".seat", { hasText: "Ana" }).click();
    await sleep(600);
    assert.ok(!(await panel.evaluate(`!!document.querySelector('[data-viz-bit="1"].active')`)));
  },

  async "som chega ao convidado e obedece aos botões"(h) {
    const page = await h.play(await h.context());
    const energy = () =>
      page.evaluate(`(async () => {
        let e = 0;
        (await pc.getStats()).forEach((r) => {
          if (r.type === "inbound-rtp" && r.kind === "audio") e = r.totalAudioEnergy || 0;
        });
        return e;
      })()`);
    const growing = async () => {
      const a = await energy();
      await sleep(500);
      return (await energy()) - a > 0.001;
    };
    await until("som tocando", growing);
    assert.equal(await page.evaluate("remoteAudio.paused"), false);
    await h.post("/api/host/media", { audio: false });
    await until("anfitrião desligou", async () => !(await growing()), 4000);
    await h.post("/api/host/media", { audio: true });
    await until("anfitrião religou", growing, 4000);
    await h.post("/api/host/media", { paused: true });
    await until("pausa cala o som", async () => !(await growing()), 4000);
    await h.post("/api/host/media", { paused: false });
    await until("jogo de volta", () => watching(page), 8000);
    await page.click("#soundBtn");
    assert.equal(await page.evaluate("remoteAudio.muted"), true);
    await page.reload();
    await until("preferência lembrada", () => page.evaluate("remoteAudio.srcObject && remoteAudio.muted"));
  },

  async "controle genérico é configurado no lobby e vibra no jogo"(h) {
    const context = await h.context();
    await context.addInitScript(() => {
      // Modelo de controle barato: sem layout padrão, gatilho em eixo e direcional em eixo único
      const pad = (window.fakePad = {
        connected: true, mapping: "", id: "Generico USB", index: 0,
        buttons: Array.from({ length: 12 }, () => ({ pressed: false, value: 0 })),
        axes: [0, 0, 0, -1, 0, 0, 0, 0, 0, 3.28],
        vibrationActuator: {
          effects: [],
          playEffect(_, e) {
            this.effects.push(e);
            return Promise.resolve();
          },
        },
      });
      navigator.getGamepads = () => [pad, null, null, null];
    });
    const lobby = await context.newPage();
    await lobby.goto(h.url);
    await lobby.click("#padSetupBtn");
    const title = () => lobby.textContent("#padSetupTitle");
    const use = async (expected, apply, release) => {
      await until(expected, async () => (await title()) === expected, 3000);
      await lobby.evaluate(apply);
      await until("passo aceito", async () => (await title()) !== expected, 3000);
      await lobby.evaluate(release);
      await sleep(60);
    };
    const button = (i) => [`fakePad.buttons[${i}] = { pressed: true, value: 1 }`, `fakePad.buttons[${i}] = { pressed: false, value: 0 }`];
    const axis = (i, v, rest = 0) => [`fakePad.axes[${i}] = ${v}`, `fakePad.axes[${i}] = ${rest}`];
    await use("Aperte A", ...button(2)); // A e B em posições trocadas
    await use("Aperte B", ...button(1));
    for (const s of ["Aperte X", "Aperte Y", "Aperte LB", "Aperte RB"]) await use(s, `padSetupSkip.click()`, "0");
    await use("Aperte LT até o fim", ...axis(3, 1, -1));
    for (const s of ["Aperte RT até o fim", "Aperte Select", "Aperte Start"]) await use(s, `padSetupSkip.click()`, "0");
    await use("Direcional para cima", ...axis(9, -1, 3.28));
    await use("Direcional para baixo", ...axis(9, 0.142, 3.28));
    await use("Direcional para a esquerda", ...axis(9, 0.714, 3.28));
    await use("Direcional para a direita", ...axis(9, -0.428, 3.28));
    await use("Analógico esquerdo para a direita", ...axis(0, 1));
    await use("Analógico esquerdo para baixo", ...axis(1, 1));
    await use("Analógico direito para a direita", ...axis(4, 1));
    await use("Analógico direito para baixo", ...axis(5, -1)); // eixo invertido
    for (const s of ["Afunde o analógico esquerdo"]) await use(s, `padSetupSkip.click()`, "0");
    await lobby.click("#padSetupSkip");
    await until("salvo", () => lobby.evaluate("!padSetup.open && !PadInput.needsSetup(fakePad)"));
    await lobby.close();

    const page = await h.play(context);
    const read = (change) => page.evaluate(`${change}; readGamepadPacket()`);
    assert.equal((await read("0")).buttons, 0, "em repouso nada fica apertado");
    assert.equal((await read(button(2)[0])).buttons, 1, "botão 2 virou A");
    await read(button(2)[1]);
    assert.equal((await read("fakePad.axes[3] = 1")).lt, 255);
    assert.equal((await read("fakePad.axes[3] = -1")).lt, 0);
    assert.equal((await read("fakePad.axes[9] = -0.714")).buttons, (1 << 10) | (1 << 13), "diagonal: cima + direita");
    assert.equal((await read("fakePad.axes[9] = 3.28; fakePad.axes[5] = -1")).ry, 1);

    await page.evaluate(`dc.onmessage({ data: '{"rumble":[255,51]}' })`);
    const [effect] = await page.evaluate("fakePad.vibrationActuator.effects");
    assert.deepEqual([effect.strongMagnitude, effect.weakMagnitude], [1, 0.2]);
  },

  async "qualidade muda no meio do jogo pelo painel"(h) {
    const page = await h.play(await h.context());
    const panel = await (await h.context()).newPage();
    await panel.goto(`${h.url}/host.html`);
    await until("checagens", async () => (await panel.locator(".check").count()) >= 4, 12000);
    await panel.selectOption("#qualitySelect", "fluida");
    await until("720p", () => page.evaluate("remoteVideo.videoHeight === 720"));
    await until("vídeo contínuo", () => watching(page));
    await panel.selectOption("#qualitySelect", "nitida");
    await until("1080p", () => page.evaluate("remoteVideo.videoHeight === 1080"));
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
  "qualidade muda no meio do jogo pelo painel": { E2E_SCREEN: "1920x1080" },
  "som chega ao convidado e obedece aos botões": { DEIXAJOGAR_AUDIO: "tom" },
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
