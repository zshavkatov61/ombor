/*
 * Тема: светлая, тёмная или как в системе (по умолчанию). Обычный скрипт в <head>, до стилей
 * и до первого кадра: тема ставится на <html data-theme> сразу, без вспышки чужого цвета.
 * Выбор хранится на этом компьютере: localStorage["ombor.theme"] = "light" | "dark" | "system".
 * «Как в системе» следит за prefers-color-scheme и меняет тему на ходу.
 * Здесь же ранний простой вид: если «Стекло и анимации» выключено, белые (или тёмные) панели
 * видны с первого кадра, а не после glass.js.
 */
(function () {
  var KEY = "ombor.theme";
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

  /** Тема, которая сейчас на экране: light или dark. */
  function resolved() {
    var value = choice();
    if (value !== "system") return value;
    return media && media.matches ? "dark" : "light";
  }

  function apply() {
    var theme = resolved();
    if (root.dataset.theme === theme) return;
    root.dataset.theme = theme;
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

  root.dataset.theme = resolved();
  root.classList.add("glass");
  if (read("ombor.glass") === "off") root.dataset.glass = "plain";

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
    /** fn(theme) после каждой смены темы на экране. */
    onChange: function (fn) {
      listeners.push(fn);
    },
  };
})();
