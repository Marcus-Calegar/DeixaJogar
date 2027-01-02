// Teclado e mouse deste PC controlando o do amigo, quando ele libera.
window.RemoteKeyboard = (() => {
  const video = document.getElementById("remoteVideo");
  const button = document.getElementById("keyboardBtn");
  const hint = document.getElementById("keyboardHint");

  let allowed = false;
  let active = false;
  let asked = false;
  let cursorVisible = true;
  let reliable = null; // teclas, cliques e roda: chega tudo, em ordem
  let fast = null; // movimento: o mais novo basta
  let ask = () => {};
  let seq = 0;
  let total = { tx: 0, ty: 0 };
  let last = { x: 0.5, y: 0.5 };

  const locked = () => document.pointerLockElement === video;
  const at = () => (locked() ? total : last);
  const send = (channel, msg) => {
    if (active && channel?.readyState === "open") channel.send(JSON.stringify(msg));
  };

  function render() {
    button.textContent = active ? "Soltar teclado" : asked && !allowed ? "Pedido enviado" : "Teclado e mouse";
    button.setAttribute("aria-pressed", active);
    document.body.classList.toggle("typing", active);
    hint.hidden = !active;
  }

  function setActive(on) {
    if (active === on) return;
    if (!on) {
      send(reliable, { t: "clear" });
      if (locked()) document.exitPointerLock();
    }
    active = on;
    // Em tela cheia, até Esc, Alt+Tab e a tecla Windows vão para o outro PC
    if (on) navigator.keyboard?.lock?.().catch(() => {});
    else navigator.keyboard?.unlock?.();
    render();
  }

  button.addEventListener("click", () => {
    button.blur(); // senão o próximo Espaço clicaria nele
    if (allowed) return setActive(!active);
    asked = true;
    ask();
    render();
  });

  // ---- Teclado
  const pressed = new Set();
  function onKey(e) {
    if (!active) return;
    e.preventDefault();
    e.stopImmediatePropagation();
    const down = e.type === "keydown";
    if (down && e.ctrlKey && e.altKey && e.code === "KeyQ") return setActive(false);
    // Tecla que já estava apertada antes de assumir o controle não é para o outro PC
    if (!down && !pressed.delete(e.code)) return;
    if (down) pressed.add(e.code);
    send(reliable, { t: "key", code: e.code, down });
  }
  addEventListener("keydown", onKey, true);
  addEventListener("keyup", onKey, true);
  function clear() {
    pressed.clear();
    send(reliable, { t: "clear" });
  }
  addEventListener("blur", clear);
  document.addEventListener("visibilitychange", () => document.hidden && clear());

  // ---- Mouse
  /** Ponto na imagem, descontando as faixas pretas. */
  function track(e) {
    const box = video.getBoundingClientRect();
    const scale = Math.min(box.width / video.videoWidth, box.height / video.videoHeight) || 1;
    const w = video.videoWidth * scale;
    const h = video.videoHeight * scale;
    const unit = (v) => Number(Math.max(0, Math.min(1, v)).toFixed(5));
    last = {
      x: unit((e.clientX - box.left - (box.width - w) / 2) / w),
      y: unit((e.clientY - box.top - (box.height - h) / 2) / h),
    };
  }

  function onMove(e) {
    if (!active || e.pointerType === "touch") return;
    if (locked()) total = { tx: total.tx + e.movementX, ty: total.ty + e.movementY };
    else track(e);
    seq = (seq + 1) >>> 0;
    send(fast, { t: "move", seq, at: at() });
  }
  // O evento "raw" chega na hora; o comum espera o próximo quadro da tela
  video.addEventListener("onpointerrawupdate" in window ? "pointerrawupdate" : "pointermove", onMove);

  function onButton(e) {
    if (!active || e.pointerType === "touch" || e.button > 4) return;
    e.preventDefault();
    const down = e.type === "mousedown";
    // O jogo prendeu o mouse dele: prende este também, para a câmera girar sem parar na borda
    if (down && !cursorVisible && !locked()) {
      Promise.resolve(video.requestPointerLock({ unadjustedMovement: true })).catch(() => video.requestPointerLock());
    }
    if (!locked()) track(e);
    send(reliable, { t: "button", button: e.button, down, at: at() });
  }
  // Com vários botões, `pointerdown` só dispara no primeiro; `mousedown` dispara em todos
  video.addEventListener("mousedown", onButton);
  addEventListener("mouseup", (e) => (e.target === video || locked()) && onButton(e));
  video.addEventListener("contextmenu", (e) => active && e.preventDefault());
  video.addEventListener(
    "wheel",
    (e) => {
      if (!active) return;
      e.preventDefault();
      const unit = [1, 40, 800][e.deltaMode];
      send(reliable, { t: "wheel", x: e.deltaX * unit, y: e.deltaY * unit });
    },
    { passive: false }
  );
  document.addEventListener("pointerlockchange", render);

  render();
  return {
    /** Canais da conexão atual; `onAsk` leva o pedido ao dono do PC. */
    attach(channels, onAsk) {
      ({ reliable, fast } = channels);
      ask = onAsk;
      total = { tx: 0, ty: 0 };
      reliable.addEventListener("message", ({ data }) => {
        const { cursor } = JSON.parse(data);
        if (typeof cursor !== "boolean") return;
        cursorVisible = cursor;
        if (cursor && locked()) document.exitPointerLock();
      });
    },
    setAllowed(on) {
      // Quem acabou de ganhar o que pediu já pode usar
      const start = on && !allowed && asked;
      allowed = on;
      if (!on) {
        asked = false;
        setActive(false);
      } else if (start) {
        setActive(true);
      }
      render();
    },
  };
})();
