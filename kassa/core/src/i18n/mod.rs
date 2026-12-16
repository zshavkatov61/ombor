//! Языки кассы: ru, en, uz (латиница 1995 года), uz-Cyrl, uz-new (латиница 2026 года).
//!
//! Исходный язык — русский: русский текст в коде и есть ключ, поэтому всё, чего нет в каталоге,
//! показывается по-русски. Каталоги kassa/i18n/<код>.json — простые словари
//! { "Русский текст": "Перевод" } на всю кассу: окно на Tauri (ui/i18n.js получает каталог
//! командой language), окно на GPUI и сама касса (ошибки, чек, отчёт смены, проверка печати).
//!
//! Подстановки пишутся {name} и в ключе, и в переводе: t!("«{name}»: нужно число", name = name).
//! Множественное число: формы через «|», по-русски три (1 строку, 2 строки, 5 строк), по-английски
//! две, по-узбекски одна; tn!(n, "…|…|…") выбирает форму по n и подставляет его как {n}.
//! Строку, которую переводят позже (константа), помечает msg!("…"): так её видит проверка каталогов.
//!
//! uz-Cyrl.json и uz-new.json не пишут руками: их собирает из uz.json translit
//! (cargo run -p kassa-core --example i18n). Проверки каталогов — tests/i18n.rs.
//!
//! Язык выбирают на экране входа и в настройках; касса хранит его в настройках (Kassa::set_language)
//! и сообщает серверу в каждом запросе (Accept-Language), чтобы и ответы сервера были на нём.

use std::cell::Cell;
use std::collections::HashMap;
use std::fmt::Display;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU8, Ordering};

pub mod translit;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Locale {
    Ru,
    En,
    Uz,
    UzCyrl,
    UzNew,
}

impl Locale {
    pub const ALL: [Locale; 5] = [Locale::Ru, Locale::En, Locale::Uz, Locale::UzCyrl, Locale::UzNew];

    /// Код в настройках, в каталогах и в Accept-Language.
    pub const fn code(self) -> &'static str {
        match self {
            Locale::Ru => "ru",
            Locale::En => "en",
            Locale::Uz => "uz",
            Locale::UzCyrl => "uz-Cyrl",
            Locale::UzNew => "uz-new",
        }
    }

    /// Название в переключателе языка, на самом этом языке.
    pub const fn name(self) -> &'static str {
        match self {
            Locale::Ru => "Русский",
            Locale::En => "English",
            Locale::Uz => "Oʻzbekcha",
            Locale::UzCyrl => "Ўзбекча",
            Locale::UzNew => "Özbekça (yangi alifbo)",
        }
    }

    /// Ровно один из пяти кодов (регистр не важен).
    pub fn from_code(code: &str) -> Option<Locale> {
        Locale::ALL.into_iter().find(|l| l.code().eq_ignore_ascii_case(code.trim()))
    }

    /// Язык по тегу системы или Accept-Language: en-US → en, uz-Latn-UZ → uz, uz-Cyrl-UZ → uz-Cyrl,
    /// ru_RU.UTF-8 → ru. Другие языки — None.
    pub fn negotiate(tag: &str) -> Option<Locale> {
        let tag = tag.trim().split(['.', '@', ';']).next().unwrap_or_default().replace('_', "-");
        if let Some(exact) = Locale::from_code(&tag) {
            return Some(exact);
        }
        let parts: Vec<String> = tag.split('-').map(str::to_ascii_lowercase).collect();
        match parts[0].as_str() {
            "ru" => Some(Locale::Ru),
            "en" => Some(Locale::En),
            "uz" if parts.iter().any(|p| p == "cyrl") => Some(Locale::UzCyrl),
            "uz" if parts.iter().any(|p| p == "new") => Some(Locale::UzNew),
            "uz" => Some(Locale::Uz),
            _ => None,
        }
    }

    /// Номер формы множественного числа для n: по-русски 0 (1, 21), 1 (2–4, 22) или 2 (5–20, 0),
    /// по-английски 0 (1) или 1, по-узбекски форма одна.
    pub fn plural(self, n: i64) -> usize {
        let n = n.unsigned_abs();
        match self {
            Locale::Ru => {
                let (last, two) = (n % 10, n % 100);
                if last == 1 && two != 11 {
                    0
                } else if (2..=4).contains(&last) && !(12..=14).contains(&two) {
                    1
                } else {
                    2
                }
            }
            Locale::En => usize::from(n != 1),
            Locale::Uz | Locale::UzCyrl | Locale::UzNew => 0,
        }
    }

    /// Сколько форм множественного числа у языка.
    pub const fn plural_forms(self) -> usize {
        match self {
            Locale::Ru => 3,
            Locale::En => 2,
            Locale::Uz | Locale::UzCyrl | Locale::UzNew => 1,
        }
    }

    /// Каталог как он лежит в файле (у русского пустой).
    pub fn catalog_json(self) -> &'static str {
        match self {
            Locale::Ru => "{}",
            Locale::En => include_str!("../../../i18n/en.json"),
            Locale::Uz => include_str!("../../../i18n/uz.json"),
            Locale::UzCyrl => include_str!("../../../i18n/uz-Cyrl.json"),
            Locale::UzNew => include_str!("../../../i18n/uz-new.json"),
        }
    }

    pub fn catalog(self) -> &'static HashMap<String, String> {
        static CATALOGS: OnceLock<Vec<HashMap<String, String>>> = OnceLock::new();
        let all = CATALOGS.get_or_init(|| {
            // Каталоги проверяет tests/i18n.rs: испорченный файл не дойдёт до сборки, но и тогда
            // касса работает по-русски.
            Locale::ALL.iter().map(|l| serde_json::from_str(l.catalog_json()).unwrap_or_default()).collect()
        });
        &all[self as usize]
    }
}

static CURRENT: AtomicU8 = AtomicU8::new(Locale::Ru as u8);

thread_local! {
    /// Язык только для этого потока (with_locale): проверки и печать на заданном языке.
    static SCOPED: Cell<Option<Locale>> = const { Cell::new(None) };
}

/// Язык всей кассы. Kassa::start и Kassa::set_language ставят его из настроек.
pub fn set_locale(locale: Locale) {
    CURRENT.store(locale as u8, Ordering::Relaxed);
}

/// Текущий язык: заданный with_locale в этом потоке, иначе язык кассы.
pub fn locale() -> Locale {
    SCOPED.with(Cell::get).unwrap_or_else(|| Locale::ALL[usize::from(CURRENT.load(Ordering::Relaxed)).min(4)])
}

/// Выполняет f с языком locale в этом потоке; язык кассы не меняется.
pub fn with_locale<R>(locale: Locale, f: impl FnOnce() -> R) -> R {
    struct Back(Option<Locale>);
    impl Drop for Back {
        fn drop(&mut self) {
            SCOPED.with(|s| s.set(self.0));
        }
    }
    let _back = Back(SCOPED.with(|s| s.replace(Some(locale))));
    f()
}

/// Язык системы, если касса его знает (для первого запуска).
pub fn system_locale() -> Option<Locale> {
    sys_locale::get_locale().and_then(|tag| Locale::negotiate(&tag))
}

/// Перевод на текущий язык. Для ключа из переменной; в коде с текстом — t!("…").
pub fn t(msgid: &str) -> String {
    translate(locale(), msgid, None, &[])
}

/// t! с подстановками.
pub fn t_args(msgid: &str, args: &[(&str, &dyn Display)]) -> String {
    translate(locale(), msgid, None, args)
}

/// tn!: форма для числа n, n подставляется как {n}.
pub fn tn(n: i64, msgid: &str, args: &[(&str, &dyn Display)]) -> String {
    translate(locale(), msgid, Some(n), args)
}

/// Перевод на заданный язык. n: выбрать форму множественного числа.
pub fn translate(locale: Locale, msgid: &str, n: Option<i64>, args: &[(&str, &dyn Display)]) -> String {
    let (text, rule) = match locale.catalog().get(msgid) {
        Some(own) if !own.is_empty() => (own.as_str(), locale),
        _ => (msgid, Locale::Ru),
    };
    let text = match n {
        Some(n) => {
            let forms: Vec<&str> = text.split('|').collect();
            forms[rule.plural(n).min(forms.len() - 1)]
        }
        None => text,
    };
    let count = n.map(|n| n.to_string());
    fill(text, |key| {
        if key == "n"
            && let Some(count) = &count
        {
            return Some(count.clone());
        }
        args.iter().find(|(k, _)| *k == key).map(|(_, v)| v.to_string())
    })
}

/// Подставляет {name}; неизвестное имя остаётся как есть.
fn fill(text: &str, value: impl Fn(&str) -> Option<String>) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        match after.find('}') {
            Some(close) if after[..close].chars().all(|c| c.is_alphanumeric() || c == '_') && close > 0 => {
                match value(&after[..close]) {
                    Some(v) => out.push_str(&v),
                    None => out.push_str(&rest[open..open + close + 2]),
                }
                rest = &after[close + 1..];
            }
            _ => {
                out.push('{');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// Единица товара: сервер присылает её по-русски (шт, кг…), на экране и в чеке она на языке кассы.
/// Незнакомая единица остаётся как есть.
pub fn unit(label: &str) -> String {
    match label {
        "шт" => crate::t!("шт"),
        "кг" => crate::t!("кг"),
        "л" => crate::t!("л"),
        "м" => crate::t!("м"),
        "м²" => crate::t!("м²"),
        "упак" => crate::t!("упак"),
        "компл" => crate::t!("компл"),
        other => other.to_string(),
    }
}

/// Перевод текста из кода: t!("Смена №{number}", number = n). Ключ — только строка в кавычках.
#[macro_export]
macro_rules! t {
    ($msgid:literal) => {
        $crate::i18n::t($msgid)
    };
    ($msgid:literal, $($key:ident = $value:expr),+ $(,)?) => {
        $crate::i18n::t_args($msgid, &[$((stringify!($key), &$value as &dyn ::std::fmt::Display)),+])
    };
}

/// Множественное число: tn!(n, "{n} строку|{n} строки|{n} строк"), n подставляется как {n}.
#[macro_export]
macro_rules! tn {
    ($n:expr, $msgid:literal $(, $key:ident = $value:expr)* $(,)?) => {
        $crate::i18n::tn(($n) as i64, $msgid, &[$((stringify!($key), &$value as &dyn ::std::fmt::Display)),*])
    };
}

/// Помечает текст для каталога, не переводя его: для констант, которые переводят при показе
/// (kassa::i18n::t(OFFLINE)).
#[macro_export]
macro_rules! msg {
    ($msgid:literal) => {
        $msgid
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_and_tags() {
        assert_eq!(Locale::ALL.map(Locale::code), ["ru", "en", "uz", "uz-Cyrl", "uz-new"]);
        for (tag, locale) in [
            ("ru", Locale::Ru),
            ("ru-RU", Locale::Ru),
            ("ru_RU.UTF-8", Locale::Ru),
            ("en-US", Locale::En),
            ("EN", Locale::En),
            ("uz", Locale::Uz),
            ("uz-Latn", Locale::Uz),
            ("uz-Latn-UZ", Locale::Uz),
            ("uz_UZ", Locale::Uz),
            ("uz-Cyrl", Locale::UzCyrl),
            ("uz-cyrl-UZ", Locale::UzCyrl),
            ("uz-new", Locale::UzNew),
            ("uz-Latn-new", Locale::UzNew),
        ] {
            assert_eq!(Locale::negotiate(tag), Some(locale), "{tag}");
        }
        for other in ["de-DE", "", "kk", "C", "POSIX"] {
            assert_eq!(Locale::negotiate(other), None, "{other}");
        }
        assert_eq!(Locale::from_code("UZ-CYRL"), Some(Locale::UzCyrl));
        assert_eq!(Locale::from_code("uz-Latn"), None);
    }

    #[test]
    fn plural_forms() {
        let ru: Vec<usize> = [0, 1, 2, 4, 5, 11, 12, 14, 21, 22, 25, 101, 111].map(|n| Locale::Ru.plural(n)).into();
        assert_eq!(ru, [2, 0, 1, 1, 2, 2, 2, 2, 0, 1, 2, 0, 2]);
        assert_eq!([0, 1, 2].map(|n| Locale::En.plural(n)), [1, 0, 1]);
        assert_eq!([0, 1, 5].map(|n| Locale::Uz.plural(n)), [0, 0, 0]);
    }

    #[test]
    fn russian_is_the_key_and_fallback() {
        // Ключи не из кода (функции, а не t!): их нет в каталогах.
        let lines = "{n} строку|{n} строки|{n} строк";
        assert_eq!(translate(Locale::Ru, "Смена №{number}", None, &[("number", &7)]), "Смена №7");
        assert_eq!(translate(Locale::Ru, lines, Some(5), &[]), "5 строк");
        assert_eq!(translate(Locale::Ru, lines, Some(22), &[]), "22 строки");
        // Ключа нет в каталоге: русский текст и русские формы.
        assert_eq!(
            translate(Locale::En, "Такого текста в каталоге нет: {x}", None, &[("x", &"a")]),
            "Такого текста в каталоге нет: a"
        );
        assert_eq!(translate(Locale::En, lines, Some(1), &[]), "1 строку");
    }

    #[test]
    fn placeholders() {
        let args: [(&str, &dyn Display); 2] = [("name", &"Чай"), ("qty", &3)];
        assert_eq!(
            fill("«{name}»: {qty} {unknown} {} {a b} {", |k| args.iter().find(|(n, _)| *n == k).map(|(_, v)| v.to_string())),
            "«Чай»: 3 {unknown} {} {a b} {"
        );
        assert_eq!(translate(Locale::Ru, "{n} из {n}", Some(3), &[]), "3 из 3");
    }

    #[test]
    fn with_locale_is_only_for_this_thread() {
        let outside = locale();
        with_locale(Locale::UzNew, || {
            assert_eq!(locale(), Locale::UzNew);
            assert_eq!(std::thread::spawn(locale).join().unwrap(), outside);
        });
        assert_eq!(locale(), outside);
    }

    #[test]
    fn units_follow_the_language() {
        with_locale(Locale::Ru, || assert_eq!(unit("шт"), "шт"));
        assert_eq!(unit("ящик"), "ящик");
    }
}
