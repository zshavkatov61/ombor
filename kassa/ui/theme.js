/*
 * Тема: светлая, тёмная или как в системе (по умолчанию). Обычный скрипт в <head>, до стилей
 * и до первого кадра: тема ставится на <html data-theme> сразу, без вспышки чужого цвета.
 * Выбор хранится на этом компьютере: localStorage["ombor.theme"] = "light" | "dark" | "system".
 * «Как в системе» следит за prefers-color-scheme и меняет тему на ходу.
 * Здесь же ранний простой вид: если «Стекло и анимации» выключено, белые (или тёмные) панели
 * видны с первого кадра, а не после glass.js.
 * Оформление (looks.css): localStorage["ombor.look"], на <html data-look>. Выбор «Тема» действует
 * на любое оформление: у каждого есть светлая и тёмная. В LOOKS — родная тема оформления (в какой
 * его рисовали), она нужна только образцам в настройках.
 */
(function () {
  var KEY = "ombor.theme";
  var LOOK_KEY = "ombor.look";
  /** Оформления и их родная тема. Порядок — порядок в настройках; «ombor» — обычное. */
  var LOOKS = { ombor: null, paper: "light", graphite: "dark", dusk: "dark", midnight: "dark", mint: "light", rishtan: "light", box: "light", ice: "light", business: "light", tape: "light", showcase: "light", iceshowcase: "light" };
  var root = document.documentElement;
  var media = window.matchMedia ? window.matchMedia("(prefers-color-scheme: dark)") : null;
  var listeners = [];

  function read(key) {
    try {
      return localStorage.getItem(key);
    } catch (e) {
      return null;
    }
  }

  /** Выбор человека: light, dark или system. */
  function choice() {
    var value = read(KEY);
    return value === "light" || value === "dark" ? value : "system";
  }

  /** Оформление: одно из LOOKS, по умолчанию «ombor». */
  function look() {
    var value = read(LOOK_KEY);
    return value && Object.prototype.hasOwnProperty.call(LOOKS, value) ? value : "ombor";
  }

  /** Тема, которая сейчас на экране: light или dark. */
  function resolved() {
    var value = choice();
    if (value !== "system") return value;
    return media && media.matches ? "dark" : "light";
  }

  function apply() {
    var theme = resolved();
    var current = look();
    if (root.dataset.theme === theme && root.dataset.look === current) return;
    root.dataset.theme = theme;
    root.dataset.look = current;
    for (var i = 0; i < listeners.length; i++) {
      try {
        listeners[i](theme);
      } catch (e) {
        console.error("theme:", e);
      }
    }
  }

  function set(value) {
    try {
      if (value === "light" || value === "dark") localStorage.setItem(KEY, value);
      else localStorage.removeItem(KEY);
    } catch (e) {
      // Без localStorage тема держится до перезапуска.
    }
    apply();
  }

  function setLook(value) {
    try {
      if (value && value !== "ombor" && Object.prototype.hasOwnProperty.call(LOOKS, value)) localStorage.setItem(LOOK_KEY, value);
      else localStorage.removeItem(LOOK_KEY);
    } catch (e) {
      // Без localStorage оформление держится до перезапуска.
    }
    apply();
  }

  root.dataset.theme = resolved();
  root.dataset.look = look();
  root.classList.add("glass");
  if (read("ombor.glass") === "off") root.dataset.glass = "plain";
  if (read("ombor.motion") === "off") root.dataset.motion = "off";

  if (media) {
    var follow = function () {
      if (choice() === "system") apply();
    };
    if (media.addEventListener) media.addEventListener("change", follow);
    else if (media.addListener) media.addListener(follow);
  }

  window.omborTheme = {
    choice: choice,
    resolved: resolved,
    set: set,
    look: look,
    setLook: setLook,
    /** Оформления по порядку и их родная тема (null у «ombor»: у него обе равноправны). */
    looks: function () {
      return Object.keys(LOOKS).map(function (id) {
        return { id: id, theme: LOOKS[id] };
      });
    },
    /** fn(theme) после каждой смены темы на экране. */
    onChange: function (fn) {
      listeners.push(fn);
    },
  };
})();
