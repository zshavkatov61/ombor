//! API кассы и программы склада: HTTP /api/v1/ и WebSocket /ws/kassa/ (apps/api в Django).
//!
//! Касса не меняется, поэтому ответы повторяют Django и DRF: те же коды, поля JSON в том же
//! порядке, те же тексты. Оба канала идут через одну функцию [`dispatch`]: HTTP-запрос и
//! сообщение сокета превращаются в [`Call`], а ответ [`Reply`] уже по-разному упаковывается.
//! Так правила двух каналов не могут разойтись, как и в Django, где сокет вызывал те же view.
//!
//! Порядок проверок как у DRF: сначала вход по токену (401), потом метод (405), потом сам
//! обработчик (там проверка «только магазин / только склад» и разбор тела). Раньше всех
//! только слишком большое тело (413): его не читают и не разбирают (см. [`budget`]).
//!
//! Язык: касса шлёт Accept-Language (ru, en, uz, uz-Cyrl, uz-new) с каждым запросом и при
//! рукопожатии сокета. Тексты ответа (error, detail, подписи *_label, ошибки записей обмена)
//! переводятся в [`dispatch`] для обоих каналов; без заголовка — по-русски, как раньше.

pub mod auth;
pub mod budget;
pub mod drf;
pub mod realtime;
pub mod views;

use std::net::SocketAddr;
use std::sync::Arc;

use axum::Router;
use axum::body::{Bytes, HttpBody};
use axum::extract::{ConnectInfo, Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, get};
use serde_json::{Value, json};

use crate::app::{AppState, BODY_LIMIT};
use crate::auth::limits::Limits;
use crate::config::Config;
use crate::error::AppError;
use crate::i18n::{self, Locale};
use budget::Ticket;

pub const PREFIX: &str = "/api/v1/";

/// Тело открытых адресов (вход, проверка обновления): касса шлёт меньше килобайта, а
/// больший предел дал бы любому без токена занимать память сервера.
pub const OPEN_BODY_LIMIT: usize = 16 * 1024;

pub fn router() -> Router<AppState> {
    Router::new().route("/api/v1/{*path}", any(http)).route("/ws/kassa/", get(realtime::socket))
}

/// Что сделать с перемещением: transfers/<id>/receive или transfers/<id>/cancel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Receive,
    Cancel,
}

/// Адрес API (api/urls.py).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Route {
    Login,
    Logout,
    Catalog,
    Stock,
    Sync,
    KassaUpdate,
    Transfers,
    /// id как в адресе (только цифры): число из него получается при поиске, как в Django.
    TransferAction(String, Action),
    Receipts,
    Suppliers,
    Products,
    /// Минимальный остаток товара в месте программы: products/<id>/minimum. В Django не было.
    Minimum(i64),
    /// Удаление товара программой склада: products/<id>/remove. GET — можно ли и что будет,
    /// POST убирает. В Django не было.
    ProductRemove(i64),
    /// Оприходование и списание из программы. В Django такого адреса не было.
    Adjustments,
    /// Профиль вошедшего в программу. В Django такого адреса не было.
    Profile,
    /// Смена своего пароля из программы. В Django такого адреса не было.
    Password,
}

const GET: &[&str] = &["GET"];
const POST: &[&str] = &["POST"];
const GET_POST: &[&str] = &["GET", "POST"];

impl Route {
    /// Разрешённые методы (@api_view), OPTIONS разрешён всегда.
    pub fn methods(&self) -> &'static [&'static str] {
        match self {
            Route::Catalog | Route::Stock | Route::KassaUpdate | Route::Suppliers | Route::Profile => GET,
            Route::Transfers | Route::Receipts | Route::Adjustments | Route::ProductRemove(_) => GET_POST,
            Route::Login
            | Route::Logout
            | Route::Sync
            | Route::TransferAction(..)
            | Route::Products
            | Route::Minimum(_)
            | Route::Password => POST,
        }
    }

    /// Открытые адреса: authentication_classes([]) и permission_classes([]).
    pub fn is_open(&self) -> bool {
        matches!(self, Route::Login | Route::KassaUpdate)
    }

    /// Заголовок Allow. У DRF порядок случайный (множество), здесь постоянный.
    pub fn allow(&self) -> &'static str {
        match self.methods() {
            GET => "GET, OPTIONS",
            POST => "POST, OPTIONS",
            _ => "GET, POST, OPTIONS",
        }
    }

    /// Имя и описание для ответа на OPTIONS (SimpleMetadata: имя view и его docstring).
    fn about(&self) -> (&'static str, &'static str) {
        match self {
            Route::Login => ("Login", ""),
            Route::Logout => ("Logout", "Касса выходит: сервер забывает её сессию."),
            Route::Catalog => ("Catalog", "Изменения каталога с прошлого раза. Без cursor отдаёт весь каталог."),
            Route::Stock => ("Stock", "Остатки своего места, а магазину ещё и подключённых складов, одним ответом."),
            Route::Sync => ("Sync", "Смены и чеки с кассы. Ошибка в одном чеке не мешает принять остальные."),
            Route::KassaUpdate => (
                "Kassa Update",
                "Обновление для updater-а Tauri: 204, если обновлять нечего.\n\nОткрыт без входа: экран входа тоже \
                 проверяет обновления. Установщик кассы не секрет,\nа подменить его нельзя: касса проверяет подпись нашим \
                 ключом.",
            ),
            Route::Transfers => ("Transfers", ""),
            Route::TransferAction(..) => ("Transfer Action", ""),
            Route::Receipts => {
                ("Receipts", "Приходы склада. POST проводит приход со сканера; повтор с тем же uuid вернёт уже проведённый.")
            }
            Route::Suppliers => ("Suppliers", ""),
            Route::Products => {
                ("Products", "Новый товар по штрихкоду, которого нет в каталоге. Остальное можно дополнить в кабинете.")
            }
            Route::Minimum(_) => {
                ("Minimum", "Минимальный остаток товара в месте программы. Задаёт менеджер места или руководитель компании.")
            }
            Route::ProductRemove(_) => {
                ("Product Remove", "Убирает товар из касс и складов. Подтверждает менеджер склада или руководитель компании.")
            }
            Route::Adjustments => (
                "Adjustments",
                "Оприходование и списание в программе. Остаток меняет менеджер места: за другого вошедшего он вводит \
                 свой логин и пароль. Повтор с тем же uuid вернёт уже проведённое.",
            ),
            Route::Profile => ("Profile", "Кто вошёл в программу: имя, роль, место, компьютер и когда вошёл."),
            Route::Password => {
                ("Password", "Смена своего пароля. Остальные сессии программы и кабинета завершаются, эта остаётся.")
            }
        }
    }
}

/// Адрес внутри /api/v1/ без строки запроса. Сравнение точное, как у resolve() в Django:
/// без вариантов со слэшем на конце.
pub fn resolve(path: &str) -> Option<Route> {
    let route = match path {
        "login" => Route::Login,
        "logout" => Route::Logout,
        "catalog" => Route::Catalog,
        "stock" => Route::Stock,
        "sync" => Route::Sync,
        "kassa/update" => Route::KassaUpdate,
        "transfers" => Route::Transfers,
        "receipts" => Route::Receipts,
        "suppliers" => Route::Suppliers,
        "products" => Route::Products,
        "adjustments" => Route::Adjustments,
        "profile" => Route::Profile,
        "password" => Route::Password,
        _ if path.starts_with("products/") => {
            let (pk, action) = path.strip_prefix("products/")?.split_once('/')?;
            if !pk.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            // Число больше i64 — такого товара точно нет; пустой номер не число.
            let pk: i64 = pk.parse().ok()?;
            match action {
                "minimum" => Route::Minimum(pk),
                "remove" => Route::ProductRemove(pk),
                _ => return None,
            }
        }
        _ => {
            // ^transfers/(?P<pk>\d+)/(?P<action>receive|cancel)$
            let rest = path.strip_prefix("transfers/")?;
            let (pk, action) = rest.split_once('/')?;
            if pk.is_empty() || !pk.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let action = match action {
                "receive" => Action::Receive,
                "cancel" => Action::Cancel,
                _ => return None,
            };
            Route::TransferAction(pk.to_string(), action)
        }
    };
    Some(route)
}

/// Тело запроса.
#[derive(Clone, Debug)]
pub enum Body {
    /// Тело HTTP как пришло. Разбирается, только когда обработчику нужны данные (request.data).
    Http(Bytes),
    /// Тело из сообщения сокета: уже JSON (Django заново сериализовал его и разбирал обратно).
    Socket(Value),
}

/// Запрос к API из любого канала.
#[derive(Debug)]
pub struct Call {
    /// Метод в верхнем регистре, как request.method.
    pub method: String,
    pub route: Route,
    /// Строка запроса без «?» (QUERY_STRING), ещё не раскодированная.
    pub query: String,
    /// Заголовки запроса, у сокета — заголовки рукопожатия.
    pub headers: HeaderMap,
    pub peer: Option<SocketAddr>,
    pub body: Body,
    /// Место тела в бюджете памяти: освобождается вместе с ним.
    pub budget: Ticket,
}

impl Call {
    /// request.GET.get(name): последнее значение параметра, раскодированное как QueryDict.
    pub fn param(&self, name: &str) -> Option<String> {
        form_urlencoded::parse(self.query.as_bytes()).filter(|(key, _)| key == name).map(|(_, value)| value.into_owned()).last()
    }
}

/// Ответ API: статус и тело JSON (None — пустое тело, например 204).
#[derive(Clone, Debug, PartialEq)]
pub struct Reply {
    pub status: StatusCode,
    pub body: Option<Value>,
    /// WWW-Authenticate: Token. DRF ставит его только на отказ при проверке входа, а не на
    /// любой ответ 401 (неверный пароль при входе кассы идёт без него).
    pub challenge: bool,
}

impl Reply {
    pub fn json(status: StatusCode, body: Value) -> Reply {
        Reply { status, body: Some(body), challenge: false }
    }

    pub fn ok(body: Value) -> Reply {
        Reply::json(StatusCode::OK, body)
    }

    /// error() из api/views.py: {"error": текст}.
    pub fn error(status: StatusCode, message: impl Into<String>) -> Reply {
        Reply::json(status, json!({"error": message.into()}))
    }

    pub fn empty(status: StatusCode) -> Reply {
        Reply { status, body: None, challenge: false }
    }

    /// Ошибка обработчика в ответ. Ошибки сервера пишутся в журнал.
    pub fn from_error(error: AppError) -> Reply {
        error.log();
        let challenge = matches!(error, AppError::Unauthorized(_));
        let (status, body) = error.api_parts();
        Reply { status, body: Some(body), challenge }
    }

    /// Тексты ответа на языке кассы (i18n::localize_json); у русского ничего не меняется.
    /// sync: ответ обмена чеками, где ошибки записей лежат по их uuid.
    pub fn localize(mut self, locale: Locale, sync: bool) -> Reply {
        if let Some(body) = &mut self.body {
            i18n::localize_json(locale, body, sync);
        }
        self
    }

    /// Ответ HTTP с заголовками, которые ставили DRF и middleware Django.
    fn into_http(self, route: &Route, locale: Locale) -> Response {
        let mut response = match &self.body {
            Some(body) => {
                let mut response = (self.status, drf::render(body)).into_response();
                response.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
                response
            }
            // Пустой ответ DRF отдаёт без Content-Type.
            None => self.status.into_response(),
        };
        let headers = response.headers_mut();
        if self.challenge {
            headers.insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Token"));
        }
        headers.insert(header::VARY, HeaderValue::from_static("Accept, Accept-Language, Cookie, origin"));
        headers.insert(header::ALLOW, HeaderValue::from_static(route.allow()));
        headers.insert(header::CONTENT_LANGUAGE, HeaderValue::from_static(locale.code()));
        response
    }
}

/// Что нужно обработчикам кроме базы.
#[derive(Clone)]
pub struct Context {
    pub config: Arc<Config>,
    pub limits: Arc<Limits>,
}

/// Выполняет запрос любого канала. Работа с базой идёт в одном потоке spawn_blocking и на
/// одном соединении без общей транзакции: каждая запись фиксируется сама, как autocommit
/// Django, а транзакции открывают те места, где в Django был transaction.atomic.
pub async fn dispatch(state: &AppState, call: Call) -> Reply {
    let (locale, sync) = (i18n::from_api(&call.headers), call.route == Route::Sync);
    answer(state, call).await.localize(locale, sync)
}

async fn answer(state: &AppState, call: Call) -> Reply {
    let context = Context { config: state.config.clone(), limits: state.limits.clone() };
    // Вход считает пароль (PBKDF2) без соединения с базой: иначе поток входов с выдуманными
    // логинами занял бы весь пул, и кассы не смогли бы ни отправить чеки, ни взять остатки.
    // Остальные методы входа (OPTIONS, 405) идут общим путём.
    if call.route == Route::Login && call.method == "POST" {
        return views::login(state, &context, call).await;
    }
    // Изменение остатка, минимум и удаление товара за другого вошедшего считают пароль менеджера,
    // тоже без соединения.
    if matches!(call.route, Route::Adjustments | Route::Minimum(_) | Route::ProductRemove(_)) && call.method == "POST" {
        return views::adjust(state, &context, call).await;
    }
    // Смена пароля считает старый и новый пароль, тоже без соединения.
    if call.route == Route::Password && call.method == "POST" {
        return views::change_password(state, &context, call).await;
    }
    match state.db.run(move |conn| Ok(views::handle(conn, &context, &call))).await {
        Ok(reply) => reply,
        Err(error) => Reply::from_error(error),
    }
}

/// Вход HTTP: путь раскодируется, как это делает сервер ASGI перед resolve() в Django.
async fn http(State(state): State<AppState>, request: Request) -> Response {
    let peer = request.extensions().get::<ConnectInfo<SocketAddr>>().map(|info| info.0);
    let (parts, body) = request.into_parts();
    let path = percent_encoding::percent_decode_str(parts.uri.path()).decode_utf8_lossy().into_owned();
    let Some(route) = path.strip_prefix(PREFIX).and_then(resolve) else {
        return not_found();
    };
    let open = route.is_open();
    let limit = if open { OPEN_BODY_LIMIT } else { BODY_LIMIT };
    // Content-Length больше предела: тело даже не читается.
    let declared = body.size_hint().upper().map(|size| usize::try_from(size).unwrap_or(usize::MAX));
    if declared.is_some_and(|size| size > limit) {
        return too_large();
    }
    // Тела адресов со входом читаются до проверки токена, поэтому память под них общая и
    // ограничена; без длины в заголовке место берётся под самое большое тело. nginx отдаёт
    // тело целиком и сразу (proxy_request_buffering), так что место занято недолго.
    let mut ticket = if open { Ticket::default() } else { budget::body(declared.unwrap_or(limit)).await };
    let body = match axum::body::to_bytes(body, limit).await {
        Ok(body) => body,
        Err(_) => return too_large(),
    };
    let mut call = Call {
        method: parts.method.as_str().to_uppercase(),
        route: route.clone(),
        query: parts.uri.query().unwrap_or_default().to_string(),
        headers: parts.headers,
        peer,
        body: Body::Http(body),
        budget: Ticket::default(),
    };
    // Место под разбор занимается до соединения с базой: тело разберёт обработчик, если до
    // этого дойдёт. Тело открытого адреса маленькое, его разбор бюджета не требует.
    if !open {
        match budget::parse(drf::parse_cost(&call)).await {
            Some(parse) => ticket.add(parse),
            None => return too_large(),
        }
    }
    call.budget = ticket;
    let locale = i18n::from_api(&call.headers);
    dispatch(&state, call).await.into_http(&route, locale)
}

/// Нет такого адреса API: тот же ответ, что у общего fallback в app.rs.
fn not_found() -> Response {
    (StatusCode::NOT_FOUND, "Страница не найдена").into_response()
}

/// Тело больше предела или его разбор не поместится в память: 413 без тела.
fn too_large() -> Response {
    StatusCode::PAYLOAD_TOO_LARGE.into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routes_match_django_urls_exactly() {
        assert_eq!(resolve("login"), Some(Route::Login));
        assert_eq!(resolve("kassa/update"), Some(Route::KassaUpdate));
        assert_eq!(resolve("transfers/12/receive"), Some(Route::TransferAction("12".into(), Action::Receive)));
        assert_eq!(resolve("transfers/007/cancel"), Some(Route::TransferAction("007".into(), Action::Cancel)));
        assert_eq!(resolve("adjustments"), Some(Route::Adjustments));
        assert_eq!((Route::Adjustments.methods(), Route::Adjustments.allow()), (GET_POST, "GET, POST, OPTIONS"));
        assert!(!Route::Adjustments.is_open());
        assert_eq!((resolve("profile"), Route::Profile.allow()), (Some(Route::Profile), "GET, OPTIONS"));
        assert_eq!((resolve("password"), Route::Password.allow()), (Some(Route::Password), "POST, OPTIONS"));
        assert!(!Route::Profile.is_open() && !Route::Password.is_open());
        for path in [
            "login/",
            "",
            "stock/",
            "adjustments/",
            "adjustments/1",
            "transfers/",
            "transfers/x/receive",
            "transfers//cancel",
            "transfers/1/ship",
            "transfers/1/receive/",
            "profile/",
            "password/",
        ] {
            assert_eq!(resolve(path), None, "{path}");
        }
    }

    #[test]
    fn query_params_take_the_last_value() {
        let call = Call {
            method: "GET".into(),
            route: Route::Catalog,
            query: "cursor=a+b&cursor=2026-12-14T09%3A38%3A48%2B00%3A00%7C5".into(),
            headers: HeaderMap::new(),
            peer: None,
            body: Body::Socket(json!({})),
            budget: Ticket::default(),
        };
        assert_eq!(call.param("cursor").as_deref(), Some("2026-12-14T09:38:48+00:00|5"));
        assert_eq!(call.param("none"), None);
    }
}
