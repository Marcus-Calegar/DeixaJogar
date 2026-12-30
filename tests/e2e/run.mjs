// Testes ponta a ponta: servidor real + Chromium + vídeo sintético (Linux, com ffmpeg instalado).
// Uso: cargo build && node tests/e2e/run.mjs [filtro]
import { execSync, spawn } from "node:child_process";
import { createServer } from "node:http";
import { createRequire } from "node:module";
import { existsSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import assert from "node:assert/strict";

const { chromium } = createRequire(import.meta.url)("playwright");
const here = dirname(fileURLToPath(import.meta.url));
const root = resolve(here, "../..");
const target = process.env.CARGO_TARGET_DIR || join(root, "target");
const binary = process.env.DEIXAJOGAR_BIN || join(target, "debug/deixajogar");
const realFfmpeg = execSync("command -v ffmpeg", { shell: "/bin/bash" }).toString().trim();
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

async function until(what, fn, ms = 10000) {
  const start = Date.now();
  let last;
  while (Date.now() - start < ms) {
    try {
      last = await fn();
      if (last) return Date.now() - start;
    } catch (e) {
      last = e.message;
    }
    await sleep(100);
  }
  throw new Error(`esperou ${ms} ms por: ${what} (último: ${JSON.stringify(last)})`);
}

class Host {
  static async start(browser, port, env = {}) {
    const h = new Host();
    h.browser = browser;
    h.url = `http://127.0.0.1:${port}`;
    h.dir = mkdtempSync(join(tmpdir(), "deixajogar-e2e-"));
    h.failFlag = join(h.dir, "fail");
    h.log = "";
    h.proc = spawn(binary, {
      cwd: root,
      env: {
        ...process.env,
        PATH: `${join(here, "bin")}:${process.env.PATH}`,
        E2E_REAL_FFMPEG: realFfmpeg,
        E2E_FAIL_FLAG: h.failFlag,
        DEIXAJOGAR_PORT: String(port),
        DEIXAJOGAR_VIDEO_FPS: "30",
        NO_COLOR: "1",
        ...env,
      },
    });
    for (const s of [h.proc.stdout, h.proc.stderr]) s.on("data", (d) => (h.log += d));
    await until("servidor no ar", async () => (await fetch(`${h.url}/api/me`)).ok);
    return h;
  }
  async stop() {
    if (this.proc.exitCode === null) {
      const exited = new Promise((r) => this.proc.once("exit", r));
      this.proc.kill("SIGINT");
      if ((await Promise.race([exited, sleep(5000)])) === undefined) {
        execSync(`pkill -9 -P ${this.proc.pid} || true`);
        this.proc.kill("SIGKILL");
      }
    }
    rmSync(this.dir, { recursive: true, force: true });
  }
  async context(options = {}) {
    return this.browser.newContext(options);
  }
  async post(path, body = {}) {
    const res = await fetch(this.url + path, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(body),
    });
    return res.json();
  }
  async state() {
    return (await fetch(`${this.url}/api/host/state`)).json();
  }
  /** Fluxo real do convidado pelo lobby, com aprovação do anfitrião. */
  async guest(context, name = "Ana") {
    const page = await context.newPage();
    await page.goto(this.url);
    await page.fill("#guestNameInput", name);
    await page.click("#quickPlayBtn");
    await until("pedido na fila", async () =>
      (await this.state()).pending_requests.some((r) => r.guest_name === name)
    );
    // A página precisa ter recebido o segredo do pedido, não só o servidor tê-lo registrado
    await page.waitForSelector("#waitModal:not(.hidden)");
    return page;
  }
  async approve(name = "Ana") {
    const req = (await this.state()).pending_requests.find((r) => r.guest_name === name);
    return this.post(`/api/host/requests/${req.id}/approve`, { launch_game: false });
  }
  async play(context) {
    const page = await this.guest(context);
    await this.approve();
    await page.waitForURL("**/play.html");
    this.videoMs = await until("vídeo", () => watching(page));
    return page;
  }
  killCapture() {
    execSync(`pkill -9 -P ${this.proc.pid}`);
  }
}

const frames = (page) =>
  page.evaluate(`(async () => {
    let n = 0;
    if (pc) (await pc.getStats()).forEach((r) => {
      if (r.type === "inbound-rtp" && r.kind === "video") n = r.framesDecoded || 0;
    });
    return n;
  })()`);
const overlay = (page) =>
  page.evaluate(`overlayMsg.classList.contains("hidden") ? null : overlayTitle.textContent`);
/** Quadros avançando e nenhum aviso por cima. */
async function watching(page) {
  const a = await frames(page);
  await sleep(400);
  return (await frames(page)) > a && (await overlay(page)) === null;
}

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

    const hold = async (selector, dx, dy, check) => {
      const b = await page.locator(selector).boundingBox();
      await page.mouse.move(b.x + b.width / 2, b.y + b.height / 2);
      await page.mouse.down();
      await page.mouse.move(b.x + b.width / 2 + dx, b.y + b.height / 2 + dy);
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

assert.ok(existsSync(binary), `compile antes: cargo build (não achei ${binary})`);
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
