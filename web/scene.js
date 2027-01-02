// Cena 3D do lobby e controle 3D do painel do anfitrião.
//
// Regra de ouro: nada daqui roda em /play.html. Durante o jogo a GPU é só do vídeo.
// No painel (que roda no PC do jogo) o desenho só acontece quando o controle muda.
import * as T from "/vendor/three.min.js";

const COLORS = {
  blue: 0x2438e8,
  ink: 0x15183f,
  cream: 0xfff1d6,
  mango: 0xffb71f,
  coral: 0xff5644,
  mint: 0x25d39b,
  sky: 0x5cc8ff,
};
export const NEUTRAL = { buttons: 0, lt: 0, rt: 0, lx: 0, ly: 0, rx: 0, ry: 0 };
const reduced = matchMedia("(prefers-reduced-motion: reduce)").matches;

const plastic = (color, extra = {}) =>
  new T.MeshPhysicalMaterial({ color, roughness: 0.32, clearcoat: 0.7, clearcoatRoughness: 0.25, ...extra });

function mesh(geometry, material, x = 0, y = 0, z = 0) {
  const m = new T.Mesh(geometry, material);
  m.position.set(x, y, z);
  m.castShadow = m.receiveShadow = true;
  return m;
}

/** Letra ou símbolo em relevo visual sobre um botão. */
function label(text, color, size) {
  const c = document.createElement("canvas");
  c.width = c.height = 128;
  const g = c.getContext("2d");
  g.fillStyle = color;
  g.font = "800 92px Unbounded, sans-serif";
  g.textAlign = "center";
  g.textBaseline = "middle";
  g.fillText(text, 64, 70);
  const map = new T.CanvasTexture(c);
  map.colorSpace = T.SRGBColorSpace;
  return new T.Mesh(
    new T.PlaneGeometry(size, size),
    new T.MeshBasicMaterial({ map, transparent: true, depthWrite: false })
  );
}

// ---------------------------------------------------------------- controle

/** Controle no layout Xbox. `apply(packet)` usa os mesmos bits de src/gamepad.rs. */
export function createController(bodyColor = COLORS.mango) {
  const group = new T.Group();
  const ink = plastic(COLORS.ink, { roughness: 0.5, clearcoat: 0.3 });
  const parts = []; // { obj, bit, rest, axis, travel, amount, lit }

  const s = new T.Shape();
  s.moveTo(0, 1.02);
  s.bezierCurveTo(0.7, 1.02, 0.9, 1.2, 1.7, 1.18);
  s.bezierCurveTo(2.6, 1.15, 2.85, 0.6, 3.05, -0.3);
  s.bezierCurveTo(3.25, -1.25, 3.3, -2.15, 2.65, -2.2);
  s.bezierCurveTo(2.05, -2.25, 1.75, -1.1, 1.15, -1.02);
  s.bezierCurveTo(0.7, -0.97, 0.4, -0.98, 0, -0.98);
  s.bezierCurveTo(-0.4, -0.98, -0.7, -0.97, -1.15, -1.02);
  s.bezierCurveTo(-1.75, -1.1, -2.05, -2.25, -2.65, -2.2);
  s.bezierCurveTo(-3.3, -2.15, -3.25, -1.25, -3.05, -0.3);
  s.bezierCurveTo(-2.85, 0.6, -2.6, 1.15, -1.7, 1.18);
  s.bezierCurveTo(-0.9, 1.2, -0.7, 1.02, 0, 1.02);
  const bodyGeometry = new T.ExtrudeGeometry(s, {
    depth: 0.42,
    bevelEnabled: true,
    bevelThickness: 0.32,
    bevelSize: 0.3,
    bevelOffset: -0.12,
    bevelSegments: 10,
    curveSegments: 28,
  });
  bodyGeometry.translate(0, 0, -0.42);
  const body = mesh(bodyGeometry, plastic(bodyColor));
  group.add(body);
  const FACE = 0.32;

  const button = (obj, bit, travel = 0.09) => {
    group.add(obj);
    parts.push({ obj, bit, rest: obj.position.clone(), travel, amount: 0 });
    return obj;
  };

  // A B X Y
  for (const [text, bit, x, y, color] of [
    ["A", 1 << 0, 0, -0.42, COLORS.mint],
    ["B", 1 << 1, 0.42, 0, COLORS.coral],
    ["X", 1 << 2, -0.42, 0, COLORS.sky],
    ["Y", 1 << 3, 0, 0.42, COLORS.cream],
  ]) {
    const holder = new T.Group();
    holder.position.set(1.78 + x, 0.3 + y, FACE);
    const cap = mesh(new T.CylinderGeometry(0.2, 0.22, 0.2, 32), plastic(color, { emissive: color, emissiveIntensity: 0 }));
    cap.rotation.x = Math.PI / 2;
    cap.position.z = 0.08;
    const letter = label(text, "#15183f", 0.26);
    letter.position.z = 0.186;
    holder.add(cap, letter);
    button(holder, bit).userData.glow = cap.material;
  }

  // Direcional: uma cruz que inclina
  const dpad = new T.Group();
  dpad.position.set(-0.86, -0.42, FACE + 0.06);
  dpad.add(
    mesh(new T.RoundedBoxGeometry(0.84, 0.28, 0.2, 4, 0.06), ink),
    mesh(new T.RoundedBoxGeometry(0.28, 0.84, 0.2, 4, 0.06), ink)
  );
  group.add(mesh(new T.CylinderGeometry(0.58, 0.58, 0.06, 40).rotateX(Math.PI / 2), plastic(COLORS.cream), -0.86, -0.42, FACE), dpad);

  // Analógicos
  const makeStick = (x, y, bit) => {
    group.add(mesh(new T.TorusGeometry(0.46, 0.07, 16, 48), plastic(COLORS.cream), x, y, FACE + 0.01));
    const stick = new T.Group();
    stick.position.set(x, y, FACE - 0.08);
    const cap = mesh(new T.CylinderGeometry(0.37, 0.33, 0.13, 40).rotateX(Math.PI / 2), ink, 0, 0, 0.42);
    const grip = mesh(new T.TorusGeometry(0.29, 0.05, 12, 40), plastic(COLORS.coral), 0, 0, 0.48);
    stick.add(mesh(new T.CylinderGeometry(0.15, 0.2, 0.4, 24).rotateX(Math.PI / 2), ink, 0, 0, 0.2), cap, grip);
    return button(stick, bit, 0.07);
  };
  const leftStick = makeStick(-1.78, 0.3, 1 << 8);
  const rightStick = makeStick(0.86, -0.42, 1 << 9);

  // Centro
  const guide = mesh(
    new T.CylinderGeometry(0.21, 0.21, 0.12, 36).rotateX(Math.PI / 2),
    plastic(COLORS.cream, { emissive: COLORS.mint, emissiveIntensity: 0.25 }),
    0, 0.55, FACE + 0.02
  );
  button(guide, 1 << 14, 0.04).userData.glow = guide.material;
  const pill = () => mesh(new T.CapsuleGeometry(0.065, 0.13, 6, 16).rotateZ(Math.PI / 2), ink);
  for (const [x, bit] of [[-0.42, 1 << 6], [0.42, 1 << 7]]) {
    const p = pill();
    p.position.set(x, 0.22, FACE + 0.02);
    button(p, bit, 0.05);
  }

  // Ombros e gatilhos
  const triggers = [];
  for (const [side, bit] of [[-1, 1 << 4], [1, 1 << 5]]) {
    const bumper = mesh(new T.CapsuleGeometry(0.15, 0.85, 8, 20).rotateZ(Math.PI / 2), ink, side * 1.78, 1.2, 0);
    bumper.rotation.z = side * -0.13;
    button(bumper, bit, 0.07).userData.down = true;
    const pivot = new T.Group();
    pivot.position.set(side * 1.85, 1.0, -0.42);
    const trig = mesh(new T.RoundedBoxGeometry(0.74, 0.62, 0.42, 5, 0.17), plastic(COLORS.coral), 0, 0.24, 0);
    pivot.add(trig);
    group.add(pivot);
    triggers.push(pivot);
  }

  // Estado suavizado: o modelo persegue o pacote mais recente
  const target = { ...NEUTRAL };
  const now = { lt: 0, rt: 0, lx: 0, ly: 0, rx: 0, ry: 0, dx: 0, dy: 0 };

  return {
    group,
    body,
    apply: (packet) => Object.assign(target, packet),
    /** Avança a animação e devolve `true` enquanto algo ainda se move. */
    update(dt) {
      const k = 1 - Math.exp(-dt * 32);
      let moving = false;
      const ease = (from, to) => {
        const next = from + (to - from) * k;
        if (Math.abs(next - to) < 0.002) return to;
        moving = true;
        return next;
      };
      for (const p of parts) {
        p.amount = ease(p.amount, target.buttons & p.bit ? 1 : 0);
        if (p.obj.userData.down) p.obj.position.y = p.rest.y - p.amount * p.travel;
        else p.obj.position.z = p.rest.z - p.amount * p.travel;
        const glow = p.obj.userData.glow;
        if (glow) glow.emissiveIntensity = (p.obj === guide ? 0.25 : 0) + p.amount * 0.9;
      }
      const bit = (n) => (target.buttons & (1 << n) ? 1 : 0);
      now.dx = ease(now.dx, bit(13) - bit(12));
      now.dy = ease(now.dy, bit(11) - bit(10));
      dpad.rotation.set(now.dy * 0.16, now.dx * 0.16, 0);
      for (const axis of ["lx", "ly", "rx", "ry"]) now[axis] = ease(now[axis], target[axis]);
      leftStick.rotation.set(now.ly * 0.42, now.lx * 0.42, 0);
      rightStick.rotation.set(now.ry * 0.42, now.rx * 0.42, 0);
      now.lt = ease(now.lt, target.lt / 255);
      now.rt = ease(now.rt, target.rt / 255);
      triggers[0].rotation.x = -now.lt * 0.5;
      triggers[1].rotation.x = -now.rt * 0.5;
      return moving;
    },
  };
}

// ---------------------------------------------------------------- base

function drawsOnCpu() {
  // Nem todo navegador recusa `failIfMajorPerformanceCaveat`, então o nome também é conferido
  const gl = document.createElement("canvas").getContext("webgl2", { failIfMajorPerformanceCaveat: true });
  if (!gl) return true;
  const info = gl.getExtension("WEBGL_debug_renderer_info");
  const name = String(gl.getParameter(info ? info.UNMASKED_RENDERER_WEBGL : gl.RENDERER));
  gl.getExtension("WEBGL_lose_context")?.loseContext();
  return /swiftshader|llvmpipe|softpipe|software|basic render/i.test(name);
}

/**
 * Sem placa de vídeo o navegador desenharia o 3D na CPU, a mesma que roda o jogo e codifica o vídeo.
 * Nesse caso a criação falha de propósito e a página segue sem 3D.
 * (`deixajogar_3d = "sempre"` no localStorage força, para testes.)
 */
function createRenderer(canvas, shadows) {
  if (localStorage.getItem("deixajogar_3d") !== "sempre" && drawsOnCpu()) {
    throw new Error("sem aceleração gráfica");
  }
  const renderer = new T.WebGLRenderer({ canvas, antialias: true, alpha: true, powerPreference: "low-power" });
  renderer.shadowMap.enabled = shadows;
  renderer.shadowMap.type = T.PCFShadowMap;
  return renderer;
}

function lightScene(scene, renderer) {
  const pmrem = new T.PMREMGenerator(renderer);
  scene.environment = pmrem.fromScene(new T.RoomEnvironment(), 0.04).texture;
  scene.environmentIntensity = 0.3;
  pmrem.dispose();
  scene.add(new T.HemisphereLight(0xffffff, 0x5a68ff, 0.95));
  const sun = new T.DirectionalLight(0xfff0d0, 1.75);
  sun.position.set(-4, 8, 7);
  sun.castShadow = true;
  sun.shadow.mapSize.set(1024, 1024);
  sun.shadow.radius = 5;
  sun.shadow.bias = -0.0006;
  sun.shadow.normalBias = 0.03;
  Object.assign(sun.shadow.camera, { left: -9, right: 9, top: 8, bottom: -7, far: 30 });
  scene.add(sun);
}

/** Estado do controle físico do convidado, já com a configuração dele aplicada. */
function readPad() {
  const gp = window.PadInput?.find();
  return gp ? window.PadInput.read(gp) : null;
}

// ---------------------------------------------------------------- TV com minijogo

function createTv() {
  const group = new T.Group();
  const canvas = document.createElement("canvas");
  canvas.width = 256;
  canvas.height = 192;
  const g = canvas.getContext("2d");
  const texture = new T.CanvasTexture(canvas);
  texture.colorSpace = T.SRGBColorSpace;

  group.add(mesh(new T.RoundedBoxGeometry(4.4, 3.5, 1.7, 8, 0.42), plastic(COLORS.coral)));
  group.add(mesh(new T.RoundedBoxGeometry(3.42, 2.72, 0.3, 6, 0.24), plastic(COLORS.ink), -0.32, 0.05, 0.78));
  const screen = new T.Mesh(new T.PlaneGeometry(3.0, 2.25), new T.MeshBasicMaterial({ map: texture, toneMapped: false }));
  screen.position.set(-0.32, 0.05, 0.945);
  group.add(screen);
  for (const y of [0.85, 0.2]) {
    const knob = mesh(new T.CylinderGeometry(0.2, 0.22, 0.2, 28).rotateX(Math.PI / 2), plastic(COLORS.cream), 1.78, y, 0.9);
    knob.add(mesh(new T.RoundedBoxGeometry(0.06, 0.26, 0.06, 2, 0.02), plastic(COLORS.ink), 0, 0, 0.11));
    group.add(knob);
  }
  for (let i = 0; i < 4; i++) {
    group.add(mesh(new T.RoundedBoxGeometry(0.4, 0.06, 0.06, 2, 0.02), plastic(COLORS.ink), 1.78, -0.4 - i * 0.18, 0.85));
  }
  for (const side of [-1, 1]) {
    const leg = mesh(new T.CylinderGeometry(0.15, 0.09, 0.6, 16), plastic(COLORS.cream), side * 1.4, -1.98, 0.2);
    leg.rotation.z = side * 0.22;
    const rod = mesh(new T.CylinderGeometry(0.035, 0.035, 1.5, 10), plastic(COLORS.cream), side * 0.5, 2.35, -0.2);
    rod.rotation.z = side * -0.5;
    const tip = mesh(new T.SphereGeometry(0.11, 20, 14), plastic(COLORS.mango), side * 0.87, 3.02, -0.2);
    group.add(leg, rod, tip);
  }

  // Pong: P1 joga sozinho; P2 é você quando houver um controle, senão também joga sozinho
  const game = { x: 128, y: 96, vx: 92, vy: 58, p1: 96, p2: 96, s1: 0, s2: 0 };
  const css = (hex) => `#${hex.toString(16).padStart(6, "0")}`;
  const draw = () => {
    g.fillStyle = "#10133a";
    g.fillRect(0, 0, 256, 192);
    g.fillStyle = "#39409b";
    for (let y = 6; y < 192; y += 16) g.fillRect(126, y, 4, 8);
    g.font = "800 26px Unbounded, sans-serif";
    g.textAlign = "center";
    g.fillStyle = css(COLORS.coral);
    g.fillText(game.s1, 92, 34);
    g.fillRect(12, game.p1 - 20, 9, 40);
    g.fillStyle = css(COLORS.mango);
    g.fillText(game.s2, 164, 34);
    g.fillRect(235, game.p2 - 20, 9, 40);
    g.fillStyle = "#fff";
    g.fillRect(game.x - 5, game.y - 5, 10, 10);
    texture.needsUpdate = true;
  };
  const follow = (from, to, max) => from + T.MathUtils.clamp(to - from, -max, max);
  const step = (dt, packet) => {
    const b = game;
    b.x += b.vx * dt;
    b.y += b.vy * dt;
    if ((b.y < 6 && b.vy < 0) || (b.y > 186 && b.vy > 0)) b.vy *= -1;
    b.p1 = follow(b.p1, b.vx < 0 ? b.y : 96, 88 * dt);
    if (packet) {
      const dpad = (packet.buttons & (1 << 11) ? 1 : 0) - (packet.buttons & (1 << 10) ? 1 : 0);
      b.p2 += (packet.ly || dpad) * 190 * dt;
    } else {
      b.p2 = follow(b.p2, b.vx > 0 ? b.y : 96, 88 * dt);
    }
    b.p1 = T.MathUtils.clamp(b.p1, 20, 172);
    b.p2 = T.MathUtils.clamp(b.p2, 20, 172);
    const hit = (paddle) => Math.abs(b.y - paddle) < 26;
    if (b.vx < 0 && b.x < 26 && b.x > 14 && hit(b.p1)) {
      b.vx = Math.min(210, -b.vx * 1.05);
      b.vy = (b.y - b.p1) * 5;
    } else if (b.vx > 0 && b.x > 230 && b.x < 242 && hit(b.p2)) {
      b.vx = -Math.min(210, b.vx * 1.05);
      b.vy = (b.y - b.p2) * 5;
    } else if (b.x < -8 || b.x > 264) {
      if (b.x < 0) b.s2 = (b.s2 + 1) % 10;
      else b.s1 = (b.s1 + 1) % 10;
      Object.assign(b, { x: 128, y: 96, vx: b.x < 0 ? 92 : -92, vy: 40 + Math.random() * 40 });
    }
    draw();
  };
  draw();
  return { group, screen, step };
}

// ---------------------------------------------------------------- brinquedos flutuando

function createToys(count) {
  const cross = new T.Shape();
  const a = 0.17, b = 0.5;
  [[-a, b], [a, b], [a, a], [b, a], [b, -a], [a, -a], [a, -b], [-a, -b], [-a, -a], [-b, -a], [-b, a], [-a, a]].forEach(
    ([x, y], i) => (i ? cross.lineTo(x, y) : cross.moveTo(x, y))
  );
  const crossGeometry = new T.ExtrudeGeometry(cross, { depth: 0.2, bevelSize: 0.06, bevelThickness: 0.06, bevelSegments: 4 });
  crossGeometry.center();
  const kinds = [
    [crossGeometry, COLORS.mango],
    [new T.TorusGeometry(0.36, 0.14, 18, 40), COLORS.coral],
    [new T.SphereGeometry(0.4, 32, 24), COLORS.mint],
    [new T.RoundedBoxGeometry(0.64, 0.64, 0.64, 5, 0.15), COLORS.sky],
    [new T.ConeGeometry(0.44, 0.74, 36), COLORS.cream],
  ];
  const group = new T.Group();
  const dummy = new T.Object3D();
  const each = Math.ceil(count / kinds.length);
  let seed = 7;
  const rand = () => (seed = (seed * 16807) % 2147483647) / 2147483647;
  const sets = kinds.map(([geometry, color]) => {
    const inst = new T.InstancedMesh(geometry, plastic(color), each);
    inst.instanceMatrix.setUsage(T.DynamicDrawUsage);
    inst.frustumCulled = false;
    group.add(inst);
    const items = Array.from({ length: each }, () => {
      const angle = rand() * Math.PI * 2;
      const r = 6.5 + rand() * 7;
      return {
        x: Math.cos(angle) * r * 1.25, y: Math.sin(angle) * r * 0.8, z: -7 + rand() * 6,
        scale: 0.55 + rand() * 0.9, spin: 0.15 + rand() * 0.45, phase: rand() * 6.3,
        ox: 0, oy: 0,
      };
    });
    return { inst, items };
  });
  return {
    group,
    update(t, dt, pointer, intro) {
      const k = 1 - Math.exp(-dt * 4);
      for (const { inst, items } of sets) {
        items.forEach((o, i) => {
          // Desviam do cursor como se flutuassem na água
          const dx = o.x + o.ox - pointer.x, dy = o.y + o.oy - pointer.y;
          const d = Math.hypot(dx, dy) || 1;
          const push = Math.max(0, 3 - d) * 0.9;
          o.ox += ((dx / d) * push - o.ox) * k;
          o.oy += ((dy / d) * push - o.oy) * k;
          const pop = easeOutBack(T.MathUtils.clamp(intro * 1.6 - (o.phase / 6.3) * 0.6, 0, 1));
          dummy.position.set(o.x + o.ox, o.y + o.oy + Math.sin(t * 0.7 + o.phase) * 0.35, o.z);
          dummy.rotation.set(t * o.spin + o.phase, t * o.spin * 0.8 + push, o.phase);
          dummy.scale.setScalar(Math.max(0.0001, o.scale * pop));
          dummy.updateMatrix();
          inst.setMatrixAt(i, dummy.matrix);
        });
        inst.instanceMatrix.needsUpdate = true;
      }
    },
  };
}

const easeOutBack = (x) => 1 + 2.4 * (x - 1) ** 3 + 1.4 * (x - 1) ** 2;
const easeInOut = (x) => (x < 0.5 ? 4 * x ** 3 : 1 - (-2 * x + 2) ** 3 / 2);

// ---------------------------------------------------------------- lobby

// Altura visível no plano do controle (câmera a 14.5 com 36 graus): uma tela de rolagem
const VIEW_HEIGHT = 2 * 14.5 * Math.tan((18 * Math.PI) / 180);

/**
 * Cena de fundo do lobby. `setMode("idle" | "waiting" | "launch")` acompanha o pedido.
 */
export function startLobby(canvas) {
  const renderer = createRenderer(canvas, true);
  const scene = new T.Scene();
  scene.fog = new T.Fog(COLORS.blue, 15, 30);
  lightScene(scene, renderer);
  const camera = new T.PerspectiveCamera(36, 1, 0.1, 60);

  const rig = new T.Group(); // controle + TV + cabo; muda de lugar conforme a tela
  scene.add(rig);
  const pad = createController();
  const padHolder = new T.Group();
  padHolder.add(pad.group);
  const tv = createTv();
  tv.group.position.set(1.7, 2.35, -3.4);
  tv.group.rotation.set(0.03, -0.3, 0.02);
  rig.add(padHolder, tv.group);

  // Cabo: sinal correndo do controle até a TV
  const curve = new T.CatmullRomCurve3(
    [[-1.7, -0.3, 0.8], [-2.1, 1.3, 0], [-3.0, 2.5, -1.1], [-3.9, 2.0, -2.4], [-3.0, 0.9, -3.4], [-1.5, 1.3, -3.8], [-0.2, 1.7, -3.8]]
      .map((p) => new T.Vector3(...p))
  );
  rig.add(mesh(new T.TubeGeometry(curve, 120, 0.075, 12), plastic(COLORS.ink)));
  const pulses = Array.from({ length: 5 }, () => {
    const p = new T.Mesh(new T.SphereGeometry(0.15, 20, 14), new T.MeshBasicMaterial({ color: COLORS.mint, toneMapped: false }));
    rig.add(p);
    return p;
  });

  const toys = createToys(innerWidth < 700 ? 15 : 30);
  scene.add(toys.group);

  const pointer = new T.Vector2();
  const eased = new T.Vector2();
  const world = new T.Vector3(99, 99, 0);
  let spin = 0, spinSpeed = 0, dragging = null, mode = "idle", modeAt = 0;
  let introAt = null, compact = false, focus = 0, scroll = 0;
  const home = new T.Vector3();
  let baseScale = 1;
  let dpr = Math.min(devicePixelRatio || 1, 1.75);

  function resize() {
    const w = innerWidth, h = innerHeight;
    renderer.setPixelRatio(dpr);
    renderer.setSize(w, h, false);
    camera.aspect = w / h;
    compact = w < 900;
    // Em tela larga a cena fica à direita do texto; no celular, acima dele
    home.set(compact ? 0.1 : Math.min(4.1, 2.35 * camera.aspect), compact ? 1.35 : -0.7, 0);
    baseScale = compact ? Math.min(0.72, camera.aspect * 1.05) : Math.min(1, camera.aspect * 0.62);
    camera.updateProjectionMatrix();
    if (reduced) requestAnimationFrame(() => frame(performance.now()));
  }

  addEventListener("resize", resize);
  addEventListener("pointermove", (e) => {
    pointer.set((e.clientX / innerWidth) * 2 - 1, 1 - (e.clientY / innerHeight) * 2);
    if (dragging !== null) {
      spinSpeed = (e.clientX - dragging) * 0.28;
      dragging = e.clientX;
    }
  });
  // Arrastar no espaço livre da cena gira o controle
  addEventListener("pointerdown", (e) => {
    if (e.pointerType === "mouse" && !e.target.closest("a, button, input, .game-card, .modal, .name-tag")) dragging = e.clientX;
  });
  addEventListener("pointerup", () => (dragging = null));

  let last = 0, slow = 0, frames = 0;
  function frame(ms) {
    const t = ms / 1000;
    const dt = Math.min(0.05, last ? t - last : 0.016);
    introAt ??= t;
    const intro = reduced ? 1 : T.MathUtils.clamp((t - introAt) / 1.5, 0, 1);

    // Aparelho lento: abre mão de nitidez e depois de sombras, nunca de fluidez
    if (last && !reduced && ++frames > 30) {
      slow = t - last > 0.026 ? slow + 1 : Math.max(0, slow - 1);
      if (slow > 40) {
        slow = 0;
        if (dpr > 1) {
          dpr = 1;
          resize();
        } else if (renderer.shadowMap.enabled) {
          renderer.shadowMap.enabled = false;
          scene.traverse((o) => o.material && (o.material.needsUpdate = true));
        }
      }
    }
    last = t;

    eased.lerp(pointer, 1 - Math.exp(-dt * 5));
    // Na página, a cena rola junto; com um pedido em andamento, ela vem para o centro
    focus += ((mode === "idle" ? 0 : 1) - focus) * (reduced ? 1 : 1 - Math.exp(-dt * 5));
    scroll = Math.min(2.5, scrollY / innerHeight) * (1 - focus);
    rig.position.set(home.x * (1 - focus), T.MathUtils.lerp(home.y + scroll * VIEW_HEIGHT, compact ? 0.9 : 0.75, focus), 0);
    rig.scale.setScalar(baseScale * (compact ? 1 : 1 - focus * 0.2));
    rig.visible = scroll < 1.25;

    const packet = readPad();
    // Sem controle, ele brinca sozinho
    const beat = Math.floor(t * 2.2) % 9;
    pad.apply(
      packet ?? (reduced ? NEUTRAL : {
        ...NEUTRAL, lx: Math.sin(t * 1.7) * 0.7, ly: Math.cos(t * 1.7) * 0.7, rx: Math.sin(t * 1.1) * 0.5,
        buttons: beat < 4 ? 1 << beat : beat === 5 ? 1 << 10 : beat === 7 ? 1 << 13 : 0,
        rt: beat === 6 ? 255 : 0,
      })
    );
    pad.update(dt);
    if (!reduced) tv.step(dt, packet);

    spinSpeed *= Math.exp(-dt * 2.2);
    if (dragging === null) spin -= spin * (1 - Math.exp(-dt * 1.4));
    spin += spinSpeed * dt;

    const since = t - modeAt;
    const waiting = mode === "waiting";
    const drop = easeOutBack(T.MathUtils.clamp(intro * 1.25, 0, 1));
    const hop = waiting ? Math.abs(Math.sin(since * 4)) * 0.45 : 0;
    padHolder.position.set(-0.5, -0.55 + (reduced ? 0 : Math.sin(t * 1.3) * 0.12) + hop - (1 - drop) * 7, 1.1);
    padHolder.scale.setScalar(0.86 * Math.max(0.01, drop));
    padHolder.rotation.set(
      -0.5 - eased.y * 0.22 + Math.sin(t * 0.9) * 0.03 * !reduced,
      0.3 + eased.x * 0.35 + spin + (1 - intro) * 5 + (waiting ? Math.sin(since * 2) * 0.25 : 0),
      0.1 + Math.sin(t * 1.1) * 0.03 * !reduced
    );
    const tvIn = easeOutBack(T.MathUtils.clamp(intro * 1.5 - 0.35, 0, 1));
    tv.group.scale.setScalar(Math.max(0.01, tvIn));
    tv.group.rotation.z = 0.02 + (reduced ? 0 : Math.sin(t * 1.6) * 0.012);

    const speed = waiting || mode === "launch" ? 1.5 : 0.6;
    pulses.forEach((p, i) => {
      const u = (t * speed + i / pulses.length) % 1;
      curve.getPointAt(u, p.position);
      p.scale.setScalar(intro < 1 ? 0.001 : 0.6 + Math.sin(u * Math.PI) * 0.7);
    });

    world.set(eased.x * 7.4 * camera.aspect * 0.6, eased.y * 4.8, 0);
    toys.update(reduced ? 3 : t, dt, world, intro);
    toys.group.rotation.z = scroll * 0.3;
    toys.group.position.y = scroll * 2.2;

    // Câmera: acompanha o cursor e mergulha na TV quando o pedido é aceito
    camera.position.set(eased.x * 0.7, eased.y * 0.4, 14.5);
    const look = new T.Vector3();
    if (mode === "launch") {
      const dive = easeInOut(T.MathUtils.clamp(since / 0.8, 0, 1));
      const goal = tv.screen.getWorldPosition(new T.Vector3());
      const front = new T.Vector3(0, 0, 1.2).applyQuaternion(tv.screen.getWorldQuaternion(camera.quaternion.clone())).add(goal);
      padHolder.position.y -= dive * 6;
      camera.position.lerp(front, dive);
      look.lerp(goal, Math.min(1, dive * 1.4));
    }
    camera.lookAt(look);
    renderer.render(scene, camera);
  }

  resize();
  let running = false;
  const loop = (ms) => {
    if (!running) return;
    frame(ms);
    requestAnimationFrame(loop);
  };
  const sync = () => {
    const shouldRun = !document.hidden && !reduced;
    if (shouldRun && !running) {
      last = 0;
      requestAnimationFrame(loop);
    }
    running = shouldRun;
  };
  document.addEventListener("visibilitychange", sync);
  sync();
  if (reduced) addEventListener("scroll", () => frame(performance.now()), { passive: true });

  return {
    setMode(next) {
      if (next === mode) return;
      mode = next;
      modeAt = performance.now() / 1000;
      if (reduced) frame(performance.now());
    },
  };
}

// ---------------------------------------------------------------- painel do anfitrião

/** Controle 2 ao vivo. Só desenha quando chega um estado novo, para não tirar GPU do jogo. */
export function startMonitor(canvas) {
  const renderer = createRenderer(canvas, false);
  const scene = new T.Scene();
  lightScene(scene, renderer);
  const camera = new T.PerspectiveCamera(30, 1, 0.1, 40);
  camera.position.set(0, 2.2, 11.6);
  camera.lookAt(0, -0.35, 0);
  const pad = createController();
  pad.group.rotation.x = -0.38;
  scene.add(pad.group);
  let queued = false, last = 0;

  const draw = (ms) => {
    queued = false;
    const dt = Math.min(0.05, last ? (ms - last) / 1000 : 0.016);
    last = ms;
    const moving = pad.update(dt);
    renderer.render(scene, camera);
    if (moving) request();
    else last = 0;
  };
  const request = () => {
    if (queued) return;
    queued = true;
    requestAnimationFrame(draw);
  };
  new ResizeObserver(() => {
    const { clientWidth: w, clientHeight: h } = canvas;
    if (!w || !h) return;
    renderer.setPixelRatio(Math.min(devicePixelRatio || 1, 1.5));
    renderer.setSize(w, h, false);
    camera.aspect = w / h;
    camera.updateProjectionMatrix();
    request();
  }).observe(canvas);

  return {
    apply(packet) {
      pad.apply(packet);
      request();
    },
  };
}
