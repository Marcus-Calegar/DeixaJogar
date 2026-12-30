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

function showWaiting(gameName) {
  modalSpinner.style.display = "block";
  openPlayBtn.style.display = "none";
  closeModalBtn.textContent = "Cancelar pedido";
  modalTitle.textContent = "Aguardando aprovação...";
  modalBody.textContent = `Pedido enviado para "${gameName}". Assim que o anfitrião aceitar, você entra automaticamente.`;
  waitModal.classList.remove("hidden");
}

function showResult(title, body) {
  setPendingRequest(null);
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
    setTimeout(() => {
      location.href = "/play.html";
    }, 450);
  } else if (data.status === "rejected") {
    showResult("Pedido recusado", data.reason || "O anfitrião não pode jogar agora.");
  } else if (data.status === "expired") {
    showResult("Pedido expirado", "O anfitrião não respondeu a tempo. Você pode pedir de novo.");
  } else if (data.status === "ended") {
    showResult("Sessão encerrada", "Esta partida já terminou. Você pode pedir de novo.");
  }
}

function setHostStatus(status, activeGame) {
  hostStatusBadge.className = "badge " + (status === "busy" ? "busy" : "ok");
  hostStatusBadge.innerHTML =
    status === "busy"
      ? `<span class="dot"></span> Em sessão${activeGame ? ` (${escapeHtml(activeGame)})` : ""}`
      : `<span class="dot"></span> Disponível`;
}

function setVigemStatus(ready) {
  vigemBadge.className = "badge " + (ready ? "ok" : "busy");
  vigemBadge.innerHTML = ready
    ? `<span class="dot"></span> Controle 2 pronto`
    : `<span class="dot"></span> Controle 2 (telemetria)`;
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
  for (const game of filtered) {
    const card = document.createElement("div");
    card.className = "game-card" + (game.id === "current_screen" ? " featured" : "");
    const sourceLabel =
      game.source === "screen" ? "Co-op Imediato" : game.source === "steam" ? "Steam" : "Personalizado";
    card.innerHTML = `
      <div>
        <div class="game-source">${escapeHtml(sourceLabel)}</div>
        <div class="game-title">${escapeHtml(game.name)}</div>
      </div>
      <button class="btn" data-game-id="${escapeHtml(game.id)}">Solicitar</button>
    `;
    card.querySelector("button").addEventListener("click", () => requestToPlay(game.id, game.name));
    gamesGrid.appendChild(card);
  }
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
        setHostStatus(msg.status, msg.active_game);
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
    setHostStatus(me.status, me.active_game);
    setVigemStatus(me.vigem_ready);
    if (me.is_host) {
      hostLink.style.display = "inline-flex";
    }
    if (me.tailscale_user && me.name) {
      guestNameInput.value = me.name;
      identityHint.textContent = `Identificado automaticamente via Tailscale (${me.name}).`;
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
  requestToPlay("current_screen", "Tela Atual (Co-op / Controle 2)");
});
searchInput.addEventListener("input", renderGames);
closeModalBtn.addEventListener("click", () => {
  waitModal.classList.add("hidden");
  if (pendingRequest) {
    requestAction(pendingRequest, "cancel").catch(() => {});
    setPendingRequest(null);
  }
});

init();
