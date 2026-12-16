//! Профиль вошедшего, общий для кабинета и программы: как называется его роль и смена
//! своего пароля.
//!
//! Правила смены как у PasswordChangeForm Django: старый пароль, новый, валидаторы пароля
//! с логином (auth::validators). Неверный старый пароль считается неудачным входом
//! (auth::limits, тот же счёт, что у входа), иначе смену пароля можно было бы использовать
//! для подбора. После смены остальные сессии пользователя в кабинете и в программе
//! завершаются, а та, из которой меняли, остаётся.

use diesel::prelude::*;

use super::{sessions, stock};
use crate::error::AppResult;
use crate::models::{Location, User, role};
use crate::schema::{users_devicetoken, users_user, users_websession};
use crate::web;

/// Тексты PasswordChangeForm Django.
pub const WRONG_OLD: &str = "Ваш старый пароль введен неправильно. Пожалуйста, введите его снова.";
pub const MISMATCH: &str = "Введенные пароли не совпадают.";

/// Пароли длиннее не принимаются: пока считается PBKDF2, они лежат в памяти вне бюджета
/// запросов, а тело к этому времени уже отпущено. Тот же предел, что у пароля менеджера.
pub const MAX_PASSWORD: usize = 4096;

/// Как назвать вошедшего: «Кассир» или «Менеджер» в магазине, «Сотрудник склада» или
/// «Менеджер» на складе, «Компания» у аккаунта компании.
pub fn role_label(user: &User, place: Option<&Location>) -> &'static str {
    let manager = place.is_some_and(|place| stock::is_manager_of(user, place));
    match user.role.as_str() {
        role::COMPANY => "Компания",
        role::STORE | role::WAREHOUSE if manager => "Менеджер",
        role::STORE => "Кассир",
        role::WAREHOUSE => "Сотрудник склада",
        _ => "",
    }
}

/// Какая сессия остаётся после смены пароля: эта сессия кабинета (ключ; без ключа не
/// остаётся ни одна) или эта сессия программы (id токена).
#[derive(Debug, Clone, Copy)]
pub enum Keep<'a> {
    Web(Option<&'a str>),
    App(i64),
}

/// Записывает новый хэш и завершает остальные сессии пользователя: кабинета (браузер попадёт
/// на вход) и программ (каждой уходит denied). None, если пароль сменили, пока считался хэш:
/// введённый старый пароль тогда уже не текущий, а новый не затирает чужую смену.
pub fn save_password(conn: &mut PgConnection, user: &User, fresh: &str, keep: Keep) -> AppResult<Option<User>> {
    conn.transaction(|conn| {
        let saved: Option<User> = diesel::update(users_user::table.find(user.id).filter(users_user::password.eq(&user.password)))
            .set(users_user::password.eq(fresh))
            .returning(User::as_returning())
            .get_result(conn)
            .optional()?;
        let Some(saved) = saved else { return Ok(None) };
        let (web_key, token) = match keep {
            Keep::Web(key) => (key, None),
            Keep::App(id) => (None, Some(id)),
        };
        let keys: Vec<String> = users_websession::table
            .filter(users_websession::user_id.eq(user.id))
            .select(users_websession::session_id)
            .load::<String>(conn)?
            .into_iter()
            .filter(|key| Some(key.as_str()) != web_key)
            .collect();
        web::end_sessions(conn, &keys)?;
        let tokens: Vec<i64> = users_devicetoken::table
            .filter(users_devicetoken::user_id.eq(user.id))
            .order(users_devicetoken::id.asc())
            .select(users_devicetoken::id)
            .load::<i64>(conn)?
            .into_iter()
            .filter(|id| Some(*id) != token)
            .collect();
        sessions::end_app(conn, &tokens)?;
        Ok(Some(saved))
    })
}
