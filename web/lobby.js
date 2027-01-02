const hostStatusBadge = document.getElementById("hostStatusBadge");
const vigemBadge = document.getElementById("vigemBadge");
const hostLink = document.getElementById("hostLink");
const guestNameInput = document.getElementById("guestNameInput");
const identityHint = document.getElementById("identityHint");
const quickPlayBtn = document.getElementById("quickPlayBtn");
const searchInput = document.getElementById("searchInput");
const gamesGrid = document.getElementById("gamesGrid");

const waitModal = document.getElementById("waitModal");
const modalSpinner = document.getElementById("modalSpinner");
const modalTitle = document.getElementById("modalTitle");
const modalBody = document.getElementById("modalBody");
const openPlayBtn = document.getElementById("openPlayBtn");
const closeModalBtn = document.getElementById("closeModalBtn");

let allGames = [];
// Pedido em aberto: { id, secret, gameName }. O segredo só existe nesta aba.
let pendingRequest = null;
let pollTimer = null;

function setPendingRequest(req) {
  pendingRequest = req;
  clearInterval(pollTimer);
  if (req) {
    sessionStorage.setItem("deixajogar_request", JSON.stringify(req));
    // O WebSocket avisa na hora; a consulta periódica cobre quedas (ex.: tela do celular apagada)
    pollTimer = setInterval(checkPendingRequest, 4000);
  } else {
    sessionStorage.removeItem("deixajogar_request");
  }
}

function requestAction(req, action) {
  return fetch(`/api/requests/${encodeURIComponent(req.id)}/${action}`, {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ secret: req.secret }),
  });
}

function setMode(mode) {
  document.body.dataset.mode = mode; // a cena lê isto se terminar de carregar depois
  window.stage3d?.setMode(mode);
}

function showWaiting(gameName) {
  setMode("waiting");
  modalSpinner.style.display = "";
  openPlayBtn.style.display = "none";
  closeModalBtn.textContent = "Cancelar pedido";
  modalTitle.textContent = "Aguardando aprovação...";
  modalBody.textContent = `Pedido enviado para "${gameName}". Assim que o anfitrião aceitar, você entra automaticamente.`;
  waitModal.classList.remove("hidden", "leaving");
}

function showResult(title, body) {
  setPendingRequest(null);
  setMode("idle");
  modalSpinner.style.display = "none";
  closeModalBtn.textContent = "Fechar";
  modalTitle.textContent = title;
  modalBody.textContent = body;
}

async function checkPendingRequest() {
  const req = pendingRequest;
  if (!req) return;
  let data;
  try {
    const res = await requestAction(req, "status");
    data = res.status === 404 ? { status: "expired" } : await res.json();
  } catch (_) {
    return; // sem rede agora: a próxima consulta resolve
  }
  if (pendingRequest !== req) return;

  if (data.status === "approved") {
    // A autorização veio em um cookie HttpOnly nesta mesma resposta
    showResult("Pedido aprovado!", `Abrindo "${req.gameName}"...`);
    openPlayBtn.href = "/play.html";
    openPlayBtn.style.display = "inline-flex";
    setMode("launch"); // a câmera mergulha na TV
    waitModal.classList.add("leaving");
    setTimeout(() => {
      location.href = "/play.html";
    }, 750);
  } else if (data.status === "rejected") {
    showResult("Pedido recusado", data.reason || "O anfitrião não pode jogar agora.");
  } else if (data.status === "expired") {
    showResult("Pedido expirado", "O anfitrião não respondeu a tempo. Você pode pedir de novo.");
  } else if (data.status === "ended") {
    showResult("Sessão encerrada", "Esta partida já terminou. Você pode pedir de novo.");
  }
}

function setHostStatus(msg) {
  const game = msg.active_game ? ` em ${msg.active_game}` : "";
  const people = msg.players === 1 ? "1 pessoa" : `${msg.players} pessoas`;
  const label = {
    available: "Disponível",
    playing: `${people} jogando, tem vaga`,
    busy: `Sala cheia${game}`,
  }[msg.status];
  hostStatusBadge.className = "badge " + (msg.status === "busy" ? "busy" : "ok");
  hostStatusBadge.innerHTML = `<span class="dot"></span> ${escapeHtml(label || "Disponível")}`;
}

function setVigemStatus(ready) {
  vigemBadge.className = "badge " + (ready ? "ok" : "busy");
  vigemBadge.innerHTML = ready
    ? `<span class="dot"></span> Controle 2 pronto`
    : `<span class="dot"></span> Controle 2 sem driver`;
}

function escapeHtml(str) {
  const div = document.createElement("div");
  div.textContent = str;
  return div.innerHTML;
}

function renderGames() {
  const q = searchInput.value.trim().toLowerCase();
  const filtered = allGames.filter((g) => g.name.toLowerCase().includes(q));

  if (filtered.length === 0) {
    gamesGrid.innerHTML = `<p class="muted">Nenhum jogo encontrado para "${escapeHtml(q)}".</p>`;
    return;
  }

  gamesGrid.innerHTML = "";
  filtered.forEach((game, i) => gamesGrid.appendChild(createGameCard(game, i)));
}

function createGameCard(game, index) {
  const isScreen = game.id === "current_screen";
  const card = document.createElement("article");
  card.className = `game-card tone-${hash(game.id) % 5}${isScreen ? " featured" : ""}`;
  card.style.setProperty("--i", Math.min(index, 14));
  const label = isScreen ? "Agora na tela" : game.source === "steam" ? "Steam" : "Do anfitrião";
  const title = isScreen ? "O que já está aberto" : game.name;
  card.innerHTML = `
    <div class="cover">
      <div class="shape" aria-hidden="true"></div>
      <h3>${escapeHtml(title)}</h3>
    </div>
    <div class="card-foot">
      <span>${escapeHtml(label)}</span>
      <button class="btn btn-sm" data-game-id="${escapeHtml(game.id)}" aria-label="Pedir para jogar ${escapeHtml(title)}">Pedir</button>
    </div>
  `;
  addSteamCover(card, game);
  addTilt(card);
  card.querySelector("button").addEventListener("click", () => requestToPlay(game.id, game.name));
  return card;
}

function hash(text) {
  let h = 0;
  for (const c of text) h = (h * 31 + c.charCodeAt(0)) >>> 0;
  return h;
}

// Capa oficial da loja; se não existir ou não houver internet, fica a capa desenhada em CSS
function addSteamCover(card, game) {
  const appId = /^steam_(\d+)$/.exec(game.id)?.[1];
  if (!appId) return;
  const img = new Image();
  img.alt = "";
  img.loading = "lazy";
  img.referrerPolicy = "no-referrer";
  img.onload = () => card.classList.add("has-cover");
  img.onerror = () => img.remove();
  img.src = `https://shared.cloudflare.steamstatic.com/store_item_assets/steam/apps/${appId}/library_600x900.jpg`;
  card.querySelector(".cover").prepend(img);
}

function addTilt(card) {
  if (!matchMedia("(hover: hover) and (prefers-reduced-motion: no-preference)").matches) return;
  card.addEventListener("pointermove", (e) => {
    const box = card.getBoundingClientRect();
    const x = (e.clientX - box.left) / box.width;
    const y = (e.clientY - box.top) / box.height;
    card.style.setProperty("--ry", `${(x - 0.5) * 26}deg`);
    card.style.setProperty("--rx", `${(0.5 - y) * 20}deg`);
    card.style.setProperty("--gx", `${x * 100}%`);
    card.style.setProperty("--gy", `${y * 100}%`);
  });
  card.addEventListener("pointerleave", () => {
    for (const p of ["--rx", "--ry"]) card.style.removeProperty(p);
  });
}

async function requestToPlay(gameId, gameName) {
  const name = guestNameInput.value.trim();
  if (!name) {
    guestNameInput.focus();
    alert("Digite seu nome antes de pedir para jogar.");
    return;
  }
  localStorage.setItem("deixajogar_guest_name", name);

  try {
    const res = await fetch("/api/requests", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ guest_name: name, game_id: gameId }),
    });
    const data = await res.json();
    if (!res.ok) {
      alert(data.error || "Não foi possível enviar o pedido.");
      return;
    }
    setPendingRequest({ id: data.request.id, secret: data.secret, gameName });
    showWaiting(gameName);
  } catch (err) {
    alert("Erro de conexão com o anfitrião.");
  }
}

function connectLobbyWs() {
  const proto = location.protocol === "https:" ? "wss:" : "ws:";
  const ws = new WebSocket(`${proto}//${location.host}/ws/lobby`);

  ws.onmessage = (ev) => {
    try {
      const msg = JSON.parse(ev.data);
      if (msg.type === "status_changed") {
        setHostStatus(msg);
        setVigemStatus(msg.vigem_ready);
      } else if (msg.type === "request_updated" && msg.request_id === pendingRequest?.id) {
        checkPendingRequest();
      }
    } catch (_) {}
  };

  ws.onopen = checkPendingRequest;

  ws.onclose = () => {
    setTimeout(connectLobbyWs, 2500);
  };
}

async function init() {
  try {
    const meRes = await fetch("/api/me");
    const me = await meRes.json();
    setVigemStatus(me.vigem_ready);
    if (me.is_host) {
      hostLink.style.display = "inline-flex";
    }
    if (me.tailscale_user && me.name) {
      guestNameInput.value = me.name;
      identityHint.textContent = "Reconhecemos você pelo Tailscale. Pode trocar o nome se quiser.";
    } else {
      const saved = localStorage.getItem("deixajogar_guest_name");
      if (saved) guestNameInput.value = saved;
    }
  } catch (_) {}

  try {
    const gamesRes = await fetch("/api/games");
    allGames = await gamesRes.json();
    renderGames();
  } catch (_) {
    gamesGrid.innerHTML = `<p class="muted">Erro ao carregar jogos.</p>`;
  }

  try {
    const saved = JSON.parse(sessionStorage.getItem("deixajogar_request"));
    if (saved?.id && saved.secret) {
      setPendingRequest(saved);
      showWaiting(saved.gameName);
    }
  } catch (_) {}

  connectLobbyWs();
}

quickPlayBtn.addEventListener("click", () => {
  requestToPlay("current_screen", "Tela atual");
});
searchInput.addEventListener("input", () => {
  gamesGrid.classList.add("settled"); // a entrada animada é só na primeira vez
  renderGames();
});
closeModalBtn.addEventListener("click", () => {
  setMode("idle");
  waitModal.classList.add("hidden");
  if (pendingRequest) {
    requestAction(pendingRequest, "cancel").catch(() => {});
    setPendingRequest(null);
  }
});

init();
