//! Общее для страниц кабинета и админки: сессии браузера, CSRF, шаблоны, статика, сообщения.
//!
//! Сессии хранятся в той же таблице django_session, на которую ссылается users_websession,
//! поэтому схема базы не меняется. Данные сессии наши (JSON), Django их не прочтёт: при
//! откате на Django пользователи просто войдут заново.

pub mod assets;
pub mod templates;

use std::net::SocketAddr;

use axum::extract::{ConnectInfo, FromRequestParts};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use chrono::TimeDelta;
use diesel::prelude::*;
use hmac::{Hmac, Mac};
use ipnet::IpNet;
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use subtle::ConstantTimeEq;

use crate::app::AppState;
use crate::auth;
use crate::error::{AppError, AppResult};
use crate::models::{User, WebSession};
use crate::schema::{django_session, users_user, users_websession};
use crate::time::{self, Moment};

pub const SESSION_COOKIE: &str = "sessionid";
pub const CSRF_COOKIE: &str = "csrftoken";
pub const CSRF_FIELD: &str = "csrfmiddlewaretoken";
pub const CSRF_HEADER: &str = "x-csrftoken";
/// SESSION_COOKIE_AGE в Django: две недели.
pub const SESSION_AGE: TimeDelta = TimeDelta::weeks(2);
/// Чаще отметку «активность» не обновляем, чтобы не писать в базу на каждый запрос.
pub const TOUCH_EVERY: TimeDelta = TimeDelta::minutes(1);

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Message {
    /// success, info, warning, error (level_tag в Django).
    pub level: String,
    pub text: String,
}

#[derive(Serialize, Deserialize, Default, Clone, Debug)]
pub struct SessionData {
    #[serde(default)]
    pub user_id: Option<i64>,
    /// Подпись хэша пароля: смена пароля завершает старые сессии, как в Django.
    #[serde(default)]
    pub auth_hash: Option<String>,
    #[serde(default)]
    pub messages: Vec<Message>,
    /// Произвольные значения страниц (например, черновик формы).
    #[serde(default)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

/// Запрос страницы: кто вошёл, сессия, CSRF и cookie для ответа.
pub struct Web {
    pub state: AppState,
    pub method: Method,
    pub path: String,
    pub query: String,
    pub headers: HeaderMap,
    pub peer: Option<SocketAddr>,
    pub user: Option<User>,
    pub session_key: Option<String>,
    pub session: SessionData,
    pub csrf_token: String,
    set_cookies: Vec<String>,
}

/// Значение cookie. Из повторов берётся последнее, как parse_cookie в Django: cookie,
/// подброшенная с поддомена с длинным Path, приходит первой и не побеждает.
pub fn cookie(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|pair| {
            let (key, value) = pair.split_once('=')?;
            (key.trim() == name).then(|| value.trim().to_string())
        })
        .next_back()
}

/// request.is_secure() за прокси (SECURE_PROXY_SSL_HEADER): первое значение X-Forwarded-Proto равно https.
pub fn is_https(headers: &HeaderMap) -> bool {
    headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.split(',').next().unwrap_or_default().trim() == "https")
}

/// urlsplit(): схема и netloc («хост:порт») адреса; None, если хоста нет («null», мусор).
fn split_url(url: &str) -> Option<(&str, &str)> {
    let (scheme, rest) = url.trim().split_once("://")?;
    let netloc = rest.split(['/', '?', '#']).next().unwrap_or_default();
    (!scheme.is_empty() && !netloc.is_empty()).then_some((scheme, netloc))
}

/// is_same_domain() Django: шаблон «.example.com» подходит к example.com и всем поддоменам.
fn is_same_domain(host: &str, pattern: &str) -> bool {
    let (host, pattern) = (host.to_ascii_lowercase(), pattern.to_ascii_lowercase());
    match pattern.strip_prefix('.') {
        Some(base) => !base.is_empty() && (host.ends_with(&pattern) || host == base),
        None => !pattern.is_empty() && host == pattern,
    }
}

/// Запрос со своего сайта, как CsrfViewMiddleware.process_view в Django. Origin, если есть,
/// равен «схема://Host» этого запроса или одному из DJANGO_CSRF_TRUSTED_ORIGINS (схема тоже
/// сравнивается, «null» не подходит). Без Origin запрос по HTTPS должен нести Referer этого
/// же сайта по https. X-Forwarded-Host не учитывается: USE_X_FORWARDED_HOST в Django выключен.
fn same_site(headers: &HeaderMap, trusted: &[String]) -> bool {
    let host = headers.get(header::HOST).and_then(|v| v.to_str().ok()).unwrap_or_default();
    let secure = is_https(headers);
    if headers.contains_key(header::ORIGIN) {
        // Повторы склеиваются через запятую, как в META Django, и такой Origin ничему не равен.
        let origin = headers.get_all(header::ORIGIN).iter().map(|v| v.to_str().unwrap_or_default()).collect::<Vec<_>>().join(",");
        let scheme = if secure { "https" } else { "http" };
        if !host.is_empty() && origin.eq_ignore_ascii_case(&format!("{scheme}://{host}")) {
            return true;
        }
        if trusted.iter().any(|t| !t.contains('*') && t.eq_ignore_ascii_case(&origin)) {
            return true;
        }
        let Some((origin_scheme, origin_netloc)) = split_url(&origin) else { return false };
        return trusted.iter().filter(|t| t.contains('*')).filter_map(|t| split_url(t)).any(|(scheme, netloc)| {
            scheme.eq_ignore_ascii_case(origin_scheme) && is_same_domain(origin_netloc, netloc.trim_start_matches('*'))
        });
    }
    if !secure {
        return true;
    }
    // _check_referer: без Referer, с http-адресом или с чужим хостом отказ.
    let referer = headers.get(header::REFERER).and_then(|v| v.to_str().ok()).unwrap_or_default();
    let Some((scheme, netloc)) = split_url(referer) else { return false };
    if !scheme.eq_ignore_ascii_case("https") {
        return false;
    }
    trusted
        .iter()
        .filter_map(|t| split_url(t))
        .any(|(_, trusted_netloc)| is_same_domain(netloc, trusted_netloc.trim_start_matches('*')))
        || is_same_domain(netloc, host)
}

/// Подпись сессии к паролю пользователя.
pub fn auth_hash(secret: &str, password_hash: &str) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(format!("ombor.session.{secret}").as_bytes()).expect("ключ любой длины");
    mac.update(password_hash.as_bytes());
    hex::encode(mac.finalize().into_bytes())
}

fn valid_csrf(token: &str) -> bool {
    token.len() == 32 && token.bytes().all(|b| b.is_ascii_alphanumeric())
}

impl<S> FromRequestParts<S> for Web
where
    S: Send + Sync,
    AppState: axum::extract::FromRef<S>,
{
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        use axum::extract::FromRef;
        let state = AppState::from_ref(state);
        let peer = parts.extensions.get::<ConnectInfo<SocketAddr>>().map(|c| c.0);
        let mut web = Web {
            state,
            method: parts.method.clone(),
            path: parts.uri.path().to_string(),
            query: parts.uri.query().unwrap_or_default().to_string(),
            headers: parts.headers.clone(),
            peer,
            user: None,
            session_key: None,
            session: SessionData::default(),
            csrf_token: String::new(),
            set_cookies: Vec::new(),
        };
        match cookie(&parts.headers, CSRF_COOKIE).filter(|t| valid_csrf(t)) {
            Some(token) => web.csrf_token = token,
            None => {
                web.csrf_token = auth::random_key(32);
                let secure = if web.state.config.environment.is_secure() { "; Secure" } else { "" };
                web.set_cookies.push(format!("{CSRF_COOKIE}={}; Path=/; Max-Age=31449600; SameSite=Lax{secure}", web.csrf_token));
            }
        }
        if let Some(key) = cookie(&parts.headers, SESSION_COOKIE).filter(|k| !k.is_empty() && k.len() <= 40) {
            web.load_session(key).await.map_err(|e| e.into_response())?;
        }
        Ok(web)
    }
}

impl Web {
    async fn load_session(&mut self, key: String) -> AppResult<()> {
        let secret = self.state.config.secret_key.clone();
        let ip = self.ip();
        let agent = self.user_agent();
        let lookup = key.clone();
        let found = self
            .state
            .db
            .run(move |conn| {
                let now = time::now();
                let row: Option<(String, Moment)> = django_session::table
                    .filter(django_session::session_key.eq(&lookup))
                    .filter(django_session::expire_date.gt(now))
                    .select((django_session::session_data, django_session::expire_date))
                    .first(conn)
                    .optional()?;
                let Some((raw, _)) = row else { return Ok(None) };
                let data: SessionData = serde_json::from_str(&raw).unwrap_or_default();
                let mut user = None;
                if let Some(user_id) = data.user_id {
                    let found: Option<User> = users_user::table.find(user_id).select(User::as_select()).first(conn).optional()?;
                    // get_user() Django: неактивный или удалённый просто не вошёл, а у активного
                    // подпись от другого пароля завершает сессию (flush), и запись о ней уходит
                    // со страницы «Сессии».
                    if let Some(found) = found.filter(|u| u.is_active) {
                        let signed = data
                            .auth_hash
                            .as_deref()
                            .is_some_and(|hash| auth_hash(&secret, &found.password).as_bytes().ct_eq(hash.as_bytes()).into());
                        if !signed {
                            conn.transaction(|conn| end_sessions(conn, std::slice::from_ref(&lookup)))?;
                            return Ok(None);
                        }
                        user = Some(found);
                    }
                }
                if let Some(user) = &user {
                    track(conn, &lookup, user.id, ip, &agent, now)?;
                }
                Ok(Some((data, user)))
            })
            .await?;
        if let Some((data, user)) = found {
            // Выбранный пользователем язык важнее cookie и браузера (вне кабинета ничего не меняет).
            if let Some(user) = &user {
                crate::i18n::adopt(&user.language);
            }
            self.session_key = Some(key);
            self.session = data;
            self.user = user;
            if self.user.is_none() && self.session.user_id.is_some() {
                // Пароль сменили или вход отключили: сессия больше не действует.
                self.session.user_id = None;
                self.session.auth_hash = None;
            }
        } else {
            self.expire_cookie(SESSION_COOKIE);
        }
        Ok(())
    }

    pub fn ip(&self) -> Option<IpNet> {
        auth::ip_of(&self.headers, self.peer)
    }

    pub fn client_ip(&self) -> String {
        auth::client_ip(&self.headers, self.peer)
    }

    pub fn user_agent(&self) -> String {
        self.headers.get(header::USER_AGENT).and_then(|v| v.to_str().ok()).unwrap_or_default().chars().take(300).collect()
    }

    /// Путь с параметрами, как request.get_full_path().
    pub fn full_path(&self) -> String {
        if self.query.is_empty() { self.path.clone() } else { format!("{}?{}", self.path, self.query) }
    }

    /// Параметры строки запроса (последнее значение побеждает, как QueryDict.get).
    pub fn param(&self, name: &str) -> Option<String> {
        form_urlencoded::parse(self.query.as_bytes()).filter(|(k, _)| k == name).map(|(_, v)| v.into_owned()).last()
    }

    pub fn params(&self, name: &str) -> Vec<String> {
        form_urlencoded::parse(self.query.as_bytes()).filter(|(k, _)| k == name).map(|(_, v)| v.into_owned()).collect()
    }

    fn secure_flag(&self) -> &'static str {
        if self.state.config.environment.is_secure() { "; Secure" } else { "" }
    }

    fn expire_cookie(&mut self, name: &str) {
        let secure = self.secure_flag();
        self.set_cookies.push(format!("{name}=; Path=/; Max-Age=0; HttpOnly; SameSite=Lax{secure}"));
    }

    /// request.is_secure(): запрос пришёл по HTTPS (по заголовку прокси).
    pub fn is_secure(&self) -> bool {
        is_https(&self.headers)
    }

    /// Проверка CSRF для POST в порядке Django: сначала источник (Origin, без него на HTTPS
    /// Referer), потом токен формы или заголовка, равный cookie.
    pub fn check_csrf(&self, form_token: Option<&str>) -> AppResult<()> {
        if !same_site(&self.headers, &self.state.config.csrf_trusted_origins) {
            return Err(AppError::Forbidden("Проверка CSRF не пройдена: запрос с чужого сайта.".into()));
        }
        let sent = form_token
            .map(str::to_string)
            .or_else(|| self.headers.get(CSRF_HEADER).and_then(|v| v.to_str().ok()).map(str::to_string))
            .unwrap_or_default();
        let cookie_token = cookie(&self.headers, CSRF_COOKIE).unwrap_or_default();
        let matches: bool = !cookie_token.is_empty() && sent.as_bytes().ct_eq(cookie_token.as_bytes()).into();
        if !matches {
            return Err(AppError::Forbidden("Проверка CSRF не пройдена. Обновите страницу и попробуйте снова.".into()));
        }
        Ok(())
    }

    /// Вход: новая сессия (старая удаляется), запись о сессии и last_login.
    pub async fn login(&mut self, user: &User) -> AppResult<()> {
        // Как rotate_token в django.contrib.auth.login: токен CSRF, подложенный до входа, после
        // входа не действует.
        self.csrf_token = auth::random_key(32);
        let secure_flag = self.secure_flag();
        self.set_cookies.push(format!("{CSRF_COOKIE}={}; Path=/; Max-Age=31449600; SameSite=Lax{secure_flag}", self.csrf_token));
        let old = self.session_key.take();
        let key = auth::random_key(32);
        let mut data = SessionData {
            user_id: Some(user.id),
            auth_hash: Some(auth_hash(&self.state.config.secret_key, &user.password)),
            messages: std::mem::take(&mut self.session.messages),
            extra: Default::default(),
        };
        data.extra.clear();
        let raw = serde_json::to_string(&data).map_err(|e| AppError::Internal(e.into()))?;
        let (user_id, ip, agent, new_key) = (user.id, self.ip(), self.user_agent(), key.clone());
        self.state
            .db
            .tx(move |conn| {
                if let Some(old) = old {
                    end_sessions(conn, &[old])?;
                }
                let now = time::now();
                diesel::insert_into(django_session::table)
                    .values((
                        django_session::session_key.eq(&new_key),
                        django_session::session_data.eq(&raw),
                        django_session::expire_date.eq(now + SESSION_AGE),
                    ))
                    .execute(conn)?;
                track(conn, &new_key, user_id, ip, &agent, now)?;
                diesel::update(users_user::table.find(user_id)).set(users_user::last_login.eq(Some(now))).execute(conn)?;
                Ok(())
            })
            .await?;
        let secure = self.secure_flag();
        self.set_cookies.push(format!(
            "{SESSION_COOKIE}={key}; Path=/; Max-Age={}; HttpOnly; SameSite=Lax{secure}",
            SESSION_AGE.num_seconds()
        ));
        self.session_key = Some(key);
        self.session = data;
        self.user = Some(user.clone());
        crate::i18n::adopt(&user.language);
        Ok(())
    }

    /// После [`rekey`]: браузер получает новый ключ сессии, остаток запроса идёт с новыми данными.
    /// Атрибуты cookie те же, что при входе.
    pub fn use_key(&mut self, key: String, data: SessionData) {
        let secure = self.secure_flag();
        self.set_cookies.push(format!(
            "{SESSION_COOKIE}={key}; Path=/; Max-Age={}; HttpOnly; SameSite=Lax{secure}",
            SESSION_AGE.num_seconds()
        ));
        self.session_key = Some(key);
        self.session = data;
    }

    /// Выход: сессия удаляется вместе с записью о ней.
    pub async fn logout(&mut self) -> AppResult<()> {
        if let Some(key) = self.session_key.take() {
            self.state.db.tx(move |conn| Ok(end_sessions(conn, &[key])?)).await?;
        }
        self.user = None;
        self.session = SessionData::default();
        self.expire_cookie(SESSION_COOKIE);
        Ok(())
    }

    /// Сохраняет данные сессии. Без сессии (гость) сообщения теряются, как и в Django без cookie.
    pub async fn save_session(&mut self) -> AppResult<()> {
        let Some(key) = self.session_key.clone() else { return Ok(()) };
        let raw = serde_json::to_string(&self.session).map_err(|e| AppError::Internal(e.into()))?;
        self.state
            .db
            .run(move |conn| {
                diesel::update(django_session::table.find(&key)).set(django_session::session_data.eq(&raw)).execute(conn)?;
                Ok(())
            })
            .await
    }

    /// messages.success / messages.error: покажется на следующей странице.
    pub async fn message(&mut self, level: &str, text: impl Into<String>) -> AppResult<()> {
        self.session.messages.push(Message { level: level.into(), text: text.into() });
        self.save_session().await
    }

    /// Забирает сообщения для показа.
    pub async fn take_messages(&mut self) -> AppResult<Vec<Message>> {
        if self.session.messages.is_empty() {
            return Ok(Vec::new());
        }
        let messages = std::mem::take(&mut self.session.messages);
        self.save_session().await?;
        Ok(messages)
    }

    /// Добавляет к ответу cookie, выставленные за время запроса.
    pub fn finish(&self, response: impl IntoResponse) -> Response {
        let mut response = response.into_response();
        for value in &self.set_cookies {
            if let Ok(value) = HeaderValue::from_str(value) {
                response.headers_mut().append(header::SET_COOKIE, value);
            }
        }
        response
    }

    /// Перенаправление 302, как HttpResponseRedirect в Django (axum Redirect::to отвечает 303).
    pub fn redirect(&self, to: &str) -> Response {
        self.finish((StatusCode::FOUND, [(header::LOCATION, to.to_string())]))
    }

    /// Страница входа с возвратом сюда (redirect_to_login).
    pub fn redirect_to_login(&self, login_url: &str) -> Response {
        let next: String = form_urlencoded::byte_serialize(self.full_path().as_bytes()).collect();
        self.redirect(&format!("{login_url}?next={next}"))
    }

    /// Рендер шаблона с общим контекстом: user, csrf_token, messages, request.
    pub async fn render(&mut self, name: &str, context: minijinja::Value) -> Response {
        let messages = match self.take_messages().await {
            Ok(messages) => messages,
            Err(e) => return self.finish(e),
        };
        let common = minijinja::context! {
            csrf_token => self.csrf_token.clone(),
            messages => minijinja::Value::from(minijinja::value::Serde(&messages)),
            request => minijinja::context! { path => self.path.clone(), full_path => self.full_path(), query => self.query.clone() },
            app_name => self.state.config.app_name.clone(),
        };
        let merged = minijinja::context! { ..context, ..common };
        match templates::render(name, merged) {
            Ok(html) => self.finish(axum::response::Html(html)),
            Err(e) => {
                tracing::error!(template = name, error = %e, "ошибка шаблона");
                self.finish((StatusCode::INTERNAL_SERVER_ERROR, "Ошибка на сервере."))
            }
        }
    }

    /// Страница с кодом ответа (403, 404).
    pub async fn render_status(&mut self, status: StatusCode, name: &str, context: minijinja::Value) -> Response {
        let mut response = self.render(name, context).await;
        *response.status_mut() = status;
        response
    }
}

/// Заводит или освежает запись о сессии браузера (users.sessions.track в Django).
pub fn track(conn: &mut PgConnection, key: &str, user_id: i64, ip: Option<IpNet>, agent: &str, now: Moment) -> QueryResult<()> {
    let seen: Option<Moment> = users_websession::table
        .filter(users_websession::session_id.eq(key))
        .select(users_websession::last_seen)
        .first(conn)
        .optional()?;
    match seen {
        None => {
            diesel::insert_into(users_websession::table)
                .values((
                    users_websession::session_id.eq(key),
                    users_websession::user_id.eq(user_id),
                    users_websession::ip.eq(ip),
                    users_websession::user_agent.eq(agent),
                    users_websession::created_at.eq(now),
                    users_websession::last_seen.eq(now),
                ))
                .execute(conn)?;
        }
        Some(seen) if now - seen > TOUCH_EVERY => {
            diesel::update(users_websession::table.filter(users_websession::session_id.eq(key)))
                .set((users_websession::last_seen.eq(now), users_websession::ip.eq(ip)))
                .execute(conn)?;
        }
        Some(_) => {}
    }
    Ok(())
}

/// Завершает сессии кабинета по ключам: при следующем запросе браузер попадёт на вход.
/// Внешние ключи Django проверяются в конце транзакции, поэтому порядок удаления свободный.
pub fn end_sessions(conn: &mut PgConnection, keys: &[String]) -> QueryResult<usize> {
    if keys.is_empty() {
        return Ok(0);
    }
    diesel::delete(users_websession::table.filter(users_websession::session_id.eq_any(keys))).execute(conn)?;
    diesel::delete(django_session::table.filter(django_session::session_key.eq_any(keys))).execute(conn)
}

/// cycle_key() Django в транзакции вызывающего: те же данные сессии под новым ключом, старый
/// ключ больше не действует (копия cookie, снятая раньше, его не переживёт). Запись о сессии
/// кабинета переезжает на новый ключ, поэтому время входа на странице «Сессии» остаётся.
/// Браузеру новый ключ отдаёт [`Web::use_key`].
pub fn rekey(conn: &mut PgConnection, old: &str, new: &str, data: &SessionData) -> AppResult<()> {
    let raw = serde_json::to_string(data).map_err(|e| AppError::Internal(e.into()))?;
    diesel::insert_into(django_session::table)
        .values((
            django_session::session_key.eq(new),
            django_session::session_data.eq(&raw),
            django_session::expire_date.eq(time::now() + SESSION_AGE),
        ))
        .execute(conn)?;
    diesel::update(users_websession::table.filter(users_websession::session_id.eq(old)))
        .set(users_websession::session_id.eq(new))
        .execute(conn)?;
    diesel::delete(django_session::table.filter(django_session::session_key.eq(old))).execute(conn)?;
    Ok(())
}

/// Все сессии кабинета пользователя (смена пароля, отключение входа).
pub fn end_user_sessions(conn: &mut PgConnection, user_id: i64) -> QueryResult<usize> {
    let keys: Vec<String> =
        users_websession::table.filter(users_websession::user_id.eq(user_id)).select(users_websession::session_id).load(conn)?;
    end_sessions(conn, &keys)
}

/// Удаляет сессии не нашего формата: их подписал Django до перехода на этот сервер. Войти по
/// ним нельзя, а записи о них висели бы на странице «Сессии» живыми до двух недель.
/// Наши данные всегда JSON-объект («{»), подписанные Django так не начинаются.
pub fn end_foreign_sessions(conn: &mut PgConnection) -> QueryResult<usize> {
    let keys: Vec<String> = django_session::table
        .filter(django_session::session_data.not_like("{%"))
        .select(django_session::session_key)
        .load(conn)?;
    end_sessions(conn, &keys)
}

/// Удаляет просроченные сессии (clearsessions в Django). Запускается раз в сутки.
pub fn clear_expired(conn: &mut PgConnection) -> QueryResult<usize> {
    let now = time::now();
    let keys: Vec<String> =
        django_session::table.filter(django_session::expire_date.le(now)).select(django_session::session_key).load(conn)?;
    end_sessions(conn, &keys)
}

/// «Chrome, Windows» из строки User-Agent.
pub fn describe_agent(agent: &str) -> String {
    const BROWSERS: &[(&str, &str)] = &[
        ("YaBrowser/", "Яндекс Браузер"),
        ("Edg", "Edge"),
        ("OPR/", "Opera"),
        ("Firefox/", "Firefox"),
        ("FxiOS/", "Firefox"),
        ("Chrome/", "Chrome"),
        ("CriOS/", "Chrome"),
        ("Safari/", "Safari"),
    ];
    // iPhone и Android раньше macOS и Linux: их строки содержат и то и другое.
    const SYSTEMS: &[(&str, &str)] = &[
        ("Windows", "Windows"),
        ("Android", "Android"),
        ("iPhone", "iPhone"),
        ("iPad", "iPad"),
        ("Mac OS X", "macOS"),
        ("CrOS", "ChromeOS"),
        ("Linux", "Linux"),
    ];
    let browser = BROWSERS.iter().find(|(mark, _)| agent.contains(mark)).map(|(_, name)| *name).unwrap_or("Браузер");
    match SYSTEMS.iter().find(|(mark, _)| agent.contains(mark)) {
        Some((_, system)) => format!("{browser}, {system}"),
        None => browser.to_string(),
    }
}

/// Записи о сессиях кабинета пользователя, живые сейчас.
pub fn live_web_sessions(conn: &mut PgConnection, user_ids: &[i64]) -> QueryResult<Vec<WebSession>> {
    users_websession::table
        .inner_join(django_session::table)
        .filter(users_websession::user_id.eq_any(user_ids))
        .filter(django_session::expire_date.gt(time::now()))
        .select(WebSession::as_select())
        .order(users_websession::last_seen.desc())
        .load(conn)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agents_are_described_like_django() {
        let chrome =
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0 Safari/537.36";
        assert_eq!(describe_agent(chrome), "Chrome, Windows");
        let iphone =
            "Mozilla/5.0 (iPhone; CPU iPhone OS 17_0 like Mac OS X) AppleWebKit/605.1.15 Version/17.0 Mobile/15E148 Safari/604.1";
        assert_eq!(describe_agent(iphone), "Safari, iPhone");
        assert_eq!(describe_agent(""), "Браузер");
    }

    #[test]
    fn cookies_are_found_by_name() {
        let mut headers = HeaderMap::new();
        headers.insert(header::COOKIE, "a=1; sessionid=abc; csrftoken=xyz".parse().unwrap());
        assert_eq!(cookie(&headers, "sessionid").as_deref(), Some("abc"));
        assert_eq!(cookie(&headers, "csrftoken").as_deref(), Some("xyz"));
        assert_eq!(cookie(&headers, "none"), None);
        // Повтор: побеждает последний, как parse_cookie в Django.
        headers.insert(header::COOKIE, "csrftoken=tossed; a=1; csrftoken = real ".parse().unwrap());
        assert_eq!(cookie(&headers, "csrftoken").as_deref(), Some("real"));
    }

    fn request(pairs: &[(&str, &str)]) -> HeaderMap {
        let mut headers = HeaderMap::new();
        for (name, value) in pairs {
            headers.append(axum::http::HeaderName::from_bytes(name.as_bytes()).unwrap(), value.parse().unwrap());
        }
        headers
    }

    #[test]
    fn csrf_source_is_checked_like_django() {
        let none: &[String] = &[];
        let host = ("host", "shop.uz");
        let https = ("x-forwarded-proto", "https");
        // Свой Origin: схема и хост этого запроса (с портом, как в Host).
        assert!(same_site(&request(&[host, ("origin", "http://shop.uz")]), none));
        assert!(same_site(&request(&[host, https, ("origin", "https://shop.uz")]), none));
        assert!(same_site(&request(&[("host", "10.0.0.5:8010"), ("origin", "http://10.0.0.5:8010")]), none));
        assert!(!same_site(&request(&[("host", "10.0.0.5"), ("origin", "http://10.0.0.5:8010")]), none));
        // null, чужой хост, другая схема, X-Forwarded-Host и повтор Origin не проходят.
        assert!(!same_site(&request(&[host, ("origin", "null")]), none));
        assert!(!same_site(&request(&[host, ("origin", "https://evil.example")]), none));
        assert!(!same_site(&request(&[host, https, ("origin", "http://shop.uz")]), none));
        assert!(!same_site(&request(&[host, ("x-forwarded-host", "evil.example"), ("origin", "http://evil.example")]), none));
        assert!(!same_site(&request(&[host, ("origin", "http://shop.uz"), ("origin", "http://shop.uz")]), none));
        // Доверенные адреса: точно или поддомены по «*», схема должна совпасть.
        let trusted = vec!["https://admin.shop.uz".to_string(), "https://*.ombor.uz".to_string()];
        assert!(same_site(&request(&[host, ("origin", "https://admin.shop.uz")]), &trusted));
        assert!(same_site(&request(&[host, ("origin", "https://a.ombor.uz")]), &trusted));
        assert!(same_site(&request(&[host, ("origin", "https://ombor.uz")]), &trusted));
        assert!(!same_site(&request(&[host, ("origin", "http://a.ombor.uz")]), &trusted));
        assert!(!same_site(&request(&[host, ("origin", "https://evilombor.uz")]), &trusted));
        // Без Origin по http ничего не нужно, по https нужен Referer этого сайта по https.
        assert!(same_site(&request(&[host]), none));
        assert!(!same_site(&request(&[host, https]), none));
        assert!(same_site(&request(&[host, https, ("referer", "https://shop.uz/places/")]), none));
        assert!(!same_site(&request(&[host, https, ("referer", "http://shop.uz/places/")]), none));
        assert!(!same_site(&request(&[host, https, ("referer", "https://evil.example/")]), none));
        assert!(!same_site(&request(&[host, https, ("referer", "garbage")]), none));
        assert!(same_site(&request(&[host, https, ("referer", "https://b.ombor.uz/x")]), &trusted));
        assert!(same_site(&request(&[host, ("x-forwarded-proto", " https , http"), ("referer", "https://shop.uz/")]), none));
        assert!(!is_https(&request(&[("x-forwarded-proto", "http, https")])));
    }
}
