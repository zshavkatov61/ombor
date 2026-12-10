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
  el.append(...children.flat().filter((c) => c !== null && c !== undefined && c !== false));
  return el;
}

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
  el.textContent = text;
  el.className = bad ? "error" : "";
  el.hidden = false;
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => (el.hidden = true), bad ? 7000 : 3000);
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
  dialog.replaceChildren(...content);
  if (!dialog.open) dialog.showModal();
  const field = dialog.querySelector("[autofocus]");
  field?.focus();
  field?.select?.();
}
dialog.addEventListener("close", () => {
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
const tabs = { sale: drawSale, order: drawOrder, supply: drawSupply, history: drawHistory, settings: drawSettings };

async function refresh() {
  const before = state;
  state = await invoke("status");
  $("top").hidden = !state.logged_in;
  drawUpdate();
  if (!state.logged_in) {
    if (before.logged_in !== false) drawLogin();
    return;
  }
  $("store").textContent = state.store;
  $("cashier").textContent = `${state.device}, ${state.cashier}`;
  const net = $("net");
  net.className = "link-state" + (state.errors ? " bad" : state.online ? "" : " off");
  net.textContent = state.errors
    ? `Сервер не принял чеков: ${state.errors}`
    : state.online
      ? state.unsent ? `Отправляю чеки: ${state.unsent}` : "На связи"
      : state.unsent ? `Нет связи, ждут отправки: ${state.unsent}` : "Нет связи, касса работает";
  if (!before.logged_in) show("sale");
}

function show(name) {
  tab = name;
  // Старый экран убираем сразу: нажатие не должно попасть в уже закрытую вкладку.
  screen.replaceChildren();
  for (const button of $("tabs").children) {
    if (button.dataset.tab === name) button.setAttribute("aria-current", "page");
    else button.removeAttribute("aria-current");
  }
  Promise.resolve(tabs[name]()).catch(fail);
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
    // Касса привязана к серверу первого входа, поэтому адрес вводится один раз.
    state.server
      ? h("input", { type: "hidden", name: "server", value: state.server })
      : h("label", { class: "field" },
          h("span", {}, "Адрес сервера"),
          h("input", { name: "server", required: true, autofocus: true, autocomplete: "off", autocapitalize: "off", spellcheck: "false", inputmode: "url", placeholder: "https://…" }),
          h("small", {}, "Его выдают вместе с логином магазина")),
    h("label", { class: "field" }, h("span", {}, "Логин магазина"), h("input", { name: "username", autocomplete: "off", required: true, autofocus: !!state.server })),
    h("label", { class: "field" }, h("span", {}, "Пароль"), h("input", { name: "password", type: "password", required: true })),
    state.device
      ? h("input", { type: "hidden", name: "device", value: state.device })
      : h("label", { class: "field" }, h("span", {}, "Название кассы"), h("input", { name: "device", value: "Касса 1", maxlength: 100, required: true })),
    state.server ? h("p", { class: "muted" }, `Сервер ${state.server}`) : null,
    problem,
    button
  );
  screen.replaceChildren(h("div", { class: "center" }, h("h1", {}, state.store ? `Касса магазина «${state.store}»` : "Вход в кассу"), form));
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
  if (!cart.length) {
    discount = 0;
    box.replaceChildren(h("div", { class: "blank" }, h("p", {}, "Чек пуст. Отсканируйте первый товар."), h("p", {}, "Чтобы пробить несколько штук, введите 3* и отсканируйте.")));
  } else {
    box.replaceChildren(
      h("table", {},
        h("thead", {}, h("tr", {}, h("th", {}, "Товар"), h("th", { class: "num" }, "Цена"), h("th", { class: "num" }, "Количество"), h("th", { class: "num" }, "Сумма"), h("th", {}))),
        h("tbody", {}, cart.map((line, i) => {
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
            h("td", { class: "num" }, h("button", { class: "link", type: "button", onclick: () => { cart.splice(i, 1); drawCart(); $("scan").focus(); } }, "Убрать")));
        }))));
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
    h("button", { class: "link", type: "button", onclick: askShiftClose }, `Закрыть смену №${state.shift.number}`));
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
  const field = h("input", { name: "cash", inputmode: "decimal", value: "0", autofocus: true });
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
    return screen.replaceChildren(h("div", { class: "blank" }, h("p", {}, "К магазину не подключён ни один склад. Это делает компания в веб-кабинете.")));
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
      show("supply");
    }) }, "Отправить заявку");
    chosen.replaceChildren(h("h2", {}, "Заявка"), items.length
      ? h("div", { class: "form" }, h("table", {}, h("tbody", {}, items.map((i) => h("tr", {}, h("td", {}, i.name),
          h("td", { class: "num" }, h("input", { class: "qty", id: `order-${i.id}`, inputmode: "decimal", value: qty(i.qty), "aria-label": `Заказать: ${i.name}`, onfocus: (e) => e.target.select(), oninput: (e) => (i.qty = parse(e.target.value, 3)) }), ` ${i.unit}`),
          h("td", { class: "num" }, h("button", { class: "link", type: "button", onclick: () => { draft.items.delete(i.id); drawDraft(); } }, "Убрать")))))), comment, h("div", {}, button))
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

async function drawSupply(selected) {
  screen.replaceChildren(h("div", { class: "blank" }, h("p", {}, "Загружаю…")));
  let list;
  try {
    list = (await invoke("transfers")).transfers;
  } catch (error) {
    if (tab === "supply") screen.replaceChildren(h("div", { class: "blank" }, h("p", {}, `${error}. Поставки можно принять, когда появится интернет.`), h("button", { class: "btn", type: "button", onclick: () => drawSupply() }, "Попробовать ещё раз")));
    return;
  } finally {
    refresh();
  }
  if (tab !== "supply") return;
  const details = h("section");
  const open = (t) => {
    const can = t.incoming && t.status === "shipped";
    const fields = new Map();
    const value = (v) => (v === null ? "" : qtyFormat.format(v));
    const act = (button, command, args) => busy(button, async () => { const done = await invoke(command, args); toast(command === "receive" ? "Товар принят на остаток" : "Заявка отменена"); drawSupply(done.id); });
    const receive = h("button", { class: "btn primary", type: "button", onclick: () => {
      const quantities = {};
      for (const [id, field] of fields) {
        quantities[id] = parse(field.value, 3);
        if (quantities[id] === null) return toast("Проверьте количество", true);
      }
      act(receive, "receive", { id: t.id, quantities });
    } }, "Принять товар");
    const cancel = h("button", { class: "btn", type: "button", onclick: () => act(cancel, "cancel_transfer", { id: t.id }) }, "Отменить заявку");
    details.replaceChildren(
      h("h2", {}, `№${t.number} `, h("span", { class: `tag ${t.status}` }, t.status_label)),
      h("dl", { class: "facts" }, h("dt", {}, t.incoming ? "Откуда" : "Куда"), h("dd", {}, t.partner), h("dt", {}, "Создано"), h("dd", {}, time(t.created_at)),
        ...(t.comment ? [h("dt", {}, "Комментарий"), h("dd", {}, t.comment)] : []), ...(t.reject_reason ? [h("dt", {}, "Причина отказа"), h("dd", {}, t.reject_reason)] : [])),
      h("table", {}, h("thead", {}, h("tr", {}, h("th", {}, "Товар"), h("th", { class: "num" }, "Заказано"), h("th", { class: "num" }, "Отгружено"), h("th", { class: "num" }, can ? "Приехало" : "Принято"))),
        h("tbody", {}, t.items.map((i) => {
          const field = can && h("input", { class: "qty", inputmode: "decimal", value: value(i.shipped), "aria-label": `Приехало: ${i.name}`, onfocus: (e) => e.target.select() });
          if (field) fields.set(i.id, field);
          return h("tr", {}, h("td", {}, i.name, h("small", {}, i.unit)), h("td", { class: "num" }, value(i.requested)), h("td", { class: "num" }, value(i.shipped)), h("td", { class: "num" }, field || value(i.received)));
        }))),
      h("div", { class: "row", style: "margin-top:var(--space-md)" }, can && receive, can && h("span", { class: "muted" }, "Исправьте количество, если приехало меньше."), t.incoming && t.status === "requested" && cancel));
  };
  const rows = list.map((t) => h("tr", { class: "pick", tabindex: "0", onkeydown: (e) => e.key === "Enter" && e.currentTarget.click(), onclick: (e) => { rows.forEach((r) => r.classList.toggle("on", r === e.currentTarget)); open(t); } },
    h("td", {}, `№${t.number}`), h("td", {}, h("span", { class: `tag ${t.status}` }, t.status_label)), h("td", {}, t.partner), h("td", { class: "num muted" }, time(t.created_at))));
  if (!list.length) return screen.replaceChildren(h("div", { class: "blank" }, h("p", {}, "Заявок и поставок ещё не было."), h("button", { class: "btn", type: "button", onclick: () => show("order") }, "Заказать со склада")));
  screen.replaceChildren(h("div", { class: "split" }, h("section", {}, h("table", {}, h("tbody", {}, rows))), details));
  const index = Math.max(list.findIndex((t) => (selected ? t.id === selected : t.incoming && t.status === "shipped")), 0);
  rows[index].click();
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

// --- Настройки ---

async function drawSettings() {
  const { settings, available } = await invoke("printer_settings");
  if (tab !== "settings") return;
  const target = h("div");
  const read = () => {
    const data = new FormData(form);
    return { kind: data.get("kind"), target: (data.get("target") || "").trim(), baud: Number(data.get("baud") || 9600), width: Number(data.get("width")), codepage: Number(data.get("codepage")), auto: data.has("auto"), drawer: data.has("drawer") };
  };
  const option = (value, label, current) => h("option", { value: String(value), selected: String(value) === String(current) }, label);
  const names = (list) => [...new Set([...list, settings.target].filter(Boolean))].map((n) => option(n, n, settings.target));
  const drawTarget = (kind) => target.replaceChildren(
    ...(kind === "network" ? [h("label", { class: "field" }, h("span", {}, "Адрес принтера"), h("input", { name: "target", value: settings.target, placeholder: "192.168.1.50" }))]
      : kind === "windows" ? [h("label", { class: "field" }, h("span", {}, "Принтер"), h("select", { name: "target" }, names(available.windows)))]
      : kind === "serial" ? [h("label", { class: "field" }, h("span", {}, "Порт"), h("select", { name: "target" }, names(available.serial))), h("label", { class: "field" }, h("span", {}, "Скорость"), h("select", { name: "baud" }, [9600, 19200, 38400, 115200].map((b) => option(b, b, settings.baud))))]
      : []));
  const test = h("button", { class: "btn", type: "button", onclick: () => busy(test, () => invoke("test_print", { settings: read() }).then(() => toast("Отправлено на принтер"))) }, "Проверить печать");
  const save = h("button", { class: "btn primary", type: "submit" }, "Сохранить");
  const form = h("form", { class: "form", onsubmit: (e) => { e.preventDefault(); busy(save, () => invoke("save_printer", { settings: read() }).then(() => toast("Сохранено"))); } },
    h("h2", {}, "Чековый принтер"),
    h("label", { class: "field" }, h("span", {}, "Подключение"), h("select", { name: "kind", onchange: (e) => { settings.target = ""; drawTarget(e.target.value); } },
      option("none", "Без принтера", settings.kind), option("windows", "Принтер Windows (USB)", settings.kind), option("network", "По сети", settings.kind), option("serial", "COM-порт", settings.kind))),
    target,
    h("label", { class: "field" }, h("span", {}, "Ширина ленты"), h("select", { name: "width" }, option(48, "80 мм", settings.width), option(32, "58 мм", settings.width))),
    h("label", { class: "field" }, h("span", {}, "Кодовая страница"), h("input", { name: "codepage", type: "number", min: 0, max: 255, value: settings.codepage }), h("small", {}, "Если вместо букв печатаются знаки, посмотрите номер CP866 в инструкции принтера.")),
    h("label", { class: "check" }, h("input", { type: "checkbox", name: "auto", checked: settings.auto }), "Печатать чек сразу после продажи"),
    h("label", { class: "check" }, h("input", { type: "checkbox", name: "drawer", checked: settings.drawer }), "Открывать денежный ящик при оплате наличными"),
    h("div", { class: "row" }, save, test));
  const exit = h("button", { class: "btn", type: "button", onclick: () => busy(exit, async () => { await invoke("logout"); await refresh(); }) }, "Выйти");
  screen.replaceChildren(h("div", { class: "settings" }, form, h("div", { class: "form" },
    h("h2", {}, "Касса"),
    h("dl", { class: "facts" }, h("dt", {}, "Магазин"), h("dd", {}, state.store), h("dt", {}, "Касса"), h("dd", {}, state.device), h("dt", {}, "Кассир"), h("dd", {}, state.cashier), h("dt", {}, "Сервер"), h("dd", {}, state.server), h("dt", {}, "Обмен"), h("dd", {}, state.last_sync ? time(state.last_sync) : "ещё не было"), h("dt", {}, "Версия"), h("dd", {}, state.version)),
    h("p", { class: "muted" }, "Фискальная касса не подключена, поэтому чеки печатаются с пометкой «нефискальный»."),
    h("div", {}, exit))));
  drawTarget(settings.kind);
}

// --- Клавиши и запуск ---

document.addEventListener("keydown", (e) => {
  if (!state.logged_in || dialog.open || !$("update").hidden) return;
  if (e.key === "F2") { e.preventDefault(); tab === "sale" ? $("scan")?.focus() : show("sale"); }
  if (e.key === "F9" && tab === "sale" && state.shift) { e.preventDefault(); document.activeElement?.blur(); askPayment(); }
  // Сканер сработал, когда курсор не в поле: первый знак не должен потеряться.
  if (tab === "sale" && $("scan") && e.key.length === 1 && !e.ctrlKey && !e.altKey && !e.metaKey && !/^(INPUT|SELECT)$/.test(document.activeElement?.tagName)) $("scan").focus();
});

listen("synced", () => refresh().catch(fail));
listen("update", () => refresh().catch(fail));
refresh().catch(fail);
