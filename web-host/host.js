const hostConnBadge = document.getElementById("hostConnBadge");
const vigemStatusBadge = document.getElementById("vigemStatusBadge");
const vigemAlert = document.getElementById("vigemAlert");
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
  if (ready) {
    vigemStatusBadge.className = "badge ok";
    vigemStatusBadge.innerHTML = `<span class="dot"></span> ViGEmBus OK`;
    vigemAlert.className = "alert ok";
    vigemAlert.innerHTML =
      "<strong>Driver instalado e pronto!</strong> Quando um amigo conectar, um controle Xbox 360 virtual (Controle 2) será plugado automaticamente no Windows.";
  } else {
    vigemStatusBadge.className = "badge err";
    vigemStatusBadge.innerHTML = `<span class="dot"></span> ViGEmBus Ausente`;
    vigemAlert.className = "alert warn";
    vigemAlert.innerHTML = `
      <strong>Driver ainda não instalado.</strong> Vídeo, lobby e telemetria já funcionam, mas para o Windows reconhecer como controle Xbox 360 real instale o ViGEmBus:
      <div class="code-row">
        <code id="vigemCmdCode">winget install Nefarius.ViGEmBus</code>
        <button class="btn btn-secondary" id="copyVigemBtn" style="padding:8px 12px; font-size:12px;">Copiar</button>
      </div>
      <div style="margin-top:8px;">
        Ou baixe em <a href="https://github.com/nefarius/ViGEmBus/releases" target="_blank" rel="noreferrer">github.com/nefarius/ViGEmBus/releases</a> e reinicie o DeixaJogar.
      </div>
    `;
    const copyBtn = document.getElementById("copyVigemBtn");
    copyBtn?.addEventListener("click", () => copyText("winget install Nefarius.ViGEmBus", copyBtn));
  }
}

function renderState(pending, activeSession, vigemReady) {
  renderVigem(vigemReady);
  pendingCount.textContent = String(pending.length);

  if (activeSession) {
    killBtn.disabled = false;
    activeSessionBox.innerHTML = `
      <div class="request-item">
        <div class="meta">
          <div>
            <strong>${escapeHtml(activeSession.guest_name)}</strong>
            <div class="muted">${escapeHtml(activeSession.game_name)}</div>
          </div>
          <span class="badge ${activeSession.connected ? "ok" : "busy"}">
            <span class="dot"></span> ${activeSession.connected ? "Transmitindo WebRTC" : "Aguardando abrir player"}
          </span>
        </div>
      </div>
    `;
  } else {
    killBtn.disabled = true;
    activeSessionBox.innerHTML = `<p class="muted">Nenhuma sessão ativa no momento.</p>`;
  }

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
            : `<label class="checkbox-label"><input type="checkbox" checked data-launch /> Abrir jogo automaticamente</label>`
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
        renderState(msg.pending_requests, msg.active_session, msg.vigem_ready);
      } else if (msg.type === "request_added") {
        playAlertTone();
      } else if (msg.type === "gamepad_state") {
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
      renderState(data.pending_requests, data.active_session, data.vigem_ready);
    }
  } catch (_) {}
  connectHostWs();
}

init();
