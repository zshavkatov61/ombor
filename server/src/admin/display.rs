//! Показ значений полей в списках и на страницах просмотра (display_for_field в Django).

use serde_json::Value;

use super::i18n::{self, escape};
use super::icons;
use super::query::{Row, text_of};
use super::registry::{Field, Kind};

/// empty_value_display админки Ombor.
pub const EMPTY: &str = "-";

/// HTML значения поля строки. Связанные объекты берутся из «<поле>__repr».
pub fn html(field: &Field, row: &Row, public_url: &dyn Fn(&str) -> String) -> String {
    let value = row.get(field.column).filter(|v| !v.is_null());
    if !field.choices.is_empty() {
        let raw = text_of(value);
        return match field.choice_label(&raw) {
            Some(label) => escape(label),
            None => EMPTY.to_string(),
        };
    }
    match field.kind {
        Kind::Bool => icons::boolean(value.and_then(Value::as_bool)),
        Kind::Fk { .. } => match value {
            None => EMPTY.to_string(),
            Some(_) => escape(&text_of(row.get(&format!("{}__repr", field.name)))),
        },
        _ => {
            let text = text_of(value);
            if text.is_empty() {
                return EMPTY.to_string();
            }
            match field.kind {
                Kind::DateTime => escape(&i18n::datetime_text(&text)),
                Kind::Date => escape(&i18n::date_text(&text)),
                Kind::Decimal { .. } => escape(&i18n::decimal(&text)),
                Kind::File { .. } | Kind::Image { .. } => {
                    format!(r#"<a href="{}">{}</a>"#, escape(&public_url(&text)), escape(&text))
                }
                _ => escape(&text),
            }
        }
    }
}

/// Текст для поля только для чтения: переводы строк как <br>.
pub fn readonly_html(field: &Field, row: &Row, public_url: &dyn Fn(&str) -> String) -> String {
    let rendered = html(field, row, public_url);
    if matches!(field.kind, Kind::Text | Kind::Char) { rendered.replace('\n', "<br>") } else { rendered }
}

/// Колонка списка не переносится (даты и связи, класс nowrap в Django).
pub fn nowrap(field: &Field) -> bool {
    matches!(field.kind, Kind::Date | Kind::DateTime | Kind::Fk { .. })
}
