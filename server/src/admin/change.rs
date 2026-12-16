//! Добавление, изменение и просмотр объекта (changeform_view в Django) и история изменений.
//!
//! Общая форма строится по описанию модели; у пользователя и версии кассы свои правила,
//! как UserAdmin (форма добавления с паролями, clean() ролей) и KassaReleaseForm.

use std::collections::HashMap;

use axum::extract::Request;
use axum::http::Method;
use axum::response::Response;
use diesel::prelude::*;
use serde::Serialize;

use super::delete::{changelist_url, missing};
use super::display;
use super::forms::{Clean, Form, FormData, REQUIRED, Raw};
use super::i18n::{self, escape};
use super::log::{self, Sub};
use super::query::{self, Aliases, Row, Sql, q};
use super::registry::{Field, Fieldset, Hooks, Inline, Kind, Model, USERNAME_HELP, capfirst};
use super::{Ctx, Redirects, account, crumb, model_crumbs, permission_denied, read_form, render, storage};
use crate::auth::password;
use crate::error::{AppError, AppResult};
use crate::events;
use crate::web::{self, Web};

/// Подпись поля файла подписи в форме версии кассы (KassaReleaseForm.signature_file).
const SIGNATURE_FILE_LABEL: &str = "Файл подписи (.sig)";

/// Поля-заменители, которых нет в модели: пароли формы добавления, файл подписи, превью.
const PSEUDO: &[&str] = &["password1", "password2", "signature_file", "picture_preview"];

#[derive(Serialize, Default, Clone)]
pub struct Opt {
    value: String,
    label: String,
    selected: bool,
    /// Для Admin.grouped: значение, по которому форма показывает только подходящие (data-group).
    group: String,
}

/// Поле формы для шаблона.
#[derive(Serialize, Default, Clone)]
pub struct Widget {
    name: String,
    label: String,
    /// Заголовки двух списков связи («Доступные …»), если подпись поля для них длинная.
    title: String,
    kind: &'static str,
    value: String,
    value2: String,
    checked: bool,
    options: Vec<Opt>,
    required: bool,
    maxlength: usize,
    step: String,
    help: String,
    help_list: Vec<String>,
    errors: Vec<String>,
    html: String,
    link: Option<String>,
    link_text: String,
    lookup: String,
    url: Option<String>,
    file_name: String,
    clearable: bool,
    accept: String,
    autofocus: bool,
}

#[derive(Serialize)]
struct FieldsetView {
    title: String,
    rows: Vec<Vec<Widget>>,
}

#[derive(Serialize, Clone)]
struct InlineCell {
    html: String,
    widget: Option<Widget>,
}

#[derive(Serialize, Clone)]
struct InlineRowView {
    /// Номер формы в наборе (barcodes-<index>-...).
    index: usize,
    id: String,
    cells: Vec<InlineCell>,
    delete: bool,
    errors: Vec<String>,
    original: String,
}

#[derive(Serialize)]
struct InlineView {
    title: String,
    verbose: String,
    prefix: String,
    columns: Vec<String>,
    rows: Vec<InlineRowView>,
    extra: Vec<InlineRowView>,
    initial: usize,
    readonly: bool,
    empty: InlineRowView,
}

/// Блоки полей страницы: fieldsets, fields или все редактируемые поля модели.
fn layout(model: &Model, add: bool, view_only: bool) -> Vec<(String, Vec<Vec<&'static str>>)> {
    let admin = model.admin();
    let sets: &[Fieldset] = if add && !admin.add_fieldsets.is_empty() { admin.add_fieldsets } else { admin.fieldsets };
    if !sets.is_empty() {
        return sets.iter().map(|set| (set.title.to_string(), set.rows.iter().map(|row| row.to_vec()).collect())).collect();
    }
    let names: Vec<&'static str> = if !admin.fields.is_empty() {
        admin.fields.to_vec()
    } else if model.extra && view_only {
        // Учётные таблицы показываются целиком: всё только для просмотра.
        model.fields.iter().filter(|f| !f.is_m2m()).map(|f| f.name).collect()
    } else {
        let mut names: Vec<&'static str> = model.fields.iter().filter(|f| f.editable).map(|f| f.name).collect();
        for name in admin.readonly_fields {
            if !names.contains(name) {
                names.push(name);
            }
        }
        names
    };
    vec![(String::new(), names.into_iter().map(|name| vec![name]).collect())]
}

fn readonly_names(model: &Model, layout: &[(String, Vec<Vec<&'static str>>)], view_only: bool) -> Vec<&'static str> {
    if view_only {
        return layout.iter().flat_map(|(_, rows)| rows.iter().flatten().copied()).collect();
    }
    let mut names: Vec<&'static str> = model.admin().readonly_fields.to_vec();
    // Поля, которые нельзя редактировать в модели (auto_now_add), видны только для чтения.
    for name in layout.iter().flat_map(|(_, rows)| rows.iter().flatten()) {
        if model.field(name).is_some_and(|f| !f.editable) && !names.contains(name) {
            names.push(name);
        }
    }
    names
}

fn is_user(model: &Model) -> bool {
    model.app == "users" && model.name == "user"
}

fn is_release(model: &Model) -> bool {
    model.app == "releases" && model.name == "kassarelease"
}

/// Сводка хэша пароля (ReadOnlyPasswordHashWidget).
fn password_summary(encoded: &str) -> (String, String) {
    fn mask(text: &str) -> String {
        let shown: String = text.chars().take(6).collect();
        let hidden = text.chars().count().saturating_sub(6);
        format!("{shown}{}", "*".repeat(hidden))
    }
    if !password::is_usable(encoded) {
        return (
            "<p><strong>Пароль не задан.</strong></p><p><a class=\"button\" href=\"../password/\">Задать пароль</a></p>".into(),
            "Разрешить аутентификацию по паролю для этого пользователя, задав его пароль.".into(),
        );
    }
    let parts: Vec<&str> = encoded.splitn(4, '$').collect();
    let summary = match parts.as_slice() {
        [algorithm @ ("pbkdf2_sha256" | "pbkdf2_sha1"), iterations, salt, hash] => format!(
            "<strong>алгоритм</strong>: <bdi>{}</bdi> <strong>итерации</strong>: <bdi>{}</bdi> <strong>соль</strong>: <bdi>{}</bdi> <strong>хэш</strong>: <bdi>{}</bdi>",
            escape(algorithm),
            escape(iterations),
            escape(&mask(salt)),
            escape(&mask(hash))
        ),
        _ => "<strong>Неизвестный формат пароля или алгоритм хеширования.</strong>".to_string(),
    };
    (
        format!("<p>{summary}</p><p><a class=\"button\" href=\"../password/\">Сбросить пароль</a></p>"),
        "Мы не храним сырые пароли, поэтому не существует способа посмотреть пароль пользователя.".into(),
    )
}

/// Данные из базы для показа формы: варианты выбора, подписи связанных объектов, строки inline.
#[derive(Default)]
struct Extras {
    options: HashMap<&'static str, Vec<(String, String)>>,
    grouped: HashMap<&'static str, Vec<(String, String, String)>>,
    fk_labels: HashMap<&'static str, String>,
    inlines: Vec<(Inline, Vec<Row>)>,
}

fn load_extras(
    conn: &mut PgConnection,
    model: &'static Model,
    form: &Form,
    readonly: &[&str],
    pk: Option<&str>,
) -> QueryResult<Extras> {
    let mut extras = Extras::default();
    for field in &form.fields {
        let raw_id = form.raw_id.contains(&field.name);
        match field.kind {
            Kind::Fk { to, .. } if !raw_id => {
                extras.options.insert(field.name, query::choices(conn, to)?);
            }
            Kind::Fk { .. } => {
                let current = form.raw.get(field.name).map(Raw::text).unwrap_or_default();
                if let Some(target) = field.target()
                    && !current.is_empty()
                    && query::valid_pk(target, &current)
                    && let Some(row) = query::load_object(conn, target, &current)?
                {
                    extras.fk_labels.insert(field.name, query::text_of(row.get("__repr")));
                }
            }
            Kind::M2m { to, .. } if !raw_id => match model.admin().grouped.iter().find(|c| c.field == field.name) {
                Some(spec) => {
                    extras.grouped.insert(field.name, query::grouped_choices(conn, to, spec.filter, spec.group, spec.suffix)?);
                }
                None => {
                    extras.options.insert(field.name, query::choices(conn, to)?);
                }
            },
            _ => {}
        }
    }
    let _ = readonly;
    if let Some(pk) = pk {
        for inline in model.admin().inlines {
            let Some(child) = super::registry::model(inline.model) else { continue };
            let Some(fk) = child.field(inline.fk) else { continue };
            let mut aliases = Aliases::default();
            let mut select = format!("SELECT {}, ({}) AS \"__repr\"", query::columns(child, "t"), query::repr_expr(child, "t"));
            for name in inline.fields {
                if let Some(f) = child.field(name)
                    && f.is_fk()
                    && let Some(expr) = query::fk_repr_expr(child, name, "t", &mut aliases)
                {
                    select.push_str(&format!(", {expr} AS {}", q(&format!("{name}__repr"))));
                }
            }
            let mut sql = Sql::new(format!("{select} FROM {} t WHERE t.{} = ", q(child.table), q(fk.column)));
            sql.bind(Some(pk.to_string()), fk.sql_type());
            sql.push(&format!(" ORDER BY {}", query::meta_order(child, "t")));
            extras.inlines.push((*inline, sql.rows(conn)?));
        }
    }
    Ok(extras)
}

/// Поле формы для шаблона по виду поля модели.
fn widget(model: &Model, field: &'static Field, form: &Form, extras: &Extras, public: &dyn Fn(&str) -> String) -> Widget {
    let raw = form.raw.get(field.name).cloned().unwrap_or(Raw::Text(String::new()));
    let mut w = Widget {
        name: field.name.to_string(),
        label: field.label(),
        required: form.required(field),
        maxlength: field.max_length,
        help: field.help.to_string(),
        errors: form.errors.get(field.name).cloned().unwrap_or_default(),
        value: raw.text(),
        ..Widget::default()
    };
    let raw_id = form.raw_id.contains(&field.name);
    if !field.choices.is_empty() {
        w.kind = "select";
        let include_blank = field.blank || matches!(field.initial, super::registry::Initial::Empty);
        if include_blank {
            w.options.push(Opt {
                value: String::new(),
                label: "---------".into(),
                selected: w.value.is_empty(),
                group: String::new(),
            });
        }
        for (value, label) in field.choices {
            w.options.push(Opt {
                value: value.to_string(),
                label: label.to_string(),
                selected: w.value == *value,
                group: String::new(),
            });
        }
        return w;
    }
    match field.kind {
        Kind::Bool => {
            w.kind = "checkbox";
            w.checked = matches!(raw, Raw::Bool(true));
            w.required = false;
        }
        Kind::Text => w.kind = "textarea",
        Kind::Email => w.kind = "email",
        Kind::Int { .. } | Kind::BigInt => w.kind = "number",
        Kind::Decimal { places, .. } => {
            w.kind = "number";
            w.step = if places == 0 { "1".into() } else { format!("0.{}1", "0".repeat(places as usize - 1)) };
        }
        Kind::Date => {
            w.kind = "date";
            if let Some(day) = super::forms::parse_date(&w.value) {
                w.value = day.format("%Y-%m-%d").to_string();
            }
        }
        Kind::DateTime => {
            w.kind = "datetime";
            if let Raw::Split(day, at) = &raw {
                w.value = super::forms::parse_date(day).map(|d| d.format("%Y-%m-%d").to_string()).unwrap_or_else(|| day.clone());
                w.value2 = at.clone();
            }
        }
        Kind::Fk { .. } if raw_id => {
            w.kind = "rawid";
            if let Some(target) = field.target() {
                w.lookup = lookup_url(model, field, target, form);
                if let Some(label) = extras.fk_labels.get(field.name) {
                    w.link = Some(format!("{}{}/change/", target.url(), w.value));
                    w.link_text = label.clone();
                }
            }
        }
        Kind::Fk { .. } => {
            w.kind = "select";
            w.options.push(Opt {
                value: String::new(),
                label: "---------".into(),
                selected: w.value.is_empty(),
                group: String::new(),
            });
            for (value, label) in extras.options.get(field.name).cloned().unwrap_or_default() {
                let selected = w.value == value;
                w.options.push(Opt { value, label, selected, group: String::new() });
            }
        }
        Kind::M2m { .. } if raw_id => {
            w.kind = "rawid_many";
            if let Some(target) = field.target() {
                w.lookup = lookup_url(model, field, target, form);
            }
        }
        Kind::M2m { .. } if let Some(spec) = model.admin().grouped.iter().find(|c| c.field == field.name) => {
            w.kind = "dual";
            w.title = spec.title.to_string();
            let chosen = match &raw {
                Raw::Many(items) => items.clone(),
                _ => Vec::new(),
            };
            for (value, label, group) in extras.grouped.get(field.name).cloned().unwrap_or_default() {
                let selected = chosen.contains(&value);
                w.options.push(Opt { value, label, selected, group });
            }
        }
        Kind::M2m { .. } => {
            w.kind = if model.admin().filter_horizontal.contains(&field.name) { "dual" } else { "select_many" };
            let chosen = match &raw {
                Raw::Many(items) => items.clone(),
                _ => Vec::new(),
            };
            for (value, label) in extras.options.get(field.name).cloned().unwrap_or_default() {
                let selected = chosen.contains(&value);
                w.options.push(Opt { value, label, selected, group: String::new() });
            }
        }
        Kind::File { .. } | Kind::Image { .. } => {
            w.kind = "file";
            w.clearable = field.blank;
            if let Raw::File(name) = &raw
                && !name.is_empty()
            {
                w.file_name = name.clone();
                w.url = Some(public(name));
            }
            if matches!(field.kind, Kind::Image { .. }) {
                w.accept = "image/*".into();
            }
        }
        Kind::Uuid => w.kind = "text",
        _ => w.kind = "text",
    }
    w
}

/// Окно выбора (raw_id) сразу только с подходящими объектами: у магазина склады его компании,
/// у пользователя места вида его роли и его компании, у товара категории его компании.
/// admin.js меняет эти фильтры, когда в форме меняют вид, роль или компанию.
fn lookup_url(model: &Model, field: &Field, target: &Model, form: &Form) -> String {
    let mut url = format!("{}?_to_field=id&_popup=1", target.url());
    let raw = |name: &str| form.raw.get(name).map(Raw::text).unwrap_or_default();
    let kind = match (model.app, model.name, field.name) {
        ("companies", "location", "warehouses") => Some("warehouse".to_string()),
        ("users", "user", "location") => Some(raw("role")).filter(|role| matches!(role.as_str(), "warehouse" | "store")),
        ("catalog", "product", "category") => None,
        _ => return url,
    };
    if let Some(kind) = kind {
        url.push_str(&format!("&kind__exact={kind}"));
    }
    // Номер компании без пробелов вокруг: с ними фильтр неверный, и окно показало бы всё.
    if let Ok(company) = raw("company").trim().parse::<i64>() {
        url.push_str(&format!("&company__id__exact={company}"));
    }
    url
}

/// Поле только для чтения (AdminReadonlyField): связь ссылкой, файл ссылкой, текст с <br>.
fn readonly_widget(model: &Model, name: &str, row: Option<&Row>, public: &dyn Fn(&str) -> String) -> Widget {
    let mut w = Widget { name: name.to_string(), kind: "readonly", ..Widget::default() };
    if name == "picture_preview" {
        w.label = "Превью".into();
        let picture = row.map(|r| query::text_of(r.get("picture"))).unwrap_or_default();
        w.html = if picture.is_empty() {
            "Нет фото".into()
        } else {
            format!(r#"<img src="{}" height="200" alt="">"#, escape(&public(&picture)))
        };
        return w;
    }
    let Some(field) = model.field(name) else {
        w.label = capfirst(name);
        w.html = display::EMPTY.into();
        return w;
    };
    w.label = field.label();
    let Some(row) = row else {
        w.html = display::EMPTY.into();
        return w;
    };
    w.html = match field.kind {
        Kind::Fk { .. } if row.get(field.column).is_some_and(|v| !v.is_null()) => {
            let label = escape(&query::text_of(row.get(&format!("{}__repr", field.name))));
            match field.target().filter(|t| t.is_registered()) {
                Some(target) => {
                    format!(r#"<a href="{}{}/change/">{label}</a>"#, target.url(), escape(&query::text_of(row.get(field.column))))
                }
                None => label,
            }
        }
        Kind::Password => password_summary(&query::text_of(row.get(field.column))).0,
        // Сообщение журнала хранится JSON-ом: на странице записи оно такое же, как в списке.
        _ if model.app == "admin" && model.name == "logentry" && field.name == "change_message" => {
            escape(&log::render(&query::text_of(row.get(field.column))))
        }
        _ => display::readonly_html(field, row, public),
    };
    w.help = field.help.to_string();
    w
}

/// Дополнительные столбцы строки для подписей связей только для чтения.
fn load_row(conn: &mut PgConnection, model: &Model, pk: &str) -> QueryResult<Option<Row>> {
    let mut aliases = Aliases::default();
    let mut select = format!("SELECT {}, ({}) AS \"__repr\"", query::columns(model, "t"), query::repr_expr(model, "t"));
    for field in model.fields {
        if field.is_fk()
            && let Some(expr) = query::fk_repr_expr(model, field.name, "t", &mut aliases)
        {
            select.push_str(&format!(", {expr} AS {}", q(&format!("{}__repr", field.name))));
        }
    }
    let mut sql = Sql::new(format!("{select} FROM {} t WHERE t.{} = ", q(model.table), q(model.pk.column())));
    sql.bind(Some(pk.to_string()), model.pk.sql_type());
    let mut rows = sql.rows(conn)?;
    if rows.is_empty() {
        return Ok(None);
    }
    let mut row = rows.swap_remove(0);
    let raw = query::text_of(row.get("__repr"));
    row.insert("__repr".into(), serde_json::Value::String(query::finish_repr(model, &raw)));
    Ok(Some(row))
}

fn load_m2m(conn: &mut PgConnection, model: &Model, pk: &str) -> QueryResult<HashMap<String, Vec<String>>> {
    let mut out = HashMap::new();
    for field in model.fields {
        if let Kind::M2m { table, own, other, .. } = field.kind {
            out.insert(field.name.to_string(), query::m2m_ids(conn, table, own, other, pk)?);
        }
    }
    Ok(out)
}

pub async fn add(web: &mut Web, ctx: &Ctx, model: &'static Model, request: Request) -> AppResult<Response> {
    // UserAdmin._add_view: добавлять пользователей можно только с правом на изменение, иначе
    // сотрудник с одним add_user заводил бы учётные записи, которые сам не вправе менять.
    if is_user(model) && !ctx.perms.can_change(model) {
        return Err(permission_denied());
    }
    if !ctx.perms.can_add(model) {
        return Err(permission_denied());
    }
    form_view(web, ctx, model, None, request).await
}

pub async fn change(web: &mut Web, ctx: &Ctx, model: &'static Model, pk: &str, request: Request) -> AppResult<Response> {
    if web.method == Method::POST {
        if !ctx.perms.can_change(model) {
            return Err(permission_denied());
        }
    } else if !ctx.perms.can_view(model) && !ctx.perms.can_change(model) {
        return Err(permission_denied());
    }
    if !query::valid_pk(model, pk) {
        return missing(web, model, pk).await;
    }
    let key = pk.to_string();
    let found = web.state.db.run(move |conn| Ok(load_row(conn, model, &key)?)).await?;
    let Some(row) = found else { return missing(web, model, pk).await };
    form_view(web, ctx, model, Some((pk.to_string(), row)), request).await
}

/// Строка inline-формы с присланными значениями.
#[derive(Clone, Debug, Default)]
struct InlineInput {
    id: Option<String>,
    code: String,
    original: String,
    delete: bool,
    errors: Vec<String>,
}

/// Разбор inline штрихкодов (формы barcodes-N-*): существующие, удаляемые и новые строки.
fn bind_inline(data: &FormData, prefix: &str, existing: &[Row]) -> Vec<InlineInput> {
    let total: usize = data.get(&format!("{prefix}-TOTAL_FORMS")).and_then(|v| v.parse().ok()).unwrap_or(0).min(1000);
    let initial: usize = data.get(&format!("{prefix}-INITIAL_FORMS")).and_then(|v| v.parse().ok()).unwrap_or(0).min(total);
    let mut out = Vec::new();
    for i in 0..total {
        let id = data.get(&format!("{prefix}-{i}-id")).filter(|v| !v.is_empty()).map(str::to_string);
        let code = data.text(&format!("{prefix}-{i}-code")).trim().to_string();
        let delete = data.get(&format!("{prefix}-{i}-DELETE")).is_some();
        let mut input = InlineInput { id: id.clone(), code: code.clone(), delete, ..InlineInput::default() };
        if i < initial {
            match existing.iter().find(|row| id.as_deref() == Some(query::text_of(row.get("id")).as_str())) {
                Some(row) => input.original = query::text_of(row.get("code")),
                None => {
                    input.errors.push(super::forms::INVALID_CHOICE_MODEL.into());
                }
            }
        } else {
            input.id = None;
            if code.is_empty() {
                continue;
            }
        }
        if !input.delete {
            if code.is_empty() {
                input.errors.push(REQUIRED.into());
            } else if code.chars().count() > 64 {
                input.errors.push(super::forms::max_length_message(64, code.chars().count()));
            }
        }
        out.push(input);
    }
    out
}

/// Общая страница добавления и изменения.
async fn form_view(
    web: &mut Web,
    ctx: &Ctx,
    model: &'static Model,
    object: Option<(String, Row)>,
    request: Request,
) -> AppResult<Response> {
    let add = object.is_none();
    let view_only = !add && !ctx.perms.can_change(model);
    let layout = layout(model, add, view_only);
    let readonly = readonly_names(model, &layout, view_only);
    let names: Vec<&'static str> = layout.iter().flat_map(|(_, rows)| rows.iter().flatten().copied()).collect();
    let fields: Vec<&'static Field> = names
        .iter()
        .filter(|name| !readonly.contains(name) && !PSEUDO.contains(name))
        .filter_map(|name| model.field(name))
        .filter(|f| f.editable && !matches!(f.kind, Kind::Password))
        .collect();
    let raw_id: Vec<&'static str> = model.admin().raw_id_fields.to_vec();
    let pk = object.as_ref().map(|(pk, _)| pk.clone());
    let row = object.as_ref().map(|(_, row)| row.clone());
    let key = pk.clone();
    let m2m = match &key {
        Some(pk) => {
            let pk = pk.clone();
            web.state.db.run(move |conn| Ok(load_m2m(conn, model, &pk)?)).await?
        }
        None => HashMap::new(),
    };
    let mut form = Form::new(model, fields, raw_id);
    let mut inline_inputs: Vec<InlineInput> = Vec::new();
    let editable_inline = model.admin().inlines.iter().find(|i| !i.readonly).copied();
    let posted = web.method == Method::POST;
    if posted {
        let data = read_form(request).await?;
        web.check_csrf(data.get(web::CSRF_FIELD))?;
        form = form.bind(&data, row.as_ref().map(|r| (r, &m2m)));
        special_clean(&mut form, &data, row.as_ref());
        if row.is_some() && is_release(model) && data.file("signature_file").is_some() {
            // FileField.has_changed: присланный файл подписи всегда «изменён», место по порядку формы.
            let at = form.changed.iter().position(|n| *n == "signature" || *n == "notes" || *n == "is_published");
            match at {
                Some(at) => form.changed.insert(at, "signature_file"),
                None => form.changed.push("signature_file"),
            }
        }
        // Проверки, которым нужна база: связи, ограничения, уникальность, правила пользователя.
        let (initial_row, inline) = (row.clone(), editable_inline);
        let pk_for_check = pk.clone();
        let data_for_check = data.clone();
        let (checked, inputs) = web
            .state
            .db
            .run(move |conn| {
                let mut form = form;
                form.validate_model(conn)?;
                if is_user(model) {
                    user_clean(conn, &mut form, initial_row.as_ref(), pk_for_check.is_none())?;
                }
                company_rules(conn, &mut form, initial_row.as_ref(), pk_for_check.as_deref())?;
                form.validate_constraints(conn, pk_for_check.as_deref())?;
                form.validate_unique(conn, pk_for_check.as_deref())?;
                if is_user(model) && pk_for_check.is_none() {
                    user_add_passwords(&mut form, &data_for_check);
                }
                let mut inputs = Vec::new();
                if let Some(inline) = inline {
                    let existing = match &pk_for_check {
                        Some(pk) => inline_rows(conn, &inline, pk)?,
                        None => Vec::new(),
                    };
                    inputs = bind_inline(&data_for_check, "barcodes", &existing);
                    check_barcodes(conn, &form, &mut inputs, pk_for_check.as_deref())?;
                }
                Ok((form, inputs))
            })
            .await?;
        form = checked;
        inline_inputs = inputs;
        let inline_ok = inline_inputs.iter().all(|i| i.errors.is_empty());
        if form.is_valid() && inline_ok {
            return save(web, ctx, model, pk, row, form, data, inline_inputs, editable_inline).await;
        }
        keep_saved_links(&mut form, &m2m);
    } else {
        form = form.initial(row.as_ref(), &m2m);
    }

    let public_config = web.state.config.clone();
    let public = move |key: &str| public_config.s3.url(key);
    let (load_form, key_for_extras) = (form, pk.clone());
    let readonly_for_extras = readonly.clone();
    let (form, extras) = web
        .state
        .db
        .run(move |conn| {
            let extras = load_extras(conn, model, &load_form, &readonly_for_extras, key_for_extras.as_deref())?;
            Ok((load_form, extras))
        })
        .await?;

    let mut fieldsets = Vec::new();
    for (title, rows) in &layout {
        let mut rows_view = Vec::new();
        for names in rows {
            let mut row_view = Vec::new();
            for name in names {
                if readonly.contains(name) {
                    row_view.push(readonly_widget(model, name, row.as_ref(), &public));
                } else if let Some(field) = form.fields.iter().find(|f| f.name == *name) {
                    let mut w = widget(model, field, &form, &extras, &public);
                    if is_user(model) && field.name == "username" {
                        w.help = USERNAME_HELP.into();
                        w.autofocus = add;
                    }
                    row_view.push(w);
                } else if let Some(w) = pseudo_widget(model, name, &form, row.as_ref()) {
                    row_view.push(w);
                }
            }
            if !row_view.is_empty() {
                rows_view.push(row_view);
            }
        }
        fieldsets.push(FieldsetView { title: title.clone(), rows: rows_view });
    }

    let inlines = inline_views(model, &extras, &inline_inputs, posted, view_only, &public);
    let repr = row.as_ref().map(|r| query::text_of(r.get("__repr"))).unwrap_or_default();
    let title = if add {
        format!("Добавить {}", model.verbose)
    } else if view_only {
        format!("Просмотреть {}", model.verbose)
    } else {
        format!("Изменить {}", model.verbose)
    };
    let mut crumbs = model_crumbs(model, true);
    crumbs.push(crumb(if add { title.clone() } else { i18n::truncate_words(&repr, 18) }, None));
    let can_save = (add && ctx.perms.can_add(model)) || (!add && ctx.perms.can_change(model));
    let error_count = form.error_count() + inline_inputs.iter().filter(|i| !i.errors.is_empty()).count();
    let multipart = form.fields.iter().any(|f| f.is_file()) || names.contains(&"signature_file");
    let filters = web.param("_changelist_filters").unwrap_or_default();
    let page = minijinja::context! {
        add => add,
        view_only => view_only,
        object_repr => repr,
        pk => pk.clone().unwrap_or_default(),
        fieldsets => super::ser(&fieldsets),
        inlines => super::ser(&inlines),
        non_field => form.non_field.clone(),
        errors_note => (error_count > 0).then(|| account::errors_note(error_count)),
        has_errors => error_count > 0,
        multipart => multipart,
        show_save => can_save,
        show_continue => can_save,
        show_add_another => can_save && ctx.perms.can_add(model),
        show_close => !can_save,
        save_on_top => model.admin().save_on_top,
        delete_url => (!add && ctx.perms.can_delete(model)).then(|| format!("{}{}/delete/", model.url(), pk.clone().unwrap_or_default())),
        history_url => (!add).then(|| format!("{}{}/history/", model.url(), pk.clone().unwrap_or_default())),
        changelist_url => changelist_url(web, model),
        intro => (add && is_user(model)).then_some("После того, как вы создадите пользователя, у вас появится больше возможностей по редактированию."),
        changelist_filters => filters,
    };
    Ok(render(web, ctx, "admin/change_form.html", &title, crumbs, Some(model), page).await)
}

/// Поля-заменители: пароли формы добавления пользователя и файл подписи версии кассы.
fn pseudo_widget(model: &Model, name: &str, form: &Form, row: Option<&Row>) -> Option<Widget> {
    let errors = form.errors.get(name).cloned().unwrap_or_default();
    match name {
        "password1" if is_user(model) => Some(Widget {
            name: name.into(),
            label: "Пароль".into(),
            kind: "password_input",
            help_list: account::password_help().into_iter().map(str::to_string).collect(),
            errors,
            ..Widget::default()
        }),
        "password2" if is_user(model) => Some(Widget {
            name: name.into(),
            label: "Подтверждение пароля".into(),
            kind: "password_input",
            help: "Для подтверждения введите, пожалуйста, пароль ещё раз.".into(),
            errors,
            ..Widget::default()
        }),
        "signature_file" if is_release(model) => Some(Widget {
            name: name.into(),
            label: SIGNATURE_FILE_LABEL.into(),
            kind: "file",
            help: "Лежит рядом с файлом после сборки или подписи: «….exe.sig». Можно вместо поля «Подпись».".into(),
            errors,
            ..Widget::default()
        }),
        "password" => row.map(|row| {
            let (html, help) = password_summary(&query::text_of(row.get("password")));
            Widget { name: name.into(), label: "Пароль".into(), kind: "readonly", html, help, ..Widget::default() }
        }),
        _ => None,
    }
}

/// Правила форм Django сверх полей: clean_installer и clean() версии кассы.
fn special_clean(form: &mut Form, data: &FormData, row: Option<&Row>) {
    if !is_release(form.model) {
        return;
    }
    let installer_name = match form.value("installer") {
        Some(Clean::Upload(index)) => data.files.get(*index).map(|f| f.filename.clone()),
        Some(Clean::Keep) => row.map(|r| query::text_of(r.get("installer"))),
        _ => None,
    };
    if let Some(name) = installer_name
        && !name.to_lowercase().ends_with(".exe")
    {
        form.values.remove("installer");
        form.add_error("installer", "Нужен установщик Windows (.exe) из папки dist.");
    }
    // Поле файла подписи: пустой файл не принимается (FileField).
    let mut signature_upload = None;
    if let Some(upload) = data.file("signature_file") {
        if upload.data.is_empty() {
            form.add_error("signature_file", "Отправленный файл пуст.");
        } else {
            signature_upload = Some(upload.data.clone());
        }
    }
    if let Some(bytes) = signature_upload {
        let head = &bytes[..bytes.len().min(64 * 1024)];
        if head.is_ascii() {
            let text = String::from_utf8_lossy(head);
            let stripped = text.trim_matches(|c: char| {
                c.is_ascii_whitespace() || ('\u{b}'..='\u{d}').contains(&c) || ('\u{1c}'..='\u{1f}').contains(&c)
            });
            form.values.insert("signature", Clean::Str(stripped.to_string()));
        } else {
            form.add_error("signature_file", "Это не файл подписи Tauri.");
        }
    }
    let empty = match form.value("signature") {
        Some(Clean::Str(s)) => s.is_empty(),
        _ => true,
    };
    if empty {
        form.add_error("signature_file", "Загрузите файл .sig или вставьте подпись.");
    }
}

/// Значение поля для правил модели: присланное без ошибки или, если поля нет в форме или оно
/// с ошибкой, сохранённое (как поля экземпляра в model.clean() у Django).
fn current_value(form: &Form, initial: Option<&Row>, name: &str) -> Option<String> {
    if form.fields.iter().any(|f| f.name == name) && !form.errors.contains_key(name) {
        return match form.value(name) {
            Some(Clean::Str(s)) if !s.is_empty() => Some(s.clone()),
            _ => None,
        };
    }
    let column = form.model.field(name).map(|f| f.column).unwrap_or(name);
    initial.map(|row| query::text_of(row.get(column))).filter(|s| !s.is_empty())
}

/// Отметка для правил модели: присланная без ошибки или, если флажка нет в форме, сохранённая.
fn current_flag(form: &Form, initial: Option<&Row>, name: &str) -> bool {
    if form.fields.iter().any(|f| f.name == name) && !form.errors.contains_key(name) {
        return matches!(form.value(name), Some(Clean::Bool(true)));
    }
    let column = form.model.field(name).map(|f| f.column).unwrap_or(name);
    initial.and_then(|row| row.get(column)).and_then(serde_json::Value::as_bool).unwrap_or(false)
}

/// Ключ связанного объекта числом: «07» и «7» — один и тот же объект.
fn id_of(value: Option<String>) -> Option<i64> {
    value.and_then(|v| v.trim().parse().ok())
}

/// Поле прислано без ошибки и отличается от сохранённого значения.
fn differs(form: &Form, row: &Row, name: &str) -> bool {
    let Some(field) = form.model.field(name) else { return false };
    if !form.fields.iter().any(|f| f.name == name) || form.errors.contains_key(name) {
        return false;
    }
    let new = current_value(form, None, name);
    let old = Some(query::text_of(row.get(field.column))).filter(|s| !s.is_empty());
    if field.is_fk() { id_of(new) != id_of(old) } else { new != old }
}

/// User.clean() и ограничение user_role_matches_location.
fn user_clean(conn: &mut PgConnection, form: &mut Form, initial: Option<&Row>, add: bool) -> QueryResult<()> {
    let role = current_value(form, initial, "role").unwrap_or_else(|| "company".to_string());
    let location = current_value(form, initial, "location");
    let company = id_of(current_value(form, initial, "company"));
    // Роль или место с ошибкой поля: сначала она. Django сравнивал роль с прежним местом и
    // добавлял к «Выберите корректный вариант» ещё и «Роль не подходит».
    let place_errors = form.errors.contains_key("role") || form.errors.contains_key("location");
    if !place_errors {
        if role == "company" {
            if location.is_some() {
                form.non_field.push("Аккаунт компании не привязывается к складу или магазину.".into());
            }
        } else if let Some(location) = &location {
            let mut sql = Sql::new("SELECT kind || ' ' || company_id AS v FROM companies_location WHERE id = ");
            sql.bind(Some(location.clone()), "bigint");
            let found = sql.strings(conn)?.into_iter().flatten().next().unwrap_or_default();
            let (kind, location_company) = found.split_once(' ').unwrap_or_default();
            // У Django на всё это один текст «Роль не подходит…», даже когда дело в компании.
            if kind != role {
                form.non_field.push("Роль не подходит к выбранному складу или магазину.".into());
            } else if !form.errors.contains_key("company") {
                match company {
                    None => form.non_field.push("Укажите компанию пользователя.".into()),
                    Some(company) if location_company.parse::<i64>().ok() != Some(company) => {
                        form.non_field.push("Склад или магазин другой компании.".into());
                    }
                    Some(_) => {}
                }
            }
        } else {
            form.non_field.push("Выберите склад или магазин.".into());
        }
    }
    // Менеджер меняет остатки в программе своего места, а у аккаунта компании места нет. Роль
    // с ошибкой поля проверяется сначала: с прежней ролью из базы ошибка была бы не про то.
    if !form.errors.contains_key("role") && role == "company" && current_flag(form, initial, "is_manager") {
        form.values.remove("is_manager");
        form.add_error("is_manager", "Менеджер бывает только у склада или магазина.");
    }
    // Django показывал здесь ещё и «Нарушено ограничение "user_role_matches_location"»: те же
    // случаи, что выше, только техническим языком. Ограничение остаётся в базе.
    if add
        && !form.errors.contains_key("username")
        && let Some(Clean::Str(username)) = form.value("username").cloned()
    {
        // UserCreationForm.clean_username: логины, различающиеся только регистром, заняты.
        let mut sql = Sql::new("SELECT count(*) AS n FROM users_user WHERE UPPER(username::text) = UPPER(");
        sql.bind(Some(username), "text");
        sql.push(")");
        if sql.count(conn)? > 0 {
            form.values.remove("username");
            form.add_error("username", "Пользователь с таким именем уже существует.");
        }
    }
    Ok(())
}

/// Правила принадлежности компании, которых не было в формах Django (там окна выбора и
/// сохранение принимали объекты любой компании): место, товар, категория и поставщик.
fn company_rules(conn: &mut PgConnection, form: &mut Form, initial: Option<&Row>, pk: Option<&str>) -> QueryResult<()> {
    match (form.model.app, form.model.name) {
        ("companies", "location") => location_clean(conn, form, initial, pk),
        ("catalog", "product") => product_clean(conn, form, initial, pk),
        ("catalog", "category") => keep_company(conn, form, initial, pk, "категории", |_, _| Some("товары")),
        ("stock", "supplier") => keep_company(conn, form, initial, pk, "поставщика", |_, _| Some("приходы")),
        _ => Ok(()),
    }
}

/// Что уже ссылается на объект: подписи обратных связей из реестра (label), без повторов.
/// label даёт None для связей, которые не мешают (их меняет эта же форма).
fn usage(
    conn: &mut PgConnection,
    model: &Model,
    pk: &str,
    label: impl Fn(&Model, &Field) -> Option<&'static str>,
) -> QueryResult<Vec<String>> {
    let mut out: Vec<String> = Vec::new();
    for (child, field) in super::registry::reverse_relations(model) {
        let Some(text) = label(child, field) else { continue };
        if out.iter().any(|t| t == text) {
            continue;
        }
        let mut sql =
            Sql::new(format!("SELECT count(*) AS n FROM (SELECT 1 FROM {} WHERE {} = ", q(child.table), q(field.column)));
        sql.bind(Some(pk.to_string()), field.sql_type());
        sql.push(" LIMIT 1) x");
        if sql.count(conn)? > 0 {
            out.push(text.to_string());
        }
    }
    Ok(out)
}

/// Компанию объекта, на который уже что-то ссылается, не меняют: связанное осталось бы
/// у прежней компании (остатки, документы, товары в категории).
fn keep_company(
    conn: &mut PgConnection,
    form: &mut Form,
    initial: Option<&Row>,
    pk: Option<&str>,
    whose: &str,
    label: impl Fn(&Model, &Field) -> Option<&'static str>,
) -> QueryResult<()> {
    let (Some(row), Some(pk)) = (initial, pk) else { return Ok(()) };
    if !differs(form, row, "company") {
        return Ok(());
    }
    let used = usage(conn, form.model, pk, label)?;
    if !used.is_empty() {
        form.values.remove("company");
        form.add_error("company", format!("Компанию нельзя изменить: у {whose} есть {}.", i18n::text_list(&used, "и")));
    }
    Ok(())
}

/// Склад или магазин. Вид и компанию места, у которого уже есть пользователи, кассы, остатки
/// или документы, не меняют. Подключённые склады бывают только у магазина и только склады
/// его компании, как в кабинете (places::candidates); иначе касса магазина видела бы
/// остатки чужой компании.
fn location_clean(conn: &mut PgConnection, form: &mut Form, initial: Option<&Row>, pk: Option<&str>) -> QueryResult<()> {
    if let (Some(row), Some(pk)) = (initial, pk) {
        let (kind_changed, company_changed) = (differs(form, row, "kind"), differs(form, row, "company"));
        if kind_changed || company_changed {
            let store = query::text_of(row.get("kind")) == "store";
            let used = usage(conn, form.model, pk, |child, field| match (child.app, child.name, field.name) {
                // Свои склады магазина задаёт эта же форма, они проверяются ниже.
                ("companies", "location_warehouses", "from_location") => None,
                ("companies", "location_warehouses", _) => Some("подключённые магазины"),
                ("companies", "device", _) => Some(if store { "кассы" } else { "компьютеры склада" }),
                ("users", "user", _) => Some("пользователи"),
                ("stock", "stock" | "movement", _) => Some("остатки"),
                _ => Some("документы"),
            })?;
            if !used.is_empty() {
                let (whose, list) = (if store { "магазина" } else { "склада" }, i18n::text_list(&used, "и"));
                if kind_changed {
                    let new = if store { "склад" } else { "магазин" };
                    form.values.remove("kind");
                    form.add_error("kind", format!("Вид нельзя изменить: у {whose} есть {list}. Создайте новый {new}."));
                }
                if company_changed {
                    form.values.remove("company");
                    form.add_error("company", format!("Компанию нельзя изменить: у {whose} есть {list}."));
                }
            }
        }
    }
    let mut ids: Vec<i64> = match form.value("warehouses") {
        Some(Clean::Ids(ids)) => ids.iter().filter_map(|id| id.parse().ok()).collect(),
        _ => return Ok(()),
    };
    ids.sort_unstable();
    ids.dedup();
    if ids.is_empty() {
        return Ok(());
    }
    // Вид после этого сохранения; с ошибкой поля вида остаётся прежний.
    match current_value(form, initial, "kind").as_deref() {
        Some("store") => {}
        Some(_) => {
            form.values.remove("warehouses");
            form.add_error("warehouses", "Склады подключаются только к магазину.");
            return Ok(());
        }
        None => return Ok(()),
    }
    let list = format!("{{{}}}", ids.iter().map(i64::to_string).collect::<Vec<_>>().join(","));
    let mut sql = Sql::new("SELECT count(*) AS n FROM companies_location WHERE id = ANY(");
    sql.bind(Some(list), "bigint[]");
    sql.push(") AND kind = 'warehouse'");
    if let Some(company) = id_of(current_value(form, initial, "company")) {
        sql.push(" AND company_id = ");
        sql.bind(Some(company.to_string()), "bigint");
    }
    if let Some(pk) = pk {
        // Склад, который сейчас становится магазином, в базе ещё склад: к себе не подключается.
        sql.push(" AND id <> ");
        sql.bind(Some(pk.to_string()), "bigint");
    }
    if sql.count(conn)? < ids.len() as i64 {
        form.values.remove("warehouses");
        form.add_error("warehouses", "Магазин подключается только к складам своей компании.");
    }
    Ok(())
}

/// Форма места вернулась с ошибкой. У склада admin.js прячет и очищает подключённые склады,
/// поэтому поле снова показывает сохранённые связи: иначе после возврата вида «Магазин» они
/// молча пропали бы при следующем сохранении.
fn keep_saved_links(form: &mut Form, m2m: &HashMap<String, Vec<String>>) {
    if form.model.app != "companies" || form.model.name != "location" {
        return;
    }
    let kind = form.raw.get("kind").map(Raw::text).unwrap_or_default();
    // Галочки приходят списком: пустой список у склада — их снял скрипт, а не пользователь.
    let posted = match form.raw.get("warehouses") {
        Some(Raw::Many(items)) => items.is_empty(),
        Some(other) => other.text().trim().is_empty(),
        None => true,
    };
    let saved = m2m.get("warehouses").cloned().unwrap_or_default();
    if kind != "store" && posted && !saved.is_empty() {
        form.raw.insert("warehouses", Raw::Many(saved));
    }
}

/// Товар: компанию товара с остатками или документами не меняют (они остались бы у прежней
/// компании), категория — только своей компании.
fn product_clean(conn: &mut PgConnection, form: &mut Form, initial: Option<&Row>, pk: Option<&str>) -> QueryResult<()> {
    keep_company(conn, form, initial, pk, "товара", |child, _| match (child.app, child.name) {
        // Штрихкоды переходят в новую компанию вместе с товаром (save_barcodes).
        ("catalog", "barcode") => None,
        ("stock", "stock" | "movement") => Some("остатки"),
        _ => Some("документы"),
    })?;
    if form.errors.contains_key("category") {
        return Ok(());
    }
    let (Some(category), Some(company)) =
        (id_of(current_value(form, initial, "category")), id_of(current_value(form, initial, "company")))
    else {
        return Ok(());
    };
    let mut sql = Sql::new("SELECT company_id::text AS v FROM catalog_category WHERE id = ");
    sql.bind(Some(category.to_string()), "bigint");
    let owner = id_of(sql.strings(conn)?.into_iter().flatten().next());
    if owner != Some(company) {
        form.values.remove("category");
        form.add_error("category", "Категория другой компании.");
    }
    Ok(())
}

/// Пароли формы добавления пользователя (validate_passwords и validate_password_for_user).
fn user_add_passwords(form: &mut Form, data: &FormData) {
    let username = match (form.errors.contains_key("username"), form.value("username")) {
        (false, Some(Clean::Str(s))) => s.clone(),
        _ => String::new(),
    };
    let (first, second) = (data.text("password1"), data.text("password2"));
    let (first_errors, second_errors) = account::check_passwords(&first, &second, &username);
    for error in first_errors {
        form.add_error("password1", error);
    }
    for error in second_errors {
        form.add_error("password2", error);
    }
}

fn inline_rows(conn: &mut PgConnection, inline: &Inline, pk: &str) -> QueryResult<Vec<Row>> {
    let Some(child) = super::registry::model(inline.model) else { return Ok(Vec::new()) };
    let Some(fk) = child.field(inline.fk) else { return Ok(Vec::new()) };
    let mut sql =
        Sql::new(format!("SELECT {} FROM {} t WHERE t.{} = ", query::columns(child, "t"), q(child.table), q(fk.column)));
    sql.bind(Some(pk.to_string()), fk.sql_type());
    sql.push(&format!(" ORDER BY {}", query::meta_order(child, "t")));
    sql.rows(conn)
}

/// unique_error_message для barcode_unique_code: «Штрихкод с такими значениями полей Company и Штрихкод уже существует.»
fn barcode_unique_message() -> String {
    let Some(barcode) = super::registry::find("catalog", "barcode") else { return String::new() };
    let labels: Vec<String> = ["company", "code"].iter().filter_map(|n| barcode.field(n)).map(|f| f.label()).collect();
    format!("{} с такими значениями полей {} уже существует.", capfirst(barcode.verbose), i18n::text_list(&labels, "и"))
}

/// Уникальность штрихкода в компании (barcode_unique_code) для строк inline.
fn check_barcodes(conn: &mut PgConnection, form: &Form, inputs: &mut [InlineInput], pk: Option<&str>) -> QueryResult<()> {
    let company = match form.value("company") {
        Some(Clean::Str(company)) => company.clone(),
        _ => return Ok(()),
    };
    let message = barcode_unique_message();
    let kept: Vec<String> = inputs.iter().filter(|i| !i.delete && i.errors.is_empty()).map(|i| i.code.clone()).collect();
    for input in inputs.iter_mut() {
        if input.delete || !input.errors.is_empty() {
            continue;
        }
        if kept.iter().filter(|code| **code == input.code).count() > 1 {
            input.errors.push(message.clone());
            continue;
        }
        let mut sql = Sql::new("SELECT count(*) AS n FROM catalog_barcode WHERE company_id = ");
        sql.bind(Some(company.clone()), "bigint");
        sql.push(" AND code = ");
        sql.bind(Some(input.code.clone()), "text");
        if let Some(pk) = pk {
            // Свои штрихкоды этого товара не мешают: их меняет эта же форма.
            sql.push(" AND product_id <> ");
            sql.bind(Some(pk.to_string()), "bigint");
        }
        if sql.count(conn)? > 0 {
            input.errors.push(message.clone());
        }
    }
    Ok(())
}

fn inline_views(
    model: &Model,
    extras: &Extras,
    inputs: &[InlineInput],
    posted: bool,
    view_only: bool,
    public: &dyn Fn(&str) -> String,
) -> Vec<InlineView> {
    let mut out = Vec::new();
    for inline in model.admin().inlines {
        let Some(child) = super::registry::model(inline.model) else { continue };
        let rows = extras.inlines.iter().find(|(i, _)| i.model == inline.model).map(|(_, rows)| rows.clone()).unwrap_or_default();
        let columns: Vec<String> = inline.fields.iter().filter_map(|n| child.field(n)).map(|f| f.label()).collect();
        let readonly = inline.readonly || view_only;
        let code_widget = |value: &str, name: String, errors: Vec<String>| Widget {
            name,
            label: "Штрихкод".into(),
            kind: "text",
            value: value.to_string(),
            maxlength: 64,
            errors,
            ..Widget::default()
        };
        let mut row_views = Vec::new();
        let mut extra_views = Vec::new();
        if readonly {
            for row in &rows {
                let cells = inline
                    .fields
                    .iter()
                    .filter_map(|n| child.field(n))
                    .map(|f| InlineCell { html: display::html(f, row, public), widget: None })
                    .collect();
                row_views.push(InlineRowView {
                    index: row_views.len(),
                    id: query::text_of(row.get("id")),
                    cells,
                    delete: false,
                    errors: Vec::new(),
                    original: query::text_of(row.get("__repr")),
                });
            }
        } else {
            for (i, row) in rows.iter().enumerate() {
                let id = query::text_of(row.get("id"));
                let input = if posted { inputs.iter().find(|x| x.id.as_deref() == Some(id.as_str())) } else { None };
                let value = input.map(|x| x.code.clone()).unwrap_or_else(|| query::text_of(row.get("code")));
                let errors = input.map(|x| x.errors.clone()).unwrap_or_default();
                row_views.push(InlineRowView {
                    index: i,
                    id: id.clone(),
                    cells: vec![InlineCell {
                        html: String::new(),
                        widget: Some(code_widget(&value, format!("barcodes-{i}-code"), Vec::new())),
                    }],
                    delete: input.is_some_and(|x| x.delete),
                    errors,
                    original: query::text_of(row.get("code")),
                });
            }
            let new_inputs: Vec<&InlineInput> =
                if posted { inputs.iter().filter(|x| x.id.is_none()).collect() } else { Vec::new() };
            let count = new_inputs.len().max(inline.extra);
            for j in 0..count {
                let index = rows.len() + j;
                let input = new_inputs.get(j);
                extra_views.push(InlineRowView {
                    index,
                    id: String::new(),
                    cells: vec![InlineCell {
                        html: String::new(),
                        widget: Some(code_widget(
                            input.map(|x| x.code.as_str()).unwrap_or_default(),
                            format!("barcodes-{index}-code"),
                            Vec::new(),
                        )),
                    }],
                    delete: false,
                    errors: input.map(|x| x.errors.clone()).unwrap_or_default(),
                    original: String::new(),
                });
            }
        }
        let empty = InlineRowView {
            index: 0,
            id: String::new(),
            cells: vec![InlineCell {
                html: String::new(),
                widget: Some(code_widget("", "barcodes-__prefix__-code".into(), Vec::new())),
            }],
            delete: false,
            errors: Vec::new(),
            original: String::new(),
        };
        out.push(InlineView {
            title: capfirst(child.plural),
            verbose: child.verbose.to_string(),
            prefix: "barcodes".into(),
            columns,
            initial: row_views.len(),
            rows: row_views,
            extra: extra_views,
            readonly,
            empty,
        });
    }
    out
}

/// Сохранение после проверок: файлы в хранилище, строка, связи, inline, журнал, события.
#[allow(clippy::too_many_arguments)]
async fn save(
    web: &mut Web,
    ctx: &Ctx,
    model: &'static Model,
    pk: Option<String>,
    row: Option<Row>,
    form: Form,
    data: FormData,
    inline_inputs: Vec<InlineInput>,
    inline: Option<Inline>,
) -> AppResult<Response> {
    let add = pk.is_none();
    // Файлы загружаются до записи в базу, как FileField.pre_save в Django.
    let mut file_columns: Vec<(&'static str, Option<String>)> = Vec::new();
    let mut uploaded: Vec<String> = Vec::new();
    let mut replaced: Vec<String> = Vec::new();
    for field in &form.fields {
        let upload_to = match field.kind {
            Kind::File { upload_to } | Kind::Image { upload_to } => upload_to,
            _ => continue,
        };
        let old = row.as_ref().map(|r| query::text_of(r.get(field.column))).unwrap_or_default();
        match form.value(field.name) {
            Some(Clean::Upload(index)) => {
                let Some(upload) = data.files.get(*index) else { continue };
                // Картинка ложится в хранилище с типом своего формата (ImageField ставит
                // content_type = Image.MIME[format]), а не с тем, что прислал браузер.
                let content_type = match field.kind {
                    Kind::Image { .. } => {
                        super::image::detect(&upload.data).map(|f| f.mime()).unwrap_or("application/octet-stream")
                    }
                    _ => upload.content_type.as_str(),
                };
                let key = storage::save_upload(
                    &web.state.config.s3,
                    upload_to,
                    &upload.filename,
                    upload.data.clone(),
                    content_type,
                    field.max_length,
                )
                .await
                .map_err(|e| AppError::Internal(anyhow::anyhow!(e)))?;
                uploaded.push(key.clone());
                file_columns.push((field.column, Some(key)));
                if !old.is_empty() {
                    replaced.push(old);
                }
            }
            Some(Clean::Null) => {
                // Очистка файла: save_form_data пишет пустую строку.
                file_columns.push((field.column, Some(String::new())));
                if !old.is_empty() {
                    replaced.push(old);
                }
            }
            _ => {}
        }
    }
    let user_id = ctx.user.id;
    let password1 = data.text("password1");
    let changed = form.changed.clone();
    let columns = form.columns();
    let m2m: Vec<(&'static Field, Vec<String>)> = form
        .fields
        .iter()
        .filter(|f| f.is_m2m())
        .filter_map(|f| match form.value(f.name) {
            Some(Clean::Ids(ids)) => Some((*f, ids.clone())),
            _ => None,
        })
        .collect();
    let labels: Vec<String> = changed
        .iter()
        .filter_map(|name| match *name {
            "signature_file" => Some(SIGNATURE_FILE_LABEL.to_string()),
            _ => form.fields.iter().find(|f| f.name == *name).map(|f| f.log_label()),
        })
        .collect();
    let key = pk.clone();
    let old_company = row.as_ref().and_then(|r| r.get("company_id")).and_then(|v| v.as_i64());
    let result = web
        .state
        .db
        .tx(move |conn| {
            // Одно время на сохранение: auto_now_add не позже auto_now, как pre_save по порядку полей.
            let now = crate::time::now();
            let mut sets: Vec<(&'static str, Option<String>, &'static str)> = columns;
            for (column, value) in &file_columns {
                sets.push((column, value.clone(), "text"));
            }
            for field in model.fields {
                if field.auto_now {
                    sets.push((field.column, Some(now.to_rfc3339()), "timestamptz"));
                }
            }
            if is_user(model) && add {
                sets.push(("password", Some(password::make(&password1)), "text"));
            }
            let pk = match &key {
                None => insert(conn, model, sets, now)?,
                Some(pk) => {
                    update(conn, model, pk, sets)?;
                    pk.clone()
                }
            };
            for (field, ids) in &m2m {
                set_m2m(conn, field, &pk, ids)?;
            }
            let mut subs: Vec<Sub> = Vec::new();
            if add {
                subs.push(Sub::Added(None));
            } else if !labels.is_empty() {
                subs.push(Sub::Changed { inline: None, fields: labels.clone() });
            }
            if let Some(inline) = inline {
                subs.extend(save_barcodes(conn, &inline, &pk, &inline_inputs)?);
            }
            let repr = query::load_object(conn, model, &pk)?.map(|r| query::text_of(r.get("__repr"))).unwrap_or_default();
            let flag = if add { log::ADDITION } else { log::CHANGE };
            log::write(conn, user_id, model, &pk, &repr, flag, &log::encode(&subs))?;
            after_save(conn, model, &pk, old_company)?;
            Ok((pk, repr))
        })
        .await;
    let (pk, repr) = match result {
        Ok(saved) => saved,
        Err(e) => {
            // Запись не удалась: загруженные файлы не нужны.
            storage::delete_quietly(&web.state.config.s3, uploaded).await;
            return Err(e);
        }
    };
    if !replaced.is_empty() {
        let mut files = Vec::new();
        for old in replaced {
            if is_user(model) {
                files.extend(storage::with_variations(&old));
            } else {
                files.push(old);
            }
        }
        storage::delete_quietly(&web.state.config.s3, files).await;
    }
    respond(web, ctx, model, &pk, &repr, add, &data).await
}

fn insert(
    conn: &mut PgConnection,
    model: &Model,
    sets: Vec<(&'static str, Option<String>, &'static str)>,
    now: crate::time::Moment,
) -> QueryResult<String> {
    let mut sets = sets;
    for field in model.fields {
        if field.is_m2m() || field.column.is_empty() || field.column == model.pk.column() {
            continue;
        }
        if sets.iter().any(|(column, _, _)| *column == field.column) {
            continue;
        }
        sets.push((field.column, super::forms::default_param(field, now), field.sql_type()));
    }
    let mut sql = Sql::new(format!("INSERT INTO {} (", q(model.table)));
    sql.push(&sets.iter().map(|(column, _, _)| q(column)).collect::<Vec<_>>().join(", "));
    sql.push(") VALUES (");
    let placeholders: Vec<String> = sets.iter().map(|(_, value, sql_type)| sql.param(value.clone(), sql_type)).collect();
    sql.push(&placeholders.join(", "));
    sql.push(&format!(") RETURNING {}::text AS v", q(model.pk.column())));
    Ok(sql.strings(conn)?.into_iter().flatten().next().unwrap_or_default())
}

fn update(
    conn: &mut PgConnection,
    model: &Model,
    pk: &str,
    sets: Vec<(&'static str, Option<String>, &'static str)>,
) -> QueryResult<()> {
    if sets.is_empty() {
        return Ok(());
    }
    let mut sql = Sql::new(format!("UPDATE {} SET ", q(model.table)));
    let parts: Vec<String> =
        sets.iter().map(|(column, value, sql_type)| format!("{} = {}", q(column), sql.param(value.clone(), sql_type))).collect();
    sql.push(&parts.join(", "));
    sql.push(&format!(" WHERE {} = ", q(model.pk.column())));
    sql.bind(Some(pk.to_string()), model.pk.sql_type());
    sql.execute(conn)?;
    Ok(())
}

/// Связь многие-ко-многим как set(): удалить лишние, добавить новые.
fn set_m2m(conn: &mut PgConnection, field: &Field, pk: &str, ids: &[String]) -> QueryResult<()> {
    let Kind::M2m { table, own, other, .. } = field.kind else { return Ok(()) };
    let other_type = field.target().map(|t| t.pk.sql_type()).unwrap_or("bigint");
    let current = query::m2m_ids(conn, table, own, other, pk)?;
    let mut remove: Vec<&String> = current.iter().filter(|id| !ids.contains(id)).collect();
    remove.dedup();
    if !remove.is_empty() {
        let list = format!("{{{}}}", remove.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(","));
        let mut sql = Sql::new(format!("DELETE FROM {} WHERE {} = ", q(table), q(own)));
        sql.bind(Some(pk.to_string()), "bigint");
        sql.push(&format!(" AND {} = ANY(", q(other)));
        sql.bind(Some(list), &format!("{other_type}[]"));
        sql.push(")");
        sql.execute(conn)?;
    }
    for id in ids.iter().filter(|id| !current.contains(id)) {
        let mut sql = Sql::new(format!("INSERT INTO {} ({}, {}) VALUES (", q(table), q(own), q(other)));
        sql.bind(Some(pk.to_string()), "bigint");
        sql.push(", ");
        sql.bind(Some(id.clone()), other_type);
        sql.push(")");
        sql.execute(conn)?;
    }
    Ok(())
}

/// Сохраняет строки штрихкодов: удаление, изменение, добавление; части сообщения журнала.
fn save_barcodes(conn: &mut PgConnection, inline: &Inline, pk: &str, inputs: &[InlineInput]) -> QueryResult<Vec<Sub>> {
    let Some(child) = super::registry::model(inline.model) else { return Ok(Vec::new()) };
    let name = child.verbose.to_string();
    let mut company_sql = Sql::new("SELECT company_id::text AS v FROM catalog_product WHERE id = ");
    company_sql.bind(Some(pk.to_string()), "bigint");
    let company = company_sql.strings(conn)?.into_iter().flatten().next().unwrap_or_default();
    // Штрихкоды принадлежат компании товара, даже если компанию товара сменили.
    let mut follow = Sql::new("UPDATE catalog_barcode SET company_id = ");
    follow.bind(Some(company.clone()), "bigint");
    follow.push(" WHERE product_id = ");
    follow.bind(Some(pk.to_string()), "bigint");
    follow.push(" AND company_id <> ");
    follow.bind(Some(company.clone()), "bigint");
    follow.execute(conn)?;
    let (mut added, mut changed, mut deleted) = (Vec::new(), Vec::new(), Vec::new());
    for input in inputs.iter().filter(|i| i.delete) {
        if let Some(id) = &input.id {
            let mut sql = Sql::new("DELETE FROM catalog_barcode WHERE id = ");
            sql.bind(Some(id.clone()), "bigint");
            sql.push(" AND product_id = ");
            sql.bind(Some(pk.to_string()), "bigint");
            sql.execute(conn)?;
            deleted.push(Sub::Deleted(name.clone(), input.original.clone()));
        }
    }
    for input in inputs.iter().filter(|i| !i.delete && i.id.is_some() && i.code != i.original) {
        let mut sql = Sql::new("UPDATE catalog_barcode SET code = ");
        sql.bind(Some(input.code.clone()), "text");
        sql.push(" WHERE id = ");
        sql.bind(input.id.clone(), "bigint");
        sql.execute(conn)?;
        changed.push(Sub::Changed { inline: Some((name.clone(), input.code.clone())), fields: vec!["Штрихкод".into()] });
    }
    for input in inputs.iter().filter(|i| !i.delete && i.id.is_none()) {
        let mut sql = Sql::new("INSERT INTO catalog_barcode (code, company_id, product_id) VALUES (");
        sql.bind(Some(input.code.clone()), "text");
        sql.push(", ");
        sql.bind(Some(company.clone()), "bigint");
        sql.push(", ");
        sql.bind(Some(pk.to_string()), "bigint");
        sql.push(")");
        sql.execute(conn)?;
        added.push(Sub::Added(Some((name.clone(), input.code.clone()))));
    }
    let mut out = added;
    out.extend(changed);
    out.extend(deleted);
    Ok(out)
}

/// Сигналы post_save из Django: события кассам после фиксации. old_company: компания объекта
/// до сохранения.
fn after_save(conn: &mut PgConnection, model: &Model, pk: &str, old_company: Option<i64>) -> QueryResult<()> {
    let Some(row) = query::load_object(conn, model, pk)? else { return Ok(()) };
    match model.hooks {
        Hooks::Catalog => {
            let company = row.get("company_id").and_then(|v| v.as_i64());
            if let Some(company) = company {
                events::notify_catalog(conn, company)?;
            }
            // Товар перешёл в другую компанию: кассы прежней тоже убирают его из каталога
            // (Django слал событие только новой).
            if let Some(old) = old_company.filter(|old| Some(*old) != company) {
                events::notify_catalog(conn, old)?;
            }
        }
        Hooks::Device => {
            if row.get("is_active").and_then(|v| v.as_bool()) == Some(false)
                && let Ok(id) = pk.parse::<i64>()
            {
                events::notify_device_off(conn, id)?;
            }
        }
        Hooks::Place => {
            if let Ok(id) = pk.parse::<i64>()
                && let Some(place) = crate::schema::companies_location::table
                    .find(id)
                    .select(crate::models::Location::as_select())
                    .first(conn)
                    .optional()?
            {
                // Остатки места вместе со списком складов: магазин получает их заново.
                events::notify_stock(conn, &place)?;
            }
        }
        Hooks::Release if row.get("is_published").and_then(|v| v.as_bool()) == Some(true) => {
            events::notify_release(conn)?;
        }
        _ => {}
    }
    Ok(())
}

/// response_add / response_change: сообщение и куда вернуться.
async fn respond(
    web: &mut Web,
    ctx: &Ctx,
    model: &'static Model,
    pk: &str,
    repr: &str,
    add: bool,
    data: &FormData,
) -> AppResult<Response> {
    let name = model.verbose;
    let filters = web.param("_changelist_filters").filter(|f| !f.is_empty());
    let keep = |url: String| match &filters {
        Some(filters) => {
            let mut s = form_urlencoded::Serializer::new(String::new());
            s.append_pair("_changelist_filters", filters);
            format!("{url}?{}", s.finish())
        }
        None => url,
    };
    let change_url = format!("{}{pk}/change/", model.url());
    let back =
        if ctx.perms.can_view(model) || ctx.perms.can_change(model) { changelist_url(web, model) } else { "/admin/".to_string() };
    let can_change = ctx.perms.can_change(model);
    // Как format_html в Django: представление объекта ссылкой на его страницу (после добавления —
    // только если его можно изменить). Текст начинается с «{name} “», дальше представление.
    let link_url = (!add || can_change).then(|| change_url.clone());
    let shown = repr;
    // UserAdmin после добавления всегда открывает объект для продолжения.
    let continue_editing = data.has("_continue") || (add && is_user(model) && !data.has("_addanother"));
    let (message, to) = if add {
        if continue_editing {
            let mut message = format!("{name} \"{shown}\" был успешно добавлен.");
            if can_change {
                message.push_str(" Вы можете снова изменить этот объект ниже.");
            }
            (message, keep(change_url))
        } else if data.has("_addanother") {
            (
                format!("{name} “{shown}“ был успешно добавлен. Вы можете добавить еще один {name} ниже."),
                keep(format!("{}add/", model.url())),
            )
        } else {
            (format!("{name} \"{shown}\" был успешно добавлен."), back)
        }
    } else if data.has("_continue") {
        (format!("{name} “{shown}“ был изменен успешно. Вы можете отредактировать его снова ниже."), keep(change_url))
    } else if data.has("_addanother") {
        (format!("{name} “{shown}“ был изменен. Вы можете добавить еще один {name} ниже."), keep(format!("{}add/", model.url())))
    } else {
        (format!("{name} “{shown}“ был успешно изменен."), back)
    };
    if let Some(url) = link_url {
        let start = name.chars().count() + 2;
        super::remember_link(web, super::MessageLink { text: message.clone(), start, len: repr.chars().count(), url });
    }
    web.message("success", message).await?;
    Ok(web.found(&to))
}

#[derive(Serialize)]
struct HistoryPage {
    number: Option<i64>,
    current: bool,
}

#[derive(Serialize)]
struct HistoryRow {
    when: String,
    user: String,
    message: String,
}

/// /admin/<app>/<model>/<pk>/history/: записи журнала по объекту, старые сверху.
pub async fn history(web: &mut Web, ctx: &Ctx, model: &'static Model, pk: &str) -> AppResult<Response> {
    if !query::valid_pk(model, pk) {
        return missing(web, model, pk).await;
    }
    let key = pk.to_string();
    let page: i64 = web.param("p").and_then(|p| p.parse().ok()).unwrap_or(1);
    let found = web
        .state
        .db
        .run(move |conn| {
            let Some(row) = query::load_object(conn, model, &key)? else { return Ok(None) };
            let content_type = log::content_type_id(conn, model)?;
            let mut count = Sql::new("SELECT count(*) AS n FROM django_admin_log WHERE object_id = ");
            count.bind(Some(key.clone()), "text");
            count.push(" AND content_type_id = ");
            count.bind(content_type.map(|c| c.to_string()), "integer");
            let total = count.count(conn)?;
            let pages = ((total + 99) / 100).max(1);
            let page = page.clamp(1, pages);
            let mut sql = Sql::new(
                "SELECT l.action_time, l.change_message, u.username FROM django_admin_log l \
                 JOIN users_user u ON u.id = l.user_id WHERE l.object_id = ",
            );
            sql.bind(Some(key.clone()), "text");
            sql.push(" AND l.content_type_id = ");
            sql.bind(content_type.map(|c| c.to_string()), "integer");
            sql.push(&format!(" ORDER BY l.action_time, l.id LIMIT 100 OFFSET {}", (page - 1) * 100));
            let rows = sql.rows(conn)?;
            Ok(Some((row, rows, total, page, pages)))
        })
        .await?;
    let Some((row, rows, total, page, pages)) = found else { return missing(web, model, pk).await };
    if !ctx.perms.can_view(model) && !ctx.perms.can_change(model) {
        return Err(permission_denied());
    }
    let repr = query::text_of(row.get("__repr"));
    let entries: Vec<HistoryRow> = rows
        .iter()
        .map(|r| HistoryRow {
            when: i18n::datetime_text(&query::text_of(r.get("action_time"))),
            user: query::text_of(r.get("username")),
            message: log::render(&query::text_of(r.get("change_message"))),
        })
        .collect();
    let title = format!("История изменений: {repr}");
    let mut crumbs = model_crumbs(model, true);
    crumbs.push(crumb(i18n::truncate_words(&repr, 18), Some(format!("{}{pk}/change/", model.url()))));
    crumbs.push(crumb("История", None));
    let page_links: Vec<HistoryPage> = if total > 100 {
        super::changelist::page_range(page, pages)
            .into_iter()
            .map(|n| HistoryPage { number: n, current: n == Some(page) })
            .collect()
    } else {
        Vec::new()
    };
    let ctx_page = minijinja::context! {
        entries => super::ser(&entries),
        count_label => format!("{total} {}", i18n::pick(total as u64, ["запись", "записи", "записей", "записей"])),
        pages => super::ser(&page_links),
        object_repr => repr.clone(),
        change_url => format!("{}{pk}/change/", model.url()),
    };
    Ok(render(web, ctx, "admin/object_history.html", &title, crumbs, Some(model), ctx_page).await)
}
