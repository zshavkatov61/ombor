// Стекло и анимации: только внешний вид, касса работает и без него (glass.js).
import * as glass from "./glass.js";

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
  if (offer) top.textContent = `Обновить до ${offer.version}`;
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
    h("h1", { id: "update-title" }, progress ? "Обновление кассы" : "Обновите кассу"),
    progress
      ? h("p", {}, percent === null ? `Скачиваю версию ${offer.version}…` : percent < 100 ? `Скачиваю версию ${offer.version}: ${percent}%` : "Устанавливаю. Касса закроется и откроется заново.")
      : h("p", {}, `Версия ${offer.version} обязательна, работать без неё нельзя. Чеки и открытая смена сохранятся, после обновления касса откроется сама.`),
    progress ? h("progress", { max: 100, value: percent ?? 0, "aria-label": "Скачано" }) : notes,
    state.update_error ? h("p", { class: "problem", role: "alert" }, state.update_error) : null,
    progress ? null : h("button", { class: "btn primary huge", type: "button", onclick: (e) => busy(e.currentTarget, async () => { await invoke("update_install"); await refresh(); }) }, "Обновить")));
  box.hidden = false;
  box.querySelector("button")?.focus();
}

function askUpdate(offer) {
  askedAbout = offer.version;
  openDialog(h("div", { class: "form" },
    h("h2", {}, "Вышла новая версия кассы"),
    h("p", {}, `Версия ${offer.version}. Обновление займёт пару минут, чеки и смена сохранятся.`),
    offer.notes ? h("p", { class: "notes" }, offer.notes) : null,
    h("p", { class: "muted" }, "Отложить можно один раз, на час. Потом касса попросит обновиться и не откроется без этого."),
    h("div", { class: "row" },
      h("button", { class: "btn primary", type: "button", autofocus: true, onclick: () => { dialog.close(); installUpdate(); } }, "Обновить сейчас"),
      h("button", { class: "btn", type: "button", onclick: () => busy(null, async () => { await invoke("update_later"); dialog.close(); toast("Напомним через час"); await refresh(); }) }, "Напомнить через час"))));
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
const TABS = {
  store: [["sale", "Касса"], ["order", "Заказ со склада"], ["supply", "Поставки"], ["goods", "Товары"], ["history", "Чеки"], ["settings", "Настройки"]],
  warehouse: [["receive", "Приход"], ["goods", "Остатки"], ["docs", "Приходы"], ["settings", "Настройки"]],
};
const isWarehouse = () => state.role === "warehouse";
const home = () => TABS[isWarehouse() ? "warehouse" : "store"][0][0];

function drawTabs() {
  $("tabs").replaceChildren(...TABS[isWarehouse() ? "warehouse" : "store"].map(([key, label]) => h("button", { type: "button", "data-tab": key }, label)));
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
  const net = $("net");
  const [errors, unsent, what] = isWarehouse() ? [state.refused_docs, state.queued_docs, "приходов"] : [state.errors, state.unsent, "чеков"];
  net.className = "link-state" + (errors ? " bad" : !state.online ? " off" : unsent ? " busy" : "");
  $("net-text").textContent = errors
    ? `Сервер не принял ${what}: ${errors}`
    : state.online
      ? unsent ? `Отправляю ${what}: ${unsent}` : "На связи"
      : unsent ? `Нет связи, ждут отправки: ${unsent}` : isWarehouse() ? "Нет связи, приход можно вести" : "Нет связи, касса работает";
  net.title = state.channel === "ws"
    ? "Связь по WebSocket: сервер сам сообщает о переменах. Нажмите, чтобы обменяться сейчас"
    : "Связь по HTTP, запасной канал. Нажмите, чтобы обменяться сейчас";
  if (!before.logged_in || before.role !== state.role) {
    drawTabs();
    show(home());
  }
}

// --- Шапка: место, кассир ---

const SVG = "http://www.w3.org/2000/svg";
/** Значки места, линии 24×24: магазин с навесом и склад с воротами. */
const PLACE_ICONS = {
  store: ["M4.5 10.8V20h15v-9.2", "M3 9.5 5 4.5h14l2 5", "M3 9.5a3 3 0 0 0 6 0a3 3 0 0 0 6 0a3 3 0 0 0 6 0", "M10 20v-4.5h4V20"],
  warehouse: ["M3 20V9.3L12 4l9 5.3V20", "M7 20v-7.5h10V20", "M7 15.5h10", "M7 18h10"],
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
  $("place").title = [isWarehouse() ? `Склад «${state.store}»` : `Магазин «${state.store}»`, state.device].filter(Boolean).join(", ");
  const name = state.cashier || "";
  $("cashier-name").textContent = name;
  paintAvatar($("avatar"), name);
  $("cashier").setAttribute("aria-label", name ? `${name}: профиль` : "Профиль");
}

/** Открывает вкладку; args уходят её экрану (например, какую поставку выбрать). */
function show(name, ...args) {
  tab = name;
  // Старый экран убираем сразу: нажатие не должно попасть в уже закрытую вкладку.
  // Со стеклом он ещё мгновение тает поверх, но нажатий уже не принимает.
  glass.screenChange();
  screen.replaceChildren();
  for (const button of $("tabs").children) {
    if (button.dataset.tab === name) button.setAttribute("aria-current", "page");
    else button.removeAttribute("aria-current");
  }
  glass.tabChanged();
  Promise.resolve(tabs[name](...args)).catch(fail);
}
$("tabs").addEventListener("click", (e) => e.target.dataset.tab && show(e.target.dataset.tab));
$("net").addEventListener("click", (e) =>
  busy(e.currentTarget, async () => {
    try {
      await invoke("sync_now");
      toast("Данные обновлены");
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
    pending.shift ? "открытая смена" : "",
    pending.sales ? `чеков: ${pending.sales}` : "",
    pending.shifts ? `смен: ${pending.shifts}` : "",
    pending.docs ? `приходов: ${pending.docs}` : "",
  ].filter(Boolean);
  const field = h("input", { name: "server", value: typed, required: true, autofocus: true, autocomplete: "off", autocapitalize: "off", spellcheck: "false", inputmode: "url", placeholder: "https://…" });
  const force = h("input", { type: "checkbox", name: "force" });
  const problem = h("p", { class: "problem", role: "alert" });
  const button = h("button", { class: "btn primary", type: "submit" }, "Сменить и выйти");
  const cancel = h("button", { class: "btn", type: "button", onclick: () => dialog.close() }, "Отмена");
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
          problem.textContent = "Отметьте, что неотправленное можно удалить, или дождитесь связи с сервером";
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
          toast("Сервер сменён. Войдите заново");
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
    h("h2", {}, "Сменить сервер"),
    h("p", { class: "muted" }, "Программа выйдет и удалит с компьютера каталог, остатки и историю этого сервера. На сервере останется только то, что уже отправлено. Копия данных сохранится в папке программы."),
    h("p", {}, `Сейчас: ${state.server || "не задан"}`),
    h("label", { class: "field" }, h("span", {}, "Новый адрес сервера"), field, h("small", {}, "Например, https://ombor.mintora.uz")),
    lost.length
      ? h("label", { class: "check" }, force, `Удалить и всё равно сменить сервер: ${lost.join(", ")}`)
      : null,
    pending.shift ? h("p", { class: "muted" }, "Лучше сначала закрыть смену: тогда она уйдёт на прежний сервер.") : null,
    pending.draft ? h("p", { class: "muted" }, `Черновик прихода тоже удалится (строк: ${pending.draft}).`) : null,
    problem,
    h("div", { class: "row" }, button, cancel)));
}

// --- Вход ---

function drawLogin() {
  const problem = h("p", { class: "problem", role: "alert" }, state.denied || "");
  const button = h("button", { class: "btn primary huge", type: "submit" }, "Войти");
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
          h("span", {}, "Адрес сервера"),
          h("input", { name: "server", required: true, autofocus: true, autocomplete: "off", autocapitalize: "off", spellcheck: "false", inputmode: "url", placeholder: "https://…" }),
          h("small", {}, "Его выдают вместе с логином")),
    h("label", { class: "field" }, h("span", {}, "Логин магазина или склада"), h("input", { name: "username", autocomplete: "off", required: true, autofocus: !!state.server })),
    h("label", { class: "field" }, h("span", {}, "Пароль"), h("input", { name: "password", type: "password", required: true })),
    state.device
      ? h("input", { type: "hidden", name: "device", value: state.device })
      : h("label", { class: "field" }, h("span", {}, "Название этого компьютера"), h("input", { name: "device", maxlength: 100, placeholder: "Например, Касса 1 или Склад 1" })),
    state.server
      ? h("p", { class: "muted" }, `Сервер ${state.server} `, h("button", { class: "link", type: "button", onclick: () => askServer().catch(fail) }, "сменить"))
      : null,
    problem,
    button
  );
  const title = !state.store ? "Вход в Ombor" : isWarehouse() ? `Склад «${state.store}»` : `Касса магазина «${state.store}»`;
  screen.replaceChildren(h("div", { class: "center" }, h("h1", {}, title), form));
  form.querySelector("[autofocus]").focus();
}

// --- Касса ---

let cart = [];
let discount = 0;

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
    if (!mark) return toast(`«${product.name}»: отсканируйте квадратный код маркировки`, true);
    if (cart.some((line) => line.mark === mark)) return toast("Этот код маркировки уже в чеке", true);
    cart.push({ product, qty: 1000, mark });
  } else {
    const line = cart.find((l) => l.product.id === product.id);
    if (line) line.qty += amount;
    else cart.push({ product, qty: amount, mark: "" });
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
  const input = h("input", { id: "scan", type: "search", autocomplete: "off", spellcheck: "false", placeholder: "Сканируйте товар или введите название", "aria-label": "Товар" });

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
          h("span", { class: "num " + (p.stock <= 0 ? "minus" : "muted") }, `${qty(p.stock)} ${p.unit}`),
          h("span", { class: "num" }, money(p.price)))
      ),
      ...(hits.length ? [] : [h("li", { class: "muted" }, "Такого товара нет")])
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
      if (!similar.length) return toast(`Не найдено: ${text}`, true);
      if (!input.value) { input.value = text; hits = similar; active = 0; drawHits(); }
    } catch (error) { fail(error); }
  });

  screen.replaceChildren(
    h("div", { class: "till" },
      h("div", { class: "left" }, h("div", { class: "finder" }, input, list), h("div", { class: "list", id: "cart" })),
      h("aside", { class: "right", id: "totals" })));
  drawCart();
  input.focus();
}

function drawCart() {
  const box = $("cart");
  if (!box) return;
  discount = Math.min(discount, gross());
  let rows = [];
  if (!cart.length) {
    discount = 0;
    box.replaceChildren(h("div", { class: "blank" }, h("p", {}, "Чек пуст. Отсканируйте первый товар."), h("p", {}, "Чтобы пробить несколько штук, введите 3* и отсканируйте.")));
  } else {
    rows = cart.map((line, i) => {
      const sum = h("td", { class: "num" }, money(lineTotal(line.product.price, line.qty)));
      const field = h("input", {
        class: "qty", inputmode: "decimal", value: qty(line.qty), disabled: !!line.mark, "aria-label": `Количество: ${line.product.name}`,
        onfocus: (e) => e.target.select(),
        onkeydown: (e) => (e.key === "Enter" || e.key === "Escape") && $("scan").focus(),
        onchange: (e) => {
          const value = parse(e.target.value, 3);
          if (!value || (line.product.whole && value % 1000)) toast(line.product.whole ? "Нужно целое число больше нуля" : "Нужно число больше нуля", true);
          else line.qty = value;
          drawCart();
        },
      });
      const short = line.product.stock < line.qty;
      return h("tr", {},
        h("td", {}, line.product.name, short && h("small", { class: "minus" }, `По учёту осталось ${qty(line.product.stock)} ${line.product.unit}`), line.mark && h("small", {}, "Маркировка отсканирована")),
        h("td", { class: "num" }, money(line.product.price)),
        h("td", { class: "num" }, field, ` ${line.product.unit}`),
        sum,
        h("td", { class: "num" }, h("button", { class: "btn small remove", type: "button", "aria-label": `Убрать ${line.product.name}`, onclick: () => { cart.splice(i, 1); drawCart(); $("scan").focus(); } }, "Убрать")));
    });
    box.replaceChildren(
      h("table", {},
        h("thead", {}, h("tr", {}, h("th", {}, "Товар"), h("th", { class: "num" }, "Цена"), h("th", { class: "num" }, "Количество"), h("th", { class: "num" }, "Сумма"), h("th", {}))),
        h("tbody", {}, rows)));
    box.scrollTop = box.scrollHeight;
  }
  $("totals").replaceChildren(
    h("dl", { class: "sum" },
      h("div", {}, h("dt", {}, "Позиций"), h("dd", {}, String(cart.length))),
      h("div", {}, h("dt", {}, "Сумма"), h("dd", {}, money(gross()))),
      h("div", {}, h("dt", {}, "Скидка"), h("dd", {}, discount ? `−${money(discount)}` : "0"))),
    h("div", { class: "row" },
      h("button", { class: "btn", type: "button", disabled: !cart.length, onclick: askDiscount }, "Скидка"),
      h("button", { class: "btn", type: "button", disabled: !cart.length, onclick: () => { cart = []; drawCart(); $("scan").focus(); } }, "Очистить чек")),
    h("div", { class: "due" }, h("span", { class: "muted" }, "К оплате, сум"), h("b", {}, money(total()))),
    h("button", { class: "btn primary huge", type: "button", id: "pay", disabled: !cart.length, onclick: askPayment }, "Оплата ", h("kbd", {}, "F9")),
    h("button", { class: "btn wide", type: "button", onclick: askShiftClose }, `Закрыть смену №${state.shift.number}`));
  // Новая строка или новое количество вздрагивают, сумма к оплате тоже.
  glass.cartDrawn(rows, cart, $("totals").querySelector(".due b"));
}

function askDiscount() {
  let percent = true;
  const field = h("input", { autofocus: true, inputmode: "decimal", "aria-label": "Размер скидки" });
  const choice = (label, value) => h("button", { type: "button", "aria-pressed": String(percent === value), onclick: (e) => {
    percent = value;
    for (const b of e.target.parentNode.children) b.setAttribute("aria-pressed", String(b === e.target));
    field.focus();
  } }, label);
  openDialog(h("form", { class: "form", onsubmit: (e) => {
    e.preventDefault();
    const value = parse(field.value || "0", 2);
    const amount = value === null ? null : percent ? Math.round((gross() * value) / 10000) : value;
    if (amount === null || amount > gross()) return toast("Скидка не может быть больше суммы чека", true);
    discount = amount;
    dialog.close();
    drawCart();
  } }, h("h2", {}, "Скидка на чек"), h("div", { class: "choice" }, choice("В процентах", true), choice("В сумах", false)), field,
    h("button", { class: "btn primary", type: "submit" }, "Применить")));
}

function askPayment() {
  if (!cart.length || dialog.open) return;
  const due = total();
  let way = "cash";
  const cashField = h("input", { inputmode: "decimal", "aria-label": "Получено наличными", placeholder: money(due) });
  const cardField = h("input", { inputmode: "decimal", "aria-label": "Картой" });
  const body = h("div", { class: "form" });
  const change = h("div", { class: "due" });
  const button = h("button", { class: "btn primary huge", type: "submit" }, "Пробить чек");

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
    change.replaceChildren(h("span", { class: "muted" }, !a ? "Проверьте суммы" : left < 0 ? "Не хватает, сум" : "Сдача, сум"), h("b", {}, a ? money(Math.abs(left)) : "—"));
    button.disabled = !a || left < 0;
  };
  const quick = [5000, 10000, 50000, 100000, 200000].map((note) => Math.ceil(due / (note * 100)) * note * 100);
  const draw = () => {
    const parts = [];
    if (way === "mixed") parts.push(h("label", { class: "field" }, h("span", {}, "Картой"), cardField));
    if (way !== "card") {
      parts.push(h("label", { class: "field" }, h("span", {}, "Получено наличными"), cashField));
      if (way === "cash") parts.push(h("div", { class: "row" }, [...new Set(quick)].filter((v) => v > due).slice(0, 4).map((v) =>
        h("button", { class: "btn", type: "button", onclick: () => { cashField.value = money(v); count(); button.focus(); } }, money(v)))));
      parts.push(change);
    } else parts.push(h("p", {}, "Проведите оплату на терминале, затем пробейте чек."));
    body.replaceChildren(...parts);
    count();
    (way === "card" ? button : way === "mixed" ? cardField : cashField).focus();
  };
  cashField.addEventListener("input", count);
  cardField.addEventListener("input", count);
  const choice = (label, value) => h("button", { type: "button", "aria-pressed": String(way === value), onclick: (e) => {
    way = value;
    for (const b of e.target.parentNode.children) b.setAttribute("aria-pressed", String(b === e.target));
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
  } }, h("div", { class: "due" }, h("span", { class: "muted" }, "К оплате, сум"), h("b", {}, money(due))),
    h("div", { class: "choice" }, choice("Наличные", "cash"), choice("Карта", "card"), choice("Вместе", "mixed")), body, button));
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
    h("h2", {}, receipt.kind === "sale" ? `Чек №${receipt.number} пробит` : `Возврат №${receipt.number} оформлен`),
    h("div", { class: "due" }, h("span", { class: "muted" }, receipt.kind === "sale" ? "Сдача, сум" : receipt.card ? "Верните на карту, сум" : "Отдайте покупателю, сум"), h("b", {}, money(receipt.kind === "sale" ? back : receipt.total))),
    print_error && h("p", { class: "problem" }, `Чек сохранён, но не напечатан. ${print_error}`),
    print_error && h("button", { class: "btn", type: "button", onclick: (e) => busy(e.currentTarget, () => invoke("reprint", { uuid: receipt.uuid }).then(() => toast("Напечатано"))) }, "Напечатать ещё раз"),
    h("button", { class: "btn primary huge", type: "button", autofocus: true, onclick: () => dialog.close() }, receipt.kind === "sale" ? "Следующий покупатель" : "Готово")));
}

// --- Смена ---

function drawShiftOpen() {
  // Обычно в ящике осталось столько, сколько насчитали при закрытии прошлой смены.
  const field = h("input", { name: "cash", inputmode: "decimal", value: String((state.last_cash ?? 0) / 100), autofocus: true });
  const button = h("button", { class: "btn primary huge", type: "submit" }, "Открыть смену");
  screen.replaceChildren(h("div", { class: "center" }, h("h1", {}, "Смена закрыта"), h("form", { class: "form", onsubmit: (e) => {
    e.preventDefault();
    busy(button, async () => { await invoke("open_shift", { cash: field.value || "0" }); await refresh(); show("sale"); });
  } }, h("label", { class: "field" }, h("span", {}, "Наличных в кассе сейчас, сум"), field), button)));
  field.focus();
  field.select();
}

async function askShiftClose() {
  if (cart.length) return toast("Сначала пробейте или очистите чек", true);
  await refresh();
  const s = state.shift;
  const field = h("input", { inputmode: "decimal", autofocus: true, required: true });
  const button = h("button", { class: "btn primary huge", type: "submit" }, "Закрыть смену");
  const row = (name, value) => h("div", {}, h("dt", {}, name), h("dd", {}, value));
  openDialog(h("form", { class: "form", onsubmit: (e) => {
    e.preventDefault();
    busy(button, async () => {
      const { shift, print_error } = await invoke("close_shift", { cash: field.value });
      const difference = shift.closing_cash - shift.expected_cash;
      dialog.close();
      await refresh();
      show("sale");
      const result = difference ? `${difference > 0 ? "излишек" : "недостача"} ${money(Math.abs(difference))} сум` : "касса сошлась";
      toast(`Смена №${shift.number} закрыта, ${result}.${print_error ? ` Отчёт не напечатан: ${print_error}` : ""}`, !!print_error || difference < 0);
    });
  } }, h("h2", {}, `Смена №${s.number}`),
    h("dl", { class: "sum" }, row("Чеков", String(s.sales)), row("Наличными", money(s.cash_sales)), row("Картой", money(s.card_sales)), row("Возвраты", money(s.cash_returns + s.card_returns)), row("Должно быть наличных", money(s.expected_cash))),
    h("label", { class: "field" }, h("span", {}, "Пересчитайте наличные, сум"), field), button));
}

// --- Заказ со склада ---

const draft = { warehouse: null, items: new Map(), uuid: crypto.randomUUID() };

async function drawOrder() {
  const warehouses = await invoke("warehouses").catch((e) => (fail(e), []));
  if (tab !== "order") return;
  if (!warehouses.length) {
    // Склад подключают в кабинете или админке; сервер сообщает об этом сам, а кнопка
    // забирает список сразу, если касса была без связи или событие не дошло.
    const again = h("button", { class: "btn", type: "button", onclick: () => busy(again, async () => { await invoke("sync_now"); if (tab === "order") await drawOrder(); }) }, "Проверить ещё раз");
    return screen.replaceChildren(h("div", { class: "blank", id: "order-empty" }, h("p", {}, "К магазину не подключён ни один склад. Это делает компания в веб-кабинете или администратор."), again));
  }
  if (!warehouses.some((w) => w.id === draft.warehouse)) { draft.warehouse = warehouses[0].id; draft.items.clear(); }
  const goods = h("tbody");
  const chosen = h("section");
  const input = h("input", { type: "search", placeholder: "Название или штрихкод", "aria-label": "Поиск на складе", oninput: () => load().catch(fail) });

  const load = async () => {
    const rows = await invoke("warehouse_goods", { warehouse: draft.warehouse, text: input.value });
    goods.replaceChildren(...rows.map((p) => h("tr", { class: "pick", onclick: () => { if (!draft.items.has(p.id)) draft.items.set(p.id, { ...p, qty: 1000 }); drawDraft(p.id); } },
      h("td", {}, p.name), h("td", { class: "num" }, `${qty(p.there)} ${p.unit}`), h("td", { class: "num " + (p.here <= 0 ? "minus" : "") }, qty(p.here)))));
    if (!rows.length) goods.replaceChildren(h("tr", {}, h("td", { colspan: 3, class: "muted" }, "На складе такого нет")));
  };
  const drawDraft = (focus) => {
    const items = [...draft.items.values()];
    const comment = h("input", { maxlength: 300, "aria-label": "Комментарий для склада", placeholder: "Комментарий для склада" });
    const button = h("button", { class: "btn primary", type: "button", onclick: () => busy(button, async () => {
      const wrong = items.find((i) => !i.qty || (i.whole && i.qty % 1000));
      if (wrong) throw `«${wrong.name}»: проверьте количество`;
      const sent = await invoke("order", { uuid: draft.uuid, warehouse: draft.warehouse, items: Object.fromEntries(items.map((i) => [i.id, i.qty])), comment: comment.value });
      draft.items.clear();
      draft.uuid = crypto.randomUUID();
      toast(`Заявка №${sent.number} отправлена на склад`);
      show("supply", sent.id);
    }) }, "Отправить заявку");
    chosen.replaceChildren(h("h2", {}, "Заявка"), items.length
      ? h("div", { class: "form" }, h("table", {}, h("tbody", {}, items.map((i) => h("tr", {}, h("td", {}, i.name),
          h("td", { class: "num" }, h("input", { class: "qty", id: `order-${i.id}`, inputmode: "decimal", value: qty(i.qty), "aria-label": `Заказать: ${i.name}`, onfocus: (e) => e.target.select(), oninput: (e) => (i.qty = parse(e.target.value, 3)) }), ` ${i.unit}`),
          h("td", { class: "num" }, h("button", { class: "btn small remove", type: "button", "aria-label": `Убрать ${i.name}`, onclick: () => { draft.items.delete(i.id); drawDraft(); } }, "Убрать")))))), comment, h("div", {}, button))
      : h("p", { class: "muted" }, "Нажмите на товар слева, чтобы добавить его в заявку."));
    if (focus) $(`order-${focus}`)?.focus();
  };
  const select = h("select", { "aria-label": "Склад", onchange: (e) => { draft.warehouse = Number(e.target.value); draft.items.clear(); drawDraft(); load().catch(fail); } },
    warehouses.map((w) => h("option", { value: String(w.id), selected: w.id === draft.warehouse }, w.name)));
  screen.replaceChildren(h("div", { class: "split" },
    h("section", {}, h("div", { class: "bar" }, select, input), h("table", {}, h("thead", {}, h("tr", {}, h("th", {}, "Товар"), h("th", { class: "num" }, "На складе"), h("th", { class: "num" }, "У нас"))), goods)),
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
const PROBLEMS = { short: "Недостача", damaged: "Брак", wrong: "Не тот товар", extra: "Лишнее" };
const LESS = ["short", "damaged", "wrong"];
/** Количество с сервера («2.500») в тысячных; пусто считается нулём. */
const milli = (text) => parse(text ?? "0", 3) ?? 0;
/** Разница со знаком: «−2 шт», «+0,5 кг». */
const signed = (diff, unit) => `${diff < 0 ? "−" : "+"}${qty(Math.abs(diff))} ${unit}`;
/** «1 строку», «2 строки», «5 строк». */
function plural(n, one, few, many) {
  const [last, two] = [n % 10, n % 100];
  return last === 1 && two !== 11 ? one : last >= 2 && last <= 4 && (two < 12 || two > 14) ? few : many;
}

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
  screen.replaceChildren(h("div", { class: "blank" }, h("p", {}, "Загружаю…")));
  let list;
  try {
    list = (await invoke("transfers")).transfers;
  } catch (error) {
    if (tab === "supply") screen.replaceChildren(h("div", { class: "blank" }, h("p", {}, `${error}. Поставки можно принять, когда появится интернет.`), h("button", { class: "btn", type: "button", onclick: () => drawSupply(selected, auto) }, "Попробовать ещё раз")));
    return;
  } finally {
    refresh();
  }
  if (tab !== "supply") return;
  if (!list.length) return screen.replaceChildren(h("div", { class: "blank" }, h("p", {}, "Заявок и поставок ещё не было."), h("button", { class: "btn", type: "button", onclick: () => show("order") }, "Заказать со склада")));
  const details = h("section");
  const waits = (t) => t.incoming && t.status === "shipped";
  const rows = list.map((t) => h("tr", {
    class: "pick", tabindex: "0", onkeydown: rowKeys(false),
    onclick: (e) => {
      rows.forEach((r) => r.classList.toggle("on", r === e.currentTarget));
      supply.selected = t.id;
      if (waits(t)) openCheck(t).catch(fail);
      else drawTransfer(details, t);
    } },
    h("td", {}, `№${t.number}`, h("small", {}, time(t.created_at))),
    h("td", {}, t.partner),
    h("td", {}, h("span", { class: `tag ${t.status}` }, t.status_label), t.unsettled > 0 && h("span", { class: "tag error" }, "Есть расхождения"))));
  screen.replaceChildren(h("div", { class: "split wide" }, h("section", {}, h("table", {}, h("tbody", {}, rows))), details));
  const index = Math.max(selected ? list.findIndex((t) => t.id === selected) : list.findIndex(waits), 0);
  // Вернулись из проверки: открыть её снова значило бы не выпустить кассира из неё.
  if (!auto && waits(list[index])) {
    rows[index].classList.add("on");
    supply.selected = list[index].id;
    details.replaceChildren(h("div", { class: "blank" }, h("p", {}, "Поставка ждёт проверки. Нажмите на неё, чтобы начать или продолжить: посчитанное хранится на этом компьютере.")));
  } else rows[index].click();
  rows[index].focus();
}

/** Поставка, которую уже не проверяют: заявка, принятая (с расхождениями), отменённая. */
function drawTransfer(details, t) {
  const amount = (v) => (v === null || v === undefined ? "" : qtyFormat.format(v));
  const received = t.status === "received";
  const cancel = h("button", { class: "btn", type: "button", onclick: () => busy(cancel, async () => {
    const done = await invoke("cancel_transfer", { id: t.id });
    toast("Заявка отменена");
    drawSupply(done.id);
  }) }, "Отменить заявку");
  // Недостачу решает отправитель: склад или, если отправлял магазин, компания в кабинете.
  const decision = (i) => i.settled_label || (LESS.includes(i.problem) && !i.settled
    ? h("span", { class: "tag requested" }, t.incoming ? "ждёт решения склада" : "ждёт решения в кабинете")
    : "");
  const head = received
    ? [h("th", {}, "Товар"), h("th", { class: "num" }, "Отгружено"), h("th", { class: "num" }, "Принято"), h("th", {}, "Расхождение"), h("th", {}, "Комментарий"), h("th", {}, t.incoming ? "Решение склада" : "Решение")]
    : [h("th", {}, "Товар"), h("th", { class: "num" }, "Заказано"), h("th", { class: "num" }, "Отгружено"), h("th", { class: "num" }, "Принято")];
  const line = (i) => {
    if (!received) return h("tr", {}, h("td", {}, i.name, h("small", {}, i.unit)), h("td", { class: "num" }, amount(i.requested)), h("td", { class: "num" }, amount(i.shipped)), h("td", { class: "num" }, amount(i.received)));
    const diff = milli(i.received) - milli(i.shipped);
    return h("tr", {},
      h("td", {}, i.name, h("small", {}, i.unit)),
      h("td", { class: "num" }, amount(i.shipped)),
      h("td", { class: "num" }, amount(i.received)),
      h("td", {}, i.problem_label || "", diff ? h("small", { class: diff < 0 ? "minus" : "more" }, signed(diff, i.unit)) : null),
      h("td", {}, i.note || ""),
      h("td", {}, decision(i)));
  };
  put(details,
    h("h2", {}, `№${t.number} `, h("span", { class: `tag ${t.status}` }, t.status_label), t.unsettled > 0 && h("span", { class: "tag error" }, "Есть расхождения")),
    h("dl", { class: "facts" }, h("dt", {}, t.incoming ? "Откуда" : "Куда"), h("dd", {}, t.partner), h("dt", {}, "Создано"), h("dd", {}, time(t.created_at)),
      ...(t.comment ? [h("dt", {}, "Комментарий"), h("dd", {}, t.comment)] : []), ...(t.reject_reason ? [h("dt", {}, "Причина отказа"), h("dd", {}, t.reject_reason)] : []),
      ...(t.receive_note ? [h("dt", {}, "Комментарий к приёмке"), h("dd", {}, t.receive_note)] : [])),
    h("table", {}, h("thead", {}, h("tr", {}, head)), h("tbody", {}, t.items.map(line))),
    t.incoming && t.unsettled > 0 ? h("p", { class: "muted", style: "margin-top:var(--space-md)" }, "Склад решит, что делать с недостачей: вернуть товар себе на остаток или списать как потерю.") : null,
    t.incoming && t.status === "requested" ? h("div", { class: "row", style: "margin-top:var(--space-md)" }, cancel) : null);
}

/** Приехавшая поставка: проверка с того места, где остановились. */
async function openCheck(t) {
  // Ушли из проверки и сразу вернулись: сначала дописываем то, что ещё не сохранилось.
  await supply.flush?.();
  const saved = await invoke("supply_check", { id: t.id }).catch(() => null);
  if (tab !== "supply" || supply.selected !== t.id) return;
  drawCheck(t, saved);
}

/**
 * Проверка поставки перед приёмкой. Кассир считает товар сканером («3*» перед кодом — сразу три)
 * или вводит количество руками. «Принять» — сколько годного товара кладут на остаток; если не
 * сходится с отгруженным, выбирают почему. Ход проверки сохраняется на компьютере.
 */
function drawCheck(t, saved) {
  supply.checking = t.id;
  const marks = new Set(Array.isArray(saved?.marks) ? saved.marks : []);
  const input = h("input", { id: "scan", type: "search", autocomplete: "off", spellcheck: "false", placeholder: "Сканируйте товар из поставки, чтобы посчитать", "aria-label": "Товар из поставки" });
  const note = h("input", { maxlength: 300, autocomplete: "off", value: typeof saved?.note === "string" ? saved.note : "", "aria-label": "Комментарий к приёмке" });
  const progress = h("p", { role: "status" });
  const rest = h("button", { class: "btn wide", type: "button" }, "Остальное сходится");
  const accept = h("button", { id: "accept", class: "btn primary huge", type: "button" }, "Принять товар");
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
    saving = saving.then(() => invoke("supply_check_save", { id: t.id, data: snapshot })).catch(fail);
    return saving;
  };
  const save = () => { dirty = true; clearTimeout(timer); timer = setTimeout(saveNow, 500); };
  supply.flush = saveNow;

  const count = () => {
    const done = lines.filter((l) => l.got !== null && !l.bad);
    const off = done.filter((l) => l.got !== l.shipped).length;
    progress.textContent = `Проверено ${done.length} из ${lines.length} · расхождений: ${off}`;
    accept.disabled = done.length < lines.length;
    rest.disabled = !lines.some((l) => l.got === null && !l.bad);
  };
  const drawProblem = (line) => {
    if (line.got === null) return line.cell.replaceChildren();
    const diff = line.got - line.shipped;
    if (!diff) return line.cell.replaceChildren(h("span", { class: "muted" }, "сходится"));
    const shown = h("span", { class: diff < 0 ? "minus" : "more" }, signed(diff, line.item.unit));
    if (diff > 0) return line.cell.replaceChildren(h("span", { class: "diff" }, PROBLEMS.extra, shown));
    const choice = h("select", {
      "aria-label": `Расхождение: ${line.item.name}`,
      onchange: (e) => { line.kind = line.less = e.target.value; count(); save(); saveNow(); },
    }, LESS.map((kind) => h("option", { value: kind, selected: kind === line.kind }, PROBLEMS[kind])));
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

  const lines = t.items.map((i) => {
    const was = saved?.lines?.[i.id] || {};
    const line = { item: i, shipped: milli(i.shipped), got: Number.isInteger(was.qty) && was.qty >= 0 ? was.qty : null, less: LESS.includes(was.kind) ? was.kind : "short", kind: "", bad: false, cell: h("td") };
    if (line.got !== null) line.kind = line.got < line.shipped ? line.less : line.got > line.shipped ? "extra" : "";
    line.field = h("input", {
      class: "qty", inputmode: "decimal", autocomplete: "off", placeholder: "—", value: line.got === null ? "" : qty(line.got), "aria-label": `Принять: ${i.name}`,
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
    } }, "Сходится");
    line.comment = h("input", {
      class: "note", maxlength: 300, autocomplete: "off", value: typeof was.note === "string" ? was.note : "", "aria-label": `Комментарий: ${i.name}`,
      oninput: () => save(),
      onchange: () => saveNow(),
      onkeydown: (e) => {
        if (e.key === "Escape") return input.focus();
        if (e.key === "Enter") { e.preventDefault(); (next(line)?.field ?? input).focus(); }
      },
    });
    line.row = h("tr", {},
      h("td", {}, i.name, h("small", {}, i.unit)),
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
    if (tab !== "supply" || supply.checking !== t.id) return;
    let line;
    let whole;
    if (found) {
      const same = lines.filter((l) => l.item.product === found.product.id);
      if (!same.length) return toast(`${found.product.name}: этого товара нет в поставке`, true);
      line = same.find((l) => l.got === null || l.got < l.shipped) || same[0];
      whole = found.product.whole;
      if (found.mark) {
        // Код маркировки один на штуку: тот же код второй раз не считается.
        if (marks.has(found.mark)) return toast("Этот код маркировки уже посчитан", true);
        marks.add(found.mark);
        amount = 1000;
      }
    } else {
      // Товар без штрихкода находят по названию среди строк поставки.
      const words = text.toLowerCase().split(/\s+/);
      const like = lines.filter((l) => words.every((w) => l.item.name.toLowerCase().includes(w)));
      if (like.length !== 1) return toast(like.length ? `«${text}»: подходит несколько товаров, уточните` : `Не найдено: ${text}`, true);
      line = like[0];
      whole = line.item.whole !== false;
    }
    line.row.scrollIntoView({ block: "nearest" });
    // Весовой товар взвешивают: курсор встаёт в его строку.
    if (!amount && !whole) return line.field.focus();
    const add = amount || 1000;
    if (whole && add % 1000) return toast(`«${line.item.name}» считается целыми: ${line.item.unit}`, true);
    const before = line.got ?? 0;
    take(line, before + add);
    line.row.classList.remove("hit");
    void line.row.offsetWidth;
    line.row.classList.add("hit");
    if (before <= line.shipped && line.got > line.shipped) toast(`${line.item.name}: уже больше, чем отгружено`, true);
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
      h("h2", {}, `Отметить ${n} ${plural(n, "непроверенную строку", "непроверенные строки", "непроверенных строк")} как «сходится»?`),
      h("p", { class: "muted" }, "В них встанет столько, сколько отгрузил склад."),
      h("div", { class: "row" },
        h("button", { class: "btn primary", type: "button", autofocus: true, onclick: () => { empty.forEach((l) => take(l, l.shipped)); saveNow(); dialog.close(); } }, "Отметить"),
        h("button", { class: "btn", type: "button", onclick: () => dialog.close() }, "Отмена"))));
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
      const done = await invoke("receive", { id: t.id, quantities, problems, note: note.value });
      if (dialog.open) dialog.close();
      supply.checking = null;
      toast(Object.values(problems).some((p) => p.kind) ? "Товар принят, расхождения ушли складу" : "Товар принят на остаток");
      drawSupply(done.id);
    } catch (error) {
      closed = false;
      saveNow();
      throw error;
    }
  };
  accept.addEventListener("click", () => {
    if (lines.some((l) => l.got === null || l.bad)) return toast("Сначала проверьте все строки", true);
    const off = lines.filter((l) => l.got !== l.shipped);
    if (!off.length) return busy(accept, send);
    openDialog(h("div", { class: "form" },
      h("h2", {}, "Принять с расхождениями?"),
      h("ul", { class: "problems" }, off.map((l) => h("li", {}, `${PROBLEMS[l.kind]}: ${l.item.name} — ${qty(Math.abs(l.got - l.shipped))} ${l.item.unit}`))),
      h("p", { class: "muted" }, "Склад увидит расхождения и решит, что с ними делать."),
      h("div", { class: "row" },
        h("button", { class: "btn primary", type: "button", autofocus: true, onclick: (e) => busy(e.currentTarget, () => send().catch((error) => { dialog.close(); throw error; })) }, "Принять с расхождениями"),
        h("button", { class: "btn", type: "button", onclick: () => dialog.close() }, "Вернуться к проверке"))));
  });

  const back = h("button", { class: "link", type: "button", onclick: () => busy(null, async () => {
    await saveNow();
    supply.checking = null;
    await drawSupply(t.id, false);
  }) }, "← Все поставки");
  const restart = h("button", { class: "link", type: "button", onclick: () => openDialog(h("div", { class: "form" },
    h("h2", {}, "Начать проверку заново?"),
    h("p", {}, "Всё, что посчитали и отметили в этой поставке, сотрётся."),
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
      } }, "Начать заново"),
      h("button", { class: "btn", type: "button", onclick: () => dialog.close() }, "Отмена")))) }, "Начать заново");

  screen.replaceChildren(h("div", { class: "till inspect" },
    h("div", { class: "left" },
      h("div", { class: "head" }, back, h("h2", {}, `Проверка поставки №${t.number}`)),
      h("div", { class: "finder" }, input),
      h("p", { class: "muted" }, "«Принять» — сколько годного товара кладёте на остаток. Брак и чужой товар не считайте: если не сходится, выберите почему."),
      h("div", { class: "list" }, h("table", {},
        h("thead", {}, h("tr", {}, h("th", {}, "Товар"), h("th", { class: "num" }, "Отгружено"), h("th", { class: "num" }, "Принять"), h("th", {}, "Расхождение"), h("th", {}, "Комментарий"))),
        h("tbody", {}, lines.map((l) => l.row))))),
    h("aside", { class: "right" },
      h("dl", { class: "facts" }, h("dt", {}, "Откуда"), h("dd", {}, t.partner), h("dt", {}, "Создано"), h("dd", {}, time(t.created_at)),
        ...(t.comment ? [h("dt", {}, "Комментарий"), h("dd", {}, t.comment)] : [])),
      progress,
      rest,
      h("label", { class: "field" }, h("span", {}, "Комментарий к приёмке"), note),
      h("p", { class: "muted" }, "Посчитанное сохраняется на этом компьютере: можно прерваться и вернуться позже."),
      h("div", { class: "due" }, accept, h("p", { class: "muted" }, "F9: принять, F2: к сканеру"), restart))));
  lines.forEach((l) => drawProblem(l));
  count();
  input.focus();
}

// --- Товары ---

/** Подсказки причин в окнах «Добавить» и «Списать»; можно написать и свою. */
const REASONS = {
  add: ["Нашёлся при пересчёте", "Вернули без чека", "Ошибка в приходе"],
  writeoff: ["Брак", "Порча", "Истёк срок", "Недостача при пересчёте"],
};

/** Товары и остатки. Работает без связи, из базы на компьютере; менять остаток можно только на связи. */
async function drawGoods() {
  const shop = !isWarehouse();
  const input = h("input", { id: "scan", type: "search", autocomplete: "off", spellcheck: "false", placeholder: "Название, артикул или штрихкод", "aria-label": "Поиск товара", onfocus: (e) => e.target.select() });
  const body = h("tbody");
  const more = h("p", { class: "muted", hidden: true }, "Показаны первые 60, уточните поиск");
  const details = h("section", {}, h("div", { class: "blank" }, h("p", {}, "Выберите товар в списке или отсканируйте его.")));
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
    const cell = rows.find((r) => r.dataset.id === String(id))?.lastElementChild;
    if (cell) {
      cell.textContent = `${qty(card.stock)} ${card.unit}`;
      cell.className = "num " + (card.stock <= 0 ? "minus" : "");
    }
    drawCard(details, card, () => open(id).catch(fail));
  };
  const fill = (found) => {
    rows = found.map((p) => h("tr", { class: "pick", tabindex: "0", "data-id": p.id, onkeydown: rowKeys(true, () => input.focus()), onclick: () => open(p.id).catch(fail) },
      h("td", {}, p.name, p.sku ? h("small", {}, p.sku) : null),
      shop && h("td", { class: "num" }, money(p.price)),
      h("td", { class: "num " + (p.stock <= 0 ? "minus" : "") }, `${qty(p.stock)} ${p.unit}`)));
    body.replaceChildren(...(rows.length ? rows : [h("tr", {}, h("td", { colspan: 3, class: "muted" }, "Ничего не нашлось"))]));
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
      if (!list.length) return toast(`Не найдено: ${text}`, true);
      input.select();
      await open(list[0].id);
    } catch (error) { fail(error); }
  });
  screen.replaceChildren(h("div", { class: "split" },
    h("section", {}, h("div", { class: "bar" }, input),
      h("table", {}, h("thead", {}, h("tr", {}, h("th", {}, "Товар"), shop && h("th", { class: "num" }, "Цена"), h("th", { class: "num" }, "Здесь"))), body), more),
    details));
  input.focus();
  await load();
}

/** Карточка товара: что о нём знает компьютер и кнопки изменения остатка. */
function drawCard(details, card, changed) {
  const act = (kind, label) => h("button", { class: "btn", type: "button", onclick: (e) => busy(e.currentTarget, () => askAdjust(card.id, kind, changed)) }, label);
  put(details,
    h("h2", {}, card.name),
    h("p", { class: "here" }, "Здесь: ", h("b", { class: card.stock <= 0 ? "minus" : "" }, `${qty(card.stock)} ${card.unit}`)),
    h("dl", { class: "facts" },
      h("dt", {}, "Артикул"), h("dd", {}, card.sku || "—"),
      h("dt", {}, "Единица"), h("dd", {}, card.unit),
      h("dt", {}, "Цена продажи"), h("dd", {}, `${money(card.price)} сум`),
      h("dt", {}, "Штрихкоды"), h("dd", { class: "codes" }, card.barcodes.length ? card.barcodes.join(", ") : "нет"),
      card.is_marked && [h("dt", {}, "Маркировка"), h("dd", {}, "код с каждой штуки")]),
    card.warehouses.length
      ? [h("h3", {}, "На складах"), h("dl", { class: "facts" }, card.warehouses.flatMap((w) => [h("dt", {}, w.name), h("dd", { class: w.qty <= 0 ? "minus" : "" }, `${qty(w.qty)} ${card.unit}`)]))]
      : null,
    h("div", { class: "row" }, act("add", "Добавить"), act("writeoff", "Списать")),
    state.manager ? null : h("p", { class: "muted", style: "margin-top:var(--space-xs)" }, "Добавить и списать может менеджер: программа попросит его логин и пароль."));
}

/**
 * «Добавить» или «Списать». Остаток меняет менеджер: если вошёл не он, окно просит его логин
 * и пароль. Пароль уходит на сервер с этим запросом и стирается из окна после каждой попытки.
 */
async function askAdjust(id, kind, changed) {
  if (!state.online) return toast("Нет связи с сервером: остатки меняются только на связи.", true);
  const info = await invoke("adjust_info");
  const title = kind === "add" ? "Добавить товар" : "Списать товар";
  if (!info.manager && !info.has_manager) {
    return openDialog(h("div", { class: "form" },
      h("h2", {}, title),
      h("p", {}, `Добавлять и списывать товар может только менеджер. У этого ${isWarehouse() ? "склада" : "магазина"} менеджера нет: обратитесь к администраторам.`),
      h("div", { class: "row" }, h("button", { class: "btn primary", type: "button", autofocus: true, onclick: () => dialog.close() }, "Понятно"))));
  }
  const card = await invoke("product_info", { id });
  // Один номер на окно: повтор после обрыва связи не проведёт изменение дважды.
  const uuid = crypto.randomUUID();
  const reasons = kind === "add" ? REASONS.add : [...REASONS.writeoff, isWarehouse() ? "Для нужд склада" : "Для нужд магазина"];
  const amount = h("input", { inputmode: "decimal", autocomplete: "off", required: true, autofocus: true });
  const reason = h("input", { list: "reasons", maxlength: 300, autocomplete: "off", required: true });
  const login = h("input", { autocomplete: "off", autocapitalize: "off", spellcheck: "false", required: true });
  const password = h("input", { type: "password", autocomplete: "off", required: true });
  const problem = h("p", { class: "problem", role: "alert" });
  const button = h("button", { class: "btn primary", type: "submit" }, "Провести");
  openDialog(h("form", { class: "form", onsubmit: (e) => {
    e.preventDefault();
    problem.textContent = "";
    const value = parse(amount.value, 3);
    if (!value || (card.whole && value % 1000)) {
      problem.textContent = card.whole ? "Нужно целое число больше нуля" : "Нужно число больше нуля";
      return amount.select();
    }
    // Сканер мог прочитать штрихкод прямо в это поле.
    if (value >= 1e9) { problem.textContent = "Похоже на штрихкод. Введите количество"; return amount.select(); }
    busy(button, async () => {
      try {
        const manager = info.manager ? null : { username: login.value, password: password.value };
        const done = await invoke("adjust", { kind, product: id, qty: amount.value, reason: reason.value, manager, uuid });
        dialog.close();
        toast(`Остаток обновлён: было ${qty(done.before)} ${card.unit}, стало ${qty(done.after)} ${card.unit}`);
        changed?.();
      } catch (error) {
        problem.textContent = error;
        // Пароль стёрт: менеджеру ввести его снова; «не менеджер» — значит, не тот логин.
        (info.manager ? amount : String(error).includes("не менеджер") ? login : password).focus();
      } finally {
        password.value = "";
      }
    });
  } },
    h("h2", {}, title),
    h("p", {}, card.name),
    h("p", { class: "muted" }, `Сейчас: ${qty(card.stock)} ${card.unit}`),
    h("label", { class: "field" }, h("span", {}, `Количество, ${card.unit}`), amount),
    h("label", { class: "field" }, h("span", {}, "Причина"), reason, h("datalist", { id: "reasons" }, reasons.map((text) => h("option", { value: text })))),
    info.manager ? null : h("fieldset", { class: "manager" },
      h("legend", {}, "Подтверждение менеджера"),
      h("p", { class: "muted" }, "Остатки меняет менеджер: попросите его ввести логин и пароль."),
      h("label", { class: "field" }, h("span", {}, "Логин"), login),
      h("label", { class: "field" }, h("span", {}, "Пароль"), password)),
    problem,
    h("div", { class: "row" }, button, h("button", { class: "btn", type: "button", onclick: () => dialog.close() }, "Отмена"))));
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
        if (value === null) throw "Проверьте количество для возврата";
        if (value) lines.push({ pos, qty: value });
      }
      const result = await invoke("refund", { origin: r.uuid, lines, toCard });
      showDone(result);
      await refresh();
      if (tab === "history") drawHistory(result.receipt.uuid);
    });
    details.replaceChildren(
      h("h2", {}, `${r.kind === "sale" ? "Чек" : "Возврат"} №${r.number}`),
      h("dl", { class: "facts" }, h("dt", {}, "Время"), h("dd", {}, time(r.sold_at)), h("dt", {}, "Кассир"), h("dd", {}, r.cashier), h("dt", {}, "Оплата"), h("dd", {}, [r.cash && `наличные ${money(r.cash)}`, r.card && `карта ${money(r.card)}`].filter(Boolean).join(", ") || "0"),
        h("dt", {}, "Сервер"), h("dd", {}, r.synced ? "чек принят" : r.error ? h("span", { class: "minus" }, `не принят: ${r.error}`) : "ждёт отправки")),
      h("table", {}, h("thead", {}, h("tr", {}, h("th", {}, "Товар"), h("th", { class: "num" }, "Количество"), h("th", { class: "num" }, "Сумма"), canReturn && h("th", { class: "num" }, "Вернуть"))),
        h("tbody", {}, r.items.map((i) => {
          const field = canReturn && h("input", { class: "qty", inputmode: "decimal", placeholder: "0", disabled: i.returnable <= 0, "aria-label": `Вернуть: ${i.name}`, onfocus: (e) => e.target.select() });
          if (field) fields.set(i.pos, field);
          return h("tr", {}, h("td", {}, i.name, canReturn && i.returnable < i.qty && h("small", {}, `Осталось вернуть ${qty(i.returnable)}`)), h("td", { class: "num" }, `${qty(i.qty)} ${i.unit}`), h("td", { class: "num" }, money(i.total)), canReturn && h("td", { class: "num" }, field));
        }), h("tr", {}, h("td", { colspan: 2 }, h("strong", {}, "Итого")), h("td", { class: "num" }, h("strong", {}, money(r.total))), canReturn && h("td", {})))),
      h("div", { class: "row", style: "margin-top:var(--space-md)" },
        canReturn && h("button", { class: "btn", type: "button", onclick: () => r.items.forEach((i) => i.returnable > 0 && (fields.get(i.pos).value = qty(i.returnable))) }, "Вернуть всё"),
        canReturn && h("button", { class: "btn", type: "button", onclick: back(false) }, "Вернуть наличными"),
        canReturn && h("button", { class: "btn", type: "button", onclick: back(true) }, "Вернуть на карту"),
        h("button", { class: "btn", type: "button", onclick: (e) => busy(e.currentTarget, () => invoke("reprint", { uuid: r.uuid }).then(() => toast("Копия напечатана"))) }, "Напечатать копию")));
  };
  const load = async (number = null) => {
    const list = await invoke("history", { number });
    const rows = list.map((r) => h("tr", { class: "pick", tabindex: "0", onkeydown: (e) => e.key === "Enter" && e.currentTarget.click(), onclick: (e) => { rows.forEach((x) => x.classList.toggle("on", x === e.currentTarget)); open(r); } },
      h("td", {}, `№${r.number}`), h("td", { class: "muted" }, time(r.sold_at)), h("td", {}, r.kind === "return" && h("span", { class: "tag" }, "Возврат"), r.error && h("span", { class: "tag error" }, "Не принят")), h("td", { class: "num" }, `${r.kind === "return" ? "−" : ""}${money(r.total)}`)));
    body.replaceChildren(...rows);
    details.replaceChildren();
    if (rows.length) rows[Math.max(list.findIndex((r) => r.uuid === selected), 0)].click();
    else body.replaceChildren(h("tr", {}, h("td", { class: "muted" }, number ? "Чека с таким номером нет на этой кассе" : "Чеков ещё не было")));
  };
  const input = h("input", { type: "search", inputmode: "numeric", placeholder: "Номер чека", "aria-label": "Номер чека", oninput: (e) => { const n = parseInt(e.target.value, 10); load(n > 0 ? n : null).catch(fail); } });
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
  const exit = h("button", { class: "btn", type: "button", onclick: () => busy(exit, () => logOut().catch((error) => { problem.textContent = error; })) }, "Выйти");
  openDialog(h("div", { class: "form" },
    h("div", { class: "who-head" },
      paintAvatar(h("span", { class: "avatar", "aria-hidden": "true" }), p.name || state.cashier),
      h("div", {}, h("h2", {}, "Профиль"), h("p", { class: "muted" }, p.username))),
    p.note ? h("p", { class: "notes" }, p.note) : null,
    h("dl", { class: "facts" },
      fact("Имя", p.name || "не указано"),
      fact("Логин", p.username),
      fact("Роль", p.role_label),
      fact(shop ? "Магазин" : "Склад", p.place),
      fact("Компания", p.company),
      fact(shop ? "Касса" : "Компьютер", p.device),
      fact("Вошли в программу", p.logged_in_at && time(p.logged_in_at)),
      fact("Последний вход в кабинет", p.online && (p.last_login ? time(p.last_login) : "не было")),
      fact("Сервер", p.server)),
    p.online ? null : h("p", { class: "muted" }, "Пароль меняется только на связи с сервером."),
    problem,
    h("div", { class: "row" },
      h("button", { class: "btn primary", type: "button", disabled: !p.online, onclick: askPassword }, "Сменить пароль"),
      exit,
      // Фокус на «Закрыть»: Enter от сканера, пока окно открыто, ничего не испортит.
      h("button", { class: "btn", type: "button", autofocus: true, onclick: () => dialog.close() }, "Закрыть"))));
}
$("cashier").addEventListener("click", (e) => busy(e.currentTarget, askProfile));

/** Смена пароля. Пароли уходят на сервер этим запросом и стираются из окна после каждой попытки. */
function askPassword() {
  const secret = (autocomplete, autofocus = false) => h("input", { type: "password", autocomplete, autofocus, required: true });
  const old = secret("current-password", true);
  const fresh = secret("new-password");
  const again = secret("new-password");
  const problem = h("p", { class: "problem", role: "alert" });
  const button = h("button", { class: "btn primary", type: "submit" }, "Сменить пароль");
  const clear = () => { old.value = ""; fresh.value = ""; again.value = ""; };
  openDialog(h("form", { class: "form", onsubmit: (e) => {
    e.preventDefault();
    problem.textContent = "";
    if (fresh.value !== again.value) {
      problem.textContent = "Введенные пароли не совпадают";
      clear();
      return old.focus();
    }
    busy(button, async () => {
      try {
        const done = await invoke("change_password", { old: old.value, new: fresh.value });
        dialog.close();
        toast(`${done} На других компьютерах и в кабинете войдите с новым паролем.`);
      } catch (error) {
        problem.textContent = error;
        old.focus();
      } finally {
        clear();
      }
    });
  } },
    h("h2", {}, "Сменить пароль"),
    h("label", { class: "field" }, h("span", {}, "Старый пароль"), old),
    h("label", { class: "field" }, h("span", {}, "Новый пароль"), fresh, h("small", {}, "Не короче 8 символов, не только цифры")),
    h("label", { class: "field" }, h("span", {}, "Новый пароль ещё раз"), again),
    h("p", { class: "muted" }, "Другие ваши сессии в программе и в кабинете завершатся, здесь вход останется."),
    problem,
    h("div", { class: "row" }, button, h("button", { class: "btn", type: "button", onclick: () => dialog.close() }, "Отмена"))));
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
const CODEPAGES = [
  [17, "17 — Epson, Xprinter, HPRT, Sunmi"],
  [7, "7 — Rongta, АТОЛ RP-326"],
  [59, "59 — китайские POS-58 и POS-80"],
];

/** Кодовая страница: готовые номера и «Другой номер…» с полем для своего. */
function codepageField(current) {
  const known = CODEPAGES.some(([n]) => n === current);
  const number = h("input", { type: "number", min: 0, max: 255, step: 1, inputmode: "numeric", value: String(current), "aria-label": "Номер кодовой страницы", hidden: known, disabled: known });
  const preset = h("select", { "aria-label": "Кодовая страница", onchange: () => {
    const other = preset.value === "other";
    // Скрытое поле не проверяется формой: иначе «Сохранить» молча не срабатывал бы.
    number.hidden = number.disabled = !other;
    number.removeAttribute("aria-invalid");
    if (other) { number.focus(); number.select(); }
  } },
    CODEPAGES.map(([n, label]) => h("option", { value: String(n), selected: n === current }, label)),
    h("option", { value: "other", selected: !known }, "Другой номер…"));
  /** Выбранный номер; ошибка, если свой номер не от 0 до 255. */
  const value = () => {
    if (preset.value !== "other") return Number(preset.value);
    const n = Number(number.value.trim());
    if (!number.value.trim() || !Number.isInteger(n) || n < 0 || n > 255) {
      number.setAttribute("aria-invalid", "true");
      number.focus();
      throw "Номер кодовой страницы: целое число от 0 до 255";
    }
    number.removeAttribute("aria-invalid");
    return n;
  };
  const field = h("div", { class: "field" },
    h("span", {}, "Кодовая страница"),
    h("div", { class: "codepage" }, preset, number),
    h("small", {}, "Номер русской кодировки CP866 в принтере: если вместо букв печатаются знаки, выберите другой вариант и нажмите «Проверить печать»."),
    h("small", {}, "Ў печатается, а Қ, Ғ, Ҳ в CP866 нет: на чеке они будут К, Г, Х."));
  return { field, value };
}

/** «Тема»: светлая, тёмная или как в системе (theme.js). */
function themeField() {
  const current = window.omborTheme?.choice() ?? "system";
  const choice = (label, value) => h("button", { type: "button", "aria-pressed": String(current === value), onclick: (e) => {
    window.omborTheme?.set(value);
    for (const b of e.currentTarget.parentNode.children) b.setAttribute("aria-pressed", String(b === e.currentTarget));
  } }, label);
  return h("div", { class: "field" },
    h("span", { id: "theme-label" }, "Тема"),
    h("div", { class: "choice", role: "group", "aria-labelledby": "theme-label" }, choice("Светлая", "light"), choice("Тёмная", "dark"), choice("Как в системе", "system")),
    h("small", {}, "«Как в системе» — тема меняется вместе с Windows."));
}

async function drawSettings() {
  const { settings, available } = await invoke("printer_settings");
  if (tab !== "settings") return;
  const target = h("div");
  const codepage = codepageField(settings.codepage);
  const read = () => {
    const data = new FormData(form);
    return { kind: data.get("kind"), target: (data.get("target") || "").trim(), baud: Number(data.get("baud") || 9600), width: Number(data.get("width")), codepage: codepage.value(), auto: data.has("auto"), drawer: data.has("drawer") };
  };
  const option = (value, label, current) => h("option", { value: String(value), selected: String(value) === String(current) }, label);
  const names = (list) => [...new Set([...list, settings.target].filter(Boolean))].map((n) => option(n, n, settings.target));
  const drawTarget = (kind) => target.replaceChildren(
    ...(kind === "network" ? [h("label", { class: "field" }, h("span", {}, "Адрес принтера"), h("input", { name: "target", value: settings.target, placeholder: "192.168.1.50" }))]
      : kind === "windows" ? [h("label", { class: "field" }, h("span", {}, "Принтер"), h("select", { name: "target" }, names(available.windows)))]
      : kind === "serial" ? [h("label", { class: "field" }, h("span", {}, "Порт"), h("select", { name: "target" }, names(available.serial))), h("label", { class: "field" }, h("span", {}, "Скорость"), h("select", { name: "baud" }, [9600, 19200, 38400, 115200].map((b) => option(b, b, settings.baud))))]
      : []));
  const test = h("button", { class: "btn", type: "button", onclick: () => busy(test, () => invoke("test_print", { settings: read() }).then(() => toast("Отправлено на принтер. Если буквы на листке ровные, номер подходит"))) }, "Проверить печать");
  const save = h("button", { class: "btn primary", type: "submit" }, "Сохранить");
  const form = h("form", { class: "form", onsubmit: (e) => { e.preventDefault(); busy(save, () => invoke("save_printer", { settings: read() }).then(() => toast("Сохранено"))); } },
    h("h2", {}, "Чековый принтер"),
    h("label", { class: "field" }, h("span", {}, "Подключение"), h("select", { name: "kind", onchange: (e) => { settings.target = ""; drawTarget(e.target.value); } },
      option("none", "Без принтера", settings.kind), option("windows", "Принтер Windows (USB)", settings.kind), option("network", "По сети", settings.kind), option("serial", "COM-порт", settings.kind))),
    target,
    h("label", { class: "field" }, h("span", {}, "Ширина ленты"), h("select", { name: "width" }, option(48, "80 мм", settings.width), option(32, "58 мм", settings.width))),
    codepage.field,
    h("label", { class: "check" }, h("input", { type: "checkbox", name: "auto", checked: settings.auto }), "Печатать чек сразу после продажи"),
    h("label", { class: "check" }, h("input", { type: "checkbox", name: "drawer", checked: settings.drawer }), "Открывать денежный ящик при оплате наличными"),
    h("div", { class: "row" }, save, test));
  const exit = h("button", { class: "btn", type: "button", onclick: () => busy(exit, logOut) }, "Выйти");
  const change = h("button", { class: "btn", type: "button", onclick: () => busy(change, askServer) }, "Сменить сервер");
  const shop = !isWarehouse();
  screen.replaceChildren(h("div", { class: "settings" }, shop ? form : null, h("div", { class: "form" },
    h("h2", {}, shop ? "Касса" : "Программа склада"),
    h("dl", { class: "facts" }, h("dt", {}, shop ? "Магазин" : "Склад"), h("dd", {}, state.store), h("dt", {}, shop ? "Касса" : "Компьютер"), h("dd", {}, state.device), h("dt", {}, shop ? "Кассир" : "Сотрудник"), h("dd", {}, state.cashier), h("dt", {}, "Менеджер"), h("dd", {}, state.manager ? "да" : "нет"), h("dt", {}, "Сервер"), h("dd", {}, state.server), h("dt", {}, "Обмен"), h("dd", {}, state.last_sync ? time(state.last_sync) : "ещё не было"), h("dt", {}, "Канал"), h("dd", {}, state.channel === "ws" ? "WebSocket" : "HTTP, запасной"), h("dt", {}, "Версия"), h("dd", {}, state.version)),
    shop ? h("p", { class: "muted" }, "Фискальная касса не подключена, поэтому чеки печатаются с пометкой «нефискальный».") : null,
    h("div", { class: "row" }, exit, change),
    // Хранится на этом компьютере. Выключенное стекло — простой вид, всё появляется сразу.
    h("h2", {}, "Экран"),
    themeField(),
    h("label", { class: "check" }, h("input", { type: "checkbox", role: "switch", checked: glass.enabled(), onchange: (e) => glass.enable(e.target.checked) }), "Стекло и анимации"),
    h("p", { class: "muted" }, glass.calm()
      ? "Система просит меньше движения, поэтому анимаций нет, а стекло остаётся."
      : "Полупрозрачные панели и плавные движения. Если компьютер тормозит, выключите: панели станут непрозрачными, всё будет появляться сразу."))));
  drawTarget(settings.kind);
}

// --- Склад: приход со сканера ---

const UNITS = [["pcs", "шт"], ["kg", "кг"], ["l", "л"], ["m", "м"], ["m2", "м²"], ["pack", "упак"], ["set", "компл"]];

/** Сколько пришло: окно после скана. Enter добавляет и возвращает к сканеру. */
function askAmount(product, then) {
  const field = h("input", { inputmode: "decimal", value: "1", autofocus: true, required: true, "aria-label": `Количество, ${product.unit}` });
  const problem = h("p", { class: "problem", role: "alert" });
  openDialog(h("form", { class: "form", onsubmit: (e) => {
    e.preventDefault();
    const amount = parse(field.value, 3);
    if (!amount || (product.whole && amount % 1000)) {
      problem.textContent = product.whole ? "Нужно целое число больше нуля" : "Нужно число больше нуля";
      return field.select();
    }
    // Сканер мог прочитать следующий товар прямо в это поле.
    if (amount >= 1e9) { problem.textContent = "Похоже на штрихкод. Сначала введите количество"; return field.select(); }
    dialog.close();
    then(qty(amount).replace(/\s/g, "").replace(",", "."));
  } },
    h("h2", {}, product.name),
    h("p", { class: "muted" }, `Сейчас на складе: ${qty(product.stock)} ${product.unit}`),
    h("label", { class: "field" }, h("span", {}, `Пришло, ${product.unit}`), field),
    problem,
    h("div", { class: "row" }, h("button", { class: "btn primary", type: "submit" }, "Добавить"), h("button", { class: "btn", type: "button", onclick: () => dialog.close() }, "Отмена"))));
}

/** Штрихкода нет в каталоге: заводим товар прямо на складе. */
function askNewProduct(code, then) {
  const problem = h("p", { class: "problem", role: "alert" });
  const button = h("button", { class: "btn primary", type: "submit" }, "Завести товар");
  const form = h("form", { class: "form", onsubmit: (e) => {
    e.preventDefault();
    const data = Object.fromEntries(new FormData(form));
    busy(button, async () => {
      try {
        const found = await invoke("new_product", { name: data.name, unit: data.unit, price: data.price || "0", barcode: data.barcode || "" });
        dialog.close();
        toast(`Товар «${found.product.name}» заведён`);
        then(found.product);
      } catch (error) {
        problem.textContent = error;
      }
    });
  } },
    h("h2", {}, "Такого товара ещё нет"),
    h("p", { class: "muted" }, "Заведите его, остальное можно дополнить в кабинете. Нужна связь с сервером."),
    h("label", { class: "field" }, h("span", {}, "Название"), h("input", { name: "name", required: true, maxlength: 250, autofocus: true })),
    h("label", { class: "field" }, h("span", {}, "Единица"), h("select", { name: "unit" }, UNITS.map(([value, label]) => h("option", { value }, label)))),
    h("label", { class: "field" }, h("span", {}, "Цена продажи, сум"), h("input", { name: "price", inputmode: "decimal", placeholder: "можно позже" })),
    h("label", { class: "field" }, h("span", {}, "Штрихкод"), h("input", { name: "barcode", value: code, maxlength: 64 })),
    problem,
    h("div", { class: "row" }, button, h("button", { class: "btn", type: "button", onclick: () => dialog.close() }, "Отмена")));
  openDialog(form);
}

async function drawReceive() {
  let draft = await invoke("doc");
  if (tab !== "receive") return;
  const input = h("input", { id: "scan", type: "search", autocomplete: "off", spellcheck: "false", placeholder: "Сканируйте товар или введите название", "aria-label": "Товар" });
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
      h("span", {}, p.name), h("span", { class: "num muted" }, `${qty(p.stock)} ${p.unit}`))));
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

  const supplier = h("input", { name: "supplier", list: "suppliers", maxlength: 200, autocomplete: "off", value: draft.supplier, "aria-label": "Поставщик" });
  const comment = h("input", { name: "comment", maxlength: 300, value: draft.comment, "aria-label": "Комментарий" });
  const names = h("datalist", { id: "suppliers" });
  const saveMeta = () => invoke("doc_meta", { supplier: supplier.value, comment: comment.value }).catch(fail);
  supplier.addEventListener("change", saveMeta);
  comment.addEventListener("change", saveMeta);
  invoke("suppliers").then((answer) => names.replaceChildren(...answer.suppliers.map((name) => h("option", { value: name })))).catch(() => {});

  const post = h("button", { id: "post", class: "btn primary huge", type: "button", onclick: () => busy(post, async () => {
    await saveMeta();
    await invoke("doc_post");
    toast(state.online ? "Приход проведён" : "Приход сохранён и уйдёт на сервер, когда появится связь");
    await refresh();
    show("receive");
  }) }, "Провести приход");
  const clear = h("button", { class: "link", type: "button", onclick: () => openDialog(h("div", { class: "form" },
    h("h2", {}, "Очистить приход?"),
    h("p", {}, "Все отсканированные строки удалятся."),
    h("div", { class: "row" },
      h("button", { class: "btn primary", type: "button", autofocus: true, onclick: async () => { await invoke("doc_clear").catch(fail); dialog.close(); show("receive"); } }, "Очистить"),
      h("button", { class: "btn", type: "button", onclick: () => dialog.close() }, "Отмена")))) }, "Очистить");

  function drawLines() {
    post.disabled = !draft.lines.length;
    side.replaceChildren(
      h("dl", { class: "sum" }, h("div", {}, h("dt", {}, "Строк в приходе"), h("dd", {}, String(draft.lines.length)))),
      h("label", { class: "field" }, h("span", {}, "Поставщик"), supplier, names),
      h("label", { class: "field" }, h("span", {}, "Комментарий"), comment),
      h("div", { class: "due" }, post, h("p", { class: "muted" }, "F9: провести, F2: к сканеру"), draft.lines.length ? clear : null));
    if (!draft.lines.length) {
      lines.replaceChildren(h("div", { class: "blank" },
        h("p", {}, "Отсканируйте товар и введите, сколько пришло."),
        h("p", {}, "Повторный скан прибавляет к строке. «5*» перед кодом добавляет сразу 5.")));
      return;
    }
    lines.replaceChildren(h("table", {},
      h("thead", {}, h("tr", {}, h("th", {}, "Товар"), h("th", { class: "num" }, "Было"), h("th", { class: "num" }, "Пришло"), h("th", {}))),
      h("tbody", {}, draft.lines.map((line) => h("tr", {},
        h("td", {}, line.name),
        h("td", { class: "num muted" }, `${qty(line.stock)} ${line.unit}`),
        h("td", { class: "num" }, h("input", {
          class: "qty", inputmode: "decimal", value: qty(line.qty), "aria-label": `Пришло: ${line.name}`,
          onfocus: (e) => e.target.select(),
          onkeydown: (e) => (e.key === "Enter" || e.key === "Escape") && input.focus(),
          onchange: (e) => {
            const value = parse(e.target.value, 3);
            invoke("doc_set", { product: line.product, qty: value === null ? "" : qty(value).replace(/\s/g, "").replace(",", ".") })
              .then((next) => { draft = next; drawLines(); })
              .catch((error) => { fail(error); e.target.value = qty(line.qty); });
          },
        }), " ", line.unit),
        h("td", { class: "num" }, h("button", { class: "btn small remove", type: "button", "aria-label": `Убрать ${line.name}`, onclick: () => invoke("doc_set", { product: line.product, qty: "" }).then((next) => { draft = next; drawLines(); input.focus(); }).catch(fail) }, "Убрать")))))));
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
  const status = (d) => d.state === "sent" ? (d.number ? `Проведён, №${d.number}` : "Проведён")
    : d.state === "queued" ? "Ждёт связи" : `Не принят: ${d.error || "ошибка"}`;
  const tag = (d) => d.state === "sent" ? "received" : d.state === "queued" ? "requested" : "rejected";
  screen.replaceChildren(h("div", { class: "page" }, list.length
    ? h("table", {},
      h("thead", {}, h("tr", {}, h("th", {}, "Время"), h("th", {}, "Поставщик"), h("th", { class: "num" }, "Строк"), h("th", {}, "Состояние"), h("th", {}))),
      h("tbody", {}, list.map((d) => h("tr", {},
        h("td", { class: "nowrap" }, d.posted_at ? time(d.posted_at) : ""),
        h("td", {}, d.supplier || h("span", { class: "muted" }, "не указан")),
        h("td", { class: "num" }, String(d.lines)),
        h("td", {}, h("span", { class: "tag " + tag(d) }, status(d))),
        h("td", {}, d.state === "refused"
          ? h("button", { class: "link", type: "button", onclick: () => invoke("doc_reopen", { uuid: d.uuid }).then(() => show("receive")).catch(fail) }, "Исправить")
          : null)))))
    : h("div", { class: "blank" }, h("p", {}, "Проведённые приходы появятся здесь."))));
}

// --- Клавиши и запуск ---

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
    if ($("accept").disabled) toast("Сначала проверьте все строки", true);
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
refresh().catch(fail);
