//! Состояние сервера и маршруты.

use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::extract::{DefaultBodyLimit, FromRef, Request};
use axum::http::{HeaderName, HeaderValue, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use tower_http::catch_panic::CatchPanicLayer;
use tower_http::set_header::SetResponseHeaderLayer;
use tower_http::timeout::TimeoutLayer;
use tower_http::trace::TraceLayer;

use crate::auth::limits::Limits;
use crate::config::Config;
use crate::db::Db;
use crate::events::Hub;

#[derive(Clone)]
pub struct AppState {
    pub db: Db,
    pub config: Arc<Config>,
    pub hub: Arc<Hub>,
    pub limits: Arc<Limits>,
}

impl AppState {
    pub fn new(db: Db, config: Config) -> AppState {
        AppState { db, config: Arc::new(config), hub: Arc::new(Hub::default()), limits: Arc::new(Limits::default()) }
    }
}

/// DATA_UPLOAD_MAX_MEMORY_SIZE в Django; установщик кассы больше, для него админка ставит свой предел.
pub const BODY_LIMIT: usize = 10 * 1024 * 1024;

pub fn router(state: AppState) -> Router {
    crate::web::templates::set_extensions(vec![crate::cabinet::templates, crate::admin::templates]);
    // Запрос дольше минуты обрывается (как timeout у Gunicorn). Админке дано больше: установщик
    // кассы в десятки мегабайт по медленному каналу грузится дольше.
    let timed: Router<AppState> = Router::new()
        .route("/healthcheck/", get(health))
        .route("/static/{*path}", get(crate::web::assets::serve))
        .merge(crate::api::router())
        .merge(crate::cabinet::router())
        .layer(TimeoutLayer::with_status_code(StatusCode::GATEWAY_TIMEOUT, Duration::from_secs(60)));
    let admin =
        crate::admin::router().layer(TimeoutLayer::with_status_code(StatusCode::GATEWAY_TIMEOUT, Duration::from_secs(15 * 60)));
    let mut app =
        timed.merge(admin).fallback(not_found).layer(DefaultBodyLimit::max(BODY_LIMIT)).layer(CatchPanicLayer::custom(|_| {
            tracing::error!("паника в обработчике запроса");
            (StatusCode::INTERNAL_SERVER_ERROR, "Ошибка на сервере.").into_response()
        }));
    if state.config.environment.is_secure() {
        // Внутри заголовков ниже: перенаправление тоже получает nosniff и прочие, как в Django.
        app = app.layer(axum::middleware::from_fn(https_only));
    }
    app.layer(SetResponseHeaderLayer::if_not_present(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff")))
        .layer(SetResponseHeaderLayer::if_not_present(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY")))
        .layer(SetResponseHeaderLayer::if_not_present(
            header::REFERRER_POLICY,
            HeaderValue::from_static("strict-origin-when-cross-origin"),
        ))
        .layer(SetResponseHeaderLayer::if_not_present(
            HeaderName::from_static("cross-origin-opener-policy"),
            HeaderValue::from_static("same-origin"),
        ))
        .layer(TraceLayer::new_for_http())
        .with_state(state)
}

/// SecurityMiddleware в stage и prod (SECURE_SSL_REDIRECT): запрос, который пришёл к прокси не
/// по HTTPS, получает 301 на https:// тот же адрес. Исключения как в Django: /healthcheck/
/// (SECURE_REDIRECT_EXEMPT) и WebSocket кассы (Channels middleware Django не запускал).
/// HSTS только в ответах по HTTPS: по http браузер его всё равно не примет.
async fn https_only(request: Request, next: Next) -> Response {
    let secure = crate::web::is_https(request.headers());
    let path = request.uri().path();
    let exempt = path.trim_start_matches('/').starts_with("healthcheck/") || (path.starts_with("/ws/") && is_websocket(&request));
    if !secure && !exempt {
        let host = request.headers().get(header::HOST).and_then(|v| v.to_str().ok()).unwrap_or_default();
        // get_host() Django: хост не по правилам (пустой, с «/», «@») даёт 400, а не адрес перехода.
        if host.is_empty() || !host.bytes().all(|b| b.is_ascii_alphanumeric() || b".-:[]".contains(&b)) {
            return (StatusCode::BAD_REQUEST, "Bad Request (400)").into_response();
        }
        let location = match request.uri().query() {
            Some(query) if !query.is_empty() => format!("https://{host}{path}?{query}"),
            _ => format!("https://{host}{path}"),
        };
        return (StatusCode::MOVED_PERMANENTLY, [(header::LOCATION, location)]).into_response();
    }
    let mut response = next.run(request).await;
    if secure {
        response
            .headers_mut()
            .entry(header::STRICT_TRANSPORT_SECURITY)
            .or_insert(HeaderValue::from_static("max-age=31536000; includeSubDomains; preload"));
    }
    response
}

fn is_websocket(request: &Request) -> bool {
    request
        .headers()
        .get(header::UPGRADE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.split(',').any(|p| p.trim().eq_ignore_ascii_case("websocket")))
}

impl FromRef<AppState> for Arc<Config> {
    fn from_ref(state: &AppState) -> Self {
        state.config.clone()
    }
}

async fn health() -> Response {
    axum::Json(serde_json::json!({"status": "ok"})).into_response()
}

async fn not_found() -> Response {
    (StatusCode::NOT_FOUND, "Страница не найдена").into_response()
}
