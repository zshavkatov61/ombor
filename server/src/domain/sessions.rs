//! Сессии: вход в кабинет из браузера (WebSession) и вход кассы (DeviceToken), users/sessions.py.
//!
//! Компания видит и завершает сессии всех своих аккаунтов и касс, склад и магазин только свои.
//! Запись и проверка сессий браузера живут в web/, выдача токенов касс — в api/.

use diesel::pg::Pg;
use diesel::prelude::*;

use crate::error::AppResult;
use crate::events;
use crate::models::{Device, DeviceToken, Location, User, WebSession};
use crate::schema::{companies_device, companies_location, django_session, users_devicetoken, users_user, users_websession};
use crate::{time, web};

/// Сессия программы (кассы или склада) с компьютером, его местом и кассиром.
#[derive(Debug, Clone)]
pub struct AppSession {
    pub token: DeviceToken,
    pub device: Device,
    pub location: Location,
    pub user: User,
}

/// Сессии программы, которые видит пользователь: только включённые компьютеры и активные входы.
/// Порядок по id (в Django не задан, страница сессий сортирует сама).
pub fn app_sessions(conn: &mut PgConnection, user: &User) -> AppResult<Vec<AppSession>> {
    let Some(company_id) = user.company_id else {
        // device.location.company_id не бывает пустым.
        return Ok(Vec::new());
    };
    let mut query = users_devicetoken::table
        .inner_join(companies_device::table.inner_join(companies_location::table))
        .inner_join(users_user::table)
        .filter(companies_location::company_id.eq(company_id))
        .filter(companies_device::is_active.eq(true))
        .filter(users_user::is_active.eq(true))
        .into_boxed::<Pg>();
    if !user.is_company() {
        query = query.filter(companies_device::location_id.nullable().eq(user.location_id));
    }
    let rows: Vec<(DeviceToken, Device, Location, User)> = query
        .order(users_devicetoken::id.asc())
        .select((DeviceToken::as_select(), Device::as_select(), Location::as_select(), User::as_select()))
        .load(conn)?;
    Ok(rows.into_iter().map(|(token, device, location, user)| AppSession { token, device, location, user }).collect())
}

/// Завершает сессии касс: касса попросит войти заново, неотправленные чеки останутся в ней.
/// Каждой удалённой сессии уходит denied (post_delete в Django). Возвращает число удалённых.
pub fn end_app(conn: &mut PgConnection, token_ids: &[i64]) -> AppResult<usize> {
    if token_ids.is_empty() {
        return Ok(0);
    }
    conn.transaction(|conn| {
        let deleted: Vec<i64> = diesel::delete(users_devicetoken::table.filter(users_devicetoken::id.eq_any(token_ids)))
            .returning(users_devicetoken::id)
            .get_results(conn)?;
        for id in &deleted {
            events::notify_session_ended(conn, *id)?;
        }
        Ok(deleted.len())
    })
}

/// После смены пароля или отключения входа: все сессии кабинета и касс пользователя.
pub fn end_everywhere(conn: &mut PgConnection, user: &User) -> AppResult<()> {
    conn.transaction(|conn| {
        web::end_user_sessions(conn, user.id)?;
        let tokens: Vec<i64> =
            users_devicetoken::table.filter(users_devicetoken::user_id.eq(user.id)).select(users_devicetoken::id).load(conn)?;
        end_app(conn, &tokens)?;
        Ok(())
    })
}

/// Сессия кабинета с пользователем и его местом (у аккаунта компании места нет).
#[derive(Debug, Clone)]
pub struct WebSessionRow {
    pub session: WebSession,
    pub user: User,
    pub location: Option<Location>,
}

/// Живые сессии кабинета, которые видит пользователь. Порядок по id (в Django не задан).
pub fn web_sessions(conn: &mut PgConnection, user: &User) -> AppResult<Vec<WebSessionRow>> {
    let mut query = users_websession::table
        .inner_join(django_session::table)
        .inner_join(users_user::table.left_join(companies_location::table))
        .filter(users_user::is_active.eq(true))
        .filter(django_session::expire_date.gt(time::now()))
        .into_boxed::<Pg>();
    query = match user.company_id {
        Some(company_id) => query.filter(users_user::company_id.eq(company_id)),
        // filter(user__company_id=None) в Django: пользователи без компании.
        None => query.filter(users_user::company_id.is_null()),
    };
    if !user.is_company() {
        query = match user.location_id {
            Some(location_id) => query.filter(users_user::location_id.eq(location_id)),
            None => query.filter(users_user::location_id.is_null()),
        };
    }
    let rows: Vec<(WebSession, User, Option<Location>)> = query
        .order(users_websession::id.asc())
        .select((WebSession::as_select(), User::as_select(), Option::<Location>::as_select()))
        .load(conn)?;
    Ok(rows.into_iter().map(|(session, user, location)| WebSessionRow { session, user, location }).collect())
}

/// Завершает сессии кабинета по ключам (end_web): браузер попадёт на страницу входа.
/// Возвращает число ключей, как Django.
pub fn end_web(conn: &mut PgConnection, keys: &[String]) -> AppResult<usize> {
    conn.transaction(|conn| {
        web::end_sessions(conn, keys)?;
        Ok(keys.len())
    })
}
