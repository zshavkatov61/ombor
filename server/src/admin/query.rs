//! Запросы админки к любой таблице из реестра.
//!
//! Админка работает с десятками таблиц одинаково, поэтому SQL собирается из описания
//! моделей (registry.rs): имена таблиц и столбцов только оттуда, а все значения уходят
//! параметрами ($1::тип). Строки читаются как JSON (row_to_json), числа numeric приводятся
//! к тексту, чтобы не терять знаки после запятой.

use std::fmt::Write;

use diesel::pg::{Pg, PgConnection};
use diesel::prelude::*;
use diesel::query_builder::{BoxedSqlQuery, SqlQuery};
use diesel::sql_types::{BigInt, Nullable, Text};
use serde_json::{Map, Value};

use super::registry::{Kind, Model, Repr, content_type_label, find, model};

pub type Row = Map<String, Value>;

/// Текст запроса и его параметры.
#[derive(Default, Clone, Debug)]
pub struct Sql {
    pub text: String,
    binds: Vec<Option<String>>,
}

#[derive(QueryableByName)]
struct JsonRow {
    #[diesel(sql_type = Text)]
    row: String,
}

#[derive(QueryableByName)]
struct Count {
    #[diesel(sql_type = BigInt)]
    n: i64,
}

#[derive(QueryableByName)]
struct Single {
    #[diesel(sql_type = Nullable<Text>)]
    v: Option<String>,
}

impl Sql {
    pub fn new(text: impl Into<String>) -> Sql {
        Sql { text: text.into(), binds: Vec::new() }
    }

    pub fn push(&mut self, text: &str) -> &mut Sql {
        self.text.push_str(text);
        self
    }

    /// Параметр с приведением типа; возвращает заполнитель «$n::тип» для вставки в текст.
    pub fn param(&mut self, value: Option<String>, sql_type: &str) -> String {
        self.binds.push(value);
        format!("${}::{}", self.binds.len(), sql_type)
    }

    pub fn bind(&mut self, value: Option<String>, sql_type: &str) -> &mut Sql {
        let placeholder = self.param(value, sql_type);
        self.text.push_str(&placeholder);
        self
    }

    /// Добавляет условие с параметрами из другого куска.
    pub fn extend(&mut self, other: &Sql) {
        // Номера параметров другого куска сдвигаются на уже занятые.
        let offset = self.binds.len();
        self.text.push_str(&renumber(&other.text, offset));
        self.binds.extend(other.binds.iter().cloned());
    }

    fn query(&self, text: String) -> BoxedSqlQuery<'static, Pg, SqlQuery> {
        let mut query = diesel::sql_query(text).into_boxed::<Pg>();
        for value in &self.binds {
            query = query.bind::<Nullable<Text>, _>(value.clone());
        }
        query
    }

    /// Строки результата как JSON-объекты.
    pub fn rows(&self, conn: &mut PgConnection) -> QueryResult<Vec<Row>> {
        let text = format!("SELECT row_to_json(r)::text AS row FROM ({}) r", self.text);
        let rows: Vec<JsonRow> = self.query(text).load(conn)?;
        Ok(rows.into_iter().filter_map(|r| serde_json::from_str::<Map<String, Value>>(&r.row).ok()).collect())
    }

    /// Запрос вида SELECT count(*) AS n ...
    pub fn count(&self, conn: &mut PgConnection) -> QueryResult<i64> {
        let row: Count = self.query(self.text.clone()).get_result(conn)?;
        Ok(row.n)
    }

    /// Запрос с одним текстовым столбцом v.
    pub fn strings(&self, conn: &mut PgConnection) -> QueryResult<Vec<Option<String>>> {
        let rows: Vec<Single> = self.query(self.text.clone()).load(conn)?;
        Ok(rows.into_iter().map(|r| r.v).collect())
    }

    pub fn execute(&self, conn: &mut PgConnection) -> QueryResult<usize> {
        self.query(self.text.clone()).execute(conn)
    }
}

/// Сдвигает номера заполнителей $n в тексте.
fn renumber(text: &str, offset: usize) -> String {
    if offset == 0 {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'$' && i + 1 < bytes.len() && bytes[i + 1].is_ascii_digit() {
            let mut j = i + 1;
            while j < bytes.len() && bytes[j].is_ascii_digit() {
                j += 1;
            }
            let n: usize = text[i + 1..j].parse().unwrap_or(0);
            let _ = write!(out, "${}", n + offset);
            i = j;
        } else {
            let ch = text[i..].chars().next().unwrap_or(' ');
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

/// "имя" в кавычках: имена берутся только из реестра, кавычки защищают от слов вроде user.
pub fn q(ident: &str) -> String {
    format!("\"{ident}\"")
}

/// Строковый литерал SQL для постоянных текстов из реестра.
pub fn literal(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

/// Счётчик псевдонимов вложенных запросов: у каждого свой, чтобы не перекрывать внешние.
#[derive(Default)]
pub struct Aliases(usize);

impl Aliases {
    pub fn fresh(&mut self) -> String {
        self.0 += 1;
        format!("a{}", self.0)
    }
}

/// Выражение str(obj) для строки таблицы с псевдонимом alias.
pub fn repr_expr(model: &Model, alias: &str) -> String {
    match model.repr {
        Repr::Sql(template) => template.replace("{t}", alias),
        Repr::LogEntry => format!(
            "json_build_object('flag', {alias}.action_flag, 'repr', {alias}.object_repr, 'msg', {alias}.change_message)::text"
        ),
        Repr::ContentType => content_type_case(alias),
        // Названия стандартных прав Django хранит по-английски («Can add product»); показываются
        // они по-русски, по кодовому названию. В базе название не меняется.
        Repr::Permission => format!(
            "(SELECT {} || ' | ' || CASE {alias}.codename WHEN 'add_' || x_ct.model THEN 'Может добавлять' \
             WHEN 'change_' || x_ct.model THEN 'Может изменять' WHEN 'delete_' || x_ct.model THEN 'Может удалять' \
             WHEN 'view_' || x_ct.model THEN 'Может просматривать' ELSE {alias}.name END \
             FROM django_content_type x_ct WHERE x_ct.id = {alias}.content_type_id)",
            content_type_case("x_ct")
        ),
        Repr::Pair(left, right) => {
            // Свои псевдонимы от псевдонима строки: вложенные запросы не перекрывают внешние.
            let side = |name: &str, inner: String| -> String {
                let Some((field, target)) = model.field(name).and_then(|f| f.target().map(|t| (f, t))) else {
                    return "''".into();
                };
                format!(
                    "(SELECT {} FROM {} {inner} WHERE {inner}.{} = {alias}.{})",
                    repr_expr(target, &inner),
                    q(target.table),
                    q(target.pk.column()),
                    q(field.column)
                )
            };
            format!("{} || ' → ' || {}", side(left, format!("{alias}_l")), side(right, format!("{alias}_r")))
        }
    }
}

/// Право, оставшееся от удалённого приложения django-rosetta: в выборе прав его не показываем.
const DEAD_PERMISSIONS: &[&str] = &["can_change_rosetta_messages"];

/// Подпись типа содержимого: CASE по известным моделям, иначе «app | model».
fn content_type_case(alias: &str) -> String {
    let mut sql = format!("CASE {alias}.app_label || '.' || {alias}.model");
    for m in super::registry::MODELS {
        let _ = write!(sql, " WHEN {} THEN {}", literal(&m.key()), literal(&content_type_label(m.app, m.name)));
    }
    let _ = write!(sql, " ELSE {alias}.app_label || ' | ' || {alias}.model END");
    sql
}

/// Окончательный str(obj): для записей журнала текст собирается из флага и сообщения.
pub fn finish_repr(model: &Model, raw: &str) -> String {
    match model.repr {
        Repr::LogEntry => {
            let parsed: Value = serde_json::from_str(raw).unwrap_or(Value::Null);
            let flag = parsed["flag"].as_i64().unwrap_or(0);
            let object = parsed["repr"].as_str().unwrap_or_default();
            let message = parsed["msg"].as_str().unwrap_or_default();
            super::log::entry_str(flag, object, message)
        }
        _ => raw.to_string(),
    }
}

/// Список столбцов модели для SELECT: все поля, кроме связей многие-ко-многим.
pub fn columns(model: &Model, alias: &str) -> String {
    let pk = model.pk.column();
    let mut parts = vec![format!("{alias}.{} AS {}", q(pk), q(pk))];
    for field in model.fields {
        if field.is_m2m() || field.column.is_empty() || field.column == pk {
            continue;
        }
        let cast = if matches!(field.kind, Kind::Decimal { .. }) { "::text" } else { "" };
        parts.push(format!("{alias}.{}{cast} AS {}", q(field.column), q(field.column)));
    }
    parts.join(", ")
}

/// Подзапрос str(obj) для внешнего ключа field строки alias.
pub fn fk_repr_expr(model: &Model, field_name: &str, alias: &str, aliases: &mut Aliases) -> Option<String> {
    let field = model.field(field_name)?;
    let target = field.target()?;
    let inner = aliases.fresh();
    Some(format!(
        "(SELECT {} FROM {} {inner} WHERE {inner}.{} = {alias}.{})",
        repr_expr(target, &inner),
        q(target.table),
        q(target.pk.column()),
        q(field.column)
    ))
}

/// Выражение для пути поиска или сортировки «company__name» от строки alias.
/// Связи многие-к-одному становятся вложенными запросами по внешнему ключу.
pub fn path_expr(model: &Model, alias: &str, path: &str, aliases: &mut Aliases) -> Option<String> {
    let (head, rest) = match path.split_once("__") {
        Some((head, rest)) => (head, Some(rest)),
        None => (path, None),
    };
    if head == "pk" || head == "id" {
        return Some(format!("{alias}.{}", q(model.pk.column())));
    }
    let field = model.field(head)?;
    match rest {
        None => {
            if field.is_m2m() {
                return None;
            }
            Some(format!("{alias}.{}", q(field.column)))
        }
        Some(rest) => {
            let target = field.target()?;
            if field.is_m2m() {
                return None;
            }
            let inner = aliases.fresh();
            let expr = path_expr(target, &inner, rest, aliases)?;
            Some(format!(
                "(SELECT {expr} FROM {} {inner} WHERE {inner}.{} = {alias}.{})",
                q(target.table),
                q(target.pk.column()),
                q(field.column)
            ))
        }
    }
}

/// Обратные связи, по которым ищет админка («barcodes__code» у товара): related_name в Django.
pub fn reverse_path(model: &Model, name: &str) -> Option<(&'static Model, &'static str)> {
    match (model.app, model.name, name) {
        ("catalog", "product", "barcodes") => find("catalog", "barcode").map(|m| (m, "product_id")),
        _ => None,
    }
}

/// Условие icontains для пути поиска: UPPER(expr::text) LIKE UPPER('%term%'), как в Django.
pub fn icontains(model: &Model, alias: &str, path: &str, pattern_param: &str, aliases: &mut Aliases) -> Option<String> {
    if let Some((head, rest)) = path.split_once("__")
        && let Some((child, fk_column)) = reverse_path(model, head)
    {
        let inner = aliases.fresh();
        let expr = path_expr(child, &inner, rest, aliases)?;
        return Some(format!(
            "EXISTS (SELECT 1 FROM {} {inner} WHERE {inner}.{} = {alias}.{} AND UPPER(({expr})::text) LIKE UPPER({pattern_param}))",
            q(child.table),
            q(fk_column),
            q(model.pk.column())
        ));
    }
    let expr = path_expr(model, alias, path, aliases)?;
    Some(format!("UPPER(({expr})::text) LIKE UPPER({pattern_param})"))
}

/// Экранирование для LIKE, как prep_for_like_query в Django.
pub fn like_pattern(term: &str) -> String {
    let escaped = term.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_");
    format!("%{escaped}%")
}

/// ORDER BY для имени поля Meta.ordering («-name»). Внешний ключ сортируется по порядку
/// связанной модели, как в Django.
pub fn order_terms(model: &Model, alias: &str, name: &str, aliases: &mut Aliases, depth: usize) -> Vec<String> {
    let (descending, field_name) = match name.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, name),
    };
    let direction = if descending { "DESC" } else { "ASC" };
    if field_name == "pk" || field_name == "id" {
        return vec![format!("{alias}.{} {direction}", q(model.pk.column()))];
    }
    let Some(field) = model.field(field_name) else { return Vec::new() };
    if field.is_m2m() {
        return Vec::new();
    }
    if let Some(target) = field.target()
        && !target.ordering.is_empty()
        && depth < 3
    {
        let mut out = Vec::new();
        for related in target.ordering {
            let flipped = match (descending, related.strip_prefix('-')) {
                (false, _) => related.to_string(),
                (true, Some(rest)) => rest.to_string(),
                (true, None) => format!("-{related}"),
            };
            let inner = aliases.fresh();
            for term in order_terms(target, &inner, &flipped, aliases, depth + 1) {
                // Выражение сортировки связанной модели оборачивается во вложенный запрос.
                let (expr, dir) = term.rsplit_once(' ').unwrap_or((term.as_str(), "ASC"));
                out.push(format!(
                    "(SELECT {expr} FROM {} {inner} WHERE {inner}.{} = {alias}.{}) {dir}",
                    q(target.table),
                    q(target.pk.column()),
                    q(field.column)
                ));
            }
        }
        return out;
    }
    vec![format!("{alias}.{} {direction}", q(field.column))]
}

/// ORDER BY по Meta.ordering модели (для связанных списков и коллектора удаления).
pub fn meta_order(model: &Model, alias: &str) -> String {
    let mut aliases = Aliases::default();
    let mut terms: Vec<String> =
        model.ordering.iter().flat_map(|name| order_terms(model, alias, name, &mut aliases, 0)).collect();
    terms.push(format!("{alias}.{} ASC", q(model.pk.column())));
    terms.join(", ")
}

/// Варианты для выбора связанного объекта: (pk, str) в порядке модели.
pub fn choices(conn: &mut PgConnection, key: &str) -> QueryResult<Vec<(String, String)>> {
    let Some(target) = model(key) else { return Ok(Vec::new()) };
    let ordering = match &target.admin {
        Some(admin) if !admin.ordering.is_empty() => admin.ordering,
        _ => target.ordering,
    };
    let mut aliases = Aliases::default();
    let mut terms: Vec<String> = ordering.iter().flat_map(|name| order_terms(target, "t", name, &mut aliases, 0)).collect();
    let mut filter = String::new();
    if target.name == "permission" {
        // Meta.ordering у Permission: по приложению, модели и кодовому названию.
        terms = vec![
            "(SELECT x_c.app_label FROM django_content_type x_c WHERE x_c.id = t.content_type_id) ASC".into(),
            "(SELECT x_c.model FROM django_content_type x_c WHERE x_c.id = t.content_type_id) ASC".into(),
            "t.codename ASC".into(),
        ];
        let dead: Vec<String> = DEAD_PERMISSIONS.iter().map(|code| literal(code)).collect();
        filter = format!(" WHERE t.codename NOT IN ({})", dead.join(", "));
    }
    terms.push(format!("t.{} ASC", q(target.pk.column())));
    let sql = Sql::new(format!(
        "SELECT t.{}::text AS pk, ({}) AS label FROM {} t{filter} ORDER BY {}",
        q(target.pk.column()),
        repr_expr(target, "t"),
        q(target.table),
        terms.join(", ")
    ));
    let rows = sql.rows(conn)?;
    Ok(rows
        .into_iter()
        .map(|row| {
            let pk = text_of(row.get("pk"));
            let label = finish_repr(target, &text_of(row.get("label")));
            (pk, label)
        })
        .collect())
}

/// Варианты для Admin.grouped: только строки цели под условием filter, у каждой
/// ещё значение столбца group, по которому форма прячет неподходящие. (pk, str, group).
pub fn grouped_choices(
    conn: &mut PgConnection,
    key: &str,
    filter: &str,
    group: &str,
    suffix: &str,
) -> QueryResult<Vec<(String, String, String)>> {
    let Some(target) = model(key) else { return Ok(Vec::new()) };
    let ordering = match &target.admin {
        Some(admin) if !admin.ordering.is_empty() => admin.ordering,
        _ => target.ordering,
    };
    let mut aliases = Aliases::default();
    let mut terms: Vec<String> = ordering.iter().flat_map(|name| order_terms(target, "t", name, &mut aliases, 0)).collect();
    terms.push(format!("t.{} ASC", q(target.pk.column())));
    // filter и group заданы в реестре (не приходят из запроса), поэтому вставляются как есть.
    let sql = Sql::new(format!(
        "SELECT t.{}::text AS pk, ({}) AS label, t.{}::text AS grp, {} AS suffix FROM {} t WHERE {filter} ORDER BY {}",
        q(target.pk.column()),
        repr_expr(target, "t"),
        q(group),
        if suffix.is_empty() { "''" } else { suffix },
        q(target.table),
        terms.join(", ")
    ));
    let rows = sql.rows(conn)?;
    Ok(rows
        .into_iter()
        .map(|row| {
            let mut label = finish_repr(target, &text_of(row.get("label")));
            let extra = text_of(row.get("suffix"));
            if !extra.is_empty() {
                label = format!("{label} ({extra})");
            }
            (text_of(row.get("pk")), label, text_of(row.get("grp")))
        })
        .collect())
}

/// Строка значения из JSON: числа и строки как есть, null пусто.
pub fn text_of(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(other) => other.to_string(),
    }
}

/// Одна строка модели по ключу со str(obj) в поле __repr.
pub fn load_object(conn: &mut PgConnection, model: &Model, pk: &str) -> QueryResult<Option<Row>> {
    let mut sql = Sql::new(format!(
        "SELECT {}, ({}) AS \"__repr\" FROM {} t WHERE t.{} = ",
        columns(model, "t"),
        repr_expr(model, "t"),
        q(model.table),
        q(model.pk.column())
    ));
    sql.bind(Some(pk.to_string()), model.pk.sql_type());
    let mut rows = sql.rows(conn)?;
    let mut row = if rows.is_empty() { return Ok(None) } else { rows.swap_remove(0) };
    if let Some(Value::String(raw)) = row.get("__repr").cloned() {
        row.insert("__repr".into(), Value::String(finish_repr(model, &raw)));
    }
    Ok(Some(row))
}

/// Ключи связанных объектов многие-ко-многим.
pub fn m2m_ids(conn: &mut PgConnection, table: &str, own: &str, other: &str, pk: &str) -> QueryResult<Vec<String>> {
    let mut sql = Sql::new(format!("SELECT {}::text AS v FROM {} WHERE {} = ", q(other), q(table), q(own)));
    sql.bind(Some(pk.to_string()), "bigint");
    sql.push(&format!(" ORDER BY {}", q("id")));
    Ok(sql.strings(conn)?.into_iter().flatten().collect())
}

/// Проверка, что ключ в виде текста подходит под тип первичного ключа модели.
pub fn valid_pk(model: &Model, pk: &str) -> bool {
    match model.pk.sql_type() {
        "bigint" => pk.parse::<i64>().is_ok(),
        "integer" => pk.parse::<i32>().is_ok(),
        _ => !pk.is_empty() && pk.len() <= 40,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placeholders_are_renumbered() {
        let mut sql = Sql::new("SELECT 1 WHERE a = ");
        sql.bind(Some("x".into()), "text");
        let mut tail = Sql::new(" AND b = ");
        tail.bind(Some("y".into()), "text");
        tail.push(" AND c = $1::text");
        sql.extend(&tail);
        assert_eq!(sql.text, "SELECT 1 WHERE a = $1::text AND b = $2::text AND c = $2::text");
    }

    #[test]
    fn like_escapes_wildcards() {
        assert_eq!(like_pattern("50%_a\\b"), "%50\\%\\_a\\\\b%");
    }

    #[test]
    fn paths_become_subqueries() {
        let token = find("users", "devicetoken").unwrap();
        let mut aliases = Aliases::default();
        let expr = path_expr(token, "t", "device__location__company__name", &mut aliases).unwrap();
        assert!(expr.starts_with("(SELECT (SELECT (SELECT a3.\"name\" FROM \"companies_company\" a3"), "{expr}");
        let user = find("users", "user").unwrap();
        let order = order_terms(user, "t", "-location", &mut Aliases::default(), 0);
        assert_eq!(order.len(), 1);
        assert!(order[0].ends_with(" DESC"), "{order:?}");
    }
}
