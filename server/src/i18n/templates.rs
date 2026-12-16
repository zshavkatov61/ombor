//! Перевод в шаблонах MiniJinja (кабинет): `{{ _("Текст") }}`, `{{ _("Строка {row}", row=5) }}`,
//! `{{ _html('<a href="{url}">Текст</a>', url=…) }}` для фраз со ссылками внутри и фильтр
//! `{{ message.text|t }}` для готовых строк из кода (ошибки, сообщения, подписи).

use minijinja::value::{Kwargs, Value};
use minijinja::{Environment, Error};

use super::{Locale, current, t, translate};
use crate::web::templates::escape;

pub fn register(env: &mut Environment<'static>) {
    env.add_function("_", gettext);
    env.add_function("_html", gettext_html);
    env.add_filter("t", translate_filter);
    env.add_function("lang", || current().html_lang());
    env.add_function("languages", languages);
}

/// Значения мест подстановки по именам из перевода; лишние и недостающие — ошибка шаблона.
fn fill(text: &str, kwargs: &Kwargs, html: bool) -> Result<String, Error> {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find('{') {
        let after = &rest[start + 1..];
        let Some(end) = after.find('}').filter(|&end| after[..end].chars().all(|c| c.is_ascii_alphanumeric() || c == '_')) else {
            out.push_str(&rest[..=start]);
            rest = after;
            continue;
        };
        out.push_str(&rest[..start]);
        let value: Value = kwargs.get(&after[..end])?;
        match value.as_str() {
            Some(text) if html && !value.is_safe() => out.push_str(&escape(text)),
            _ => out.push_str(&value.to_string()),
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    kwargs.assert_all_used()?;
    Ok(out)
}

/// _("Текст", name=значение): перевод на язык запроса, результат экранируется как обычно.
fn gettext(msgid: String, kwargs: Kwargs) -> Result<String, Error> {
    fill(t(current(), &msgid), &kwargs, false)
}

/// _html(...): ключ с разметкой (ссылки внутри фразы). Разметка из словаря, значения экранируются.
fn gettext_html(msgid: String, kwargs: Kwargs) -> Result<Value, Error> {
    Ok(Value::from_safe_string(fill(t(current(), &msgid), &kwargs, true)?))
}

/// |t: перевод готовой строки из кода; не строка (число, None) остаётся как есть.
fn translate_filter(value: Value) -> Value {
    match value.as_str() {
        Some(text) if !value.is_safe() => Value::from(translate(current(), text).into_owned()),
        _ => value,
    }
}

/// Языки для переключателя: код, название, выбран ли.
fn languages() -> Value {
    let now = current();
    let list: Vec<Value> = Locale::ALL
        .iter()
        .map(|locale| {
            minijinja::context! { code => locale.code(), name => locale.name(), lang => locale.html_lang(), current => *locale == now }
        })
        .collect();
    Value::from(list)
}
