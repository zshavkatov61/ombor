//! Языки кабинета и ответов API: ru (исходный), en, uz, uz-Cyrl, uz-new.
//!
//! Русский текст в коде и в шаблонах сам служит ключом перевода (msgid): строка без перевода
//! показывается по-русски, а админка, которая язык не выбирает, остаётся русской. Переводы —
//! JSON-словари `server/i18n/<язык>.json` вида `{"Русский текст": "Перевод"}`, вшитые в
//! программу. uz-Cyrl.json и uz-new.json не пишутся руками: их строит [`translit`] из uz.json
//! (`I18N_WRITE=1 cargo test --lib i18n::`), тест следит, чтобы файлы не отставали.
//!
//! Места подстановки `{name}` переносятся в перевод как есть. Тексты из кода, собранные
//! через format! (ошибки учёта, сообщения после действий), переводятся по образцу: ключ
//! «Принято, товар на остатке «{place}».» узнаёт готовую строку и подставляет найденные
//! части в перевод. Подставленная часть сама переводится, если её место названо одним из
//! [`TRANSLATED`] (там из кода приходят русские слова: вид документа, состояние, вложенная
//! ошибка); остальные (названия товаров и мест, числа) остаются как есть.
//!
//! Язык запроса хранится в task-local [`current`]: кабинет ставит его в middleware (cookie,
//! Accept-Language) и уточняет по выбору пользователя (users_user.language) при чтении сессии.
//! API берёт язык из Accept-Language каждого запроса кассы ([`Locale::from_accept_language`]).

pub mod templates;
pub mod translit;

use std::borrow::Cow;
use std::cell::Cell;
use std::collections::HashMap;
use std::future::Future;
use std::sync::OnceLock;

use serde_json::Value;

/// Cookie с выбором языка: страница входа и всё, что видно до входа.
pub const COOKIE: &str = "ombor_lang";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Locale {
    #[default]
    Ru,
    En,
    Uz,
    UzCyrl,
    UzNew,
}

impl Locale {
    pub const ALL: [Locale; 5] = [Locale::Ru, Locale::En, Locale::Uz, Locale::UzCyrl, Locale::UzNew];

    /// Код языка: так он хранится в users_user.language и в cookie, так его шлёт касса.
    pub fn code(self) -> &'static str {
        match self {
            Locale::Ru => "ru",
            Locale::En => "en",
            Locale::Uz => "uz",
            Locale::UzCyrl => "uz-Cyrl",
            Locale::UzNew => "uz-new",
        }
    }

    /// Название в переключателе: на самом языке, чтобы его нашёл тот, кто его читает.
    pub fn name(self) -> &'static str {
        match self {
            Locale::Ru => "Русский",
            Locale::En => "English",
            Locale::Uz => "Oʻzbekcha",
            Locale::UzCyrl => "Ўзбекча",
            Locale::UzNew => "Özbekça (yangi alifbo)",
        }
    }

    /// Значение атрибута lang (BCP 47): обе латиницы — uz-Latn.
    pub fn html_lang(self) -> &'static str {
        match self {
            Locale::Ru => "ru",
            Locale::En => "en",
            Locale::Uz | Locale::UzNew => "uz-Latn",
            Locale::UzCyrl => "uz-Cyrl",
        }
    }

    pub fn is_uzbek(self) -> bool {
        matches!(self, Locale::Uz | Locale::UzCyrl | Locale::UzNew)
    }

    /// Язык по метке: точные коды и привычные варианты (en-US → en, uz-Latn → uz,
    /// uz-Cyrl-UZ → uz-Cyrl, ru-RU → ru). Регистр и «_» вместо «-» не важны.
    pub fn parse(tag: &str) -> Option<Locale> {
        let tag = tag.trim().replace('_', "-").to_ascii_lowercase();
        let mut parts = tag.split('-');
        match parts.next()? {
            "ru" => Some(Locale::Ru),
            "en" => Some(Locale::En),
            "uz" => match parts.next() {
                None | Some("latn") | Some("uz") => Some(Locale::Uz),
                Some("cyrl") => Some(Locale::UzCyrl),
                Some("new") => Some(Locale::UzNew),
                Some(_) => Some(Locale::Uz),
            },
            _ => None,
        }
    }

    /// Первый подходящий язык из Accept-Language по убыванию q; q=0 означает «не надо».
    pub fn from_accept_language(header: &str) -> Option<Locale> {
        let mut choices: Vec<(f32, usize, Locale)> = Vec::new();
        for (index, item) in header.split(',').enumerate() {
            let mut pieces = item.split(';');
            let tag = pieces.next().unwrap_or_default();
            let quality =
                pieces.filter_map(|p| p.trim().strip_prefix("q=")).next().map_or(1.0, |q| q.trim().parse::<f32>().unwrap_or(0.0));
            if quality > 0.0
                && let Some(locale) = Locale::parse(tag)
            {
                choices.push((quality, index, locale));
            }
        }
        choices.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
        choices.first().map(|c| c.2)
    }
}

/// Язык по заголовкам браузера: cookie выбора, затем Accept-Language, иначе русский.
pub fn from_browser(headers: &axum::http::HeaderMap) -> Locale {
    crate::web::cookie(headers, COOKIE)
        .and_then(|code| Locale::parse(&code))
        .or_else(|| accept_language(headers))
        .unwrap_or_default()
}

/// Язык запроса кассы: только Accept-Language, иначе русский (старые кассы его не шлют).
pub fn from_api(headers: &axum::http::HeaderMap) -> Locale {
    accept_language(headers).unwrap_or_default()
}

fn accept_language(headers: &axum::http::HeaderMap) -> Option<Locale> {
    headers.get(axum::http::header::ACCEPT_LANGUAGE).and_then(|v| v.to_str().ok()).and_then(Locale::from_accept_language)
}

// --- Текущий язык запроса --------------------------------------------------------

tokio::task_local! {
    static CURRENT: Cell<Locale>;
}

/// Язык текущего запроса. Вне запроса кабинета или API (админка, фоновые задачи) — русский.
pub fn current() -> Locale {
    CURRENT.try_with(Cell::get).unwrap_or_default()
}

/// Уточняет язык запроса (выбор пользователя после чтения сессии). Вне scope ничего не делает:
/// так админка, которая scope не открывает, остаётся русской.
pub fn set_current(locale: Locale) {
    let _ = CURRENT.try_with(|cell| cell.set(locale));
}

/// Выбор пользователя из users_user.language, если он есть и понятен.
pub fn adopt(language: &str) {
    if let Some(locale) = Locale::parse(language).filter(|_| !language.is_empty()) {
        set_current(locale);
    }
}

/// Выполняет запрос с языком: всё, что вызвано внутри (шаблоны, формы), видит его в [`current`].
pub async fn scope<F: Future>(locale: Locale, work: F) -> F::Output {
    CURRENT.scope(Cell::new(locale), work).await
}

/// То же для синхронного кода (выгрузка Excel в потоке, тесты).
pub fn with<R>(locale: Locale, work: impl FnOnce() -> R) -> R {
    CURRENT.sync_scope(Cell::new(locale), work)
}

// --- Словари ---------------------------------------------------------------------

/// Места подстановки, в которые код кладёт русские слова: их значение тоже переводится.
pub const TRANSLATED: &[&str] =
    &["what", "kind", "text", "state", "status", "unit", "units", "one", "many", "ask", "role", "time"];

const SOURCES: [(Locale, &str); 4] = [
    (Locale::En, include_str!("../../i18n/en.json")),
    (Locale::Uz, include_str!("../../i18n/uz.json")),
    (Locale::UzCyrl, include_str!("../../i18n/uz-Cyrl.json")),
    (Locale::UzNew, include_str!("../../i18n/uz-new.json")),
];

/// Часть строки с местами подстановки.
#[derive(Debug, Clone, PartialEq)]
enum Part {
    Text(String),
    /// Имя места; у «{}» без имени — его порядковый номер «#0», «#1».
    Hole(String),
}

/// Строка, разобранная на текст и места подстановки.
#[derive(Debug, Clone)]
struct Template {
    parts: Vec<Part>,
}

impl Template {
    fn parse(text: &str) -> Template {
        let mut parts = Vec::new();
        let mut buffer = String::new();
        let mut rest = text;
        let mut positional = 0;
        while let Some(start) = rest.find('{') {
            let after = &rest[start + 1..];
            let end = after.find('}').filter(|&end| is_hole_name(&after[..end]));
            match end {
                Some(end) => {
                    buffer.push_str(&rest[..start]);
                    if !buffer.is_empty() {
                        parts.push(Part::Text(std::mem::take(&mut buffer)));
                    }
                    let name = after[..end].split(':').next().unwrap_or_default();
                    let name = if name.is_empty() {
                        positional += 1;
                        format!("#{}", positional - 1)
                    } else {
                        name.to_string()
                    };
                    parts.push(Part::Hole(name));
                    rest = &after[end + 1..];
                }
                None => {
                    buffer.push_str(&rest[..start + 1]);
                    rest = after;
                }
            }
        }
        buffer.push_str(rest);
        if !buffer.is_empty() {
            parts.push(Part::Text(buffer));
        }
        Template { parts }
    }

    fn holes(&self) -> Vec<&str> {
        self.parts
            .iter()
            .filter_map(|p| match p {
                Part::Hole(name) => Some(name.as_str()),
                Part::Text(_) => None,
            })
            .collect()
    }

    /// Длина постоянного текста: чем больше, тем образец точнее.
    fn weight(&self) -> usize {
        self.parts.iter().map(|p| if let Part::Text(t) = p { t.chars().count() } else { 0 }).sum()
    }

    /// Образец годится для узнавания: есть буквы вне мест подстановки и нет двух мест подряд.
    fn matchable(&self) -> bool {
        let letters =
            self.parts.iter().any(|p| matches!(p, Part::Text(t) if t.chars().filter(|c| c.is_alphabetic()).count() >= 3));
        let adjacent = self.parts.windows(2).any(|w| matches!(w, [Part::Hole(_), Part::Hole(_)]));
        letters && !adjacent
    }

    /// Узнаёт готовую строку: значения мест подстановки или None.
    fn capture<'t>(&self, text: &'t str) -> Option<Vec<(&str, &'t str)>> {
        let mut found = Vec::new();
        capture_from(&self.parts, text, &mut found).then_some(found)
    }

    fn fill(&self, values: &HashMap<&str, String>) -> String {
        let mut out = String::new();
        for part in &self.parts {
            match part {
                Part::Text(text) => out.push_str(text),
                Part::Hole(name) => match values.get(name.as_str()) {
                    Some(value) => out.push_str(value),
                    None => {
                        out.push('{');
                        out.push_str(name);
                        out.push('}');
                    }
                },
            }
        }
        out
    }
}

/// Имя места подстановки: пусто ({}), идентификатор или идентификатор с форматом ({x:?}).
fn is_hole_name(text: &str) -> bool {
    let name = text.split(':').next().unwrap_or_default();
    name.is_empty()
        || (name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') && !name.starts_with(|c: char| c.is_ascii_digit()))
}

/// Сопоставление с откатом: место подстановки берёт непустой кусок до следующего текста.
fn capture_from<'p, 't>(parts: &'p [Part], text: &'t str, found: &mut Vec<(&'p str, &'t str)>) -> bool {
    match parts {
        [] => text.is_empty(),
        [Part::Text(literal), rest @ ..] => {
            text.strip_prefix(literal.as_str()).is_some_and(|tail| capture_from(rest, tail, found))
        }
        [Part::Hole(name)] => {
            if text.is_empty() {
                return false;
            }
            found.push((name, text));
            true
        }
        [Part::Hole(name), Part::Text(literal), rest @ ..] => {
            // Место не бывает пустым: поиск текста после него — со второго символа.
            let Some(first) = text.chars().next() else { return false };
            let mut from = first.len_utf8();
            while from <= text.len() {
                let Some(offset) = text.get(from..).and_then(|tail| tail.find(literal.as_str())) else { return false };
                let at = from + offset;
                let mark = found.len();
                found.push((name, &text[..at]));
                if capture_from(rest, &text[at + literal.len()..], found) {
                    return true;
                }
                found.truncate(mark);
                from = at + text[at..].chars().next().map_or(1, char::len_utf8);
            }
            false
        }
        // Два места подряд не узнаются: такие ключи отсекает matchable().
        [Part::Hole(_), Part::Hole(_), ..] => false,
    }
}

/// Словарь одного языка.
pub struct Catalog {
    exact: HashMap<String, String>,
    /// Ключи с местами подстановки и их переводы, точные (длинные) первыми.
    patterns: Vec<(Template, Template)>,
}

impl Catalog {
    fn parse(source: &str) -> Catalog {
        // Ошибка в JSON словаря ловится тестами; в работе битый словарь просто пуст.
        let map: serde_json::Map<String, Value> = serde_json::from_str(source).unwrap_or_default();
        let mut exact = HashMap::new();
        let mut patterns = Vec::new();
        for (key, value) in map {
            let Value::String(value) = value else { continue };
            if value.is_empty() {
                continue;
            }
            let template = Template::parse(&key);
            if template.parts.iter().any(|p| matches!(p, Part::Hole(_))) && template.matchable() {
                patterns.push((template, Template::parse(&value)));
            }
            exact.insert(key, value);
        }
        patterns.sort_by_key(|(key, _)| std::cmp::Reverse(key.weight()));
        Catalog { exact, patterns }
    }

    pub fn get(&self, msgid: &str) -> Option<&str> {
        self.exact.get(msgid).map(String::as_str)
    }

    pub fn keys(&self) -> impl Iterator<Item = &str> {
        self.exact.keys().map(String::as_str)
    }

    /// Перевод готовой строки: точный ключ, образец или (для склеенных фраз) по предложениям.
    fn translate(&self, text: &str, depth: usize) -> Option<String> {
        if let Some(found) = self.exact.get(text) {
            return Some(found.clone());
        }
        if depth > 3 {
            return None;
        }
        for (key, value) in &self.patterns {
            let Some(captured) = key.capture(text) else { continue };
            let values: HashMap<&str, String> = captured
                .into_iter()
                .map(|(name, part)| {
                    let part = if TRANSLATED.contains(&name) { self.part(part, depth + 1) } else { part.to_string() };
                    (name, part)
                })
                .collect();
            return Some(value.fill(&values));
        }
        // Несколько фраз через «. » (ошибки пароля одной строкой): каждая отдельно.
        if text.contains(". ") {
            let pieces: Vec<&str> = text.split_inclusive(". ").map(str::trim_end).collect();
            let translated: Vec<Option<String>> = pieces.iter().map(|piece| self.translate(piece, depth + 1)).collect();
            if pieces.len() > 1 && translated.iter().any(Option::is_some) {
                let joined: Vec<String> =
                    translated.into_iter().zip(&pieces).map(|(done, piece)| done.unwrap_or_else(|| piece.to_string())).collect();
                return Some(joined.join(" "));
            }
        }
        // Перечень через запятую (единицы «шт, кг, л»): только если известно каждое слово.
        if text.contains(", ") {
            let words: Option<Vec<&str>> = text.split(", ").map(|word| self.get(word)).collect();
            if let Some(words) = words {
                return Some(words.join(", "));
            }
        }
        None
    }

    /// Подставленная часть: перевод как есть или с заглавной буквы («в пути» из «В пути»).
    fn part(&self, text: &str, depth: usize) -> String {
        if let Some(found) = self.translate(text, depth) {
            return found;
        }
        let mut chars = text.chars();
        if let Some(first) = chars.next().filter(|c| c.is_lowercase()) {
            let capital: String = first.to_uppercase().chain(chars).collect();
            if let Some(found) = self.translate(&capital, depth) {
                let mut chars = found.chars();
                return chars.next().map(|c| c.to_lowercase().chain(chars).collect()).unwrap_or_default();
            }
        }
        text.to_string()
    }
}

/// Словарь языка; у русского словаря нет.
pub fn catalog(locale: Locale) -> Option<&'static Catalog> {
    static CATALOGS: OnceLock<Vec<(Locale, Catalog)>> = OnceLock::new();
    let all = CATALOGS.get_or_init(|| SOURCES.iter().map(|(locale, source)| (*locale, Catalog::parse(source))).collect());
    all.iter().find(|(l, _)| *l == locale).map(|(_, c)| c)
}

/// Перевод постоянной строки (ключа). Без перевода — сама строка.
pub fn t(locale: Locale, msgid: &str) -> &str {
    catalog(locale).and_then(|c| c.get(msgid)).unwrap_or(msgid)
}

/// Перевод на язык запроса.
pub fn tr(msgid: &str) -> &str {
    t(current(), msgid)
}

/// Перевод ключа и подстановка значений: tf(l, "Строка {row}", &[("row", &5)]).
pub fn tf(locale: Locale, msgid: &str, values: &[(&str, &dyn std::fmt::Display)]) -> String {
    let values: HashMap<&str, String> = values.iter().map(|(name, value)| (*name, value.to_string())).collect();
    Template::parse(t(locale, msgid)).fill(&values)
}

/// Имена мест подстановки строки по порядку («{}» без имени — «#0», «#1»). Для проверки словарей.
pub fn placeholders(text: &str) -> Vec<String> {
    Template::parse(text).holes().into_iter().map(str::to_string).collect()
}

/// Перевод готовой строки (текст ошибки, сообщение после действия, подпись из кода).
pub fn translate(locale: Locale, text: &str) -> Cow<'_, str> {
    match catalog(locale).and_then(|c| c.translate(text, 0)) {
        Some(done) => Cow::Owned(done),
        None => Cow::Borrowed(text),
    }
}

/// Форма слова при числе. Русских форм три (1 минуту, 2 минуты, 5 минут), английских две
/// (единственное число только у 1), узбекская одна: перевод первой и третьей формы.
pub fn plural(locale: Locale, n: i64, forms: [&'static str; 3]) -> &'static str {
    if locale == Locale::Ru {
        let (n10, n100) = (n.abs() % 10, n.abs() % 100);
        return if n10 == 1 && n100 != 11 {
            forms[0]
        } else if (2..=4).contains(&n10) && !(12..=14).contains(&n100) {
            forms[1]
        } else {
            forms[2]
        };
    }
    t(locale, if n == 1 { forms[0] } else { forms[2] })
}

/// Переводит тексты ответа API: error и detail (строкой или списком), подписи *_label и,
/// у обмена чеками, ошибки отдельных записей ({"sales": {"<uuid>": "текст"}}).
pub fn localize_json(locale: Locale, value: &mut Value, sync: bool) {
    if locale == Locale::Ru {
        return;
    }
    match value {
        Value::Object(map) => {
            for (key, item) in map.iter_mut() {
                let is_text = key == "error" || key == "detail";
                match item {
                    Value::String(text) if is_text => *text = translate(locale, text).into_owned(),
                    Value::String(text) if key.ends_with("_label") => *text = t(locale, text).to_string(),
                    Value::Array(items) if is_text => {
                        for entry in items {
                            if let Value::String(text) = entry {
                                *text = translate(locale, text).into_owned();
                            }
                        }
                    }
                    Value::Object(records) if sync && (key == "shifts" || key == "sales") => {
                        for record in records.values_mut() {
                            if let Value::String(text) = record {
                                *text = translate(locale, text).into_owned();
                            }
                        }
                    }
                    other => localize_json(locale, other, false),
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(|item| localize_json(locale, item, false)),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locales_are_negotiated() {
        assert_eq!(Locale::parse("en-US"), Some(Locale::En));
        assert_eq!(Locale::parse("uz-Latn"), Some(Locale::Uz));
        assert_eq!(Locale::parse("uz_latn_UZ"), Some(Locale::Uz));
        assert_eq!(Locale::parse("uz-Cyrl-UZ"), Some(Locale::UzCyrl));
        assert_eq!(Locale::parse("UZ-NEW"), Some(Locale::UzNew));
        assert_eq!(Locale::parse("ru-RU"), Some(Locale::Ru));
        assert_eq!(Locale::parse("de"), None);
        for locale in Locale::ALL {
            assert_eq!(Locale::parse(locale.code()), Some(locale));
        }
        assert_eq!(Locale::from_accept_language("de-DE,de;q=0.9,en;q=0.8,ru;q=0.7"), Some(Locale::En));
        assert_eq!(Locale::from_accept_language("ru;q=0.5, uz-Cyrl;q=0.9"), Some(Locale::UzCyrl));
        assert_eq!(Locale::from_accept_language("uz-new"), Some(Locale::UzNew));
        assert_eq!(Locale::from_accept_language("en;q=0, fr"), None);
        assert_eq!(Locale::from_accept_language(""), None);
        assert_eq!(Locale::from_accept_language("*"), None);
    }

    #[test]
    fn current_locale_lives_in_the_scope() {
        assert_eq!(current(), Locale::Ru);
        set_current(Locale::En);
        assert_eq!(current(), Locale::Ru, "вне scope выбор не запоминается");
        with(Locale::Uz, || {
            assert_eq!(current(), Locale::Uz);
            adopt("uz-Cyrl");
            assert_eq!(current(), Locale::UzCyrl);
            adopt("");
            adopt("klingon");
            assert_eq!(current(), Locale::UzCyrl);
        });
    }

    #[test]
    fn templates_capture_and_fill() {
        let key = Template::parse("«{name}»: в «{place}» есть {have} {unit}, а нужно {need}.");
        let got = key.capture("«Чай «Ахмад»»: в «Склад 1» есть 2 шт, а нужно 5.").unwrap();
        assert_eq!(got, vec![("name", "Чай «Ахмад»"), ("place", "Склад 1"), ("have", "2"), ("unit", "шт"), ("need", "5")]);
        assert!(key.capture("что-то другое").is_none());
        let positional = Template::parse("Приход №{} проведён.");
        assert_eq!(positional.holes(), vec!["#0"]);
        assert!(!Template::parse("{a} {b}").matchable());
        assert!(Template::parse("{} закрыт.").matchable());
        assert_eq!(Template::parse("{{ без мест }}").holes(), Vec::<&str>::new());
    }

    #[test]
    fn dynamic_texts_are_translated_by_pattern() {
        let catalog = Catalog::parse(
            r#"{
                "Принято, товар на остатке «{place}».": "Received, stock is at «{place}».",
                "Отменить нельзя. {text}": "Cannot cancel. {text}",
                "Приход уже отменён.": "The goods receipt is already canceled.",
                "Документ уже обработан: {status}.": "The document is already processed: {status}.",
                "В пути": "In transit",
                "Склад": "Warehouse",
                "{kind} закрыт.": "{kind} is closed.",
                "Введите старый пароль.": "Enter the old password.",
                "Введите новый пароль.": "Enter a new password."
            }"#,
        );
        let tr = |text: &str| catalog.translate(text, 0);
        assert_eq!(tr("Принято, товар на остатке «Склад».").as_deref(), Some("Received, stock is at «Склад»."));
        assert_eq!(
            tr("Отменить нельзя. Приход уже отменён.").as_deref(),
            Some("Cannot cancel. The goods receipt is already canceled.")
        );
        assert_eq!(tr("Документ уже обработан: в пути.").as_deref(), Some("The document is already processed: in transit."));
        assert_eq!(tr("Склад закрыт.").as_deref(), Some("Warehouse is closed."));
        assert_eq!(
            tr("Введите старый пароль. Введите новый пароль.").as_deref(),
            Some("Enter the old password. Enter a new password.")
        );
        assert_eq!(tr("Совсем другое."), None);
    }

    #[test]
    fn plurals_by_language() {
        let forms = ["минуту", "минуты", "минут"];
        assert_eq!(plural(Locale::Ru, 1, forms), "минуту");
        assert_eq!(plural(Locale::Ru, 3, forms), "минуты");
        assert_eq!(plural(Locale::Ru, 11, forms), "минут");
        assert_eq!(plural(Locale::Ru, 21, forms), "минуту");
    }

    #[test]
    fn api_json_is_localized_in_place() {
        // Без словаря (русский) ничего не меняется.
        let mut body = serde_json::json!({"error": "Неверный токен.", "items": [{"status_label": "В пути"}]});
        let before = body.clone();
        localize_json(Locale::Ru, &mut body, false);
        assert_eq!(body, before);
    }
}
