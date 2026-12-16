//! Формы админки: разбор присланных значений и проверки как у ModelForm в Django.
//!
//! Порядок проверок тот же: сначала каждое поле формы (обязательность, длина, формат),
//! потом проверки модели для полей без ошибок (validators, clean(), ограничения
//! уникальности и CHECK), тексты ошибок дословно из русских каталогов Django.

use std::collections::HashMap;

use axum::body::Bytes;
use chrono::{NaiveDate, NaiveTime, TimeZone};
use diesel::prelude::*;
use rust_decimal::Decimal;
use serde_json::Value;
use uuid::Uuid;

use super::i18n::{pick, text_list};
use super::query::{self, Row, Sql, q};
use super::registry::{Check, Condition, Field, Initial, Kind, Model, capfirst};
use crate::num;
use crate::time::{self, Moment};

pub const REQUIRED: &str = "Обязательное поле.";
pub const INVALID_CHOICE_MODEL: &str = "Выберите корректный вариант. Вашего варианта нет среди допустимых значений.";
pub const IMAGE_INVALID: &str =
    "Загрузите правильное изображение. Файл, который вы загрузили, поврежден или не является изображением.";
pub const CLEAR_CONFLICT: &str =
    "Пожалуйста, загрузите файл или поставьте флажок \"Очистить\", но не совершайте оба действия одновременно.";

/// Загруженный файл формы.
#[derive(Clone, Debug)]
pub struct Upload {
    pub field: String,
    pub filename: String,
    pub content_type: String,
    pub data: Bytes,
}

/// Присланная форма: поля по порядку (значений может быть несколько) и файлы.
#[derive(Clone, Debug, Default)]
pub struct FormData {
    pub pairs: Vec<(String, String)>,
    pub files: Vec<Upload>,
}

impl FormData {
    pub fn from_urlencoded(body: &[u8]) -> FormData {
        FormData { pairs: form_urlencoded::parse(body).into_owned().collect(), files: Vec::new() }
    }

    /// QueryDict.get: последнее значение.
    pub fn get(&self, name: &str) -> Option<&str> {
        self.pairs.iter().rev().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }

    pub fn all(&self, name: &str) -> Vec<&str> {
        self.pairs.iter().filter(|(k, _)| k == name).map(|(_, v)| v.as_str()).collect()
    }

    pub fn has(&self, name: &str) -> bool {
        self.pairs.iter().any(|(k, _)| k == name) || self.files.iter().any(|f| f.field == name)
    }

    pub fn file(&self, name: &str) -> Option<&Upload> {
        self.files.iter().find(|f| f.field == name && !f.filename.is_empty())
    }

    pub fn text(&self, name: &str) -> String {
        self.get(name).unwrap_or_default().to_string()
    }
}

/// Проверенное значение поля.
#[derive(Clone, Debug, PartialEq)]
pub enum Clean {
    Null,
    Str(String),
    Int(i64),
    Dec(Decimal),
    Bool(bool),
    Date(NaiveDate),
    Time(Moment),
    Uuid(Uuid),
    Ids(Vec<String>),
    /// Файл не меняется.
    Keep,
    /// Новый файл: индекс в FormData.files.
    Upload(usize),
}

impl Clean {
    /// Значение для параметра SQL (текст, который Postgres приведёт к типу столбца).
    pub fn param(&self, field: &Field) -> Option<String> {
        match self {
            Clean::Null | Clean::Keep | Clean::Upload(_) | Clean::Ids(_) => None,
            Clean::Str(s) => Some(s.clone()),
            Clean::Int(i) => Some(i.to_string()),
            Clean::Dec(d) => match field.kind {
                Kind::Decimal { places, .. } => Some(num::quantize(*d, places).to_string()),
                _ => Some(d.to_string()),
            },
            Clean::Bool(b) => Some(b.to_string()),
            Clean::Date(d) => Some(d.format("%Y-%m-%d").to_string()),
            Clean::Time(t) => Some(t.to_rfc3339()),
            Clean::Uuid(u) => Some(u.to_string()),
        }
    }

    pub fn is_empty(&self) -> bool {
        match self {
            Clean::Null => true,
            Clean::Str(s) => s.is_empty(),
            Clean::Ids(ids) => ids.is_empty(),
            _ => false,
        }
    }
}

/// Значение для повторного показа в форме.
#[derive(Clone, Debug, PartialEq)]
pub enum Raw {
    Text(String),
    Bool(bool),
    Many(Vec<String>),
    /// Дата и время по отдельности (SplitDateTimeWidget).
    Split(String, String),
    /// Текущий файл (ключ в хранилище).
    File(String),
}

impl Raw {
    pub fn text(&self) -> String {
        match self {
            Raw::Text(s) | Raw::File(s) => s.clone(),
            Raw::Bool(b) => b.to_string(),
            Raw::Many(items) => items.join(","),
            Raw::Split(d, t) => format!("{d} {t}"),
        }
    }
}

pub struct Form {
    pub model: &'static Model,
    pub fields: Vec<&'static Field>,
    pub raw: HashMap<&'static str, Raw>,
    pub values: HashMap<&'static str, Clean>,
    pub errors: HashMap<String, Vec<String>>,
    pub non_field: Vec<String>,
    /// Изменённые поля в порядке формы (form.changed_data).
    pub changed: Vec<&'static str>,
    pub raw_id: Vec<&'static str>,
}

/// Значения объекта из базы для формы изменения.
pub fn initial_raw(field: &Field, row: &Row, m2m: &HashMap<String, Vec<String>>) -> Raw {
    let value = row.get(field.column);
    match field.kind {
        Kind::Bool => Raw::Bool(value.and_then(Value::as_bool).unwrap_or(false)),
        Kind::M2m { .. } => Raw::Many(m2m.get(field.name).cloned().unwrap_or_default()),
        Kind::DateTime => match value.and_then(Value::as_str).and_then(time::parse_aware) {
            Some(moment) => {
                let local = time::local(moment).naive_local();
                Raw::Split(local.format("%Y-%m-%d").to_string(), local.format("%H:%M:%S").to_string())
            }
            None => Raw::Split(String::new(), String::new()),
        },
        Kind::File { .. } | Kind::Image { .. } => Raw::File(query::text_of(value)),
        _ => Raw::Text(query::text_of(value)),
    }
}

/// Значение по умолчанию для пустой формы добавления.
pub fn default_raw(field: &Field) -> Raw {
    match (field.kind, field.initial) {
        (Kind::Bool, Initial::Bool(b)) => Raw::Bool(b),
        (Kind::Bool, _) => Raw::Bool(false),
        (Kind::M2m { .. }, _) => Raw::Many(Vec::new()),
        (Kind::DateTime, Initial::Now) => {
            let local = time::local(time::now()).naive_local();
            Raw::Split(local.format("%Y-%m-%d").to_string(), local.format("%H:%M:%S").to_string())
        }
        (Kind::DateTime, _) => Raw::Split(String::new(), String::new()),
        (Kind::File { .. } | Kind::Image { .. }, _) => Raw::File(String::new()),
        (_, Initial::Str(s)) => Raw::Text(s.to_string()),
        _ => Raw::Text(String::new()),
    }
}

/// Значение по умолчанию для вставки поля, которого нет в форме. now: время этого сохранения,
/// одно на все auto_now_add и auto_now поля строки.
pub fn default_param(field: &Field, now: Moment) -> Option<String> {
    // FileField хранит пустую строку, а не NULL, даже при null=True.
    if field.is_file() && field.initial == Initial::Empty {
        return Some(String::new());
    }
    match field.initial {
        Initial::Bool(b) => Some(b.to_string()),
        Initial::Str(s) => Some(s.to_string()),
        Initial::Now => Some(now.to_rfc3339()),
        Initial::NewUuid => Some(Uuid::new_v4().to_string()),
        Initial::Empty if field.null => None,
        Initial::Empty if field.is_stringy() => Some(String::new()),
        Initial::Empty => None,
    }
}

impl Form {
    pub fn new(model: &'static Model, fields: Vec<&'static Field>, raw_id: Vec<&'static str>) -> Form {
        Form {
            model,
            fields,
            raw: HashMap::new(),
            values: HashMap::new(),
            errors: HashMap::new(),
            non_field: Vec::new(),
            changed: Vec::new(),
            raw_id,
        }
    }

    /// Форма с начальными значениями (GET).
    pub fn initial(mut self, row: Option<&Row>, m2m: &HashMap<String, Vec<String>>) -> Form {
        for field in self.fields.clone() {
            let raw = match row {
                Some(row) => initial_raw(field, row, m2m),
                None => default_raw(field),
            };
            self.raw.insert(field.name, raw);
        }
        self
    }

    pub fn add_error(&mut self, field: &str, message: impl Into<String>) {
        let message = message.into();
        let list = self.errors.entry(field.to_string()).or_default();
        if !list.contains(&message) {
            list.push(message);
        }
    }

    pub fn is_valid(&self) -> bool {
        self.errors.is_empty() && self.non_field.is_empty()
    }

    /// Число записей в AdminErrorList: по одной на поле с ошибками и на общие ошибки.
    pub fn error_count(&self) -> usize {
        self.errors.len() + usize::from(!self.non_field.is_empty())
    }

    pub fn value(&self, name: &str) -> Option<&Clean> {
        self.values.get(name)
    }

    /// Разбор присланных значений: проверки полей формы. initial: значения объекта
    /// (для изменения) — с ними сравниваются поля, чтобы найти изменённые.
    pub fn bind(mut self, data: &FormData, initial: Option<(&Row, &HashMap<String, Vec<String>>)>) -> Form {
        for field in self.fields.clone() {
            let raw_id = self.raw_id.contains(&field.name);
            let required = self.required(field);
            let (raw, result) = clean_field(field, data, raw_id, required, initial.map(|(row, _)| row));
            let initial_raw = initial.map(|(row, m2m)| initial_raw(field, row, m2m)).unwrap_or_else(|| default_raw(field));
            let changed = match &result {
                Ok(clean) => has_changed(field, &initial_raw, clean),
                Err(_) => true,
            };
            if changed && initial.is_some() {
                self.changed.push(field.name);
            }
            self.raw.insert(field.name, raw);
            match result {
                Ok(clean) => {
                    self.values.insert(field.name, clean);
                }
                Err(errors) => {
                    for error in errors {
                        self.add_error(field.name, error);
                    }
                }
            }
        }
        self
    }

    /// Поля, исключённые из проверок модели (_get_validation_exclusions).
    pub fn excluded(&self, name: &str) -> bool {
        if !self.fields.iter().any(|f| f.name == name) || self.errors.contains_key(name) {
            return true;
        }
        match (self.model.field(name), self.values.get(name)) {
            // Пустое значение необязательного в форме поля при обязательном поле модели.
            (Some(field), Some(value)) => !field.blank && value.is_empty() && self.form_optional(field),
            _ => true,
        }
    }

    fn form_optional(&self, field: &Field) -> bool {
        // В форме версии кассы подпись необязательна, хотя в модели обязательна
        // (KassaReleaseForm.__init__: fields["signature"].required = False).
        self.model.name == "kassarelease" && field.name == "signature"
    }

    /// Обязательно ли поле в форме (field.required у формы Django).
    pub fn required(&self, field: &Field) -> bool {
        !field.blank && !self.form_optional(field)
    }

    /// Проверки модели после полей: validators и существование связанных объектов.
    pub fn validate_model(&mut self, conn: &mut PgConnection) -> QueryResult<()> {
        // clean_fields: validators модели для полей без ошибок.
        for field in self.fields.clone() {
            if self.excluded(field.name) {
                continue;
            }
            if let Some(value) = self.values.get(field.name).cloned() {
                for error in model_checks(field, &value) {
                    self.add_error(field.name, error);
                }
            }
            // Существование связанных объектов (ModelChoiceField).
            if let (Some(target), Some(value)) = (field.target(), self.values.get(field.name).cloned()) {
                match value {
                    Clean::Str(id) if field.is_fk() => {
                        if !exists(conn, target, &id)? {
                            self.add_error(field.name, INVALID_CHOICE_MODEL);
                            self.values.remove(field.name);
                        }
                    }
                    Clean::Ids(ids) => {
                        if let Some(missing) = first_missing(conn, target, &ids)? {
                            self.add_error(
                                field.name,
                                format!("Выберите корректный вариант. {missing} нет среди допустимых значений."),
                            );
                            self.values.remove(field.name);
                        }
                    }
                    _ => {}
                }
            }
        }
        Ok(())
    }

    /// validate_constraints: ограничения UniqueConstraint модели.
    pub fn validate_constraints(&mut self, conn: &mut PgConnection, pk: Option<&str>) -> QueryResult<()> {
        let model = self.model;
        for unique in model.uniques {
            if unique.fields.iter().any(|name| self.excluded(name)) {
                continue;
            }
            if let Some(condition) = unique.condition
                && !self.condition_holds(condition)
            {
                continue;
            }
            let mut sql = Sql::new(format!("SELECT count(*) AS n FROM {} t WHERE TRUE", q(model.table)));
            let mut null_value = false;
            for name in unique.fields {
                let Some(field) = model.field(name) else { continue };
                let value = self.values.get(name).and_then(|v| v.param(field));
                if value.is_none() {
                    null_value = true;
                }
                sql.push(&format!(" AND t.{} = ", q(field.column)));
                sql.bind(value, field.sql_type());
            }
            if null_value {
                continue;
            }
            if let Some(condition) = unique.condition {
                match condition {
                    Condition::NotEmpty(name) => sql.push(&format!(" AND t.{} <> ''", q(name))),
                    Condition::IsTrue(name) => sql.push(&format!(" AND t.{}", q(name))),
                };
            }
            if let Some(pk) = pk {
                sql.push(&format!(" AND t.{} <> ", q(model.pk.column())));
                sql.bind(Some(pk.to_string()), model.pk.sql_type());
            }
            if sql.count(conn)? > 0 {
                // Без своего текста у условного ограничения Django писал «Нарушено ограничение
                // "<имя>"»: техническое имя пользователю ни о чём не говорит, текст общий.
                let message = if !unique.message.is_empty() {
                    unique.message.to_string()
                } else {
                    let labels: Vec<String> = unique.fields.iter().filter_map(|n| model.field(n)).map(|f| f.label()).collect();
                    format!("{} с такими значениями полей {} уже существует.", capfirst(model.verbose), text_list(&labels, "и"))
                };
                // Ограничение по одному полю — ошибка этого поля (как code="unique" в Django).
                match unique.fields {
                    [field] => self.add_error(field, message),
                    _ => self.non_field.push(message),
                }
            }
        }
        Ok(())
    }

    fn condition_holds(&self, condition: Condition) -> bool {
        match condition {
            Condition::NotEmpty(name) => !matches!(self.values.get(name), Some(Clean::Str(s)) if s.is_empty()),
            Condition::IsTrue(name) => matches!(self.values.get(name), Some(Clean::Bool(true))),
        }
    }

    /// validate_unique: поля с unique=True.
    pub fn validate_unique(&mut self, conn: &mut PgConnection, pk: Option<&str>) -> QueryResult<()> {
        let model = self.model;
        for field in self.fields.clone() {
            if !field.unique || self.excluded(field.name) {
                continue;
            }
            let Some(value) = self.values.get(field.name).and_then(|v| v.param(field)) else { continue };
            let mut sql = Sql::new(format!("SELECT count(*) AS n FROM {} t WHERE t.{} = ", q(model.table), q(field.column)));
            sql.bind(Some(value), field.sql_type());
            if let Some(pk) = pk {
                sql.push(&format!(" AND t.{} <> ", q(model.pk.column())));
                sql.bind(Some(pk.to_string()), model.pk.sql_type());
            }
            if sql.count(conn)? > 0 {
                let message = if field.unique_message.is_empty() {
                    format!("{} с таким {} уже существует.", capfirst(model.verbose), field.label())
                } else {
                    field.unique_message.to_string()
                };
                self.add_error(field.name, message);
            }
        }
        Ok(())
    }

    /// Пары (столбец, значение, тип) для INSERT/UPDATE из полей формы (кроме файлов и M2M).
    pub fn columns(&self) -> Vec<(&'static str, Option<String>, &'static str)> {
        let mut out = Vec::new();
        for field in &self.fields {
            if field.is_m2m() || field.is_file() || field.column.is_empty() || matches!(field.kind, Kind::Password) {
                continue;
            }
            if let Some(value) = self.values.get(field.name) {
                out.push((field.column, value.param(field), field.sql_type()));
            }
        }
        out
    }
}

/// Существует ли объект с таким ключом.
pub fn exists(conn: &mut PgConnection, model: &Model, pk: &str) -> QueryResult<bool> {
    if !query::valid_pk(model, pk) {
        return Ok(false);
    }
    let mut sql = Sql::new(format!("SELECT count(*) AS n FROM {} t WHERE t.{} = ", q(model.table), q(model.pk.column())));
    sql.bind(Some(pk.to_string()), model.pk.sql_type());
    Ok(sql.count(conn)? > 0)
}

/// Первый ключ из списка, которого нет в таблице.
fn first_missing(conn: &mut PgConnection, model: &Model, ids: &[String]) -> QueryResult<Option<String>> {
    if ids.is_empty() {
        return Ok(None);
    }
    let mut sql = Sql::new(format!(
        "SELECT t.{}::text AS v FROM {} t WHERE t.{} = ANY(",
        q(model.pk.column()),
        q(model.table),
        q(model.pk.column())
    ));
    sql.bind(Some(format!("{{{}}}", ids.join(","))), &format!("{}[]", model.pk.sql_type()));
    sql.push(")");
    let found: Vec<String> = sql.strings(conn)?.into_iter().flatten().collect();
    Ok(ids.iter().find(|id| !found.contains(id)).cloned())
}

/// Проверки одного поля формы. Возвращает значение для повторного показа и результат.
fn clean_field(
    field: &'static Field,
    data: &FormData,
    raw_id: bool,
    required: bool,
    initial: Option<&Row>,
) -> (Raw, Result<Clean, Vec<String>>) {
    match field.kind {
        Kind::Bool => {
            let value = data.get(field.name).map(|v| !matches!(v.to_lowercase().as_str(), "false" | "0" | "")).unwrap_or(false);
            (Raw::Bool(value), Ok(Clean::Bool(value)))
        }
        Kind::M2m { .. } => {
            let values: Vec<String> = if raw_id {
                data.get(field.name)
                    .map(|v| v.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect())
                    .unwrap_or_default()
            } else {
                data.all(field.name).into_iter().map(str::to_string).collect()
            };
            let raw = if raw_id { Raw::Text(data.text(field.name)) } else { Raw::Many(values.clone()) };
            if values.is_empty() {
                return (raw, if required { Err(vec![REQUIRED.into()]) } else { Ok(Clean::Ids(Vec::new())) });
            }
            let target = field.target();
            for value in &values {
                let ok = target.map(|t| query::valid_pk(t, value)).unwrap_or(false);
                if !ok {
                    return (raw, Err(vec![format!("“{value}” является неверным значением.")]));
                }
            }
            let mut unique: Vec<String> = Vec::new();
            for value in values {
                if !unique.contains(&value) {
                    unique.push(value);
                }
            }
            (raw, Ok(Clean::Ids(unique)))
        }
        Kind::DateTime => {
            let date = data.text(&format!("{}_0", field.name)).trim().to_string();
            let clock = data.text(&format!("{}_1", field.name)).trim().to_string();
            let raw = Raw::Split(date.clone(), clock.clone());
            (raw, clean_datetime(&date, &clock, required))
        }
        Kind::File { .. } | Kind::Image { .. } => {
            let current = initial.map(|row| query::text_of(row.get(field.column))).unwrap_or_default();
            let raw = Raw::File(current.clone());
            let upload = data.files.iter().position(|f| f.field == field.name && !f.filename.is_empty());
            let clear = data.get(&format!("{}-clear", field.name)).is_some() && !required && !current.is_empty();
            match upload {
                Some(index) => {
                    if clear {
                        return (raw, Err(vec![CLEAR_CONFLICT.into()]));
                    }
                    let upload = &data.files[index];
                    let length = upload.filename.chars().count();
                    if field.max_length > 0 && length > field.max_length {
                        let max = field.max_length as u64;
                        return (
                            raw,
                            Err(vec![format!(
                                "Убедитесь, что это имя файла содержит не более {max} {} (сейчас {length}).",
                                pick(max, ["символ", "символов", "символов", "символов"])
                            )]),
                        );
                    }
                    if upload.data.is_empty() {
                        return (raw, Err(vec!["Отправленный файл пуст.".into()]));
                    }
                    if matches!(field.kind, Kind::Image { .. }) {
                        // Как ImageField: сначала содержимое (Pillow), потом расширение имени.
                        if super::image::detect(&upload.data).is_none() {
                            return (raw, Err(vec![IMAGE_INVALID.into()]));
                        }
                        if let Some(error) = super::image::extension_error(&super::storage::upload_name(&upload.filename)) {
                            return (raw, Err(vec![error]));
                        }
                    }
                    (raw, Ok(Clean::Upload(index)))
                }
                None if clear => (raw, Ok(Clean::Null)),
                None if !current.is_empty() => (raw, Ok(Clean::Keep)),
                None if required => (raw, Err(vec![REQUIRED.into()])),
                None => (raw, Ok(Clean::Null)),
            }
        }
        _ => {
            let original = data.text(field.name);
            let raw = Raw::Text(original.clone());
            let value = original.trim().to_string();
            (raw, clean_scalar(field, &value, raw_id, required))
        }
    }
}

fn clean_scalar(field: &Field, value: &str, raw_id: bool, required: bool) -> Result<Clean, Vec<String>> {
    if value.is_empty() {
        if required {
            return Err(vec![REQUIRED.into()]);
        }
        return Ok(if field.null && !field.is_stringy() || field.is_fk() { Clean::Null } else { Clean::Str(String::new()) });
    }
    if !field.choices.is_empty() {
        if field.choice_label(value).is_none() {
            return Err(vec![format!("Выберите корректный вариант. {value} нет среди допустимых значений.")]);
        }
        return Ok(if field.int_choices { Clean::Int(value.parse().unwrap_or(0)) } else { Clean::Str(value.to_string()) });
    }
    match field.kind {
        Kind::Char | Kind::Text | Kind::Email => {
            let length = value.chars().count();
            if field.max_length > 0 && length > field.max_length {
                return Err(vec![max_length_message(field.max_length, length)]);
            }
            if matches!(field.kind, Kind::Email) && !valid_email(value) {
                return Err(vec!["Введите правильный адрес электронной почты.".into()]);
            }
            Ok(Clean::Str(value.to_string()))
        }
        Kind::Int { small } => match value.parse::<i64>() {
            Ok(n) => {
                let (low, high) = if small { (-32768, 32767) } else { (-2147483648, 2147483647) };
                if n < low {
                    Err(vec![format!("Убедитесь, что это значение больше либо равно {low}.")])
                } else if n > high {
                    Err(vec![format!("Убедитесь, что это значение меньше либо равно {high}.")])
                } else {
                    Ok(Clean::Int(n))
                }
            }
            Err(_) => Err(vec!["Введите целое число.".into()]),
        },
        Kind::BigInt => value.parse::<i64>().map(Clean::Int).map_err(|_| vec!["Введите целое число.".into()]),
        Kind::Decimal { digits, places } => clean_decimal(value, digits, places),
        Kind::Date => parse_date(value).map(Clean::Date).ok_or_else(|| vec!["Введите правильную дату.".into()]),
        Kind::Uuid => parse_uuid(value).map(Clean::Uuid).ok_or_else(|| vec!["Введите правильный UUID.".into()]),
        Kind::Fk { .. } => {
            let valid = field.target().map(|t| query::valid_pk(t, value)).unwrap_or(false);
            let _ = raw_id;
            if valid { Ok(Clean::Str(value.to_string())) } else { Err(vec![INVALID_CHOICE_MODEL.into()]) }
        }
        _ => Ok(Clean::Str(value.to_string())),
    }
}

/// «Убедитесь, что это значение содержит не более 200 символов (сейчас 201).»
pub fn max_length_message(limit: usize, length: usize) -> String {
    format!(
        "Убедитесь, что это значение содержит не более {limit} {} (сейчас {length}).",
        pick(limit as u64, ["символ", "символов", "символов", "символов"])
    )
}

pub fn min_length_message(limit: usize, length: usize) -> String {
    format!(
        "Убедитесь, что это значение содержит не менее {limit} {} (сейчас {length}).",
        pick(limit as u64, ["символ", "символов", "символов", "символов"])
    )
}

/// forms.DecimalField: Decimal(value) без запятой и пробелов, затем DecimalValidator.
pub fn clean_decimal(value: &str, max_digits: u32, places: u32) -> Result<Clean, Vec<String>> {
    if value.contains([',', ' ', '\u{a0}']) {
        return Err(vec!["Введите число.".into()]);
    }
    let number = match num::parse_text(value) {
        num::Parsed::Number(d) => d,
        _ => return Err(vec!["Введите число.".into()]),
    };
    let (digits, decimals) = digit_counts(value);
    let whole = digits.saturating_sub(decimals);
    if digits > max_digits as usize {
        return Err(vec![format!(
            "Убедитесь, что вы ввели не более {max_digits} {}.",
            pick(max_digits as u64, ["цифры", "цифр", "цифр", "цифр"])
        )]);
    }
    if decimals > places as usize {
        return Err(vec![format!(
            "Убедитесь, что вы ввели не более {places} {} после запятой.",
            pick(places as u64, ["цифры", "цифр", "цифр", "цифр"])
        )]);
    }
    let max_whole = (max_digits - places) as usize;
    if whole > max_whole {
        return Err(vec![format!(
            "Убедитесь, что вы ввели не более {max_whole} {} перед запятой.",
            pick(max_whole as u64, ["цифры", "цифр", "цифр", "цифр"])
        )]);
    }
    Ok(Clean::Dec(number))
}

/// Число цифр и знаков после запятой, как Decimal.as_tuple() в DecimalValidator.
fn digit_counts(value: &str) -> (usize, usize) {
    let text = value.trim_start_matches(['+', '-']).replace('_', "");
    let (mantissa, exponent) = match text.split_once(['e', 'E']) {
        Some((m, e)) => (m.to_string(), e.parse::<i64>().unwrap_or(0)),
        None => (text.clone(), 0),
    };
    let (int_part, frac_part) = mantissa.split_once('.').unwrap_or((mantissa.as_str(), ""));
    let all = format!("{int_part}{frac_part}");
    let significant = all.trim_start_matches('0');
    let digit_tuple_len = if significant.is_empty() { 1 } else { significant.len() };
    let exp = exponent - frac_part.len() as i64;
    if exp >= 0 {
        let digits = if significant.is_empty() { 1 } else { digit_tuple_len + exp as usize };
        (digits, 0)
    } else {
        let decimals = (-exp) as usize;
        if decimals > digit_tuple_len { (decimals, decimals) } else { (digit_tuple_len, decimals) }
    }
}

/// Дата: ISO и форматы ввода локали ru.
pub fn parse_date(value: &str) -> Option<NaiveDate> {
    for format in ["%Y-%m-%d", "%d.%m.%Y", "%d.%m.%y"] {
        if let Ok(day) = NaiveDate::parse_from_str(value, format) {
            return Some(day);
        }
    }
    None
}

pub fn parse_clock(value: &str) -> Option<NaiveTime> {
    for format in ["%H:%M:%S", "%H:%M:%S%.f", "%H:%M"] {
        if let Ok(clock) = NaiveTime::parse_from_str(value, format) {
            return Some(clock);
        }
    }
    None
}

/// SplitDateTimeField: дата и время в поясе Ташкента.
fn clean_datetime(date: &str, clock: &str, required: bool) -> Result<Clean, Vec<String>> {
    if date.is_empty() && clock.is_empty() {
        return if required { Err(vec![REQUIRED.into()]) } else { Ok(Clean::Null) };
    }
    let mut errors = Vec::new();
    let day = if date.is_empty() {
        None
    } else {
        match parse_date(date) {
            Some(day) => Some(day),
            None => {
                errors.push("Введите правильную дату.".to_string());
                None
            }
        }
    };
    let at = if clock.is_empty() {
        None
    } else {
        match parse_clock(clock) {
            Some(at) => Some(at),
            None => {
                errors.push("Введите правильное время.".to_string());
                None
            }
        }
    };
    if !errors.is_empty() {
        return Err(errors);
    }
    match (day, at) {
        (Some(day), Some(at)) => match time::ZONE.from_local_datetime(&day.and_time(at)).single() {
            Some(local) => Ok(Clean::Time(local.with_timezone(&chrono::Utc))),
            None => Err(vec!["Введите правильную дату.".into()]),
        },
        _ => Err(vec!["Введите правильную дату.".into()]),
    }
}

/// uuid.UUID(value): шестнадцатеричные цифры с дефисами, скобками или префиксом urn:uuid:.
fn parse_uuid(value: &str) -> Option<Uuid> {
    let hex: String =
        value.trim_start_matches("urn:").trim_start_matches("uuid:").chars().filter(|c| !matches!(c, '{' | '}' | '-')).collect();
    if hex.len() != 32 {
        return None;
    }
    Uuid::parse_str(&hex).ok()
}

/// Упрощённый EmailValidator: одна @, непустые части, точка в домене, без пробелов.
fn valid_email(value: &str) -> bool {
    let Some((user, domain)) = value.rsplit_once('@') else { return false };
    !user.is_empty()
        && !domain.is_empty()
        && !value.contains(char::is_whitespace)
        && domain.contains('.')
        && !domain.starts_with('.')
        && !domain.ends_with('.')
        && !domain.contains("..")
}

/// Валидаторы модели (clean_fields) для значения без ошибок формы.
fn model_checks(field: &Field, value: &Clean) -> Vec<String> {
    let mut errors = Vec::new();
    for check in field.checks {
        match (check, value) {
            (Check::AsciiUsername, Clean::Str(s)) if !s.is_empty() => {
                if !s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '@' | '+' | '-')) {
                    errors.push(
                        "Введите правильное имя пользователя. Это значение может содержать только строчные буквы латиницы a-z без умляутов, прописные буквы A-Z, цифры и символы @/./+/-/_."
                            .to_string(),
                    );
                }
            }
            (Check::MinLength(limit), Clean::Str(s)) if !s.is_empty() => {
                let length = s.chars().count();
                if length < *limit {
                    errors.push(min_length_message(*limit, length));
                }
            }
            (Check::Version, Clean::Str(s)) if !s.is_empty() => {
                let parts: Vec<&str> = s.split('.').collect();
                if parts.len() != 3 || parts.iter().any(|p| p.is_empty() || !p.chars().all(|c| c.is_ascii_digit())) {
                    errors.push("Версия пишется так: 1.2.3".to_string());
                }
            }
            (Check::Mxik, Clean::Str(s)) if !s.is_empty() => {
                if s.chars().count() != 17 || !s.chars().all(|c| c.is_ascii_digit()) {
                    errors.push("ИКПУ состоит из 17 цифр.".to_string());
                }
            }
            (Check::MinZero, Clean::Dec(d)) if d.is_sign_negative() && !d.is_zero() => {
                errors.push("Убедитесь, что это значение больше либо равно 0.".to_string());
            }
            _ => {}
        }
    }
    errors
}

/// field.has_changed: сравнение с начальным значением после приведения.
fn has_changed(field: &Field, initial: &Raw, clean: &Clean) -> bool {
    match (field.kind, initial, clean) {
        (_, _, Clean::Upload(_)) => true,
        (_, Raw::File(current), Clean::Null) => !current.is_empty(),
        (_, _, Clean::Keep) => false,
        (Kind::Bool, Raw::Bool(before), Clean::Bool(after)) => before != after,
        (Kind::M2m { .. }, Raw::Many(before), Clean::Ids(after)) => {
            let mut a = before.clone();
            let mut b = after.clone();
            a.sort();
            a.dedup();
            b.sort();
            b.dedup();
            a != b
        }
        (Kind::DateTime, Raw::Split(day, at), clean) => {
            let before = if day.is_empty() { None } else { Some(format!("{day} {at}")) };
            let after = match clean {
                Clean::Time(moment) => Some(time::local(*moment).naive_local().format("%Y-%m-%d %H:%M:%S").to_string()),
                _ => None,
            };
            before != after
        }
        (Kind::Decimal { .. }, Raw::Text(before), Clean::Dec(after)) => {
            before.parse::<Decimal>().map(|b| b != *after).unwrap_or(true)
        }
        (Kind::Decimal { .. }, Raw::Text(before), Clean::Null) => !before.is_empty(),
        (Kind::Date, Raw::Text(before), Clean::Date(after)) => parse_date(before) != Some(*after),
        (Kind::Uuid, Raw::Text(before), Clean::Uuid(after)) => Uuid::parse_str(before).ok() != Some(*after),
        (_, Raw::Text(before), Clean::Int(after)) => before.parse::<i64>().ok() != Some(*after),
        (_, Raw::Text(before), Clean::Str(after)) => before != after,
        (_, Raw::Text(before), Clean::Null) => !before.is_empty(),
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decimal_validation_matches_django() {
        assert!(matches!(clean_decimal("15000.50", 14, 2), Ok(Clean::Dec(_))));
        assert_eq!(clean_decimal("12,5", 14, 2), Err(vec!["Введите число.".to_string()]));
        assert_eq!(clean_decimal("abc", 14, 2), Err(vec!["Введите число.".to_string()]));
        assert_eq!(
            clean_decimal("1.500", 14, 2),
            Err(vec!["Убедитесь, что вы ввели не более 2 цифр после запятой.".to_string()])
        );
        assert_eq!(
            clean_decimal("1234567890123", 14, 2),
            Err(vec!["Убедитесь, что вы ввели не более 12 цифр перед запятой.".to_string()])
        );
        assert_eq!(clean_decimal("123456789012345", 14, 2), Err(vec!["Убедитесь, что вы ввели не более 14 цифр.".to_string()]));
        assert_eq!(digit_counts("0.05"), (2, 2));
        assert_eq!(digit_counts("100"), (3, 0));
        assert_eq!(digit_counts("1e3"), (4, 0));
        assert_eq!(digit_counts("0"), (1, 0));
    }

    #[test]
    fn length_messages_use_plural_of_the_limit() {
        assert_eq!(max_length_message(14, 20), "Убедитесь, что это значение содержит не более 14 символов (сейчас 20).");
        assert_eq!(max_length_message(1, 2), "Убедитесь, что это значение содержит не более 1 символ (сейчас 2).");
        assert_eq!(min_length_message(5, 3), "Убедитесь, что это значение содержит не менее 5 символов (сейчас 3).");
    }

    #[test]
    fn split_datetime_is_local_time() {
        let Ok(Clean::Time(moment)) = clean_datetime("2026-12-14", "15:49:00", true) else { panic!() };
        assert_eq!(time::isoformat(moment), "2026-12-14T10:49:00+00:00");
        assert_eq!(clean_datetime("14.12.2026", "", true), Err(vec!["Введите правильную дату.".to_string()]));
        assert_eq!(clean_datetime("", "", true), Err(vec![REQUIRED.to_string()]));
        assert_eq!(clean_datetime("", "", false), Ok(Clean::Null));
        assert_eq!(
            clean_datetime("bad", "25:00", false),
            Err(vec!["Введите правильную дату.".to_string(), "Введите правильное время.".to_string()])
        );
    }

    #[test]
    fn uuids_are_parsed_like_django() {
        assert!(parse_uuid("{12345678-1234-5678-1234-567812345678}").is_some());
        assert!(parse_uuid("nope").is_none());
    }
}
