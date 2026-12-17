//! Список объектов модели (ChangeList в Django): поиск, фильтры, сортировка колонок,
//! страницы по 100, «показать все» и действия над выбранными (удаление).

use std::collections::BTreeMap;

use axum::extract::Request;
use axum::response::Response;
use chrono::{Datelike, Months, NaiveDate, TimeDelta};
use serde::Serialize;

use super::collector::Collector;
use super::display::{self, EMPTY};
use super::forms::FormData;
use super::i18n::{self, pick};
use super::query::{self, Aliases, Row, Sql, q};
use super::registry::{Action, Filter, Kind, Model, capfirst};
use super::{Ctx, Redirects, crumb, delete, log, model_crumbs, permission_denied, read_form, render};
use crate::error::{AppError, AppResult};
use crate::time;
use crate::web::{self, Web};

pub const PER_PAGE: i64 = 100;
pub const MAX_SHOW_ALL: i64 = 200;
const ACTION_CHECKBOX: &str = "_selected_action";

/// Параметры, которые не являются фильтрами (IGNORED_PARAMS и служебные).
const RESERVED: &[&str] = &["q", "o", "p", "all", "e", "_popup", "_to_field", "_facets", "_changelist_filters"];

#[derive(Debug)]
struct Incorrect;

/// Столбцы с секретами: фильтр из адреса по ним (точное значение, больше-меньше, вхождение)
/// превращает список в оракул, которым значение подбирается посимвольно, а ключ сессии потом
/// годится как cookie. Django закрывал так только пароль (UserAdmin.lookup_allowed, ниже), а
/// ключ сессии кабинета и хэш токена кассы пропускал; здесь они закрыты так же.
const SECRET_FIELDS: &[(&str, &str, &str)] = &[("users", "websession", "session"), ("users", "devicetoken", "token_hash")];

/// lookup_allowed у ModelAdmin: свои поля и id связанного объекта можно всегда, путь через связь
/// к другим полям только из list_filter; у пользователя ничего, что начинается с password.
fn lookup_allowed(model: &Model, key: &str) -> bool {
    if model.app == "users" && model.name == "user" && key.starts_with("password") {
        return false;
    }
    let mut current = model;
    let mut relation_parts: Vec<&str> = Vec::new();
    let mut last = "";
    for (i, part) in key.split("__").enumerate() {
        last = part;
        // get_field находит поле и по имени столбца (company_id).
        let field = current.fields.iter().find(|f| f.name == part || f.column == part);
        if i == 0 && field.is_some_and(|f| SECRET_FIELDS.contains(&(model.app, model.name, f.name))) {
            return false;
        }
        let Some(field) = field else {
            // Ключ первым звеном — своё поле; ключ связанной модели новым звеном не считается.
            if i == 0 && part == current.pk.column() {
                relation_parts.push(part);
            }
            break;
        };
        relation_parts.push(part);
        let Some(target) = field.target() else { break };
        current = target;
    }
    if relation_parts.len() <= 1 {
        return true;
    }
    let path = relation_parts.join("__");
    let with_last = format!("{path}__{last}");
    model.admin().list_filter.iter().any(|filter| {
        let name = match filter {
            Filter::Field(name) => *name,
            Filter::LogEntryUser => "logentry_user",
        };
        name == path || name == with_last
    })
}

/// DisallowedModelAdminLookup: фильтр, который lookup_allowed не пропускает, — 400, как
/// SuspiciousOperation в Django (а не переход на ?e=1).
fn check_lookups(model: &Model, params: &Params) -> AppResult<()> {
    let disallowed = params.map.keys().any(|key| !RESERVED.contains(&key.as_str()) && !lookup_allowed(model, key));
    if disallowed { Err(AppError::BadRequest("Фильтр по этому полю запрещён.".into())) } else { Ok(()) }
}

/// Целое число фильтра: значение или выход за пределы bigint в ту или другую сторону.
enum Int {
    Value(i64),
    Over,
    Under,
}

/// int(value) для целого столбца; слишком большое по модулю число — не ошибка, а выход за
/// диапазон, как IntegerFieldOverflow. Пробелы вокруг int() в Python пропускает.
fn parse_int(raw: &str) -> Result<Int, Incorrect> {
    match raw.trim().parse::<i64>() {
        Ok(value) => Ok(Int::Value(value)),
        Err(e) => match e.kind() {
            std::num::IntErrorKind::PosOverflow => Ok(Int::Over),
            std::num::IntErrorKind::NegOverflow => Ok(Int::Under),
            _ => Err(Incorrect),
        },
    }
}

/// Условие по целому столбцу. Число связывается как bigint: Postgres сравнивает int2 и int4 с
/// int8 без ошибки «out of range», поэтому значение вне диапазона столбца просто ничего не
/// находит (= и >, >=) или находит всё (<, <=), как EmptyResultSet и FullResultSet в Django.
fn int_condition(column: &str, lookup: &str, value: &str, sql: &mut Sql) -> Result<String, Incorrect> {
    let op = match lookup {
        "exact" | "id" => "=",
        "gt" => ">",
        "gte" => ">=",
        "lt" => "<",
        "lte" => "<=",
        "in" => {
            let mut parts = Vec::new();
            for item in value.split(',') {
                // Число вне bigint ни с чем не совпадёт.
                if let Int::Value(v) = parse_int(item)? {
                    parts.push(sql.param(Some(v.to_string()), "bigint"));
                }
            }
            return Ok(if parts.is_empty() { "FALSE".into() } else { format!("{column} IN ({})", parts.join(", ")) });
        }
        _ => return Err(Incorrect),
    };
    Ok(match parse_int(value)? {
        Int::Value(v) => format!("{column} {op} {}", sql.param(Some(v.to_string()), "bigint")),
        Int::Over if op.starts_with('<') => "TRUE".into(),
        Int::Under if op.starts_with('>') => "TRUE".into(),
        _ => "FALSE".into(),
    })
}

/// GET-параметры списка без номера страницы (filter_params в Django).
#[derive(Clone, Default)]
pub struct Params {
    map: BTreeMap<String, Vec<String>>,
}

impl Params {
    pub fn from_query(query: &str) -> Params {
        let mut map: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for (key, value) in form_urlencoded::parse(query.as_bytes()) {
            if key == "p" || key == "e" {
                continue;
            }
            map.entry(key.into_owned()).or_default().push(value.into_owned());
        }
        Params { map }
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.map.get(key).and_then(|v| v.last()).map(String::as_str)
    }

    /// Параметры с новыми значениями и без удалённых (по началу имени).
    pub fn with(&self, new: &[(&str, Option<String>)], remove: &[&str]) -> Params {
        let mut map = self.map.clone();
        for prefix in remove {
            map.retain(|key, _| !key.starts_with(prefix));
        }
        for (key, value) in new {
            match value {
                Some(value) => {
                    map.insert(key.to_string(), vec![value.clone()]);
                }
                None => {
                    map.remove(*key);
                }
            }
        }
        Params { map }
    }

    /// get_query_string: новые значения, удаление по началу имени, сортировка ключей.
    pub fn query_string(&self, new: &[(&str, Option<String>)], remove: &[&str]) -> String {
        let map = self.with(new, remove).map;
        let mut serializer = form_urlencoded::Serializer::new(String::new());
        for (key, values) in &map {
            for value in values {
                serializer.append_pair(key, value);
            }
        }
        format!("?{}", serializer.finish())
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }
}

#[derive(Serialize, Clone)]
struct Choice {
    label: String,
    url: String,
    selected: bool,
    /// Параметры списка при выборе варианта (для счётчиков facets).
    #[serde(skip)]
    params: Option<Params>,
}

#[derive(Serialize)]
struct FilterView {
    title: String,
    choices: Vec<Choice>,
}

enum Spec {
    Bool { field: &'static super::registry::Field },
    Choices { field: &'static super::registry::Field },
    Related { field: &'static super::registry::Field, options: Vec<(String, String)> },
    Date { field: &'static super::registry::Field },
    LogUser { options: Vec<(String, String)> },
}

impl Spec {
    fn params(&self) -> Vec<String> {
        match self {
            Spec::Bool { field } | Spec::Choices { field } => {
                vec![format!("{}__exact", field.name), format!("{}__isnull", field.name)]
            }
            Spec::Related { field, .. } => vec![format!("{}__id__exact", field.name), format!("{}__isnull", field.name)],
            Spec::Date { field } => {
                vec![format!("{}__gte", field.name), format!("{}__lt", field.name), format!("{}__isnull", field.name)]
            }
            Spec::LogUser { .. } => vec!["logentry_user".into()],
        }
    }

    /// has_output у фильтров Django: связь без вариантов и журнал без записей не показываются.
    fn has_output(&self) -> bool {
        match self {
            Spec::Related { field, options } => {
                let empty = usize::from(field.null || field.is_m2m());
                options.len() + empty > 1
            }
            Spec::LogUser { options } => !options.is_empty(),
            _ => true,
        }
    }

    fn title(&self) -> String {
        match self {
            Spec::Bool { field } | Spec::Choices { field } | Spec::Related { field, .. } | Spec::Date { field } => {
                field.verbose.to_string()
            }
            Spec::LogUser { .. } => "Пользователь".into(),
        }
    }
}

/// Значение булева поля из параметра, как BooleanField.to_python.
fn parse_bool(value: &str) -> Option<bool> {
    match value {
        "1" | "True" | "true" | "t" => Some(true),
        "0" | "False" | "false" | "f" => Some(false),
        _ => None,
    }
}

/// Граница даты фильтра: «2026-12-14 00:00:00+05:00» или дата без времени (по Ташкенту).
fn parse_bound(value: &str) -> Option<String> {
    if let Some(moment) = time::parse_aware(value) {
        return Some(moment.to_rfc3339());
    }
    match time::parse_datetime(value)? {
        time::ParsedTime::Naive(naive) => chrono::TimeZone::from_local_datetime(&time::ZONE, &naive)
            .single()
            .map(|d| d.with_timezone(&chrono::Utc).to_rfc3339()),
        time::ParsedTime::Aware(aware) => Some(aware.with_timezone(&chrono::Utc).to_rfc3339()),
    }
}

/// Условие WHERE для параметра поиска по полю (остальные параметры строки запроса).
fn lookup_condition(model: &Model, key: &str, value: &str, sql: &mut Sql) -> Result<(), Incorrect> {
    let (name, lookup) = match key.split_once("__") {
        Some((name, lookup)) => (name, lookup),
        None => (key, "exact"),
    };
    // Поле и по имени (company), и по столбцу (company_id): get_field в Django находит оба.
    let field = if name == "pk" || name == "id" {
        None
    } else {
        Some(model.field(name).or_else(|| model.fields.iter().find(|f| f.column == name)).ok_or(Incorrect)?)
    };
    let (column, sql_type) = match field {
        Some(field) if !field.is_m2m() => (field.column, field.sql_type()),
        Some(_) => return Err(Incorrect),
        None => (model.pk.column(), model.pk.sql_type()),
    };
    let lookup = lookup.strip_prefix("id__").unwrap_or(lookup);
    let column = format!("t.{}", q(column));
    if matches!(sql_type, "bigint" | "integer" | "smallint") && !matches!(lookup, "isnull" | "icontains") {
        let condition = int_condition(&column, lookup, value, sql)?;
        sql.push(" AND ");
        sql.push(&condition);
        return Ok(());
    }
    let typed = |sql: &mut Sql, raw: &str| -> Result<String, Incorrect> {
        let value = match sql_type {
            "boolean" => parse_bool(raw).ok_or(Incorrect)?.to_string(),
            "timestamptz" => parse_bound(raw).ok_or(Incorrect)?,
            "date" => super::forms::parse_date(raw).ok_or(Incorrect)?.to_string(),
            "numeric" => raw.parse::<rust_decimal::Decimal>().map_err(|_| Incorrect)?.to_string(),
            "uuid" => uuid::Uuid::parse_str(raw).map_err(|_| Incorrect)?.to_string(),
            _ => raw.to_string(),
        };
        Ok(sql.param(Some(value), sql_type))
    };
    let condition = match lookup {
        "exact" | "id" => format!("{column} = {}", typed(sql, value)?),
        "isnull" => match value {
            "True" | "true" | "1" => format!("{column} IS NULL"),
            "False" | "false" | "0" => format!("{column} IS NOT NULL"),
            _ => return Err(Incorrect),
        },
        "gte" => format!("{column} >= {}", typed(sql, value)?),
        "gt" => format!("{column} > {}", typed(sql, value)?),
        "lt" => format!("{column} < {}", typed(sql, value)?),
        "lte" => format!("{column} <= {}", typed(sql, value)?),
        "in" => {
            let mut parts = Vec::new();
            for item in value.split(',') {
                parts.push(typed(sql, item)?);
            }
            format!("{column} IN ({})", parts.join(", "))
        }
        "icontains" => {
            let param = sql.param(Some(query::like_pattern(value)), "text");
            format!("UPPER({column}::text) LIKE UPPER({param})")
        }
        _ => return Err(Incorrect),
    };
    sql.push(" AND ");
    sql.push(&condition);
    Ok(())
}

/// Условия фильтров из боковой панели.
fn spec_condition(spec: &Spec, model: &Model, params: &Params, sql: &mut Sql) -> Result<(), Incorrect> {
    match spec {
        Spec::LogUser { .. } => {
            if let Some(value) = params.get("logentry_user") {
                match parse_int(value)? {
                    Int::Value(id) => {
                        sql.push(" AND t.\"user_id\" = ");
                        sql.bind(Some(id.to_string()), "bigint");
                    }
                    // user_id вне bigint ни с чем не совпадёт.
                    _ => {
                        sql.push(" AND FALSE");
                    }
                }
            }
        }
        Spec::Related { field, .. } if field.is_m2m() => {
            let Kind::M2m { table, own, other, .. } = field.kind else { return Ok(()) };
            let pk = format!("t.{}", q(model.pk.column()));
            if let Some(value) = params.get(&format!("{}__id__exact", field.name)) {
                match parse_int(value)? {
                    Int::Value(id) => {
                        let param = sql.param(Some(id.to_string()), "bigint");
                        sql.push(&format!(
                            " AND EXISTS (SELECT 1 FROM {} x WHERE x.{} = {pk} AND x.{} = {param})",
                            q(table),
                            q(own),
                            q(other)
                        ));
                    }
                    // id вне bigint ни с чем не совпадёт.
                    _ => {
                        sql.push(" AND FALSE");
                    }
                }
            }
            if let Some(value) = params.get(&format!("{}__isnull", field.name)) {
                let negate = match value {
                    "True" | "true" | "1" => "NOT ",
                    "False" | "false" | "0" => "",
                    _ => return Err(Incorrect),
                };
                sql.push(&format!(" AND {negate}EXISTS (SELECT 1 FROM {} x WHERE x.{} = {pk})", q(table), q(own)));
            }
        }
        _ => {
            for key in spec.params() {
                if let Some(value) = params.get(&key) {
                    lookup_condition(model, &key, value, sql)?;
                }
            }
        }
    }
    Ok(())
}

/// Ссылки фильтра с отметкой выбранного (choices() у ListFilter).
fn spec_view(spec: &Spec, params: &Params) -> FilterView {
    let mut choices = Vec::new();
    let mut push = |label: String, new: Vec<(&str, Option<String>)>, remove: Vec<&str>, selected: bool| {
        // У «Все» счётчика нет: вариант без своих параметров.
        let counted = !new.is_empty();
        let next = params.with(&new, &remove);
        choices.push(Choice { label, url: params.query_string(&new, &remove), selected, params: counted.then_some(next) });
    };
    match spec {
        Spec::Bool { field } => {
            let exact_key = format!("{}__exact", field.name);
            let null_key = format!("{}__isnull", field.name);
            let exact = params.get(&exact_key).map(str::to_string);
            let null = params.get(&null_key).map(str::to_string);
            push("Все".into(), vec![], vec![exact_key.as_str(), null_key.as_str()], exact.is_none() && null.is_none());
            for (value, label) in [("1", "Да"), ("0", "Нет")] {
                push(
                    label.into(),
                    vec![(exact_key.as_str(), Some(value.into()))],
                    vec![null_key.as_str()],
                    exact.as_deref() == Some(value) && null.is_none(),
                );
            }
            if field.null {
                push(
                    "Неизвестно".into(),
                    vec![(null_key.as_str(), Some("True".into()))],
                    vec![exact_key.as_str()],
                    null.as_deref() == Some("True"),
                );
            }
        }
        Spec::Choices { field } => {
            let exact_key = format!("{}__exact", field.name);
            let null_key = format!("{}__isnull", field.name);
            let exact = params.get(&exact_key).map(str::to_string);
            let null = params.get(&null_key).map(str::to_string);
            push("Все".into(), vec![], vec![exact_key.as_str(), null_key.as_str()], exact.is_none() && null.is_none());
            for (value, label) in field.choices {
                push(
                    label.to_string(),
                    vec![(exact_key.as_str(), Some(value.to_string()))],
                    vec![null_key.as_str()],
                    exact.as_deref() == Some(*value),
                );
            }
            if field.null {
                push(EMPTY.into(), vec![(null_key.as_str(), Some("True".into()))], vec![exact_key.as_str()], null.is_some());
            }
        }
        Spec::Related { field, options } => {
            let exact_key = format!("{}__id__exact", field.name);
            let null_key = format!("{}__isnull", field.name);
            let exact = params.get(&exact_key).map(str::to_string);
            let null = params.get(&null_key).map(str::to_string);
            push("Все".into(), vec![], vec![exact_key.as_str(), null_key.as_str()], exact.is_none() && null.is_none());
            for (pk, label) in options {
                push(
                    label.clone(),
                    vec![(exact_key.as_str(), Some(pk.clone()))],
                    vec![null_key.as_str()],
                    exact.as_deref() == Some(pk),
                );
            }
            if field.null || field.is_m2m() {
                push(EMPTY.into(), vec![(null_key.as_str(), Some("True".into()))], vec![exact_key.as_str()], null.is_some());
            }
        }
        Spec::Date { field } => {
            let prefix = format!("{}__", field.name);
            let gte_key = format!("{}__gte", field.name);
            let lt_key = format!("{}__lt", field.name);
            let null_key = format!("{}__isnull", field.name);
            let current = (
                params.get(&gte_key).map(str::to_string),
                params.get(&lt_key).map(str::to_string),
                params.get(&null_key).map(str::to_string),
            );
            let today = time::local(time::now()).date_naive();
            let tomorrow = today + TimeDelta::days(1);
            let month_start = today.with_day(1).unwrap_or(today);
            let next_month = month_start.checked_add_months(Months::new(1)).unwrap_or(tomorrow);
            let year_start = NaiveDate::from_ymd_opt(today.year(), 1, 1).unwrap_or(today);
            let next_year = NaiveDate::from_ymd_opt(today.year() + 1, 1, 1).unwrap_or(tomorrow);
            let bound = |day: NaiveDate| -> String {
                if matches!(field.kind, Kind::Date) { day.to_string() } else { format!("{} 00:00:00+05:00", day) }
            };
            push(
                "Любая дата".into(),
                vec![],
                vec![prefix.as_str()],
                current.0.is_none() && current.1.is_none() && current.2.is_none(),
            );
            let ranges = [
                ("Сегодня", today, tomorrow),
                ("Последние 7 дней", today - TimeDelta::days(7), tomorrow),
                ("Этот месяц", month_start, next_month),
                ("Этот год", year_start, next_year),
            ];
            for (label, from, to) in ranges {
                let (from, to) = (bound(from), bound(to));
                let selected = current.0.as_deref() == Some(&from) && current.1.as_deref() == Some(&to);
                push(
                    label.into(),
                    vec![(gte_key.as_str(), Some(from)), (lt_key.as_str(), Some(to))],
                    vec![prefix.as_str()],
                    selected,
                );
            }
            if field.null {
                push(
                    "Дата не указана".into(),
                    vec![(null_key.as_str(), Some("True".into()))],
                    vec![prefix.as_str()],
                    current.2.as_deref() == Some("True"),
                );
                push(
                    "Дата указана".into(),
                    vec![(null_key.as_str(), Some("False".into()))],
                    vec![prefix.as_str()],
                    current.2.as_deref() == Some("False"),
                );
            }
        }
        Spec::LogUser { options } => {
            let value = params.get("logentry_user").map(str::to_string);
            push("Все".into(), vec![], vec!["logentry_user"], value.is_none());
            for (id, name) in options {
                push(name.clone(), vec![("logentry_user", Some(id.clone()))], vec![], value.as_deref() == Some(id));
            }
        }
    }
    FilterView { title: spec.title(), choices }
}

/// Фильтры модели с вариантами из базы.
fn specs(conn: &mut diesel::PgConnection, model: &Model) -> diesel::QueryResult<Vec<Spec>> {
    let mut out = Vec::new();
    for filter in model.admin().list_filter {
        match filter {
            Filter::LogEntryUser => {
                // LogEntryUserFilter: пользователи, у которых есть записи, по id.
                let sql = Sql::new(
                    "SELECT DISTINCT ON (l.user_id) l.user_id::text AS id, u.username AS name \
                     FROM django_admin_log l JOIN users_user u ON u.id = l.user_id ORDER BY l.user_id",
                );
                let options =
                    sql.rows(conn)?.into_iter().map(|r| (query::text_of(r.get("id")), query::text_of(r.get("name")))).collect();
                out.push(Spec::LogUser { options });
            }
            Filter::Field(name) => {
                let Some(field) = model.field(name) else { continue };
                let spec = match field.kind {
                    _ if !field.choices.is_empty() => Spec::Choices { field },
                    Kind::Bool => Spec::Bool { field },
                    Kind::Date | Kind::DateTime => Spec::Date { field },
                    Kind::Fk { to, .. } | Kind::M2m { to, .. } => Spec::Related { field, options: query::choices(conn, to)? },
                    _ => continue,
                };
                out.push(spec);
            }
        }
    }
    Ok(out)
}

/// Разбор поиска как smart_split: слова через пробел, кавычки держат фразу вместе.
pub fn search_terms(text: &str) -> Vec<String> {
    let mut terms = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    for ch in text.chars() {
        match quote {
            Some(open) if ch == open => {
                current.push(ch);
                quote = None;
            }
            Some(_) => current.push(ch),
            None if ch == '"' || ch == '\'' => {
                current.push(ch);
                quote = Some(ch);
            }
            None if ch.is_whitespace() => {
                if !current.is_empty() {
                    terms.push(std::mem::take(&mut current));
                }
            }
            None => current.push(ch),
        }
    }
    if !current.is_empty() {
        terms.push(current);
    }
    terms
        .into_iter()
        .map(|term| {
            let first = term.chars().next();
            let last = term.chars().last();
            if term.chars().count() >= 2 && matches!(first, Some('"' | '\'')) && first == last {
                let inner: String = term.chars().skip(1).take(term.chars().count() - 2).collect();
                inner.replace(&format!("\\{}", first.unwrap_or('"')), &first.unwrap_or('"').to_string()).replace("\\\\", "\\")
            } else {
                term
            }
        })
        .collect()
}

/// WHERE списка: фильтры, параметры полей и поиск. Ошибка: неверные параметры (?e=1).
fn where_clause(model: &Model, specs: &[Spec], params: &Params, search: &str) -> Result<Sql, Incorrect> {
    let mut sql = Sql::new(" WHERE TRUE");
    let mut consumed: Vec<String> = Vec::new();
    for spec in specs {
        spec_condition(spec, model, params, &mut sql)?;
        consumed.extend(spec.params());
    }
    for (key, values) in &params.map {
        if RESERVED.contains(&key.as_str()) {
            continue;
        }
        // view() отвечает на такой фильтр 400 раньше; здесь запрет на случай других вызовов.
        if !lookup_allowed(model, key) {
            return Err(Incorrect);
        }
        if consumed.contains(key) {
            continue;
        }
        let value = values.last().cloned().unwrap_or_default();
        lookup_condition(model, key, &value, &mut sql)?;
    }
    let fields = model.admin().search_fields;
    if !fields.is_empty() {
        let mut aliases = Aliases::default();
        for term in search_terms(search) {
            let param = sql.param(Some(query::like_pattern(&term)), "text");
            let ors: Vec<String> =
                fields.iter().filter_map(|path| query::icontains(model, "t", path, &param, &mut aliases)).collect();
            if !ors.is_empty() {
                sql.push(&format!(" AND ({})", ors.join(" OR ")));
            }
        }
    }
    Ok(sql)
}

/// Колонки списка с учётом колонки выбора (action_checkbox первым при действиях).
fn list_display(model: &Model, actions: bool) -> Vec<&'static str> {
    let mut out: Vec<&'static str> = Vec::new();
    if actions {
        out.push("action_checkbox");
    }
    out.extend(model.admin().list_display.iter().copied());
    out
}

/// Сортировка из параметра o (номера колонок через точку) или по умолчанию.
fn ordering(model: &Model, columns: &[&str], o: Option<&str>) -> (Vec<String>, Vec<(usize, bool)>) {
    let mut names: Vec<String> = Vec::new();
    let mut sorted: Vec<(usize, bool)> = Vec::new();
    match o.filter(|o| !o.is_empty()) {
        Some(o) => {
            for part in o.split('.') {
                let (descending, index) = match part.rsplit_once('-') {
                    Some((_, index)) => (true, index),
                    None => (false, part),
                };
                let Ok(index) = index.parse::<usize>() else { continue };
                let Some(name) = columns.get(index) else { continue };
                if model.field(name).is_none() || model.field(name).is_some_and(|f| f.is_m2m()) {
                    continue;
                }
                sorted.push((index, descending));
                names.push(if descending { format!("-{name}") } else { name.to_string() });
            }
        }
        None => {
            names = model.default_ordering().iter().map(|s| s.to_string()).collect();
            for name in model.default_ordering() {
                let (descending, field) = match name.strip_prefix('-') {
                    Some(rest) => (true, rest),
                    None => (false, *name),
                };
                if let Some(index) = columns.iter().position(|c| *c == field) {
                    sorted.push((index, descending));
                }
            }
        }
    }
    // _get_deterministic_ordering: без уникального поля в конце добавляется -pk.
    let total = names.iter().any(|name| {
        let field = name.trim_start_matches('-');
        field == "pk" || field == "id" || model.field(field).is_some_and(|f| f.unique && !f.null && !f.is_fk())
    });
    let unique_set = model.uniques.iter().filter(|u| u.condition.is_none()).any(|u| {
        u.fields.iter().all(|f| {
            names.iter().any(|n| n.trim_start_matches('-') == *f) && model.field(f).is_some_and(|x| !x.null && !x.is_fk())
        })
    });
    if !total && !unique_set {
        names.push("-pk".into());
    }
    (names, sorted)
}

#[derive(Serialize)]
struct Header {
    label: String,
    sortable: bool,
    sorted: bool,
    ascending: bool,
    priority: usize,
    url_primary: String,
    url_remove: String,
    url_toggle: String,
    class: String,
    checkbox: bool,
}

#[derive(Serialize)]
struct Cell {
    html: String,
    link: Option<String>,
    class: String,
    lookup: Option<String>,
}

#[derive(Serialize)]
struct RowView {
    pk: String,
    repr: String,
    cells: Vec<Cell>,
}

#[derive(Serialize)]
struct PageLink {
    number: Option<i64>,
    url: String,
    current: bool,
}

fn headers(model: &Model, columns: &[&str], sorted: &[(usize, bool)], params: &Params) -> Vec<Header> {
    let mut out = Vec::new();
    for (i, name) in columns.iter().enumerate() {
        if *name == "action_checkbox" {
            out.push(Header {
                label: String::new(),
                sortable: false,
                sorted: false,
                ascending: false,
                priority: 0,
                url_primary: String::new(),
                url_remove: String::new(),
                url_toggle: String::new(),
                class: "action-checkbox-column".into(),
                checkbox: true,
            });
            continue;
        }
        let field = model.field(name);
        let label = match field {
            Some(field) => field.label(),
            None => capfirst(model.verbose),
        };
        let sortable = field.is_some_and(|f| !f.is_m2m());
        let position = sorted.iter().position(|(index, _)| *index == i);
        let order_type = position.map(|p| if sorted[p].1 { "desc" } else { "asc" });
        let new_type = match order_type {
            Some("asc") => "desc",
            Some(_) => "asc",
            None => "asc",
        };
        let param = |t: &str, n: usize| if t == "desc" { format!("-{n}") } else { n.to_string() };
        let mut primary = Vec::new();
        let mut remove = Vec::new();
        let mut toggle = Vec::new();
        for (j, descending) in sorted {
            if *j == i {
                let p = param(new_type, *j);
                primary.insert(0, p.clone());
                toggle.push(p);
            } else {
                let p = param(if *descending { "desc" } else { "asc" }, *j);
                primary.push(p.clone());
                toggle.push(p.clone());
                remove.push(p);
            }
        }
        if position.is_none() {
            primary.insert(0, param(new_type, i));
        }
        let mut class = format!("column-{name}");
        if sortable {
            class = format!("sortable {class}");
        }
        if let Some(order) = order_type {
            class.push_str(&format!(" sorted {order}ending"));
        }
        out.push(Header {
            label,
            sortable,
            sorted: position.is_some(),
            ascending: order_type == Some("asc"),
            priority: position.map(|p| p + 1).unwrap_or(0),
            url_primary: params.query_string(&[("o", Some(primary.join(".")))], &[]),
            url_remove: params.query_string(&[("o", Some(remove.join(".")))], &[]),
            url_toggle: params.query_string(&[("o", Some(toggle.join(".")))], &[]),
            class,
            checkbox: false,
        });
    }
    out
}

/// Номера страниц с многоточиями (get_elided_page_range: по 3 с каждой стороны, 2 с краёв).
pub fn page_range(current: i64, pages: i64) -> Vec<Option<i64>> {
    let (each_side, ends) = (3, 2);
    if pages <= (each_side + ends) * 2 {
        return (1..=pages).map(Some).collect();
    }
    let mut out = Vec::new();
    if current > 1 + each_side + ends + 1 {
        out.extend((1..=ends).map(Some));
        out.push(None);
        out.extend((current - each_side..=current).map(Some));
    } else {
        out.extend((1..=current).map(Some));
    }
    if current < pages - each_side - ends - 1 {
        out.extend((current + 1..=current + each_side).map(Some));
        out.push(None);
        out.extend((pages - ends + 1..=pages).map(Some));
    } else {
        out.extend((current + 1..=pages).map(Some));
    }
    out
}

/// Данные списка из базы.
struct Loaded {
    specs: Vec<Spec>,
    filters: Vec<FilterView>,
    rows: Vec<Row>,
    result_count: i64,
    full_count: i64,
}

/// Счётчики вариантов фильтров (show_facets): число объектов при выборе варианта с учётом
/// остальных фильтров и поиска, как get_facet_queryset в Django.
fn add_facet_counts(
    conn: &mut diesel::PgConnection,
    model: &Model,
    specs: &[Spec],
    filters: &mut [FilterView],
    search: &str,
) -> diesel::QueryResult<()> {
    for view in filters.iter_mut() {
        for choice in view.choices.iter_mut() {
            let Some(next) = &choice.params else { continue };
            let Ok(where_sql) = where_clause(model, specs, next, search) else { continue };
            let mut count = Sql::new(format!("SELECT count(*) AS n FROM {} t", q(model.table)));
            count.extend(&where_sql);
            choice.label = format!("{} ({})", choice.label, count.count(conn)?);
        }
    }
    Ok(())
}

pub async fn view(web: &mut Web, ctx: &Ctx, model: &'static Model, request: Request) -> AppResult<Response> {
    if !ctx.perms.can_view(model) && !ctx.perms.can_change(model) {
        return Err(permission_denied());
    }
    let popup = web.param("_popup").is_some();
    let can_delete = ctx.perms.can_delete(model);
    let flag_actions = if ctx.perms.can_change(model) { model.admin().actions } else { &[] };
    let actions = (can_delete || !flag_actions.is_empty()) && !popup;
    let params = Params::from_query(&web.query);
    if web.method == axum::http::Method::POST {
        let data = read_form(request).await?;
        web.check_csrf(data.get(web::CSRF_FIELD))?;
        // Действие выбирает объекты по фильтрам адреса, поэтому запрет тот же, что для списка.
        check_lookups(model, &params)?;
        if actions {
            return action(web, ctx, model, data).await;
        }
        return Ok(web.found(&web.full_path()));
    }
    check_lookups(model, &params)?;
    let error_flag = web.param("e").is_some();
    let search = params.get("q").unwrap_or_default().to_string();
    let show_all = params.get("all").is_some();
    let page: i64 = web.param("p").and_then(|p| p.parse().ok()).unwrap_or(1);
    let columns = list_display(model, actions);
    let (order_names, sorted) = ordering(model, &columns, params.get("o"));

    // show_facets = ALLOW: счётчики у вариантов фильтров по ссылке «Показать счётчики».
    let facets = params.get("_facets").is_some();
    let query_params = params.clone();
    let order = order_names.clone();
    let columns_owned = columns.clone();
    let loaded = web
        .state
        .db
        .run(move |conn| {
            let specs = specs(conn, model)?;
            let Ok(where_sql) = where_clause(model, &specs, &query_params, &search) else {
                return Ok(Err(Incorrect));
            };
            let mut count = Sql::new(format!("SELECT count(*) AS n FROM {} t", q(model.table)));
            count.extend(&where_sql);
            let result_count = count.count(conn)?;
            let full_count = Sql::new(format!("SELECT count(*) AS n FROM {} t", q(model.table))).count(conn)?;
            let can_show_all = result_count <= MAX_SHOW_ALL;
            let multi_page = result_count > PER_PAGE;
            let pages = ((result_count + PER_PAGE - 1) / PER_PAGE).max(1);
            // Номер страницы проверяется, только когда список действительно делится на страницы.
            if multi_page && !(show_all && can_show_all) && (page < 1 || page > pages) {
                return Ok(Err(Incorrect));
            }
            let mut aliases = Aliases::default();
            let mut select = format!("SELECT {}, ({}) AS \"__repr\"", query::columns(model, "t"), query::repr_expr(model, "t"));
            for name in &columns_owned {
                if let Some(field) = model.field(name)
                    && field.is_fk()
                    && let Some(expr) = query::fk_repr_expr(model, name, "t", &mut aliases)
                {
                    select.push_str(&format!(", {expr} AS {}", q(&format!("{name}__repr"))));
                }
            }
            let mut sql = Sql::new(format!("{select} FROM {} t", q(model.table)));
            sql.extend(&where_sql);
            let terms: Vec<String> =
                order.iter().flat_map(|name| query::order_terms(model, "t", name, &mut aliases, 0)).collect();
            if !terms.is_empty() {
                sql.push(&format!(" ORDER BY {}", terms.join(", ")));
            }
            if !(show_all && can_show_all) && multi_page {
                sql.push(&format!(" LIMIT {PER_PAGE} OFFSET {}", (page - 1) * PER_PAGE));
            }
            let mut rows = sql.rows(conn)?;
            for row in &mut rows {
                let raw = query::text_of(row.get("__repr"));
                row.insert("__repr".into(), serde_json::Value::String(query::finish_repr(model, &raw)));
            }
            let mut filters: Vec<FilterView> =
                specs.iter().filter(|spec| spec.has_output()).map(|spec| spec_view(spec, &query_params)).collect();
            if facets {
                add_facet_counts(conn, model, &specs, &mut filters, &search)?;
            }
            Ok(Ok(Loaded { specs, filters, rows, result_count, full_count }))
        })
        .await?;
    let loaded = match loaded {
        Ok(loaded) => loaded,
        Err(Incorrect) if error_flag => {
            let crumbs = vec![crumb("Начало", Some("/admin/".into())), crumb("Ошибка базы данных", None)];
            let page = minijinja::context! {
                status => 500,
                message => "Ваша база данных неправильно настроена. Убедитесь, что соответствующие таблицы были созданы, и что соответствующему пользователю разрешен к ним доступ.",
            };
            return Ok(render(web, ctx, "admin/error.html", "Ошибка базы данных", crumbs, Some(model), page).await);
        }
        Err(Incorrect) => {
            // В окне выбора (raw_id) неверный фильтр не должен превращать окно в обычный список,
            // где щелчок открывает изменение: _popup и _to_field остаются (Django их терял).
            let mut to = format!("{}?e=1", web.path);
            for key in ["_popup", "_to_field"] {
                if let Some(value) = web.param(key) {
                    let value: String = form_urlencoded::byte_serialize(value.as_bytes()).collect();
                    to.push_str(&format!("&{key}={value}"));
                }
            }
            return Ok(web.found(&to));
        }
    };

    let config = web.state.config.clone();
    let public = |key: &str| config.s3.url(key);
    let preserved = if params.is_empty() {
        String::new()
    } else {
        let mut s = form_urlencoded::Serializer::new(String::new());
        s.append_pair("_changelist_filters", params.query_string(&[], &[]).trim_start_matches('?'));
        format!("?{}", s.finish())
    };
    let links: Vec<&str> = {
        let configured = model.admin().list_display_links;
        if configured.is_empty() {
            columns.iter().copied().filter(|c| *c != "action_checkbox").take(1).collect()
        } else {
            configured.to_vec()
        }
    };
    let rows: Vec<RowView> = loaded
        .rows
        .iter()
        .map(|row| {
            let pk = query::text_of(row.get(model.pk.column()));
            let repr = query::text_of(row.get("__repr"));
            let cells = columns
                .iter()
                .filter(|c| **c != "action_checkbox")
                .map(|name| {
                    let (html, class) = match model.field(name) {
                        Some(field) => {
                            let nowrap = if display::nowrap(field) { " nowrap" } else { "" };
                            (display::html(field, row, &public), format!("field-{name}{nowrap}"))
                        }
                        None => (i18n::escape(if repr.is_empty() { EMPTY } else { &repr }), format!("field-{name}")),
                    };
                    let linked = links.contains(name);
                    Cell {
                        html,
                        link: linked
                            .then(|| if popup { "#".to_string() } else { format!("{}{pk}/change/{preserved}", model.url()) }),
                        class,
                        lookup: (linked && popup).then(|| pk.clone()),
                    }
                })
                .collect();
            RowView { pk, repr, cells }
        })
        .collect();
    let filters = loaded.filters;
    let has_active_filters = loaded.specs.iter().any(|spec| spec.params().iter().any(|p| params.get(p).is_some()));
    let clear_filters = {
        let remove: Vec<String> = loaded.specs.iter().flat_map(|s| s.params()).collect();
        let remove: Vec<&str> = remove.iter().map(String::as_str).collect();
        params.query_string(&[], &remove)
    };
    let multi_page = loaded.result_count > PER_PAGE;
    let can_show_all = loaded.result_count <= MAX_SHOW_ALL;
    let paginated = multi_page && !(show_all && can_show_all);
    let pages = ((loaded.result_count + PER_PAGE - 1) / PER_PAGE).max(1);
    let page_links: Vec<PageLink> = if paginated {
        page_range(page, pages)
            .into_iter()
            .map(|n| PageLink {
                number: n,
                url: n.map(|n| params.query_string(&[("p", Some(n.to_string()))], &[])).unwrap_or_default(),
                current: n == Some(page),
            })
            .collect()
    } else {
        Vec::new()
    };
    let show_all_url =
        (can_show_all && !show_all && multi_page).then(|| params.query_string(&[("all", Some(String::new()))], &[]));
    let count = loaded.result_count as u64;
    let can_change = ctx.perms.can_change(model);
    let title = if popup {
        format!("Выберите {}", model.verbose)
    } else if can_change {
        format!("Выберите {} для изменения", model.verbose)
    } else {
        format!("Выберите {} для просмотра", model.verbose)
    };
    let filtered = loaded.result_count != loaded.full_count;
    let page_rows = rows.len() as u64;
    let page_ctx = minijinja::context! {
        model_name => capfirst(model.plural),
        verbose => model.verbose,
        plural => model.plural,
        headers => super::ser(headers(model, &columns, &sorted, &params)),
        rows => super::ser(&rows),
        filters => super::ser(&filters),
        has_filters => !filters.is_empty(),
        facets => facets,
        add_facet_link => params.query_string(&[("_facets", Some("True".into()))], &[]),
        remove_facet_link => params.query_string(&[], &["_facets"]),
        has_active_filters => has_active_filters,
        clear_filters => clear_filters,
        search_fields => !model.admin().search_fields.is_empty(),
        q => params.get("q").unwrap_or_default(),
        // Как search_form.html: всё, кроме самого поиска, остаётся, и сортировка (o) тоже.
        search_hidden => params.map.iter().filter(|(k, _)| k.as_str() != "q").flat_map(|(k, vs)| vs.iter().map(move |v| (k.clone(), v.clone()))).collect::<Vec<_>>(),
        filtered => filtered,
        result_count => loaded.result_count,
        full_count => loaded.full_count,
        results_label => format!("{} {}", loaded.result_count, pick(count, ["результат", "результата", "результатов", "результатов"])),
        count_label => format!("{} {}", loaded.result_count, if loaded.result_count == 1 { model.verbose } else { model.plural }),
        actions => actions && loaded.full_count > 0,
        delete_label => can_delete.then(|| format!("Удалить выбранные {}", model.plural)),
        flag_actions => flag_actions.iter().map(|a| (a.name, a.label)).collect::<Vec<_>>(),
        selection_note => format!("Выбрано 0 объектов из {page_rows} "),
        page_rows => page_rows,
        select_all_label => format!("Выбрать все {} ({})", model.plural, loaded.result_count),
        selection_note_all => if loaded.result_count == 1 { format!("Выбран {}", loaded.result_count) } else { format!("Выбраны все {}", loaded.result_count) },
        across => (loaded.result_count as u64) != page_rows,
        add_url => ctx.perms.can_add(model).then(|| format!("{}add/{preserved}", model.url())),
        add_label => format!("Добавить {}", model.verbose),
        pages => super::ser(&page_links),
        show_all_url => show_all_url,
        popup => popup,
        to_field => params.get("_to_field").map(str::to_string),
        full_path => web.full_path(),
    };
    Ok(render(web, ctx, "admin/change_list.html", &title, model_crumbs(model, false), Some(model), page_ctx).await)
}

/// POST списка: действие над выбранными — удаление с подтверждением или флаг из Admin.actions.
async fn action(web: &mut Web, ctx: &Ctx, model: &'static Model, data: FormData) -> AppResult<Response> {
    let back = web.full_path();
    let mut selected: Vec<String> = data.all(ACTION_CHECKBOX).into_iter().map(str::to_string).collect();
    let select_across = data.get("select_across") == Some("1");
    let first_stage = data.has("index");
    if first_stage && selected.is_empty() {
        web.message("warning", "Чтобы произвести действия над объектами, необходимо их выбрать. Объекты не были изменены.")
            .await?;
        return Ok(web.found(&back));
    }
    if selected.is_empty() {
        return Ok(web.found(&back));
    }
    let index: usize = data.get("index").and_then(|i| i.parse().ok()).unwrap_or(0);
    let chosen = data.all("action").get(index).map(|s| s.to_string()).or_else(|| data.get("action").map(str::to_string));
    let flag = model.admin().actions.iter().find(|a| Some(a.name) == chosen.as_deref()).filter(|_| ctx.perms.can_change(model));
    let delete = chosen.as_deref() == Some("delete_selected") && ctx.perms.can_delete(model);
    if !delete && flag.is_none() {
        web.message("warning", "Действие не выбрано.").await?;
        return Ok(web.found(&back));
    }
    // Как cl.get_queryset(): только объекты под текущими фильтрами и поиском, в порядке списка;
    // без select_across из них берутся отмеченные.
    selected.retain(|pk| query::valid_pk(model, pk));
    let params = Params::from_query(&web.query);
    let search = params.get("q").unwrap_or_default().to_string();
    let chosen_pks = selected.clone();
    let columns = list_display(model, true);
    let (order_names, _) = ordering(model, &columns, params.get("o"));
    selected = web
        .state
        .db
        .run(move |conn| {
            let specs = specs(conn, model)?;
            let Ok(where_sql) = where_clause(model, &specs, &params, &search) else { return Ok(Vec::new()) };
            let mut sql = Sql::new(format!("SELECT t.{}::text AS v FROM {} t", q(model.pk.column()), q(model.table)));
            sql.extend(&where_sql);
            if !select_across {
                let list = format!("{{{}}}", chosen_pks.join(","));
                sql.push(&format!(" AND t.{} = ANY(", q(model.pk.column())));
                sql.bind(Some(list), &format!("{}[]", model.pk.sql_type()));
                sql.push(")");
            }
            let mut aliases = Aliases::default();
            let terms: Vec<String> =
                order_names.iter().flat_map(|name| query::order_terms(model, "t", name, &mut aliases, 0)).collect();
            if !terms.is_empty() {
                sql.push(&format!(" ORDER BY {}", terms.join(", ")));
            }
            Ok(sql.strings(conn)?.into_iter().flatten().collect::<Vec<String>>())
        })
        .await?;
    if let Some(&action) = flag {
        return flag_selected(web, ctx, model, action, selected, back).await;
    }
    let confirmed = data.get("post").is_some();
    let pks = selected.clone();
    let collector = web.state.db.run(move |conn| Ok(Collector::collect(conn, model, &pks)?)).await?;
    delete::selected(web, ctx, model, collector, selected, confirmed, select_across, back).await
}

/// Действие «поставить флаг» (Admin.actions): одним UPDATE строкам, где флаг ещё другой, и запись
/// «Изменено …» в журнал на каждую, как при сохранении формы.
async fn flag_selected(
    web: &mut Web,
    ctx: &Ctx,
    model: &'static Model,
    action: Action,
    selected: Vec<String>,
    back: String,
) -> AppResult<Response> {
    let user_id = ctx.user.id;
    let field = model.field(action.field).ok_or_else(|| AppError::Internal(anyhow::anyhow!("нет поля {}", action.field)))?;
    let changed = web
        .state
        .db
        .tx(move |conn| {
            let pk = q(model.pk.column());
            let mut sql = Sql::new(format!("UPDATE {} t SET {col} = ", q(model.table), col = q(field.column)));
            sql.bind(Some(action.value.to_string()), "boolean");
            sql.push(&format!(" WHERE t.{col} IS DISTINCT FROM ", col = q(field.column)));
            sql.bind(Some(action.value.to_string()), "boolean");
            sql.push(&format!(" AND t.{pk} = ANY("));
            sql.bind(Some(format!("{{{}}}", selected.join(","))), &format!("{}[]", model.pk.sql_type()));
            sql.push(&format!(") RETURNING t.{pk}::text AS v"));
            let ids: Vec<String> = sql.strings(conn)?.into_iter().flatten().collect();
            if ids.is_empty() {
                return Ok(0);
            }
            let mut names = Sql::new(format!(
                "SELECT t.{pk}::text AS id, ({repr})::text AS repr FROM {} t WHERE t.{pk} = ANY(",
                q(model.table),
                repr = query::repr_expr(model, "t")
            ));
            names.bind(Some(format!("{{{}}}", ids.join(","))), &format!("{}[]", model.pk.sql_type()));
            names.push(")");
            let message = log::encode(&[log::Sub::Changed { inline: None, fields: vec![field.log_label()] }]);
            for row in names.rows(conn)? {
                let (id, repr) = (query::text_of(row.get("id")), query::text_of(row.get("repr")));
                log::write(conn, user_id, model, &id, &repr, log::CHANGE, &message)?;
            }
            Ok(ids.len())
        })
        .await?;
    if changed == 0 {
        web.message("warning", &format!("Ничего не изменилось: у выбранных уже стоит «{}».", field.verbose)).await?;
    } else {
        web.message("success", &action.done.replace("{n}", &changed.to_string())).await?;
    }
    Ok(web.found(&back))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_strings_are_sorted_like_django() {
        let params = Params::from_query("q=%D1%87%D0%B0%D0%B9&is_active__exact=1&p=3");
        assert_eq!(params.query_string(&[], &[]), "?is_active__exact=1&q=%D1%87%D0%B0%D0%B9");
        assert_eq!(params.query_string(&[("o", Some("1.-2".into()))], &["is_active"]), "?o=1.-2&q=%D1%87%D0%B0%D0%B9");
    }

    #[test]
    fn search_is_split_like_smart_split() {
        assert_eq!(search_terms("чай  \"зелёный лист\" 12"), ["чай", "зелёный лист", "12"]);
        assert!(search_terms("   ").is_empty());
    }

    #[test]
    fn elided_pages() {
        assert_eq!(page_range(1, 3), [Some(1), Some(2), Some(3)]);
        let many = page_range(10, 30);
        assert_eq!(many.first(), Some(&Some(1)));
        assert!(many.contains(&None));
        assert_eq!(many.last(), Some(&Some(30)));
    }

    #[test]
    fn default_ordering_gets_pk_for_determinism() {
        let location = super::super::registry::find("companies", "location").unwrap();
        let (names, sorted) = ordering(location, &["action_checkbox", "name", "kind", "company", "is_active"], None);
        assert_eq!(names, ["name", "-pk"]);
        assert_eq!(sorted, [(1, false)]);
        let user = super::super::registry::find("users", "user").unwrap();
        let (names, _) = ordering(user, &["username"], None);
        assert_eq!(names, ["username"]);
        let (names, sorted) = ordering(location, &["action_checkbox", "name", "kind"], Some("-2.1"));
        assert_eq!(names, ["-kind", "name", "-pk"]);
        assert_eq!(sorted, [(2, true), (1, false)]);
    }
}
