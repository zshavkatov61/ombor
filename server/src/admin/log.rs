//! Журнал действий django_admin_log: записи пишутся как в Django, чтобы история объектов
//! продолжалась без разрыва после перехода со старой админки.
//!
//! change_message хранится JSON-ом без перевода (json.dumps с ensure_ascii), а переводится
//! при показе, как LogEntry.get_change_message().

use diesel::prelude::*;
use diesel::sql_types::{BigInt, Integer, Nullable, SmallInt, Text, Timestamptz};
use serde_json::Value;

use super::i18n::{text_list, truncate_chars};
use super::registry::{Model, translate_log_label};
use crate::time;

pub const ADDITION: i16 = 1;
pub const CHANGE: i16 = 2;
pub const DELETION: i16 = 3;

/// Часть сообщения об изменении.
#[derive(Debug, Clone, PartialEq)]
pub enum Sub {
    /// Объект добавлен; для строки inline: (verbose_name, str(obj)).
    Added(Option<(String, String)>),
    Changed {
        inline: Option<(String, String)>,
        fields: Vec<String>,
    },
    Deleted(String, String),
}

#[derive(QueryableByName)]
struct Id {
    #[diesel(sql_type = Integer)]
    id: i32,
}

/// id типа содержимого модели (ContentType.objects.get_for_model).
pub fn content_type_id(conn: &mut PgConnection, model: &Model) -> QueryResult<Option<i32>> {
    let row: Option<Id> = diesel::sql_query("SELECT id FROM django_content_type WHERE app_label = $1 AND model = $2")
        .bind::<Text, _>(model.app)
        .bind::<Text, _>(model.name)
        .get_result(conn)
        .optional()?;
    Ok(row.map(|r| r.id))
}

/// LogEntry.objects.log_actions для одного объекта.
pub fn write(
    conn: &mut PgConnection,
    user_id: i64,
    model: &Model,
    object_id: &str,
    repr: &str,
    flag: i16,
    message: &str,
) -> QueryResult<()> {
    let content_type = content_type_id(conn, model)?;
    diesel::sql_query(
        "INSERT INTO django_admin_log (action_time, user_id, content_type_id, object_id, object_repr, action_flag, change_message)
         VALUES ($1, $2, $3, $4, $5, $6, $7)",
    )
    .bind::<Timestamptz, _>(time::now())
    .bind::<BigInt, _>(user_id)
    .bind::<Nullable<Integer>, _>(content_type)
    .bind::<Nullable<Text>, _>(Some(object_id))
    .bind::<Text, _>(truncate_chars(repr, 200))
    .bind::<SmallInt, _>(flag)
    .bind::<Text, _>(message)
    .execute(conn)?;
    Ok(())
}

/// json.dumps(change_message) из Python: разделители «, » и «: », всё не-ASCII как \uXXXX.
pub fn encode(subs: &[Sub]) -> String {
    let items: Vec<String> = subs
        .iter()
        .map(|sub| match sub {
            Sub::Added(None) => "{\"added\": {}}".to_string(),
            Sub::Added(Some((name, object))) => {
                format!("{{\"added\": {{\"name\": {}, \"object\": {}}}}}", py_str(name), py_str(object))
            }
            Sub::Changed { inline, fields } => {
                let fields: Vec<String> = fields.iter().map(|f| py_str(f)).collect();
                match inline {
                    None => format!("{{\"changed\": {{\"fields\": [{}]}}}}", fields.join(", ")),
                    Some((name, object)) => format!(
                        "{{\"changed\": {{\"name\": {}, \"object\": {}, \"fields\": [{}]}}}}",
                        py_str(name),
                        py_str(object),
                        fields.join(", ")
                    ),
                }
            }
            Sub::Deleted(name, object) => {
                format!("{{\"deleted\": {{\"name\": {}, \"object\": {}}}}}", py_str(name), py_str(object))
            }
        })
        .collect();
    format!("[{}]", items.join(", "))
}

/// Строка JSON как у json.dumps(ensure_ascii=True).
pub fn py_str(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            ' '..='~' => out.push(ch),
            other => {
                let mut units = [0u16; 2];
                for unit in other.encode_utf16(&mut units) {
                    out.push_str(&format!("\\u{unit:04x}"));
                }
            }
        }
    }
    out.push('"');
    out
}

/// LogEntry.get_change_message(): текст сообщения на русском.
pub fn render(message: &str) -> String {
    if !message.starts_with('[') {
        return message.to_string();
    }
    let Ok(Value::Array(subs)) = serde_json::from_str::<Value>(message) else { return message.to_string() };
    let mut messages: Vec<String> = Vec::new();
    for sub in subs {
        if let Some(added) = sub.get("added") {
            match added.as_object() {
                Some(map) if !map.is_empty() => {
                    let name = translate_log_label(map.get("name").and_then(Value::as_str).unwrap_or_default());
                    let object = map.get("object").and_then(Value::as_str).unwrap_or_default();
                    messages.push(format!("Добавлен {name} “{object}“."));
                }
                _ => messages.push("Добавлено.".to_string()),
            }
        } else if let Some(changed) = sub.get("changed") {
            let fields: Vec<String> = changed
                .get("fields")
                .and_then(Value::as_array)
                .map(|list| list.iter().map(|f| translate_log_label(f.as_str().unwrap_or_default()).to_string()).collect())
                .unwrap_or_default();
            let fields = text_list(&fields, "и");
            match changed.get("name").and_then(Value::as_str) {
                Some(name) => {
                    let object = changed.get("object").and_then(Value::as_str).unwrap_or_default();
                    messages.push(format!("Изменено {fields} у {} “{object}“.", translate_log_label(name)));
                }
                None => messages.push(format!("Изменено {fields}.")),
            }
        } else if let Some(deleted) = sub.get("deleted") {
            let name = translate_log_label(deleted.get("name").and_then(Value::as_str).unwrap_or_default());
            let object = deleted.get("object").and_then(Value::as_str).unwrap_or_default();
            messages.push(format!("Удален {name} “{object}“."));
        }
    }
    let joined: Vec<String> = messages.iter().map(|m| super::registry::capfirst(m)).collect();
    let text = joined.join(" ");
    if text.is_empty() { "Ни одно поле не изменено.".to_string() } else { text }
}

/// LogEntry.__str__.
pub fn entry_str(flag: i64, object: &str, message: &str) -> String {
    match flag {
        1 => format!("Добавлено “{object}“."),
        2 => format!("Изменено “{object}“ - {}", render(message)),
        3 => format!("Удалено “{object}.“"),
        _ => "Запись в журнале".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_are_stored_like_json_dumps() {
        assert_eq!(encode(&[Sub::Added(None)]), "[{\"added\": {}}]");
        assert_eq!(encode(&[]), "[]");
        assert_eq!(
            encode(&[Sub::Changed { inline: None, fields: vec!["Название".into(), "Телефон".into()] }]),
            "[{\"changed\": {\"fields\": [\"\\u041d\\u0430\\u0437\\u0432\\u0430\\u043d\\u0438\\u0435\", \"\\u0422\\u0435\\u043b\\u0435\\u0444\\u043e\\u043d\"]}}]"
        );
        assert_eq!(
            encode(&[Sub::Added(Some(("штрихкод".into(), "47\"80".into())))]),
            "[{\"added\": {\"name\": \"\\u0448\\u0442\\u0440\\u0438\\u0445\\u043a\\u043e\\u0434\", \"object\": \"47\\\"80\"}}]"
        );
        assert_eq!(py_str("😀"), "\"\\ud83d\\ude00\"");
    }

    #[test]
    fn messages_are_rendered_like_django() {
        let stored = "[{\"changed\": {\"fields\": [\"Username\", \"Name\", \"Superuser status\", \"Groups\"]}}]";
        assert_eq!(render(stored), "Изменено Имя пользователя, Имя, Статус суперпользователя и Группы.");
        // Подписи, которые Django оставлял английскими, и старые записи до перевода полей.
        let stored = "[{\"changed\": {\"fields\": [\"User permissions\", \"Last login\", \"Date joined\"]}}]";
        assert_eq!(render(stored), "Изменено Права пользователя, Последний вход и Дата регистрации.");
        assert_eq!(
            render("[{\"changed\": {\"fields\": [\"Company\", \"Location\"]}}]"),
            "Изменено Компания и Склад или магазин."
        );
        assert_eq!(
            render("[{\"changed\": {\"fields\": [\"App version\", \"Uuid\"]}}]"),
            "Изменено Версия программы и Номер компьютера."
        );
        assert_eq!(
            render("[{\"changed\": {\"fields\": [\"Email address\", \"Verified\"]}}]"),
            "Изменено Адрес электронной почты и Подтверждён."
        );
        assert_eq!(render("[{\"added\": {}}]"), "Добавлено.");
        assert_eq!(render("[]"), "Ни одно поле не изменено.");
        assert_eq!(render("[{\"changed\": {\"fields\": [\"password\"]}}]"), "Изменено пароль.");
        assert_eq!(render("просто текст"), "просто текст");
        assert_eq!(entry_str(2, "Новая 2", "[]"), "Изменено “Новая 2“ - Ни одно поле не изменено.");
        assert_eq!(entry_str(3, "Склад 2", ""), "Удалено “Склад 2.“");
        assert_eq!(
            render(
                "[{\"deleted\": {\"name\": \"штрихкод\", \"object\": \"1\"}}, {\"added\": {\"name\": \"штрихкод\", \"object\": \"2\"}}]"
            ),
            "Удален штрихкод “1“. Добавлен штрихкод “2“."
        );
    }
}
