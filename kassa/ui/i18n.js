/*
 * Языки экрана: ru, en, uz, uz-Cyrl, uz-new. Каталог даёт касса (команда language, kassa/core
 * i18n): kassa/i18n/<код>.json, один на кассу на Tauri, кассу на GPUI и тексты самой кассы.
 * Русский текст и есть ключ: чего нет в каталоге, показывается по-русски.
 *
 *   t("Смена №{number}", { number: 3 })            подстановки {name}
 *   tn(n, "{n} строку|{n} строки|{n} строк")         формы через «|»: русских три, английских две,
 *                                                    узбекская одна; n подставляется как {n}
 * Ключ — всегда строка в кавычках: так его находит проверка каталогов (core/tests/i18n.rs).
 */

let current = "ru";
let catalog = {};
let known = [{ code: "ru", name: "Русский" }];

/** Ответ кассы на language и set_language: язык, список языков, каталог. */
export function load(data) {
  current = data.locale || "ru";
  catalog = data.catalog || {};
  known = data.locales || known;
  // uz-new и uz — узбекская латиница, uz-Cyrl — кириллица: lang для переносов и шрифта.
  document.documentElement.lang = current === "uz-new" ? "uz-Latn" : current;
}

export const locale = () => current;
export const locales = () => known;

/** Номер формы для n: как Locale::plural в core. */
function form(code, n) {
  n = Math.abs(Math.trunc(n));
  if (code === "ru") {
    const [last, two] = [n % 10, n % 100];
    return last === 1 && two !== 11 ? 0 : last >= 2 && last <= 4 && (two < 12 || two > 14) ? 1 : 2;
  }
  if (code === "en") return n === 1 ? 0 : 1;
  return 0;
}

function fill(text, params) {
  if (!params) return text;
  return text.replace(/\{(\w+)\}/g, (whole, key) => (key in params && params[key] !== undefined && params[key] !== null ? String(params[key]) : whole));
}

function pick(msgid, n) {
  const own = catalog[msgid];
  const text = own || msgid;
  if (n === undefined) return text;
  const forms = text.split("|");
  return forms[Math.min(form(own ? current : "ru", n), forms.length - 1)];
}

/** Перевод на текущий язык. */
export function t(msgid, params) {
  return fill(pick(msgid), params);
}

/** Форма множественного числа для n. */
export function tn(n, msgid, params) {
  return fill(pick(msgid, n), { n, ...params });
}

/** Единица товара: сервер присылает её по-русски (шт, кг…), на экране — на языке кассы. */
export function unit(label) {
  const units = { "шт": t("шт"), "кг": t("кг"), "л": t("л"), "м": t("м"), "м²": t("м²"), "упак": t("упак"), "компл": t("компл") };
  return units[label] ?? label;
}
