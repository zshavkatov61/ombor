// Тексты для скрипта на языке страницы (base.html); без перевода — русский ключ.
const texts = JSON.parse(document.getElementById("cabinet-i18n")?.textContent || "{}");
const tr = (text) => texts[text] ?? text;

// Меню на узких экранах
const side = document.querySelector(".side");
document.querySelector(".menu-toggle")?.addEventListener("click", (e) => {
  const open = side.classList.toggle("open");
  e.currentTarget.setAttribute("aria-expanded", open);
});

// Язык: свой список (details). Закрывается щелчком мимо и Esc, стрелки ходят по языкам.
const langs = document.querySelectorAll("details[data-lang]");
langs.forEach((box) => {
  const items = () => [...box.querySelectorAll(".lang-menu button")];
  box.addEventListener("toggle", () => {
    if (box.open) (box.querySelector(".lang-menu [aria-current]") || items()[0])?.focus();
  });
  box.addEventListener("keydown", (e) => {
    if (e.key === "Escape" && box.open) {
      box.open = false;
      box.querySelector("summary").focus();
    } else if (box.open && (e.key === "ArrowDown" || e.key === "ArrowUp")) {
      e.preventDefault();
      const list = items();
      const at = list.indexOf(document.activeElement);
      list[(at + (e.key === "ArrowDown" ? 1 : list.length - 1)) % list.length]?.focus();
    }
  });
});
document.addEventListener("click", (e) => langs.forEach((box) => { if (box.open && !box.contains(e.target)) box.open = false; }));

// Тема меняется сразу, без перезагрузки: тёмные цвета — это media у <link data-dark>.
// Та же форма уходит на сервер в фоне, чтобы cookie запомнила выбор (без скрипта — обычный переход).
const DARK_MEDIA = { dark: "screen", light: "not all", system: "screen and (prefers-color-scheme: dark)" };
const SCHEME = { dark: "dark", light: "light", system: "light dark" };
document.addEventListener("click", (e) => {
  const button = e.target.closest("form[data-theme-form] button[name=theme]");
  if (!button || !(button.value in DARK_MEDIA)) return;
  e.preventDefault();
  const theme = button.value;
  const dark = document.querySelector("link[data-dark]");
  if (dark) dark.media = DARK_MEDIA[theme];
  document.querySelector("meta[name=color-scheme]")?.setAttribute("content", SCHEME[theme]);
  document.querySelectorAll("form[data-theme-form] button[name=theme]").forEach((b) => b.setAttribute("aria-pressed", String(b.value === theme)));
  const body = new URLSearchParams(new FormData(button.form));
  body.set("theme", theme);
  fetch(button.form.action, { method: "POST", body, credentials: "same-origin", redirect: "manual" }).catch(() => {});
});

// Фильтры применяются сразу, без кнопки
document.querySelectorAll("form[data-auto] select, form[data-auto] input[type=date]").forEach((el) =>
  el.addEventListener("change", () => el.form.requestSubmit())
);

// Двойной щелчок не должен провести документ дважды
document.querySelectorAll("form[method=post]").forEach((form) =>
  form.addEventListener("submit", (e) => {
    if (form.dataset.sent) return e.preventDefault();
    form.dataset.sent = "1";
  })
);
window.addEventListener("pageshow", () =>
  document.querySelectorAll("form[data-sent]").forEach((form) => delete form.dataset.sent)
);

// «Куда» следует за «Откуда»: остаются только места, куда из выбранного можно везти
// (data-targets у варианта). Сервер всё равно проверяет пару при отправке.
document.querySelectorAll("select[data-routes]").forEach((from) => {
  const to = document.getElementById(from.dataset.routes);
  if (!to) return;
  const follow = () => {
    const allowed = from.selectedOptions[0]?.dataset.targets;
    const ids = allowed === undefined ? null : allowed.split(",");
    const options = [...to.options].filter((option) => option.value);
    for (const option of options) {
      const off = ids !== null && !ids.includes(option.value);
      option.hidden = off;
      option.disabled = off;
    }
    if (to.selectedOptions[0]?.disabled) to.value = "";
    const open = options.filter((option) => !option.disabled);
    if (ids && open.length === 1) to.value = open[0].value;
  };
  from.addEventListener("change", follow);
  follow();
});

// Редактор строк: поиск товара по названию, артикулу или штрихкоду
const editor = document.querySelector("[data-lines]");
if (editor) {
  const { lookup, cost, zero } = editor.dataset;
  const search = editor.querySelector("[data-search]");
  const list = editor.querySelector("[data-hits]");
  const tbody = editor.querySelector("tbody");
  const table = editor.querySelector("table");
  const blank = editor.querySelector("[data-blank]");
  const place = document.querySelector("[data-place]");
  const number = new Intl.NumberFormat("ru-RU", { maximumFractionDigits: 3 });
  let hits = [];
  let active = 0;
  let request = 0;

  const find = async (params) => {
    const query = new URLSearchParams({ ...params, place: place?.value || "" });
    const response = await fetch(`${lookup}?${query}`);
    if (!response.ok) throw new Error(response.status);
    return (await response.json()).products;
  };
  const cell = (row, className) => {
    const td = row.insertCell();
    if (className) td.className = className;
    return td;
  };
  const input = (name, value, label, step) => {
    const el = document.createElement("input");
    Object.assign(el, { name, value, type: "number", min: "0", step, required: true, className: "cell" });
    el.inputMode = "decimal";
    el.setAttribute("aria-label", label);
    return el;
  };
  const refresh = () => {
    table.hidden = !tbody.rows.length;
    blank.hidden = !!tbody.rows.length;
    const total = editor.querySelector("[data-total]");
    if (total) {
      let sum = 0;
      for (const row of tbody.rows) {
        const line = row.querySelector("[name=qty]").value * row.querySelector("[name=cost]").value;
        row.querySelector("[data-sum]").textContent = number.format(line);
        sum += line;
      }
      total.textContent = number.format(sum);
    }
  };
  const showStock = (row, product) => {
    const td = row.querySelector("[data-stock]");
    if (td) td.textContent = product.stock === null ? "" : `${number.format(product.stock)} ${product.unit}`;
  };
  const add = (product, values = {}) => {
    let row = tbody.querySelector(`tr[data-id="${product.id}"]`);
    if (row) {
      // Повторное сканирование того же товара увеличивает количество
      const field = row.querySelector("[name=qty]");
      field.value = Number(field.value || 0) + 1;
    } else {
      row = tbody.insertRow();
      row.dataset.id = product.id;
      const name = cell(row);
      name.textContent = product.name;
      const id = document.createElement("input");
      Object.assign(id, { type: "hidden", name: "product", value: product.id });
      name.append(id);
      if (table.querySelector("[data-stock-head]")) cell(row, "num muted").dataset.stock = "";
      showStock(row, product);
      const initial = values.qty ?? (zero ? "" : "1");
      const qty = cell(row, "num");
      qty.append(input("qty", initial, `${tr("Количество")}: ${product.name}`, product.whole ? "1" : "0.001"), ` ${product.unit}`);
      if (cost) {
        cell(row, "num").append(input("cost", values.cost ?? product.cost, `${tr("Цена")}: ${product.name}`, "0.01"));
        cell(row, "num").dataset.sum = "";
      }
      const remove = document.createElement("button");
      Object.assign(remove, { type: "button", className: "btn small", textContent: tr("Убрать") });
      remove.addEventListener("click", () => { row.remove(); refresh(); search.focus(); });
      cell(row, "num").append(remove);
    }
    refresh();
    return row;
  };
  const close = () => { list.hidden = true; search.setAttribute("aria-expanded", "false"); };
  const draw = () => {
    list.replaceChildren(
      ...hits.map((product, i) => {
        const li = document.createElement("li");
        li.setAttribute("role", "option");
        li.setAttribute("aria-selected", i === active);
        const name = document.createElement("span");
        name.textContent = product.name;
        const info = document.createElement("span");
        info.className = "muted nowrap";
        info.textContent = product.stock === null ? product.sku : `${number.format(product.stock)} ${product.unit}`;
        li.append(name, info);
        li.addEventListener("mousedown", (e) => { e.preventDefault(); choose(product); });
        return li;
      })
    );
    if (!hits.length) {
      const li = document.createElement("li");
      li.className = "empty-hit";
      li.textContent = tr("Ничего не нашлось");
      list.append(li);
    }
    list.hidden = false;
    search.setAttribute("aria-expanded", "true");
  };
  const choose = (product) => {
    const row = add(product);
    search.value = "";
    hits = [];
    close();
    const field = row.querySelector("[name=qty]");
    field.focus();
    field.select();
  };
  const load = async () => {
    const mine = ++request;
    const q = search.value.trim();
    try {
      const found = await find({ q });
      if (mine !== request) return false;
      hits = found;
      active = 0;
      draw();
      return true;
    } catch {
      hits = [];
      list.replaceChildren(Object.assign(document.createElement("li"), { className: "empty-hit", textContent: tr("Нет связи с сервером, попробуйте ещё раз") }));
      list.hidden = false;
      return false;
    }
  };
  let timer;
  search.addEventListener("input", () => { clearTimeout(timer); request++; hits = []; timer = setTimeout(load, 180); });
  search.addEventListener("focus", load);
  search.addEventListener("blur", close);
  search.addEventListener("keydown", async (e) => {
    if (e.key === "Escape") return close();
    if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      e.preventDefault();
      if (!hits.length) return;
      active = (active + (e.key === "ArrowDown" ? 1 : hits.length - 1)) % hits.length;
      return draw();
    }
    if (e.key !== "Enter") return;
    e.preventDefault();
    if (!search.value.trim() && list.hidden) return;
    clearTimeout(timer);
    // Сканер вводит код и сразу жмёт Enter: дожидаемся ответа именно на этот код
    if (hits.length || (await load())) hits[active] && choose(hits[active]);
  });
  tbody.addEventListener("input", refresh);
  tbody.addEventListener("keydown", (e) => {
    if (e.key === "Enter") { e.preventDefault(); search.focus(); }
  });
  place?.addEventListener("change", async () => {
    const ids = [...tbody.rows].map((row) => row.dataset.id);
    if (!ids.length) return;
    for (const product of await find({ ids })) showStock(tbody.querySelector(`tr[data-id="${product.id}"]`), product);
  });

  // Строки из Excel: сервер узнаёт товары, здесь они встают в таблицу (повтор — меняет
  // количество). Документ не проводится, пока человек не нажмёт кнопку сам.
  const pick = editor.querySelector("[data-file-pick]");
  const file = editor.querySelector("[data-file-input]");
  const report = editor.querySelector("[data-file-report]");
  const say = (...parts) => { report.replaceChildren(...parts); report.hidden = !parts.length; };
  const put = (product, values) => {
    const row = tbody.querySelector(`tr[data-id="${product.id}"]`);
    if (!row) return add(product, values);
    row.querySelector("[name=qty]").value = values.qty;
    const price = row.querySelector("[name=cost]");
    if (price && values.cost != null) price.value = values.cost;
    refresh();
    return row;
  };
  pick?.addEventListener("click", () => file.click());
  file?.addEventListener("change", async () => {
    const chosen = file.files[0];
    if (!chosen) return;
    const data = new FormData();
    data.append("csrfmiddlewaretoken", editor.closest("form")?.querySelector("[name=csrfmiddlewaretoken]")?.value || "");
    data.append("file", chosen);
    const query = new URLSearchParams({ place: place?.value || "", zero: zero ? "1" : "" });
    pick.disabled = true;
    report.classList.remove("error");
    say(tr("Читаю файл…"));
    try {
      const response = await fetch(`${editor.dataset.import}?${query}`, { method: "POST", body: data });
      const result = await response.json();
      if (result.error) {
        report.classList.add("error");
        return say(result.error);
      }
      for (const line of result.lines) put(line.product, line);
      const parts = [];
      const line = (text) => Object.assign(document.createElement("p"), { textContent: text });
      parts.push(line(`${tr("Из файла добавлено строк: {n}.").replace("{n}", result.lines.length)} ${result.lines.length ? tr("Проверьте строки и проведите документ.") : ""}`));
      if (result.skipped) parts.push(line(tr("Строк без количества пропущено: {n}.").replace("{n}", result.skipped)));
      if (result.problems.length) {
        report.classList.add("error");
        parts.push(line(tr("Не узнаны строки файла:")));
        const list = document.createElement("ul");
        for (const problem of result.problems) {
          list.append(Object.assign(document.createElement("li"), { textContent: `${tr("Строка {row}").replace("{row}", problem.row)}: ${problem.text}` }));
        }
        if (result.hidden) list.append(Object.assign(document.createElement("li"), { textContent: tr("И ещё: {n}.").replace("{n}", result.hidden) }));
        parts.push(list);
      }
      say(...parts);
    } catch {
      report.classList.add("error");
      say(tr("Нет связи с сервером, попробуйте ещё раз"));
    } finally {
      pick.disabled = false;
      file.value = "";
    }
  });
  // «Загрузить из Excel» со страницы списка: кнопка файла сразу под рукой.
  if (pick && new URLSearchParams(location.search).get("import") === "1") {
    pick.classList.add("primary");
    pick.focus();
  }

  const initial = JSON.parse(document.getElementById("initial-lines").textContent);
  if (initial.length) {
    find({ ids: initial.map((line) => line.product) }).then((products) => {
      const byId = new Map(products.map((p) => [String(p.id), p]));
      for (const line of initial) {
        const product = byId.get(String(line.product));
        if (product) add(product, line);
      }
    });
  }
  refresh();
}
