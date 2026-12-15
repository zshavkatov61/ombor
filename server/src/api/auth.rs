//! Вход кассы по токену (api/auth.py): «Authorization: Token <токен>», в базе только sha256.
//!
//! Заголовки читаются как META в Django под ASGI: байты как latin-1, повторы через запятую.

use std::net::SocketAddr;

use axum::http::HeaderMap;
use diesel::prelude::*;

use crate::auth::{hash_token, ip_of, new_token};
use crate::domain::{py, sessions};
use crate::error::{AppError, AppResult};
use crate::models::{Company, Device, DeviceToken, Location, User};
use crate::schema::{companies_company, companies_device, companies_location, users_devicetoken, users_user};
use crate::time;
use crate::web::TOUCH_EVERY;

/// NotAuthenticated у DRF: заголовка с токеном нет вовсе.
pub const NOT_AUTHENTICATED: &str = "Учетные данные не были предоставлены.";
pub const BAD_TOKEN: &str = "Неверный токен.";
pub const SESSION_ENDED: &str = "Сессия кассы завершена. Войдите заново.";
pub const DEVICE_OFF: &str = "Этот компьютер отключили в кабинете компании.";
pub const CLOSED: &str = "Доступ закрыт.";

/// Сессия кассы: токен, компьютер с местом и компанией, кассир.
#[derive(Clone, Debug)]
pub struct Session {
    pub token: DeviceToken,
    pub device: Device,
    pub location: Location,
    pub company: Company,
    pub user: User,
}

/// request.META["HTTP_..."]: все значения заголовка через запятую.
pub fn header(headers: &HeaderMap, name: &str) -> Vec<u8> {
    let mut out = Vec::new();
    for (i, value) in headers.get_all(name).iter().enumerate() {
        if i > 0 {
            out.push(b',');
        }
        out.extend_from_slice(value.as_bytes());
    }
    out
}

/// bytes.decode("latin-1"): каждый байт — один знак.
pub fn latin1(bytes: &[u8]) -> String {
    bytes.iter().map(|&b| char::from(b)).collect()
}

/// bytes.split() без аргументов: по пробельным знакам ASCII, пустые части отбрасываются.
fn split(bytes: &[u8]) -> Vec<&[u8]> {
    bytes.split(|b| matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c)).filter(|part| !part.is_empty()).collect()
}

fn is_token_scheme(part: &[u8]) -> bool {
    part.eq_ignore_ascii_case(b"token")
}

/// check_token(): сессия по заголовку Authorization или текст отказа. Общая для HTTP и сокета.
pub fn check_token(conn: &mut PgConnection, header: &[u8]) -> AppResult<Result<Session, &'static str>> {
    let parts = split(header);
    if parts.len() != 2 || !is_token_scheme(parts[0]) {
        return Ok(Err(BAD_TOKEN));
    }
    // Как в Django: байты как latin-1, а хэш от UTF-8 полученной строки.
    let hash = hash_token(&latin1(parts[1]));
    let found: Option<(DeviceToken, Device, Location, Company, User)> = users_devicetoken::table
        .inner_join(companies_device::table.inner_join(companies_location::table.inner_join(companies_company::table)))
        .inner_join(users_user::table)
        .filter(users_devicetoken::token_hash.eq(hash))
        .order(users_devicetoken::id.asc())
        .select((DeviceToken::as_select(), Device::as_select(), Location::as_select(), Company::as_select(), User::as_select()))
        .first(conn)
        .optional()?;
    let Some((token, device, location, company, user)) = found else {
        return Ok(Err(SESSION_ENDED));
    };
    if !device.is_active {
        return Ok(Err(DEVICE_OFF));
    }
    if !user.is_active || user.location_id != Some(device.location_id) || !location.is_active || !company.is_active {
        return Ok(Err(CLOSED));
    }
    Ok(Ok(Session { token, device, location, company, user }))
}

/// DeviceTokenAuthentication.authenticate(): None — заголовка «Token ...» нет (DRF ответит
/// NotAuthenticated), Err(Unauthorized) — токен не подошёл.
///
/// Отметки «была на связи» пишутся не чаще раза в минуту обычным UPDATE (без событий), а версию
/// касса сообщает в каждом запросе: после обновления она не входит заново.
pub fn authenticate(conn: &mut PgConnection, headers: &HeaderMap, peer: Option<SocketAddr>) -> AppResult<Option<Session>> {
    let value = header(headers, "authorization");
    let parts = split(&value);
    if parts.first().is_none_or(|scheme| !is_token_scheme(scheme)) {
        return Ok(None);
    }
    let mut session = check_token(conn, &value)?.map_err(|text| AppError::Unauthorized(text.into()))?;
    let now = time::now();
    if session.token.last_seen.is_none_or(|seen| now - seen > TOUCH_EVERY) {
        diesel::update(users_devicetoken::table.find(session.token.id))
            .set((users_devicetoken::last_seen.eq(Some(now)), users_devicetoken::ip.eq(ip_of(headers, peer))))
            .execute(conn)?;
    }
    if session.device.last_seen.is_none_or(|seen| now - seen > TOUCH_EVERY) {
        diesel::update(companies_device::table.find(session.device.id))
            .set(companies_device::last_seen.eq(Some(now)))
            .execute(conn)?;
    }
    let version = py::cut(&latin1(&header(headers, "x-kassa-version")), 20);
    if !version.is_empty() && version != session.device.app_version {
        diesel::update(companies_device::table.find(session.device.id))
            .set(companies_device::app_version.eq(&version))
            .execute(conn)?;
        session.device.app_version = version;
    }
    Ok(Some(session))
}

/// issue_token(): прежние сессии этого кассира на этом компьютере удаляются (каждой уходит
/// denied, как post_delete в Django), новая запоминает адрес клиента.
pub fn issue_token(
    conn: &mut PgConnection,
    headers: &HeaderMap,
    peer: Option<SocketAddr>,
    device: &Device,
    user: &User,
) -> AppResult<String> {
    let token = new_token();
    let old: Vec<i64> = users_devicetoken::table
        .filter(users_devicetoken::device_id.eq(device.id))
        .filter(users_devicetoken::user_id.eq(user.id))
        .order(users_devicetoken::id.asc())
        .select(users_devicetoken::id)
        .load(conn)?;
    sessions::end_app(conn, &old)?;
    let now = time::now();
    diesel::insert_into(users_devicetoken::table)
        .values((
            users_devicetoken::device_id.eq(device.id),
            users_devicetoken::user_id.eq(user.id),
            users_devicetoken::token_hash.eq(hash_token(&token)),
            users_devicetoken::ip.eq(ip_of(headers, peer)),
            users_devicetoken::last_seen.eq(Some(now)),
            users_devicetoken::created_at.eq(now),
        ))
        .execute(conn)?;
    Ok(token)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_is_split_like_python_bytes() {
        assert_eq!(split(b"Token abc"), vec![&b"Token"[..], &b"abc"[..]]);
        assert_eq!(split(b"  token\tabc  "), vec![&b"token"[..], &b"abc"[..]]);
        assert_eq!(split(b"Token\x0babc"), vec![&b"Token"[..], &b"abc"[..]]);
        assert!(split(b"   ").is_empty());
        assert!(is_token_scheme(b"TOKEN"));
        assert!(!is_token_scheme(b"Bearer"));
    }

    #[test]
    fn repeated_headers_are_joined_with_comma() {
        let mut headers = HeaderMap::new();
        headers.append("x-kassa-version", "0.2.0".parse().unwrap());
        headers.append("x-kassa-version", "0.3.0".parse().unwrap());
        assert_eq!(header(&headers, "x-kassa-version"), b"0.2.0,0.3.0");
        assert_eq!(header(&headers, "authorization"), b"");
        assert_eq!(latin1(b"caf\xe9"), "café");
    }
}
