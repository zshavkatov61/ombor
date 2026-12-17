//! Тема кабинета: светлая, тёмная или как в системе. Выбор принадлежит браузеру, а не
//! пользователю, как у кассы: в конторе днём светлая, дома вечером тёмная. Поэтому он лежит
//! только в cookie, без столбца в users_user. Без cookie — как в системе.
//!
//! Тёмные цвета — static/cabinet/dark.css. Страница подключает его с media по выбору
//! (см. media()): тогда браузер сам следит за системной темой, и скрипт для этого не нужен.

use axum::body::Bytes;
use axum::http::{HeaderValue, Method, header};
use axum::response::Response;

use super::common::{self, found};
use super::pyfmt;
use crate::web::Web;

pub const COOKIE: &str = "ombor_theme";

/// Год, как у cookie языка.
const COOKIE_AGE: i64 = 365 * 24 * 3600;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Theme {
    Light,
    Dark,
    System,
}

impl Theme {
    pub fn parse(code: &str) -> Option<Theme> {
        match code {
            "light" => Some(Theme::Light),
            "dark" => Some(Theme::Dark),
            "system" => Some(Theme::System),
            _ => None,
        }
    }

    pub fn code(self) -> &'static str {
        match self {
            Theme::Light => "light",
            Theme::Dark => "dark",
            Theme::System => "system",
        }
    }

    /// Выбор этого браузера. Непонятное значение cookie — как в системе.
    pub fn of(web: &Web) -> Theme {
        crate::web::cookie(&web.headers, COOKIE).and_then(|code| Theme::parse(&code)).unwrap_or(Theme::System)
    }
}

/// /theme/: только POST с CSRF. theme — light, dark или system; next — куда вернуться.
/// Скрипт кабинета меняет тему сразу и шлёт эту же форму в фоне, без скрипта это обычный переход.
pub async fn theme(web: Web, body: Bytes) -> Response {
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
    let Some(theme) = post.get("theme").and_then(Theme::parse) else {
        return found(&web, &to);
    };
    let mut response = found(&web, &to);
    let secure = if web.state.config.environment.is_secure() { "; Secure" } else { "" };
    // «Как в системе» — это отсутствие выбора: cookie стирается.
    let cookie = match theme {
        Theme::System => format!("{COOKIE}=; Path=/; Max-Age=0; SameSite=Lax{secure}"),
        _ => format!("{COOKIE}={}; Path=/; Max-Age={COOKIE_AGE}; SameSite=Lax{secure}", theme.code()),
    };
    if let Ok(value) = HeaderValue::from_str(&cookie) {
        response.headers_mut().append(header::SET_COOKIE, value);
    }
    response
}

#[cfg(test)]
mod tests {
    use super::Theme;

    #[test]
    fn codes_go_both_ways() {
        for theme in [Theme::Light, Theme::Dark, Theme::System] {
            assert_eq!(Theme::parse(theme.code()), Some(theme));
        }
        assert_eq!(Theme::parse("Dark"), None);
        assert_eq!(Theme::parse(""), None);
    }
}
