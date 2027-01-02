// Base dos testes ponta a ponta: o app de verdade, um servidor de recados local e Chromium.
import { execSync, spawn } from "node:child_process";
import { createRequire } from "node:module";
import { existsSync, mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { startBroker } from "./broker.mjs";

export const { chromium } = createRequire(import.meta.url)("playwright");
const here = dirname(fileURLToPath(import.meta.url));
const root = resolve(here, "../..");
const windows = process.platform === "win32";
const target = process.env.CARGO_TARGET_DIR || join(root, "target");
export const binary = process.env.DEIXAJOGAR_BIN || join(target, "debug", windows ? "deixajogar.exe" : "deixajogar");
if (!existsSync(binary)) throw new Error(`compile antes: cargo build (não achei ${binary})`);
const realFfmpeg = windows ? "" : execSync("command -v ffmpeg", { shell: "/bin/bash" }).toString().trim();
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

/** Um PC com o app aberto. `panel` é a janela de quem mostra o jogo. */
export class Host {
  static async start(browser, port, env = {}) {
    const h = new Host();
    h.browser = browser;
    h.url = `http://127.0.0.1:${port}`;
    h.dir = mkdtempSync(join(tmpdir(), "deixajogar-e2e-"));
    h.failFlag = join(h.dir, "fail");
    h.broker = await startBroker();
    h.log = "";
    h.env = {
      ...process.env,
      ...(windows ? {} : { PATH: `${join(here, "bin")}:${process.env.PATH}` }),
      E2E_REAL_FFMPEG: realFfmpeg,
      E2E_FAIL_FLAG: h.failFlag,
      E2E_WINDOW_FILE: join(h.dir, "janela.txt"),
      DEIXAJOGAR_PORT: String(port),
      DEIXAJOGAR_WINDOW: "off",
      DEIXAJOGAR_BROKERS: h.broker.url,
      DEIXAJOGAR_STUN: "",
      DEIXAJOGAR_AUDIO: "off",
      DEIXAJOGAR_DATA: join(h.dir, "dados"),
      NO_COLOR: "1",
      ...env,
    };
    h.proc = spawn(binary, { env: h.env });
    // O PC do amigo: outra cópia do app, que só tem em comum o servidor de recados
    h.guestUrl = `http://127.0.0.1:${port + 30}`;
    const guestEnv = { ...h.env, DEIXAJOGAR_PORT: String(port + 30), DEIXAJOGAR_DATA: join(h.dir, "amigo") };
    h.guestProc = spawn(binary, { env: guestEnv, stdio: "ignore" });
    for (const s of [h.proc.stdout, h.proc.stderr]) s.on("data", (d) => (h.log += d));
    await until("app no ar", async () => (await fetch(`${h.url}/servers.json`)).ok && (await fetch(`${h.guestUrl}/servers.json`)).ok, 20000);
    return h;
  }
  async stop() {
    if (this.proc.exitCode === null && this.proc.signalCode === null) {
      const exited = new Promise((r) => this.proc.once("exit", r));
      this.proc.kill("SIGINT");
      if ((await Promise.race([exited, sleep(5000)])) === undefined) {
        if (!windows) execSync(`pkill -9 -P ${this.proc.pid} || true`);
        this.proc.kill("SIGKILL");
      }
    }
    this.guestProc.kill("SIGKILL");
    this.broker.stop();
    rmSync(this.dir, { recursive: true, force: true, maxRetries: 20, retryDelay: 250 });
  }
  async context(options = {}) {
    // Sem animação: vários WebGL por software disputariam a CPU com o vídeo medido
    return this.browser.newContext({ reducedMotion: "reduce", ...options });
  }
  /** Clica em "Mostrar meu jogo" e devolve o código. */
  async open() {
    this.panel = await (await this.context()).newPage();
    await this.panel.goto(this.url);
    await this.panel.click("#hostBtn");
    await until("código pronto", () => this.panel.evaluate("state?.online && state.code"), 15000);
    this.code = await this.panel.evaluate("state.code");
    return this.code;
  }
  state() {
    return this.panel.evaluate("state");
  }
  /** O amigo digita o código, do jeito que uma pessoa digitaria. */
  async knock(context, name = "Ana", code = this.code) {
    const page = await context.newPage();
    await page.goto(this.guestUrl);
    await page.click("#joinBtn");
    await page.fill("#nameInput", name);
    await page.fill("#codeInput", "");
    await page.type("#codeInput", code.toLowerCase());
    await page.click("#joinForm [type=submit]");
    return page;
  }
  async accept(name = "Ana") {
    await this.panel.locator(".request", { hasText: name }).locator("button", { hasText: "Aceitar" }).click();
  }
  async play(context, name = "Ana") {
    if (!this.code) await this.open();
    const page = await this.knock(context, name);
    await this.accept(name);
    await page.waitForURL("**/play.html");
    this.videoMs = await until("vídeo", () => watching(page), 15000);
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
