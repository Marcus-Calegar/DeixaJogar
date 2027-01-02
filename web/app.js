// Telas do app: início, "mostrar meu jogo" e "entrar com código".
const $ = (id) => document.getElementById(id);

function escapeHtml(str) {
  const div = document.createElement("div");
  div.textContent = str;
  return div.innerHTML;
}

// ---- Navegação
let screen = "home";

/** A cena 3D só vive onde ninguém está jogando: na tela do anfitrião a GPU é do jogo. */
function syncStage() {
  const mode = { home: "idle", join: $("waiting").hidden ? "idle" : "waiting" }[screen] ?? "off";
  window.stage3d?.setMode(mode);
}

function show(next) {
  screen = next;
  document.body.dataset.screen = next;
  for (const id of ["home", "host", "join"]) $(id).hidden = id !== next;
  syncStage();
}

for (const b of document.querySelectorAll("[data-home]")) b.addEventListener("click", () => show("home"));

// ---------------------------------------------------------------- mostrar meu jogo

// "Fonte" manda do tamanho exato do que está sendo mostrado.
const RESOLUTIONS = [[720, "720p"], [1080, "1080p"], [1440, "1440p"], [0, "Fonte"]];
const FPS = [60, 120, 144, 240];
let state = null;

async function post(path, body = {}) {
  const res = await fetch(path, {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(body),
  });
  if (!res.ok) {
    const data = await res.json().catch(() => ({}));
    alert(data.error || "Não deu certo. Tente de novo.");
  }
}

$("hostBtn").addEventListener("click", () => {
  show("host");
  post("/api/room/open");
});
$("closeRoomBtn").addEventListener("click", () => {
  show("home");
  post("/api/room/close");
});

function renderCode() {
  const { code, online } = state;
  const text = code ?? "········";
  $("codeText").innerHTML = `<span>${text.slice(0, 4)}</span><span>${text.slice(4)}</span>`;
  $("codeStatus").textContent = !code
    ? "Criando a sala..."
    : online
      ? "Ele digita isso em “Entrar com código”."
      : "Sem conexão com a internet. Tentando de novo...";
  $("codeStatus").classList.toggle("bad", !!code && !online);
}

function renderRequests() {
  $("requests").innerHTML = "";
  for (const r of state.requests) {
    const el = document.createElement("div");
    el.className = "request";
    el.innerHTML = `
      <strong>${escapeHtml(r.name)} quer jogar!</strong>
      <div class="actions">
        <button class="btn btn-success btn-lg">Aceitar</button>
        <button class="btn btn-secondary btn-lg">Agora não</button>
      </div>`;
    const [yes, no] = el.querySelectorAll("button");
    yes.addEventListener("click", () => post(`/api/requests/${r.guest}/accept`));
    no.addEventListener("click", () => post(`/api/requests/${r.guest}/reject`));
    $("requests").appendChild(el);
  }
}

/** Pedidos de teclado e mouse aparecem junto dos pedidos de entrada: mesma urgência, mesmo lugar. */
function renderTypingRequests() {
  for (const s of state.sessions.filter((s) => s.typing === "asked")) {
    const el = document.createElement("div");
    el.className = "request";
    el.innerHTML = `
      <div><strong>${escapeHtml(s.guest_name)} quer usar teclado e mouse</strong>
        <p>Ele vai poder mexer em tudo o que você está mostrando.</p></div>
      <div class="actions">
        <button class="btn btn-success btn-lg">Liberar</button>
        <button class="btn btn-secondary btn-lg">Agora não</button>
      </div>`;
    const [yes, no] = el.querySelectorAll("button");
    yes.addEventListener("click", () => post(`/api/sessions/${s.id}/typing/true`));
    no.addEventListener("click", () => post(`/api/sessions/${s.id}/typing/false`));
    $("requests").appendChild(el);
  }
}

function renderPlayers() {
  const box = $("players");
  box.innerHTML = state.sessions.length ? "" : `<p class="note">Ninguém entrou ainda.</p>`;
  for (const s of state.sessions) {
    const el = document.createElement("div");
    el.className = "player";
    el.innerHTML = `
      <span class="pad-number" data-pad="${s.controller}">${s.controller}</span>
      <div><strong>${escapeHtml(s.guest_name)}</strong><span>${s.connected ? "Jogando" : "Conectando..."}</span></div>
      <button class="btn btn-secondary btn-sm">Tirar</button>`;
    el.querySelector("button").addEventListener("click", () => post(`/api/sessions/${s.id}/stop`));
    const typing = document.createElement("label");
    typing.className = "switch typing-switch";
    typing.innerHTML = `<span>Teclado e mouse</span><input type="checkbox" ${s.typing === "on" ? "checked" : ""} /><i></i>`;
    typing.querySelector("input").addEventListener("change", (e) => post(`/api/sessions/${s.id}/typing/${e.target.checked}`));
    el.appendChild(typing);
    box.appendChild(el);
  }
}

const SETUP_TEXT = {
  video: {
    missing: ["Falta preparar o vídeo", "Uma vez só, uns 90 MB."],
    working: "Preparando o vídeo",
    button: "Preparar",
  },
  controller: {
    missing: ["Falta o controle do seu amigo", "Sem isso ele só assiste. O Windows vai perguntar: clique em Sim."],
    working: "Instalando o controle",
    button: "Instalar",
  },
};

function renderSetup() {
  const box = $("setup");
  box.innerHTML = "";
  for (const part of ["video", "controller"]) {
    const s = state.setup[part];
    if (s.state === "ready") continue;
    const text = SETUP_TEXT[part];
    const el = document.createElement("div");
    el.className = `setup-item ${s.state}`;
    if (s.state === "working") {
      el.innerHTML = `<strong>${text.working}... ${s.percent}%</strong><progress max="100" value="${s.percent}"></progress>`;
    } else {
      const [title, detail] = s.state === "failed" ? ["Não deu certo", `${s.message}.`] : text.missing;
      el.innerHTML = `<div><strong>${title}</strong><p>${escapeHtml(detail)}</p></div>
        <button class="btn">${s.state === "failed" ? "Tentar de novo" : text.button}</button>`;
      el.querySelector("button").addEventListener("click", () => post(`/api/setup/${part}`));
    }
    box.appendChild(el);
  }
}

function renderSegments(box, options, current, field) {
  if (!box.children.length) {
    for (const [value, label] of options) {
      const b = document.createElement("button");
      b.type = "button";
      b.textContent = label;
      b.value = value;
      b.addEventListener("click", () => post("/api/media", { [field]: value }));
      box.appendChild(b);
    }
  }
  for (const b of box.children) b.setAttribute("aria-pressed", Number(b.value) === current);
}

let thumbFor = null;
function renderMedia() {
  const { media } = state;
  const { source } = media;
  $("mediaCard").classList.toggle("paused", media.paused);
  $("pauseBtn").textContent = media.paused ? "Mostrar a tela" : "Esconder a tela";
  $("pauseBtn").classList.toggle("btn-success", media.paused);
  renderSegments($("resolution"), RESOLUTIONS, media.max_height, "max_height");
  renderSegments($("fps"), FPS.map((n) => [n, String(n)]), media.fps, "fps");

  $("sourceName").textContent = source.title;
  const key = `${source.kind}/${source.id}`;
  if (screen === "host" && state.setup.video.state === "ready" && key !== thumbFor) {
    thumbFor = key;
    loadThumb($("sourceThumb"), source);
  }

  const mbps = Math.round(state.bitrate_kbps / 1000);
  const people = Math.max(1, state.sessions.length);
  const notes = [`Usa uns ${mbps * people} Mbps da sua internet de envio${people > 1 ? ` (${people} amigos)` : ""}.`];
  if (state.throttle < 1) {
    notes.unshift("A internet não deu conta, então reduzi a qualidade. Ela volta sozinha quando melhorar.");
  }
  if (source.hz && source.hz < media.fps - 1) {
    notes.push(`Sua tela está em ${source.hz} Hz: para valer os ${media.fps} FPS, aumente em Configurações > Tela > Exibição avançada.`);
  }
  $("mediaNote").textContent = media.paused ? "Seus amigos não veem, não ouvem e não controlam nada." : notes.join(" ");
}

$("pauseBtn").addEventListener("click", () => post("/api/media", { paused: !state.media.paused }));

// ---- Sons, um por programa
function renderSounds() {
  const { media, sounds } = state;
  $("audioAll").checked = media.audio;
  const box = $("sounds");
  box.classList.toggle("off", !media.audio);
  box.innerHTML = sounds.length ? "" : `<p class="note">Quando um programa tocar som, ele aparece aqui.</p>`;
  for (const app of sounds) {
    const el = document.createElement("label");
    el.className = "sound switch";
    el.innerHTML = `<span>${escapeHtml(app.name)}</span><input type="checkbox" ${app.on ? "checked" : ""} /><i></i>`;
    const input = el.querySelector("input");
    input.disabled = !media.audio;
    input.addEventListener("change", () => post("/api/sounds", { exe: app.exe, on: input.checked }));
    box.appendChild(el);
  }
}
$("audioAll").addEventListener("change", (e) => post("/api/media", { audio: e.target.checked }));

// ---- Escolher tela ou janela
async function loadThumb(img, source) {
  img.hidden = true;
  try {
    const res = await fetch(`/api/sources/${source.kind}/${source.id}/thumbnail`);
    if (res.status !== 200) return;
    const url = URL.createObjectURL(await res.blob());
    img.onload = () => {
      URL.revokeObjectURL(url);
      img.hidden = false;
    };
    img.src = url;
  } catch (_) {}
}

async function openPicker() {
  const picker = $("picker");
  const list = await (await fetch("/api/sources")).json();
  const current = state.media.source;
  const fill = (box, kind, empty) => {
    const items = list.filter((s) => s.kind === kind);
    box.innerHTML = items.length ? "" : `<p class="note">${empty}</p>`;
    for (const s of items) {
      const b = document.createElement("button");
      b.type = "button";
      b.className = "pick";
      b.setAttribute("aria-pressed", s.kind === current.kind && s.id === current.id);
      b.innerHTML = `<span class="shot"><img alt="" hidden /></span><strong>${escapeHtml(s.title)}</strong>`;
      b.addEventListener("click", () => {
        picker.close();
        post("/api/media", { source: [s.kind, s.id] });
      });
      box.appendChild(b);
      loadThumb(b.querySelector("img"), s);
    }
  };
  fill($("pickWindows"), "window", "Abra o jogo e clique em Trocar de novo.");
  fill($("pickScreens"), "screen", "");
  picker.showModal();
}
$("sourceBtn").addEventListener("click", openPicker);
$("pickerClose").addEventListener("click", () => $("picker").close());

function knockSound() {
  try {
    const ctx = new AudioContext();
    for (const [i, hz] of [[0, 660], [1, 880], [2, 1100]]) {
      const osc = ctx.createOscillator();
      const gain = ctx.createGain();
      osc.type = "triangle";
      osc.frequency.value = hz;
      const t = ctx.currentTime + i * 0.13;
      gain.gain.setValueAtTime(0.16, t);
      gain.gain.exponentialRampToValueAtTime(0.001, t + 0.3);
      osc.connect(gain).connect(ctx.destination);
      osc.start(t);
      osc.stop(t + 0.3);
    }
    setTimeout(() => ctx.close(), 1000);
  } catch (_) {}
}

/** Pisca o número do controle enquanto o amigo aperta algo: prova rápida de que funciona. */
const padTimers = {};
function padActivity({ controller, packet }) {
  const el = document.querySelector(`[data-pad="${controller}"]`);
  const busy = packet.buttons || packet.lt || packet.rt || packet.lx || packet.ly || packet.rx || packet.ry;
  if (!el || !busy) return;
  el.classList.add("busy");
  clearTimeout(padTimers[controller]);
  padTimers[controller] = setTimeout(() => el.classList.remove("busy"), 150);
}

// Ligação com o programa. Numa página hospedada na internet ele não existe, e só dá para entrar.
function connectApp() {
  const ws = new WebSocket(`ws://${location.host}/ws/app`);
  ws.onmessage = ({ data }) => {
    const msg = JSON.parse(data);
    if (msg.type === "state") {
      const first = !state;
      state = msg;
      if (first && state.code) show("host");
      renderCode();
      renderRequests();
      renderTypingRequests();
      renderPlayers();
      renderSetup();
      renderMedia();
      renderSounds();
      document.title = state.requests.length ? `DeixaJogar (${state.requests.length}) — Querem jogar!` : "DeixaJogar";
    } else if (msg.type === "knock") {
      knockSound();
    } else if (msg.type === "gamepad") {
      padActivity(msg);
    }
  };
  ws.onclose = () => setTimeout(connectApp, 1500);
}
if (["127.0.0.1", "localhost"].includes(location.hostname)) connectApp();
else $("hostBtn").hidden = true;

// ---------------------------------------------------------------- entrar com código

const codeInput = $("codeInput");
const nameInput = $("nameInput");
nameInput.value = localStorage.getItem("deixajogar_name") ?? "";
let link = null;
let helloTimer = null;

$("joinBtn").addEventListener("click", () => {
  show("join");
  codeInput.focus();
});

codeInput.addEventListener("input", () => {
  const code = cleanCode(codeInput.value);
  codeInput.value = code.length > 4 ? `${code.slice(0, 4)}-${code.slice(4)}` : code;
  $("joinError").textContent = "";
});

function stopWaiting(error = "") {
  clearInterval(helloTimer);
  link?.close();
  link = null;
  $("waiting").hidden = true;
  $("joinForm").hidden = false;
  $("joinError").textContent = error;
  syncStage();
}

function showWaiting(title, text) {
  $("joinForm").hidden = true;
  $("waiting").hidden = false;
  $("waitTitle").textContent = title;
  $("waitText").textContent = text;
  syncStage();
}

$("joinForm").addEventListener("submit", async (e) => {
  e.preventDefault();
  const code = cleanCode(codeInput.value);
  if (code.length !== ROOM_CODE_LENGTH) {
    $("joinError").textContent = "O código tem 8 letras e números.";
    codeInput.focus();
    return;
  }
  const name = nameInput.value.trim() || "Amigo";
  localStorage.setItem("deixajogar_name", nameInput.value.trim());
  const guest = randomId();
  const startedAt = Date.now();
  let answered = false;
  showWaiting("Procurando a sala...", "");

  const mine = (link = new RoomLink(code, guest, (msg) => {
    if (link !== mine) return;
    answered = true;
    if (msg.type === "waiting") {
      showWaiting("Achei! Falta ele aceitar", "Seu amigo acabou de receber o aviso.");
    } else if (msg.type === "accepted") {
      clearInterval(helloTimer);
      sessionStorage.setItem("deixajogar_seat", JSON.stringify({ code, guest, token: msg.token }));
      showWaiting("Entrando...", "");
      window.stage3d?.setMode("launch");
      setTimeout(() => location.assign("play.html"), window.stage3d ? 750 : 0);
    } else if (msg.type === "rejected") {
      stopWaiting(msg.reason);
    }
  }));
  // Repete até ter resposta e depois mostra que ainda está aqui
  let beats = 0;
  const hello = () => {
    if (link !== mine) return;
    if (!answered && Date.now() - startedAt > 20000) {
      stopWaiting(
        mine.online
          ? "Não achei essa sala. Confira o código com o seu amigo."
          : "Sem conexão. Confira sua internet e tente de novo."
      );
      return;
    }
    if (!answered || beats++ % 3 === 0) mine.send({ type: "hello", name });
  };
  mine.onready = hello;
  try {
    await mine.open();
  } catch (_) {
    if (link === mine) stopWaiting("Sem conexão. Confira sua internet e tente de novo.");
    return;
  }
  if (link === mine) helloTimer = setInterval(hello, 2000);
});

$("cancelWaitBtn").addEventListener("click", () => {
  link?.send({ type: "leave", token: "" });
  const leaving = link;
  link = null;
  setTimeout(() => leaving?.close(), 500);
  stopWaiting();
});

// Motivo trazido de volta pelo player (ex.: a partida terminou)
const notice = sessionStorage.getItem("deixajogar_notice");
if (notice) {
  sessionStorage.removeItem("deixajogar_notice");
  show("join");
  $("joinError").textContent = notice;
}
