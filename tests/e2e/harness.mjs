// Base comum dos testes ponta a ponta e do medidor de latência.
import { execSync, spawn } from "node:child_process";
import { createRequire } from "node:module";
import { existsSync, mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

export const { chromium } = createRequire(import.meta.url)("playwright");
const here = dirname(fileURLToPath(import.meta.url));
const root = resolve(here, "../..");
const target = process.env.CARGO_TARGET_DIR || join(root, "target");
export const binary = process.env.DEIXAJOGAR_BIN || join(target, "debug/deixajogar");
const realFfmpeg = execSync("command -v ffmpeg", { shell: "/bin/bash" }).toString().trim();
export const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

export async function until(what, fn, ms = 10000) {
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

export class Host {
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
        DEIXAJOGAR_AUDIO: "off",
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
    // Sem animação: vários WebGL por software disputariam a CPU com o vídeo medido
    return this.browser.newContext({ reducedMotion: "reduce", ...options });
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
    const state = await (await fetch(`${this.url}/api/host/state`)).json();
    return { ...state, active_session: state.sessions[0] ?? null };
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
  async play(context, name = "Ana") {
    const page = await this.guest(context, name);
    await this.approve(name);
    await page.waitForURL("**/play.html");
    this.videoMs = await until("vídeo", () => watching(page));
    return page;
  }
  killCapture() {
    execSync(`pkill -9 -P ${this.proc.pid}`);
  }
}

export const frames = (page) =>
  page.evaluate(`(async () => {
    let n = 0;
    if (pc) (await pc.getStats()).forEach((r) => {
      if (r.type === "inbound-rtp" && r.kind === "video") n = r.framesDecoded || 0;
    });
    return n;
  })()`);
export const overlay = (page) =>
  page.evaluate(`overlayMsg.classList.contains("hidden") ? null : overlayTitle.textContent`);
/** Quadros avançando e nenhum aviso por cima. */
export async function watching(page) {
  const a = await frames(page);
  await sleep(400);
  return (await frames(page)) > a && (await overlay(page)) === null;
}

if (!existsSync(binary)) throw new Error(`compile antes: cargo build (não achei ${binary})`);
