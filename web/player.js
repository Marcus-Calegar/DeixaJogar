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

const soundBtn = document.getElementById("soundBtn");
const remoteAudio = document.getElementById("remoteAudio");
const leaveBtn = document.getElementById("leaveBtn");

const CONNECT_LIMIT_MS = 15000; // negociar WebRTC
const FRAME_LIMIT_MS = 8000; // sem quadro novo depois de conectado
const DISCONNECTED_LIMIT_MS = 4000; // tolerância a oscilação curta antes de refazer a conexão
const INPUT_POLL_MS = 4; // ler o controle 250x por segundo, sem esperar o próximo quadro da tela
const INPUT_REPEAT_MS = 8; // logo após uma mudança, repete para uma perda na rede não custar 50 ms
const INPUT_REPEATS = 3;
const INPUT_HEARTBEAT_MS = 50;
const RECONNECT_WINDOW_MS = 30000; // igual ao prazo padrão do servidor

let ws = null;
let pc = null;
let dc = null;
let latency = null; // { rtt, buffer, decode } em ms
let previousStats = null;
let lastFps = null;
let videoResolution = "";
let lastSentJson = "";
let lastSentAt = 0;
let repeatsLeft = 0;
let packetSeq = 0;
let sessionEnded = false;
let needsTap = false;
let stalled = false;
let paused = false; // pausa de privacidade do anfitrião
let controllerNumber = 2;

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
  // Ida da rede + espera e decodificação no navegador. Não inclui captura e codificação no host.
  const total = latency ? latency.rtt / 2 + latency.buffer + latency.decode : null;
  const p = total !== null ? `${Math.max(1, Math.round(total))} ms` : "-- ms";
  const f = lastFps !== null ? `${Math.round(lastFps)}` : "--";
  const res = videoResolution ? ` · ${videoResolution}` : "";
  metricsText.textContent = `Latência: ${p} · FPS: ${f}${res}`;
  if (latency) {
    metricsText.title =
      `Rede (ida e volta): ${latency.rtt.toFixed(1)} ms\n` +
      `Espera no navegador: ${latency.buffer.toFixed(1)} ms\n` +
      `Decodificação: ${latency.decode.toFixed(1)} ms`;
    metricsText.dataset.quality = total < 40 ? "good" : total < 90 ? "fair" : "poor";
  }
}

function setRtcBadge(state) {
  let cls = "badge";
  if (state === "connected") cls += " ok";
  else if (state === "failed" || state === "closed" || state === "disconnected") cls += " err";
  else cls += " busy";
  rtcBadge.className = cls;
  const labels = { connected: "Conectado", failed: "Falhou", closed: "Encerrado", disconnected: "Sem conexão" };
  rtcBadge.innerHTML = `<span class="dot"></span> ${labels[state] || "Conectando"}`;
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
      if (framesDecoded > 0 && !paused) hideOverlay();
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

function applyDeadzone(val, dz) {
  return Math.abs(val) < dz ? 0 : Math.max(-1, Math.min(1, val));
}

let shownPadState = "";
function showPadState(state, cls, label) {
  // Chamada 250x por segundo: só toca na página quando algo muda
  if (state === shownPadState) return;
  shownPadState = state;
  gamepadBadge.className = cls;
  gamepadBadge.innerHTML = `<span class="dot"></span> ${label}`;
}

// Controle físico (com a configuração salva no lobby) somado ao controle na tela
function readGamepadPacket() {
  const gp = PadInput.find();
  const physical = gp ? PadInput.read(gp) : PadInput.NEUTRAL;
  const usingVirtual =
    virtualButtonsMask !== 0 ||
    Object.values(virtualTriggers).some(Boolean) ||
    Object.values(virtualAxes).some(Boolean);

  if (gp) showPadState("physical", "badge ok", `Controle ${controllerNumber}`);
  else if (usingVirtual) showPadState("virtual", "badge ok", "Controle na tela");
  else showPadState("none", "badge", "Aperte um botão no controle");

  return {
    buttons: physical.buttons | virtualButtonsMask,
    lt: Math.max(physical.lt, virtualTriggers.lt),
    rt: Math.max(physical.rt, virtualTriggers.rt),
    lx: physical.lx || virtualAxes.lx,
    ly: physical.ly || virtualAxes.ly,
    rx: physical.rx || virtualAxes.rx,
    ry: physical.ry || virtualAxes.ry,
  };
}

// Vibração: o servidor repete o estado a cada 100 ms, então cada efeito é curto
function playRumble(strong, weak) {
  const actuator = PadInput.find()?.vibrationActuator;
  if (actuator?.playEffect) {
    actuator
      .playEffect("dual-rumble", {
        duration: strong || weak ? 250 : 0,
        strongMagnitude: strong / 255,
        weakMagnitude: weak / 255,
      })
      .catch(() => {});
  } else if (!virtualPad.classList.contains("hidden") && navigator.vibrate) {
    navigator.vibrate(strong > 60 || weak > 60 ? 120 : 0);
  }
}

// ---- Som do jogo
let soundOn = localStorage.getItem("deixajogar_sound") !== "off";

function updateSound() {
  remoteAudio.muted = !soundOn;
  if (!soundOn || !remoteAudio.srcObject) {
    soundBtn.textContent = soundOn ? "Som ligado" : "Som desligado";
    return;
  }
  remoteAudio.play().then(
    () => (soundBtn.textContent = "Som ligado"),
    (err) => {
      // O navegador só libera som depois de um toque na página
      if (err.name === "NotAllowedError") soundBtn.textContent = "Ativar som";
    }
  );
}

soundBtn.addEventListener("click", () => {
  // "Ativar som" é desbloqueio, não troca de preferência
  if (!(soundOn && remoteAudio.paused && remoteAudio.srcObject)) soundOn = !soundOn;
  localStorage.setItem("deixajogar_sound", soundOn ? "on" : "off");
  updateSound();
});
document.addEventListener("pointerup", (e) => {
  if (soundOn && remoteAudio.srcObject && remoteAudio.paused && e.target !== soundBtn) updateSound();
});

function setPaused(value) {
  paused = value;
  if (paused) {
    releaseVirtualPad();
    showOverlay("Pausa rapidinha", "O anfitrião escondeu a tela. O jogo volta sozinho quando ele liberar.");
  } else if (framesDecoded > 0) {
    lastFrameAt = performance.now();
    hideOverlay();
  }
}

function sendInput() {
  if (!sessionEnded && dc && dc.readyState === "open") {
    const pkt = readGamepadPacket();
    const json = JSON.stringify(pkt);
    const now = performance.now();
    // Mudança sai na hora, com algumas repetições; parado, um pacote a cada 50 ms. O servidor solta tudo após 300 ms sem pacotes e usa `seq`
    // para descartar os que chegam fora de ordem.
    const changed = json !== lastSentJson;
    const wait = repeatsLeft > 0 ? INPUT_REPEAT_MS : INPUT_HEARTBEAT_MS;
    if (changed || now - lastSentAt >= wait) {
      repeatsLeft = changed ? INPUT_REPEATS : Math.max(0, repeatsLeft - 1);
      packetSeq = (packetSeq + 1) >>> 0;
      try {
        dc.send(JSON.stringify({ seq: packetSeq, ...pkt }));
      } catch (_) {} // canal fechando: a reconexão cuida
      lastSentJson = json;
      lastSentAt = now;
    }
  }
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
  if (!needsTap && !sessionEnded && !paused) hideOverlay();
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
    if (!needsTap && !paused) hideOverlay();
    stalled = false;
  } else if (!stalled && !paused && !document.hidden && now - lastFrameAt > FRAME_LIMIT_MS) {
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
  latency = previousStats = null;
  stalled = false;
  let remoteDescSet = false;
  let pendingCandidates = [];

  if (reconnectSince === null) {
    showOverlay(
      "Conectando ao PC do anfitrião...",
      "Preparando o vídeo em tempo real.",
      { detail: "Iniciando sinalização..." }
    );
  }

  const proto = location.protocol === "https:" ? "wss:" : "ws:";
  ws = new WebSocket(`${proto}//${location.host}/ws/signal`);

  pc = new RTCPeerConnection({ iceServers: [] });
  pc.addTransceiver("video", { direction: "recvonly" });
  pc.addTransceiver("audio", { direction: "recvonly" }); // só recebe: não pede microfone

  dc = pc.createDataChannel("gamepad", { ordered: false, maxRetransmits: 0 });
  dc.onopen = () => {
    lastSentJson = "";
  };
  dc.onmessage = (event) => {
    try {
      const { rumble } = JSON.parse(event.data);
      if (rumble) playRumble(rumble[0], rumble[1]);
    } catch (_) {}
  };

  pc.ontrack = (event) => {
    if (event.track.kind === "video") {
      remoteVideo.srcObject = event.streams[0] || new MediaStream([event.track]);
      for (const receiver of pc.getReceivers()) {
        // Mesmo pedido da extensão playout-delay, para navegadores que não a usam
        if ("jitterBufferTarget" in receiver) receiver.jitterBufferTarget = 0;
        else if ("playoutDelayHint" in receiver) receiver.playoutDelayHint = 0;
      }
      tryPlayVideo();
    } else {
      // Elemento separado: junto do vídeo, o navegador atrasaria a imagem para sincronizar
      remoteAudio.srcObject = new MediaStream([event.track]);
      updateSound();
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
        if (!needsTap && !paused) {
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
      } else if (msg.type === "seat") {
        controllerNumber = msg.controller;
      } else if (msg.type === "paused") {
        setPaused(msg.paused);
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

  // Mantém a sinalização viva através do proxy
  pingTimer = setInterval(() => {
    if (ws && ws.readyState === WebSocket.OPEN) {
      ws.send(JSON.stringify({ type: "ping", ts: performance.now() }));
    }
  }, 5000);
}

// Estatística de FPS e vigia de vídeo parado
async function collectStats() {
  const current = pc;
  try {
    const stats = await current.getStats();
    if (current !== pc) return;
    let decoded = 0;
    let inbound = null;
    let rtt = 0;
    stats.forEach((report) => {
      if (report.type === "inbound-rtp" && report.kind === "video") {
        decoded = report.framesDecoded || 0;
        lastFps = report.framesPerSecond ?? 0;
        inbound = report;
      } else if (report.type === "candidate-pair" && report.nominated && report.state === "succeeded") {
        rtt = (report.currentRoundTripTime ?? 0) * 1000;
      }
    });
    if (inbound) {
      // Contadores são acumulados: a média do último segundo vem da diferença
      const prev = previousStats?.id === inbound.id ? previousStats : {};
      const mean = (sum, count) => {
        const n = (inbound[count] || 0) - (prev[count] || 0);
        return n > 0 ? (((inbound[sum] || 0) - (prev[sum] || 0)) / n) * 1000 : 0;
      };
      latency = {
        rtt,
        buffer: mean("jitterBufferDelay", "jitterBufferEmittedCount"),
        decode: mean("totalDecodeTime", "framesDecoded"),
      };
      previousStats = inbound;
    }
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
    sendInput();
  };
  btn.addEventListener("pointerdown", (e) => {
    // O toque continua valendo mesmo se o dedo escorregar para fora do botão
    if (e.isTrusted) btn.setPointerCapture(e.pointerId);
    set(true)(e);
  });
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
    sendInput();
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
  // O evento "raw" chega na hora; o comum espera o próximo quadro da tela
  stick.addEventListener("onpointerrawupdate" in window ? "pointerrawupdate" : "pointermove", track);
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
  sendInput();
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

setInterval(sendInput, INPUT_POLL_MS);
startWebRTC();
