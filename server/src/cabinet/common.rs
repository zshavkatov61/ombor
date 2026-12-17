//! Общее для страниц кабинета (views/common.py, context.py): доступ по ролям, меню,
//! рендер с контекстом как у context processors Django, страницы ошибок, разбор форм,
//! листание, период, поиск товаров.

use std::collections::BTreeMap;

use axum::body::Bytes;
use axum::http::{HeaderValue, Method, StatusCode, header};
use axum::response::{Html, Response};
use chrono::Datelike;
use diesel::pg::Pg;
use diesel::prelude::*;
use minijinja::Value;
use minijinja::value::Serde;
use serde::Serialize;
use serde_json::json;

use super::pyfmt::{escape, quote_path};
use crate::domain::py;
use crate::domain::reports::{self, Period};
use crate::error::AppError;
use crate::models::{Company, Location, User, role, transfer_status};
use crate::schema::{catalog_barcode, catalog_product, companies_company, companies_location, django_session, stock_transfer};
use crate::web::{self, Message, SessionData, Web};

diesel::define_sql_function!(fn upper(x: diesel::sql_types::Text) -> diesel::sql_types::Text);

/// PAGE_SIZE: строк на странице списка.
pub const PAGE_SIZE: i64 = 50;

/// Все роли кабинета (декоратор cabinet() без аргументов).
pub const ANY_ROLE: &[&str] = &[];

/// Пункты меню: имя адреса, подпись, роли. Активный пункт — по первому слову имени адреса.
const MENU: &[(&str, &str, &[&str])] = &[
    ("home", "Обзор", &[role::COMPANY, role::WAREHOUSE, role::STORE]),
    ("stock", "Остатки", &[role::COMPANY, role::WAREHOUSE, role::STORE]),
    ("transfers", "Перемещения", &[role::COMPANY, role::WAREHOUSE, role::STORE]),
    ("receipts", "Приход", &[role::COMPANY, role::WAREHOUSE]),
    ("sales", "Продажи", &[role::COMPANY, role::STORE]),
    ("goods", "Движение товаров", &[role::COMPANY, role::WAREHOUSE, role::STORE]),
    ("products", "Товары", &[role::COMPANY, role::WAREHOUSE]),
    ("adjustments", "Списания и пересчёт", &[role::COMPANY, role::WAREHOUSE, role::STORE]),
    ("places", "Склады и магазины", &[role::COMPANY]),
];

/// DATA_UPLOAD_MAX_NUMBER_FIELDS в Django.
pub const MAX_FIELDS: usize = 1000;

/// Полей больше MAX_FIELDS (TooManyFieldsSent в Django): ответ 400.
#[derive(Debug, Clone, Copy)]
pub struct TooManyFields;

/// Страницы, которые читают request.GET (поиск, фильтры, листание). Только у них Django
/// разбирал строку запроса и отвечал 400 на лишние параметры, остальные её не трогали.
const READS_GET: &[&str] =
    &["stock", "goods", "lookup", "products", "receipts", "transfers", "transfers_new", "adjustments", "sales", "sessions"];

/// Тело ответа bad_request в Django: своего 400.html нет, поэтому ERROR_PAGE_TEMPLATE.
const BAD_REQUEST_PAGE: &str = "\n<!doctype html>\n<html lang=\"en\">\n<head>\n  <title>Bad Request (400)</title>\n</head>\n<body>\n  <h1>Bad Request (400)</h1><p></p>\n</body>\n</html>\n";

/// Параметры запроса или поля формы, как QueryDict: значения по порядку, get() — последнее.
#[derive(Default, Clone, Debug)]
pub struct Params {
    pairs: Vec<(String, String)>,
}

impl Params {
    /// QueryDict(max_num_fields=1000). Поля считаются до разбора, как в parse_qsl (1 + число
    /// «&», пустые тоже): тело «a&a&…» в 10 МБ не разворачивается в миллионы строк в памяти.
    pub fn parse(raw: &[u8]) -> Result<Params, TooManyFields> {
        let fields = if raw.is_empty() { 0 } else { 1 + raw.iter().filter(|&&b| b == b'&').count() };
        if fields > MAX_FIELDS {
            return Err(TooManyFields);
        }
        Ok(Params { pairs: form_urlencoded::parse(raw).map(|(k, v)| (k.into_owned(), v.into_owned())).collect() })
    }

    /// Строка запроса страницы, которая её не читает (403, 404, регистрация): Django лишние
    /// параметры там не разбирал, поэтому не ошибка, а пустой словарь.
    pub fn parse_or_empty(raw: &[u8]) -> Params {
        Params::parse(raw).unwrap_or_default()
    }

    /// Тело POST: только application/x-www-form-urlencoded (формы кабинета без файлов).
    pub fn from_body(web: &Web, body: &Bytes) -> Result<Params, TooManyFields> {
        let urlencoded = web
            .headers
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.trim_start().to_ascii_lowercase().starts_with("application/x-www-form-urlencoded"));
        if web.method == Method::POST && urlencoded { Params::parse(body) } else { Ok(Params::default()) }
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.pairs.iter().rev().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
    }

    /// get(key, "")
    pub fn text(&self, key: &str) -> &str {
        self.get(key).unwrap_or_default()
    }

    pub fn list(&self, key: &str) -> Vec<&str> {
        self.pairs.iter().filter(|(k, _)| k == key).map(|(_, v)| v.as_str()).collect()
    }

    pub fn contains(&self, key: &str) -> bool {
        self.pairs.iter().any(|(k, _)| k == key)
    }

    pub fn is_empty(&self) -> bool {
        self.pairs.is_empty()
    }

    /// items(): ключи в порядке первого появления, у каждого последнее значение.
    pub fn items(&self) -> Vec<(&str, &str)> {
        let mut keys: Vec<&str> = Vec::new();
        for (key, _) in &self.pairs {
            if !keys.contains(&key.as_str()) {
                keys.push(key);
            }
        }
        keys.into_iter().map(|key| (key, self.get(key).unwrap_or_default())).collect()
    }

    /// Словарь для шаблона (request.GET.q).
    pub fn to_value(&self) -> Value {
        let map: BTreeMap<String, String> = self.items().into_iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        Value::from(map)
    }
}

/// Безопасный метод: CSRF не проверяется (GET, HEAD, OPTIONS, TRACE).
pub fn is_safe_method(method: &Method) -> bool {
    matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS | Method::TRACE)
}

/// Вошедший пользователь кабинета с компанией, местом и разобранным запросом.
pub struct Cab {
    pub user: User,
    pub company: Company,
    pub location: Option<Location>,
    /// Перемещения, которые ждут действия пользователя (счётчик в меню).
    pub waiting: i64,
    pub url_name: &'static str,
    pub get: Params,
    pub post: Params,
    /// request.method == "POST"
    pub is_post: bool,
}

/// Пользователь для шаблонов: то, что брали из request.user.
#[derive(Serialize)]
pub struct UserView {
    pub id: i64,
    pub username: String,
    pub name: String,
    pub display_name: String,
    pub role: String,
    pub role_label: &'static str,
    pub is_company: bool,
    pub is_store: bool,
    pub is_warehouse: bool,
    pub location_id: Option<i64>,
    /// Название места («» у аккаунта компании).
    pub location: String,
    pub company: String,
    /// Кружок в меню: две буквы имени и оттенок, одинаковый для одного имени.
    pub initials: String,
    pub hue: u32,
}

/// Две буквы для кружка: первые буквы первых двух слов, иначе первые две буквы имени.
pub fn initials(name: &str) -> String {
    let words: Vec<&str> = name.split_whitespace().collect();
    let letters: String = match words.as_slice() {
        [first, second, ..] => first.chars().take(1).chain(second.chars().take(1)).collect(),
        [only] => only.chars().filter(|c| c.is_alphanumeric()).take(2).collect(),
        [] => "?".into(),
    };
    letters.to_uppercase()
}

/// Оттенок кружка (0–359) из имени: у одного человека всегда один цвет.
pub fn hue(name: &str) -> u32 {
    name.chars().fold(7u32, |acc, c| acc.wrapping_mul(31).wrapping_add(c as u32)) % 360
}

#[derive(Serialize)]
struct MenuItem {
    /// Имя адреса: шаблон строит ссылку функцией url().
    url: &'static str,
    label: &'static str,
    active: bool,
    count: i64,
}

/// Ответ 302, как HttpResponseRedirect (axum::Redirect::to отвечает 303).
pub fn found(web: &Web, to: &str) -> Response {
    redirect_with(web, StatusCode::FOUND, to)
}

pub fn redirect_with(web: &Web, status: StatusCode, to: &str) -> Response {
    let location = iri_to_uri(to);
    match HeaderValue::from_str(&location) {
        Ok(value) => web.finish((status, [(header::LOCATION, value)])),
        Err(_) => web.finish((status, [(header::LOCATION, HeaderValue::from_static("/"))])),
    }
}

/// django.utils.encoding.iri_to_uri: не-ASCII и пробелы в %XX, служебные знаки адреса как есть.
pub fn iri_to_uri(iri: &str) -> String {
    const KEEP: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC
        .remove(b'/')
        .remove(b'#')
        .remove(b'%')
        .remove(b'[')
        .remove(b']')
        .remove(b'=')
        .remove(b':')
        .remove(b';')
        .remove(b'$')
        .remove(b'&')
        .remove(b'(')
        .remove(b')')
        .remove(b'+')
        .remove(b',')
        .remove(b'!')
        .remove(b'?')
        .remove(b'*')
        .remove(b'@')
        .remove(b'\'')
        .remove(b'~')
        .remove(b'_')
        .remove(b'.')
        .remove(b'-');
    percent_encoding::utf8_percent_encode(iri, KEEP).to_string()
}

/// Путь по имени адреса (reverse). Имена в коде известны заранее, поэтому без ошибки.
pub fn path(name: &str, args: &[&dyn ToString]) -> String {
    let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
    super::urls::reverse(name, &args).unwrap_or_else(|| "/".into())
}

/// redirect_to_login(request.get_full_path()): /login/?next=<путь, закодированный как quote(safe="/")>.
pub fn redirect_to_login(web: &Web) -> Response {
    found(web, &format!("/login/?next={}", quote_path(&web.full_path())))
}

/// Пустой ответ 405 с Allow, как require_POST.
pub fn not_allowed(web: &Web, allow: &'static str) -> Response {
    web.finish((StatusCode::METHOD_NOT_ALLOWED, [(header::ALLOW, HeaderValue::from_static(allow))]))
}

/// Страница 500 Django без шаблона.
pub fn server_error(web: &Web, error: AppError) -> Response {
    error.log();
    if !error.is_server_error() {
        tracing::error!(error = %error, "кабинет: неожиданная ошибка");
    }
    web.finish((StatusCode::INTERNAL_SERVER_ERROR, Html("<h1>Server Error (500)</h1>")))
}

/// Контекст страниц без меню (вход, регистрация, ошибки): сообщения не забираются, как в Django,
/// где эти шаблоны их не показывают.
fn plain_context(web: &Web, get: &Params, post: &Params, url_name: &str) -> Value {
    minijinja::context! {
        csrf_token => web.csrf_token.clone(),
        messages => Vec::<Value>::new(),
        request => request_value(web, get, post, url_name),
        theme => super::theme::Theme::of(web).code(),
    }
}

fn request_value(web: &Web, get: &Params, post: &Params, url_name: &str) -> Value {
    minijinja::context! {
        path => web.path.clone(),
        full_path => web.full_path(),
        query => web.query.clone(),
        GET => get.to_value(),
        POST => post.to_value(),
        url_name => url_name.to_string(),
    }
}

/// Рендер шаблона в ответ с кодом. Ошибка шаблона — 500 и запись в журнал.
pub fn html(web: &Web, status: StatusCode, template: &str, context: Value) -> Response {
    match crate::web::templates::render(template, context) {
        Ok(text) => {
            let mut response = web.finish(Html(text));
            *response.status_mut() = status;
            response
        }
        Err(e) => {
            tracing::error!(template, error = %e, "ошибка шаблона кабинета");
            web.finish((StatusCode::INTERNAL_SERVER_ERROR, Html("<h1>Server Error (500)</h1>")))
        }
    }
}

/// Страница без меню: вход, регистрация.
pub fn render_plain(web: &Web, get: &Params, post: &Params, url_name: &str, template: &str, page: Value) -> Response {
    let base = plain_context(web, get, post, url_name);
    html(web, StatusCode::OK, template, minijinja::context! { ..page, ..base })
}

/// 403: PermissionDenied с текстом или без (тогда «нет прав на этот раздел»).
pub fn forbidden(web: &Web, exception: Option<&str>) -> Response {
    let get = Params::parse_or_empty(web.query.as_bytes());
    let base = plain_context(web, &get, &Params::default(), "");
    let page = minijinja::context! { exception => exception.unwrap_or_default().to_string() };
    html(web, StatusCode::FORBIDDEN, "cabinet/403.html", minijinja::context! { ..page, ..base })
}

/// 404: Http404 и неизвестные адреса.
pub fn not_found(web: &Web) -> Response {
    let get = Params::parse_or_empty(web.query.as_bytes());
    let base = plain_context(web, &get, &Params::default(), "");
    html(web, StatusCode::NOT_FOUND, "cabinet/404.html", base)
}

/// 400 на больше чем 1000 полей (TooManyFieldsSent), страница bad_request Django.
pub fn too_many_fields(web: &Web) -> Response {
    tracing::warn!(path = %web.path, "кабинет: больше 1000 полей в запросе");
    web.finish((StatusCode::BAD_REQUEST, Html(BAD_REQUEST_PAGE)))
}

pub fn csrf_failure(web: &Web, error: AppError) -> Response {
    match error {
        AppError::Forbidden(text) => forbidden(web, Some(&text)),
        other => server_error(web, other),
    }
}

/// request.POST под CsrfViewMiddleware. У небезопасных методов сначала cookie и Origin, тело
/// ещё не разбирается; затем поля формы (больше 1000 — 400); затем токен формы или заголовка.
/// Ошибка CSRF — 403 с текстом проверки (в Django — своя страница CSRF).
pub fn read_post(web: &Web, body: &Bytes) -> Result<Params, Response> {
    let unsafe_method = !is_safe_method(&web.method);
    if unsafe_method {
        // Свой токен совпадает с cookie, только если она пришла и годная: так до разбора тела
        // проверяются лишь наличие cookie и Origin, как в Django до чтения request.POST.
        web.check_csrf(Some(&web.csrf_token)).map_err(|e| csrf_failure(web, e))?;
    }
    let post = Params::from_body(web, body).map_err(|_| too_many_fields(web))?;
    if unsafe_method {
        let token = post.get(web::CSRF_FIELD).filter(|t| !t.is_empty());
        web.check_csrf(token).map_err(|e| csrf_failure(web, e))?;
    }
    Ok(post)
}

/// Декоратор cabinet(*roles): вход обязателен, без компании — в админку, закрытые компания
/// или место — 403 «Доступ приостановлен.», чужая роль — 403. Для небезопасных методов
/// сначала проверяется CSRF, как в middleware Django.
pub async fn enter(web: &mut Web, body: &Bytes, url_name: &'static str, roles: &[&str]) -> Result<Cab, Response> {
    let post = read_post(web, body)?;
    admit(web, post, url_name, roles).await
}

/// enter() без разбора тела: для формы с файлом (multipart), где токен CSRF страница
/// находит и проверяет сама, когда читает тело.
pub async fn admit(web: &mut Web, post: Params, url_name: &'static str, roles: &[&str]) -> Result<Cab, Response> {
    let Some(user) = web.user.clone() else {
        return Err(redirect_to_login(web));
    };
    let Some(company_id) = user.company_id else {
        return Err(found(web, "/admin/"));
    };
    let lookup = user.clone();
    let loaded = web
        .state
        .db
        .run(move |conn| {
            let company: Company = companies_company::table.find(company_id).select(Company::as_select()).first(conn)?;
            let location: Option<Location> = match lookup.location_id {
                Some(id) => companies_location::table.find(id).select(Location::as_select()).first(conn).optional()?,
                None => None,
            };
            let waiting = waiting_count(conn, &lookup)?;
            Ok((company, location, waiting))
        })
        .await;
    let (company, location, waiting) = match loaded {
        Ok(found) => found,
        Err(e) => return Err(server_error(web, e)),
    };
    if !company.is_open() || location.as_ref().is_some_and(|l| !l.is_active) {
        return Err(forbidden(web, Some("Доступ приостановлен.")));
    }
    if !roles.is_empty() && !roles.contains(&user.role.as_str()) {
        return Err(forbidden(web, None));
    }
    // request.GET разбирала уже сама view, и только та, что его читает.
    let get = if READS_GET.contains(&url_name) {
        Params::parse(web.query.as_bytes()).map_err(|_| too_many_fields(web))?
    } else {
        Params::parse_or_empty(web.query.as_bytes())
    };
    let is_post = web.method == Method::POST;
    Ok(Cab { user, company, location, waiting, url_name, get, post, is_post })
}

/// Перемещения, которые ждут пользователя: компании — все заявки, складу — его заявки
/// на отгрузку, магазину — то, что к нему едет.
fn waiting_count(conn: &mut PgConnection, user: &User) -> QueryResult<i64> {
    let mut query = stock_transfer::table.filter(stock_transfer::company_id.nullable().eq(user.company_id)).into_boxed::<Pg>();
    if user.is_company() {
        query = query.filter(stock_transfer::status.eq(transfer_status::REQUESTED));
    } else {
        query = query.filter(
            stock_transfer::status
                .eq(transfer_status::REQUESTED)
                .and(stock_transfer::source_id.nullable().eq(user.location_id))
                .or(stock_transfer::status
                    .eq(transfer_status::SHIPPED)
                    .and(stock_transfer::target_id.nullable().eq(user.location_id))),
        );
    }
    query.count().get_result(conn)
}

impl Cab {
    pub fn user_view(&self) -> UserView {
        UserView {
            id: self.user.id,
            username: self.user.username.clone(),
            name: self.user.name.clone(),
            display_name: self.user.display_name().to_string(),
            role: self.user.role.clone(),
            role_label: role::label(&self.user.role),
            is_company: self.user.is_company(),
            is_store: self.user.is_store(),
            is_warehouse: self.user.is_warehouse(),
            location_id: self.user.location_id,
            location: self.location.as_ref().map(|l| l.name.clone()).unwrap_or_default(),
            company: self.company.name.clone(),
            initials: initials(self.user.display_name()),
            hue: hue(self.user.display_name()),
        }
    }

    fn menu(&self) -> Vec<MenuItem> {
        let current = self.url_name.split('_').next().unwrap_or_default();
        MENU.iter()
            .filter(|(_, _, roles)| roles.contains(&self.user.role.as_str()))
            .map(|(name, label, _)| MenuItem {
                url: name,
                label,
                active: current == *name,
                count: if *name == "transfers" { self.waiting } else { 0 },
            })
            .collect()
    }
}

/// Страница кабинета с меню и сообщениями (контекст как у context processors Django).
pub async fn render(web: &mut Web, cab: &Cab, template: &str, page: Value) -> Response {
    let messages: Vec<Message> = match web.take_messages().await {
        Ok(messages) => messages,
        Err(e) => return server_error(web, e),
    };
    let base = minijinja::context! {
        csrf_token => web.csrf_token.clone(),
        messages => Value::from(Serde(&messages)),
        request => request_value(web, &cab.get, &cab.post, cab.url_name),
        user => Value::from(Serde(&cab.user_view())),
        menu => Value::from(Serde(&cab.menu())),
        theme => super::theme::Theme::of(web).code(),
    };
    html(web, StatusCode::OK, template, minijinja::context! { ..page, ..base })
}

/// messages.success / messages.error. Ошибка записи сессии не мешает ответу.
pub async fn say(web: &mut Web, level: &str, text: impl Into<String>) {
    if let Err(e) = web.message(level, text).await {
        e.log();
    }
}

/// Сообщение, когда своя сессия только что закрыта (смена своего пароля завершает все сессии):
/// say() записал бы его в удалённую строку и потерял. В Django оно лежало в cookie
/// (FallbackStorage) и показывалось на первой странице после нового входа. Здесь его несёт
/// новая сессия без пользователя: страница входа сообщений не забирает, а Web::login переносит
/// их в сессию входа. Возвращает cookie новой сессии для ответа; при ошибке сообщение теряется.
pub async fn say_to_guest(web: &mut Web, level: &str, text: impl Into<String>) -> Option<HeaderValue> {
    let key = crate::auth::random_key(32);
    let data = SessionData { messages: vec![Message { level: level.into(), text: text.into() }], ..Default::default() };
    let raw = serde_json::to_string(&data).ok()?;
    let row = key.clone();
    let saved = web
        .state
        .db
        .run(move |conn| {
            diesel::insert_into(django_session::table)
                .values((
                    django_session::session_key.eq(&row),
                    django_session::session_data.eq(&raw),
                    django_session::expire_date.eq(crate::time::now() + web::SESSION_AGE),
                ))
                .execute(conn)?;
            Ok(())
        })
        .await;
    if let Err(e) = saved {
        e.log();
        return None;
    }
    web.user = None;
    web.session_key = Some(key.clone());
    web.session = data;
    // Без Max-Age, до закрытия браузера, как cookie messages у Django; остальное как у Web::login.
    let secure = if web.state.config.environment.is_secure() { "; Secure" } else { "" };
    HeaderValue::from_str(&format!("{}={key}; Path=/; HttpOnly; SameSite=Lax{secure}", web::SESSION_COOKIE)).ok()
}

/// to_int(): int(value), при ошибке 0.
pub fn to_int(value: Option<&str>) -> i64 {
    match value.and_then(|text| py::parse_int(text, 10)) {
        Some((negative, magnitude)) => {
            let value = i64::try_from(magnitude).unwrap_or(i64::MAX);
            if negative { -value } else { value }
        }
        None => 0,
    }
}

/// Целое из адреса (<int:pk>). Слишком большое число не найдёт строку, как в Django.
pub fn pk(text: &str) -> Option<i64> {
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some(text.parse::<i64>().unwrap_or(-1))
}

/// Номер и границы страницы (Paginator(..., 50).get_page(page)).
#[derive(Debug, Clone, Copy)]
pub struct Pager {
    pub number: i64,
    pub num_pages: i64,
}

impl Pager {
    /// Нечисловой номер — первая страница, вне диапазона — последняя.
    pub fn new(count: i64, raw: Option<&str>) -> Pager {
        let num_pages = if count == 0 { 1 } else { (count + PAGE_SIZE - 1) / PAGE_SIZE };
        let number = match raw.and_then(|text| py::parse_int(text, 10)) {
            None => 1,
            Some((negative, magnitude)) => {
                if negative || magnitude < 1 || magnitude > num_pages as u128 {
                    num_pages
                } else {
                    magnitude as i64
                }
            }
        };
        Pager { number, num_pages }
    }

    pub fn offset(&self) -> i64 {
        (self.number - 1) * PAGE_SIZE
    }

    pub fn page<T: Serialize>(&self, object_list: Vec<T>) -> Page<T> {
        Page {
            object_list,
            number: self.number,
            num_pages: self.num_pages,
            has_previous: self.number > 1,
            has_next: self.number < self.num_pages,
            previous_page_number: self.number - 1,
            next_page_number: self.number + 1,
        }
    }

    /// Страница списка, который уже в памяти.
    pub fn slice<T: Serialize>(&self, mut items: Vec<T>) -> Page<T> {
        let start = (self.offset() as usize).min(items.len());
        let end = (start + PAGE_SIZE as usize).min(items.len());
        let rest: Vec<T> = items.drain(start..end).collect();
        self.page(rest)
    }
}

/// Страница для шаблона _pager.html.
#[derive(Serialize)]
pub struct Page<T: Serialize> {
    pub object_list: Vec<T>,
    pub number: i64,
    pub num_pages: i64,
    pub has_previous: bool,
    pub has_next: bool,
    pub previous_page_number: i64,
    pub next_page_number: i64,
}

/// ?days=7 либо ?from=2026-12-01&to=2026-12-08. Возвращает период и выбранную кнопку.
pub fn period_from(get: &Params, default: i64) -> (Period, Option<i64>) {
    let first = get.get("from").and_then(super::pyfmt::fromisoformat);
    let last = get.get("to").and_then(super::pyfmt::fromisoformat);
    if first.is_some() || last.is_some() {
        let today = reports::today();
        let last = last.unwrap_or(today).min(today);
        let mut first = first.unwrap_or(last).min(last);
        if (last - first).num_days() > 366 {
            first = last.with_day(1).unwrap_or(last);
        }
        return (Period::new(first, last), None);
    }
    let days = match get.get("days") {
        Some("1") => 1,
        Some("7") => 7,
        Some("30") => 30,
        _ => default,
    };
    (Period::last_days(days), Some(days))
}

/// Период для шаблона: даты как строки ISO и число дней.
pub fn period_value(period: &Period) -> Value {
    minijinja::context! {
        first => period.first.to_string(),
        last => period.last.to_string(),
        days => period.days(),
    }
}

pub type ProductQuery = catalog_product::BoxedQuery<'static, Pg>;

/// Товары компании (company.products), отсортированные как Product.Meta.ordering.
pub fn company_products(company_id: i64) -> ProductQuery {
    catalog_product::table.filter(catalog_product::company_id.eq(company_id)).into_boxed()
}

/// LIKE-шаблон с экранированием, как prep_for_like_query в Django.
pub fn like_escape(text: &str) -> String {
    text.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_")
}

/// Поиск по словам: каждое слово в названии, артикуле или начале штрихкода (до шести слов).
pub fn search_products(mut query: ProductQuery, text: Option<&str>) -> ProductQuery {
    let text = py::strip(text.unwrap_or_default());
    for word in text.split(py::is_space).filter(|w| !w.is_empty()).take(6) {
        let inside = format!("%{}%", like_escape(word));
        let prefix = format!("{}%", like_escape(word));
        let barcode = catalog_barcode::table
            .filter(catalog_barcode::product_id.eq(catalog_product::id))
            .filter(catalog_barcode::code.like(prefix));
        query = query.filter(
            upper(catalog_product::name)
                .like(upper(inside.clone()))
                .or(upper(catalog_product::sku).like(upper(inside)))
                .or(diesel::dsl::exists(barcode)),
        );
    }
    query
}

/// ?category=<id>: товары одной категории.
pub fn with_category(query: ProductQuery, get: &Params) -> ProductQuery {
    let category = to_int(get.get("category"));
    if category != 0 { query.filter(catalog_product::category_id.eq(category)) } else { query }
}

/// Строки документа из повторяющихся полей product / qty / cost. Если длины не совпали
/// (обрезанная форма), документ пустой: сервис ответит понятной ошибкой, а не потеряет строки.
pub fn posted_lines(post: &Params) -> serde_json::Value {
    let products = post.list("product");
    let qtys = post.list("qty");
    let costs: Vec<serde_json::Value> = {
        let given = post.list("cost");
        if given.is_empty() {
            vec![serde_json::Value::Null; products.len()]
        } else {
            given.into_iter().map(|c| json!(c)).collect()
        }
    };
    if products.len() != qtys.len() || qtys.len() != costs.len() {
        return json!([]);
    }
    let lines: Vec<serde_json::Value> = products
        .iter()
        .zip(&qtys)
        .zip(costs)
        .map(|((product, qty), cost)| json!({"product": product, "qty": qty, "cost": cost}))
        .collect();
    serde_json::Value::Array(lines)
}

/// {{ lines|json_script:"initial-lines" }}
pub fn json_script(value: &serde_json::Value, id: &str) -> Value {
    Value::from_safe_string(format!(
        "<script id=\"{}\" type=\"application/json\">{}</script>",
        escape(id),
        super::pyfmt::json_dumps(value, true)
    ))
}

/// Место из списка по id из формы (pick в Django).
pub fn pick<'a>(places: &'a [Location], value: Option<&str>) -> Option<&'a Location> {
    let id = to_int(value);
    places.iter().find(|place| place.id == id)
}

/// Место для шаблонов: str(place) и свойства модели.
#[derive(Serialize, Clone)]
pub struct PlaceView {
    pub id: i64,
    pub name: String,
    pub kind: String,
    pub kind_label: &'static str,
    pub address: String,
    pub phone: String,
    pub is_active: bool,
    pub is_store: bool,
    pub is_warehouse: bool,
}

impl From<&Location> for PlaceView {
    fn from(place: &Location) -> PlaceView {
        PlaceView {
            id: place.id,
            name: place.name.clone(),
            kind: place.kind.clone(),
            kind_label: place.kind_label(),
            address: place.address.clone(),
            phone: place.phone.clone(),
            is_active: place.is_active,
            is_store: place.is_store(),
            is_warehouse: place.is_warehouse(),
        }
    }
}

pub fn places_value(places: &[Location]) -> Value {
    let views: Vec<PlaceView> = places.iter().map(PlaceView::from).collect();
    Value::from(Serde(&views))
}

#[cfg(test)]
mod who_tests {
    use super::{hue, initials};

    #[test]
    fn initials_and_hue_for_the_menu_avatar() {
        assert_eq!(initials("Кассир Бобур"), "КБ");
        assert_eq!(initials("owner"), "OW");
        assert_eq!(initials("  "), "?");
        assert_eq!(hue("Демо Савдо"), hue("Демо Савдо"));
        assert!(hue("Демо Савдо") < 360);
    }
}
