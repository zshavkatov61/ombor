//! Сессии кабинета и касс: список, завершение одной и всех, кроме своей (views/sessions.py).
//!
//! Компания видит сессии всех своих аккаунтов и касс, склад и магазин только свои.
//! Свою сессию кабинета отсюда не завершить: для этого есть «Выйти».

use axum::body::Bytes;
use axum::extract::Path;
use axum::response::Response;
use diesel::prelude::*;
use minijinja::Value;
use minijinja::value::Serde;
use serde::Serialize;

use super::common::{self, ANY_ROLE, Cab, Pager, found, not_allowed, not_found, render, say, server_error};
use super::pyfmt;
use crate::auth;
use crate::domain::sessions::{self, AppSession, WebSessionRow};
use crate::error::AppResult;
use crate::models::{Location, User};
use crate::schema::companies_location;
use crate::time::Moment;
use crate::web::{self, Web};

/// Фильтры страницы: чьи сессии (place: "company" или id места, только у компании) и какие (web, app).
fn filters(cab: &Cab) -> (String, String) {
    let data = if cab.is_post { &cab.post } else { &cab.get };
    let mut place = data.get("place").unwrap_or_default().to_string();
    let kind = data.get("kind").unwrap_or_default().to_string();
    let digits = !place.is_empty() && place.bytes().all(|b| b.is_ascii_digit());
    if !cab.user.is_company() || !(place == "company" || digits) {
        place.clear();
    }
    let kind = if kind == "web" || kind == "app" { kind } else { String::new() };
    (place, kind)
}

/// Сессии, видные пользователю, с учётом фильтров.
fn chosen(conn: &mut PgConnection, user: &User, place: &str, kind: &str) -> AppResult<(Vec<WebSessionRow>, Vec<AppSession>)> {
    let mut web_rows = sessions::web_sessions(conn, user)?;
    let mut app_rows = sessions::app_sessions(conn, user)?;
    if place == "company" {
        web_rows.retain(|row| row.user.location_id.is_none());
        app_rows.clear();
    } else if !place.is_empty() {
        // Число больше bigint не совпадёт ни с одним местом.
        let id = place.parse::<i64>().ok();
        web_rows.retain(|row| id.is_some() && row.user.location_id == id);
        app_rows.retain(|row| Some(row.device.location_id) == id);
    }
    if kind == "web" {
        app_rows.clear();
    } else if kind == "app" {
        web_rows.clear();
    }
    Ok((web_rows, app_rows))
}

/// Назад к списку с теми же фильтрами.
fn back(web: &Web, place: &str, kind: &str) -> Response {
    let pairs: Vec<(String, String)> = [("place", place), ("kind", kind)]
        .into_iter()
        .filter(|(_, v)| !v.is_empty())
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    let query = pyfmt::urlencode(&pairs);
    if query.is_empty() { found(web, "/sessions/") } else { found(web, &format!("/sessions/?{query}")) }
}

#[derive(Serialize)]
struct Row {
    kind: &'static str,
    pk: i64,
    username: String,
    user_name: String,
    place: String,
    what: String,
    version: String,
    ip: String,
    since: Moment,
    seen: Moment,
    current: bool,
}

#[derive(Serialize)]
struct PlaceOption {
    id: i64,
    name: String,
}

pub async fn sessions(mut web: Web, body: Bytes) -> Response {
    let cab = match common::enter(&mut web, &body, "sessions", ANY_ROLE).await {
        Ok(cab) => cab,
        Err(response) => return response,
    };
    let (place, kind) = filters(&cab);
    let (user, company_id, current, get) = (cab.user.clone(), cab.company.id, web.session_key.clone(), cab.get.clone());
    let (page_place, page_kind) = (place.clone(), kind.clone());
    let outcome = web
        .state
        .db
        .run(move |conn| {
            let (web_rows, app_rows) = chosen(conn, &user, &place, &kind)?;
            let mut rows: Vec<Row> = web_rows
                .into_iter()
                .map(|s| Row {
                    kind: "web",
                    pk: s.session.id,
                    username: s.user.username.clone(),
                    user_name: s.user.name.clone(),
                    place: s.location.map(|l| l.name).unwrap_or_default(),
                    what: web::describe_agent(&s.session.user_agent),
                    version: String::new(),
                    ip: auth::show_ip(&s.session.ip),
                    since: s.session.created_at,
                    seen: s.session.last_seen,
                    current: current.as_deref() == Some(s.session.session_id.as_str()),
                })
                .collect();
            rows.extend(app_rows.into_iter().map(|t| Row {
                kind: "app",
                pk: t.token.id,
                username: t.user.username.clone(),
                user_name: t.user.name.clone(),
                what: if t.location.is_store() {
                    format!("Касса «{name}»", name = t.device.name)
                } else {
                    format!("Программа склада «{name}»", name = t.device.name)
                },
                place: t.location.name.clone(),
                version: t.device.app_version.clone(),
                ip: auth::show_ip(&t.token.ip),
                since: t.token.created_at,
                seen: t.token.last_seen.unwrap_or(t.token.created_at),
                current: false,
            }));
            // Своя сессия первой, остальные по последней активности (сортировка устойчивая).
            rows.sort_by(|a, b| (!a.current).cmp(&!b.current).then(b.seen.cmp(&a.seen)));
            let others = rows.iter().filter(|r| !r.current).count();
            let places: Vec<Location> = if user.is_company() {
                companies_location::table
                    .filter(companies_location::company_id.eq(company_id))
                    .order((companies_location::name.asc(), companies_location::id.asc()))
                    .select(Location::as_select())
                    .load(conn)?
            } else {
                Vec::new()
            };
            let option = |p: &Location| PlaceOption { id: p.id, name: p.name.clone() };
            let warehouses: Vec<PlaceOption> = places.iter().filter(|p| p.is_warehouse()).map(option).collect();
            let stores: Vec<PlaceOption> = places.iter().filter(|p| p.is_store()).map(option).collect();
            let pager = Pager::new(rows.len() as i64, get.get("page"));
            Ok(minijinja::context! {
                page => Value::from(Serde(&pager.slice(rows))),
                warehouses => Value::from(Serde(&warehouses)),
                stores => Value::from(Serde(&stores)),
                others => others,
            })
        })
        .await;
    match outcome {
        Ok(page) => {
            let page = minijinja::context! { place => page_place, kind => page_kind, ..page };
            render(&mut web, &cab, "cabinet/sessions.html", page).await
        }
        Err(e) => server_error(&web, e),
    }
}

/// Что сделала форма завершения: текст сообщения или «не найдено».
enum Ended {
    Missing,
    Message(&'static str, String),
}

/// Завершить одну сессию: кассы (её попросят войти заново) или чужую сессию кабинета.
pub async fn session_end(mut web: Web, Path((kind, pk)): Path<(String, String)>, body: Bytes) -> Response {
    if !matches!(kind.as_str(), "web" | "app") {
        return not_found(&web);
    }
    let Some(pk) = common::pk(&pk) else { return not_found(&web) };
    let cab = match common::enter(&mut web, &body, "sessions_end", ANY_ROLE).await {
        Ok(cab) => cab,
        Err(response) => return response,
    };
    if !cab.is_post {
        return not_allowed(&web, "POST");
    }
    let (place, kind_filter) = filters(&cab);
    let (user, current) = (cab.user.clone(), web.session_key.clone());
    let outcome = web
        .state
        .db
        .run(move |conn| {
            if kind == "app" {
                let Some(token) = sessions::app_sessions(conn, &user)?.into_iter().find(|t| t.token.id == pk) else {
                    return Ok(Ended::Missing);
                };
                sessions::end_app(conn, &[token.token.id])?;
                return Ok(Ended::Message(
                    "success",
                    format!(
                        "Сессия кассы «{name}» завершена. Кассир войдёт заново, чеки на кассе не пропадут.",
                        name = token.device.name
                    ),
                ));
            }
            let Some(target) = sessions::web_sessions(conn, &user)?.into_iter().find(|s| s.session.id == pk) else {
                return Ok(Ended::Missing);
            };
            if current.as_deref() == Some(target.session.session_id.as_str()) {
                return Ok(Ended::Message("error", "Это ваша сессия. Чтобы её закончить, нажмите «Выйти».".into()));
            }
            sessions::end_web(conn, std::slice::from_ref(&target.session.session_id))?;
            Ok(Ended::Message("success", format!("Сессия «{login}» завершена.", login = target.user.username)))
        })
        .await;
    match outcome {
        Ok(Ended::Missing) => not_found(&web),
        Ok(Ended::Message(level, text)) => {
            say(&mut web, level, text).await;
            back(&web, &place, &kind_filter)
        }
        Err(e) => server_error(&web, e),
    }
}

/// Завершить все сессии в списке, кроме своей.
pub async fn sessions_others(mut web: Web, body: Bytes) -> Response {
    let cab = match common::enter(&mut web, &body, "sessions_others", ANY_ROLE).await {
        Ok(cab) => cab,
        Err(response) => return response,
    };
    if !cab.is_post {
        return not_allowed(&web, "POST");
    }
    let (place, kind) = filters(&cab);
    let (user, current) = (cab.user.clone(), web.session_key.clone());
    let (filter_place, filter_kind) = (place.clone(), kind.clone());
    let outcome = web
        .state
        .db
        .run(move |conn| {
            let (web_rows, app_rows) = chosen(conn, &user, &filter_place, &filter_kind)?;
            let keys: Vec<String> = web_rows
                .into_iter()
                .map(|s| s.session.session_id)
                .filter(|key| current.as_deref() != Some(key.as_str()))
                .collect();
            let tokens: Vec<i64> = app_rows.iter().map(|t| t.token.id).collect();
            conn.transaction(|conn| Ok(sessions::end_web(conn, &keys)? + sessions::end_app(conn, &tokens)?))
        })
        .await;
    match outcome {
        Ok(count) => {
            let text = if count > 0 {
                format!("Завершено сессий: {count}.")
            } else {
                "Других сессий нет.".into()
            };
            say(&mut web, "success", text).await;
            back(&web, &place, &kind)
        }
        Err(e) => server_error(&web, e),
    }
}
