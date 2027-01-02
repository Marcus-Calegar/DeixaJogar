// Partida do lado de quem entrou. A sala (room.js) só apresenta os dois PCs; vídeo, som e controle
// correm direto entre eles.

const seat = JSON.parse(sessionStorage.getItem("deixajogar_seat") || "null"); // { code, guest, token }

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
const mixer = document.getElementById("mixer");
const mixerList = document.getElementById("mixerList");
const soundAll = document.getElementById("soundAll");
const leaveBtn = document.getElementById("leaveBtn");

const CONNECT_LIMIT_MS = 15000; // negociar WebRTC
const FRAME_LIMIT_MS = 8000; // sem quadro novo: avisa
const FRAME_RETRY_MS = 3000; // sem quadro novo: refaz a conexão por trás, sem esperar clique
const DISCONNECTED_LIMIT_MS = 4000; // tolerância a oscilação curta antes de refazer a conexão
const INPUT_POLL_MS = 4; // ler o controle 250x por segundo, sem esperar o próximo quadro da tela
const INPUT_REPEAT_MS = 8; // logo após uma mudança, repete para uma perda na rede não custar 50 ms
const INPUT_REPEATS = 3;
const INPUT_HEARTBEAT_MS = 50;
const RECONNECT_WINDOW_MS = 30000; // igual ao prazo padrão do servidor

let link = null; // recados pela sala
let offerId = null;
let offerTimer = null;
let onAnswer = null;
let reportChannel = null;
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
let capture = { down: false, steady: true }; // situação da captura no outro PC
let controllerNumber = 2;

// Estado do controle na tela
let virtualButtonsMask = 0;
const virtualTriggers = { lt: 0, rt: 0 };
const virtualAxes = { lx: 0, ly: 0, rx: 0, ry: 0 };

// Relógios da conexão atual
let iceWatchdog = null;
let disconnectedTimer = null;
let statsTimer = null;
let framesDecoded = 0;
let lastFrameAt = 0;
let recoveries = 0; // refeitas seguidas sem a imagem voltar

// Reconexão automática
let reconnectTimer = null;
let reconnectSince = null;
let reconnectTries = 0;
let everConnected = false;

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
  clearInterval(offerTimer);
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

// ---- Som: uma faixa por programa do PC do amigo, cada uma com liga/desliga e volume
const SOUND_LANES = 6;
const lanes = Array.from({ length: SOUND_LANES }, () => {
  const el = new Audio();
  el.autoplay = true;
  return el;
});
let sounds = []; // [[faixa, nome do programa]]
let soundOn = localStorage.getItem("deixajogar_sound") !== "off";
let volumes = {}; // nome do programa -> { on, volume }, lembrado entre partidas
try {
  volumes = JSON.parse(localStorage.getItem("deixajogar_mixer")) || {};
} catch (_) {}
const volumeOf = (name) => volumes[name] ?? { on: true, volume: 1 };

function updateSound() {
  const names = new Map(sounds);
  let blocked = false;
  lanes.forEach((el, i) => {
    const v = names.has(i) ? volumeOf(names.get(i)) : { on: false, volume: 0 };
    el.muted = !soundOn || !v.on;
    el.volume = v.volume;
    if (el.srcObject && el.paused) {
      el.play().catch((err) => {
        // O navegador só libera som depois de um toque na página
        if (err.name === "NotAllowedError" && !blocked) {
          blocked = true;
          soundBtn.textContent = "Ativar som";
        }
      });
    }
  });
  soundBtn.textContent = soundOn ? "Som" : "Som desligado";
}

function saveMixer() {
  localStorage.setItem("deixajogar_sound", soundOn ? "on" : "off");
  localStorage.setItem("deixajogar_mixer", JSON.stringify(volumes));
  updateSound();
}

function renderMixer() {
  soundAll.checked = soundOn;
  mixerList.classList.toggle("off", !soundOn);
  mixerList.innerHTML = sounds.length ? "" : `<p class="note">Seu amigo não está enviando nenhum som.</p>`;
  for (const [, name] of sounds) {
    const row = document.createElement("div");
    row.className = "mix";
    const v = volumeOf(name);
    row.innerHTML = `
      <label class="sound switch"><span></span><input type="checkbox" ${v.on ? "checked" : ""} /><i></i></label>
      <input type="range" min="0" max="1" step="0.05" value="${v.volume}" />`;
    row.querySelector("span").textContent = name;
    const [toggle, range] = row.querySelectorAll("input");
    range.setAttribute("aria-label", `Volume de ${name}`);
    const change = () => {
      volumes[name] = { on: toggle.checked, volume: Number(range.value) };
      saveMixer();
    };
    toggle.addEventListener("change", change);
    range.addEventListener("input", change);
    mixerList.appendChild(row);
  }
}

soundAll.addEventListener("change", () => {
  soundOn = soundAll.checked;
  saveMixer();
  renderMixer();
});
soundBtn.addEventListener("click", () => {
  mixer.hidden = !mixer.hidden;
  soundBtn.setAttribute("aria-expanded", !mixer.hidden);
  if (!mixer.hidden) renderMixer();
  updateSound();
});
document.addEventListener("pointerup", (e) => {
  if (lanes.some((el) => el.srcObject && el.paused)) updateSound();
  if (!mixer.hidden && !mixer.contains(e.target) && e.target !== soundBtn) mixer.hidden = true;
});

function setPaused(value) {
  paused = value;
  if (paused) {
    releaseVirtualPad();
    showOverlay("Pausa rapidinha", "Seu amigo escondeu a tela. O jogo volta sozinho.");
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
  offerId = onAnswer = null;
  if (pc) {
    pc.ontrack = null;
    pc.onconnectionstatechange = null;
    pc.close();
  }
  pc = dc = null;
}

function endSession(title, body) {
  sessionEnded = true;
  teardown();
  sessionStorage.removeItem("deixajogar_seat");
  setRtcBadge("closed");
  showOverlay(title, body, { hideSpinner: true });
}

/** Queda involuntária: tenta voltar sozinho enquanto a vaga está guardada. */
function connectionLost(detail) {
  if (sessionEnded || reconnectTimer) return;
  teardown();
  setRtcBadge("disconnected");
  reconnectSince ??= Date.now();

  if (Date.now() - reconnectSince > RECONNECT_WINDOW_MS) {
    showOverlay(
      everConnected ? "A conexão caiu" : "Não consegui ligar os dois PCs",
      everConnected
        ? "Confira sua internet e tente de novo."
        : "Uma das internets está bloqueando a ligação direta. Tente outra rede: o Wi-Fi no lugar do 4G, ou o contrário.",
      { hideSpinner: true, showRetry: true, detail }
    );
    return;
  }
  showOverlay(everConnected ? "Reconectando..." : "Conectando...", "", { showRetry: everConnected, detail });
  reconnectTimer = setTimeout(startWebRTC, Math.min(500 * 2 ** reconnectTries++, 4000));
}

function retryNow() {
  if (sessionEnded) return;
  reconnectSince = null;
  reconnectTries = 0;
  showOverlay("Reconectando...", "");
  startWebRTC();
}

function checkFrames(decoded) {
  const now = performance.now();
  const quiet = now - lastFrameAt;
  if (decoded > framesDecoded) {
    framesDecoded = decoded;
    lastFrameAt = now;
    recoveries = 0;
    stalled = false;
    if (!needsTap && !paused) hideOverlay();
    return;
  }
  if (paused || document.hidden) return;
  if (capture.minimized) {
    showOverlay("O jogo está minimizado", "Assim que seu amigo abrir de novo, a imagem volta.");
    return;
  }
  // Uma janela parada não gera quadros: silêncio só é defeito se a captura caiu ou é das que não param
  if (!capture.down && !capture.steady && framesDecoded > 0) return;
  // O último quadro continua na tela enquanto tenta; refazer só ajuda se a captura está de pé
  if (!capture.down && quiet > FRAME_RETRY_MS && recoveries < 3) {
    recoveries += 1;
    console.warn(`Imagem parada há ${Math.round(quiet)} ms: refazendo a conexão.`);
    startWebRTC();
    return;
  }
  if (!stalled && quiet > FRAME_LIMIT_MS) {
    stalled = true;
    showOverlay("A imagem parou", "O PC do seu amigo está tentando recuperar a tela. Volta sozinho.", { showRetry: true });
  }
}

/** Conta ao outro PC como a imagem está chegando, para ele ajustar a qualidade à internet. */
let lastReport = null;
function reportNetwork(inbound) {
  const prev = lastReport?.id === inbound.id ? lastReport : null;
  lastReport = inbound;
  if (!prev || document.hidden || reportChannel?.readyState !== "open") return;
  const since = (k) => Math.max(0, (inbound[k] || 0) - (prev[k] || 0));
  reportChannel.send(
    JSON.stringify({ received: since("packetsReceived"), lost: since("packetsLost"), decoded: since("framesDecoded") })
  );
}

/** Espera os endereços deste PC. Param de chegar por um instante: segue, sem esperar o aviso final. */
function gathered(peer) {
  return new Promise((resolve) => {
    let quiet = null;
    setTimeout(resolve, 2000);
    peer.onicecandidate = ({ candidate }) => {
      clearTimeout(quiet);
      if (!candidate) resolve();
      // O endereço público vem de um servidor de fora e demora mais que os locais
      else quiet = setTimeout(resolve, candidate.type === "srflx" ? 120 : link.servers.stun.length ? 700 : 120);
    };
  });
}

/** Sem pedir, o navegador junta os dois lados do som em um só. */
function stereo(offer) {
  const opus = /a=rtpmap:(\d+) opus\/48000/i.exec(offer.sdp)?.[1];
  const sdp = offer.sdp.replaceAll(new RegExp(`(a=fmtp:${opus} [^\\r\\n]*)`, "g"), "$1;stereo=1;sprop-stereo=1;maxaveragebitrate=510000");
  return { type: offer.type, sdp };
}

async function startWebRTC() {
  teardown();
  framesDecoded = 0;
  latency = previousStats = null;
  stalled = false;

  const peer = (pc = new RTCPeerConnection({ iceServers: link.servers.stun.map((urls) => ({ urls })) }));
  peer.addTransceiver("video", { direction: "recvonly" });
  // Uma faixa por programa. Só recebe: não pede microfone
  const audio = lanes.map(() => peer.addTransceiver("audio", { direction: "recvonly" }));

  dc = peer.createDataChannel("gamepad", { ordered: false, maxRetransmits: 0 });
  dc.onopen = () => {
    lastSentJson = "";
  };
  reportChannel = peer.createDataChannel("report");
  RemoteKeyboard.attach(
    {
      reliable: peer.createDataChannel("input"),
      fast: peer.createDataChannel("mouse", { ordered: false, maxRetransmits: 0 }),
    },
    () => link.send({ type: "ask_input", token: seat.token })
  );
  dc.onmessage = (event) => {
    try {
      const { rumble } = JSON.parse(event.data);
      if (rumble) playRumble(rumble[0], rumble[1]);
    } catch (_) {}
  };

  peer.ontrack = (event) => {
    if (event.track.kind === "video") {
      const incoming = event.streams[0] || new MediaStream([event.track]);
      // Na recuperação, o último quadro fica na tela até o primeiro da conexão nova
      if (remoteVideo.srcObject && recoveries > 0) event.track.addEventListener("unmute", () => (remoteVideo.srcObject = incoming), { once: true });
      else remoteVideo.srcObject = incoming;
      // Mesmo pedido da extensão playout-delay, para navegadores que não a usam
      if ("jitterBufferTarget" in event.receiver) event.receiver.jitterBufferTarget = 0;
      else if ("playoutDelayHint" in event.receiver) event.receiver.playoutDelayHint = 0;
      tryPlayVideo();
    } else {
      // Elementos separados: junto do vídeo, o navegador atrasaria a imagem para sincronizar
      const lane = audio.indexOf(event.transceiver);
      // Folga pequena contra estalos: a rede nunca entrega no ritmo perfeito
      if ("jitterBufferTarget" in event.receiver) event.receiver.jitterBufferTarget = 40;
      lanes[lane].srcObject = new MediaStream([event.track]);
      updateSound();
    }
  };

  peer.onconnectionstatechange = () => {
    setRtcBadge(peer.connectionState);
    clearTimeout(disconnectedTimer);
    if (peer.connectionState === "connected") {
      clearTimeout(iceWatchdog);
      everConnected = true;
      reconnectSince = null;
      reconnectTries = 0;
      lastFrameAt = performance.now();
      if (framesDecoded === 0 && !needsTap && !paused && recoveries === 0) showOverlay("Quase lá...", "");
      clearInterval(statsTimer);
      statsTimer = setInterval(collectStats, 1000);
    } else if (peer.connectionState === "failed") {
      connectionLost("Ligação direta recusada");
    } else if (peer.connectionState === "disconnected") {
      disconnectedTimer = setTimeout(() => connectionLost("Sem resposta"), DISCONNECTED_LIMIT_MS);
    }
  };
  iceWatchdog = setTimeout(() => connectionLost("Tempo esgotado"), CONNECT_LIMIT_MS);

  try {
    const ready = gathered(peer);
    await peer.setLocalDescription(stereo(await peer.createOffer()));
    await ready;
  } catch (err) {
    console.warn("Erro ao preparar a conexão:", err);
    if (pc === peer) connectionLost(String(err));
    return;
  }
  if (pc !== peer) return;

  const offer = (offerId = randomId());
  onAnswer = async (sdp) => {
    onAnswer = null;
    clearInterval(offerTimer);
    await peer.setRemoteDescription({ type: "answer", sdp });
  };
  const sendOffer = () => link.send({ type: "offer", token: seat.token, offer, sdp: peer.localDescription.sdp });
  sendOffer();
  // Repete se o recado se perder; o outro lado reconhece a repetição
  offerTimer = setInterval(sendOffer, 2500);
}

function onRoomMessage(msg) {
  // Resposta a um convite antigo, de uma conexão que já foi refeita
  if (sessionEnded || (msg.offer && msg.offer !== offerId)) return;
  if (msg.type === "answer") {
    onAnswer?.(msg.sdp).catch((err) => connectionLost(String(err)));
  } else if (msg.type === "encoder_info") {
    encoderText.textContent = msg.encoder;
  } else if (msg.type === "input") {
    RemoteKeyboard.setAllowed(msg.on);
  } else if (msg.type === "capture") {
    capture = msg;
  } else if (msg.type === "sounds") {
    sounds = msg.list;
    updateSound();
    if (!mixer.hidden) renderMixer();
  } else if (msg.type === "seat") {
    controllerNumber = msg.controller;
  } else if (msg.type === "paused") {
    setPaused(msg.paused);
  } else if (msg.type === "retry") {
    retryNow();
  } else if (msg.type === "session_ended") {
    endSession("Fim de jogo", msg.reason || "A partida terminou.");
  } else if (msg.type === "replaced") {
    endSession("Aberto em outra janela", "A partida continua na janela mais nova.");
  } else if (msg.type === "error") {
    teardown();
    showOverlay("O PC do seu amigo está se preparando", "Assim que o vídeo dele ficar pronto, você entra.", {
      showRetry: true,
      detail: msg.message,
    });
    // Continua batendo na porta: isso também segura a vaga enquanto o vídeo é preparado
    reconnectTimer = setTimeout(startWebRTC, 5000);
  }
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
    if (inbound) reportNetwork(inbound);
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

// Sair de propósito libera a vaga na hora, sem esperar o prazo de reconexão
for (const btn of [leaveBtn, backLobbyBtn]) {
  btn.addEventListener("click", (e) => {
    e.preventDefault();
    if (!sessionEnded && seat) link?.send({ type: "leave", token: seat.token });
    sessionEnded = true;
    sessionStorage.removeItem("deixajogar_seat");
    setTimeout(() => location.assign("index.html"), 200);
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
  if (!sessionEnded && !pc) retryNow();
});
window.addEventListener("online", () => {
  if (!sessionEnded && !pc) retryNow();
});

setInterval(sendInput, INPUT_POLL_MS);
// Mantém o app deste PC ciente de que a tela de jogo está aberta. Sem isto ele se achava abandonado
// e fechava no meio da partida.
function stayPresent() {
  const ws = new WebSocket(`ws://${location.host}/ws/app`);
  ws.onclose = () => setTimeout(stayPresent, 1500);
}
if (["127.0.0.1", "localhost"].includes(location.hostname)) stayPresent();

if (!seat) {
  location.replace("index.html");
} else {
  showOverlay("Conectando...", "");
  link = new RoomLink(seat.code, seat.guest, onRoomMessage);
  link
    .open()
    .then(() => {
      // O primeiro convite só sai com algum servidor de recados pronto
      let started = false;
      const begin = () => {
        if (!started) {
          started = true;
          startWebRTC();
        }
      };
      link.onready = begin;
      if (link.online) begin();
    })
    .catch(() => endSession("Sem conexão", "Confira sua internet e entre de novo com o código."));
}
