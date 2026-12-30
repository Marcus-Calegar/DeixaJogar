// A autorização de jogo fica em um cookie HttpOnly: este script não a vê nem precisa dela.

const playerStage = document.getElementById("playerStage");
const remoteVideo = document.getElementById("remoteVideo");
const overlayMsg = document.getElementById("overlayMsg");
const overlaySpinner = document.getElementById("overlaySpinner");
const overlayTitle = document.getElementById("overlayTitle");
const overlayBody = document.getElementById("overlayBody");
const overlayDetail = document.getElementById("overlayDetail");
const playNowBtn = document.getElementById("playNowBtn");
const retryBtn = document.getElementById("retryBtn");
const backLobbyBtn = document.getElementById("backLobbyBtn");
const rtcBadge = document.getElementById("rtcBadge");
const gamepadBadge = document.getElementById("gamepadBadge");
const metricsText = document.getElementById("metricsText");
const encoderText = document.getElementById("encoderText");
const toggleVPadBtn = document.getElementById("toggleVPadBtn");
const fullscreenBtn = document.getElementById("fullscreenBtn");
const virtualPad = document.getElementById("virtualPad");

const leaveBtn = document.getElementById("leaveBtn");

const CONNECT_LIMIT_MS = 15000; // negociar WebRTC
const FRAME_LIMIT_MS = 8000; // sem quadro novo depois de conectado
const DISCONNECTED_LIMIT_MS = 4000; // tolerância a oscilação curta antes de refazer a conexão
const RECONNECT_WINDOW_MS = 30000; // igual ao prazo padrão do servidor

let ws = null;
let pc = null;
let dc = null;
let lastPingMs = null;
let lastFps = null;
let videoResolution = "";
let lastSentJson = "";
let lastSentAt = 0;
let packetSeq = 0;
let sessionEnded = false;
let needsTap = false;
let stalled = false;

// Estado do controle na tela
let virtualButtonsMask = 0;
const virtualTriggers = { lt: 0, rt: 0 };
const virtualAxes = { lx: 0, ly: 0, rx: 0, ry: 0 };

// Relógios da conexão atual
let iceWatchdog = null;
let disconnectedTimer = null;
let pingTimer = null;
let statsTimer = null;
let framesDecoded = 0;
let lastFrameAt = 0;

// Reconexão automática
let reconnectTimer = null;
let reconnectSince = null;
let reconnectTries = 0;

function showOverlay(title, body, opts = {}) {
  const { hideSpinner = false, detail = "", showRetry = false, showPlayNow = false } = opts;
  overlayTitle.textContent = title;
  overlayBody.textContent = body;
  overlayDetail.textContent = detail;
  overlaySpinner.style.display = hideSpinner ? "none" : "block";
  retryBtn.style.display = showRetry ? "inline-flex" : "none";
  playNowBtn.style.display = showPlayNow ? "inline-flex" : "none";
  backLobbyBtn.style.display = "inline-flex";
  overlayMsg.classList.remove("hidden");
}

function hideOverlay() {
  overlayMsg.classList.add("hidden");
}

function clearTimers() {
  clearTimeout(iceWatchdog);
  clearTimeout(disconnectedTimer);
  clearInterval(pingTimer);
  clearInterval(statsTimer);
}

function updateMetrics() {
  const p = lastPingMs !== null ? `${Math.round(lastPingMs)} ms` : "-- ms";
  const f = lastFps !== null ? `${Math.round(lastFps)}` : "--";
  const res = videoResolution ? ` · ${videoResolution}` : "";
  metricsText.textContent = `Ping: ${p} · FPS: ${f}${res}`;
}

function setRtcBadge(state) {
  let cls = "badge";
  if (state === "connected") cls += " ok";
  else if (state === "failed" || state === "closed" || state === "disconnected") cls += " err";
  else cls += " busy";
  rtcBadge.className = cls;
  rtcBadge.innerHTML = `<span class="dot"></span> ${state}`;
}

function normalizeCandidate(raw) {
  if (!raw || !raw.candidate) return null;
  const cand = { candidate: raw.candidate };
  if (typeof raw.sdpMid === "string" && raw.sdpMid.length > 0) {
    cand.sdpMid = raw.sdpMid;
  } else {
    cand.sdpMLineIndex = typeof raw.sdpMLineIndex === "number" ? raw.sdpMLineIndex : 0;
  }
  if (typeof raw.usernameFragment === "string" && raw.usernameFragment.length > 0) {
    cand.usernameFragment = raw.usernameFragment;
  }
  return cand;
}

async function applyIceCandidate(raw) {
  const cand = normalizeCandidate(raw);
  if (!cand || !pc) return;
  try {
    await pc.addIceCandidate(cand);
  } catch (err) {
    console.warn("Falha ao adicionar ICE candidate:", cand, err);
  }
}

function tryPlayVideo() {
  remoteVideo.muted = true;
  remoteVideo.playsInline = true;
  remoteVideo
    .play()
    .then(() => {
      needsTap = false;
      if (framesDecoded > 0) hideOverlay();
    })
    .catch((err) => {
      // Trocar o vídeo durante uma reconexão interrompe o play() anterior; não é bloqueio
      if (err.name === "AbortError") return;
      console.warn("Autoplay bloqueado pelo navegador:", err);
      needsTap = true;
      showOverlay(
        "Toque para iniciar o vídeo",
        "O navegador pausou a reprodução automática.",
        { hideSpinner: true, showPlayNow: true, showRetry: false }
      );
    });
}

function applyDeadzone(val, dz = 0.04) {
  if (!Number.isFinite(val)) return 0;
  return Math.abs(val) < dz ? 0 : Math.max(-1, Math.min(1, val));
}

// Mapeamento W3C Standard Gamepad -> bitmask DeixaJogar
function readGamepadPacket() {
  const pads = navigator.getGamepads ? navigator.getGamepads() : [];
  const gp = Array.from(pads).find((p) => p && p.connected);
  const usingVirtual =
    virtualButtonsMask !== 0 ||
    Object.values(virtualTriggers).some(Boolean) ||
    Object.values(virtualAxes).some(Boolean);

  if (gp) {
    gamepadBadge.className = "badge ok";
    gamepadBadge.innerHTML = `<span class="dot"></span> Controle conectado`;
  } else if (usingVirtual) {
    gamepadBadge.className = "badge ok";
    gamepadBadge.innerHTML = `<span class="dot"></span> Controle na tela`;
  } else {
    gamepadBadge.className = "badge";
    gamepadBadge.innerHTML = `<span class="dot"></span> Aperte um botão no controle`;
  }

  let buttons = virtualButtonsMask;
  let lt = 0;
  let rt = 0;
  let lx = 0;
  let ly = 0;
  let rx = 0;
  let ry = 0;

  if (gp) {
    const map = [
      [0, 1 << 0],   // A
      [1, 1 << 1],   // B
      [2, 1 << 2],   // X
      [3, 1 << 3],   // Y
      [4, 1 << 4],   // LB
      [5, 1 << 5],   // RB
      [8, 1 << 6],   // BACK
      [9, 1 << 7],   // START
      [10, 1 << 8],  // L3
      [11, 1 << 9],  // R3
      [12, 1 << 10], // UP
      [13, 1 << 11], // DOWN
      [14, 1 << 12], // LEFT
      [15, 1 << 13], // RIGHT
      [16, 1 << 14], // GUIDE
    ];
    for (const [idx, bit] of map) {
      if (gp.buttons[idx] && gp.buttons[idx].pressed) {
        buttons |= bit;
      }
    }
    lt = Math.round((gp.buttons[6]?.value ?? 0) * 255);
    rt = Math.round((gp.buttons[7]?.value ?? 0) * 255);
    lx = Number(applyDeadzone(gp.axes[0] ?? 0).toFixed(3));
    ly = Number(applyDeadzone(gp.axes[1] ?? 0).toFixed(3));
    rx = Number(applyDeadzone(gp.axes[2] ?? 0).toFixed(3));
    ry = Number(applyDeadzone(gp.axes[3] ?? 0).toFixed(3));
  }

  return {
    buttons,
    lt: Math.max(lt, virtualTriggers.lt),
    rt: Math.max(rt, virtualTriggers.rt),
    lx: lx || virtualAxes.lx,
    ly: ly || virtualAxes.ly,
    rx: rx || virtualAxes.rx,
    ry: ry || virtualAxes.ry,
  };
}

function pollGamepadLoop() {
  if (!sessionEnded && dc && dc.readyState === "open") {
    const pkt = readGamepadPacket();
    const json = JSON.stringify(pkt);
    const now = performance.now();
    // Envia se mudou ou a cada 50 ms. O servidor solta tudo após 300 ms sem pacotes e usa `seq`
    // para descartar os que chegam fora de ordem.
    if (json !== lastSentJson || now - lastSentAt >= 50) {
      packetSeq = (packetSeq + 1) >>> 0;
      try {
        dc.send(JSON.stringify({ seq: packetSeq, ...pkt }));
      } catch (_) {} // canal fechando: a reconexão cuida
      lastSentJson = json;
      lastSentAt = now;
    }
  }
  requestAnimationFrame(pollGamepadLoop);
}

function updateResolution() {
  if (remoteVideo.videoWidth > 0 && remoteVideo.videoHeight > 0) {
    videoResolution = `${remoteVideo.videoWidth}x${remoteVideo.videoHeight}`;
    updateMetrics();
  }
}
remoteVideo.addEventListener("loadedmetadata", updateResolution);
remoteVideo.addEventListener("resize", updateResolution);
remoteVideo.addEventListener("loadeddata", () => {
  // Primeiro quadro pronto: mostra já, sem esperar a próxima coleta de estatísticas
  if (!needsTap && !sessionEnded) hideOverlay();
});

/** Derruba a conexão atual sem disparar os tratadores dela. */
function teardown() {
  clearTimers();
  clearTimeout(reconnectTimer);
  reconnectTimer = null;
  if (ws) {
    ws.onopen = ws.onmessage = ws.onclose = ws.onerror = null;
    ws.close();
  }
  if (pc) {
    pc.ontrack = pc.onicecandidate = null;
    pc.onconnectionstatechange = pc.oniceconnectionstatechange = null;
    pc.close();
  }
  ws = pc = dc = null;
}

function endSession(title, body) {
  sessionEnded = true;
  teardown();
  setRtcBadge("closed");
  showOverlay(title, body, { hideSpinner: true });
}

/** Queda involuntária: tenta voltar sozinho enquanto o servidor guarda a autorização. */
function connectionLost(detail) {
  if (sessionEnded || reconnectTimer) return;
  teardown();
  setRtcBadge("disconnected");
  reconnectSince ??= Date.now();

  if (Date.now() - reconnectSince > RECONNECT_WINDOW_MS) {
    showOverlay(
      "Não foi possível conectar",
      "Confira sua internet e o Tailscale. No PC do anfitrião, o Firewall do Windows precisa liberar UDP para o DeixaJogar.",
      { hideSpinner: true, showRetry: true, detail }
    );
    return;
  }
  showOverlay("Reconectando...", "A conexão caiu. Voltando para a mesma partida.", {
    showRetry: true,
    detail,
  });
  const delay = Math.min(500 * 2 ** reconnectTries++, 4000);
  reconnectTimer = setTimeout(reconnect, delay);
}

async function reconnect() {
  reconnectTimer = null;
  try {
    const res = await fetch("/api/session", { signal: AbortSignal.timeout(4000) });
    const { active } = await res.json();
    if (sessionEnded || ws || reconnectTimer) return;
    if (!active) {
      endSession("Sessão encerrada", "Sua autorização terminou. Volte ao lobby para pedir de novo.");
      return;
    }
  } catch (_) {
    connectionLost("Sem resposta do PC do anfitrião");
    return;
  }
  startWebRTC();
}

function retryNow() {
  if (sessionEnded) return;
  teardown();
  reconnectSince = null;
  reconnectTries = 0;
  showOverlay("Reconectando...", "Voltando para a mesma partida.");
  reconnect();
}

function checkFrames(decoded) {
  const now = performance.now();
  if (decoded > framesDecoded) {
    framesDecoded = decoded;
    lastFrameAt = now;
    if (!needsTap) hideOverlay();
    stalled = false;
  } else if (!stalled && !document.hidden && now - lastFrameAt > FRAME_LIMIT_MS) {
    stalled = true;
    showOverlay(
      framesDecoded > 0 ? "A imagem parou" : "Conectado, mas sem vídeo",
      "O PC do anfitrião está tentando recuperar a captura da tela. Isto some sozinho quando a imagem voltar.",
      { showRetry: true }
    );
  }
}

function startWebRTC() {
  teardown();
  framesDecoded = 0;
  stalled = false;
  let remoteDescSet = false;
  let pendingCandidates = [];

  if (reconnectSince === null) {
    showOverlay(
      "Conectando ao PC do anfitrião...",
      "Estabelecendo vídeo em tempo real via WebRTC.",
      { detail: "Iniciando sinalização..." }
    );
  }

  const proto = location.protocol === "https:" ? "wss:" : "ws:";
  ws = new WebSocket(`${proto}//${location.host}/ws/signal`);

  pc = new RTCPeerConnection({ iceServers: [] });
  pc.addTransceiver("video", { direction: "recvonly" });

  dc = pc.createDataChannel("gamepad", { ordered: false, maxRetransmits: 0 });
  dc.onopen = () => {
    lastSentJson = "";
  };

  pc.ontrack = (event) => {
    if (event.track.kind === "video") {
      remoteVideo.srcObject = event.streams[0] || new MediaStream([event.track]);
      for (const receiver of pc.getReceivers()) {
        if (receiver.track.kind === "video" && "playoutDelayHint" in receiver) {
          receiver.playoutDelayHint = 0;
        }
      }
      tryPlayVideo();
    }
  };

  pc.onicecandidate = (event) => {
    if (event.candidate && ws && ws.readyState === WebSocket.OPEN) {
      ws.send(JSON.stringify({ type: "candidate", candidate: event.candidate }));
    }
  };

  const iceDetail = () => `ICE: ${pc.iceConnectionState} · Conn: ${pc.connectionState}`;
  pc.oniceconnectionstatechange = () => {
    overlayDetail.textContent = iceDetail();
  };

  pc.onconnectionstatechange = () => {
    setRtcBadge(pc.connectionState);
    clearTimeout(disconnectedTimer);
    if (pc.connectionState === "connected") {
      clearTimeout(iceWatchdog);
      reconnectSince = null;
      reconnectTries = 0;
      if (framesDecoded === 0) {
        lastFrameAt = performance.now();
        if (!needsTap) {
          showOverlay(
            "Conectado! Aguardando primeiro frame...",
            "Recebendo stream H.264 do anfitrião.",
            { detail: "Se demorar, confira se o jogo/tela está ativo no PC." }
          );
        }
      }
      clearInterval(statsTimer);
      statsTimer = setInterval(collectStats, 1000);
    } else if (pc.connectionState === "failed") {
      connectionLost(iceDetail());
    } else if (pc.connectionState === "disconnected") {
      const detail = iceDetail();
      disconnectedTimer = setTimeout(() => connectionLost(detail), DISCONNECTED_LIMIT_MS);
    }
  };

  iceWatchdog = setTimeout(() => {
    showOverlay(
      "Tempo esgotado na conexão",
      "A conexão direta WebRTC demorou mais de 15s. Confira se o Firewall do Windows está liberando UDP para o DeixaJogar.",
      { hideSpinner: true, showRetry: true, detail: iceDetail() }
    );
  }, CONNECT_LIMIT_MS);

  ws.onopen = async () => {
    try {
      const offer = await pc.createOffer();
      await pc.setLocalDescription(offer);
      ws.send(JSON.stringify({ type: "offer", sdp: offer.sdp }));
    } catch (err) {
      console.warn("Erro ao criar offer WebRTC:", err);
      showOverlay("Erro WebRTC", String(err), { hideSpinner: true, showRetry: true });
    }
  };

  ws.onmessage = async (event) => {
    try {
      const msg = JSON.parse(event.data);
      if (msg.type === "answer") {
        await pc.setRemoteDescription({ type: "answer", sdp: msg.sdp });
        remoteDescSet = true;
        for (const c of pendingCandidates) {
          await applyIceCandidate(c);
        }
        pendingCandidates = [];
      } else if (msg.type === "candidate" && msg.candidate) {
        if (remoteDescSet) {
          await applyIceCandidate(msg.candidate);
        } else {
          pendingCandidates.push(msg.candidate);
        }
      } else if (msg.type === "pong") {
        lastPingMs = performance.now() - msg.ts;
        updateMetrics();
      } else if (msg.type === "encoder_info") {
        encoderText.textContent = `Encoder: ${msg.encoder}`;
      } else if (msg.type === "session_ended") {
        endSession("Sessão encerrada", msg.reason || "O anfitrião encerrou a transmissão.");
      } else if (msg.type === "replaced") {
        // Não reconecta: as duas abas ficariam se derrubando
        endSession("Aberto em outra aba", "Esta partida continua na aba ou aparelho mais recente.");
      } else if (msg.type === "error") {
        teardown();
        showOverlay("Erro no streaming", msg.message, { hideSpinner: true, showRetry: true });
      }
    } catch (err) {
      console.warn("Erro ao processar mensagem de sinalização:", err, event.data);
    }
  };

  ws.onclose = () => connectionLost("Sinalização interrompida");

  // Ping RTT a cada 2s
  pingTimer = setInterval(() => {
    if (ws && ws.readyState === WebSocket.OPEN) {
      ws.send(JSON.stringify({ type: "ping", ts: performance.now() }));
    }
  }, 2000);
}

// Estatística de FPS e vigia de vídeo parado
async function collectStats() {
  const current = pc;
  try {
    const stats = await current.getStats();
    if (current !== pc) return;
    let decoded = 0;
    stats.forEach((report) => {
      if (report.type === "inbound-rtp" && report.kind === "video") {
        decoded = report.framesDecoded || 0;
        lastFps = report.framesPerSecond ?? 0;
      }
    });
    updateMetrics();
    checkFrames(decoded);
  } catch (err) {
    console.warn("Erro ao coletar stats WebRTC:", err);
  }
}

// Botões da barra e overlay
playNowBtn.addEventListener("click", () => {
  tryPlayVideo();
});

retryBtn.addEventListener("click", () => {
  retryNow();
});

// Sair de propósito encerra a sessão na hora, sem esperar o prazo de reconexão
for (const link of [leaveBtn, backLobbyBtn]) {
  link.addEventListener("click", (e) => {
    if (sessionEnded || !ws || ws.readyState !== WebSocket.OPEN) return;
    e.preventDefault();
    sessionEnded = true;
    ws.send(JSON.stringify({ type: "leave" }));
    setTimeout(() => {
      location.href = "/";
    }, 150);
  });
}

// A página inteira vai para tela cheia, para o controle na tela e o Sair continuarem acessíveis
fullscreenBtn.addEventListener("click", () => {
  const root = document.documentElement;
  const request = root.requestFullscreen || root.webkitRequestFullscreen;
  if (document.fullscreenElement || document.webkitFullscreenElement) {
    (document.exitFullscreen || document.webkitExitFullscreen).call(document);
  } else if (request) {
    Promise.resolve(request.call(root)).catch(() => {});
  } else {
    document.body.classList.toggle("immersive");
  }
});

toggleVPadBtn.addEventListener("click", () => {
  virtualPad.classList.toggle("hidden");
  releaseVirtualPad();
});

// Eventos touch/mouse do controle virtual
for (const btn of document.querySelectorAll(".vpad-btn")) {
  const bit = Number(btn.dataset.bit) || 0;
  const trigger = btn.dataset.trigger;
  const set = (down) => (e) => {
    e.preventDefault();
    if (trigger) virtualTriggers[trigger] = down ? 255 : 0;
    else if (down) virtualButtonsMask |= bit;
    else virtualButtonsMask &= ~bit;
    btn.classList.toggle("pressed", down);
  };
  btn.addEventListener("pointerdown", set(true));
  for (const type of ["pointerup", "pointercancel", "pointerleave"]) {
    btn.addEventListener(type, set(false));
  }
}

for (const stick of document.querySelectorAll(".vpad-stick")) {
  const side = stick.dataset.stick;
  const knob = stick.querySelector(".vpad-knob");
  let pointer = null;
  const move = (x, y) => {
    virtualAxes[`${side}x`] = Number(applyDeadzone(x, 0.12).toFixed(3));
    virtualAxes[`${side}y`] = Number(applyDeadzone(y, 0.12).toFixed(3));
    knob.style.transform = `translate(${x * 32}px, ${y * 32}px)`;
  };
  const track = (e) => {
    if (e.pointerId !== pointer) return;
    e.preventDefault();
    const box = stick.getBoundingClientRect();
    const x = (e.clientX - box.left - box.width / 2) / (box.width / 2);
    const y = (e.clientY - box.top - box.height / 2) / (box.height / 2);
    const len = Math.max(1, Math.hypot(x, y));
    move(x / len, y / len); // y negativo é cima, como na Gamepad API
  };
  stick.addEventListener("pointerdown", (e) => {
    pointer = e.pointerId;
    stick.setPointerCapture(e.pointerId);
    track(e);
  });
  stick.addEventListener("pointermove", track);
  for (const type of ["pointerup", "pointercancel", "lostpointercapture"]) {
    stick.addEventListener(type, (e) => {
      if (e.pointerId !== pointer) return;
      pointer = null;
      move(0, 0);
    });
  }
}

function releaseVirtualPad() {
  virtualButtonsMask = 0;
  for (const k in virtualTriggers) virtualTriggers[k] = 0;
  for (const k in virtualAxes) virtualAxes[k] = 0;
  for (const el of virtualPad.querySelectorAll(".pressed")) el.classList.remove("pressed");
  for (const el of virtualPad.querySelectorAll(".vpad-knob")) el.style.transform = "";
}

document.addEventListener("visibilitychange", () => {
  if (document.hidden) {
    releaseVirtualPad();
    return;
  }
  lastFrameAt = performance.now();
  // Voltou do segundo plano com a conexão caída: não espere o próximo intervalo
  if (!sessionEnded && !ws) retryNow();
});
window.addEventListener("online", () => {
  if (!sessionEnded && !ws) retryNow();
});

requestAnimationFrame(pollGamepadLoop);
startWebRTC();
