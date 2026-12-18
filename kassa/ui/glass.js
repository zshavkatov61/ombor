/*
 * «Стекло и анимации»: полупрозрачные панели с преломлением по краю и пружинные движения.
 * Это только внешний вид. Ни одно действие кассира не ждёт анимацию, а ошибка здесь не мешает кассе:
 * каждый вход в модуль обёрнут в safe().
 *
 * Материалы (REGULAR, THICK, LENS), профиль скоса края, свет на ободке и точный шаг затухающей
 * пружины перенесены из rust-glass, https://github.com/MasterKPG/rust-glass
 * (Copyright rust-glass authors, MIT OR Apache-2.0).
 *
 * Как рисуется стекло (уровень пишется в <html data-glass>):
 *   refract — Chromium (WebView2 на Windows): мелкие элементы (вкладки, линза, «На связи», тост)
 *             преломляют фон SVG-фильтром в backdrop-filter: feDisplacementMap по карте скоса
 *             с небольшим сдвигом каналов (дисперсия). Крупные панели: размытие, насыщенность, ободок.
 *   blur    — WebKit (WKWebView на macOS): url() в backdrop-filter он принимает, но не рисует,
 *             поэтому везде размытие, насыщенность и ободок.
 *   lite    — программная отрисовка (нет WebGL без потери скорости): без backdrop-filter вовсе,
 *             те же полупрозрачные заливки и ободок.
 * Для проверки уровень можно задать: localStorage["ombor.glass.tier"] = "refract" | "blur" | "lite".
 * Выключатель «Стекло» даёт уровень "plain": непрозрачные панели без размытия и преломления.
 * Движение — отдельный выключатель «Анимации» (localStorage["ombor.motion"], <html data-motion="off">):
 * пружины, переходы экранов и свет нажатия; системное «уменьшить движение» выключает их всегда.
 * Тему (светлая или тёмная) ставит theme.js на <html data-theme>; цвета материалов обеих тем в glass.css.
 */

const root = document.documentElement;
const KEY = "ombor.glass";
const MOTION_KEY = "ombor.motion";
const TIER_KEY = "ombor.glass.tier";

/** Ошибка во внешнем виде не должна остановить кассу. */
function safe(fn) {
  try {
    return fn();
  } catch (error) {
    console.error("glass:", error);
  }
}

// --- Пружины (rust-glass, animation.rs) ---

/** [response, damping]: период незатухающей пружины в секундах и коэффициент затухания. */
export const SNAP = [0.22, 1]; // цвет и прозрачность
export const SMOOTH = [0.38, 0.86]; // положение и размер
export const PRESS = [0.36, 0.62]; // нажатие, подъём, растяжение, с перелётом
export const BOUNCY = [0.48, 0.68]; // окна, меню, тосты

export class Spring {
  constructor(value = 0) {
    this.value = value;
    this.velocity = 0;
  }
  /**
   * Сдвигает значение к target за dt секунд и возвращает true, пока оно движется. Шаг —
   * точное решение затухающего осциллятора: результат один при любой частоте кадров, а долгий
   * кадр не раскачает пружину. Останавливается, когда весь остаток движения меньше precision.
   */
  step(target, [response, damping], dt, precision = 0.002) {
    const w = (2 * Math.PI) / Math.max(response, 0.01);
    const z = Math.min(Math.max(damping, 0.05), 1);
    const x0 = this.value - target;
    const v0 = this.velocity;
    let x, v, reach;
    if (z > 0.999) {
      const c = v0 + w * x0;
      const e = Math.exp(-w * dt);
      x = (x0 + c * dt) * e;
      v = (v0 - w * c * dt) * e;
      // Дальше x(t) = (x + c t) e^(-w t), а t e^(-w t) не больше 1 / (e w).
      reach = Math.abs(x) + Math.abs(v + w * x) / (Math.E * w);
    } else {
      const wd = w * Math.sqrt(1 - z * z);
      const e = Math.exp(-z * w * dt);
      const s = Math.sin(wd * dt);
      const co = Math.cos(wd * dt);
      const b = (v0 + z * w * x0) / wd;
      x = e * (x0 * co + b * s);
      v = e * (v0 * co - (z * w * b + wd * x0) * s);
      // Огибающая оставшихся колебаний.
      reach = Math.hypot(x, (v + z * w * x) / wd);
    }
    this.value = target + x;
    this.velocity = v;
    if (reach < precision) {
      this.value = target;
      this.velocity = 0;
      return false;
    }
    return true;
  }
  set(value) {
    this.value = value;
    this.velocity = 0;
  }
}

// --- Кадры: requestAnimationFrame только пока что-то движется ---

const active = new Set();
let frame = 0;
let last = 0;
/** Замедление для проверки по кадрам: localStorage["ombor.glass.slow"] = 8. */
const slow = Math.max(Number(safe(() => localStorage.getItem("ombor.glass.slow"))) || 1, 1);

let ticked = 0;
let watchdog = 0;

function run(fn) {
  active.add(fn);
  if (!frame) {
    last = ticked = performance.now();
    frame = requestAnimationFrame(tick);
  }
  watchdog ||= setTimeout(guard, 600);
}

/**
 * Окно свёрнуто или закрыто другим: кадров нет. Тогда всё сразу встаёт на место, чтобы
 * «призрак» прежнего экрана не остался поверх нового.
 */
function guard() {
  watchdog = 0;
  if (!active.size) return;
  if (performance.now() - ticked < 500) {
    watchdog = setTimeout(guard, 600);
    return;
  }
  cancelAnimationFrame(frame);
  frame = 0;
  active.clear();
  stopAll();
  placeTabs(false);
}

function tick(now) {
  let dt = (now - last) / 1000 / slow;
  if (!(dt > 0)) dt = 1 / 60 / slow;
  last = now;
  ticked = performance.now();
  // Только запись стилей: ни одного чтения размеров в цикле, поэтому нет принудительной раскладки.
  for (const fn of [...active]) {
    let more = false;
    safe(() => (more = fn(Math.min(dt, 0.1))));
    if (!more) active.delete(fn);
  }
  frame = active.size ? requestAnimationFrame(tick) : 0;
}

// --- Настройка и возможности движка ---

let on = false;
let still = false;
let tier = "flat";
let detected = null;

/** Стекло включено в настройках (по умолчанию да). */
export const enabled = () => safe(() => localStorage.getItem(KEY) !== "off") ?? true;
/** Анимации включены в настройках (по умолчанию да). */
export const animated = () => safe(() => localStorage.getItem(MOTION_KEY) !== "off") ?? true;
/** Система просит меньше движения: анимаций нет, что бы ни стояло в настройках. */
export const calm = () => still;
let motionOn = true;
const moving = () => motionOn && !still;

export function enable(value) {
  safe(() => localStorage.setItem(KEY, value ? "on" : "off"));
  safe(apply);
}

export function setAnimated(value) {
  safe(() => localStorage.setItem(MOTION_KEY, value ? "on" : "off"));
  safe(apply);
}

/** Программная отрисовка: WebGL без потери скорости не создаётся или это SwiftShader, WARP, llvmpipe. */
function software() {
  const canvas = document.createElement("canvas");
  const gl = canvas.getContext("webgl", { failIfMajorPerformanceCaveat: true });
  if (!gl) return true;
  const info = gl.getExtension("WEBGL_debug_renderer_info");
  const name = String(gl.getParameter(info ? info.UNMASKED_RENDERER_WEBGL : gl.RENDERER));
  gl.getExtension("WEBGL_lose_context")?.loseContext();
  return /swiftshader|llvmpipe|softpipe|basic render|software/i.test(name);
}

/** Уровень стекла по возможностям движка, а не по названию системы. */
function detect() {
  const forced = safe(() => localStorage.getItem(TIER_KEY));
  if (["refract", "blur", "lite"].includes(forced)) return forced;
  if (detected) return detected;
  const blur = CSS.supports("backdrop-filter", "blur(1px)") || CSS.supports("-webkit-backdrop-filter", "blur(1px)");
  if (!blur || safe(software) !== false) detected = "lite";
  // WebKit понимает url() в backdrop-filter, но ничего не рисует; узнаётся он по своему
  // -webkit-backdrop-filter, которого у Chromium нет.
  else if (CSS.supports("backdrop-filter", "url(#a) blur(1px)") && !CSS.supports("-webkit-backdrop-filter", "blur(1px)")) detected = "refract";
  else detected = "blur";
  return detected;
}

function apply() {
  on = enabled();
  motionOn = animated();
  // Стекло выключено — простой вид: та же раскладка и мягкий фон, но непрозрачные панели без
  // размытия и преломления (уровень plain). Плоский вид без .glass больше не нужен.
  tier = on ? detect() : "plain";
  root.classList.add("glass");
  root.dataset.glass = tier;
  if (motionOn) delete root.dataset.motion;
  else root.dataset.motion = "off";
  stopAll();
  for (const [el, r] of refractors) attach(el, r);
  placeTabs(false);
}

// --- Движение элементов: прозрачность, сдвиг, масштаб, свет нажатия, подсветка строки ---

/** Значения покоя: элемент в них без встроенных стилей. */
const REST = { opacity: 1, x: 0, y: 0, scale: 1, glow: 0, tint: 0 };
const PRECISION = { opacity: 0.004, x: 0.25, y: 0.25, scale: 0.0005, glow: 0.01, tint: 0.01 };
const motions = new Map();

/**
 * animate(el, { opacity: [куда, пружина, откуда?], y: [...], scale: [...] }, { done, delay }).
 * Новый вызов подхватывает движение с текущего места; прежний done больше не вызывается.
 */
function animate(el, targets, { done = null, delay = 0 } = {}) {
  let m = motions.get(el);
  if (!m) {
    m = { el, ch: {}, done: null, wait: 0, step: null };
    motions.set(el, m);
  }
  for (const [name, [to, tuning, from]] of Object.entries(targets)) {
    const ch = (m.ch[name] ||= { s: new Spring(REST[name]), to: REST[name], tuning });
    if (from !== undefined) ch.s.set(from);
    ch.to = to;
    ch.tuning = tuning;
  }
  m.done = done;
  m.wait = delay;
  if (!moving()) return finish(m);
  m.el.style.willChange = "transform, opacity";
  render(m);
  m.step ||= (dt) => stepMotion(m, dt);
  run(m.step);
}

function stepMotion(m, dt) {
  if (m.wait > 0) {
    m.wait -= dt;
    return true;
  }
  let more = false;
  for (const [name, ch] of Object.entries(m.ch)) if (ch.s.step(ch.to, ch.tuning, dt, PRECISION[name])) more = true;
  if (more) {
    render(m);
    return true;
  }
  if (Object.entries(m.ch).every(([name, ch]) => ch.to === REST[name])) {
    finish(m);
    return false;
  }
  // Остановилось не в покое (кнопку ещё держат, тост растаял): стиль остаётся, will-change снимается.
  render(m);
  m.el.style.willChange = "";
  const done = m.done;
  m.done = null;
  if (done) safe(done);
  if (!m.el.isConnected) motions.delete(m.el);
  return false;
}

function render(m) {
  const v = (name) => m.ch[name]?.s.value ?? REST[name];
  const style = m.el.style;
  const [x, y, scale] = [v("x"), v("y"), v("scale")];
  style.transform = x || y || scale !== 1 ? `translate(${x.toFixed(2)}px, ${y.toFixed(2)}px) scale(${scale.toFixed(4)})` : "";
  const opacity = v("opacity");
  style.opacity = opacity === 1 ? "" : Math.max(opacity, 0).toFixed(3);
  if (m.ch.glow) style.setProperty("--glow", Math.max(v("glow"), 0).toFixed(3));
  // Подсветка строки: цвет --row-flash своей темы (glass.css), только пока строка вздрагивает.
  if (m.ch.tint) style.backgroundColor = `color-mix(in oklab, var(--row-flash) ${(Math.min(Math.max(v("tint"), 0), 1) * 100).toFixed(1)}%, transparent)`;
}

/** Конец движения: значения на месте, встроенные стили убраны, will-change снят. */
function finish(m) {
  for (const ch of Object.values(m.ch)) ch.s.set(ch.to);
  const done = m.done;
  m.done = null;
  motions.delete(m.el);
  if (m.step) active.delete(m.step);
  const style = m.el.style;
  style.transform = "";
  style.opacity = "";
  style.willChange = "";
  style.removeProperty("--glow");
  if (m.ch.tint) style.backgroundColor = "";
  if (done) safe(done);
}

function stopAll() {
  for (const m of [...motions.values()]) finish(m);
  for (const h of [...held]) held.delete(h);
  const ghost = document.querySelectorAll(".glass-ghost");
  ghost.forEach((g) => g.remove());
}

/** Короткий толчок: строка или сумма чуть вырастает и пружиной возвращается. */
function pulse(el, size = 1.02, tint = 0) {
  if (!el || !moving()) return;
  animate(el, { scale: [1, PRESS, size], ...(tint ? { tint: [0, SNAP, tint] } : {}) });
}

// --- Нажатие: кнопка чуть сжимается, из точки нажатия расходится свет ---

const PRESSABLE = ".btn, .top nav button, .choice button, .link-state, .top .who";
const held = new Set();

document.addEventListener("pointerdown", (e) => safe(() => {
  if (!moving() || e.button !== 0) return;
  const el = e.target.closest?.(PRESSABLE);
  if (!el || el.disabled) return;
  // Одно чтение размеров при нажатии, не в цикле кадров.
  const r = el.getBoundingClientRect();
  el.style.setProperty("--gx", `${(e.clientX - r.left).toFixed(1)}px`);
  el.style.setProperty("--gy", `${(e.clientY - r.top).toFixed(1)}px`);
  el.style.setProperty("--gr", `${Math.min(Math.max(Math.max(r.width, r.height) * 0.5, 22), 70).toFixed(0)}px`);
  held.add(el);
  animate(el, { scale: [0.97, PRESS], glow: [1, [0.16, 1]] });
}), { capture: true, passive: true });

const release = () => safe(() => {
  for (const el of held) animate(el, { scale: [1, PRESS], glow: [0, [0.38, 1]] });
  held.clear();
});
addEventListener("pointerup", release, { capture: true, passive: true });
addEventListener("pointercancel", release, { capture: true, passive: true });
addEventListener("blur", release);

// --- Карта скоса для преломления (rust-glass, glass.wgsl: bevel и lens) ---

/** Материалы rust-glass (material.rs). Длины в пикселях. */
const REGULAR = { blur: 4.2, saturation: 1.45, refraction: 17, depth: 13, outer: 3, outerDepth: 4, dispersion: 0.1 };
const LENS = { blur: 0, saturation: 1.06, refraction: 20, depth: 9.4, outer: 6, outerDepth: 1.6, dispersion: 0.17 };

/** Material::scaled: тот же вид на элементе в k раз меньше. Материалы рассчитаны на высоту 44. */
const scaled = (m, k) => ({ ...m, refraction: m.refraction * k, depth: m.depth * k, outer: m.outer * k, outerDepth: m.outerDepth * k });

/** Четверть окружности: 1 у края, круто спадает к 0 в конце изогнутой части. */
function bevel(t) {
  const u = 1 - Math.min(Math.max(t, 0), 1);
  return 1 - Math.sqrt(Math.max(1 - u * u, 0));
}

/** Наибольший сдвиг, под который рассчитана шкала карты. */
const reachOf = (m) => m.refraction + m.outer;

const maps = new Map();

/**
 * Карта смещений для скруглённого прямоугольника w×h с радиусом r. R и G — сдвиг по x и y
 * вдоль внешней нормали: внутренний скос тянет фон к середине, тонкое внешнее кольцо — наружу.
 */
function bevelMap(w, h, r, m) {
  const key = `${w}x${h}r${r}:${m.refraction}/${m.depth}/${m.outer}/${m.outerDepth}`;
  const known = maps.get(key);
  if (known) return known;
  const canvas = document.createElement("canvas");
  canvas.width = w;
  canvas.height = h;
  const g = canvas.getContext("2d");
  const image = g.createImageData(w, h);
  const data = image.data;
  const k = 127.5 / reachOf(m);
  const [hx, hy] = [w / 2 - r, h / 2 - r];
  for (let j = 0; j < h; j++) {
    const py = j + 0.5 - h / 2;
    const qy = Math.abs(py) - hy;
    for (let i = 0; i < w; i++) {
      const px = i + 0.5 - w / 2;
      const qx = Math.abs(px) - hx;
      let d, nx, ny;
      if (qx > 0 && qy > 0) {
        const l = Math.hypot(qx, qy);
        d = l - r;
        nx = (qx / l) * Math.sign(px);
        ny = (qy / l) * Math.sign(py);
      } else if (qx > qy) {
        d = qx - r;
        nx = Math.sign(px);
        ny = 0;
      } else {
        d = qy - r;
        nx = 0;
        ny = Math.sign(py);
      }
      const depth = Math.max(-d, 0);
      const shift = m.outer * bevel(depth / Math.max(m.outerDepth, 0.5)) - m.refraction * bevel(depth / Math.max(m.depth, 0.5));
      const o = (j * w + i) * 4;
      data[o] = 127.5 + nx * shift * k;
      data[o + 1] = 127.5 + ny * shift * k;
      data[o + 2] = 128;
      data[o + 3] = 255;
    }
  }
  g.putImageData(image, 0, 0);
  const url = canvas.toDataURL();
  if (maps.size > 40) maps.delete(maps.keys().next().value);
  maps.set(key, url);
  return url;
}

// --- SVG-фильтры преломления (только уровень refract) ---

const NS = "http://www.w3.org/2000/svg";
let defs = null;
let filters = 0;

function svg(tag, attrs) {
  const el = document.createElementNS(NS, tag);
  for (const [k, v] of Object.entries(attrs)) el.setAttribute(k, String(v));
  return el;
}

/** Фильтр элемента: три смещения с разной силой (красный, зелёный, синий) складываются обратно. */
function makeFilter(m) {
  if (!defs) {
    const box = svg("svg", { "aria-hidden": "true", focusable: "false", width: 0, height: 0 });
    box.style.position = "absolute";
    box.style.pointerEvents = "none";
    defs = svg("defs", {});
    box.append(defs);
    document.body.append(box);
  }
  const id = `glass-${++filters}`;
  const f = svg("filter", { id, x: 0, y: 0, width: "100%", height: "100%", "color-interpolation-filters": "sRGB" });
  const img = svg("feImage", { x: 0, y: 0, width: 1, height: 1, preserveAspectRatio: "none", result: "map" });
  f.append(img);
  const scale = 2 * reachOf(m);
  const channels = [["r", 1 + m.dispersion, "1 0 0 0 0  0 0 0 0 0  0 0 0 0 0  0 0 0 1 0"], ["g", 1, "0 0 0 0 0  0 1 0 0 0  0 0 0 0 0  0 0 0 1 0"], ["b", 1 - m.dispersion, "0 0 0 0 0  0 0 0 0 0  0 0 1 0 0  0 0 0 1 0"]];
  for (const [c, k, matrix] of channels) {
    f.append(svg("feDisplacementMap", { in: "SourceGraphic", in2: "map", scale: (scale * k).toFixed(2), xChannelSelector: "R", yChannelSelector: "G", result: `d${c}` }));
    f.append(svg("feColorMatrix", { in: `d${c}`, type: "matrix", values: matrix, result: c }));
  }
  f.append(svg("feBlend", { in: "r", in2: "g", mode: "screen", result: "rg" }));
  f.append(svg("feBlend", { in: "rg", in2: "b", mode: "screen" }));
  defs.append(f);
  return { id, f, img, scale };
}

const refractors = new Map();
const sizes = new ResizeObserver((entries) => safe(() => {
  for (const e of entries) {
    const r = refractors.get(e.target);
    const box = e.borderBoxSize?.[0];
    if (r && box) {
      r.w = Math.round(box.inlineSize);
      r.h = Math.round(box.blockSize);
      updateMap(e.target, r);
    }
  }
}));

/** Элемент преломляет фон своим фильтром; на других уровнях — стили из glass.css. */
function refract(el, material) {
  if (!el || refractors.has(el)) return;
  const r = { material, filter: null, w: 0, h: 0, key: "" };
  refractors.set(el, r);
  sizes.observe(el, { box: "border-box" });
  attach(el, r);
}

function attach(el, r) {
  if (tier !== "refract") {
    el.style.backdropFilter = "";
    return;
  }
  r.filter ||= makeFilter(r.material);
  updateMap(el, r);
  const m = r.material;
  el.style.backdropFilter = `${m.blur ? `blur(${m.blur}px) ` : ""}url(#${r.filter.id}) saturate(${m.saturation})`;
}

function updateMap(el, r) {
  if (tier !== "refract" || !r.filter || r.w < 4 || r.h < 4) return;
  const key = `${r.w}x${r.h}`;
  if (key === r.key) return;
  r.key = key;
  // Радиус скругления читается здесь, при смене размера, а не в кадрах анимации.
  const radius = Math.min(parseFloat(getComputedStyle(el).borderTopLeftRadius) || 0, r.w / 2, r.h / 2);
  const m = scaled(r.material, Math.min(1, r.h / 44));
  const url = bevelMap(r.w, r.h, Math.round(radius), m);
  const { img } = r.filter;
  // Прежняя карта растягивается на новый размер, пока новая не раскодирована: без пустого кадра.
  img.setAttribute("width", r.w);
  img.setAttribute("height", r.h);
  const decoded = new Image();
  decoded.src = url;
  decoded.decode().catch(() => {}).then(() => {
    if (r.key === key) img.setAttribute("href", url);
  });
}

// --- Вкладки: стеклянная капля скользит к выбранной, центр и ширина на разных пружинах ---

const tabbar = document.getElementById("tabbar");
const knob = tabbar?.querySelector(".tab-knob");
const lens = tabbar?.querySelector(".tab-lens");
const pill = { cx: new Spring(), w: new Spring(), lift: new Spring(), to: null, base: 0, top: 0, placed: false, step: null };

function tabTarget() {
  const button = document.querySelector("#tabs [aria-current]");
  if (!tabbar || !button || !on) return null;
  const bar = tabbar.getBoundingClientRect();
  const b = button.getBoundingClientRect();
  if (!b.width) return null;
  return { cx: b.left - bar.left + b.width / 2, w: b.width, h: b.height, top: b.top - bar.top };
}

/** Перенос капли к выбранной вкладке. Одно чтение размеров при смене, в кадрах только transform. */
function placeTabs(animated) {
  if (!knob) return;
  const t = tabTarget();
  if (!t) {
    pill.placed = false;
    return;
  }
  pill.to = t;
  pill.base = t.w;
  pill.top = t.top;
  for (const el of [knob, lens]) {
    el.style.width = `${t.w}px`;
    el.style.height = `${t.h}px`;
  }
  if (!animated || !pill.placed || !moving()) {
    pill.cx.set(t.cx);
    pill.w.set(t.w);
    pill.lift.set(0);
    pill.placed = true;
    if (pill.step) active.delete(pill.step);
    drawPill();
    return;
  }
  // Как в rust-glass (tab_bar.rs): при смене вкладки капля приподнимается и становится линзой.
  pill.lift.value = Math.max(pill.lift.value, 0.31);
  pill.step ||= stepPill;
  run(pill.step);
}

function stepPill(dt) {
  const t = pill.to;
  let more = pill.cx.step(t.cx, SMOOTH, dt, 0.25);
  if (pill.w.step(t.w, PRESS, dt, 0.25)) more = true;
  // Капля держится поднятой, пока не дошла почти до места.
  const up = Math.abs(pill.cx.value - t.cx) > t.w * 0.18 && pill.lift.value > 0.3;
  if (pill.lift.step(up ? 1 : 0, up ? [0.27, 0.72] : [0.2, 0.95], dt, 0.004)) more = true;
  drawPill();
  if (!more) {
    lens.style.willChange = "";
    pill.step = null;
  }
  return more;
}

function drawPill() {
  const lift = Math.min(Math.max(pill.lift.value, 0), 1);
  // Растяжение от скорости: капля вытягивается на ходу и становится ниже (ThumbFlex.BLOB: 0.16).
  const s = moving() ? 0.16 * Math.tanh(Math.abs(pill.cx.velocity) / 2300) * (0.2 + 0.8 * lift) : 0;
  const sx = (pill.w.value * (1 + s)) / pill.base;
  const sy = 1 / (1 + s);
  const x = pill.cx.value - pill.base / 2;
  const transform = `translate(${x.toFixed(2)}px, ${pill.top.toFixed(2)}px) scale(${sx.toFixed(4)}, ${sy.toFixed(4)})`;
  const moving_ = lift > 0.004 || sx !== 1;
  knob.style.transform = lens.style.transform = transform;
  // Под линзой капля не бывает совсем непрозрачной: иначе Chromium не показывает сквозь линзу
  // надписи вкладок (проверено на кадрах).
  knob.style.opacity = lift > 0.004 ? Math.min(0.9, 1 - 0.7 * lift).toFixed(3) : "";
  lens.style.opacity = lift.toFixed(3);
  lens.classList.toggle("on", lift > 0.004);
  lens.style.willChange = moving_ ? "transform, opacity" : "";
}

/** После смены вкладки (show в app.js). */
export const tabChanged = () => safe(() => placeTabs(true));

// --- Смена экрана: прежний экран тает поверх, новый проявляется ---

const screen = document.getElementById("screen");
let fadeArmed = false;
let rowsUntil = 0;
let disarm = 0;
const added = new MutationObserver((records) => safe(() => {
  if (!moving()) return;
  const rows = [];
  for (const record of records) {
    for (const node of record.addedNodes) {
      if (node.nodeType !== 1) continue;
      if (record.target === screen && fadeArmed) {
        fadeArmed = false;
        animate(node, { opacity: [1, SNAP, 0], y: [0, SMOOTH, 6] });
      }
      if (performance.now() < rowsUntil) {
        if (node.matches("tbody > tr")) rows.push(node);
        else rows.push(...node.querySelectorAll("tbody > tr"));
      }
    }
  }
  if (rows.length) {
    rowsUntil = 0;
    // Строки проявляются по очереди: первые 14, через 18 мс, всё вместе не дольше полсекунды.
    rows.slice(0, 14).forEach((row, i) => animate(row, { opacity: [1, SNAP, 0], y: [0, SMOOTH, 8] }, { delay: i * 0.018 }));
  }
  if (!fadeArmed && !rowsUntil) added.disconnect();
}));

/** Перед сменой вкладки (show в app.js): старый экран уходит в «призрак», который тает. */
export const screenChange = () => safe(() => {
  if (!moving() || !screen) return;
  const old = [...screen.children];
  if (old.length) {
    const rect = screen.getBoundingClientRect();
    const ghost = document.createElement("div");
    ghost.className = "glass-ghost screen-ghost";
    ghost.setAttribute("aria-hidden", "true");
    ghost.inert = true;
    Object.assign(ghost.style, { left: `${rect.left}px`, top: `${rect.top}px`, width: `${rect.width}px`, height: `${rect.height}px` });
    // Узлы переносятся, а не копируются; id убираются, чтобы $("scan") и $("accept") находили только новый экран.
    ghost.append(...old);
    ghost.querySelectorAll("[id]").forEach((el) => el.removeAttribute("id"));
    document.body.append(ghost);
    animate(ghost, { opacity: [0, SNAP, 1] }, { done: () => ghost.remove() });
  }
  fadeArmed = true;
  rowsUntil = performance.now() + 1200;
  added.observe(screen, { childList: true, subtree: true });
  clearTimeout(disarm);
  disarm = setTimeout(() => {
    fadeArmed = false;
    rowsUntil = 0;
    added.disconnect();
  }, 1300);
});

// --- Чек: новая строка и новое количество вздрагивают, сумма к оплате тоже ---

const seen = new WeakMap();
let lastDue = null;

/** rows[i] — строка таблицы для lines[i]; due — сумма к оплате. Вызывается из drawCart. */
export const cartDrawn = (rows, lines, due) => safe(() => {
  // Пока проявляется свежий экран, строки не дёргаем.
  const live = moving() && !rowsUntil;
  lines.forEach((line, i) => {
    const before = seen.get(line);
    seen.set(line, line.qty);
    if (!live || before === line.qty) return;
    if (before === undefined) animate(rows[i], { opacity: [1, SNAP, 0.2], scale: [1, PRESS, 1.02], tint: [0, [0.4, 1], 1] });
    else pulse(rows[i], 1.015, 1);
  });
  const text = due?.textContent ?? null;
  if (live && lastDue !== null && text !== lastDue) pulse(due, 1.06);
  lastDue = text;
});

// --- Тост: въезжает снизу, оседает и уходит ---

export const toastShown = (el, again) => safe(() => {
  if (!moving()) return;
  if (again) animate(el, { opacity: [1, SNAP], y: [0, BOUNCY], scale: [1, PRESS, 1.04] });
  else animate(el, { opacity: [1, SNAP, 0], y: [0, BOUNCY, 24], scale: [1, BOUNCY, 0.94] });
});

/** hide() прячет тост; с анимацией — когда он растаял. */
export function toastGone(el, hide) {
  let fading = false;
  if (moving() && !el.hidden) safe(() => {
    animate(el, { opacity: [0, SNAP], y: [10, SNAP] }, { done: hide });
    fading = true;
  });
  if (!fading) hide();
}

// --- Окна: открытие с отскоком, закрытие тает призраком ---

const dialog = document.getElementById("dialog");
let ghosted = false;

export const dialogOpened = (wasOpen) => safe(() => {
  ghosted = false;
  if (!moving()) return;
  if (wasOpen) animate(dialog, { scale: [1, PRESS, 0.985] });
  else animate(dialog, { opacity: [1, SNAP, 0], scale: [1, BOUNCY, 0.94], y: [0, BOUNCY, 12] });
});

/** Копия закрытого окна гаснет поверх страницы; страница под ней уже работает. */
function ghostDialog() {
  if (ghosted || !moving() || !dialog.open) return null;
  ghosted = true;
  const rect = dialog.getBoundingClientRect();
  const [w, h] = [dialog.offsetWidth, dialog.offsetHeight];
  const back = document.createElement("div");
  back.className = "glass-ghost backdrop-ghost";
  const ghost = document.createElement("div");
  ghost.className = "glass-ghost dialog-ghost";
  for (const el of [back, ghost]) {
    el.setAttribute("aria-hidden", "true");
    el.inert = true;
  }
  Object.assign(ghost.style, { left: `${rect.left + rect.width / 2 - w / 2}px`, top: `${rect.top + rect.height / 2 - h / 2}px`, width: `${w}px`, height: `${h}px` });
  const copy = [...dialog.childNodes].map((n) => n.cloneNode(true));
  ghost.append(...copy);
  // Введённое в поля тоже видно, пока окно гаснет.
  const from = dialog.querySelectorAll("input, select, textarea");
  ghost.querySelectorAll("input, select, textarea").forEach((field, i) => {
    if (field.type === "checkbox" || field.type === "radio") field.checked = from[i]?.checked;
    else if (from[i]) field.value = from[i].value;
  });
  ghost.querySelectorAll("[id]").forEach((el) => el.removeAttribute("id"));
  ghost.querySelectorAll("[autofocus]").forEach((el) => el.removeAttribute("autofocus"));
  document.body.append(back, ghost);
  const scale = motions.get(dialog)?.ch.scale?.s.value ?? 1;
  finish(motions.get(dialog) || { el: dialog, ch: {}, done: null });
  animate(back, { opacity: [0, SNAP, 1] }, { done: () => back.remove() });
  animate(ghost, { opacity: [0, SNAP, 1], scale: [0.96, SMOOTH, scale] }, { done: () => ghost.remove() });
  return [back, ghost];
}

if (dialog) {
  const close = HTMLDialogElement.prototype.close;
  dialog.close = function (...args) {
    safe(ghostDialog);
    return close.apply(this, args);
  };
  // Esc: окно закроется, если приложение не отменит закрытие; тогда призраки сразу убираются.
  dialog.addEventListener("cancel", () => safe(() => {
    const made = ghostDialog();
    if (made) setTimeout(() => {
      if (dialog.open) {
        made.forEach((el) => el.remove());
        ghosted = false;
      }
    });
  }));
}

// --- Запуск ---

safe(() => {
  const media = matchMedia("(prefers-reduced-motion: reduce)");
  still = media.matches;
  media.addEventListener("change", () => safe(() => {
    still = media.matches;
    stopAll();
    placeTabs(false);
  }));
  apply();
  refract(tabbar?.querySelector(".tab-glass"), REGULAR);
  refract(lens, LENS);
  refract(document.getElementById("cashier"), REGULAR);
  refract(document.getElementById("net"), REGULAR);
  refract(document.getElementById("upd"), REGULAR);
  refract(document.getElementById("toast"), REGULAR);
  // Ширина вкладок меняется, когда загрузится шрифт или окно станет другим: капля встаёт на место без движения.
  if (tabbar) new ResizeObserver(() => safe(() => placeTabs(false))).observe(tabbar);
});
