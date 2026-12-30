const params = new URLSearchParams(location.search);
const sessionToken = params.get("session");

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

let ws = null;
let pc = null;
let dc = null;
let lastPingMs = null;
let lastFps = null;
let videoResolution = "";
let virtualButtonsMask = 0;
let lastSentJson = "";
let lastSentAt = 0;
let sessionEnded = false;
let iceWatchdog = null;
let remoteDescSet = false;
let pendingCandidates = [];
let pingTimer = null;
let statsTimer = null;
let hasReceivedVideoFrame = false;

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
  if (iceWatchdog) {
    clearTimeout(iceWatchdog);
    iceWatchdog = null;
  }
  if (pingTimer) {
    clearInterval(pingTimer);
    pingTimer = null;
  }
  if (statsTimer) {
    clearInterval(statsTimer);
    statsTimer = null;
  }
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
      hideOverlay();
    })
    .catch((err) => {
      console.warn("Autoplay bloqueado pelo navegador:", err);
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

  if (gp) {
    gamepadBadge.className = "badge ok";
    gamepadBadge.innerHTML = `<span class="dot"></span> Controle conectado`;
  } else if (virtualButtonsMask !== 0) {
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

  return { buttons, lt, rt, lx, ly, rx, ry };
}

function pollGamepadLoop() {
  if (!sessionEnded && dc && dc.readyState === "open") {
    const pkt = readGamepadPacket();
    const json = JSON.stringify(pkt);
    const now = performance.now();
    // Envia imediatamente se mudou ou heartbeat de ~20 Hz
    if (json !== lastSentJson || now - lastSentAt >= 50) {
      dc.send(json);
      lastSentJson = json;
      lastSentAt = now;
    }
  }
  requestAnimationFrame(pollGamepadLoop);
}

remoteVideo.addEventListener("loadedmetadata", () => {
  if (remoteVideo.videoWidth > 0 && remoteVideo.videoHeight > 0) {
    videoResolution = `${remoteVideo.videoWidth}x${remoteVideo.videoHeight}`;
    hasReceivedVideoFrame = true;
    updateMetrics();
    hideOverlay();
  }
});

remoteVideo.addEventListener("resize", () => {
  if (remoteVideo.videoWidth > 0 && remoteVideo.videoHeight > 0) {
    videoResolution = `${remoteVideo.videoWidth}x${remoteVideo.videoHeight}`;
    hasReceivedVideoFrame = true;
    updateMetrics();
  }
});

async function startWebRTC() {
  clearTimers();
  remoteDescSet = false;
  pendingCandidates = [];
  hasReceivedVideoFrame = false;

  if (!sessionToken) {
    showOverlay("Sessão ausente", "Volte ao lobby e peça permissão para jogar.", {
      hideSpinner: true,
      showRetry: false,
    });
    return;
  }

  showOverlay(
    "Conectando ao PC do anfitrião...",
    "Estabelecendo vídeo em tempo real via WebRTC.",
    { detail: "Iniciando sinalização..." }
  );

  const proto = location.protocol === "https:" ? "wss:" : "ws:";
  ws = new WebSocket(`${proto}//${location.host}/ws/signal?session=${encodeURIComponent(sessionToken)}`);

  pc = new RTCPeerConnection({ iceServers: [] });
  pc.addTransceiver("video", { direction: "recvonly" });

  dc = pc.createDataChannel("gamepad", { ordered: false, maxRetransmits: 0 });
  dc.onopen = () => {
    lastSentJson = "";
  };

  pc.ontrack = (event) => {
    if (event.track.kind === "video") {
      remoteVideo.muted = true;
      remoteVideo.playsInline = true;
      const stream = event.streams[0] || new MediaStream([event.track]);
      remoteVideo.srcObject = stream;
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

  pc.oniceconnectionstatechange = () => {
    overlayDetail.textContent = `ICE: ${pc.iceConnectionState} · Conn: ${pc.connectionState}`;
  };

  pc.onconnectionstatechange = () => {
    setRtcBadge(pc.connectionState);
    if (pc.connectionState === "connected") {
      if (iceWatchdog) {
        clearTimeout(iceWatchdog);
        iceWatchdog = null;
      }
      if (!hasReceivedVideoFrame) {
        showOverlay(
          "Conectado! Aguardando primeiro frame...",
          "Recebendo stream H.264 do anfitrião.",
          { detail: "Se demorar, confira se o jogo/tela está ativo no PC." }
        );
      } else {
        hideOverlay();
      }
    } else if (pc.connectionState === "failed" && !sessionEnded) {
      clearTimers();
      showOverlay(
        "Falha na conexão WebRTC",
        "Não foi possível conectar via UDP ao PC do anfitrião. Verifique se ambos estão no mesmo Wi-Fi ou Tailscale.",
        {
          hideSpinner: true,
          showRetry: true,
          detail: `ICE: ${pc.iceConnectionState} · Conn: ${pc.connectionState}`,
        }
      );
    }
  };

  iceWatchdog = setTimeout(() => {
    if (!sessionEnded && pc && pc.connectionState !== "connected") {
      showOverlay(
        "Tempo esgotado na conexão",
        "A conexão direta WebRTC demorou mais de 15s. Confira se o Firewall do Windows está liberando UDP para o DeixaJogar.",
        {
          hideSpinner: true,
          showRetry: true,
          detail: `ICE: ${pc.iceConnectionState} · Conn: ${pc.connectionState}`,
        }
      );
    }
  }, 15000);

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

  ws.onerror = (ev) => {
    console.warn("Erro no WebSocket de sinalização:", ev);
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
        sessionEnded = true;
        clearTimers();
        showOverlay("Sessão encerrada", msg.reason || "O anfitrião encerrou a transmissão.", {
          hideSpinner: true,
          showRetry: false,
        });
        if (pc) pc.close();
      } else if (msg.type === "error") {
        clearTimers();
        showOverlay("Erro no streaming", msg.message, {
          hideSpinner: true,
          showRetry: true,
        });
      }
    } catch (err) {
      console.warn("Erro ao processar mensagem de sinalização:", err, event.data);
    }
  };

  ws.onclose = (ev) => {
    if (!sessionEnded) {
      clearTimers();
      showOverlay(
        "Desconectado",
        "A sessão foi encerrada ou expirou. Volte ao lobby para solicitar novamente.",
        {
          hideSpinner: true,
          showRetry: false,
          detail: ev.code ? `WS close code: ${ev.code}` : "",
        }
      );
    }
  };

  // Ping RTT a cada 2s
  pingTimer = setInterval(() => {
    if (!sessionEnded && ws && ws.readyState === WebSocket.OPEN) {
      ws.send(JSON.stringify({ type: "ping", ts: performance.now() }));
    }
  }, 2000);

  // Estatística de FPS e resolução via getStats()
  statsTimer = setInterval(async () => {
    if (!pc || sessionEnded) return;
    try {
      const stats = await pc.getStats();
      stats.forEach((report) => {
        if (report.type === "inbound-rtp" && report.kind === "video") {
          if (typeof report.framesPerSecond === "number") {
            lastFps = report.framesPerSecond;
          }
          if (report.framesDecoded > 0 && !hasReceivedVideoFrame) {
            hasReceivedVideoFrame = true;
            hideOverlay();
          }
          updateMetrics();
        }
      });
    } catch (err) {
      console.warn("Erro ao coletar stats WebRTC:", err);
    }
  }, 1000);

  requestAnimationFrame(pollGamepadLoop);
}

// Botões da barra e overlay
playNowBtn.addEventListener("click", () => {
  tryPlayVideo();
});

retryBtn.addEventListener("click", () => {
  location.reload();
});

fullscreenBtn.addEventListener("click", () => {
  if (!document.fullscreenElement) {
    playerStage.requestFullscreen?.().catch(() => {});
  } else {
    document.exitFullscreen?.().catch(() => {});
  }
});

toggleVPadBtn.addEventListener("click", () => {
  virtualPad.classList.toggle("hidden");
});

// Eventos touch/mouse do controle virtual
for (const btn of document.querySelectorAll(".vpad-btn")) {
  const bit = Number(btn.dataset.bit);
  const press = (e) => {
    e.preventDefault();
    virtualButtonsMask |= bit;
    btn.classList.add("pressed");
  };
  const release = (e) => {
    e.preventDefault();
    virtualButtonsMask &= ~bit;
    btn.classList.remove("pressed");
  };
  btn.addEventListener("pointerdown", press);
  btn.addEventListener("pointerup", release);
  btn.addEventListener("pointercancel", release);
  btn.addEventListener("pointerleave", release);
}

startWebRTC();
