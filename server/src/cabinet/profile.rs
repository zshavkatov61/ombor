//! Профиль вошедшего в кабинет: кто он, откуда вошёл и смена своего пароля. В Django такой
//! страницы не было.
//!
//! Смена пароля по правилам PasswordChangeForm: старый пароль, новый дважды, валидаторы с
//! логином; неверный старый пароль считается неудачным входом (общий счёт со входом). Эта
//! сессия остаётся и получает новый ключ (update_session_auth_hash), остальные сессии кабинета
//! и программ пользователя завершаются (domain::profile).

use axum::body::Bytes;
use axum::response::Response;
use diesel::prelude::*;
use minijinja::Value;
use minijinja::value::Serde;
use serde::Serialize;

use super::common::{self, ANY_ROLE, Cab, found, render, say, server_error};
use super::forms::{self, Field, Form, Widget};
use crate::auth::{self, limits, password, validators};
use crate::domain::profile::{self, Keep, MAX_PASSWORD};
use crate::domain::sessions;
use crate::error::AppResult;
use crate::models::WebSession;
use crate::schema::users_websession;
use crate::time::Moment;
use crate::web::{self, Web};

const CHANGED: &str = "Пароль изменён. Другие ваши сессии в кабинете и в программе завершены: там нужно войти с новым паролем.";

/// PasswordChangeForm: поля в том же порядке и с теми же подписями.
fn password_form() -> Form {
    Form::new(vec![
        Field::new("old_password", "Старый пароль", Widget::Password).attr("autocomplete", "current-password"),
        Field::new("new_password1", "Новый пароль", Widget::Password)
            .help(forms::PASSWORD_HELP)
            .attr("autocomplete", "new-password"),
        Field::new("new_password2", "Подтверждение нового пароля", Widget::Password).attr("autocomplete", "new-password"),
    ])
}

/// Что показать о вошедшем и этой сессии.
#[derive(Serialize)]
struct Facts {
    name: String,
    role_label: &'static str,
    /// Начало этой сессии, браузер и адрес (запись о сессии кабинета).
    since: Option<Moment>,
    browser: String,
    ip: String,
    /// Последний вход в кабинет из любого браузера.
    last_login: Option<Moment>,
    /// Другие живые сессии: кабинет в других браузерах и программы.
    others: usize,
}

/// /profile/: все роли кабинета. POST меняет пароль.
pub async fn profile(mut web: Web, body: Bytes) -> Response {
    let cab = match common::enter(&mut web, &body, "profile", ANY_ROLE).await {
        Ok(cab) => cab,
        Err(response) => return response,
    };
    let mut form = password_form();
    if cab.is_post {
        match change(&mut web, &cab, &mut form).await {
            Ok(true) => {
                say(&mut web, "success", CHANGED).await;
                return found(&web, "/profile/");
            }
            Ok(false) => {}
            Err(e) => return server_error(&web, e),
        }
    }
    let (user, key) = (cab.user.clone(), web.session_key.clone());
    let role_label = profile::role_label(&cab.user, cab.location.as_ref());
    let facts = web
        .state
        .db
        .run(move |conn| {
            let here: Option<WebSession> = match &key {
                Some(key) => users_websession::table
                    .filter(users_websession::session_id.eq(key))
                    .select(WebSession::as_select())
                    .first(conn)
                    .optional()?,
                None => None,
            };
            let web_others =
                web::live_web_sessions(conn, &[user.id])?.into_iter().filter(|s| Some(&s.session_id) != key.as_ref()).count();
            // Как на странице «Сессии»: программы только на включённых компьютерах.
            let app_others = sessions::app_sessions(conn, &user)?.into_iter().filter(|t| t.user.id == user.id).count();
            Ok(Facts {
                name: user.name.clone(),
                role_label,
                since: here.as_ref().map(|s| s.created_at),
                browser: here.as_ref().map(|s| web::describe_agent(&s.user_agent)).unwrap_or_default(),
                ip: here.as_ref().map(|s| auth::show_ip(&s.ip)).unwrap_or_default(),
                last_login: user.last_login,
                others: web_others + app_others,
            })
        })
        .await;
    match facts {
        Ok(facts) => {
            let page = minijinja::context! { facts => Value::from(Serde(&facts)), form => form.value() };
            render(&mut web, &cab, "cabinet/profile.html", page).await
        }
        Err(e) => server_error(&web, e),
    }
}

/// Проверяет форму и меняет пароль. true — пароль изменён, иначе ошибки уже в форме.
async fn change(web: &mut Web, cab: &Cab, form: &mut Form) -> AppResult<bool> {
    form.bind(&cab.post);
    // Пароли без strip(), как поля пароля Django; длиннее предела не считаются (domain::profile).
    let old = form.field("old_password").clean_text(Some(MAX_PASSWORD), false);
    let first = form.field("new_password1").clean_text(Some(MAX_PASSWORD), false);
    let second = form.field("new_password2").clean_text(Some(MAX_PASSWORD), false);
    let user = &cab.user;
    let (ip, limits) = (web.client_ip(), web.state.limits.clone());
    // Как у входа: заблокированный логин отказывает до проверки пароля.
    if limits.is_blocked(&ip, &user.username) {
        form.non_field_errors.push(limits::MESSAGE.into());
        return Ok(false);
    }
    if let Some(old) = old {
        let encoded = user.password.clone();
        if auth::hashing(move || password::verify(&old, &encoded)).await? {
            limits.reset(&ip, &user.username);
        } else {
            limits.note_failure(&ip, &user.username);
            form.field("old_password").error(profile::WRONG_OLD);
        }
    }
    // SetPasswordMixin: несовпадение — ошибка повтора; валидаторы смотрят повтор, если он без ошибок.
    let second = match (first, second) {
        (Some(first), Some(second)) if first != second => {
            form.field("new_password2").error(profile::MISMATCH);
            None
        }
        (_, second) => second,
    };
    if let Some(second) = &second {
        for problem in validators::validate(second, Some(&user.username)) {
            form.field("new_password2").error(problem);
        }
    }
    let Some(new) = second.filter(|_| !form.has_errors()) else { return Ok(false) };
    let fresh = auth::hashing(move || password::make(&new)).await?;
    // update_session_auth_hash: эта сессия подписана новым паролем и переезжает на новый ключ
    // в той же транзакции, где меняется пароль и завершаются остальные сессии.
    let mut data = web.session.clone();
    data.auth_hash = Some(web::auth_hash(&web.state.config.secret_key, &fresh));
    let (current, key) = (web.session_key.clone(), auth::random_key(32));
    let (target, signed, new_key) = (user.clone(), data.clone(), key.clone());
    let saved = web
        .state
        .db
        .tx(move |conn| {
            let Some(saved) = profile::save_password(conn, &target, &fresh, Keep::Web(current.as_deref()))? else {
                return Ok(None);
            };
            if let Some(old) = &current {
                web::rekey(conn, old, &new_key, &signed)?;
            }
            Ok(Some(saved))
        })
        .await?;
    let Some(saved) = saved else {
        // Пароль сменили, пока считался хэш: введённый старый пароль уже не текущий.
        form.field("old_password").error(profile::WRONG_OLD);
        return Ok(false);
    };
    if web.session_key.is_some() {
        web.use_key(key, data);
    }
    web.user = Some(saved);
    Ok(true)
}
