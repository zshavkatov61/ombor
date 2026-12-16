//! Вход: пароли Django, токены касс, защита от перебора, адрес клиента.

pub mod limits;
pub mod password;
pub mod validators;

use std::net::{IpAddr, SocketAddr};
use std::sync::OnceLock;

use axum::http::HeaderMap;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use diesel::prelude::*;
use ipnet::IpNet;
use rand::RngCore;
use sha2::{Digest, Sha256};

use crate::db::Db;
use crate::error::{AppError, AppResult};
use crate::models::User;
use crate::schema::{users_user, users_useremail};

diesel::define_sql_function!(fn upper(x: diesel::sql_types::Text) -> diesel::sql_types::Text);

/// authenticate() Django (ModelBackend + get_by_natural_key): логин или подтверждённая почта,
/// пароль, активный пользователь. Пароль считается долго (PBKDF2), поэтому вызывать в db.run.
pub fn authenticate(conn: &mut PgConnection, username: &str, password: &str) -> QueryResult<Option<User>> {
    let found = find_user(conn, username)?;
    match check_password(found, password) {
        Some((user, fresh)) => finish_login(conn, user, fresh),
        None => Ok(None),
    }
}

/// То же без соединения из пула на время PBKDF2: пользователь читается в db.run, пароль
/// считается в отдельном потоке (одновременно не больше, чем ядер), новый хэш пишется
/// отдельным запросом. Поток входов тогда не занимает соединения, нужные кассам и кабинету.
pub async fn authenticate_pooled(db: &Db, username: &str, password: &str) -> AppResult<Option<User>> {
    let name = username.to_string();
    let found = db.run(move |conn| Ok(find_user(conn, &name)?)).await?;
    let password = password.to_string();
    let checked = hashing(move || check_password(found, &password)).await?;
    match checked {
        Some((user, fresh)) => db.run(move |conn| Ok(finish_login(conn, user, fresh)?)).await,
        None => Ok(None),
    }
}

/// Работа с PBKDF2 (проверка или новый хэш) в отдельном потоке, одновременно не больше, чем
/// ядер, и без соединения из пула: его ждут кассы и кабинет.
pub async fn hashing<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> AppResult<T> {
    let _slot = hashing_slots().acquire().await.map_err(|e| AppError::Internal(e.into()))?;
    tokio::task::spawn_blocking(work).await.map_err(|e| AppError::Internal(anyhow::anyhow!("подсчёт пароля прервался: {e}")))
}

/// Сколько паролей считается одновременно: PBKDF2 занимает ядро целиком.
fn hashing_slots() -> &'static tokio::sync::Semaphore {
    static SLOTS: OnceLock<tokio::sync::Semaphore> = OnceLock::new();
    SLOTS.get_or_init(|| tokio::sync::Semaphore::new(std::thread::available_parallelism().map_or(2, |n| n.get())))
}

/// get_by_natural_key: сначала подтверждённая почта (если в логине «@»), потом логин.
fn find_user(conn: &mut PgConnection, username: &str) -> QueryResult<Option<User>> {
    // Нулевой байт Postgres не принимает (ошибка базы и 500 на каждую попытку): такого
    // логина нет, попытка считается неудачной, как любая другая.
    if username.contains('\0') {
        return Ok(None);
    }
    if username.contains('@') {
        // Только подтверждённая почта: неподтверждённую мог добавить кто угодно.
        let by_email = users_user::table
            .inner_join(users_useremail::table)
            .filter(upper(users_useremail::email).eq(upper(username)))
            .filter(users_useremail::is_verified.eq(true))
            .select(User::as_select())
            .order(users_user::id)
            .first(conn)
            .optional()?;
        if by_email.is_some() {
            return Ok(by_email);
        }
    }
    users_user::table.filter(users_user::username.eq(username)).select(User::as_select()).first(conn).optional()
}

/// Проверка пароля, без базы. Возвращает пользователя и новый хэш, если старый пора пересчитать.
fn check_password(user: Option<User>, password: &str) -> Option<(User, Option<String>)> {
    let Some(user) = user else {
        // Как Django: на несуществующий логин тратим столько же времени, сколько на проверку пароля.
        let _ = password::make(password);
        return None;
    };
    if !password::verify(password, &user.password) {
        return None;
    }
    let fresh = password::needs_rehash(&user.password).then(|| password::make(password));
    Some((user, fresh))
}

/// Как check_password(setter) в Django: хэш со старым числом итераций или старым алгоритмом
/// пересчитывается при удачном входе (другие сессии кабинета при этом завершаются, как и в
/// Django: их подпись была от старого хэша). Потом проверка, что вход не отключён.
fn finish_login(conn: &mut PgConnection, mut user: User, fresh: Option<String>) -> QueryResult<Option<User>> {
    if let Some(fresh) = fresh {
        // Только если пароль не сменили, пока считался хэш: новый пароль не затирается старым.
        let saved = diesel::update(users_user::table.find(user.id).filter(users_user::password.eq(&user.password)))
            .set(users_user::password.eq(&fresh))
            .execute(conn)?;
        if saved == 1 {
            user.password = fresh;
        }
    }
    Ok(user.is_active.then_some(user))
}

/// sha256 токена в hex: в базе хранится только он.
pub fn hash_token(token: &str) -> String {
    hex::encode(Sha256::digest(token.as_bytes()))
}

/// secrets.token_urlsafe(32).
pub fn new_token() -> String {
    let mut bytes = [0u8; 32];
    rand::rng().fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

/// Случайная строка из [a-z0-9] (ключ сессии Django: 32 знака).
pub fn random_key(len: usize) -> String {
    const CHARS: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789";
    let mut rng = rand::rng();
    (0..len).map(|_| CHARS[(rng.next_u32() as usize) % CHARS.len()] as char).collect()
}

/// Адрес клиента по правилу шаблона: первый X-Forwarded-For от внешнего прокси, иначе адрес соединения.
pub fn client_ip(headers: &HeaderMap, peer: Option<SocketAddr>) -> String {
    if let Some(forwarded) = headers.get("x-forwarded-for").and_then(|v| v.to_str().ok())
        && let Some(first) = forwarded.split(',').next()
    {
        let first = first.trim();
        if !first.is_empty() {
            return first.to_string();
        }
    }
    peer.map(|p| p.ip().to_string()).unwrap_or_default()
}

/// ip_of(): адрес для столбца inet или None, если это не IP.
pub fn ip_of(headers: &HeaderMap, peer: Option<SocketAddr>) -> Option<IpNet> {
    client_ip(headers, peer).parse::<IpAddr>().ok().map(IpNet::from)
}

/// Адрес из столбца inet без маски: «10.0.0.5».
pub fn show_ip(ip: &Option<IpNet>) -> String {
    ip.map(|net| net.addr().to_string()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_hash_is_hex_sha256() {
        assert_eq!(hash_token("abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        assert_eq!(new_token().len(), 43);
        assert_eq!(random_key(32).len(), 32);
    }

    #[test]
    fn client_ip_prefers_first_forwarded() {
        let mut headers = HeaderMap::new();
        let peer: SocketAddr = "172.18.0.5:5000".parse().unwrap();
        assert_eq!(client_ip(&headers, Some(peer)), "172.18.0.5");
        headers.insert("x-forwarded-for", "203.0.113.7, 10.0.0.1".parse().unwrap());
        assert_eq!(client_ip(&headers, Some(peer)), "203.0.113.7");
        assert_eq!(show_ip(&ip_of(&headers, Some(peer))), "203.0.113.7");
        headers.insert("x-forwarded-for", "not-an-ip".parse().unwrap());
        assert_eq!(ip_of(&headers, Some(peer)), None);
    }
}
