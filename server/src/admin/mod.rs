//! Админка сервиса /admin/: управление всеми таблицами, как админка Django.
//!
//! Тот же набор страниц и поведение (адреса, права, тексты, журнал действий), внешний вид
//! в духе Unfold: боковая панель, карточки, светлая и тёмная тема. Страницы рисуются на
//! сервере, скрипт только для удобства (выбор строк, двойной список, всплывающий поиск).

mod account;
mod change;
mod changelist;
pub mod collector;
mod dashboard;
mod delete;
pub mod display;
pub mod forms;
pub mod i18n;
mod icons;
mod image;
pub mod log;
pub mod perms;
pub mod query;
pub mod registry;
pub mod storage;

use axum::Router;
use axum::extract::{DefaultBodyLimit, FromRequest, Multipart, Request};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use minijinja::Environment;
use minijinja::value::Value;
use serde::Serialize;

use crate::app::AppState;
use crate::cabinet::common::iri_to_uri;
use crate::error::AppError;
use crate::models::User;
use crate::web::Web;

use forms::{FormData, Upload};
use perms::Perms;
use registry::{APPS, Model, NAV, capfirst};

pub const LOGIN_URL: &str = "/admin/login/";

/// Предел тела запроса для страниц с загрузкой файлов: установщик кассы весит десятки мегабайт.
pub const UPLOAD_LIMIT: usize = 200 * 1024 * 1024;

/// DATA_UPLOAD_MAX_NUMBER_FIELDS и DATA_UPLOAD_MAX_NUMBER_FILES Django: больше полей или файлов
/// в одной форме — 400 до разбора, иначе один запрос с «a&a&…» съедает сотни мегабайт.
pub const MAX_FIELDS: usize = 1000;
pub const MAX_FILES: usize = 100;

pub fn router() -> Router<AppState> {
    let upload = || DefaultBodyLimit::max(UPLOAD_LIMIT);
    Router::new()
        .route("/admin", get(|web: Web| async move { web.moved("/admin/") }))
        .route("/admin/", get(dashboard::index))
        .route("/admin/login/", get(account::login).post(account::login))
        .route("/admin/logout/", get(account::logout).post(account::logout))
        .route("/admin/password_change/", get(account::password_change).post(account::password_change))
        .route("/admin/password_change/done/", get(account::password_change_done))
        .route("/admin/releases/kassarelease/add/", get(dispatch).post(dispatch).layer(upload()))
        .route("/admin/releases/kassarelease/{id}/change/", get(dispatch).post(dispatch).layer(upload()))
        .route("/admin/users/user/{id}/change/", get(dispatch).post(dispatch).layer(upload()))
        .route("/admin/{*path}", get(dispatch).post(dispatch))
        .layer(axum::middleware::map_response(never_cache))
}

/// never_cache, как у admin_view и входа в Django: страницы админки (списки пользователей,
/// сессии, продажи) не должны оставаться в кэше браузера после выхода и в кэше прокси.
/// Django не помечал так только страницы смены своего пароля; им кэш тоже не нужен.
async fn never_cache(mut response: Response) -> Response {
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("max-age=0, no-cache, no-store, must-revalidate, private"));
    if !headers.contains_key(header::EXPIRES)
        && let Ok(value) = HeaderValue::from_str(&crate::time::now().format("%a, %d %b %Y %H:%M:%S GMT").to_string())
    {
        headers.insert(header::EXPIRES, value);
    }
    response
}

/// Функции шаблонов админки (имена с приставкой admin_, окружение общее с кабинетом).
pub fn templates(env: &mut Environment<'static>) {
    env.add_function("admin_icon", |name: String| Value::from_safe_string(icons::svg(&name)));
    // Сообщения хранятся как в Django (с маленькой буквы), а показываются через capfirst.
    env.add_filter("admin_capfirst", |text: String| capfirst(&text));
    env.add_filter("admin_message", |text: String, links: Option<Value>| {
        let links: Vec<MessageLink> =
            links.and_then(|v| serde_json::to_value(&v).ok()).and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default();
        Value::from_safe_string(message_html(&text, &links))
    });
}

/// Ссылка на объект внутри текста сообщения: в Django сообщение собирается через format_html
/// и хранит HTML. Здесь текст в сессии простой (кабинет покажет его как есть), а где ссылка,
/// запоминается рядом в данных сессии; админка подставляет <a> при показе.
#[derive(Serialize, serde::Deserialize, Clone, Debug, PartialEq)]
pub struct MessageLink {
    pub text: String,
    /// Начало и длина ссылки в символах текста.
    pub start: usize,
    pub len: usize,
    pub url: String,
}

const LINKS_KEY: &str = "admin_message_links";

/// Запоминает ссылку для сообщения, которое сейчас будет добавлено (до web.message).
pub fn remember_link(web: &mut Web, link: MessageLink) {
    let mut links: Vec<MessageLink> =
        web.session.extra.get(LINKS_KEY).and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or_default();
    links.push(link);
    // Старые ссылки без показанных сообщений не копятся.
    let skip = links.len().saturating_sub(10);
    if let Ok(value) = serde_json::to_value(&links[skip..]) {
        web.session.extra.insert(LINKS_KEY.into(), value);
    }
}

/// Забирает ссылки сообщений для показа на этой странице.
fn take_links(web: &mut Web) -> Vec<MessageLink> {
    web.session.extra.remove(LINKS_KEY).and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default()
}

/// Текст сообщения в HTML с заглавной буквы: всё экранируется, ссылка из MessageLink становится <a>.
pub fn message_html(text: &str, links: &[MessageLink]) -> String {
    let Some(link) = links.iter().find(|l| l.text == text) else { return i18n::escape(&capfirst(text)) };
    let chars: Vec<char> = text.chars().collect();
    if link.start + link.len > chars.len() {
        return i18n::escape(&capfirst(text));
    }
    let part = |from: usize, to: usize| chars[from..to].iter().collect::<String>();
    let (before, inner, after) =
        (part(0, link.start), part(link.start, link.start + link.len), part(link.start + link.len, chars.len()));
    let (before, inner) = if before.is_empty() { (before, capfirst(&inner)) } else { (capfirst(&before), inner) };
    format!(
        r#"{}<a href="{}">{}</a>{}"#,
        i18n::escape(&before),
        i18n::escape(&link.url),
        i18n::escape(&inner),
        i18n::escape(&after)
    )
}

/// Заголовки сайта, как admin.site.site_header и site_title в config/urls.py.
pub fn site_header(app_name: &str) -> String {
    format!("Администрирование {app_name}")
}

pub fn site_title(app_name: &str) -> String {
    format!("Администрирование сайта {app_name}")
}

/// Значение для шаблона из любой сериализуемой структуры.
pub fn ser<T: Serialize>(value: T) -> Value {
    Value::from(minijinja::value::Serde(value))
}

/// Переходы с кодами Django: 302 (HttpResponseRedirect) и 301 (APPEND_SLASH). Адрес, как у
/// Django, проходит через iri_to_uri: управляющие знаки и не-ASCII уходят в Location как %XX.
pub trait Redirects {
    fn found(&self, to: &str) -> Response;
    fn moved(&self, to: &str) -> Response;
    /// redirect_to_login: страница входа админки с возвратом сюда.
    fn to_login(&self) -> Response;
}

impl Redirects for Web {
    fn found(&self, to: &str) -> Response {
        self.finish((StatusCode::FOUND, [(header::LOCATION, iri_to_uri(to))]))
    }

    fn moved(&self, to: &str) -> Response {
        self.finish((StatusCode::MOVED_PERMANENTLY, [(header::LOCATION, iri_to_uri(to))]))
    }

    fn to_login(&self) -> Response {
        let next: String = form_urlencoded::byte_serialize(self.full_path().as_bytes()).collect();
        self.found(&format!("{LOGIN_URL}?next={next}"))
    }
}

/// Вошедший сотрудник и его права.
pub struct Ctx {
    pub user: User,
    pub perms: Perms,
}

/// Пункт хлебных крошек.
#[derive(Serialize, Clone)]
pub struct Crumb {
    pub title: String,
    pub url: Option<String>,
}

pub fn crumb(title: impl Into<String>, url: Option<String>) -> Crumb {
    Crumb { title: title.into(), url }
}

/// Крошки до списка модели: Начало › Приложение › Модели.
pub fn model_crumbs(model: &Model, list: bool) -> Vec<Crumb> {
    vec![
        crumb("Начало", Some("/admin/".into())),
        crumb(model.app_name(), Some(format!("/admin/{}/", model.app))),
        crumb(capfirst(model.plural), list.then(|| model.url())),
    ]
}

#[derive(Serialize)]
struct NavModel {
    name: String,
    url: String,
    icon: &'static str,
    active: bool,
}

#[derive(Serialize)]
struct NavApp {
    label: &'static str,
    name: &'static str,
    icon: &'static str,
    models: Vec<NavModel>,
}

impl Ctx {
    /// Боковая панель: разделы и модели, которые пользователь может видеть.
    fn nav(&self, active: Option<&Model>) -> Vec<NavApp> {
        APPS.iter()
            .filter_map(|app| {
                let models: Vec<NavModel> = NAV
                    .iter()
                    .filter_map(|key| registry::model(key))
                    .filter(|m| m.app == app.label && self.perms.sees(m))
                    .map(|m| NavModel {
                        name: capfirst(m.plural),
                        url: m.url(),
                        icon: m.admin().icon,
                        active: active.is_some_and(|a| a.table == m.table),
                    })
                    .collect();
                (!models.is_empty()).then_some(NavApp { label: app.label, name: app.name, icon: app.icon, models })
            })
            .collect()
    }

    /// Общий контекст страниц админки.
    pub fn page(&self, web: &Web, title: &str, crumbs: Vec<Crumb>, active: Option<&Model>) -> Value {
        let popup = web.param("_popup").is_some();
        minijinja::context! {
            title => title,
            crumbs => ser(&crumbs),
            nav => ser(self.nav(active)),
            username => self.user.username.clone(),
            display_name => self.user.display_name().to_string(),
            is_superuser => self.user.is_superuser,
            site_header => site_header(&web.state.config.app_name),
            site_title => site_title(&web.state.config.app_name),
            is_popup => popup,
            has_permission => true,
        }
    }
}

/// Только активные сотрудники (is_staff) входят в админку; остальных — на страницу входа.
pub async fn guard(web: &mut Web) -> Result<Ctx, Response> {
    let Some(user) = web.user.clone().filter(|u| u.is_active && u.is_staff) else {
        return Err(web.to_login());
    };
    let lookup = user.clone();
    match web.state.db.run(move |conn| Ok(Perms::load(conn, &lookup)?)).await {
        Ok(perms) => Ok(Ctx { user, perms }),
        Err(e) => Err(error_page(web, None, e).await),
    }
}

/// Рендер страницы админки с общим контекстом.
pub async fn render(
    web: &mut Web,
    ctx: &Ctx,
    template: &str,
    title: &str,
    crumbs: Vec<Crumb>,
    active: Option<&Model>,
    page: Value,
) -> Response {
    let base = ctx.page(web, title, crumbs, active);
    let links = minijinja::context! { message_links => ser(take_links(web)) };
    web.render(template, minijinja::context! { ..links, ..page, ..base }).await
}

/// Страница ошибки в оформлении админки: 404, 403, 400 или 500.
pub async fn error_page(web: &mut Web, ctx: Option<&Ctx>, error: AppError) -> Response {
    let (status, title, text) = match &error {
        AppError::NotFound => {
            (StatusCode::NOT_FOUND, "Страница не найдена", "К сожалению, запрашиваемая вами страница не найдена.".to_string())
        }
        AppError::Forbidden(text) => (StatusCode::FORBIDDEN, "Доступ запрещён (403)", text.clone()),
        AppError::BadRequest(text) => (StatusCode::BAD_REQUEST, "Неверный запрос (400)", text.clone()),
        _ => {
            error.log();
            (StatusCode::INTERNAL_SERVER_ERROR, "Ошибка сервера (500)", "Произошла ошибка. Попробуйте ещё раз позже.".to_string())
        }
    };
    let mut response = match ctx {
        Some(ctx) => {
            let page = minijinja::context! { status => status.as_u16(), message => text, layout => "admin/base.html" };
            let crumbs = vec![crumb("Начало", Some("/admin/".into())), crumb(title, None)];
            render(web, ctx, "admin/error.html", title, crumbs, None, page).await
        }
        None => {
            let app_name = web.state.config.app_name.clone();
            let page = minijinja::context! {
                status => status.as_u16(),
                message => text,
                layout => "admin/plain.html",
                title => title,
                site_title => site_title(&app_name),
            };
            web.render("admin/error.html", page).await
        }
    };
    *response.status_mut() = status;
    response
}

pub fn permission_denied() -> AppError {
    AppError::Forbidden("У вас нет прав для этого действия.".into())
}

const TOO_BIG: &str = "Слишком большой запрос.";
const TOO_MANY_FIELDS: &str = "Слишком много полей в запросе.";
const TOO_MANY_FILES: &str = "Слишком много файлов в запросе.";

/// Число полей обычной формы, как parse_qsl(max_num_fields): 1 + число «&», пустое тело — 0.
fn urlencoded_fields(body: &[u8]) -> usize {
    if body.is_empty() { 0 } else { 1 + body.iter().filter(|b| **b == b'&').count() }
}

/// Читает тело POST: обычную форму или multipart с файлами. Пределы как у Django: не больше
/// MAX_FIELDS полей и MAX_FILES файлов, текстовые поля multipart вместе не больше BODY_LIMIT
/// (DATA_UPLOAD_MAX_MEMORY_SIZE), иначе 400.
pub async fn read_form(request: Request) -> Result<FormData, AppError> {
    let multipart = request
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("multipart/form-data"));
    if !multipart {
        let body = axum::body::to_bytes(request.into_body(), crate::app::BODY_LIMIT)
            .await
            .map_err(|_| AppError::BadRequest(TOO_BIG.into()))?;
        // Поля считаются до разбора: разобранные пары весят в десятки раз больше тела.
        if urlencoded_fields(&body) > MAX_FIELDS {
            return Err(AppError::BadRequest(TOO_MANY_FIELDS.into()));
        }
        return Ok(FormData::from_urlencoded(&body));
    }
    let mut parts = Multipart::from_request(request, &()).await.map_err(|e| AppError::BadRequest(e.body_text()))?;
    let mut form = FormData::default();
    let (mut fields, mut files, mut text_bytes) = (0usize, 0usize, 0usize);
    loop {
        let mut field = match parts.next_field().await {
            Ok(Some(field)) => field,
            Ok(None) => break,
            Err(e) => return Err(AppError::BadRequest(e.body_text())),
        };
        let name = field.name().unwrap_or_default().to_string();
        match field.file_name().map(str::to_string) {
            Some(filename) => {
                files += 1;
                if files > MAX_FILES {
                    return Err(AppError::BadRequest(TOO_MANY_FILES.into()));
                }
                let content_type = field.content_type().unwrap_or_default().to_string();
                let data = field.bytes().await.map_err(|e| AppError::BadRequest(e.body_text()))?;
                if !filename.is_empty() {
                    form.files.push(Upload { field: name, filename, content_type, data });
                }
            }
            None => {
                fields += 1;
                if fields > MAX_FIELDS {
                    return Err(AppError::BadRequest(TOO_MANY_FIELDS.into()));
                }
                // Как MultiPartParser: имя и значение (плюс 2 за «&=») в общий счёт, и значение
                // читается частями, чтобы огромное поле не легло в память целиком.
                text_bytes += name.len() + 2;
                let mut value: Vec<u8> = Vec::new();
                while let Some(chunk) = field.chunk().await.map_err(|e| AppError::BadRequest(e.body_text()))? {
                    text_bytes += chunk.len();
                    if text_bytes > crate::app::BODY_LIMIT {
                        return Err(AppError::BadRequest(TOO_BIG.into()));
                    }
                    value.extend_from_slice(&chunk);
                }
                if text_bytes > crate::app::BODY_LIMIT {
                    return Err(AppError::BadRequest(TOO_BIG.into()));
                }
                form.pairs.push((name, String::from_utf8_lossy(&value).into_owned()));
            }
        }
    }
    Ok(form)
}

/// Разбор адреса /admin/<app>/<model>/... и вызов нужной страницы.
async fn dispatch(mut web: Web, request: Request) -> Response {
    let ctx = match guard(&mut web).await {
        Ok(ctx) => ctx,
        Err(response) => return response,
    };
    let path = web.path.clone();
    let rest = path.strip_prefix("/admin/").unwrap_or_default().to_string();
    if !rest.is_empty() && !rest.ends_with('/') {
        // APPEND_SLASH: адрес без косой черты в конце ведёт на адрес с ней.
        return web.moved(&format!("{path}/"));
    }
    let segments: Vec<String> = rest.trim_end_matches('/').split('/').map(percent_decode).collect();
    let segments: Vec<&str> = segments.iter().map(String::as_str).collect();
    let result = match segments.as_slice() {
        [app] => dashboard::app_index(&mut web, &ctx, app).await,
        [app, name, rest @ ..] => {
            let Some(model) = registry::find(app, name).filter(|m| m.is_registered()) else {
                return error_page(&mut web, Some(&ctx), AppError::NotFound).await;
            };
            match rest {
                [] => changelist::view(&mut web, &ctx, model, request).await,
                ["add"] => change::add(&mut web, &ctx, model, request).await,
                [pk, "change"] => change::change(&mut web, &ctx, model, pk, request).await,
                [pk, "delete"] => delete::view(&mut web, &ctx, model, pk, request).await,
                [pk, "history"] => change::history(&mut web, &ctx, model, pk).await,
                [pk, "password"] if model.app == "users" && model.name == "user" => {
                    account::user_password(&mut web, &ctx, pk, request).await
                }
                [pk] => Ok(web.found(&format!("{}{pk}/change/", model.url()))),
                _ => Err(AppError::NotFound),
            }
        }
        _ => Err(AppError::NotFound),
    };
    match result {
        Ok(response) => response,
        Err(error) => error_page(&mut web, Some(&ctx), error).await,
    }
}

fn percent_decode(text: &str) -> String {
    percent_encoding::percent_decode_str(text).decode_utf8_lossy().into_owned()
}

/// Ответ 405 для неподдержанных методов на страницах, где разбор метода свой.
pub fn method_not_allowed() -> Response {
    (StatusCode::METHOD_NOT_ALLOWED, "Метод не поддерживается").into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Шаблоны админки компилируются: сломанный шаблон уронил бы общее окружение кабинета.
    #[test]
    fn templates_compile() {
        let sources: &[(&str, &str)] = &[
            ("admin/_app.html", include_str!("../../templates/admin/_app.html")),
            ("admin/_widgets.html", include_str!("../../templates/admin/_widgets.html")),
            ("admin/app_index.html", include_str!("../../templates/admin/app_index.html")),
            ("admin/base.html", include_str!("../../templates/admin/base.html")),
            ("admin/change_form.html", include_str!("../../templates/admin/change_form.html")),
            ("admin/change_list.html", include_str!("../../templates/admin/change_list.html")),
            ("admin/delete_confirmation.html", include_str!("../../templates/admin/delete_confirmation.html")),
            ("admin/error.html", include_str!("../../templates/admin/error.html")),
            ("admin/index.html", include_str!("../../templates/admin/index.html")),
            ("admin/login.html", include_str!("../../templates/admin/login.html")),
            ("admin/object_history.html", include_str!("../../templates/admin/object_history.html")),
            ("admin/password_change_done.html", include_str!("../../templates/admin/password_change_done.html")),
            ("admin/password_change_form.html", include_str!("../../templates/admin/password_change_form.html")),
            ("admin/plain.html", include_str!("../../templates/admin/plain.html")),
            ("admin/user_password.html", include_str!("../../templates/admin/user_password.html")),
        ];
        let mut env = Environment::new();
        for (name, source) in sources {
            env.add_template(name, source).unwrap_or_else(|e| panic!("{name}: {e}"));
        }
    }

    #[test]
    fn message_links_are_escaped() {
        let text = "компания “<b>Ромашка</b>“ был успешно изменен.";
        let link = MessageLink { text: text.into(), start: 10, len: 14, url: "/admin/companies/company/1/change/".into() };
        assert_eq!(
            message_html(text, &[link]),
            "Компания “<a href=\"/admin/companies/company/1/change/\">&lt;b&gt;Ромашка&lt;/b&gt;</a>“ был успешно изменен."
        );
        assert_eq!(message_html("простой <текст>", &[]), "Простой &lt;текст&gt;");
    }
}
