const hostConnBadge = document.getElementById("hostConnBadge");
const vigemStatusBadge = document.getElementById("vigemStatusBadge");
const mediaCard = document.getElementById("mediaCard");
const mediaNote = document.getElementById("mediaNote");
const pauseBtn = document.getElementById("pauseBtn");
const audioBtn = document.getElementById("audioBtn");
const qualitySelect = document.getElementById("qualitySelect");
const checksList = document.getElementById("checksList");
const recheckBtn = document.getElementById("recheckBtn");
const monitorTitle = document.getElementById("monitorTitle");
const monitorName = document.getElementById("monitorName");

// [rótulo, altura, fps, kbps]
const QUALITY = {
  leve: ["Leve: 720p, 30 fps", 720, 30, 3000],
  fluida: ["Fluida: 720p, 60 fps", 720, 60, 5000],
  nitida: ["Nítida: 1080p, 60 fps", 1080, 60, 8000],
  maxima: ["Máxima: 1080p, 60 fps, rede boa", 1080, 60, 16000],
};
let media = null;
let sessions = [];
let watching = 2; // controle mostrado no monitor
const activeSessionBox = document.getElementById("activeSessionBox");
const killBtn = document.getElementById("killBtn");
const pendingCount = document.getElementById("pendingCount");
const requestsList = document.getElementById("requestsList");
const tsCmdCode = document.getElementById("tsCmdCode");
const tsUrlCode = document.getElementById("tsUrlCode");

const ltBar = document.getElementById("ltBar");
const rtBar = document.getElementById("rtBar");
const lStickDot = document.getElementById("lStickDot");
const rStickDot = document.getElementById("rStickDot");
const vizButtons = Array.from(document.querySelectorAll("[data-viz-bit]"));

function escapeHtml(str) {
  const div = document.createElement("div");
  div.textContent = str;
  return div.innerHTML;
}

function playAlertTone() {
  try {
    const ctx = new (window.AudioContext || window.webkitAudioContext)();
    const osc = ctx.createOscillator();
    const gain = ctx.createGain();
    osc.type = "triangle";
    osc.frequency.setValueAtTime(660, ctx.currentTime);
    osc.frequency.setValueAtTime(880, ctx.currentTime + 0.12);
    gain.gain.setValueAtTime(0.08, ctx.currentTime);
    gain.gain.exponentialRampToValueAtTime(0.001, ctx.currentTime + 0.35);
    osc.connect(gain);
    gain.connect(ctx.destination);
    osc.start();
    osc.stop(ctx.currentTime + 0.36);
  } catch (_) {}
}

function renderVigem(ready) {
  vigemStatusBadge.className = "badge " + (ready ? "ok" : "err");
  vigemStatusBadge.innerHTML = `<span class="dot"></span> ${ready ? "Controle virtual pronto" : "Sem controle virtual"}`;
}

async function post(path, body = {}) {
  const res = await fetch(path, {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(body),
  });
  const data = await res.json().catch(() => ({}));
  if (!res.ok) alert(data.error || "Não deu certo. Tente de novo.");
  return data;
}

function renderMonitorTitle() {
  const who = sessions.find((s) => s.controller === watching);
  monitorTitle.textContent = `Controle ${watching} ao vivo`;
  monitorName.textContent = who ? `O que ${who.guest_name} está apertando` : "O que seu amigo está apertando";
}

function renderSessions() {
  killBtn.disabled = sessions.length === 0;
  if (!sessions.some((s) => s.controller === watching)) watching = sessions[0]?.controller ?? 2;
  activeSessionBox.innerHTML = sessions.length ? "" : `<p class="muted">Ninguém jogando ainda.</p>`;
  for (const s of sessions) {
    const item = document.createElement("div");
    item.className = "request-item seat" + (sessions.length > 1 && s.controller === watching ? " watching" : "");
    item.innerHTML = `
      <div class="meta">
        <div>
          <span class="seat-number" title="Controle ${s.controller}">${s.controller}</span>
          <div>
            <strong>${escapeHtml(s.guest_name)}</strong>
            <div class="muted">${escapeHtml(s.game_name)} · ${s.connected ? "jogando" : "esperando conectar"}</div>
          </div>
        </div>
        <button class="btn btn-danger btn-sm">Tirar</button>
      </div>`;
    item.addEventListener("click", () => {
      watching = s.controller;
      renderGamepadViz(NEUTRAL_PACKET);
      renderSessions();
    });
    item.querySelector("button").addEventListener("click", (e) => {
      e.stopPropagation();
      post(`/api/host/sessions/${encodeURIComponent(s.id)}/stop`);
    });
    activeSessionBox.appendChild(item);
  }
  renderMonitorTitle();
}

function renderMedia() {
  mediaCard.classList.toggle("paused", media.paused);
  pauseBtn.textContent = media.paused ? "Mostrar a tela" : "Esconder a tela";
  pauseBtn.classList.toggle("btn-success", media.paused);
  mediaNote.textContent = media.paused
    ? "Seus amigos não veem, não ouvem e não controlam nada"
    : "Use antes de dar Alt+Tab";
  audioBtn.textContent = media.audio ? "Som: ligado" : "Som: desligado";
  const key = Object.keys(QUALITY).find((k) => {
    const [, height, fps, kbps] = QUALITY[k];
    return media.max_height === height && media.fps === fps && media.bitrate === `${kbps}k`;
  });
  const custom = `Do .env: ${media.max_height ? `${media.max_height}p` : "nativa"}, ${media.fps} fps, ${media.bitrate}`;
  qualitySelect.innerHTML =
    (key ? "" : `<option value="">${escapeHtml(custom)}</option>`) +
    Object.entries(QUALITY).map(([k, [label]]) => `<option value="${k}">${label}</option>`).join("");
  qualitySelect.value = key || "";
}

pauseBtn.addEventListener("click", () => post("/api/host/media", { paused: !media.paused }));
audioBtn.addEventListener("click", () => post("/api/host/media", { audio: !media.audio }));
qualitySelect.addEventListener("change", () => {
  const preset = QUALITY[qualitySelect.value];
  if (!preset) return;
  const [, max_height, fps, bitrate_kbps] = preset;
  post("/api/host/media", { max_height, fps, bitrate_kbps });
});

async function runChecks() {
  recheckBtn.disabled = true;
  try {
    const checks = await (await fetch("/api/host/diagnostics")).json();
    checksList.innerHTML = "";
    for (const c of checks) {
      const el = document.createElement("div");
      el.className = `check ${c.level}`;
      el.innerHTML = `<div><strong>${escapeHtml(c.name)}</strong><div class="muted">${escapeHtml(c.detail)}</div></div>`;
      if (c.fix) {
        const row = document.createElement("div");
        row.className = "code-row";
        row.innerHTML = `<code>${escapeHtml(c.fix)}</code><button class="btn btn-secondary btn-sm">Copiar</button>`;
        const btn = row.querySelector("button");
        btn.addEventListener("click", () => copyText(c.fix, btn));
        el.appendChild(row);
      }
      checksList.appendChild(el);
    }
  } catch (_) {
    checksList.innerHTML = `<p class="muted">Não consegui verificar agora.</p>`;
  }
  recheckBtn.disabled = false;
}
recheckBtn.addEventListener("click", runChecks);

function renderState(msg) {
  renderVigem(msg.vigem_ready);
  sessions = msg.sessions;
  media = msg.media;
  renderSessions();
  renderMedia();
  const pending = msg.pending_requests;
  pendingCount.textContent = String(pending.length);

  if (pending.length === 0) {
    requestsList.innerHTML = `<p class="muted">Nenhum amigo pediu para jogar ainda.</p>`;
    return;
  }

  requestsList.innerHTML = "";
  for (const req of pending) {
    const isScreen = req.game_id === "current_screen";
    const item = document.createElement("div");
    item.className = "request-item";
    item.innerHTML = `
      <div class="meta">
        <div>
          <strong>${escapeHtml(req.guest_name)}</strong>
          <div class="muted">Quer jogar: ${escapeHtml(req.game_name)}</div>
        </div>
      </div>
      <div class="request-actions">
        <button class="btn btn-success" data-action="approve">Aceitar</button>
        <button class="btn btn-danger" data-action="reject">Recusar</button>
        ${
          isScreen
            ? ""
            : `<label class="checkbox-label"><input type="checkbox" ${sessions.length ? "" : "checked"} data-launch /> Abrir jogo automaticamente</label>`
        }
      </div>
    `;

    item.querySelector('[data-action="approve"]').addEventListener("click", async () => {
      const cb = item.querySelector("[data-launch]");
      const launchGame = cb ? cb.checked : false;
      const res = await fetch(`/api/host/requests/${encodeURIComponent(req.id)}/approve`, {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ launch_game: launchGame }),
      });
      const data = await res.json();
      if (!res.ok) alert(data.error);
      if (data.launch_error) {
        alert("Aviso ao abrir jogo: " + data.launch_error);
      }
    });

    item.querySelector('[data-action="reject"]').addEventListener("click", async () => {
      await fetch(`/api/host/requests/${encodeURIComponent(req.id)}/reject`, {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({}),
      });
    });

    requestsList.appendChild(item);
  }
}

const NEUTRAL_PACKET = { buttons: 0, lt: 0, rt: 0, lx: 0, ly: 0, rx: 0, ry: 0 };
let vizTimer = null;

function renderGamepadViz(pkt) {
  window.monitor3d?.apply(pkt);
  ltBar.style.width = `${Math.round((pkt.lt / 255) * 100)}%`;
  rtBar.style.width = `${Math.round((pkt.rt / 255) * 100)}%`;

  const offset = 22;
  lStickDot.style.transform = `translate(calc(-50% + ${pkt.lx * offset}px), calc(-50% + ${pkt.ly * offset}px))`;
  rStickDot.style.transform = `translate(calc(-50% + ${pkt.rx * offset}px), calc(-50% + ${pkt.ry * offset}px))`;

  for (const el of vizButtons) {
    const bit = Number(el.dataset.vizBit);
    el.classList.toggle("active", (pkt.buttons & bit) !== 0);
  }
}

async function copyText(text, btn) {
  try {
    await navigator.clipboard.writeText(text);
    const old = btn.textContent;
    btn.textContent = "Copiado!";
    setTimeout(() => (btn.textContent = old), 1500);
  } catch (_) {}
}

function connectHostWs() {
  const proto = location.protocol === "https:" ? "wss:" : "ws:";
  const ws = new WebSocket(`${proto}//${location.host}/ws/host`);

  ws.onopen = () => {
    hostConnBadge.className = "badge ok";
    hostConnBadge.innerHTML = `<span class="dot"></span> Conectado`;
  };

  ws.onmessage = (ev) => {
    try {
      const msg = JSON.parse(ev.data);
      if (msg.type === "state_changed") {
        renderState(msg);
      } else if (msg.type === "request_added") {
        playAlertTone();
      } else if (msg.type === "gamepad_state" && msg.controller === watching) {
        renderGamepadViz(msg.packet);
        // O servidor solta o controle quando os pacotes param; o painel acompanha
        clearTimeout(vizTimer);
        vizTimer = setTimeout(() => renderGamepadViz(NEUTRAL_PACKET), 400);
      }
    } catch (_) {}
  };

  ws.onclose = () => {
    hostConnBadge.className = "badge err";
    hostConnBadge.innerHTML = `<span class="dot"></span> Reconectando...`;
    setTimeout(connectHostWs, 2000);
  };
}

killBtn.addEventListener("click", async () => {
  await fetch("/api/host/session/stop", { method: "POST" });
});

for (const btn of document.querySelectorAll("[data-copy]")) {
  btn.addEventListener("click", () => {
    const el = document.getElementById(btn.dataset.copy);
    if (el) copyText(el.textContent.trim(), btn);
  });
}

async function init() {
  try {
    const res = await fetch("/api/host/state");
    if (res.ok) {
      const data = await res.json();
      tsCmdCode.textContent = data.tailscale_command;
      tsUrlCode.textContent = data.tailscale_url;
      renderState(data);
    }
  } catch (_) {}
  connectHostWs();
  runChecks();
}

init();
