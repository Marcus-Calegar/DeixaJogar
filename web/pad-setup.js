// Assistente "aperte A, aperte B..." para controles que o navegador não reconhece, e para quem
// quer trocar os botões de lugar. Fica salvo neste navegador, por modelo de controle.
(() => {
  const dialog = document.getElementById("padSetup");
  const openBtn = document.getElementById("padSetupBtn");
  const title = document.getElementById("padSetupTitle");
  const text = document.getElementById("padSetupText");
  const progress = document.getElementById("padSetupProgress");
  const hint = document.getElementById("padHint");
  const idleHint = hint.textContent;

  const STEPS = [
    ["Aperte A", "O botão de baixo (X no PlayStation).", 0],
    ["Aperte B", "O botão da direita (bola no PlayStation).", 1],
    ["Aperte X", "O botão da esquerda (quadrado no PlayStation).", 2],
    ["Aperte Y", "O botão de cima (triângulo no PlayStation).", 3],
    ["Aperte LB", "O botão de ombro esquerdo.", 4],
    ["Aperte RB", "O botão de ombro direito.", 5],
    ["Aperte LT até o fim", "O gatilho esquerdo.", "lt"],
    ["Aperte RT até o fim", "O gatilho direito.", "rt"],
    ["Aperte Select", "Também chamado de Back ou Share.", 6],
    ["Aperte Start", "Também chamado de Options.", 7],
    ["Direcional para cima", "As setas do controle.", 10],
    ["Direcional para baixo", "", 11],
    ["Direcional para a esquerda", "", 12],
    ["Direcional para a direita", "", 13],
    ["Analógico esquerdo para a direita", "Empurre até o fim.", "lx"],
    ["Analógico esquerdo para baixo", "Empurre até o fim.", "ly"],
    ["Analógico direito para a direita", "Empurre até o fim.", "rx"],
    ["Analógico direito para baixo", "Empurre até o fim.", "ry"],
    ["Afunde o analógico esquerdo", "Aperte como um botão.", 8],
    ["Afunde o analógico direito", "Aperte como um botão.", 9],
  ];

  let timer = null;
  let step = 0;
  let rest = null;
  let waitingRelease = false;
  let mapping = null;

  const snapshot = (gp) => ({ buttons: gp.buttons.map((b) => b.pressed), axes: [...gp.axes] });

  function show() {
    const [name, detail] = STEPS[step];
    title.textContent = name;
    text.textContent = detail || "Seu controle não tem? Pule.";
    progress.max = STEPS.length;
    progress.value = step;
  }

  function record(src) {
    const target = STEPS[step][2];
    if (typeof target === "number") {
      if (src) mapping.buttons[target] = src;
    } else {
      mapping[target] = src;
    }
    step += 1;
    if (step === STEPS.length) {
      const gp = PadInput.find();
      if (gp) PadInput.save(gp, mapping);
      stop();
      refresh();
      return;
    }
    show();
  }

  function tick() {
    const gp = PadInput.find();
    if (!gp) return stop();
    const src = PadInput.detect(gp, rest);
    if (waitingRelease) {
      waitingRelease = !!src;
    } else if (src) {
      waitingRelease = true;
      record(src);
    }
  }

  function start() {
    const gp = PadInput.find();
    if (!gp) return;
    step = 0;
    mapping = { buttons: {} };
    rest = snapshot(gp);
    waitingRelease = false;
    show();
    dialog.showModal();
    clearInterval(timer);
    timer = setInterval(tick, 16);
  }

  function stop() {
    clearInterval(timer);
    timer = null;
    if (dialog.open) dialog.close();
  }

  function refresh() {
    const gp = PadInput.find();
    openBtn.style.display = gp ? "" : "none";
    hint.classList.toggle("on", !!gp);
    if (!gp) hint.textContent = idleHint;
    else if (PadInput.needsSetup(gp)) hint.textContent = "Controle novo por aqui: configure os botões em um minuto.";
    else hint.textContent = "Controle reconhecido! Você está no Pong da TV, use o analógico.";
  }

  openBtn.addEventListener("click", start);
  document.getElementById("padSetupSkip").addEventListener("click", () => record(null));
  document.getElementById("padSetupCancel").addEventListener("click", stop);
  document.getElementById("padSetupReset").addEventListener("click", () => {
    const gp = PadInput.find();
    if (gp) PadInput.save(gp, null);
    stop();
    refresh();
  });
  dialog.addEventListener("close", stop);
  setInterval(refresh, 1000);
  refresh();
})();
