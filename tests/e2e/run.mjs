// Testes ponta a ponta: dois "PCs" se encontrando por código, com vídeo sintético.
// Uso: cargo build && node tests/e2e/run.mjs [filtro]
import { execSync } from "node:child_process";
import { createServer } from "node:http";
import { readFileSync, rmSync, writeFileSync } from "node:fs";
import assert from "node:assert/strict";
import { Host, chromium, frames, overlay, sleep, until, watching } from "./harness.mjs";

const tests = {
  async "do código à partida, só com cliques"(h) {
    const code = await h.open();
    const fixed = readFileSync(new URL("../topic-ABCDEFGH.txt", import.meta.url), "utf8").trim();
    assert.equal(await h.panel.evaluate(`deriveRoomKeys("ABCDEFGH").then((k) => k.topic)`), fixed, "mesma conta do Rust");
    assert.match(code, /^[A-HJKMNP-Z2-9]{8}$/);
    assert.equal((await h.panel.textContent("#codeText")).trim(), code);
    const page = await h.knock(await h.context());
    await until("aviso ao amigo", async () => (await page.textContent("#waitTitle")).includes("Falta ele aceitar"));
    assert.equal(await h.panel.locator(".request strong").textContent(), "Ana quer jogar!");
    await h.accept();
    await page.waitForURL("**/play.html");
    await until("vídeo", () => watching(page));
    assert.equal(await h.panel.locator(".player strong").textContent(), "Ana");
    assert.equal(new URL(page.url()).search, "");

    // Quem vê o servidor público não descobre código, nome nem endereço de rede
    const all = Buffer.concat(h.broker.traffic.map((t) => t.body)).toString("latin1");
    assert.ok(h.broker.traffic.length >= 4);
    for (const secret of [code, "Ana", "candidate", "token"]) assert.ok(!all.includes(secret), secret);
  },

  async "código errado avisa e código certo ainda funciona"(h) {
    await h.open();
    const wrong = h.code[0] === "A" ? `B${h.code.slice(1)}` : `A${h.code.slice(1)}`;
    const page = await h.knock(await h.context(), "Ana", wrong);
    await until("não achou", async () => (await page.textContent("#joinError")).includes("Não achei"), 25000);
    assert.equal((await h.state()).requests.length, 0);
    await page.fill("#codeInput", "ABC");
    await page.click("#joinForm [type=submit]");
    assert.match(await page.textContent("#joinError"), /8 letras/);
  },

  async "recusar e desistir limpam a fila"(h) {
    await h.open();
    const ana = await h.knock(await h.context());
    await h.panel.locator(".request button", { hasText: "Agora não" }).click();
    await until("recusa", async () => (await ana.textContent("#joinError")).includes("não pode jogar agora"));
    const bia = await h.knock(await h.context(), "Bia");
    await until("Bia na fila", async () => (await h.state()).requests.length === 1);
    await bia.click("#cancelWaitBtn");
    await until("fila vazia", async () => (await h.state()).requests.length === 0, 4000);
  },

  async "recarregar e cair voltam à mesma partida; Sair libera a vaga"(h) {
    const page = await h.play(await h.context());
    const id = (await h.state()).sessions[0].id;
    await page.reload();
    await until("vídeo após recarregar", () => watching(page));
    await page.evaluate("connectionLost('teste')");
    await until("vídeo após queda", () => watching(page));
    // Servidor de recados cair não pode afetar quem já está jogando
    h.broker.drop();
    await sleep(600);
    assert.ok(await watching(page));
    await page.evaluate("connectionLost('teste')");
    await until("vídeo após queda dupla", () => watching(page), 15000);
    assert.equal((await h.state()).sessions[0].id, id);
    await page.click("#leaveBtn");
    await until("vaga livre", async () => (await h.state()).sessions.length === 0, 4000);
    await page.waitForURL("**/index.html");
  },

  async "encerrar corta todo mundo e o código morre"(h) {
    const page = await h.play(await h.context());
    const code = h.code;
    await h.panel.click("#closeRoomBtn");
    await until("aviso", async () => (await overlay(page)) === "Fim de jogo", 4000);
    await until("captura parada", () => {
      try {
        execSync(`pgrep -P ${h.proc.pid}`);
        return false;
      } catch (_) {
        return true;
      }
    });
    await h.panel.click("#hostBtn");
    await until("código novo", () => h.panel.evaluate(`state.code && state.code !== "${code}"`));
  },

  async "três amigos jogam juntos com uma captura só"(h) {
    const pages = [];
    for (const n of ["Ana", "Bia", "Caio"]) pages.push(await h.play(await h.context(), n));
    const [ana, bia, caio] = pages;
    const captures = () => execSync(`pgrep -c -P ${h.proc.pid}`).toString().trim();
    assert.equal(captures(), "1");
    assert.deepEqual((await h.state()).sessions.map((s) => [s.guest_name, s.controller]), [["Ana", 2], ["Bia", 3], ["Caio", 4]]);
    for (const p of [ana, caio]) await p.evaluate("window.samePc = pc");
    await h.panel.locator(".player", { hasText: "Bia" }).locator("button").click();
    await until("Bia fora", async () => (await overlay(bia)) === "Fim de jogo", 4000);
    for (const p of [ana, caio]) {
      await until("os outros continuam", () => watching(p), 4000);
      assert.ok(await p.evaluate("window.samePc === pc && pc.connectionState === 'connected'"), "sem reconectar");
    }
    assert.equal(captures(), "1");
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

  async "controle na tela completo e acessível em tela cheia"(h) {
    const page = await h.play(await h.context({ viewport: { width: 360, height: 800 } }));
    await h.panel.evaluate(`window.seen = {}; const original = padActivity; padActivity = (m) => { window.seen = m.packet; original(m); }`);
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
      await until(`${selector} no painel`, () => h.panel.evaluate(check), 3000);
      await page.mouse.up();
    };
    await hold('[data-bit="1"]', 0, 0, "seen.buttons === 1");
    await hold('[data-trigger="rt"]', 0, 0, "seen.rt === 255");
    await hold('[data-stick="l"]', 0, -50, "seen.ly < -0.8");
    await until("tudo solto", () => h.panel.evaluate("!seen.buttons && !seen.rt && !seen.ly"));
  },

  async "durante o jogo nada disputa a GPU nem segura quadros"(h) {
    // Com animações permitidas, como em um navegador comum
    const context = await h.context({ reducedMotion: "no-preference" });
    await h.open();
    const page = await h.knock(context);
    await h.accept();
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

  async "pausa esconde a tela de verdade e volta sozinha"(h) {
    const page = await h.play(await h.context());
    const id = (await h.state()).sessions[0].id;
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

    await h.panel.evaluate(`post("/api/media", ${JSON.stringify({ paused: true })})`);
    await until("aviso", async () => (await overlay(page)) === "Pausa rapidinha", 3000);
    await until("imagem neutra", async () => (await color()) < 14, 4000);
    const ffmpeg = execSync(`ps -o args= --ppid ${h.proc.pid}`).toString();
    assert.ok(!ffmpeg.includes("testsrc2"), "a tela ainda está sendo capturada");
    // Nem reiniciar a captura nem recarregar a página pode revelar a tela
    h.killCapture();
    await page.reload();
    await until("imagem neutra de novo", async () => (await frames(page)) > 3 && (await color()) < 14);
    assert.equal(await overlay(page), "Pausa rapidinha");

    await h.panel.evaluate(`post("/api/media", ${JSON.stringify({ paused: false })})`);
    await until("jogo de volta", async () => (await watching(page)) && (await color()) > 60, 8000);
    assert.equal((await h.state()).sessions[0].id, id);
  },

  async "som separado por programa, com liga e desliga dos dois lados"(h) {
    const page = await h.play(await h.context());
    // Frequência mais forte em cada faixa: cada programa de teste toca um tom diferente
    const heard = () =>
      page.evaluate(async () => {
        window.ctx ??= new AudioContext();
        const out = [];
        for (const [i, el] of lanes.entries()) {
          if (!el.srcObject) continue;
          el.probe ??= (() => {
            const a = ctx.createAnalyser();
            a.fftSize = 8192;
            a.smoothingTimeConstant = 0;
            ctx.createMediaStreamSource(el.srcObject).connect(a);
            return a;
          })();
          const bins = new Float32Array(el.probe.frequencyBinCount);
          el.probe.getFloatFrequencyData(bins);
          const top = bins.indexOf(Math.max(...bins));
          if (bins[top] > -50) out.push([i, Math.round((top * ctx.sampleRate) / 8192 / 20) * 20]);
        }
        return out;
      });
    const names = () => page.evaluate("sounds.map((s) => s[1])");
    const same = async (want) => JSON.stringify((await heard()).map((x) => x[1]).sort((a, b) => a - b)) === JSON.stringify(want);
    await until("só o som do jogo", () => same([440]));
    assert.deepEqual(await names(), ["Jogo de teste"], "navegador e Discord não vazam sozinhos");

    // Estéreo de verdade: no teste, o lado direito toca 4 vezes mais baixo
    const sides = await page.evaluate(async () => {
      const ctx = new AudioContext();
      const split = ctx.createChannelSplitter(2);
      ctx.createMediaStreamSource(lanes[sounds[0][0]].srcObject).connect(split);
      const meters = [0, 1].map((i) => {
        const a = ctx.createAnalyser();
        split.connect(a, i);
        return a;
      });
      await new Promise((r) => setTimeout(r, 600));
      return meters.map((m) => {
        const d = new Float32Array(m.fftSize);
        m.getFloatTimeDomainData(d);
        return Math.max(...d.map(Math.abs));
      });
    });
    assert.ok(Math.abs(sides[0] / sides[1] - 4) < 0.6, `lados ${sides}`);
    // Som limpo: nada precisou ser inventado para tapar buraco
    const hidden = () =>
      page.evaluate(`(async () => { let n = 0; (await pc.getStats()).forEach((r) => { if (r.type === "inbound-rtp" && r.kind === "audio") n += (r.concealedSamples || 0) - (r.silentConcealedSamples || 0); }); return n; })()`);
    const before = await hidden();
    await sleep(2000);
    const made = (await hidden()) - before;
    console.log(`    amostras inventadas em 2 s: ${made} de 96000`);
    assert.ok(made < 960, `som picotado: ${made}`);

    // Quem mostra libera o navegador
    const host = (name) => h.panel.locator(".sound", { hasText: name });
    await host("Google Chrome").click();
    await until("os dois sons", () => same([440, 1000]));

    // Quem ouve cala só o navegador, e o jogo continua
    await page.click("#soundBtn");
    const mix = (name) => page.locator(".mix", { hasText: name });
    await mix("Google Chrome").locator("label").click();
    const muted = () => page.evaluate(`Object.fromEntries(sounds.map(([i, n]) => [n, lanes[i].muted]))`);
    assert.deepEqual(await muted(), { "Jogo de teste": false, "Google Chrome": true });
    await mix("Jogo de teste").locator("input[type=range]").fill("0.3");
    await page.reload();
    await until("escolha lembrada", async () => JSON.stringify(await muted()) === '{"Jogo de teste":false,"Google Chrome":true}');
    assert.equal(await page.evaluate("lanes[sounds.find((s) => s[1] === 'Jogo de teste')[0]].volume"), 0.3);
    await until("jogo tocando", () => page.evaluate("lanes[sounds.find((s) => s[1] === 'Jogo de teste')[0]].paused === false"));

    // Quem mostra tira de novo: some da lista do amigo e para de ser enviado
    await host("Google Chrome").click();
    await until("sumiu da lista", async () => (await names()).length === 1);
    await until("só o jogo de novo", () => same([440]));
    await h.panel.evaluate(`post("/api/media", { paused: true })`);
    await until("pausa cala tudo", () => same([]), 4000);
  },

  async "nenhum pacote se perde dentro do PC"(h) {
    // Sem rede no meio, qualquer perda é defeito nosso. Era o que apagava a imagem com o som tocando
    const page = await h.play(await h.context());
    const stats = () =>
      page.evaluate(`(async () => {
        let v;
        (await pc.getStats()).forEach((r) => { if (r.type === "inbound-rtp" && r.kind === "video") v = r; });
        return { lost: v.packetsLost, got: v.packetsReceived, frames: v.framesDecoded, freezes: v.freezeCount };
      })()`);
    await sleep(1500);
    const a = await stats();
    await sleep(6000);
    const b = await stats();
    const got = b.got - a.got;
    console.log(`    ${got} pacotes, ${b.lost - a.lost} perdidos, ${((b.frames - a.frames) / 6).toFixed(0)} FPS, ${b.freezes - a.freezes} travadas`);
    assert.ok(got > 5000, "o teste precisa de vídeo pesado");
    assert.equal(b.lost - a.lost, 0);
    assert.equal(b.freezes - a.freezes, 0);
  },

  async "imagem que trava volta sozinha, sem clique"(h) {
    const page = await h.play(await h.context());
    const children = execSync(`pgrep -P ${h.proc.pid}`).toString().trim().split("\n").map(Number);
    await page.evaluate(`window.seen = new Set(); setInterval(() => overlayMsg.classList.contains("hidden") || seen.add(overlayTitle.textContent), 50)`);
    for (const pid of children) process.kill(pid, "SIGSTOP");
    await sleep(5000);
    // A recuperação pode já ter trocado a captura travada por outra
    for (const pid of children) try { process.kill(pid, "SIGCONT"); } catch (_) {}
    await until("imagem de volta", () => watching(page), 8000);
    assert.deepEqual(await page.evaluate("[...seen]"), [], "nada pode cobrir a imagem num tropeço curto");
  },

  async "jogo minimizado avisa e volta"(h) {
    const page = await h.play(await h.context());
    await h.panel.evaluate(`post("/api/media", { source: ["window", 77] })`);
    await until("janela", async () => (await h.state()).media.source.id === 77 && (await watching(page)), 15000);
    writeFileSync(h.env.E2E_WINDOW_FILE, "minimizada");
    h.killCapture();
    writeFileSync(h.failFlag, "");
    await until("aviso", async () => (await overlay(page)) === "O jogo está minimizado", 6000);
    rmSync(h.failFlag);
    writeFileSync(h.env.E2E_WINDOW_FILE, "");
    await until("imagem de volta", () => watching(page), 10000);
  },

  async "teclado e mouse só depois de liberar, e param na hora"(h) {
    const page = await h.play(await h.context({ viewport: { width: 1280, height: 800 } }));
    const inputs = () => h.log.split("\n").filter((l) => l.includes("entrada: ")).map((l) => l.split("entrada: ")[1]);
    await page.keyboard.press("KeyA");
    await page.evaluate(`link.send({ type: "ask_input", token: "inventado" })`);
    await sleep(400);
    assert.deepEqual(inputs(), [], "sem permissão nada passa");
    assert.equal(await h.panel.locator(".request").count(), 0);

    await page.click("#keyboardBtn");
    await h.panel.locator(".request", { hasText: "Ana quer usar teclado e mouse" }).locator("button", { hasText: "Liberar" }).click();
    await until("liberado", () => page.evaluate(`document.body.classList.contains("typing")`));
    await page.keyboard.down("Shift");
    await page.keyboard.press("KeyA");
    await page.keyboard.up("Shift");
    await until("teclas", () => inputs().length >= 4);
    assert.deepEqual(inputs().slice(0, 4), ["tecla 0x2a false true", "tecla 0x1e false true", "tecla 0x1e false false", "tecla 0x2a false false"]);

    // Centro da imagem, seja qual for o tamanho das faixas pretas
    const box = await page.locator("#remoteVideo").boundingBox();
    await page.mouse.click(box.x + box.width / 2, box.y + box.height / 2, { button: "right" });
    await page.mouse.wheel(0, 120);
    await until("clique e roda", () => inputs().includes("roda 0 120"));
    assert.ok(inputs().includes("ponto 0.50 0.50") && inputs().includes("botão 2 true") && inputs().includes("botão 2 false"), inputs().join("; "));

    // O dono tira no meio de uma tecla apertada: ela é solta do lado dele
    await page.keyboard.down("KeyW");
    await until("W apertado", () => inputs().at(-1) === "tecla 0x11 false true");
    await h.panel.locator(".typing-switch").click();
    await until("W solto", () => inputs().at(-1) === "tecla 0x11 false false");
    const count = inputs().length;
    await until("avisado", () => page.evaluate(`!document.body.classList.contains("typing")`));
    await page.keyboard.press("KeyB");
    await sleep(300);
    assert.equal(inputs().length, count);
  },

  async "o app de quem joga sabe que a tela de jogo está aberta"(h) {
    await h.open();
    const page = await h.knock(await h.context());
    const sockets = [];
    page.on("websocket", (w) => sockets.push(w.url()));
    await h.accept();
    await page.waitForURL("**/play.html");
    await until("presença", () => sockets.some((u) => u.endsWith("/ws/app")));
  },

  async "escolher uma janela mostra só ela e o som dela"(h) {
    const page = await h.play(await h.context());
    const color = () =>
      page.evaluate(() => {
        const c = new OffscreenCanvas(1, 1).getContext("2d");
        c.drawImage(document.getElementById("remoteVideo"), 0, 0, 1, 1);
        return [...c.getImageData(0, 0, 1, 1).data].slice(0, 3);
      });
    const near = (a, b) => a.every((v, i) => Math.abs(v - b[i]) < 30);
    await h.panel.click("#sourceBtn");
    await until("miniaturas", async () => (await h.panel.locator("#picker img:visible").count()) === 3);
    await h.panel.locator(".pick", { hasText: "Jogo de teste" }).click();
    await until("janela do jogo", async () => near(await color(), [32, 192, 64]));
    await until("vídeo corrido", () => watching(page));
    assert.deepEqual((await h.state()).sounds.filter((a) => a.on).map((a) => a.exe), ["jogo.exe"]);
    assert.equal(await h.panel.textContent("#sourceName"), "Jogo de teste");

    // "Fonte" manda o tamanho exato da janela
    await h.panel.click('#resolution button:text("720p")');
    await until("720p", () => page.evaluate("remoteVideo.videoHeight === 720"));
    await h.panel.click('#resolution button:text("Fonte")');
    await until("fonte", () => page.evaluate("remoteVideo.videoWidth === 2560 && remoteVideo.videoHeight === 1440"));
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
    await lobby.goto(h.guestUrl);
    await lobby.click("#joinBtn");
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


  async "120 FPS chegam ao amigo e a qualidade muda ao vivo"(h) {
    const page = await h.play(await h.context());
    assert.equal(await h.panel.evaluate("state.media.fps"), 120);
    const args = execSync(`ps -o args= --ppid ${h.proc.pid}`).toString();
    assert.match(args, /rate=120/);
    const rate = async () => {
      const [a, t] = [await frames(page), Date.now()];
      await sleep(2000);
      return ((await frames(page)) - a) / ((Date.now() - t) / 1000);
    };
    await h.panel.click('#resolution button:text("720p")');
    await until("720p", () => page.evaluate("remoteVideo.videoHeight === 720"));
    await sleep(1000);
    const fps = await rate();
    console.log(`    ${fps.toFixed(0)} quadros por segundo decodificados`);
    assert.ok(fps > (process.env.CI ? 60 : 105), `só ${fps} FPS`);
    await h.panel.click('#resolution button:text("1080p")');
    await until("1080p", () => page.evaluate("remoteVideo.videoHeight === 1080"));
    assert.deepEqual(await h.panel.locator("#fps button").allTextContents(), ["60", "120", "144", "240"]);
  },

  async "3D só liga com placa de vídeo e para quando o jogo começa"(h) {
    const plain = await (await h.context({ reducedMotion: "no-preference" })).newPage();
    await plain.goto(h.url);
    await sleep(1500);
    assert.equal(await plain.evaluate(`document.body.classList.contains("has-3d")`), false, "sem GPU, sem 3D");

    const context = await h.context({ reducedMotion: "no-preference" });
    await context.addInitScript(() => {
      localStorage.setItem("deixajogar_3d", "sempre");
      window.draws = 0;
      const raf = window.requestAnimationFrame.bind(window);
      window.requestAnimationFrame = (f) => (window.draws++, raf(f));
    });
    const page = await context.newPage();
    const errors = [];
    page.on("pageerror", (e) => errors.push(e.message));
    await page.goto(h.url);
    await until("cena 3D", () => page.evaluate("!!window.stage3d && draws > 2"), 20000);
    await page.click("#hostBtn");
    await sleep(1500);
    await page.evaluate("draws = 0");
    await sleep(1000);
    assert.equal(await page.evaluate("draws"), 0, "na tela do anfitrião a GPU é do jogo");
    assert.deepEqual(errors, []);
  },

  async "outro site não mexe no app"(h) {
    await h.open();
    const site = createServer((_, res) => res.setHeader("Content-Type", "text/html").end("<h1>outro</h1>")).listen(0);
    try {
      const evil = await (await h.context()).newPage();
      await evil.goto(`http://localhost:${site.address().port}/`);
      const ws = await evil.evaluate(
        (u) => new Promise((r) => {
          const w = new WebSocket(u);
          w.onopen = () => r("aberto");
          w.onerror = () => r("recusado");
        }),
        `${h.url.replace("http", "ws")}/ws/app`
      );
      assert.equal(ws, "recusado");
      await evil.evaluate((u) => fetch(u, { method: "POST", mode: "no-cors" }), `${h.url}/api/room/close`);
      await sleep(600);
      assert.equal((await h.state()).code, h.code);
    } finally {
      site.close();
    }
  },

  async "tela maior que 1080p é reduzida"(h) {
    const page = await h.play(await h.context());
    await until("resolução", () => page.evaluate(`remoteVideo.videoHeight === 1080`));
    assert.equal(await page.evaluate("remoteVideo.videoWidth"), 1920);
  },
};
const environments = {
  "nenhum pacote se perde dentro do PC": { E2E_SCREEN: "1920x1080", E2E_HEAVY: "1" },
  "escolher uma janela mostra só ela e o som dela": { E2E_SCREEN: "2560x1440", DEIXAJOGAR_AUDIO: "tom" },
  // Três vídeos decodificados por software na mesma máquina: tela pequena para caber na CPU
  "três amigos jogam juntos com uma captura só": { E2E_SCREEN: "320x180" },
  "tela maior que 1080p é reduzida": { E2E_SCREEN: "2560x1440" },
  "120 FPS chegam ao amigo e a qualidade muda ao vivo": { E2E_SCREEN: "1920x1080" },
  "som separado por programa, com liga e desliga dos dois lados": { DEIXAJOGAR_AUDIO: "tom" },
};

const queue = Object.entries(tests).filter(([name]) => name.includes(process.argv[2] ?? ""));
// A mesma permissão que a janela do app usa para o som começar sem clique
const browser = await chromium.launch({ args: ["--autoplay-policy=no-user-gesture-required"] });
// Abaixo da faixa que o sistema usa para conexões de saída, senão às vezes a porta já está ocupada
let port = 10000 + (process.pid % 350) * 60;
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
// Cada cenário codifica e decodifica 120 FPS por software: mais que isto mede a CPU, não o app
await Promise.all([worker(), worker()]);
await browser.close();
console.log(failed ? `${failed} falha(s)` : "Todos os testes ponta a ponta passaram.");
process.exit(failed ? 1 : 0);
