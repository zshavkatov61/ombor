//! Вход и выход, смена своего пароля и пароля пользователя администратором.

use std::collections::HashMap;

use axum::extract::Request;
use axum::http::{HeaderValue, header};
use axum::response::Response;
use diesel::prelude::*;

use super::forms::{FormData, REQUIRED};
use super::log::{self, Sub};
use super::{Ctx, Redirects, crumb, error_page, guard, read_form, render};
use crate::auth::{self, limits, password, validators};
use crate::cabinet::pyfmt::is_safe_redirect;
use crate::error::{AppError, AppResult};
use crate::models::User;
use crate::schema::{django_session, users_user};
use crate::web::{self, Web};

const INVALID_LOGIN: &str =
    "Пожалуйста, введите корректные Имя пользователя и пароль учётной записи. Оба поля могут быть чувствительны к регистру.";
const MISMATCH: &str = "Введенные пароли не совпадают.";
const PASSWORD_HELP: [&str; 4] = [
    "Пароль не должен быть слишком похож на другую вашу личную информацию.",
    "Ваш пароль должен содержать как минимум 8 символов.",
    "Пароль не должен быть слишком простым и распространенным.",
    "Пароль не может состоять только из цифр.",
];

/// Хост запроса и https за прокси (request.get_host(), request.is_secure()), как у входа
/// в кабинет: от них зависит, какой адрес возврата считать своим.
fn host_and_scheme(web: &Web) -> (String, bool) {
    let host = web.headers.get(header::HOST).and_then(|v| v.to_str().ok()).unwrap_or_default().to_string();
    let https = web
        .headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.split(',').next().unwrap_or_default().trim() == "https");
    (host, https)
}

fn plural_errors(count: usize) -> &'static str {
    if count == 1 {
        "Пожалуйста, исправьте ошибку ниже."
    } else {
        "Пожалуйста, исправьте ошибки ниже."
    }
}

/// /admin/login/: AdminAuthenticationForm с защитой от перебора, как вход в кабинет.
pub async fn login(mut web: Web, request: Request) -> Response {
    let is_staff = web.user.as_ref().is_some_and(|u| u.is_active && u.is_staff);
    let post = web.method == axum::http::Method::POST;
    if !post && is_staff {
        return web.found("/admin/");
    }
    let mut next = web.param("next");
    let mut username = String::new();
    let mut field_errors: HashMap<&str, Vec<String>> = HashMap::new();
    let mut non_field: Vec<String> = Vec::new();
    if post {
        let data = match read_form(request).await {
            Ok(data) => data,
            Err(e) => return error_page(&mut web, None, e).await,
        };
        if let Err(e) = web.check_csrf(data.get(web::CSRF_FIELD)) {
            return error_page(&mut web, None, e).await;
        }
        if let Some(value) = data.get("next") {
            next = Some(value.to_string());
        }
        username = data.text("username").trim().to_string();
        let secret = data.text("password");
        if username.is_empty() {
            field_errors.entry("username").or_default().push(REQUIRED.into());
        }
        if secret.is_empty() {
            field_errors.entry("password").or_default().push(REQUIRED.into());
        }
        // ProhibitNullCharactersValidator у обоих полей: ошибка у поля, до проверки пароля дело не доходит.
        for (field, value) in [("username", &username), ("password", &secret)] {
            if value.contains('\0') {
                field_errors.entry(field).or_default().push(crate::cabinet::forms::NULL_CHARACTER.into());
            }
        }
        // Как LoginForm кабинета: заблокированный логин отказывает до проверки пароля,
        // а неудачной считается только попытка с логином и паролем.
        let ip = web.client_ip();
        let limits = web.state.limits.clone();
        if !username.is_empty() && limits.is_blocked(&ip, &username) {
            non_field.push(limits::MESSAGE.into());
        } else if field_errors.is_empty() {
            // Пароль считается без соединения из пула, как у входа кассы (PORTING.md).
            let found = auth::authenticate_pooled(&web.state.db, &username, &secret).await;
            match found {
                // AdminAuthenticationForm.confirm_login_allowed: без is_staff тот же отказ.
                Ok(Some(user)) if user.is_staff => {
                    limits.reset(&ip, &username);
                    if let Err(e) = web.login(&user).await {
                        return error_page(&mut web, None, e).await;
                    }
                    // LoginView.get_redirect_url: url_has_allowed_host_and_scheme целиком (табуляция
                    // и переводы строк вырезаются, как в urlsplit), иначе LOGIN_REDIRECT_URL.
                    let (host, https) = host_and_scheme(&web);
                    let to = next.as_deref().filter(|n| is_safe_redirect(n, &host, https)).unwrap_or("/");
                    return web.found(to);
                }
                Ok(_) => {
                    limits.note_failure(&ip, &username);
                    non_field.push(INVALID_LOGIN.into());
                }
                Err(e) => return error_page(&mut web, None, e).await,
            }
        }
    }
    let note = if !field_errors.is_empty() && non_field.is_empty() { Some(plural_errors(field_errors.len())) } else { None };
    let current = web.user.as_ref().map(|u| u.username.clone());
    let has_errors = !field_errors.is_empty() || !non_field.is_empty();
    let context = minijinja::context! {
        title => "Войти",
        site_header => super::site_header(&web.state.config.app_name),
        site_title => super::site_title(&web.state.config.app_name),
        username => username,
        username_errors => field_errors.get("username").cloned().unwrap_or_default(),
        password_errors => field_errors.get("password").cloned().unwrap_or_default(),
        non_field => non_field,
        note => note,
        has_errors => has_errors,
        next => next.unwrap_or_else(|| "/admin/".to_string()),
        authenticated_as => current,
        action => web.full_path(),
    };
    web.render("admin/login.html", context).await
}

/// Выход только POST-запросом; после выхода, как в Django, страница входа кабинета.
pub async fn logout(mut web: Web, request: Request) -> Response {
    let post = web.method == axum::http::Method::POST;
    // Как admin_view в Django: CSRF проверяется первым, затем не сотрудника уводят на главную
    // админки (без выхода), и только потом LogoutView принимает один POST.
    if !post {
        let staff = web.user.as_ref().is_some_and(|u| u.is_active && u.is_staff);
        return if staff { super::method_not_allowed() } else { web.found("/admin/") };
    }
    let data = match read_form(request).await {
        Ok(data) => data,
        Err(e) => return error_page(&mut web, None, e).await,
    };
    if let Err(e) = web.check_csrf(data.get(web::CSRF_FIELD)) {
        return error_page(&mut web, None, e).await;
    }
    if !web.user.as_ref().is_some_and(|u| u.is_active && u.is_staff) {
        return web.found("/admin/");
    }
    if let Err(e) = web.logout().await {
        return error_page(&mut web, None, e).await;
    }
    web.found("/login/")
}

/// Ошибки трёх полей смены пароля: (старый, новый, подтверждение).
type PasswordErrors = (Vec<String>, Vec<String>, Vec<String>);

/// Проверки SetPasswordMixin: обязательность, совпадение, валидаторы на втором поле.
fn check_new_password(first: &str, second: &str, username: &str) -> (Vec<String>, Vec<String>) {
    let mut first_errors = Vec::new();
    let mut second_errors = Vec::new();
    if first.is_empty() {
        first_errors.push(REQUIRED.to_string());
    }
    if second.is_empty() {
        second_errors.push(REQUIRED.to_string());
    }
    if !first.is_empty() && !second.is_empty() && first != second {
        second_errors.push(MISMATCH.to_string());
    }
    if second_errors.is_empty() && !second.is_empty() {
        second_errors.extend(validators::validate(second, Some(username)));
    }
    (first_errors, second_errors)
}

/// /admin/password_change/: PasswordChangeForm для вошедшего сотрудника.
pub async fn password_change(mut web: Web, request: Request) -> Response {
    let ctx = match guard(&mut web).await {
        Ok(ctx) => ctx,
        Err(response) => return response,
    };
    let mut errors: PasswordErrors = Default::default();
    if web.method == axum::http::Method::POST {
        let data = match read_form(request).await {
            Ok(data) => data,
            Err(e) => return error_page(&mut web, Some(&ctx), e).await,
        };
        if let Err(e) = web.check_csrf(data.get(web::CSRF_FIELD)) {
            return error_page(&mut web, Some(&ctx), e).await;
        }
        let old = data.text("old_password");
        let (first, second) = (data.text("new_password1"), data.text("new_password2"));
        if old.is_empty() {
            errors.0.push(REQUIRED.into());
        } else {
            let (encoded, entered) = (ctx.user.password.clone(), old.clone());
            let ok = tokio::task::spawn_blocking(move || password::verify(&entered, &encoded)).await.unwrap_or(false);
            if !ok {
                errors.0.push("Ваш старый пароль введен неправильно. Пожалуйста, введите его снова.".into());
            }
        }
        let (first_errors, second_errors) = check_new_password(&first, &second, &ctx.user.username);
        errors.1 = first_errors;
        errors.2 = second_errors;
        if errors.0.is_empty() && errors.1.is_empty() && errors.2.is_empty() {
            match set_password(&web, ctx.user.id, second).await {
                Ok(user) => {
                    let cookie = keep_session(&mut web, &user).await;
                    return with_cookie(web.found("/admin/password_change/done/"), cookie);
                }
                Err(e) => return error_page(&mut web, Some(&ctx), e).await,
            }
        }
    }
    let count = [&errors.0, &errors.1, &errors.2].iter().filter(|e| !e.is_empty()).count();
    let page = minijinja::context! {
        old_errors => errors.0,
        first_errors => errors.1,
        second_errors => errors.2,
        note => (count > 0).then(|| plural_errors(count)),
        has_errors => count > 0,
        help => PASSWORD_HELP.to_vec(),
    };
    let crumbs = vec![crumb("Начало", Some("/admin/".into())), crumb("Изменение пароля", None)];
    render(&mut web, &ctx, "admin/password_change_form.html", "Изменение пароля", crumbs, None, page).await
}

pub async fn password_change_done(mut web: Web) -> Response {
    let ctx = match guard(&mut web).await {
        Ok(ctx) => ctx,
        Err(response) => return response,
    };
    let crumbs = vec![crumb("Начало", Some("/admin/".into())), crumb("Изменение пароля", None)];
    render(&mut web, &ctx, "admin/password_change_done.html", "Пароль успешно изменен", crumbs, None, minijinja::context! {})
        .await
}

/// Новый хэш пароля пользователя. PBKDF2 считается в потоке базы.
async fn set_password(web: &Web, user_id: i64, raw: String) -> AppResult<User> {
    web.state
        .db
        .tx(move |conn| {
            let hash = password::make(&raw);
            Ok(diesel::update(users_user::table.find(user_id))
                .set(users_user::password.eq(hash))
                .returning(User::as_returning())
                .get_result(conn)?)
        })
        .await
}

/// update_session_auth_hash: ключ сессии меняется всегда (cycle_key), а подпись пароля
/// обновляется, только если пароль сменили себе, чтобы эта сессия осталась действительной.
/// Возвращает cookie с новым ключом для ответа.
async fn keep_session(web: &mut Web, user: &User) -> Option<HeaderValue> {
    if web.user.as_ref().is_some_and(|u| u.id == user.id) {
        web.session.auth_hash = Some(web::auth_hash(&web.state.config.secret_key, &user.password));
        web.user = Some(user.clone());
    }
    match cycle_session(web).await {
        Ok(cookie) => cookie,
        Err(e) => {
            e.log();
            None
        }
    }
}

/// SessionBase.cycle_key: те же данные под новым ключом, старая строка удаляется вместе с
/// записью о сессии кабинета. Без этого украденная копия cookie переживала бы смену пароля,
/// которой её и хотели отрезать. Запись о новой сессии заводится сразу (в Django — при
/// следующем запросе).
async fn cycle_session(web: &mut Web) -> AppResult<Option<HeaderValue>> {
    let Some(old) = web.session_key.clone() else { return Ok(None) };
    let key = auth::random_key(32);
    let raw = serde_json::to_string(&web.session).map_err(|e| AppError::Internal(e.into()))?;
    let (user_id, ip, agent, new_key) = (web.user.as_ref().map(|u| u.id), web.ip(), web.user_agent(), key.clone());
    web.state
        .db
        .tx(move |conn| {
            let now = crate::time::now();
            diesel::insert_into(django_session::table)
                .values((
                    django_session::session_key.eq(&new_key),
                    django_session::session_data.eq(&raw),
                    django_session::expire_date.eq(now + web::SESSION_AGE),
                ))
                .execute(conn)?;
            web::end_sessions(conn, &[old])?;
            if let Some(user_id) = user_id {
                web::track(conn, &new_key, user_id, ip, &agent, now)?;
            }
            Ok(())
        })
        .await?;
    web.session_key = Some(key.clone());
    // Те же атрибуты, что у cookie входа (Web::login).
    let secure = if web.state.config.environment.is_secure() { "; Secure" } else { "" };
    let cookie = format!(
        "{}={key}; Path=/; Max-Age={}; HttpOnly; SameSite=Lax{secure}",
        web::SESSION_COOKIE,
        web::SESSION_AGE.num_seconds()
    );
    Ok(HeaderValue::from_str(&cookie).ok())
}

/// Добавляет к ответу cookie новой сессии: список cookie у Web закрыт, а ответ уже собран.
fn with_cookie(mut response: Response, cookie: Option<HeaderValue>) -> Response {
    if let Some(cookie) = cookie {
        response.headers_mut().append(header::SET_COOKIE, cookie);
    }
    response
}

/// /admin/users/user/<id>/password/: AdminPasswordChangeForm.
pub async fn user_password(web: &mut Web, ctx: &Ctx, pk: &str, request: Request) -> AppResult<Response> {
    let model = super::registry::find("users", "user").ok_or(AppError::NotFound)?;
    // Как user_change_password в Django: сначала право на изменение, потом поиск (404).
    if !ctx.perms.can_change(model) {
        return Err(super::permission_denied());
    }
    let Ok(id) = pk.parse::<i64>() else { return Err(AppError::NotFound) };
    let target: Option<User> =
        web.state.db.run(move |conn| Ok(users_user::table.find(id).select(User::as_select()).first(conn).optional()?)).await?;
    let Some(target) = target else { return Err(AppError::NotFound) };
    let usable = password::is_usable(&target.password);
    let mut errors: PasswordErrors = Default::default();
    let mut disable = false;
    if web.method == axum::http::Method::POST {
        let data: FormData = read_form(request).await?;
        web.check_csrf(data.get(web::CSRF_FIELD))?;
        let (first, second) = (data.text("password1"), data.text("password2"));
        // Поле «Аутентификация по паролю» есть, только пока пароль задан (validate_passwords).
        let set_usable = !usable || data.get("usable_password") != Some("false");
        disable = !set_usable;
        if set_usable {
            let (first_errors, second_errors) = check_new_password(&first, &second, &target.username);
            errors.1 = first_errors;
            errors.2 = second_errors;
        }
        if errors.1.is_empty() && errors.2.is_empty() {
            // Запрет пароля только кнопкой «Запретить…»: иначе данные противоречат друг другу.
            if !set_usable && !data.has("unset-password") {
                web.message("error", "Отправлены взаимоисключающие данные. Измените данные и попробуйте снова.").await?;
                return Ok(web.found(&web.full_path()));
            }
            let (user_id, actor, raw) = (target.id, ctx.user.id, first.clone());
            let repr = target.repr();
            // changed_data формы: «password», только если введён новый пароль.
            let changed = !first.is_empty();
            let updated = web
                .state
                .db
                .tx(move |conn| {
                    let hash = if set_usable { password::make(&raw) } else { password::unusable() };
                    let user: User = diesel::update(users_user::table.find(user_id))
                        .set(users_user::password.eq(hash))
                        .returning(User::as_returning())
                        .get_result(conn)?;
                    let subs =
                        if changed { vec![Sub::Changed { inline: None, fields: vec!["password".into()] }] } else { Vec::new() };
                    log::write(conn, actor, model, &user_id.to_string(), &repr, log::CHANGE, &log::encode(&subs))?;
                    Ok(user)
                })
                .await?;
            // Как user_change_password: ключ сессии того, кто менял, меняется всегда.
            let cookie = keep_session(web, &updated).await;
            let text = if password::is_usable(&updated.password) {
                "Пароль успешно изменен."
            } else {
                "Аутентификация по паролю была запрещена."
            };
            web.message("success", text).await?;
            return Ok(with_cookie(web.found(&format!("/admin/users/user/{}/change/", target.id)), cookie));
        }
    }
    let title = if usable {
        format!("Изменить пароль: {}", target.username)
    } else {
        format!("Задать пароль: {}", target.username)
    };
    let mut crumbs = super::model_crumbs(model, true);
    crumbs.push(crumb(super::i18n::truncate_words(&target.repr(), 18), Some(format!("/admin/users/user/{}/change/", target.id))));
    crumbs.push(crumb(if usable { "Изменить пароль" } else { "Задать пароль" }, None));
    let count = [&errors.1, &errors.2].iter().filter(|e| !e.is_empty()).count();
    let page = minijinja::context! {
        target => target.username.clone(),
        target_repr => target.repr(),
        usable => usable,
        disable => disable,
        first_errors => errors.1,
        second_errors => errors.2,
        note => (count > 0).then(|| plural_errors(count)),
        has_errors => count > 0,
        help => PASSWORD_HELP.to_vec(),
    };
    Ok(render(web, ctx, "admin/user_password.html", &title, crumbs, Some(model), page).await)
}

pub fn password_help() -> Vec<&'static str> {
    PASSWORD_HELP.to_vec()
}

pub fn check_passwords(first: &str, second: &str, username: &str) -> (Vec<String>, Vec<String>) {
    check_new_password(first, second, username)
}

pub fn errors_note(count: usize) -> &'static str {
    plural_errors(count)
}
