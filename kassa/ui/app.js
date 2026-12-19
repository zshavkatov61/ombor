// Стекло и анимации: только внешний вид, касса работает и без него (glass.js).
import * as glass from "./glass.js";
// Языки: каталог даёт касса (команда language), русский текст — ключ (i18n.js).
import * as i18n from "./i18n.js";

const { t, tn, unit } = i18n;

const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;

const $ = (id) => document.getElementById(id);
const screen = $("screen");
const dialog = $("dialog");

// --- Мелочи ---

/** h("td", { class: "num" }, "текст", элемент). Текст всегда вставляется как текст. */
function h(tag, props = {}, ...children) {
  const el = document.createElement(tag);
  for (const [key, value] of Object.entries(props)) {
    if (value === undefined || value === null || value === false) continue;
    if (key.startsWith("on")) el.addEventListener(key.slice(2), value);
    else if (key === "value" || key === "checked") el[key] = value;
    else el.setAttribute(key, value === true ? "" : value);
  }
  el.append(...shown(children));
  return el;
}
/** Дети для h() и put(): списки раскрываются, false, null и undefined пропускаются. */
const shown = (children) => children.flat().filter((c) => c !== null && c !== undefined && c !== false);
/** replaceChildren с теми же правилами, что у h(): пустые места не становятся текстом «null». */
const put = (el, ...children) => el.replaceChildren(...shown(children));

const format = (digits) => new Intl.NumberFormat("ru-RU", { maximumFractionDigits: digits });
const moneyFormat = format(2);
const qtyFormat = format(3);
const money = (tiyin) => moneyFormat.format(tiyin / 100);
const qty = (milli) => qtyFormat.format(milli / 1000);
const time = (iso) => new Date(iso).toLocaleString("ru-RU", { day: "2-digit", month: "2-digit", hour: "2-digit", minute: "2-digit" });

/** «1 250,5» в целые тийины или тысячные. null, если это не число. */
function parse(text, places) {
  const clean = String(text).replace(/\s/g, "").replace(",", ".");
  const match = /^(\d{0,10})(?:\.(\d*))?$/.exec(clean);
  if (!match || (!match[1] && !match[2])) return null;
  const fraction = (match[2] || "").replace(/0+$/, "");
  if (fraction.length > places) return null;
  return Number(match[1] || 0) * 10 ** places + Number(fraction.padEnd(places, "0") || 0);
}
/** Цена на количество с округлением половины вверх, как в Rust и на сервере. */
const lineTotal = (price, amount) => Number((BigInt(price) * BigInt(amount) + 500n) / 1000n);

let toastTimer;
function toast(text, bad = false) {
  const el = $("toast");
  const again = !el.hidden;
  el.textContent = text;
  el.className = bad ? "error" : "";
  el.hidden = false;
  glass.toastShown(el, again);
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => glass.toastGone(el, () => (el.hidden = true)), bad ? 7000 : 3000);
}
const fail = (error) => toast(String(error), true);

/** Пока действие выполняется, кнопка недоступна: второй щелчок не пробьёт второй чек. */
async function busy(button, action) {
  if (button?.disabled) return;
  if (button) button.disabled = true;
  try {
    return await action();
  } catch (error) {
    fail(error);
  } finally {
    if (button) button.disabled = false;
  }
}

function openDialog(...content) {
  const wasOpen = dialog.open;
  dialog.replaceChildren(...content);
  if (!dialog.open) dialog.showModal();
  glass.dialogOpened(wasOpen);
  const field = dialog.querySelector("[autofocus]");
  field?.focus();
  field?.select?.();
}
dialog.addEventListener("close", () => {
  // Событие приходит позже close(): если за это время открыли следующее окно
  // (например, «сколько пришло» после нового товара), его не трогаем.
  if (dialog.open) return;
  dialog.replaceChildren();
  $("scan")?.focus();
  // Чек закрыт: теперь можно показать обновление, которое ждало пустой корзины.
  queueMicrotask(drawUpdate);
});

// --- Обновление ---

let askedAbout = "";

function installUpdate() {
  invoke("update_install").then(refresh).catch(fail);
}

/** Обновление не перебивает чек: окна появляются, только когда корзина пуста и нет диалога. */
function drawUpdate() {
  const offer = state.update;
  const box = $("update");
  const top = $("upd");
  top.hidden = !offer || offer.stage === "must";
  if (offer) top.textContent = t("Обновить до {version}", { version: offer.version });
  const idle = !cart.length && !dialog.open;
  const progress = state.updating;
  if (!offer || !(progress || (offer.stage === "must" && idle))) {
    box.hidden = true;
    if (offer?.stage === "ask" && idle && askedAbout !== offer.version) askUpdate(offer);
    return;
  }
  const notes = offer.notes ? h("p", { class: "notes" }, offer.notes) : null;
  const percent = progress?.total ? Math.floor((progress.done * 100) / progress.total) : null;
  box.replaceChildren(h("div", { class: "update-card" },
    h("h1", { id: "update-title" }, progress ? t("Обновление кассы") : t("Обновите кассу")),
    progress
      ? h("p", {}, percent === null ? t("Скачиваю версию {version}…", { version: offer.version }) : percent < 100 ? t("Скачиваю версию {version}: {percent}%", { version: offer.version, percent }) : t("Устанавливаю. Касса закроется и откроется заново."))
      : h("p", {}, t("Версия {version} обязательна, работать без неё нельзя. Чеки и открытая смена сохранятся, после обновления касса откроется сама.", { version: offer.version })),
    progress ? h("progress", { max: 100, value: percent ?? 0, "aria-label": t("Скачано") }) : notes,
    state.update_error ? h("p", { class: "problem", role: "alert" }, state.update_error) : null,
    progress ? null : h("button", { class: "btn primary huge", type: "button", onclick: (e) => busy(e.currentTarget, async () => { await invoke("update_install"); await refresh(); }) }, t("Обновить"))));
  box.hidden = false;
  box.querySelector("button")?.focus();
}

function askUpdate(offer) {
  askedAbout = offer.version;
  openDialog(h("div", { class: "form" },
    h("h2", {}, t("Вышла новая версия кассы")),
    h("p", {}, t("Версия {version}. Обновление займёт пару минут, чеки и смена сохранятся.", { version: offer.version })),
    offer.notes ? h("p", { class: "notes" }, offer.notes) : null,
    h("p", { class: "muted" }, t("Отложить можно один раз, на час. Потом касса попросит обновиться и не откроется без этого.")),
    h("div", { class: "row" },
      h("button", { class: "btn primary", type: "button", autofocus: true, onclick: () => { dialog.close(); installUpdate(); } }, t("Обновить сейчас")),
      h("button", { class: "btn", type: "button", onclick: () => busy(null, async () => { await invoke("update_later"); dialog.close(); toast(t("Напомним через час")); await refresh(); }) }, t("Напомнить через час")))));
}

$("upd").addEventListener("click", () => state.update && askUpdate(state.update));

// --- Состояние и вкладки ---

let state = {};
let tab = "sale";
const tabs = {
  sale: drawSale, order: drawOrder, supply: drawSupply, goods: drawGoods, history: drawHistory, settings: drawSettings,
  receive: drawReceive, docs: drawDocs,
};
// Одна программа: что показать, решает вход. Магазин работает кассой, склад принимает товар.
// Экран товаров у обоих один, у склада вкладка по-прежнему называется «Остатки».
// Подписи — функция: они на языке, выбранном сейчас.
const TABS = () => ({
  store: [["sale", t("Касса")], ["order", t("Заказ со склада")], ["supply", t("Поставки")], ["goods", t("Товары")], ["history", t("Чеки")], ["settings", t("Настройки")]],
  warehouse: [["receive", t("Приход")], ["goods", t("Остатки")], ["docs", t("Приходы")], ["settings", t("Настройки")]],
});
const isWarehouse = () => state.role === "warehouse";
const home = () => (isWarehouse() ? "receive" : "sale");

/** Значки вкладок: видны в оформлениях с меню из значков (looks.css), в обычном скрыты. */
const TAB_ICONS = {
  sale: ["M6 3h12v18l-3-2-3 2-3-2-3 2z", "M9 8h6M9 12h6"],
  order: ["M3 7h11v9H3z", "M14 10h4l3 3v3h-7", "M5.4 18a1.6 1.6 0 1 0 3.2 0a1.6 1.6 0 1 0-3.2 0", "M15.4 18a1.6 1.6 0 1 0 3.2 0a1.6 1.6 0 1 0-3.2 0"],
  supply: ["M4 13l2-8h12l2 8v6H4z", "M4 13h5l1 2h4l1-2h5"],
  goods: ["M3 12V4h8l10 10-8 8z", "M7.5 8.5h.01"],
  history: ["M4 3h16v18H4z", "M8 8h8M8 12h8M8 16h4"],
  settings: ["M12 9a3 3 0 1 0 0 6a3 3 0 1 0 0-6", "M12 2v3M12 19v3M2 12h3M19 12h3M4.9 4.9l2.1 2.1M17 17l2.1 2.1M4.9 19.1L7 17M17 7l2.1-2.1"],
  receive: ["M21 8l-9-5-9 5 9 5 9-5z", "M3 8v8l9 5 9-5V8", "M12 13v8"],
  docs: ["M7 3h8l4 4v14H7z", "M15 3v4h4", "M10 12h6M10 16h6"],
};
function lineIcon(paths) {
  const svg = document.createElementNS(SVG, "svg");
  svg.setAttribute("viewBox", "0 0 24 24");
  svg.setAttribute("aria-hidden", "true");
  for (const d of paths) {
    const path = document.createElementNS(SVG, "path");
    path.setAttribute("d", d);
    svg.append(path);
  }
  return svg;
}

function drawTabs() {
  $("tabs").replaceChildren(...TABS()[isWarehouse() ? "warehouse" : "store"].map(([key, label]) =>
    h("button", { type: "button", "data-tab": key }, h("span", { class: "tab-icon" }, lineIcon(TAB_ICONS[key] || [])), h("span", { class: "tab-label" }, label))));
  markTab();
}

/** Выбранная вкладка подсвечена (aria-current), капля стекла под ней. */
function markTab() {
  for (const button of $("tabs").children) {
    if (button.dataset.tab === tab) button.setAttribute("aria-current", "page");
    else button.removeAttribute("aria-current");
  }
  glass.tabChanged();
}

async function refresh() {
  const before = state;
  state = await invoke("status");
  $("top").hidden = !state.logged_in;
  drawUpdate();
  if (!state.logged_in) {
    if (before.logged_in !== false) drawLogin();
    return;
  }
  drawPlace();
  drawNet();
  if (!before.logged_in || before.role !== state.role) {
    drawTabs();
    show(home());
  }
}

/** Связь с сервером вверху справа: точка и короткая подпись. */
function drawNet() {
  const net = $("net");
  const warehouse = isWarehouse();
  const [errors, unsent] = warehouse ? [state.refused_docs, state.queued_docs] : [state.errors, state.unsent];
  net.className = "link-state" + (errors ? " bad" : !state.online ? " off" : unsent ? " busy" : "");
  $("net-text").textContent = errors
    ? warehouse ? t("Сервер не принял приходов: {count}", { count: errors }) : t("Сервер не принял чеков: {count}", { count: errors })
    : state.online
      ? unsent ? warehouse ? t("Отправляю приходов: {count}", { count: unsent }) : t("Отправляю чеков: {count}", { count: unsent }) : t("На связи")
      : unsent ? t("Нет связи, ждут отправки: {count}", { count: unsent }) : warehouse ? t("Нет связи, приход можно вести") : t("Нет связи, касса работает");
  net.title = state.channel === "ws"
    ? t("Связь по WebSocket: сервер сам сообщает о переменах. Нажмите, чтобы обменяться сейчас")
    : t("Связь по HTTP, запасной канал. Нажмите, чтобы обменяться сейчас");
}

// --- Шапка: место, кассир ---

const SVG = "http://www.w3.org/2000/svg";
/** Значки места, линии 24×24: магазин с навесом и склад с воротами. */
const PLACE_ICONS = {
  store: ["M4.5 10.8V20h15v-9.2", "M3 9.5 5 4.5h14l2 5", "M3 9.5a3 3 0 0 0 6 0a3 3 0 0 0 6 0a3 3 0 0 0 6 0", "M10 20v-4.5h4V20"],
  warehouse: ["M3 20V9.3L12 4l9 5.3V20", "M7 20v-7.5h10V20", "M7 15.5h10", "M7 18h10"],
  // Язык на экране входа: шар с меридианом и экватором.
  globe: ["M12 3a9 9 0 1 0 0 18a9 9 0 1 0 0-18", "M3.6 9h16.8", "M3.6 15h16.8", "M12 3c-2.6 2.6-3.6 5.6-3.6 9s1 6.4 3.6 9", "M12 3c2.6 2.6 3.6 5.6 3.6 9s-1 6.4-3.6 9"],
};
function placeIcon(kind) {
  const svg = document.createElementNS(SVG, "svg");
  svg.setAttribute("viewBox", "0 0 24 24");
  for (const d of PLACE_ICONS[kind]) {
    const path = document.createElementNS(SVG, "path");
    path.setAttribute("d", d);
    svg.append(path);
  }
  return svg;
}

/** Буквы для кружка: первые буквы двух первых слов («Ахмад Каримов» — «АК», «Кассир» — «К»). */
function initials(name) {
  const words = String(name || "").trim().split(/\s+/).filter((w) => /^\p{L}/u.test(w));
  if (!words.length) return String(name || "").trim().slice(0, 1).toUpperCase() || "?";
  return words.slice(0, 2).map((w) => [...w][0]).join("").toUpperCase();
}
/** Оттенок кружка: постоянный для имени. h = h * 31 + код буквы (u32), оттенок — HUES[h % 8]. */
const HUES = [30, 65, 145, 185, 230, 265, 300, 340];
function avatarHue(name) {
  let hash = 0;
  for (const ch of String(name || "").trim()) hash = (Math.imul(hash, 31) + ch.codePointAt(0)) >>> 0;
  return HUES[hash % HUES.length];
}

/** Кружок с буквами имени: новый или уже стоящий в шапке. */
function paintAvatar(el, name) {
  el.textContent = initials(name);
  el.style.setProperty("--avatar-hue", avatarHue(name));
  return el;
}

function drawPlace() {
  const kind = isWarehouse() ? "warehouse" : "store";
  const icon = $("place-icon");
  if (icon.dataset.kind !== kind) {
    icon.dataset.kind = kind;
    icon.replaceChildren(placeIcon(kind));
  }
  $("store").textContent = state.store;
  $("device").textContent = state.device || "";
  $("place").title = [isWarehouse() ? t("Склад «{name}»", { name: state.store }) : t("Магазин «{name}»", { name: state.store }), state.device].filter(Boolean).join(", ");
  const name = state.cashier || "";
  $("cashier-name").textContent = name;
  paintAvatar($("avatar"), name);
  $("cashier").setAttribute("aria-label", name ? t("{name}: профиль", { name }) : t("Профиль"));
}

/** Открывает вкладку; args уходят её экрану (например, какую поставку выбрать). */
function show(name, ...args) {
  tab = name;
  // Старый экран убираем сразу: нажатие не должно попасть в уже закрытую вкладку.
  // Со стеклом он ещё мгновение тает поверх, но нажатий уже не принимает.
  glass.screenChange();
  screen.replaceChildren();
  markTab();
  Promise.resolve(tabs[name](...args)).catch(fail);
}
// Во вкладке значок и подпись: нажатие приходит на них, вкладку ищем от места нажатия вверх.
$("tabs").addEventListener("click", (e) => {
  const button = e.target.closest("[data-tab]");
  if (button) show(button.dataset.tab);
});
$("net").addEventListener("click", (e) =>
  busy(e.currentTarget, async () => {
    try {
      await invoke("sync_now");
      toast(t("Данные обновлены"));
    } finally {
      await refresh();
    }
  })
);

// --- Смена сервера ---

/** Пока идёт смена сервера, окно не закрывается: результат должен быть виден. */
let changingServer = false;
dialog.addEventListener("cancel", (e) => {
  if (changingServer) e.preventDefault();
});

/** Новый адрес сервера. Программа забывает всё, что относится к прежнему, и просит войти заново. */
async function askServer(typed = "") {
  const pending = await invoke("server_pending");
  const lost = [
    pending.shift ? t("открытая смена") : "",
    pending.sales ? t("чеков: {count}", { count: pending.sales }) : "",
    pending.shifts ? t("смен: {count}", { count: pending.shifts }) : "",
    pending.docs ? t("приходов: {count}", { count: pending.docs }) : "",
  ].filter(Boolean);
  const field = h("input", { name: "server", value: typed, required: true, autofocus: true, autocomplete: "off", autocapitalize: "off", spellcheck: "false", inputmode: "url", placeholder: "https://…" });
  const force = h("input", { type: "checkbox", name: "force" });
  const problem = h("p", { class: "problem", role: "alert" });
  const button = h("button", { class: "btn primary", type: "submit" }, t("Сменить и выйти"));
  const cancel = h("button", { class: "btn", type: "button", onclick: () => dialog.close() }, t("Отмена"));
  openDialog(h("form", {
    class: "form",
    onsubmit: (e) => {
      e.preventDefault();
      problem.textContent = "";
      busy(button, async () => {
        // Пока окно было открыто, что-то могло уйти на сервер или появиться: проверяем заново.
        const now = await invoke("server_pending");
        const lostNow = now.sales + now.shifts + now.docs + (now.shift ? 1 : 0);
        if (lostNow && !force.checked) {
          if (!lost.length) return askServer(field.value);
          problem.textContent = t("Отметьте, что неотправленное можно удалить, или дождитесь связи с сервером");
          return;
        }
        changingServer = true;
        cancel.disabled = true;
        try {
          await invoke("change_server", { server: field.value, force: force.checked });
          // Заявка на склад и чек собирались из каталога прежнего сервера.
          cart = [];
          discount = 0;
          draft.warehouse = null;
          draft.items.clear();
          draft.uuid = crypto.randomUUID();
          changingServer = false;
          dialog.close();
          toast(t("Сервер сменён. Войдите заново"));
          await refresh();
          // refresh() не перерисовывает вход, если вход уже был открыт: перерисовываем сами,
          // иначе форма отправит логин на прежний сервер.
          if (!state.logged_in) drawLogin();
        } catch (error) {
          problem.textContent = error;
        } finally {
          changingServer = false;
          cancel.disabled = false;
        }
      });
    },
  },
    h("h2", {}, t("Сменить сервер")),
    h("p", { class: "muted" }, t("Программа выйдет и удалит с компьютера каталог, остатки и историю этого сервера. На сервере останется только то, что уже отправлено. Копия данных сохранится в папке программы.")),
    h("p", {}, t("Сейчас: {server}", { server: state.server || t("не задан") })),
    h("label", { class: "field" }, h("span", {}, t("Новый адрес сервера")), field, h("small", {}, t("Например, https://ombor.mintora.uz"))),
    lost.length
      ? h("label", { class: "check" }, force, t("Удалить и всё равно сменить сервер: {what}", { what: lost.join(", ") }))
      : null,
    pending.shift ? h("p", { class: "muted" }, t("Лучше сначала закрыть смену: тогда она уйдёт на прежний сервер.")) : null,
    pending.draft ? h("p", { class: "muted" }, t("Черновик прихода тоже удалится (строк: {count}).", { count: pending.draft })) : null,
    problem,
    h("div", { class: "row" }, button, cancel)));
}

// --- Вход ---

function drawLogin() {
  const problem = h("p", { class: "problem", role: "alert" }, state.denied || "");
  const button = h("button", { class: "btn primary huge", type: "submit" }, t("Войти"));
  const form = h("form", {
    class: "form",
    onsubmit: (e) => {
      e.preventDefault();
      problem.textContent = "";
      busy(button, async () => {
        const { server, username, password, device } = Object.fromEntries(new FormData(form));
        try {
          await invoke("login", { server, username, password, device });
          await refresh();
        } catch (error) {
          problem.textContent = error;
        }
      });
    },
  },
    // Адрес запоминается при первом входе; сменить его можно ссылкой «сменить» или в настройках.
    state.server
      ? h("input", { type: "hidden", name: "server", value: state.server })
      : h("label", { class: "field" },
          h("span", {}, t("Адрес сервера")),
          h("input", { name: "server", required: true, autofocus: true, autocomplete: "off", autocapitalize: "off", spellcheck: "false", inputmode: "url", placeholder: "https://…" }),
          h("small", {}, t("Его выдают вместе с логином"))),
    h("label", { class: "field" }, h("span", {}, t("Логин магазина или склада")), h("input", { name: "username", autocomplete: "off", required: true, autofocus: !!state.server })),
    h("label", { class: "field" }, h("span", {}, t("Пароль")), h("input", { name: "password", type: "password", required: true })),
    state.device
      ? h("input", { type: "hidden", name: "device", value: state.device })
      : h("label", { class: "field" }, h("span", {}, t("Название этого компьютера")), h("input", { name: "device", maxlength: 100, placeholder: t("Например, Касса 1 или Склад 1") })),
    state.server
      ? h("p", { class: "muted" }, t("Сервер {server}", { server: state.server }), " ", h("button", { class: "btn small", type: "button", onclick: () => askServer().catch(fail) }, t("сменить")))
      : null,
    deviceNumber(),
    problem,
    button
  );
  const title = !state.store ? t("Вход в Ombor") : isWarehouse() ? t("Склад «{name}»", { name: state.store }) : t("Касса магазина «{name}»", { name: state.store });
  // Язык — в углу экрана входа: выбрать его можно до входа.
  const language = h("label", { class: "lang-pick", title: t("Язык") }, placeIcon("globe"), languageSelect({ "aria-label": t("Язык") }));
  screen.replaceChildren(h("div", { class: "login" }, language, h("div", { class: "center" }, h("h1", {}, title), form)));
  form.querySelector("[autofocus]").focus();
}

/**
 * Номер компьютера (device_uuid) на входе: по нему компьютер находят в админке, например чтобы
 * перенести его в другое место. Щелчок по номеру выделяет его целиком, «скопировать» кладёт в буфер.
 */
function deviceNumber() {
  if (!state.device_uuid) return null;
  const number = h("span", { class: "device-number" }, state.device_uuid);
  const copy = async () => {
    try {
      await navigator.clipboard.writeText(state.device_uuid);
      toast(t("Номер скопирован"));
    } catch {
      getSelection().selectAllChildren(number);
    }
  };
  return h("p", { class: "muted device-line" }, h("span", {}, t("Номер компьютера")),
    h("span", { class: "device-row" }, number, h("button", { class: "btn small", type: "button", onclick: copy }, t("скопировать"))));
}

// --- Касса ---

/**
 * Раскладка экрана продажи по оформлению: «Лента» — чек лентой, карточка товара и цифры;
 * «Витрина» и «Ледяная витрина» — плитки товаров по категориям и короткий чек; остальные — таблица.
 */
const SALE_LAYOUTS = { tape: "tape", showcase: "showcase", iceshowcase: "showcase" };
const saleLayout = () => SALE_LAYOUTS[document.documentElement.dataset.look] || "standard";
/** Как нарисован экран продажи сейчас: при смене оформления он перерисовывается, чек остаётся. */
let saleDrawnAs = null;

let cart = [];
let discount = 0;
/** Способ оплаты, выбранный на экране продажи (наличные по умолчанию, после чека снова они). */
let payWay = "cash";

const gross = () => cart.reduce((sum, line) => sum + lineTotal(line.product.price, line.qty), 0);
const total = () => Math.max(gross() - discount, 0);

/** Сканер печатает как клавиатура. При русской раскладке буквы кода маркировки приходят кириллицей. */
function fixLayout(code) {
  if (!/^01\d{14}/.test(code) || !/[а-яё№]/i.test(code)) return code;
  const ru = 'йцукенгшщзхъфывапролджэячсмитьбю.ЙЦУКЕНГШЩЗХЪФЫВАПРОЛДЖЭЯЧСМИТЬБЮ,ёЁ"№;:?';
  const en = "qwertyuiop[]asdfghjkl;'zxcvbnm,./QWERTYUIOP{}ASDFGHJKL:\"ZXCVBNM<>?`~@#$^&";
  return [...code].map((c) => (ru.includes(c) ? en[ru.indexOf(c)] : c)).join("");
}

function addToCart(product, mark = "", amount = 1000) {
  if (product.is_marked) {
    if (!mark) return toast(t("«{name}»: отсканируйте квадратный код маркировки", { name: product.name }), true);
    if (cart.some((line) => line.mark === mark)) return toast(t("Этот код маркировки уже в чеке"), true);
    cart.push(focusLine = { product, qty: 1000, mark });
  } else {
    const line = cart.find((l) => l.product.id === product.id);
    if (line) line.qty += amount;
    else cart.push({ product, qty: amount, mark: "" });
    focusLine = line || cart[cart.length - 1];
  }
  drawCart();
}

function drawSale() {
  if (!state.shift) return drawShiftOpen();
  let hits = [];
  let active = 0;
  let turn = 0;
  let timer;
  const list = h("ul", { class: "hits", role: "listbox", hidden: true });
  const input = h("input", { id: "scan", type: "search", autocomplete: "off", spellcheck: "false", placeholder: t("Сканируйте товар или введите название"), "aria-label": t("Товар") });

  const reset = () => { input.value = ""; hits = []; turn++; clearTimeout(timer); list.hidden = true; };
  /** «3*код» добавляет сразу три штуки */
  const split = () => {
    const match = /^(\d+(?:[.,]\d+)?)\*(.*)$/.exec(input.value.trim());
    return match ? { amount: parse(match[1], 3) || 1000, text: match[2] } : { amount: undefined, text: input.value.trim() };
  };
  const take = (product, mark) => { const { amount } = split(); reset(); addToCart(product, mark, amount); input.focus(); };
  const drawHits = () => {
    list.replaceChildren(
      ...hits.map((p, i) =>
        h("li", { role: "option", "aria-selected": String(i === active), onmousedown: (e) => { e.preventDefault(); take(p); } },
          h("span", {}, p.name),
          h("span", { class: "num " + (p.stock <= 0 ? "minus" : "muted") }, `${qty(p.stock)} ${unit(p.unit)}`),
          h("span", { class: "num" }, money(p.price)))
      ),
      ...(hits.length ? [] : [h("li", { class: "muted" }, t("Такого товара нет"))])
    );
    list.hidden = false;
    list.children[active]?.scrollIntoView({ block: "nearest" });
  };
  const load = async () => {
    const mine = ++turn;
    const { text } = split();
    if (!text) { hits = []; list.hidden = true; return; }
    const found = await invoke("search", { text });
    if (mine !== turn) return;
    hits = found;
    active = 0;
    drawHits();
  };
  input.addEventListener("input", () => { clearTimeout(timer); timer = setTimeout(() => load().catch(fail), 120); });
  input.addEventListener("blur", () => (list.hidden = true));
  input.addEventListener("keydown", async (e) => {
    if (e.key === "Escape") return reset();
    if ((e.key === "ArrowDown" || e.key === "ArrowUp") && hits.length) {
      e.preventDefault();
      active = (active + (e.key === "ArrowDown" ? 1 : hits.length - 1)) % hits.length;
      return drawHits();
    }
    if (e.key !== "Enter") return;
    e.preventDefault();
    const { text, amount } = split();
    if (!text) return;
    const chosen = !list.hidden && active > 0 ? hits[active] : null;
    if (chosen) return take(chosen);
    // Сканер может прочитать следующий товар раньше, чем придёт ответ, поэтому поле чистим сразу.
    reset();
    try {
      const found = await invoke("scan", { code: fixLayout(text) });
      if (found) return addToCart(found.product, found.mark, amount);
      const similar = await invoke("search", { text });
      if (similar.length === 1) return addToCart(similar[0], "", amount);
      if (!similar.length) return toast(t("Не найдено: {text}", { text }), true);
      if (!input.value) { input.value = text; hits = similar; active = 0; drawHits(); }
    } catch (error) { fail(error); }
  });

  const layout = saleLayout();
  saleDrawnAs = layout;
  const finder = h("div", { class: "finder" }, input, list);
  if (layout === "tape") {
    screen.replaceChildren(h("div", { class: "till tape-till" }, finder,
      h("div", { class: "tape-body" }, h("aside", { class: "tape", id: "cart" }), h("section", { class: "focus", id: "focus" })),
      h("section", { class: "tape-bar", id: "totals" })));
  } else if (layout === "showcase") {
    screen.replaceChildren(h("div", { class: "till showcase-till" },
      h("div", { class: "left" }, finder, h("div", { class: "cats", id: "cats", role: "group", "aria-label": t("Категории") }), h("div", { class: "shelf", id: "shelf" })),
      h("aside", { class: "right", id: "totals" })));
    drawShelf().catch(fail);
  } else {
    screen.replaceChildren(
      h("div", { class: "till" },
        h("div", { class: "left" },
          h("div", { class: "cart-head" }, h("strong", {}, state.store), h("span", { class: "muted" }, state.device)),
          finder, h("div", { class: "list", id: "cart" })),
        h("aside", { class: "right", id: "totals" })));
  }
  drawCart();
  input.focus();
}

// --- Витрина: категории и плитки товаров («Витрина», «Ледяная витрина») ---

/** Выбранная категория витрины (null — все). */
let shelfCategory = null;

async function drawShelf() {
  const [categories, products] = await Promise.all([invoke("categories"), invoke("shelf", { category: shelfCategory })]);
  const cats = $("cats");
  const box = $("shelf");
  if (!cats || !box) return;
  // Цвет плитки — по категории (место в списке, а не номер): так полку видно издалека.
  const tint = new Map(categories.map((c, i) => [c.id, i % 5]));
  const chip = (id, label) => h("button", { type: "button", class: "cat", "aria-pressed": String(shelfCategory === id), "data-tint": id === null ? "" : String(tint.get(id)),
    onclick: () => { shelfCategory = id; drawShelf().catch(fail); } }, h("span", { class: "dot", "aria-hidden": "true" }), label);
  cats.replaceChildren(chip(null, t("Все")), ...categories.map((c) => chip(c.id, c.name)));
  box.replaceChildren(...products.map((p) => h("button", { type: "button", class: "tile-card", "data-id": p.id, "data-tint": tint.has(p.category) ? String(tint.get(p.category)) : "",
    onclick: () => pickTile(p) },
    h("span", { class: "tile-name" }, p.name),
    h("span", { class: "tile-foot" },
      h("span", { class: "tile-price" }, p.whole ? money(p.price) : t("{price} сум за {unit}", { price: money(p.price), unit: unit(p.unit) })),
      h("small", { class: p.stock <= 0 ? "minus" : "muted" }, t("Осталось {qty}", { qty: `${qty(p.stock)} ${unit(p.unit)}` }))),
    h("span", { class: "tile-badge", "aria-hidden": "true" }))),
    ...(products.length ? [] : [h("p", { class: "muted" }, t("Ничего не нашлось"))]));
  markShelf();
}

/** Значок количества на плитках товаров, которые уже в чеке. */
function markShelf() {
  for (const tile of document.querySelectorAll("#shelf .tile-card")) {
    const lines = cart.filter((l) => String(l.product.id) === tile.dataset.id);
    const amount = lines.reduce((sum, l) => sum + l.qty, 0);
    tile.querySelector(".tile-badge").textContent = lines.length ? `×${qty(amount)}` : "";
    tile.classList.toggle("in-cart", lines.length > 0);
  }
}

/** Плитка: штучный товар сразу в чек, весовой — сначала спросить сколько, маркированный — сканером. */
function pickTile(product) {
  if (product.is_marked) return toast(t("«{name}»: отсканируйте квадратный код маркировки", { name: product.name }), true);
  if (product.whole) return addToCart(product);
  askSaleAmount(product, (amount) => addToCart(product, "", amount));
}

function askSaleAmount(product, then, current = 1000) {
  const field = h("input", { inputmode: "decimal", value: qty(current), autofocus: true, required: true, "aria-label": t("Количество, {unit}", { unit: unit(product.unit) }) });
  const problem = h("p", { class: "problem", role: "alert" });
  openDialog(h("form", { class: "form", onsubmit: (e) => {
    e.preventDefault();
    const amount = parse(field.value, 3);
    if (!amount || (product.whole && amount % 1000)) {
      problem.textContent = product.whole ? t("Нужно целое число больше нуля") : t("Нужно число больше нуля");
      return field.select();
    }
    dialog.close();
    then(amount);
  } },
    h("h2", {}, product.name),
    h("label", { class: "field" }, h("span", {}, t("Количество, {unit}", { unit: unit(product.unit) })), field),
    problem,
    h("div", { class: "row" }, h("button", { class: "btn primary", type: "submit" }, t("Добавить")), h("button", { class: "btn", type: "button", onclick: () => dialog.close() }, t("Отмена")))));
  field.select();
}

// --- Общие части итога: смена сверху, кнопки чека ---

function shiftRow() {
  return h("div", { class: "shift-row" },
    h("span", { class: "barcode", "aria-hidden": "true" }),
    h("span", { class: "muted" }, t("Смена №{number}", { number: state.shift.number })),
    h("button", { class: "btn small", type: "button", onclick: askShiftClose }, t("Закрыть смену")));
}
const clearCart = () => { cart = []; drawCart(); $("scan").focus(); };
const payWith = (way) => () => { payWay = way; askPayment(); };

/**
 * − количество + у строки чека, одинаково у всех оформлений: штучный товар по одной штуке, весовой
 * по 0,1. Меньше шага не бывает: убрать — кнопкой. У маркированного количество не меняется.
 * field: что между кнопками.
 */
function stepper(line, field) {
  const name = line.product.name;
  const stepBy = line.product.whole ? 1000 : 100;
  const button = (sign, label) => h("button", { class: "step", type: "button", disabled: !!line.mark, "aria-label": label, onclick: () => {
    line.qty = Math.max(stepBy, line.qty + sign * stepBy);
    focusLine = line;
    drawCart();
    $("scan").focus();
  } }, sign < 0 ? "−" : "+");
  return h("span", { class: "stepper" }, button(-1, t("Меньше: {name}", { name })), field, button(1, t("Больше: {name}", { name })));
}

/** «Витрина»: короткий чек справа — название, под ним − количество + и сумма; итог и оплата ниже. */
function drawShowcaseCart() {
  const rows = cart.map((line, i) => {
    const name = line.product.name;
    return h("div", { class: "mini-line" + (i === cart.length - 1 ? " last" : "") },
      h("span", { class: "mini-name" }, name),
      stepper(line, h("button", { class: "mini-qty", type: "button", disabled: !!line.mark, "aria-label": t("Количество: {name}", { name }),
        onclick: () => askSaleAmount(line.product, (amount) => { line.qty = amount; focusLine = line; drawCart(); }, line.qty) }, line.product.whole ? qty(line.qty) : `${qty(line.qty)} ${unit(line.product.unit)}`)),
      h("span", { class: "mini-sum" }, money(lineTotal(line.product.price, line.qty))),
      h("button", { class: "btn small remove", type: "button", "aria-label": t("Убрать {name}", { name }), onclick: () => { cart.splice(i, 1); drawCart(); } },
        h("span", { class: "remove-icon" }, lineIcon(["M6 6l12 12M18 6L6 18"])), h("span", { class: "remove-label" }, t("Убрать"))));
  });
  const scrolled = $("cart")?.scrollTop ?? 0;
  $("totals").replaceChildren(
    shiftRow(),
    h("div", { class: "mini-head" },
      h("span", {}, h("strong", {}, t("Чек")), " ", h("span", { class: "muted" }, tn(cart.length, "{n} позиция|{n} позиции|{n} позиций"))),
      h("span", { class: "row" },
        h("button", { class: "btn small", type: "button", disabled: !cart.length, onclick: askDiscount }, t("Скидка")),
        h("button", { class: "btn small", type: "button", disabled: !cart.length, onclick: clearCart }, t("Очистить чек")))),
    h("div", { class: "mini-list", id: "cart" }, ...(rows.length ? rows : [h("p", { class: "muted" }, t("Чек пуст. Отсканируйте первый товар."))])),
    h("div", { class: "due" }, h("span", { class: "muted" }, t("К оплате, сум")), h("b", {}, money(total()))),
    h("button", { class: "btn primary huge", type: "button", id: "pay", disabled: !cart.length, onclick: askPayment }, t("Оплата"), " ", h("kbd", {}, "F9")));
  showLine($("cart"), scrolled, rows);
  markShelf();
  glass.cartDrawn(rows, cart, $("totals").querySelector(".due b"));
}

/** Чек после перерисовки стоит там же, где стоял, и видна строка, которую тронули последней. */
function showLine(box, scrolled, rows) {
  box.scrollTop = scrolled;
  rows[cart.indexOf(focusLine)]?.scrollIntoView({ block: "nearest" });
}

/** «Лента»: строка, которую тронули последней (пробили или выбрали), крупно; цифры для количества. */
let focusLine = null;
let pad = "";

function drawTape() {
  const line = cart.includes(focusLine) ? focusLine : cart[cart.length - 1];
  focusLine = line || null;
  const rows = cart.map((l) => h("button", { type: "button", class: "tape-line" + (l === line ? " on" : ""), onclick: () => { focusLine = l; pad = ""; drawCart(); } },
    h("span", { class: "tape-name" }, l.product.name),
    h("span", { class: "tape-row" }, h("span", { class: "muted" }, `${money(l.product.price)} × ${qty(l.qty)} ${unit(l.product.unit)}`), h("b", {}, money(lineTotal(l.product.price, l.qty))))));
  $("cart").replaceChildren(
    h("div", { class: "tape-head" }, h("strong", {}, state.store), h("span", {}, state.device), shiftRow()),
    ...(rows.length ? rows : [h("p", { class: "muted tape-empty" }, t("Чек пуст. Отсканируйте первый товар."))]),
    h("div", { class: "tape-foot" },
      h("span", {}, h("span", {}, t("Позиций")), h("span", {}, String(cart.length))),
      h("span", {}, h("span", {}, t("Скидка")), h("span", {}, discount ? `−${money(discount)}` : "0")),
      h("span", { class: "tape-total" }, h("span", {}, t("Итого")), h("span", {}, money(total())))));
  const focus = $("focus");
  if (!line) {
    focus.replaceChildren(h("div", { class: "blank" }, h("p", {}, t("Чек пуст. Отсканируйте первый товар.")), h("p", {}, t("Чтобы пробить несколько штук, введите 3* и отсканируйте."))));
  } else {
    const stepBy = line.product.whole ? 1000 : 100;
    const step = (sign) => () => { line.qty = Math.max(stepBy, line.qty + sign * stepBy); pad = ""; drawCart(); };
    const apply = () => {
      const amount = parse(pad, 3);
      if (!amount || (line.product.whole && amount % 1000)) return toast(line.product.whole ? t("Нужно целое число больше нуля") : t("Нужно число больше нуля"), true);
      line.qty = amount;
      pad = "";
      drawCart();
    };
    const key = (k) => h("button", { type: "button", class: "key", "aria-label": k === "⌫" ? t("Стереть") : k, onclick: () => {
      pad = k === "⌫" ? pad.slice(0, -1) : k === "," ? (pad.includes(",") || line.product.whole ? pad : (pad || "0") + ",") : (pad + k).replace(/^0(?=\d)/, "");
      drawCart();
    } }, k);
    focus.replaceChildren(
      h("div", { class: "focus-card" },
        h("span", { class: "muted" }, t("Последний товар")),
        h("h2", {}, line.product.name),
        h("span", { class: "muted" }, t("{price} сум за {unit}", { price: money(line.product.price), unit: unit(line.product.unit) })),
        h("div", { class: "big-step" },
          h("button", { type: "button", class: "step", disabled: !!line.mark, "aria-label": t("Меньше: {name}", { name: line.product.name }), onclick: step(-1) }, "−"),
          h("span", { class: "big-qty" }, h("b", {}, qty(line.qty)), h("small", {}, unit(line.product.unit))),
          h("button", { type: "button", class: "step plus", disabled: !!line.mark, "aria-label": t("Больше: {name}", { name: line.product.name }), onclick: step(1) }, "+")),
        h("div", { class: "focus-foot" },
          h("span", {}, t("Сумма"), " ", h("b", {}, money(lineTotal(line.product.price, line.qty)))),
          h("button", { class: "btn small danger", type: "button", onclick: () => { cart.splice(cart.indexOf(line), 1); focusLine = null; drawCart(); } }, t("Убрать из чека")))),
      h("div", { class: "keypad" },
        h("span", { class: "muted" }, t("Количество")),
        h("output", { class: "pad-value" }, pad || qty(line.qty)),
        h("div", { class: "keys" }, ...["7", "8", "9", "4", "5", "6", "1", "2", "3", ",", "0", "⌫"].map(key)),
        h("button", { class: "btn primary wide", type: "button", disabled: !pad || !!line.mark, onclick: apply }, t("Поставить количество"))));
  }
  $("totals").replaceChildren(
    h("div", { class: "due" }, h("span", { class: "muted" }, t("К оплате, сум")), h("b", {}, money(total())),
      h("span", { class: "row" },
        h("button", { class: "btn small", type: "button", disabled: !cart.length, onclick: askDiscount }, t("Скидка")),
        h("button", { class: "btn small", type: "button", disabled: !cart.length, onclick: clearCart }, t("Очистить чек")))),
    h("div", { class: "tape-pay" },
      h("button", { class: "btn primary huge", type: "button", id: "pay", disabled: !cart.length, onclick: payWith("cash") }, t("Наличными"), " ", h("kbd", {}, "F9")),
      h("button", { class: "btn", type: "button", disabled: !cart.length, onclick: payWith("card") }, t("Картой")),
      h("button", { class: "btn", type: "button", disabled: !cart.length, onclick: payWith("mixed") }, t("Вместе"))));
  $("cart").querySelector(".tape-line.on")?.scrollIntoView({ block: "nearest" });
  glass.cartDrawn(rows, cart, $("totals").querySelector(".due b"));
}

function drawCart() {
  // «Лента» и «Витрина» рисуют чек по-своему; их экран узнаётся по своим частям.
  const own = (saleDrawnAs === "tape" && $("focus")) || (saleDrawnAs === "showcase" && $("shelf"));
  if (own) {
    discount = cart.length ? Math.min(discount, gross()) : 0;
    return saleDrawnAs === "tape" ? drawTape() : drawShowcaseCart();
  }
  const box = $("cart");
  if (!box) return;
  discount = Math.min(discount, gross());
  const scrolled = box.scrollTop;
  let rows = [];
  if (!cart.length) {
    discount = 0;
    box.replaceChildren(h("div", { class: "blank" }, h("p", {}, t("Чек пуст. Отсканируйте первый товар.")), h("p", {}, t("Чтобы пробить несколько штук, введите 3* и отсканируйте."))));
  } else {
    rows = cart.map((line, i) => {
      const sum = h("td", { class: "num" }, money(lineTotal(line.product.price, line.qty)));
      const field = h("input", {
        class: "qty", inputmode: "decimal", value: qty(line.qty), disabled: !!line.mark, "aria-label": t("Количество: {name}", { name: line.product.name }),
        onfocus: (e) => e.target.select(),
        onkeydown: (e) => (e.key === "Enter" || e.key === "Escape") && $("scan").focus(),
        onchange: (e) => {
          const value = parse(e.target.value, 3);
          if (!value || (line.product.whole && value % 1000)) toast(line.product.whole ? t("Нужно целое число больше нуля") : t("Нужно число больше нуля"), true);
          else line.qty = value;
          focusLine = line;
          drawCart();
        },
      });
      const short = line.product.stock < line.qty;
      const name = line.product.name;
      return h("tr", { class: i === cart.length - 1 ? "last" : null },
        h("td", { class: "tile-cell" }, h("span", { class: "tile", "aria-hidden": "true", style: `--tile-hue: ${avatarHue(name)}` }, name.trim().charAt(0).toUpperCase())),
        h("td", { class: "name-cell" }, h("span", { class: "line-name" }, name),
          h("small", { class: "per" }, t("{price} сум за {unit}", { price: money(line.product.price), unit: unit(line.product.unit) })),
          short && h("small", { class: "minus" }, t("По учёту осталось {qty}", { qty: `${qty(line.product.stock)} ${unit(line.product.unit)}` })), line.mark && h("small", {}, t("Маркировка отсканирована"))),
        h("td", { class: "num price-cell" }, money(line.product.price)),
        h("td", { class: "num qty-cell" },
          stepper(line, field),
          h("span", { class: "unit" }, ` ${unit(line.product.unit)}`)),
        sum,
        h("td", { class: "num" }, h("button", { class: "btn small remove", type: "button", "aria-label": t("Убрать {name}", { name }), onclick: () => { cart.splice(i, 1); drawCart(); $("scan").focus(); } },
          h("span", { class: "remove-icon" }, lineIcon(["M6 6l12 12M18 6L6 18"])), h("span", { class: "remove-label" }, t("Убрать")))));
    });
    box.replaceChildren(
      h("table", {},
        h("thead", {}, h("tr", {}, h("th", { class: "tile-cell" }), h("th", {}, t("Товар")), h("th", { class: "num price-cell" }, t("Цена")), h("th", { class: "num" }, t("Количество")), h("th", { class: "num" }, t("Сумма")), h("th", {}))),
        h("tbody", {}, rows)));
    showLine(box, scrolled, rows);
  }
  $("totals").replaceChildren(
    // Смена и её закрытие — наверху, подальше от «Оплаты»: промахнуться нельзя.
    h("div", { class: "shift-row" },
      h("span", { class: "barcode", "aria-hidden": "true" }),
      h("span", { class: "muted" }, t("Смена №{number}", { number: state.shift.number })),
      h("button", { class: "btn small", type: "button", onclick: askShiftClose }, t("Закрыть смену"))),
    h("dl", { class: "sum" },
      h("div", {}, h("dt", {}, t("Позиций")), h("dd", {}, String(cart.length))),
      h("div", {}, h("dt", {}, t("Сумма")), h("dd", {}, money(gross()))),
      h("div", {}, h("dt", {}, t("Скидка")), h("dd", {}, discount ? `−${money(discount)}` : "0"))),
    h("div", { class: "row" },
      h("button", { class: "btn", type: "button", disabled: !cart.length, onclick: askDiscount }, t("Скидка")),
      h("button", { class: "btn", type: "button", disabled: !cart.length, onclick: () => { cart = []; drawCart(); $("scan").focus(); } }, t("Очистить чек"))),
    // Способ оплаты прямо на экране: в окне оплаты он уже выбран. Виден не во всех оформлениях.
    h("div", { class: "pay-way choice", role: "group", "aria-label": t("Способ оплаты") },
      ...[["cash", t("Наличные")], ["card", t("Карта")], ["mixed", t("Вместе")]].map(([value, label]) =>
        h("button", { type: "button", "aria-pressed": String(payWay === value), onclick: (e) => {
          payWay = value;
          for (const b of e.currentTarget.parentNode.children) b.setAttribute("aria-pressed", String(b === e.currentTarget));
        } }, label))),
    h("div", { class: "due" }, h("span", { class: "muted" }, t("К оплате, сум")), h("b", {}, money(total()))),
    h("button", { class: "btn primary huge", type: "button", id: "pay", disabled: !cart.length, onclick: askPayment }, t("Оплата"), " ", h("kbd", {}, "F9")));
  // Новая строка или новое количество вздрагивают, сумма к оплате тоже.
  glass.cartDrawn(rows, cart, $("totals").querySelector(".due b"));
}

function askDiscount() {
  let percent = true;
  const field = h("input", { autofocus: true, inputmode: "decimal", "aria-label": t("Размер скидки") });
  const choice = (label, value) => h("button", { type: "button", "aria-pressed": String(percent === value), onclick: (e) => {
    percent = value;
    for (const b of e.currentTarget.parentNode.children) b.setAttribute("aria-pressed", String(b === e.currentTarget));
    field.focus();
  } }, label);
  openDialog(h("form", { class: "form", onsubmit: (e) => {
    e.preventDefault();
    const value = parse(field.value || "0", 2);
    const amount = value === null ? null : percent ? Math.round((gross() * value) / 10000) : value;
    if (amount === null || amount > gross()) return toast(t("Скидка не может быть больше суммы чека"), true);
    discount = amount;
    dialog.close();
    drawCart();
  } }, h("h2", {}, t("Скидка на чек")), h("div", { class: "choice" }, choice(t("В процентах"), true), choice(t("В сумах"), false)), field,
    h("button", { class: "btn primary", type: "submit" }, t("Применить"))));
}

function askPayment() {
  if (!cart.length || dialog.open) return;
  const due = total();
  let way = payWay;
  const cashField = h("input", { inputmode: "decimal", "aria-label": t("Получено наличными"), placeholder: money(due) });
  const cardField = h("input", { inputmode: "decimal", "aria-label": t("Картой") });
  const body = h("div", { class: "form" });
  const change = h("div", { class: "due" });
  const button = h("button", { class: "btn primary huge", type: "submit" }, t("Пробить чек"));

  const amounts = () => {
    const card = way === "card" ? due : way === "cash" ? 0 : parse(cardField.value || "0", 2);
    if (card === null || card > due) return null;
    const cash = due - card;
    const given = way === "card" ? 0 : cashField.value ? parse(cashField.value, 2) : cash;
    return given === null ? null : { card, cash, given };
  };
  const count = () => {
    const a = amounts();
    const left = a && a.given - a.cash;
    change.replaceChildren(h("span", { class: "muted" }, !a ? t("Проверьте суммы") : left < 0 ? t("Не хватает, сум") : t("Сдача, сум")), h("b", {}, a ? money(Math.abs(left)) : "—"));
    button.disabled = !a || left < 0;
  };
  const quick = [5000, 10000, 50000, 100000, 200000].map((note) => Math.ceil(due / (note * 100)) * note * 100);
  const draw = () => {
    const parts = [];
    if (way === "mixed") parts.push(h("label", { class: "field" }, h("span", {}, t("Картой")), cardField));
    if (way !== "card") {
      parts.push(h("label", { class: "field" }, h("span", {}, t("Получено наличными")), cashField));
      if (way === "cash") parts.push(h("div", { class: "row" }, [...new Set(quick)].filter((v) => v > due).slice(0, 4).map((v) =>
        h("button", { class: "btn", type: "button", onclick: () => { cashField.value = money(v); count(); button.focus(); } }, money(v)))));
      parts.push(change);
    } else parts.push(h("p", {}, t("Проведите оплату на терминале, затем пробейте чек.")));
    body.replaceChildren(...parts);
    count();
    (way === "card" ? button : way === "mixed" ? cardField : cashField).focus();
  };
  cashField.addEventListener("input", count);
  cardField.addEventListener("input", count);
  const choice = (label, value) => h("button", { type: "button", "aria-pressed": String(way === value), onclick: (e) => {
    way = value;
    for (const b of e.currentTarget.parentNode.children) b.setAttribute("aria-pressed", String(b === e.currentTarget));
    draw();
  } }, label);

  openDialog(h("form", { class: "form", onsubmit: (e) => {
    e.preventDefault();
    const a = amounts();
    if (!a) return;
    busy(button, async () => {
      try {
        const lines = cart.map((l) => ({ product: l.product.id, qty: l.qty, mark: l.mark }));
        const result = await invoke("sell", { cart: { lines, discount, card: a.card, given: a.given, expected_total: due } });
        cart = [];
        discount = 0;
        payWay = "cash";
        showDone(result);
        drawCart();
        refresh();
      } catch (error) {
        // Цена могла обновиться, пока чек был открыт: показываем кассиру новые цены.
        await updatePrices();
        dialog.close();
        throw error;
      }
    });
  } }, h("div", { class: "due" }, h("span", { class: "muted" }, t("К оплате, сум")), h("b", {}, money(due))),
    h("div", { class: "choice" }, choice(t("Наличные"), "cash"), choice(t("Карта"), "card"), choice(t("Вместе"), "mixed")), body, button));
  draw();
}

async function updatePrices() {
  const all = new Map();
  for (const line of cart) for (const p of await invoke("search", { text: line.product.name })) all.set(p.id, p);
  for (const line of cart) line.product = all.get(line.product.id) || line.product;
  drawCart();
}

function showDone({ receipt, print_error }) {
  const back = receipt.given - receipt.cash;
  openDialog(h("div", { class: "form" },
    h("h2", {}, receipt.kind === "sale" ? t("Чек №{number} пробит", { number: receipt.number }) : t("Возврат №{number} оформлен", { number: receipt.number })),
    h("div", { class: "due" }, h("span", { class: "muted" }, receipt.kind === "sale" ? t("Сдача, сум") : receipt.card ? t("Верните на карту, сум") : t("Отдайте покупателю, сум")), h("b", {}, money(receipt.kind === "sale" ? back : receipt.total))),
    print_error && h("p", { class: "problem" }, t("Чек сохранён, но не напечатан. {error}", { error: print_error })),
    print_error && h("button", { class: "btn", type: "button", onclick: (e) => busy(e.currentTarget, () => invoke("reprint", { uuid: receipt.uuid }).then(() => toast(t("Напечатано")))) }, t("Напечатать ещё раз")),
    h("button", { class: "btn primary huge", type: "button", autofocus: true, onclick: () => dialog.close() }, receipt.kind === "sale" ? t("Следующий покупатель") : t("Готово"))));
}

// --- Смена ---

function drawShiftOpen() {
  // Обычно в ящике осталось столько, сколько насчитали при закрытии прошлой смены.
  const field = h("input", { name: "cash", inputmode: "decimal", value: String((state.last_cash ?? 0) / 100), autofocus: true });
  const button = h("button", { class: "btn primary huge", type: "submit" }, t("Открыть смену"));
  screen.replaceChildren(h("div", { class: "center" }, h("h1", {}, t("Смена закрыта")), h("form", { class: "form", onsubmit: (e) => {
    e.preventDefault();
    busy(button, async () => { await invoke("open_shift", { cash: field.value || "0" }); await refresh(); show("sale"); });
  } }, h("label", { class: "field" }, h("span", {}, t("Наличных в кассе сейчас, сум")), field), button)));
  field.focus();
  field.select();
}

async function askShiftClose() {
  if (cart.length) return toast(t("Сначала пробейте или очистите чек"), true);
  await refresh();
  const s = state.shift;
  const field = h("input", { inputmode: "decimal", autofocus: true, required: true });
  const button = h("button", { class: "btn primary huge", type: "submit" }, t("Закрыть смену"));
  const row = (name, value) => h("div", {}, h("dt", {}, name), h("dd", {}, value));
  openDialog(h("form", { class: "form", onsubmit: (e) => {
    e.preventDefault();
    busy(button, async () => {
      const { shift, print_error } = await invoke("close_shift", { cash: field.value });
      const difference = shift.closing_cash - shift.expected_cash;
      dialog.close();
      await refresh();
      show("sale");
      const sum = money(Math.abs(difference));
      const result = !difference ? t("касса сошлась") : difference > 0 ? t("излишек {sum} сум", { sum }) : t("недостача {sum} сум", { sum });
      const printed = print_error ? " " + t("Отчёт не напечатан: {error}", { error: print_error }) : "";
      toast(t("Смена №{number} закрыта, {result}.", { number: shift.number, result }) + printed, !!print_error || difference < 0);
    });
  } }, h("h2", {}, t("Смена №{number}", { number: s.number })),
    h("dl", { class: "sum" }, row(t("Чеков"), String(s.sales)), row(t("Наличными"), money(s.cash_sales)), row(t("Картой"), money(s.card_sales)), row(t("Возвраты"), money(s.cash_returns + s.card_returns)), row(t("Должно быть наличных"), money(s.expected_cash))),
    h("label", { class: "field" }, h("span", {}, t("Пересчитайте наличные, сум")), field), button));
}

// --- Заказ со склада ---

const draft = { warehouse: null, items: new Map(), uuid: crypto.randomUUID() };

async function drawOrder() {
  const warehouses = await invoke("warehouses").catch((e) => (fail(e), []));
  if (tab !== "order") return;
  if (!warehouses.length) {
    // Склад подключают в кабинете или админке; сервер сообщает об этом сам, а кнопка
    // забирает список сразу, если касса была без связи или событие не дошло.
    const again = h("button", { class: "btn", type: "button", onclick: () => busy(again, async () => { await invoke("sync_now"); if (tab === "order") await drawOrder(); }) }, t("Проверить ещё раз"));
    return screen.replaceChildren(h("div", { class: "blank", id: "order-empty" }, h("p", {}, t("К магазину не подключён ни один склад. Это делает компания в веб-кабинете или администратор.")), again));
  }
  if (!warehouses.some((w) => w.id === draft.warehouse)) { draft.warehouse = warehouses[0].id; draft.items.clear(); }
  const goods = h("tbody");
  const chosen = h("section");
  const input = h("input", { type: "search", placeholder: t("Название или штрихкод"), "aria-label": t("Поиск на складе"), oninput: () => load().catch(fail) });

  const load = async () => {
    const rows = await invoke("warehouse_goods", { warehouse: draft.warehouse, text: input.value });
    goods.replaceChildren(...rows.map((p) => h("tr", { class: "pick", onclick: () => { if (!draft.items.has(p.id)) draft.items.set(p.id, { ...p, qty: 1000 }); drawDraft(p.id); } },
      h("td", {}, p.name), h("td", { class: "num" }, `${qty(p.there)} ${unit(p.unit)}`), h("td", { class: "num " + (p.here <= 0 ? "minus" : "") }, qty(p.here)))));
    if (!rows.length) goods.replaceChildren(h("tr", {}, h("td", { colspan: 3, class: "muted" }, t("На складе такого нет"))));
  };
  const drawDraft = (focus) => {
    const items = [...draft.items.values()];
    const comment = h("input", { maxlength: 300, "aria-label": t("Комментарий для склада"), placeholder: t("Комментарий для склада") });
    const button = h("button", { class: "btn primary", type: "button", onclick: () => busy(button, async () => {
      const wrong = items.find((i) => !i.qty || (i.whole && i.qty % 1000));
      if (wrong) throw t("«{name}»: проверьте количество", { name: wrong.name });
      const sent = await invoke("order", { uuid: draft.uuid, warehouse: draft.warehouse, items: Object.fromEntries(items.map((i) => [i.id, i.qty])), comment: comment.value });
      draft.items.clear();
      draft.uuid = crypto.randomUUID();
      toast(t("Заявка №{number} отправлена на склад", { number: sent.number }));
      show("supply", sent.id);
    }) }, t("Отправить заявку"));
    chosen.replaceChildren(h("h2", {}, t("Заявка")), items.length
      ? h("div", { class: "form" }, h("table", {}, h("tbody", {}, items.map((i) => h("tr", {}, h("td", {}, i.name),
          h("td", { class: "num" }, h("input", { class: "qty", id: `order-${i.id}`, inputmode: "decimal", value: qty(i.qty), "aria-label": t("Заказать: {name}", { name: i.name }), onfocus: (e) => e.target.select(), oninput: (e) => (i.qty = parse(e.target.value, 3)) }), ` ${unit(i.unit)}`),
          h("td", { class: "num" }, h("button", { class: "btn small remove", type: "button", "aria-label": t("Убрать {name}", { name: i.name }), onclick: () => { draft.items.delete(i.id); drawDraft(); } }, t("Убрать"))))))), comment, h("div", {}, button))
      : h("p", { class: "muted" }, t("Нажмите на товар слева, чтобы добавить его в заявку.")));
    if (focus) $(`order-${focus}`)?.focus();
  };
  const select = h("select", { "aria-label": t("Склад"), onchange: (e) => { draft.warehouse = Number(e.target.value); draft.items.clear(); drawDraft(); load().catch(fail); } },
    warehouses.map((w) => h("option", { value: String(w.id), selected: w.id === draft.warehouse }, w.name)));
  screen.replaceChildren(h("div", { class: "split" },
    h("section", {}, h("div", { class: "bar" }, select, input), h("table", {}, h("thead", {}, h("tr", {}, h("th", {}, t("Товар")), h("th", { class: "num" }, t("На складе")), h("th", { class: "num" }, t("У нас")))), goods)),
    chosen));
  drawDraft();
  load().catch(fail);
}

// --- Поставки ---

/**
 * Что открыто во вкладке поставок: выбранная поставка, идущая проверка и как дописать её
 * отложенное сохранение (flush), прежде чем открыть проверку снова.
 */
const supply = { selected: null, checking: null, flush: null };
/** Отметки расхождения, как на сервере. Меньше отгруженного: недостача, брак или не тот товар. */
const PROBLEMS = () => ({ short: t("Недостача"), damaged: t("Брак"), wrong: t("Не тот товар"), extra: t("Лишнее") });
const LESS = ["short", "damaged", "wrong"];
/** Количество с сервера («2.500») в тысячных; пусто считается нулём. */
const milli = (text) => parse(text ?? "0", 3) ?? 0;
/** Разница со знаком: «−2 шт», «+0,5 кг». */
const signed = (diff, label) => `${diff < 0 ? "−" : "+"}${qty(Math.abs(diff))} ${unit(label)}`;

/** Строки списка с клавиатуры: Enter открывает, стрелки переходят к соседней (follow: сразу открывают её). */
const rowKeys = (follow, above) => (e) => {
  if (e.key === "Enter") { e.preventDefault(); return e.currentTarget.click(); }
  if (e.key !== "ArrowDown" && e.key !== "ArrowUp") return;
  e.preventDefault();
  const next = e.key === "ArrowDown" ? e.currentTarget.nextElementSibling : e.currentTarget.previousElementSibling;
  if (!next) return e.key === "ArrowUp" && above?.();
  next.focus();
  if (follow) next.click();
};

/**
 * Заявки и поставки магазина. Приехавшая поставка открывается проверкой.
 * auto: сразу открыть поставку, которая ждёт приёмки (при входе во вкладку).
 */
async function drawSupply(selected, auto = true) {
  supply.checking = null;
  screen.replaceChildren(h("div", { class: "blank" }, h("p", {}, t("Загружаю…"))));
  let list;
  try {
    list = (await invoke("transfers")).transfers;
  } catch (error) {
    if (tab === "supply") screen.replaceChildren(h("div", { class: "blank" }, h("p", {}, t("{error}. Поставки можно принять, когда появится интернет.", { error })), h("button", { class: "btn", type: "button", onclick: () => drawSupply(selected, auto) }, t("Попробовать ещё раз"))));
    return;
  } finally {
    refresh();
  }
  if (tab !== "supply") return;
  if (!list.length) return screen.replaceChildren(h("div", { class: "blank" }, h("p", {}, t("Заявок и поставок ещё не было.")), h("button", { class: "btn", type: "button", onclick: () => show("order") }, t("Заказать со склада"))));
  const details = h("section");
  const waits = (transfer) => transfer.incoming && transfer.status === "shipped";
  const rows = list.map((transfer) => h("tr", {
    class: "pick", tabindex: "0", onkeydown: rowKeys(false),
    onclick: (e) => {
      rows.forEach((r) => r.classList.toggle("on", r === e.currentTarget));
      supply.selected = transfer.id;
      if (waits(transfer)) openCheck(transfer).catch(fail);
      else drawTransfer(details, transfer);
    } },
    h("td", {}, t("№{number}", { number: transfer.number }), h("small", {}, time(transfer.created_at))),
    h("td", {}, transfer.partner),
    h("td", {}, h("span", { class: `tag ${transfer.status}` }, transfer.status_label), transfer.unsettled > 0 && h("span", { class: "tag error" }, t("Есть расхождения")))));
  screen.replaceChildren(h("div", { class: "split wide" }, h("section", {}, h("table", {}, h("tbody", {}, rows))), details));
  const index = Math.max(selected ? list.findIndex((transfer) => transfer.id === selected) : list.findIndex(waits), 0);
  // Вернулись из проверки: открыть её снова значило бы не выпустить кассира из неё.
  if (!auto && waits(list[index])) {
    rows[index].classList.add("on");
    supply.selected = list[index].id;
    details.replaceChildren(h("div", { class: "blank" }, h("p", {}, t("Поставка ждёт проверки. Нажмите на неё, чтобы начать или продолжить: посчитанное хранится на этом компьютере."))));
  } else rows[index].click();
  rows[index].focus();
}

/** Поставка, которую уже не проверяют: заявка, принятая (с расхождениями), отменённая. */
function drawTransfer(details, transfer) {
  const amount = (v) => (v === null || v === undefined ? "" : qtyFormat.format(v));
  const received = transfer.status === "received";
  const cancel = h("button", { class: "btn", type: "button", onclick: () => busy(cancel, async () => {
    const done = await invoke("cancel_transfer", { id: transfer.id });
    toast(t("Заявка отменена"));
    drawSupply(done.id);
  }) }, t("Отменить заявку"));
  // Недостачу решает отправитель: склад или, если отправлял магазин, компания в кабинете.
  const decision = (i) => i.settled_label || (LESS.includes(i.problem) && !i.settled
    ? h("span", { class: "tag requested" }, transfer.incoming ? t("ждёт решения склада") : t("ждёт решения в кабинете"))
    : "");
  const head = received
    ? [h("th", {}, t("Товар")), h("th", { class: "num" }, t("Отгружено")), h("th", { class: "num" }, t("Принято")), h("th", {}, t("Расхождение")), h("th", {}, t("Комментарий")), h("th", {}, transfer.incoming ? t("Решение склада") : t("Решение"))]
    : [h("th", {}, t("Товар")), h("th", { class: "num" }, t("Заказано")), h("th", { class: "num" }, t("Отгружено")), h("th", { class: "num" }, t("Принято"))];
  const line = (i) => {
    if (!received) return h("tr", {}, h("td", {}, i.name, h("small", {}, unit(i.unit))), h("td", { class: "num" }, amount(i.requested)), h("td", { class: "num" }, amount(i.shipped)), h("td", { class: "num" }, amount(i.received)));
    const diff = milli(i.received) - milli(i.shipped);
    return h("tr", {},
      h("td", {}, i.name, h("small", {}, unit(i.unit))),
      h("td", { class: "num" }, amount(i.shipped)),
      h("td", { class: "num" }, amount(i.received)),
      h("td", {}, i.problem_label || "", diff ? h("small", { class: diff < 0 ? "minus" : "more" }, signed(diff, i.unit)) : null),
      h("td", {}, i.note || ""),
      h("td", {}, decision(i)));
  };
  put(details,
    h("h2", {}, t("№{number}", { number: transfer.number }), " ", h("span", { class: `tag ${transfer.status}` }, transfer.status_label), transfer.unsettled > 0 && h("span", { class: "tag error" }, t("Есть расхождения"))),
    h("dl", { class: "facts" }, h("dt", {}, transfer.incoming ? t("Откуда") : t("Куда")), h("dd", {}, transfer.partner), h("dt", {}, t("Создано")), h("dd", {}, time(transfer.created_at)),
      ...(transfer.comment ? [h("dt", {}, t("Комментарий")), h("dd", {}, transfer.comment)] : []), ...(transfer.reject_reason ? [h("dt", {}, t("Причина отказа")), h("dd", {}, transfer.reject_reason)] : []),
      ...(transfer.receive_note ? [h("dt", {}, t("Комментарий к приёмке")), h("dd", {}, transfer.receive_note)] : [])),
    h("table", {}, h("thead", {}, h("tr", {}, head)), h("tbody", {}, transfer.items.map(line))),
    transfer.incoming && transfer.unsettled > 0 ? h("p", { class: "muted", style: "margin-top:var(--space-md)" }, t("Склад решит, что делать с недостачей: вернуть товар себе на остаток или списать как потерю.")) : null,
    transfer.incoming && transfer.status === "requested" ? h("div", { class: "row", style: "margin-top:var(--space-md)" }, cancel) : null);
}

/** Приехавшая поставка: проверка с того места, где остановились. */
async function openCheck(transfer) {
  // Ушли из проверки и сразу вернулись: сначала дописываем то, что ещё не сохранилось.
  await supply.flush?.();
  const saved = await invoke("supply_check", { id: transfer.id }).catch(() => null);
  if (tab !== "supply" || supply.selected !== transfer.id) return;
  drawCheck(transfer, saved);
}

/**
 * Проверка поставки перед приёмкой. Кассир считает товар сканером («3*» перед кодом — сразу три)
 * или вводит количество руками. «Принять» — сколько годного товара кладут на остаток; если не
 * сходится с отгруженным, выбирают почему. Ход проверки сохраняется на компьютере.
 */
function drawCheck(transfer, saved) {
  supply.checking = transfer.id;
  const marks = new Set(Array.isArray(saved?.marks) ? saved.marks : []);
  const input = h("input", { id: "scan", type: "search", autocomplete: "off", spellcheck: "false", placeholder: t("Сканируйте товар из поставки, чтобы посчитать"), "aria-label": t("Товар из поставки") });
  const note = h("input", { maxlength: 300, autocomplete: "off", value: typeof saved?.note === "string" ? saved.note : "", "aria-label": t("Комментарий к приёмке") });
  const progress = h("p", { role: "status" });
  const rest = h("button", { class: "btn wide", type: "button" }, t("Остальное сходится"));
  const accept = h("button", { id: "accept", class: "btn primary huge", type: "button" }, t("Принять товар"));
  let timer;
  let saving = Promise.resolve();
  /** Есть несохранённые перемены; после приёмки (closed) проверку больше не пишем. */
  let dirty = false;
  let closed = false;

  const data = () => ({
    lines: Object.fromEntries(lines.map((l) => [l.item.id, { qty: l.got, kind: l.kind, note: l.comment.value }])),
    note: note.value,
    marks: [...marks],
  });
  /** Сохраняет сразу, если есть что. Записи идут по очереди: старая не перезапишет новую. */
  const saveNow = () => {
    clearTimeout(timer);
    if (closed || !dirty) return saving;
    dirty = false;
    const snapshot = data();
    saving = saving.then(() => invoke("supply_check_save", { id: transfer.id, data: snapshot })).catch(fail);
    return saving;
  };
  const save = () => { dirty = true; clearTimeout(timer); timer = setTimeout(saveNow, 500); };
  supply.flush = saveNow;

  const count = () => {
    const done = lines.filter((l) => l.got !== null && !l.bad);
    const off = done.filter((l) => l.got !== l.shipped).length;
    progress.textContent = t("Проверено {done} из {total} · расхождений: {off}", { done: done.length, total: lines.length, off });
    accept.disabled = done.length < lines.length;
    rest.disabled = !lines.some((l) => l.got === null && !l.bad);
  };
  const drawProblem = (line) => {
    if (line.got === null) return line.cell.replaceChildren();
    const diff = line.got - line.shipped;
    if (!diff) return line.cell.replaceChildren(h("span", { class: "muted" }, t("сходится")));
    const shown = h("span", { class: diff < 0 ? "minus" : "more" }, signed(diff, line.item.unit));
    if (diff > 0) return line.cell.replaceChildren(h("span", { class: "diff" }, PROBLEMS().extra, shown));
    const choice = h("select", {
      "aria-label": t("Расхождение: {name}", { name: line.item.name }),
      onchange: (e) => { line.kind = line.less = e.target.value; count(); save(); saveNow(); },
    }, LESS.map((kind) => h("option", { value: kind, selected: kind === line.kind }, PROBLEMS()[kind])));
    line.cell.replaceChildren(h("span", { class: "diff" }, choice, shown));
  };
  /** Меньше отгруженного — выбранная отметка (сначала недостача), больше — лишнее. */
  const changed = (line) => {
    if (line.got !== null) {
      const diff = line.got - line.shipped;
      line.kind = diff < 0 ? line.less : diff > 0 ? "extra" : "";
    }
    drawProblem(line);
    count();
    save();
  };
  const take = (line, value) => {
    line.got = value;
    line.bad = false;
    line.field.value = qty(value);
    line.field.removeAttribute("aria-invalid");
    changed(line);
  };
  /** Количество руками. Пустое поле — строку ещё не проверили. */
  const typed = (line) => {
    const text = line.field.value.trim();
    const value = text ? parse(text, 3) : null;
    // Длинное число — штрихкод, который сканер напечатал в строку: количество не трогаем.
    const code = /^\d{8,}$/.test(text);
    line.bad = code || (!!text && (value === null || (line.item.whole === true && value % 1000 !== 0)));
    if (!code) line.got = line.bad ? null : value;
    if (line.bad) line.field.setAttribute("aria-invalid", "true");
    else line.field.removeAttribute("aria-invalid");
    changed(line);
  };
  const next = (line) => lines[lines.indexOf(line) + 1];

  const lines = transfer.items.map((i) => {
    const was = saved?.lines?.[i.id] || {};
    const line = { item: i, shipped: milli(i.shipped), got: Number.isInteger(was.qty) && was.qty >= 0 ? was.qty : null, less: LESS.includes(was.kind) ? was.kind : "short", kind: "", bad: false, cell: h("td") };
    if (line.got !== null) line.kind = line.got < line.shipped ? line.less : line.got > line.shipped ? "extra" : "";
    line.field = h("input", {
      class: "qty", inputmode: "decimal", autocomplete: "off", placeholder: "—", value: line.got === null ? "" : qty(line.got), "aria-label": t("Принять: {name}", { name: i.name }),
      onfocus: (e) => e.target.select(),
      oninput: () => typed(line),
      onchange: () => saveNow(),
      onkeydown: (e) => {
        if (e.key === "Escape") return input.focus();
        if (e.key !== "Enter") return;
        e.preventDefault();
        const text = line.field.value.trim();
        if (/^\d{8,}$/.test(text)) {
          line.field.value = line.got === null ? "" : qty(line.got);
          typed(line);
          input.focus();
          return scanned(text);
        }
        (next(line)?.field ?? input).focus();
      },
    });
    // Enter на «Сходится» переходит к следующей строке: всю поставку можно пройти с клавиатуры.
    line.same = h("button", { class: "btn small", type: "button", onclick: () => {
      take(line, line.shipped);
      (next(line)?.same ?? (accept.disabled ? input : accept)).focus();
    } }, t("Сходится"));
    line.comment = h("input", {
      class: "note", maxlength: 300, autocomplete: "off", value: typeof was.note === "string" ? was.note : "", "aria-label": t("Комментарий: {name}", { name: i.name }),
      oninput: () => save(),
      onchange: () => saveNow(),
      onkeydown: (e) => {
        if (e.key === "Escape") return input.focus();
        if (e.key === "Enter") { e.preventDefault(); (next(line)?.field ?? input).focus(); }
      },
    });
    line.row = h("tr", {},
      h("td", {}, i.name, h("small", {}, unit(i.unit))),
      h("td", { class: "num" }, qty(line.shipped)),
      h("td", { class: "num" }, h("span", { class: "take" }, line.field, line.same)),
      line.cell,
      h("td", {}, line.comment));
    return line;
  });

  /** Скан или название товара: строка поставки получает ещё amount (без него — одну штуку). */
  const scanned = async (text, amount = 0) => {
    let found;
    try {
      found = await invoke("scan", { code: fixLayout(text) });
    } catch (error) {
      return fail(error);
    }
    if (tab !== "supply" || supply.checking !== transfer.id) return;
    let line;
    let whole;
    if (found) {
      const same = lines.filter((l) => l.item.product === found.product.id);
      if (!same.length) return toast(t("{name}: этого товара нет в поставке", { name: found.product.name }), true);
      line = same.find((l) => l.got === null || l.got < l.shipped) || same[0];
      whole = found.product.whole;
      if (found.mark) {
        // Код маркировки один на штуку: тот же код второй раз не считается.
        if (marks.has(found.mark)) return toast(t("Этот код маркировки уже посчитан"), true);
        marks.add(found.mark);
        amount = 1000;
      }
    } else {
      // Товар без штрихкода находят по названию среди строк поставки.
      const words = text.toLowerCase().split(/\s+/);
      const like = lines.filter((l) => words.every((w) => l.item.name.toLowerCase().includes(w)));
      if (like.length !== 1) return toast(like.length ? t("«{text}»: подходит несколько товаров, уточните", { text }) : t("Не найдено: {text}", { text }), true);
      line = like[0];
      whole = line.item.whole !== false;
    }
    line.row.scrollIntoView({ block: "nearest" });
    // Весовой товар взвешивают: курсор встаёт в его строку.
    if (!amount && !whole) return line.field.focus();
    const add = amount || 1000;
    if (whole && add % 1000) return toast(t("«{name}» считается целыми: {unit}", { name: line.item.name, unit: unit(line.item.unit) }), true);
    const before = line.got ?? 0;
    take(line, before + add);
    line.row.classList.remove("hit");
    void line.row.offsetWidth;
    line.row.classList.add("hit");
    if (before <= line.shipped && line.got > line.shipped) toast(t("{name}: уже больше, чем отгружено", { name: line.item.name }), true);
  };
  input.addEventListener("keydown", (e) => {
    if (e.key === "Escape") { input.value = ""; return; }
    if (e.key !== "Enter") return;
    e.preventDefault();
    // «3*код» считает сразу три, как на кассе.
    const match = /^(\d+(?:[.,]\d+)?)\*(.*)$/.exec(input.value.trim());
    const amount = match ? parse(match[1], 3) || 1000 : 0;
    const text = (match ? match[2] : input.value).trim();
    // Сканер может прочитать следующий товар раньше ответа, поэтому поле чистим сразу.
    input.value = "";
    if (text) scanned(text, amount);
  });
  note.addEventListener("input", save);
  note.addEventListener("change", () => saveNow());

  rest.addEventListener("click", () => {
    const empty = lines.filter((l) => l.got === null && !l.bad);
    if (!empty.length) return;
    const n = empty.length;
    openDialog(h("div", { class: "form" },
      h("h2", {}, tn(n, "Отметить {n} непроверенную строку как «сходится»?|Отметить {n} непроверенные строки как «сходится»?|Отметить {n} непроверенных строк как «сходится»?")),
      h("p", { class: "muted" }, t("В них встанет столько, сколько отгрузил склад.")),
      h("div", { class: "row" },
        h("button", { class: "btn primary", type: "button", autofocus: true, onclick: () => { empty.forEach((l) => take(l, l.shipped)); saveNow(); dialog.close(); } }, t("Отметить")),
        h("button", { class: "btn", type: "button", onclick: () => dialog.close() }, t("Отмена")))));
  });

  const send = async () => {
    const quantities = {};
    const problems = {};
    for (const l of lines) {
      quantities[l.item.id] = l.got;
      const kind = l.got === l.shipped ? "" : l.kind;
      const memo = l.comment.value.trim();
      if (kind || memo) problems[l.item.id] = { kind, note: memo };
    }
    // Отложенное сохранение не должно прийти после того, как приёмка сотрёт проверку.
    clearTimeout(timer);
    closed = true;
    await saving;
    try {
      const done = await invoke("receive", { id: transfer.id, quantities, problems, note: note.value });
      if (dialog.open) dialog.close();
      supply.checking = null;
      toast(Object.values(problems).some((p) => p.kind) ? t("Товар принят, расхождения ушли складу") : t("Товар принят на остаток"));
      drawSupply(done.id);
    } catch (error) {
      closed = false;
      saveNow();
      throw error;
    }
  };
  accept.addEventListener("click", () => {
    if (lines.some((l) => l.got === null || l.bad)) return toast(t("Сначала проверьте все строки"), true);
    const off = lines.filter((l) => l.got !== l.shipped);
    if (!off.length) return busy(accept, send);
    openDialog(h("div", { class: "form" },
      h("h2", {}, t("Принять с расхождениями?")),
      h("ul", { class: "problems" }, off.map((l) => h("li", {}, `${PROBLEMS()[l.kind]}: ${l.item.name} — ${qty(Math.abs(l.got - l.shipped))} ${unit(l.item.unit)}`))),
      h("p", { class: "muted" }, t("Склад увидит расхождения и решит, что с ними делать.")),
      h("div", { class: "row" },
        h("button", { class: "btn primary", type: "button", autofocus: true, onclick: (e) => busy(e.currentTarget, () => send().catch((error) => { dialog.close(); throw error; })) }, t("Принять с расхождениями")),
        h("button", { class: "btn", type: "button", onclick: () => dialog.close() }, t("Вернуться к проверке")))));
  });

  const back = h("button", { class: "btn small", type: "button", onclick: () => busy(null, async () => {
    await saveNow();
    supply.checking = null;
    await drawSupply(transfer.id, false);
  }) }, t("← Все поставки"));
  const restart = h("button", { class: "btn small", type: "button", onclick: () => openDialog(h("div", { class: "form" },
    h("h2", {}, t("Начать проверку заново?")),
    h("p", {}, t("Всё, что посчитали и отметили в этой поставке, сотрётся.")),
    h("div", { class: "row" },
      h("button", { class: "btn primary", type: "button", autofocus: true, onclick: () => {
        marks.clear();
        note.value = "";
        for (const l of lines) {
          Object.assign(l, { got: null, bad: false, less: "short", kind: "" });
          l.field.value = "";
          l.field.removeAttribute("aria-invalid");
          l.comment.value = "";
          drawProblem(l);
        }
        count();
        save();
        saveNow();
        dialog.close();
      } }, t("Начать заново")),
      h("button", { class: "btn", type: "button", onclick: () => dialog.close() }, t("Отмена"))))) }, t("Начать заново"));

  screen.replaceChildren(h("div", { class: "till inspect" },
    h("div", { class: "left" },
      h("div", { class: "head" }, back, h("h2", {}, t("Проверка поставки №{number}", { number: transfer.number }))),
      h("div", { class: "finder" }, input),
      h("p", { class: "muted" }, t("«Принять» — сколько годного товара кладёте на остаток. Брак и чужой товар не считайте: если не сходится, выберите почему.")),
      h("div", { class: "list" }, h("table", {},
        h("thead", {}, h("tr", {}, h("th", {}, t("Товар")), h("th", { class: "num" }, t("Отгружено")), h("th", { class: "num" }, t("Принять")), h("th", {}, t("Расхождение")), h("th", {}, t("Комментарий")))),
        h("tbody", {}, lines.map((l) => l.row))))),
    h("aside", { class: "right" },
      h("dl", { class: "facts" }, h("dt", {}, t("Откуда")), h("dd", {}, transfer.partner), h("dt", {}, t("Создано")), h("dd", {}, time(transfer.created_at)),
        ...(transfer.comment ? [h("dt", {}, t("Комментарий")), h("dd", {}, transfer.comment)] : [])),
      progress,
      rest,
      h("label", { class: "field" }, h("span", {}, t("Комментарий к приёмке")), note),
      h("p", { class: "muted" }, t("Посчитанное сохраняется на этом компьютере: можно прерваться и вернуться позже.")),
      h("div", { class: "due" }, accept, h("p", { class: "muted" }, t("F9: принять, F2: к сканеру")), restart))));
  lines.forEach((l) => drawProblem(l));
  count();
  input.focus();
}

// --- Товары ---

/** Подсказки причин в окнах «Добавить» и «Списать»; можно написать и свою. */
const REASONS = () => ({
  add: [t("Нашёлся при пересчёте"), t("Вернули без чека"), t("Ошибка в приходе")],
  writeoff: [t("Брак"), t("Порча"), t("Истёк срок"), t("Недостача при пересчёте")],
});

/** Товары и остатки. Работает без связи, из базы на компьютере; менять остаток можно только на связи. */
async function drawGoods() {
  const shop = !isWarehouse();
  const input = h("input", { id: "scan", type: "search", autocomplete: "off", spellcheck: "false", placeholder: t("Название, артикул или штрихкод"), "aria-label": t("Поиск товара"), onfocus: (e) => e.target.select() });
  const body = h("tbody");
  const more = h("p", { class: "muted", hidden: true }, t("Показаны первые 60, уточните поиск"));
  const empty = () => h("div", { class: "blank" }, h("p", {}, t("Выберите товар в списке или отсканируйте его.")));
  const details = h("section", {}, empty());
  let rows = [];
  let shown = null;
  /** По какому тексту показан список: стрелка вниз не должна открыть строку прежнего поиска. */
  let listed = null;
  let turn = 0;
  let timer;

  const open = async (id) => {
    shown = id;
    for (const r of rows) r.classList.toggle("on", r.dataset.id === String(id));
    const card = await invoke("product_info", { id });
    if (shown !== id || tab !== "goods") return;
    // Остаток в строке списка тот же, что в карточке, и после изменения тоже.
    const row = rows.find((r) => r.dataset.id === String(id));
    if (row) row.replaceChildren(...cells(card));
    // Удалённый товар уходит из списка, справа снова подсказка.
    const removed = () => { shown = null; input.value = ""; details.replaceChildren(empty()); load().then(() => input.focus()).catch(fail); };
    drawCard(details, card, () => open(id).catch(fail), removed);
  };
  const cells = (p) => [
    h("td", {}, p.name, p.sku ? h("small", {}, p.sku) : null),
    shop && h("td", { class: "num" }, money(p.price)),
    h("td", { class: "num muted" }, p.minimum ? `${qty(p.minimum)} ${unit(p.unit)}` : "—"),
    h("td", { class: "num " + (isLow(p) ? "minus" : "") }, `${qty(p.stock)} ${unit(p.unit)}`)].filter(Boolean);
  const fill = (found) => {
    rows = found.map((p) => h("tr", { class: "pick", tabindex: "0", "data-id": p.id, onkeydown: rowKeys(true, () => input.focus()), onclick: () => open(p.id).catch(fail) },
      ...cells(p)));
    body.replaceChildren(...(rows.length ? rows : [h("tr", {}, h("td", { colspan: 4, class: "muted" }, t("Ничего не нашлось")))]));
    more.hidden = found.length < 60;
    for (const r of rows) r.classList.toggle("on", r.dataset.id === String(shown));
  };
  const load = async () => {
    const mine = ++turn;
    const text = input.value;
    const found = await invoke("search", { text });
    if (mine !== turn || tab !== "goods") return false;
    fill(found);
    listed = text;
    return true;
  };
  input.addEventListener("input", () => { clearTimeout(timer); timer = setTimeout(() => load().catch(fail), 120); });
  input.addEventListener("keydown", async (e) => {
    if (e.key === "ArrowDown") {
      e.preventDefault();
      clearTimeout(timer);
      if (listed !== input.value && !(await load().catch((error) => fail(error)))) return;
      rows[0]?.focus();
      return rows[0]?.click();
    }
    if (e.key === "Escape" && input.value) { input.value = ""; return load().catch(fail); }
    if (e.key !== "Enter") return;
    e.preventDefault();
    const text = input.value.trim();
    if (!text) return;
    clearTimeout(timer);
    const mine = ++turn;
    try {
      // Штрихкод или артикул открывает свой товар, название — первый из найденных.
      const found = await invoke("scan", { code: fixLayout(text) });
      const list = found ? [found.product] : await invoke("search", { text });
      if (mine !== turn || tab !== "goods") return;
      fill(list);
      listed = input.value;
      if (!list.length) return toast(t("Не найдено: {text}", { text }), true);
      input.select();
      await open(list[0].id);
    } catch (error) { fail(error); }
  });
  // «Новый товар»: окно как на складе; цифры из поиска — готовый штрихкод.
  const create = h("button", { class: "btn", type: "button", onclick: () => {
    const text = input.value.trim();
    askNewProduct(/^\d{6,}$/.test(text) ? text : "", (product) => {
      input.value = product.name;
      load().then(() => open(product.id)).catch(fail);
    }, true);
  } }, t("Новый товар"));
  screen.replaceChildren(h("div", { class: "split" },
    h("section", {}, h("div", { class: "bar" }, input, create),
      h("table", {}, h("thead", {}, h("tr", {}, h("th", {}, t("Товар")), shop && h("th", { class: "num" }, t("Цена")), h("th", { class: "num" }, t("Минимум")), h("th", { class: "num" }, t("Здесь")))), body), more),
    details));
  input.focus();
  await load();
}

/** Товара мало: его нет или осталось не больше минимума (Product::is_low в ядре). */
const isLow = (p) => p.stock <= 0 || (p.minimum > 0 && p.stock <= p.minimum);

/** Остаток и минимум рядом, под ними полоска: насколько остаток далёк от минимума. */
function levelBlock(card, changed) {
  const low = isLow(card);
  const amount = (value) => `${qty(value)} ${unit(card.unit)}`;
  const scale = Math.max(card.stock, card.minimum, 1) * 1.25;
  const state = !card.minimum ? t("Минимум не задан") : !low ? t("Хватает") : isWarehouse() ? t("Мало: пора заказать у поставщика") : t("Мало: пора заказать со склада");
  return h("div", { class: "level" + (card.minimum ? (low ? " low" : " enough") : "") },
    h("div", { class: "level-head" },
      h("div", {}, h("span", {}, t("Здесь")), h("b", { class: low ? "minus" : "" }, amount(card.stock))),
      h("div", {}, h("span", {}, t("Минимум здесь")), h("b", {}, card.minimum ? amount(card.minimum) : t("не задан"))),
      h("button", { class: "btn", type: "button", onclick: (e) => busy(e.currentTarget, () => askMinimum(card, changed)) }, card.minimum ? t("Изменить минимум") : t("Задать минимум"))),
    h("div", { class: "level-bar", "aria-hidden": "true" },
      h("i", { style: `width:${Math.max(0, card.stock) / scale * 100}%` }),
      card.minimum ? h("s", { style: `inset-inline-start:${card.minimum / scale * 100}%` }) : null),
    h("p", {}, state));
}

/** Карточка товара: что о нём знает компьютер и кнопки изменения остатка, минимума и удаления. */
function drawCard(details, card, changed, removed) {
  const act = (kind, label) => h("button", { class: "btn", type: "button", onclick: (e) => busy(e.currentTarget, () => askAdjust(card.id, kind, changed)) }, label);
  put(details,
    h("h2", {}, card.name),
    levelBlock(card, changed),
    h("dl", { class: "facts" },
      h("dt", {}, t("Артикул")), h("dd", {}, card.sku || "—"),
      h("dt", {}, t("Единица")), h("dd", {}, unit(card.unit)),
      h("dt", {}, t("Цена продажи")), h("dd", {}, t("{sum} сум", { sum: money(card.price) })),
      h("dt", {}, t("Штрихкоды")), h("dd", { class: "codes" }, card.barcodes.length ? card.barcodes.join(", ") : "—"),
      card.is_marked && [h("dt", {}, t("Маркировка")), h("dd", {}, t("код с каждой штуки"))]),
    card.warehouses.length
      ? [h("h3", {}, t("На складах")), h("dl", { class: "facts" }, card.warehouses.flatMap((w) => [h("dt", {}, w.name), h("dd", { class: w.qty <= 0 ? "minus" : "" }, `${qty(w.qty)} ${unit(card.unit)}`)]))]
      : null,
    h("div", { class: "row card-acts" }, act("add", t("Добавить")), act("writeoff", t("Списать")),
      isWarehouse() ? h("button", { class: "btn danger", type: "button", onclick: (e) => busy(e.currentTarget, () => askRemove(card, removed)) }, t("Удалить товар")) : null),
    state.manager ? null : h("p", { class: "muted", style: "margin-top:var(--space-xs)" }, isWarehouse()
      ? t("Добавить, списать, изменить минимум и удалить товар может менеджер: программа попросит его логин и пароль.")
      : t("Добавить, списать и изменить минимум может менеджер: программа попросит его логин и пароль.")));
}

/**
 * Логин и пароль менеджера в окне. Пароль уходит на сервер с запросом и стирается из окна после
 * каждой попытки. refused: куда поставить курсор после отказа. Ответ называет место («… не
 * менеджер «Магазин»») на любом языке — значит, не тот логин, иначе не тот пароль.
 */
function managerFields(hint) {
  const login = h("input", { autocomplete: "off", autocapitalize: "off", spellcheck: "false", required: true });
  const password = h("input", { type: "password", autocomplete: "off", required: true });
  return {
    el: h("fieldset", { class: "manager" },
      h("legend", {}, t("Подтверждение менеджера")),
      h("p", { class: "muted" }, hint),
      h("label", { class: "field" }, h("span", {}, t("Логин")), login),
      h("label", { class: "field" }, h("span", {}, t("Пароль")), password)),
    value: () => ({ username: login.value, password: password.value }),
    refused: (error) => (state.store && String(error).includes(state.store) ? login : password).focus(),
    forget: () => (password.value = ""),
  };
}

/** Минимальный остаток здесь. Меняет менеджер места или руководитель компании. */
async function askMinimum(card, changed) {
  if (!state.online) return toast(t("Нет связи с сервером: минимум меняется только на связи."), true);
  const info = await invoke("adjust_info");
  const manager = info.manager ? null : managerFields(t("Минимум меняет менеджер или руководитель компании."));
  const amount = h("input", { inputmode: "decimal", autocomplete: "off", required: true, autofocus: true, value: card.minimum ? qty(card.minimum) : "" });
  const problem = h("p", { class: "problem", role: "alert" });
  const button = h("button", { class: "btn primary", type: "submit" }, t("Сохранить"));
  openDialog(h("form", { class: "form", onsubmit: (e) => {
    e.preventDefault();
    problem.textContent = "";
    const value = parse(amount.value, 3);
    if (value === null || value < 0 || (card.whole && value % 1000)) {
      problem.textContent = value >= 0 && card.whole && value !== null ? t("Нужно целое число") : t("Нужно число, ноль или больше");
      return amount.select();
    }
    // Сканер мог прочитать штрихкод прямо в это поле.
    if (value >= 1e9) { problem.textContent = t("Похоже на штрихкод. Введите количество"); return amount.select(); }
    busy(button, async () => {
      try {
        const done = await invoke("set_minimum", { product: card.id, qty: amount.value, manager: manager?.value() ?? null });
        dialog.close();
        toast(done.minimum ? t("Минимум: {qty}", { qty: `${qty(done.minimum)} ${unit(card.unit)}` }) : t("Минимум снят, за остатком не следим"));
        changed?.();
      } catch (error) {
        problem.textContent = error;
        manager ? manager.refused(error) : amount.focus();
      } finally {
        manager?.forget();
      }
    });
  } },
    h("h2", {}, t("Минимум товара")),
    h("p", {}, card.name),
    h("label", { class: "field" }, h("span", {}, t("Минимум, {unit}", { unit: unit(card.unit) })), amount),
    h("p", { class: "muted" }, isWarehouse()
      ? t("Останется столько или меньше — товара «мало». Число действует только на этом складе. Чтобы не следить, поставьте 0.")
      : t("Останется столько или меньше — товара «мало». Число действует только в этом магазине. Чтобы не следить, поставьте 0.")),
    manager?.el,
    problem,
    h("div", { class: "row" }, button, h("button", { class: "btn", type: "button", onclick: () => dialog.close() }, t("Отмена")))));
  amount.select();
}

/**
 * Удаление товара на складе. Сначала сервер говорит, можно ли: товар на остатке или в пути не
 * удалить. Потом подтверждает менеджер или руководитель компании.
 */
async function askRemove(card, removed) {
  if (!state.online) return toast(t("Нет связи с сервером: удалить товар можно только на связи."), true);
  const close = (label) => h("button", { class: "btn", type: "button", onclick: () => dialog.close() }, label);
  let info;
  try {
    info = await invoke("removal_info", { product: card.id });
  } catch (error) {
    return openDialog(h("div", { class: "form" }, h("h2", {}, t("Удалить нельзя")), h("p", {}, error), h("div", { class: "row" }, close(t("Понятно")))));
  }
  const manager = info.manager ? null : managerFields(t("Товар удаляет менеджер или руководитель компании."));
  const problem = h("p", { class: "problem", role: "alert" });
  const button = h("button", { class: "btn danger", type: "submit" }, t("Удалить товар"));
  openDialog(h("form", { class: "form", onsubmit: (e) => {
    e.preventDefault();
    problem.textContent = "";
    busy(button, async () => {
      try {
        await invoke("remove_product", { product: card.id, manager: manager?.value() ?? null });
        dialog.close();
        toast(t("Товар «{name}» удалён", { name: card.name }));
        removed?.();
      } catch (error) {
        problem.textContent = error;
        manager?.refused(error);
      } finally {
        manager?.forget();
      }
    });
  } },
    h("h2", {}, t("Удалить товар?")),
    h("p", {}, card.name),
    h("p", {}, info.unused
      ? t("С этим товаром ещё ничего не делали. Он пропадёт из касс и складов, а его штрихкод освободится.")
      : t("Товар пропадёт из касс и складов. Старые приходы, продажи и отчёты с ним останутся. Вернуть его можно в кабинете на сайте.")),
    manager?.el,
    problem,
    h("div", { class: "row" }, button, close(t("Отмена")))));
}

/**
 * «Добавить» или «Списать». Остаток меняет менеджер: если вошёл не он, окно просит его логин
 * и пароль (managerFields).
 */
async function askAdjust(id, kind, changed) {
  if (!state.online) return toast(t("Нет связи с сервером: остатки меняются только на связи."), true);
  const info = await invoke("adjust_info");
  const title = kind === "add" ? t("Добавить товар") : t("Списать товар");
  if (!info.manager && !info.has_manager) {
    return openDialog(h("div", { class: "form" },
      h("h2", {}, title),
      h("p", {}, isWarehouse()
        ? t("Добавлять и списывать товар может только менеджер. У этого склада менеджера нет: обратитесь к администраторам.")
        : t("Добавлять и списывать товар может только менеджер. У этого магазина менеджера нет: обратитесь к администраторам.")),
      h("div", { class: "row" }, h("button", { class: "btn primary", type: "button", autofocus: true, onclick: () => dialog.close() }, t("Понятно")))));
  }
  const card = await invoke("product_info", { id });
  // Один номер на окно: повтор после обрыва связи не проведёт изменение дважды.
  const uuid = crypto.randomUUID();
  const reasons = kind === "add" ? REASONS().add : [...REASONS().writeoff, isWarehouse() ? t("Для нужд склада") : t("Для нужд магазина")];
  const amount = h("input", { inputmode: "decimal", autocomplete: "off", required: true, autofocus: true });
  const reason = h("input", { list: "reasons", maxlength: 300, autocomplete: "off", required: true });
  const manager = info.manager ? null : managerFields(t("Остатки меняет менеджер: попросите его ввести логин и пароль."));
  const problem = h("p", { class: "problem", role: "alert" });
  const button = h("button", { class: "btn primary", type: "submit" }, t("Провести"));
  openDialog(h("form", { class: "form", onsubmit: (e) => {
    e.preventDefault();
    problem.textContent = "";
    const value = parse(amount.value, 3);
    if (!value || (card.whole && value % 1000)) {
      problem.textContent = card.whole ? t("Нужно целое число больше нуля") : t("Нужно число больше нуля");
      return amount.select();
    }
    // Сканер мог прочитать штрихкод прямо в это поле.
    if (value >= 1e9) { problem.textContent = t("Похоже на штрихкод. Введите количество"); return amount.select(); }
    busy(button, async () => {
      try {
        const done = await invoke("adjust", { kind, product: id, qty: amount.value, reason: reason.value, manager: manager?.value() ?? null, uuid });
        dialog.close();
        const [was, now] = [done.before, done.after].map((value) => `${qty(value)} ${unit(card.unit)}`);
        toast(t("Остаток обновлён: было {was}, стало {now}", { was, now }));
        changed?.();
      } catch (error) {
        problem.textContent = error;
        manager ? manager.refused(error) : amount.focus();
      } finally {
        manager?.forget();
      }
    });
  } },
    h("h2", {}, title),
    h("p", {}, card.name),
    h("p", { class: "muted" }, t("Сейчас: {qty}", { qty: `${qty(card.stock)} ${unit(card.unit)}` })),
    h("label", { class: "field" }, h("span", {}, t("Количество, {unit}", { unit: unit(card.unit) })), amount),
    h("label", { class: "field" }, h("span", {}, t("Причина")), reason, h("datalist", { id: "reasons" }, reasons.map((text) => h("option", { value: text })))),
    manager?.el,
    problem,
    h("div", { class: "row" }, button, h("button", { class: "btn", type: "button", onclick: () => dialog.close() }, t("Отмена")))));
}

// --- Чеки и возвраты ---

async function drawHistory(selected) {
  const details = h("section");
  const body = h("tbody");
  const open = (r) => {
    const fields = new Map();
    const canReturn = r.kind === "sale" && r.items.some((i) => i.returnable > 0);
    const back = (toCard) => (e) => busy(e.currentTarget, async () => {
      const lines = [];
      for (const [pos, field] of fields) {
        const value = parse(field.value || "0", 3);
        if (value === null) throw t("Проверьте количество для возврата");
        if (value) lines.push({ pos, qty: value });
      }
      const result = await invoke("refund", { origin: r.uuid, lines, toCard });
      showDone(result);
      await refresh();
      if (tab === "history") drawHistory(result.receipt.uuid);
    });
    details.replaceChildren(
      h("h2", {}, r.kind === "sale" ? t("Чек №{number}", { number: r.number }) : t("Возврат №{number}", { number: r.number })),
      h("dl", { class: "facts" }, h("dt", {}, t("Время")), h("dd", {}, time(r.sold_at)), h("dt", {}, t("Кассир")), h("dd", {}, r.cashier), h("dt", {}, t("Оплата")), h("dd", {}, [r.cash && t("наличные {sum}", { sum: money(r.cash) }), r.card && t("карта {sum}", { sum: money(r.card) })].filter(Boolean).join(", ") || "0"),
        h("dt", {}, t("Сервер")), h("dd", {}, r.synced ? t("чек принят") : r.error ? h("span", { class: "minus" }, t("не принят: {error}", { error: r.error })) : t("ждёт отправки"))),
      h("table", {}, h("thead", {}, h("tr", {}, h("th", {}, t("Товар")), h("th", { class: "num" }, t("Количество")), h("th", { class: "num" }, t("Сумма")), canReturn && h("th", { class: "num" }, t("Вернуть")))),
        h("tbody", {}, r.items.map((i) => {
          const field = canReturn && h("input", { class: "qty", inputmode: "decimal", placeholder: "0", disabled: i.returnable <= 0, "aria-label": t("Вернуть: {name}", { name: i.name }), onfocus: (e) => e.target.select() });
          if (field) fields.set(i.pos, field);
          return h("tr", {}, h("td", {}, i.name, canReturn && i.returnable < i.qty && h("small", {}, t("Осталось вернуть {qty}", { qty: qty(i.returnable) }))), h("td", { class: "num" }, `${qty(i.qty)} ${unit(i.unit)}`), h("td", { class: "num" }, money(i.total)), canReturn && h("td", { class: "num" }, field));
        }), h("tr", {}, h("td", { colspan: 2 }, h("strong", {}, t("Итого"))), h("td", { class: "num" }, h("strong", {}, money(r.total))), canReturn && h("td", {})))),
      h("div", { class: "row", style: "margin-top:var(--space-md)" },
        canReturn && h("button", { class: "btn", type: "button", onclick: () => r.items.forEach((i) => i.returnable > 0 && (fields.get(i.pos).value = qty(i.returnable))) }, t("Вернуть всё")),
        canReturn && h("button", { class: "btn", type: "button", onclick: back(false) }, t("Вернуть наличными")),
        canReturn && h("button", { class: "btn", type: "button", onclick: back(true) }, t("Вернуть на карту")),
        h("button", { class: "btn", type: "button", onclick: (e) => busy(e.currentTarget, () => invoke("reprint", { uuid: r.uuid }).then(() => toast(t("Копия напечатана")))) }, t("Напечатать копию"))));
  };
  const load = async (number = null) => {
    const list = await invoke("history", { number });
    const rows = list.map((r) => h("tr", { class: "pick", tabindex: "0", onkeydown: (e) => e.key === "Enter" && e.currentTarget.click(), onclick: (e) => { rows.forEach((x) => x.classList.toggle("on", x === e.currentTarget)); open(r); } },
      h("td", {}, t("№{number}", { number: r.number })), h("td", { class: "muted" }, time(r.sold_at)), h("td", {}, r.kind === "return" && h("span", { class: "tag" }, t("Возврат")), r.error && h("span", { class: "tag error" }, t("Не принят"))), h("td", { class: "num" }, `${r.kind === "return" ? "−" : ""}${money(r.total)}`)));
    body.replaceChildren(...rows);
    details.replaceChildren();
    if (rows.length) rows[Math.max(list.findIndex((r) => r.uuid === selected), 0)].click();
    else body.replaceChildren(h("tr", {}, h("td", { class: "muted" }, number ? t("Чека с таким номером нет на этой кассе") : t("Чеков ещё не было"))));
  };
  const input = h("input", { type: "search", inputmode: "numeric", placeholder: t("Номер чека"), "aria-label": t("Номер чека"), oninput: (e) => { const n = parseInt(e.target.value, 10); load(n > 0 ? n : null).catch(fail); } });
  screen.replaceChildren(h("div", { class: "split" }, h("section", {}, h("div", { class: "bar" }, input), h("table", {}, body)), details));
  load().catch(fail);
}

// --- Профиль ---

/** Выход из программы (настройки и «Профиль»). Касса не выпустит с открытой сменой или неотправленными чеками. */
async function logOut() {
  await invoke("logout");
  if (dialog.open) dialog.close();
  await refresh();
}

/**
 * «Профиль» по щелчку на имени вверху: кто вошёл, смена пароля, выход. На связи данные с сервера,
 * без связи то, что программа запомнила при входе.
 */
async function askProfile() {
  const p = await invoke("profile");
  const shop = p.place_kind !== "warehouse";
  const fact = (name, value) => value ? [h("dt", {}, name), h("dd", {}, value)] : null;
  const problem = h("p", { class: "problem", role: "alert" });
  const exit = h("button", { class: "btn", type: "button", onclick: () => busy(exit, () => logOut().catch((error) => { problem.textContent = error; })) }, t("Выйти"));
  openDialog(h("div", { class: "form" },
    h("div", { class: "who-head" },
      paintAvatar(h("span", { class: "avatar", "aria-hidden": "true" }), p.name || state.cashier),
      h("div", {}, h("h2", {}, t("Профиль")), h("p", { class: "muted" }, p.username))),
    p.note ? h("p", { class: "notes" }, p.note) : null,
    h("dl", { class: "facts" },
      fact(t("Имя"), p.name || t("не указано")),
      fact(t("Логин"), p.username),
      fact(t("Роль"), p.role_label),
      fact(shop ? t("Магазин") : t("Склад"), p.place),
      fact(t("Компания"), p.company),
      fact(shop ? t("Касса") : t("Компьютер"), p.device),
      fact(t("Номер компьютера"), p.device_uuid && h("span", { class: "device-number" }, p.device_uuid)),
      fact(t("Вошли в программу"), p.logged_in_at && time(p.logged_in_at)),
      fact(t("Последний вход в кабинет"), p.online && (p.last_login ? time(p.last_login) : t("не было"))),
      fact(t("Сервер"), p.server)),
    p.online ? null : h("p", { class: "muted" }, t("Пароль меняется только на связи с сервером.")),
    problem,
    h("div", { class: "row" },
      h("button", { class: "btn primary", type: "button", disabled: !p.online, onclick: askPassword }, t("Сменить пароль")),
      exit,
      // Фокус на «Закрыть»: Enter от сканера, пока окно открыто, ничего не испортит.
      h("button", { class: "btn", type: "button", autofocus: true, onclick: () => dialog.close() }, t("Закрыть")))));
}
$("cashier").addEventListener("click", (e) => busy(e.currentTarget, askProfile));

/** Смена пароля. Пароли уходят на сервер этим запросом и стираются из окна после каждой попытки. */
function askPassword() {
  const secret = (autocomplete, autofocus = false) => h("input", { type: "password", autocomplete, autofocus, required: true });
  const old = secret("current-password", true);
  const fresh = secret("new-password");
  const again = secret("new-password");
  const problem = h("p", { class: "problem", role: "alert" });
  const button = h("button", { class: "btn primary", type: "submit" }, t("Сменить пароль"));
  const clear = () => { old.value = ""; fresh.value = ""; again.value = ""; };
  openDialog(h("form", { class: "form", onsubmit: (e) => {
    e.preventDefault();
    problem.textContent = "";
    if (fresh.value !== again.value) {
      problem.textContent = t("Введенные пароли не совпадают");
      clear();
      return old.focus();
    }
    busy(button, async () => {
      try {
        const done = await invoke("change_password", { old: old.value, new: fresh.value });
        dialog.close();
        toast(`${done} ${t("На других компьютерах и в кабинете войдите с новым паролем.")}`);
      } catch (error) {
        problem.textContent = error;
        old.focus();
      } finally {
        clear();
      }
    });
  } },
    h("h2", {}, t("Сменить пароль")),
    h("label", { class: "field" }, h("span", {}, t("Старый пароль")), old),
    h("label", { class: "field" }, h("span", {}, t("Новый пароль")), fresh, h("small", {}, t("Не короче 8 символов, не только цифры"))),
    h("label", { class: "field" }, h("span", {}, t("Новый пароль ещё раз")), again),
    h("p", { class: "muted" }, t("Другие ваши сессии в программе и в кабинете завершатся, здесь вход останется.")),
    problem,
    h("div", { class: "row" }, button, h("button", { class: "btn", type: "button", onclick: () => dialog.close() }, t("Отмена")))));
}

// --- Настройки ---

/**
 * Номер, под которым русская кодировка CP866 стоит в принтере (ESC t n). Чек всегда кодируется
 * в CP866, меняется только номер. По руководствам производителей:
 *   17 — Epson TM (TM-T88V Technical Reference, «Page 17 PC866: Cyrillic #2»), Xprinter (80XX
 *        Programmer Manual), HPRT (PPTII-A Programming Manual), Sunmi (Inbuilt Printer Developer
 *        Documentation, «17 CP866»), Star и Sewoo в режиме ESC/POS;
 *    7 — Rongta (RP80 и RPP02N Command Set, «7 CP866 Cyrillic #2»; у них 17 — греческая WCP1253)
 *        и АТОЛ RP-326 (инструкция АТОЛ: «Кодировка принтера» 7);
 *   59 — китайские POS-58 и POS-80 (Netum и похожие): CP866 и под 17, и под 59 (escpos-printer-db).
 */
const CODEPAGES = () => [
  [17, "17 — Epson, Xprinter, HPRT, Sunmi"],
  [7, t("7 — Rongta, АТОЛ RP-326")],
  [59, t("59 — китайские POS-58 и POS-80")],
];

/** Кодовая страница: готовые номера и «Другой номер…», поле для своего номера под списком. */
function codepageField(current) {
  const known = CODEPAGES().some(([n]) => n === current);
  const number = h("input", { type: "number", name: "codepage_number", min: 0, max: 255, step: 1, inputmode: "numeric", value: String(current), "aria-label": t("Номер кодовой страницы"), hidden: known, disabled: known });
  const preset = h("select", { name: "codepage", "aria-label": t("Кодовая страница"), onchange: () => {
    const other = preset.value === "other";
    // Скрытое поле не уходит в форму; свой номер сохраняется, когда его ввели (уход из поля, Enter).
    number.hidden = number.disabled = !other;
    number.removeAttribute("aria-invalid");
    if (other) { number.focus(); number.select(); }
  } },
    CODEPAGES().map(([n, label]) => h("option", { value: String(n), selected: n === current }, label)),
    h("option", { value: "other", selected: !known }, t("Другой номер…")));
  /** Выбранный номер; ошибка, если свой номер не от 0 до 255 (поле красное). */
  const value = () => {
    if (preset.value !== "other") return Number(preset.value);
    const n = Number(number.value.trim());
    if (!number.value.trim() || !Number.isInteger(n) || n < 0 || n > 255) {
      number.setAttribute("aria-invalid", "true");
      throw t("Номер кодовой страницы: целое число от 0 до 255");
    }
    number.removeAttribute("aria-invalid");
    return n;
  };
  const field = h("div", { class: "field" }, h("span", {}, t("Кодовая страница")), preset, number);
  return { field, value, number };
}

/** Строка с переключателем: подпись и пояснение слева, переключатель справа. */
function switchRow(label, hint, attrs) {
  return h("label", { class: "switch-row" },
    h("span", { class: "switch-text" }, h("span", {}, label), hint ? h("small", {}, hint) : null),
    h("input", { type: "checkbox", role: "switch", ...attrs }));
}

/** «Тема»: светлая, тёмная или как в системе (theme.js). */
function themeField() {
  const current = window.omborTheme?.choice() ?? "system";
  const choice = (label, value) => h("button", { type: "button", "aria-pressed": String(current === value), onclick: (e) => {
    window.omborTheme?.set(value);
    for (const b of e.currentTarget.parentNode.children) b.setAttribute("aria-pressed", String(b === e.currentTarget));
  } }, label);
  return h("div", { class: "field" },
    h("span", { id: "theme-label" }, t("Тема")),
    h("div", { class: "choice fit", role: "group", "aria-labelledby": "theme-label" }, choice(t("Светлая"), "light"), choice(t("Тёмная"), "dark"), choice(t("Как в системе"), "system")),
    h("small", {}, t("«Как в системе» — как настроен компьютер.")));
}

/**
 * «Оформление»: обычное Ombor и девять вариантов (looks.css). Образец — фон, панель и цвет оплаты
 * в родной теме оформления. Название — функция: перевод берётся при отрисовке. «Тема» (светлая,
 * тёмная, как в системе) действует на любое оформление: у каждого есть обе.
 */
const LOOKS = [
  ["ombor", () => "Ombor", ["#EFE6F3", "#FFFFFF", "#EC8F7A"]],
  ["paper", () => t("Бумага"), ["#F6F2EE", "#FFFFFF", "#EC8F7A"]],
  ["graphite", () => t("Графит"), ["#121316", "#1B1D21", "#F4B64C"]],
  ["dusk", () => t("Сумерки"), ["#1E1B3F", "#2A2840", "#F29483"]],
  ["midnight", () => t("Полночь"), ["#020617", "#1E293B", "#10B981"]],
  ["mint", () => t("Мята"), ["#ECFDF5", "#FFFFFF", "#D97706"]],
  ["rishtan", () => t("Риштан"), ["#F4F7F7", "#1B3F8F", "#49C6C0"]],
  ["box", () => t("Короб"), ["#D3B88E", "#FFFDF8", "#2A211A"]],
  ["ice", () => t("Лёд"), ["#DCE6F5", "#FFFFFF", "#FF9476"]],
  ["business", () => t("Деловая"), ["#F8F9FB", "#FFFFFF", "#084ED9"]],
  ["tape", () => t("Лента"), ["#E8EDEB", "#0D4D4A", "#F5A524"]],
  ["showcase", () => t("Витрина"), ["#F1F3ED", "#F6E3C2", "#3D5A1E"]],
  ["iceshowcase", () => t("Ледяная витрина"), ["#DCE6F5", "#FFFFFF", "#FF9476"]],
];

function lookField() {
  const current = window.omborTheme?.look() ?? "ombor";
  const pick = (id) => (e) => {
    window.omborTheme?.setLook(id);
    for (const b of e.currentTarget.parentNode.children) b.setAttribute("aria-pressed", String(b === e.currentTarget));
  };
  const swatch = ([ground, panel, accent]) => h("span", { class: "look-swatch", "aria-hidden": "true", style: `background:${ground}` },
    h("span", { style: `background:${panel}` }), h("span", { style: `background:${accent}` }));
  return h("div", { class: "field" },
    h("span", { id: "look-label" }, t("Оформление")),
    h("div", { class: "looks", role: "group", "aria-labelledby": "look-label" },
      ...LOOKS.map(([id, name, colors]) => h("button", { type: "button", class: "look", "aria-pressed": String(current === id), onclick: pick(id) },
        swatch(colors), h("span", {}, name())))),
    h("small", {}, t("Цвета и шрифт меняются сразу. У каждого оформления есть светлая и тёмная тема.")));
}

/**
 * «Экран»: язык, тема, стекло и анимации слева, оформления справа. Хранится на этом компьютере
 * и меняется сразу.
 */
function screenCard() {
  return h("section", { class: "form screen" },
    h("h2", {}, t("Экран")),
    h("div", { class: "card-cols" },
      h("div", { class: "form" },
        languageField(),
        themeField(),
        // Стекло и движение включаются отдельно: без стекла — плотные панели, без анимаций всё появляется сразу.
        h("div", { class: "switches" },
          switchRow(t("Стекло"), t("Полупрозрачные панели. Если компьютер тормозит, выключите."),
            { checked: glass.enabled(), onchange: (e) => glass.enable(e.target.checked) }),
          switchRow(t("Анимации"),
            glass.calm() ? t("Система просит меньше движения: анимаций не будет.") : t("Плавные переходы и движение кнопок."),
            { checked: glass.animated(), disabled: glass.calm(), onchange: (e) => glass.setAnimated(e.target.checked) }))),
      lookField()));
}

/**
 * «Чековый принтер». Кнопки «Сохранить» нет: настройки сохраняются сами после каждого изменения,
 * адрес принтера и свой номер кодовой страницы — когда из поля ушли или нажали Enter. Свой номер
 * не от 0 до 255 не сохраняется: ошибка видна под полями.
 */
async function printerCard() {
  const { settings, available } = await invoke("printer_settings");
  const target = h("div", { class: "form" });
  const codepage = codepageField(settings.codepage);
  const read = () => {
    const data = new FormData(form);
    return { kind: data.get("kind"), target: (data.get("target") || "").trim(), baud: Number(data.get("baud") || 9600), width: Number(data.get("width")), codepage: codepage.value(), auto: data.has("auto"), drawer: data.has("drawer") };
  };
  const option = (value, label, current) => h("option", { value: String(value), selected: String(value) === String(current) }, label);
  const names = (list) => [...new Set([...list, settings.target].filter(Boolean))].map((n) => option(n, n, settings.target));
  const drawTarget = (kind) => {
    target.hidden = !["network", "windows", "serial"].includes(kind);
    target.replaceChildren(
      ...(kind === "network" ? [h("label", { class: "field" }, h("span", {}, t("Адрес принтера")), h("input", { name: "target", value: settings.target, placeholder: "192.168.1.50" }))]
        : kind === "windows" ? [h("label", { class: "field" }, h("span", {}, t("Принтер")), h("select", { name: "target" }, names(available.windows)))]
        : kind === "serial" ? [h("div", { class: "pair tail" }, h("label", { class: "field" }, h("span", {}, t("Порт")), h("select", { name: "target" }, names(available.serial))), h("label", { class: "field" }, h("span", {}, t("Скорость")), h("select", { name: "baud" }, [9600, 19200, 38400, 115200].map((b) => option(b, b, settings.baud)))))]
        : []));
  };
  const status = h("span", { class: "saved", role: "status" });
  const problem = h("small", { class: "problem", role: "alert", hidden: true });
  const hint = h("small", {}, t("Если вместо букв печатаются знаки, выберите другой номер и нажмите «Проверить печать»."));
  const showProblem = (text) => {
    problem.textContent = text;
    problem.hidden = !text;
    hint.hidden = !!text;
    if (text) status.classList.remove("on");
  };
  // Сохранения идут по очереди; то же самое второй раз не сохраняется (Enter и уход из поля).
  let last = null, queue = Promise.resolve(), timer;
  const save = () => {
    let next;
    try {
      next = read();
    } catch (error) {
      return showProblem(String(error));
    }
    showProblem("");
    const text = JSON.stringify(next);
    if (text === last) return;
    last = text;
    queue = queue.then(() => invoke("save_printer", { settings: next })).then(() => {
      status.textContent = t("Сохранено");
      status.classList.add("on");
      clearTimeout(timer);
      timer = setTimeout(() => status.classList.remove("on"), 2500);
    }, (error) => {
      last = null;
      fail(error);
    });
  };
  const test = h("button", { class: "btn", type: "button", onclick: () => {
    let next;
    try {
      next = read();
    } catch (error) {
      showProblem(String(error));
      return codepage.number.focus();
    }
    busy(test, () => invoke("test_print", { settings: next }).then(() => toast(t("Отправлено на принтер. Если буквы на листке ровные, номер подходит"))));
  } }, t("Проверить печать"));
  const form = h("form", { class: "form printer", onsubmit: (e) => { e.preventDefault(); save(); }, onchange: save, onkeydown: (e) => {
    if (e.key === "Enter" && e.target.tagName === "INPUT") { e.preventDefault(); save(); }
  } },
    h("div", { class: "card-head" }, h("h2", {}, t("Чековый принтер")), status),
    // Слева — куда и чем печатать, справа — когда печатать и проверка.
    h("div", { class: "card-cols" },
      h("div", { class: "form" },
        h("label", { class: "field" }, h("span", {}, t("Подключение")), h("select", { name: "kind", onchange: (e) => { settings.target = ""; drawTarget(e.target.value); } },
          option("none", t("Без принтера"), settings.kind), option("windows", t("Принтер Windows (USB)"), settings.kind), option("network", t("По сети"), settings.kind), option("serial", t("COM-порт"), settings.kind))),
        target,
        h("div", { class: "field" },
          h("div", { class: "pair" }, h("label", { class: "field" }, h("span", {}, t("Ширина ленты")), h("select", { name: "width" }, option(48, t("80 мм"), settings.width), option(32, t("58 мм"), settings.width))), codepage.field),
          problem,
          hint,
          h("small", {}, t("Қ, Ғ, Ҳ печатаются как К, Г, Х.")))),
      h("div", { class: "form" },
        h("div", { class: "switches" },
          switchRow(t("Печатать чек сразу после продажи"), null, { name: "auto", checked: settings.auto }),
          switchRow(t("Открывать денежный ящик при оплате наличными"), null, { name: "drawer", checked: settings.drawer })),
        h("div", { class: "row" }, test))));
  drawTarget(settings.kind);
  last = JSON.stringify(read());
  return form;
}

/** «Касса» (у склада «Программа склада»): кто и где работает, сведения для поддержки, выход. */
function kassaCard(shop) {
  const exit = h("button", { class: "btn danger", type: "button", onclick: () => busy(exit, logOut) }, t("Выйти"));
  const change = h("button", { class: "btn", type: "button", onclick: () => busy(change, askServer) }, t("Сменить сервер"));
  const who = (name, value, chip) => h("div", {}, h("dt", {}, name), h("dd", {}, h("span", {}, value), chip));
  const fact = (name, value) => [h("dt", {}, name), h("dd", {}, value)];
  return h("section", { class: "form kassa" },
    h("h2", {}, shop ? t("Касса") : t("Программа склада")),
    h("dl", { class: "ident" },
      who(shop ? t("Магазин") : t("Склад"), state.store),
      who(shop ? t("Касса") : t("Компьютер"), state.device),
      who(shop ? t("Кассир") : t("Сотрудник"), state.cashier, state.manager ? h("span", { class: "tag chip" }, t("Менеджер")) : null)),
    h("dl", { class: "facts tech" },
      fact(t("Сервер"), state.server),
      fact(t("Последний обмен"), state.last_sync ? time(state.last_sync) : t("ещё не было")),
      fact(t("Связь"), state.channel === "ws" ? "WebSocket" : t("HTTP, запасной")),
      fact(t("Версия"), state.version)),
    shop ? h("p", { class: "callout" }, t("Фискальная касса не подключена, поэтому чеки печатаются с пометкой «нефискальный».")) : null,
    h("div", { class: "row actions" }, change, exit));
}

/** Настройки: Экран, Чековый принтер (у кассы магазина), Касса. Раскладка колонок — в style.css. */
async function drawSettings() {
  const shop = !isWarehouse();
  const printer = shop ? await printerCard() : null;
  if (tab !== "settings") return;
  screen.replaceChildren(h("div", { class: shop ? "settings shop" : "settings" }, screenCard(), printer, kassaCard(shop)));
}

// --- Склад: приход со сканера ---

const UNITS = () => [["pcs", t("шт")], ["kg", t("кг")], ["l", t("л")], ["m", t("м")], ["m2", t("м²")], ["pack", t("упак")], ["set", t("компл")]];

/** Сколько пришло: окно после скана. Enter добавляет и возвращает к сканеру. */
function askAmount(product, then) {
  const field = h("input", { inputmode: "decimal", value: "1", autofocus: true, required: true, "aria-label": t("Количество, {unit}", { unit: unit(product.unit) }) });
  const problem = h("p", { class: "problem", role: "alert" });
  openDialog(h("form", { class: "form", onsubmit: (e) => {
    e.preventDefault();
    const amount = parse(field.value, 3);
    if (!amount || (product.whole && amount % 1000)) {
      problem.textContent = product.whole ? t("Нужно целое число больше нуля") : t("Нужно число больше нуля");
      return field.select();
    }
    // Сканер мог прочитать следующий товар прямо в это поле.
    if (amount >= 1e9) { problem.textContent = t("Похоже на штрихкод. Сначала введите количество"); return field.select(); }
    dialog.close();
    then(qty(amount).replace(/\s/g, "").replace(",", "."));
  } },
    h("h2", {}, product.name),
    h("p", { class: "muted" }, t("Сейчас на складе: {qty}", { qty: `${qty(product.stock)} ${unit(product.unit)}` })),
    h("label", { class: "field" }, h("span", {}, t("Пришло, {unit}", { unit: unit(product.unit) })), field),
    problem,
    h("div", { class: "row" }, h("button", { class: "btn primary", type: "submit" }, t("Добавить")), h("button", { class: "btn", type: "button", onclick: () => dialog.close() }, t("Отмена")))));
}

/**
 * Новый товар прямо с кассы или склада: штрихкода нет в каталоге или кнопка «Новый товар» в «Товарах».
 * fresh — открыто кнопкой, а не после неузнанного штрихкода: заголовок другой.
 */
function askNewProduct(code, then, fresh = false) {
  const problem = h("p", { class: "problem", role: "alert" });
  const button = h("button", { class: "btn primary", type: "submit" }, t("Завести товар"));
  const form = h("form", { class: "form", onsubmit: (e) => {
    e.preventDefault();
    const data = Object.fromEntries(new FormData(form));
    busy(button, async () => {
      try {
        const found = await invoke("new_product", { name: data.name, unit: data.unit, price: data.price || "0", barcode: data.barcode || "", minimum: data.minimum || "" });
        dialog.close();
        toast(t("Товар «{name}» заведён", { name: found.product.name }));
        then(found.product);
      } catch (error) {
        problem.textContent = error;
      }
    });
  } },
    h("h2", {}, fresh ? t("Новый товар") : t("Такого товара ещё нет")),
    h("p", { class: "muted" }, t("Заведите его, остальное можно дополнить в кабинете. Нужна связь с сервером.")),
    h("label", { class: "field" }, h("span", {}, t("Название")), h("input", { name: "name", required: true, maxlength: 250, autofocus: true })),
    h("label", { class: "field" }, h("span", {}, t("Единица")), h("select", { name: "unit" }, UNITS().map(([value, label]) => h("option", { value }, label)))),
    h("label", { class: "field" }, h("span", {}, t("Цена продажи, сум")), h("input", { name: "price", inputmode: "decimal", placeholder: t("можно позже") })),
    h("label", { class: "field" }, h("span", {}, t("Штрихкод")), h("input", { name: "barcode", value: code, maxlength: 64 })),
    h("label", { class: "field" }, h("span", {}, t("Минимум здесь")), h("input", { name: "minimum", inputmode: "decimal", autocomplete: "off", placeholder: t("можно позже") })),
    problem,
    h("div", { class: "row" }, button, h("button", { class: "btn", type: "button", onclick: () => dialog.close() }, t("Отмена"))));
  openDialog(form);
}

async function drawReceive() {
  let draft = await invoke("doc");
  if (tab !== "receive") return;
  const input = h("input", { id: "scan", type: "search", autocomplete: "off", spellcheck: "false", placeholder: t("Сканируйте товар или введите название"), "aria-label": t("Товар") });
  const list = h("ul", { class: "hits", role: "listbox", hidden: true });
  const lines = h("div", { class: "list" });
  const side = h("aside", { class: "right" });
  let hits = [];

  const add = async (product, amount) => {
    draft = await invoke("doc_add", { product: product.id, qty: amount });
    drawLines();
    input.focus();
  };
  const pick = (product, amount) => (amount ? add(product, amount).catch(fail) : askAmount(product, (value) => add(product, value).catch(fail)));
  const showHits = (found, amount) => {
    hits = found;
    list.replaceChildren(...found.map((p) => h("li", { role: "option", onmousedown: (e) => { e.preventDefault(); list.hidden = true; pick(p, amount); } },
      h("span", {}, p.name), h("span", { class: "num muted" }, `${qty(p.stock)} ${unit(p.unit)}`))));
    list.hidden = !found.length;
  };
  input.addEventListener("blur", () => (list.hidden = true));
  input.addEventListener("keydown", async (e) => {
    if (e.key === "Escape") { input.value = ""; list.hidden = true; return; }
    if (e.key !== "Enter") return;
    e.preventDefault();
    // «5*код» сразу добавляет 5 без вопроса о количестве.
    const match = /^(\d+(?:[.,]\d+)?)\*(.*)$/.exec(input.value.trim());
    const amount = match ? match[1].replace(",", ".") : null;
    const text = (match ? match[2] : input.value).trim();
    input.value = "";
    list.hidden = true;
    if (!text) return;
    try {
      const found = await invoke("scan", { code: fixLayout(text) });
      if (found) return pick(found.product, amount);
      const similar = /^\d{6,}$/.test(text) ? [] : await invoke("search", { text });
      if (similar.length === 1) return pick(similar[0], amount);
      if (similar.length) { input.value = text; return showHits(similar, amount); }
      askNewProduct(/^\d{6,}$/.test(text) ? text : "", (product) => pick(product, amount));
    } catch (error) { fail(error); }
  });

  const supplier = h("input", { name: "supplier", list: "suppliers", maxlength: 200, autocomplete: "off", value: draft.supplier, "aria-label": t("Поставщик") });
  const comment = h("input", { name: "comment", maxlength: 300, value: draft.comment, "aria-label": t("Комментарий") });
  const names = h("datalist", { id: "suppliers" });
  const saveMeta = () => invoke("doc_meta", { supplier: supplier.value, comment: comment.value }).catch(fail);
  supplier.addEventListener("change", saveMeta);
  comment.addEventListener("change", saveMeta);
  invoke("suppliers").then((answer) => names.replaceChildren(...answer.suppliers.map((name) => h("option", { value: name })))).catch(() => {});

  const post = h("button", { id: "post", class: "btn primary huge", type: "button", onclick: () => busy(post, async () => {
    await saveMeta();
    await invoke("doc_post");
    toast(state.online ? t("Приход проведён") : t("Приход сохранён и уйдёт на сервер, когда появится связь"));
    await refresh();
    show("receive");
  }) }, t("Провести приход"));
  const clear = h("button", { class: "btn small", type: "button", onclick: () => openDialog(h("div", { class: "form" },
    h("h2", {}, t("Очистить приход?")),
    h("p", {}, t("Все отсканированные строки удалятся.")),
    h("div", { class: "row" },
      h("button", { class: "btn primary", type: "button", autofocus: true, onclick: async () => { await invoke("doc_clear").catch(fail); dialog.close(); show("receive"); } }, t("Очистить")),
      h("button", { class: "btn", type: "button", onclick: () => dialog.close() }, t("Отмена"))))) }, t("Очистить"));

  function drawLines() {
    post.disabled = !draft.lines.length;
    side.replaceChildren(
      h("dl", { class: "sum" }, h("div", {}, h("dt", {}, t("Строк в приходе")), h("dd", {}, String(draft.lines.length)))),
      h("label", { class: "field" }, h("span", {}, t("Поставщик")), supplier, names),
      h("label", { class: "field" }, h("span", {}, t("Комментарий")), comment),
      h("div", { class: "due" }, post, h("p", { class: "muted" }, t("F9: провести, F2: к сканеру")), draft.lines.length ? clear : null));
    if (!draft.lines.length) {
      lines.replaceChildren(h("div", { class: "blank" },
        h("p", {}, t("Отсканируйте товар и введите, сколько пришло.")),
        h("p", {}, t("Повторный скан прибавляет к строке. «5*» перед кодом добавляет сразу 5."))));
      return;
    }
    lines.replaceChildren(h("table", {},
      h("thead", {}, h("tr", {}, h("th", {}, t("Товар")), h("th", { class: "num" }, t("Было")), h("th", { class: "num" }, t("Пришло")), h("th", {}))),
      h("tbody", {}, draft.lines.map((line) => h("tr", {},
        h("td", {}, line.name),
        h("td", { class: "num muted" }, `${qty(line.stock)} ${unit(line.unit)}`),
        h("td", { class: "num" }, h("input", {
          class: "qty", inputmode: "decimal", value: qty(line.qty), "aria-label": t("Пришло: {name}", { name: line.name }),
          onfocus: (e) => e.target.select(),
          onkeydown: (e) => (e.key === "Enter" || e.key === "Escape") && input.focus(),
          onchange: (e) => {
            const value = parse(e.target.value, 3);
            invoke("doc_set", { product: line.product, qty: value === null ? "" : qty(value).replace(/\s/g, "").replace(",", ".") })
              .then((next) => { draft = next; drawLines(); })
              .catch((error) => { fail(error); e.target.value = qty(line.qty); });
          },
        }), " ", unit(line.unit)),
        h("td", { class: "num" }, h("button", { class: "btn small remove", type: "button", "aria-label": t("Убрать {name}", { name: line.name }), onclick: () => invoke("doc_set", { product: line.product, qty: "" }).then((next) => { draft = next; drawLines(); input.focus(); }).catch(fail) }, t("Убрать"))))))));
  }

  screen.replaceChildren(h("div", { class: "till" },
    h("div", { class: "left" }, h("div", { class: "finder" }, input, list), lines),
    side));
  drawLines();
  input.focus();
}

async function drawDocs() {
  const list = await invoke("docs");
  if (tab !== "docs") return;
  const status = (d) => d.state === "sent" ? (d.number ? t("Проведён, №{number}", { number: d.number }) : t("Проведён"))
    : d.state === "queued" ? t("Ждёт связи") : t("Не принят: {error}", { error: d.error || t("ошибка") });
  const tag = (d) => d.state === "sent" ? "received" : d.state === "queued" ? "requested" : "rejected";
  screen.replaceChildren(h("div", { class: "page" }, list.length
    ? h("table", {},
      h("thead", {}, h("tr", {}, h("th", {}, t("Время")), h("th", {}, t("Поставщик")), h("th", { class: "num" }, t("Строк")), h("th", {}, t("Состояние")), h("th", {}))),
      h("tbody", {}, list.map((d) => h("tr", {},
        h("td", { class: "nowrap" }, d.posted_at ? time(d.posted_at) : ""),
        h("td", {}, d.supplier || h("span", { class: "muted" }, t("не указан"))),
        h("td", { class: "num" }, String(d.lines)),
        h("td", {}, h("span", { class: "tag " + tag(d) }, status(d))),
        h("td", {}, d.state === "refused"
          ? h("button", { class: "btn small", type: "button", onclick: () => invoke("doc_reopen", { uuid: d.uuid }).then(() => show("receive")).catch(fail) }, t("Исправить"))
          : null)))))
    : h("div", { class: "blank" }, h("p", {}, t("Проведённые приходы появятся здесь.")))));
}

// --- Клавиши и запуск ---


// Новое оформление может менять раскладку экрана продажи: перерисовать его, чек не трогая.
window.omborTheme?.onChange(() => {
  if (tab === "sale" && state.shift && saleDrawnAs && saleDrawnAs !== saleLayout()) drawSale();
});

document.addEventListener("keydown", (e) => {
  if (!state.logged_in || dialog.open || !$("update").hidden) return;
  // Идёт проверка поставки: F2 ведёт к её сканеру, F9 принимает товар.
  const checking = tab === "supply" && !!$("accept");
  if (e.key === "F2") { e.preventDefault(); tab === home() || checking ? $("scan")?.focus() : show(home()); }
  if (e.key === "F9" && tab === "sale" && state.shift) { e.preventDefault(); document.activeElement?.blur(); askPayment(); }
  if (e.key === "F9" && tab === "receive") { e.preventDefault(); document.activeElement?.blur(); $("post")?.click(); }
  if (e.key === "F9" && checking) {
    e.preventDefault();
    document.activeElement?.blur();
    if ($("accept").disabled) toast(t("Сначала проверьте все строки"), true);
    else $("accept").click();
  }
  // Сканер сработал, когда курсор не в поле: первый знак не должен потеряться.
  if ((tab === "sale" || tab === "receive" || tab === "goods" || checking) && $("scan") && e.key.length === 1 && !e.ctrlKey && !e.altKey && !e.metaKey && !/^(INPUT|SELECT)$/.test(document.activeElement?.tagName)) $("scan").focus();
});

// После обмена пустой «Заказ со склада» перерисовывается сам: склад могли только что подключить.
listen("synced", () => { refresh().catch(fail); if (state.logged_in && tab === "order" && $("order-empty")) drawOrder().catch(fail); });
listen("update", () => refresh().catch(fail));
listen("link", () => refresh().catch(fail));
// Поставки поменялись на сервере: открытый список перерисовываем, оставляя выбранную поставку.
// Идёт проверка поставки — экран не трогаем, кассир считает товар.
listen("transfers", () => { if (state.logged_in && tab === "supply" && !dialog.open && !$("accept")) drawSupply(supply.selected, false); });
// --- Язык ---

/** Список языков: названия на самих языках. Выбор хранит касса (настройки этого компьютера). */
function languageSelect(attrs = {}) {
  return h("select", { ...attrs, "data-lang": "", onchange: (e) => busy(null, () => chooseLanguage(e.target.value)) },
    i18n.locales().map(({ code, name }) => h("option", { value: code, selected: code === i18n.locale() }, name)));
}

/** «Язык» в настройках, раздел «Экран». */
function languageField() {
  return h("label", { class: "field" }, h("span", {}, t("Язык")), languageSelect(),
    h("small", {}, t("Экран, чеки и ответы сервера будут на этом языке.")));
}

/** Подписи из index.html, которые не рисует ни один экран. */
function drawStatic() {
  $("tabs").setAttribute("aria-label", t("Разделы"));
  $("cashier").title = t("Профиль: пароль и выход");
  $("net").title = t("Обменяться с сервером сейчас");
}

/** Что введено на экране: поля с name или id (кроме выбора языка), чтобы вернуть их после перерисовки. */
function keepFields() {
  return [...screen.querySelectorAll("input, select, textarea")]
    .filter((el) => (el.name || el.id) && el.type !== "hidden" && !el.hasAttribute("data-lang"))
    .map((el) => ({ key: el.name || el.id, byName: !!el.name, value: el.value, checked: el.checked }));
}

function restoreFields(kept) {
  for (const { key, byName, value, checked } of kept) {
    // Поле ищется заново: смена подключения принтера перерисовывает поля под ним.
    const el = byName ? screen.querySelector(`[name="${CSS.escape(key)}"]`) : $(key);
    if (!el || el.type === "hidden") continue;
    if (el.type === "checkbox") el.checked = checked;
    else if (el.value !== value) {
      el.value = value;
      if (el.tagName === "SELECT") el.dispatchEvent(new Event("change"));
    }
  }
}

/**
 * Смена языка. Касса запоминает его и дальше говорит с сервером на нём; экран перерисовывается
 * на месте: чек, заявка на склад и проверка поставки живут вне экрана, введённое в поля возвращается.
 */
async function chooseLanguage(code) {
  if (code === i18n.locale()) return;
  const kept = keepFields();
  i18n.load(await invoke("set_language", { locale: code }));
  drawStatic();
  drawUpdate();
  if (!state.logged_in) {
    drawLogin();
  } else {
    drawTabs();
    drawPlace();
    drawNet();
    // Идёт проверка поставки: сначала дописываем посчитанное, потом рисуем её заново.
    await supply.flush?.();
    await tabs[tab](...(tab === "supply" ? [supply.selected, true] : []));
  }
  restoreFields(kept);
  screen.querySelector("[data-lang]")?.focus();
}

async function start() {
  i18n.load(await invoke("language"));
  drawStatic();
  await refresh();
}
start().catch(fail);
