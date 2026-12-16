//! Шаблоны MiniJinja, вшитые в программу (build.rs), и общие фильтры.
//!
//! Части сервера добавляют свои фильтры и функции через `extend` при сборке окружения.

use std::sync::OnceLock;

use minijinja::value::Value;
use minijinja::{Environment, Error, ErrorKind};

use crate::time;

type Extension = fn(&mut Environment<'static>);

/// Расширения окружения от частей сервера (кабинет, админка). Заполняются до первого рендера.
static EXTENSIONS: OnceLock<Vec<Extension>> = OnceLock::new();

pub fn set_extensions(extensions: Vec<Extension>) {
    let _ = EXTENSIONS.set(extensions);
}

fn env() -> &'static Environment<'static> {
    static ENV: OnceLock<Environment<'static>> = OnceLock::new();
    ENV.get_or_init(|| {
        let mut env = Environment::new();
        minijinja_embed::load_templates!(&mut env);
        env.set_auto_escape_callback(|name| {
            if name.ends_with(".html") || name.ends_with(".svg") {
                minijinja::AutoEscape::Html
            } else {
                minijinja::AutoEscape::None
            }
        });
        env.set_undefined_behavior(minijinja::UndefinedBehavior::Lenient);
        env.set_formatter(django_escape_formatter);
        env.add_function("static", static_url);
        env.add_filter("date", date_filter);
        for extend in EXTENSIONS.get().map(|v| v.as_slice()).unwrap_or_default() {
            extend(&mut env);
        }
        env
    })
}

/// Строки в HTML экранируются как django.utils.html.escape: & < > " ' и ничего больше.
/// Остальное (числа, безопасные строки, не-HTML шаблоны) как обычно в MiniJinja.
fn django_escape_formatter(out: &mut minijinja::Output, state: &mut minijinja::State, value: &Value) -> Result<(), Error> {
    if matches!(state.auto_escape(), minijinja::AutoEscape::Html)
        && !value.is_safe()
        && let Some(text) = value.as_str()
    {
        return out.write_str(&escape(text)).map_err(Error::from);
    }
    minijinja::escape_formatter(out, state, value)
}

pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#x27;"),
            other => out.push(other),
        }
    }
    out
}

pub fn render(name: &str, context: Value) -> Result<String, Error> {
    env().get_template(name)?.render(context)
}

/// Есть ли такой шаблон (для тестов и проверки при старте).
pub fn exists(name: &str) -> bool {
    env().get_template(name).is_ok()
}

/// {{ static('cabinet/app.css') }} → /static/cabinet/app.css?v=<хэш содержимого>.
fn static_url(path: String) -> String {
    super::assets::url(&path)
}

/// Время из базы в поясе кабинета. Формат как у фильтра date в Django: d.m.Y H:i и т.п.
fn date_filter(value: Value, format: Option<String>) -> Result<String, Error> {
    if value.is_none() || value.is_undefined() {
        return Ok(String::new());
    }
    let text = value.to_string();
    let mut format = format.unwrap_or_else(|| "d.m.Y H:i".into());
    // По-узбекски число и месяц пишутся через дефис: «14-dekabr». По-английски в списках без
    // года месяц короткий («17 Dec, 02:31»): полное название не влезает в узкие столбцы дат.
    let locale = crate::i18n::current();
    if locale.is_uzbek() {
        format = format.replace("j E", "j-E");
    } else if locale == crate::i18n::Locale::En && !format.contains(['Y', 'y']) {
        format = format.replace('E', "N");
    }
    if let Some(moment) = time::parse_aware(&text) {
        return Ok(django_format(&time::local(moment).naive_local(), &format));
    }
    if let Ok(day) = chrono::NaiveDate::parse_from_str(&text, "%Y-%m-%d") {
        return Ok(django_format(&day.and_time(chrono::NaiveTime::MIN), &format));
    }
    Err(Error::new(ErrorKind::InvalidOperation, format!("date: не время: {text}")))
}

/// Подмножество форматов Django: d, j, m, n, Y, y, H, G, i, s, E (месяц в родительном падеже), N.
/// Названия месяцев на языке запроса (кабинет); у админки язык не выбран, она остаётся русской.
pub fn django_format(moment: &chrono::NaiveDateTime, format: &str) -> String {
    use chrono::{Datelike, Timelike};
    const GENITIVE: [&str; 12] =
        ["января", "февраля", "марта", "апреля", "мая", "июня", "июля", "августа", "сентября", "октября", "ноября", "декабря"];
    const SHORT: [&str; 12] = ["янв.", "фев.", "мар.", "апр.", "мая", "июн.", "июл.", "авг.", "сен.", "окт.", "нояб.", "дек."];
    let mut out = String::new();
    let mut escape = false;
    for ch in format.chars() {
        if escape {
            out.push(ch);
            escape = false;
            continue;
        }
        match ch {
            '\\' => escape = true,
            'd' => out.push_str(&format!("{:02}", moment.day())),
            'j' => out.push_str(&moment.day().to_string()),
            'm' => out.push_str(&format!("{:02}", moment.month())),
            'n' => out.push_str(&moment.month().to_string()),
            'Y' => out.push_str(&moment.year().to_string()),
            'y' => out.push_str(&format!("{:02}", moment.year() % 100)),
            'H' => out.push_str(&format!("{:02}", moment.hour())),
            'G' => out.push_str(&moment.hour().to_string()),
            'i' => out.push_str(&format!("{:02}", moment.minute())),
            's' => out.push_str(&format!("{:02}", moment.second())),
            'E' => out.push_str(crate::i18n::tr(GENITIVE[moment.month0() as usize])),
            'N' => out.push_str(crate::i18n::tr(SHORT[moment.month0() as usize])),
            other => out.push(other),
        }
    }
    out
}

/// Группы разрядов пробелом (неразрывным узким), как в русских числах: 1 250 000.
pub fn group(integer: &str) -> String {
    let (sign, digits) = integer.strip_prefix('-').map(|d| ("-", d)).unwrap_or(("", integer));
    let mut out = String::new();
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push('\u{202f}');
        }
        out.push(ch);
    }
    format!("{sign}{out}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_in_tashkent_time() {
        let moment = chrono::NaiveDate::from_ymd_opt(2026, 12, 14).unwrap().and_hms_opt(9, 5, 0).unwrap();
        assert_eq!(django_format(&moment, "d.m.Y H:i"), "14.12.2026 09:05");
        assert_eq!(django_format(&moment, "j E"), "14 декабря");
        assert_eq!(date_filter(Value::from("2026-12-14T09:05:00+00:00"), None).unwrap(), "14.12.2026 14:05");
    }
}
