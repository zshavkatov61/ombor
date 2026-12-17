//! Кабинет компании: страницы для компании, склада и магазина (backend/apps/cabinet).
//!
//! Адреса, тексты, коды ответов и разметка те же, что у Django. Доступ проверяет
//! [`common::enter`] (декоратор cabinet()), документы проводятся сервисами [`crate::domain`].
//! Неизвестные адреса тоже отвечают страницей 404 кабинета, как handler404 в Django,
//! а адрес без косой черты в конце ведёт на адрес с ней (APPEND_SLASH).

pub mod common;
mod docs;
mod entry;
mod excel;
pub mod filters;
pub mod forms;
mod goods;
mod home;
mod language;
mod places;
mod profile;
pub mod pyfmt;
mod sales;
pub mod seed;
mod sessions;
mod sheets;
mod theme;
pub mod urls;

use axum::Router;
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::any;
use minijinja::Environment;

use crate::app::AppState;
use crate::web::Web;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/", any(home::home))
        .route("/login/", any(entry::login))
        .route("/logout/", any(entry::logout))
        .route("/signup/", any(entry::signup))
        .route("/signup/sent/", any(entry::signup_sent))
        .route("/stock/", any(goods::stock))
        .route("/goods/", any(goods::goods))
        .route("/lookup/", any(goods::lookup))
        .route("/lines/import/", any(excel::lines_import))
        .route("/lines/template/", any(excel::lines_template))
        .route("/products/", any(goods::products))
        .route("/products/new/", any(goods::product_new))
        .route("/products/excel/", any(excel::export))
        .route("/products/import/", any(excel::import))
        .route("/products/{pk}/", any(goods::product_edit))
        .route("/receipts/", any(docs::receipts))
        .route("/receipts/new/", any(docs::receipt_new))
        .route("/receipts/{pk}/", any(docs::receipt_detail))
        .route("/receipts/{pk}/cancel/", any(docs::receipt_cancel))
        .route("/transfers/", any(docs::transfers))
        .route("/transfers/new/", any(docs::transfer_new))
        .route("/transfers/{pk}/", any(docs::transfer_detail))
        .route("/adjustments/", any(docs::adjustments))
        .route("/adjustments/new/{kind}/", any(docs::adjustment_new))
        .route("/adjustments/{pk}/", any(docs::adjustment_detail))
        .route("/sales/", any(sales::sales))
        .route("/sales/{pk}/", any(sales::sale_detail))
        .route("/places/", any(places::places))
        .route("/places/new/{kind}/", any(places::place_new))
        .route("/places/{pk}/", any(places::place_detail))
        .route("/places/users/{pk}/password/", any(places::user_password))
        .route("/places/users/{pk}/toggle/", any(places::user_toggle))
        .route("/places/users/{pk}/manager/", any(places::user_manager))
        .route("/places/devices/{pk}/toggle/", any(places::device_toggle))
        .route("/sessions/", any(sessions::sessions))
        .route("/sessions/end-others/", any(sessions::sessions_others))
        .route("/sessions/{kind}/{pk}/end/", any(sessions::session_end))
        .route("/profile/", any(profile::profile))
        .route("/language/", any(language::language))
        .route("/theme/", any(theme::theme))
        .route("/{*rest}", any(fallback))
        .layer(axum::middleware::from_fn(language::with_language))
}

/// Фильтры и функции шаблонов кабинета.
pub fn templates(env: &mut Environment<'static>) {
    filters::register(env);
    crate::i18n::templates::register(env);
}

/// Адреса, которые больше никто не обработал: APPEND_SLASH или страница 404 кабинета.
async fn fallback(web: Web) -> Response {
    let path = web.path.clone();
    if !path.ends_with('/') {
        let slashed = format!("{path}/");
        if urls::resolve(&slashed).is_some() || slashed == "/healthcheck/" {
            let to = if web.query.is_empty() { slashed } else { format!("{slashed}?{}", web.query) };
            return common::redirect_with(&web, StatusCode::MOVED_PERMANENTLY, &to);
        }
    }
    common::not_found(&web)
}

#[cfg(test)]
mod tests {
    use axum::routing::get;

    use super::*;

    /// Запасной адрес кабинета не мешает адресам других частей: они точнее и побеждают.
    #[test]
    fn catch_all_lives_with_other_parts() {
        let others: Router<AppState> = Router::new()
            .route("/healthcheck/", get(|| async {}))
            .route("/static/{*path}", get(|| async {}))
            .route("/api/v1/{*path}", any(|| async {}))
            .route("/ws/kassa/", get(|| async {}))
            .route("/admin", get(|| async {}))
            .route("/admin/", get(|| async {}))
            .route("/admin/{*path}", get(|| async {}));
        let _ = others.merge(router());
    }
}
