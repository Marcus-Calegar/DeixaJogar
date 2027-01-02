// Leitura de qualquer controle no formato dos pacotes do jogo. Usada pelo player, pela cena 3D e
// pelo assistente de configuração. Os bits são os de src/gamepad.rs.
window.PadInput = (() => {
  const KEY = "deixajogar_pads";
  const NEUTRAL = { buttons: 0, lt: 0, rt: 0, lx: 0, ly: 0, rx: 0, ry: 0 };
  // Posição no layout padrão do navegador -> bit
  const STANDARD = [0, 1, 2, 3, 4, 5, null, null, 6, 7, 8, 9, 10, 11, 12, 13, 14];

  let cache = null;
  function load() {
    if (cache) return cache;
    try {
      cache = JSON.parse(localStorage.getItem(KEY)) || {};
    } catch (_) {
      cache = {};
    }
    return cache;
  }
  function save(gp, mapping) {
    const all = load();
    if (mapping) all[gp.id] = mapping;
    else delete all[gp.id];
    localStorage.setItem(KEY, JSON.stringify(all));
  }

  const find = () => Array.from(navigator.getGamepads?.() ?? []).find((p) => p && p.connected) || null;
  const mappingOf = (gp) => load()[gp.id] || null;
  const needsSetup = (gp) => gp.mapping !== "standard" && !mappingOf(gp);

  const clamp = (v, lo, hi) => Math.max(lo, Math.min(hi, v));
  const deadzone = (v) => (!Number.isFinite(v) || Math.abs(v) < 0.04 ? 0 : Number(clamp(v, -1, 1).toFixed(3)));

  /** Valor de uma entrada gravada: botão, eixo (com repouso e sentido) ou direcional em eixo único. */
  function valueOf(gp, src) {
    if (!src) return 0;
    if (src.kind === "button") return gp.buttons[src.index]?.value || (gp.buttons[src.index]?.pressed ? 1 : 0);
    const v = gp.axes[src.index] ?? src.rest;
    if (src.kind === "hat") {
      // 8 direções em volta de um círculo de 16/7; as diagonais ativam as duas vizinhas
      const around = 16 / 7;
      const d = Math.abs(v - src.at) % around;
      return v <= 1.01 && Math.min(d, around - d) < 0.3 ? 1 : 0;
    }
    // Gatilho em eixo repousa na ponta e percorre 2; analógico repousa no meio e percorre 1
    return ((v - src.rest) * src.sign) / (Math.abs(src.rest) > 0.7 ? 2 : 1);
  }

  function read(gp) {
    const out = { ...NEUTRAL };
    const map = mappingOf(gp);
    if (!map) {
      STANDARD.forEach((bit, i) => {
        if (bit !== null && gp.buttons[i]?.pressed) out.buttons |= 1 << bit;
      });
      out.lt = Math.round((gp.buttons[6]?.value ?? 0) * 255);
      out.rt = Math.round((gp.buttons[7]?.value ?? 0) * 255);
      ["lx", "ly", "rx", "ry"].forEach((k, i) => (out[k] = deadzone(gp.axes[i] ?? 0)));
      return out;
    }
    for (const [bit, src] of Object.entries(map.buttons)) {
      if (valueOf(gp, src) > 0.5) out.buttons |= 1 << bit;
    }
    for (const k of ["lt", "rt"]) out[k] = Math.round(clamp(valueOf(gp, map[k]), 0, 1) * 255);
    for (const k of ["lx", "ly", "rx", "ry"]) out[k] = deadzone(valueOf(gp, map[k]));
    return out;
  }

  /** Primeira entrada que saiu do repouso, ou `null`. */
  function detect(gp, rest) {
    for (let i = 0; i < gp.buttons.length; i++) {
      if (gp.buttons[i].pressed && !rest.buttons[i]) return { kind: "button", index: i };
    }
    for (let i = 0; i < gp.axes.length; i++) {
      const v = gp.axes[i];
      // O direcional de muitos controles genéricos repousa fora de -1..1
      if (Math.abs(rest.axes[i]) > 1.05) {
        if (Math.abs(v) <= 1.01) return { kind: "hat", index: i, at: v, rest: rest.axes[i] };
      } else if (Math.abs(v - rest.axes[i]) > 0.6) {
        return { kind: "axis", index: i, sign: Math.sign(v - rest.axes[i]), rest: Math.round(rest.axes[i]) };
      }
    }
    return null;
  }

  return { NEUTRAL, find, read, save, detect, needsSetup, mappingOf };
})();
