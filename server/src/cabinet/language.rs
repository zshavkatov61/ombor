//! Выбор языка кабинета (в Django такого не было): переключатель на странице входа, в блоке
//! пользователя в меню и в профиле. Выбор запоминается в cookie (страницы до входа) и у
//! вошедшего в users_user.language, поэтому язык едет с ним в другой браузер.

use axum::body::Bytes;
use axum::extract::Request;
use axum::http::{HeaderValue, Method, header};
use axum::middleware::Next;
use axum::response::Response;
use diesel::prelude::*;

use super::common::{self, found};
use super::pyfmt;
use crate::i18n::{self, Locale};
use crate::schema::users_user;
use crate::web::Web;

/// Год: выбор языка не должен теряться между визитами.
const COOKIE_AGE: i64 = 365 * 24 * 3600;

/// Каждый запрос кабинета идёт со своим языком: cookie, Accept-Language, иначе русский.
/// Выбор вошедшего пользователя уточняет его при чтении сессии (Web).
pub async fn with_language(request: Request, next: Next) -> Response {
    let start = i18n::from_browser(request.headers());
    let (mut response, locale) = i18n::scope(start, async {
        let response = next.run(request).await;
        (response, i18n::current())
    })
    .await;
    response.headers_mut().entry(header::CONTENT_LANGUAGE).or_insert(HeaderValue::from_static(locale.code()));
    response
}

/// /language/: только POST с CSRF. language — код языка, next — куда вернуться.
pub async fn language(web: Web, body: Bytes) -> Response {
    let post = match common::read_post(&web, &body) {
        Ok(post) => post,
        Err(response) => return response,
    };
    if web.method != Method::POST {
        return common::not_allowed(&web, "POST");
    }
    let next = post.get("next").unwrap_or_default();
    let host = web.headers.get(header::HOST).and_then(|v| v.to_str().ok()).unwrap_or_default().to_string();
    let to = if pyfmt::is_safe_redirect(next, &host, web.is_secure()) { next.to_string() } else { "/".into() };
    let Some(locale) = post.get("language").and_then(Locale::parse) else {
        return found(&web, &to);
    };
    if let Some(user) = &web.user {
        let (id, code) = (user.id, locale.code());
        let saved = web
            .state
            .db
            .run(move |conn| Ok(diesel::update(users_user::table.find(id)).set(users_user::language.eq(code)).execute(conn)?))
            .await;
        if let Err(e) = saved {
            return common::server_error(&web, e);
        }
    }
    let mut response = found(&web, &to);
    let secure = if web.state.config.environment.is_secure() { "; Secure" } else { "" };
    let cookie = format!("{}={}; Path=/; Max-Age={COOKIE_AGE}; SameSite=Lax{secure}", i18n::COOKIE, locale.code());
    if let Ok(value) = HeaderValue::from_str(&cookie) {
        response.headers_mut().append(header::SET_COOKIE, value);
    }
    response
}
