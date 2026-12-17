//! Вход, выход и регистрация компании (LoginView с LoginForm, LogoutView, entry.signup).

use axum::body::Bytes;
use axum::http::{HeaderValue, Method, StatusCode, header};
use axum::response::Response;
use diesel::prelude::*;
use minijinja::context;

use super::common::{self, Params, found, render_plain, server_error};
use super::forms::{self, Field, Form, USERNAME_RULES, USERNAME_TAKEN, Widget};
use super::pyfmt;
use crate::auth::{self, limits};
use crate::db;
use crate::error::{AppError, AppResult};
use crate::models::{Company, User, role};
use crate::schema::{companies_company, users_user};
use crate::time;
use crate::web::Web;

const INVALID_LOGIN: &str =
    "Пожалуйста, введите правильные Имя пользователя и пароль. Оба поля могут быть чувствительны к регистру.";
const COMPANY_SUSPENDED: &str = "Доступ компании приостановлен.";
const COMPANY_PENDING: &str = "Заявка компании ещё на проверке. Войти можно будет, когда администратор её одобрит.";

diesel::define_sql_function!(fn upper(x: diesel::sql_types::Text) -> diesel::sql_types::Text);

/// never_cache: страница входа не должна оседать в кэше браузера и прокси.
fn never_cache(mut response: Response) -> Response {
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("max-age=0, no-cache, no-store, must-revalidate, private"));
    if let Ok(value) = HeaderValue::from_str(&time::now().format("%a, %d %b %Y %H:%M:%S GMT").to_string()) {
        headers.insert(header::EXPIRES, value);
    }
    response
}

/// Хост запроса и https за прокси (request.get_host(), request.is_secure()).
fn host_and_scheme(web: &Web) -> (String, bool) {
    let host = web.headers.get(header::HOST).and_then(|v| v.to_str().ok()).unwrap_or_default().to_string();
    let https = web
        .headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.split(',').next().unwrap_or_default().trim() == "https");
    (host, https)
}

/// get_redirect_url(): next из формы, иначе из адреса, если он ведёт на этот сайт.
fn redirect_url(web: &Web, get: &Params, post: &Params) -> String {
    let next = post.get("next").or_else(|| get.get("next")).unwrap_or_default();
    let (host, https) = host_and_scheme(web);
    if pyfmt::is_safe_redirect(next, &host, https) { next.to_string() } else { String::new() }
}

fn success_url(web: &Web, get: &Params, post: &Params) -> String {
    let next = redirect_url(web, get, post);
    if next.is_empty() { "/".into() } else { next }
}

fn login_form() -> Form {
    Form::new(vec![
        Field::new("username", "Имя пользователя", Widget::Input("text"))
            .flag_attr("autofocus")
            .attr("autocapitalize", "none")
            .attr("autocomplete", "username")
            .max_length(150),
        Field::new("password", "Пароль", Widget::Password).attr("autocomplete", "current-password"),
    ])
}

/// request.GET у входа и выхода: next читается всегда, лишние параметры — 400, как в Django.
fn query(web: &Web) -> Result<Params, Response> {
    Params::parse(web.query.as_bytes()).map_err(|_| common::too_many_fields(web))
}

/// /login/: LoginView(redirect_authenticated_user=True) с защитой от перебора.
pub async fn login(mut web: Web, body: Bytes) -> Response {
    let post = match common::read_post(&web, &body) {
        Ok(post) => post,
        Err(response) => return response,
    };
    if web.method == Method::OPTIONS {
        let mut response = web.finish(StatusCode::OK);
        response.headers_mut().insert(header::ALLOW, HeaderValue::from_static("GET, POST, PUT, HEAD, OPTIONS"));
        return response;
    }
    if web.user.is_some() {
        let get = match query(&web) {
            Ok(get) => get,
            Err(response) => return response,
        };
        let to = success_url(&web, &get, &post);
        if to == web.path {
            // Django здесь падает с ValueError (петля перенаправлений); ведём на главную.
            return never_cache(found(&web, "/"));
        }
        return never_cache(found(&web, &to));
    }
    if !matches!(web.method, Method::GET | Method::HEAD | Method::POST | Method::PUT) {
        return common::not_allowed(&web, "GET, POST, PUT, HEAD, OPTIONS");
    }
    let get = match query(&web) {
        Ok(get) => get,
        Err(response) => return response,
    };
    let mut form = login_form();
    let posted = matches!(web.method, Method::POST | Method::PUT);
    if posted {
        form.bind(&post);
        let username = form.field("username").clean_text(None, true);
        let password = form.field("password").clean_text(None, false);
        let ip = web.client_ip();
        let limits = web.state.limits.clone();
        let name = username.clone().unwrap_or_default();
        if limits.is_blocked(&ip, &name) {
            form.non_field_errors.push(limits::MESSAGE.into());
        } else if let (Some(username), Some(password)) = (username, password) {
            // Пароль считается без соединения из пула (PORTING.md), компания читается после.
            let db = &web.state.db;
            let checked: AppResult<(Option<User>, Option<Company>)> = async {
                let Some(user) = auth::authenticate_pooled(db, &username, &password).await? else { return Ok((None, None)) };
                let company = match user.company_id {
                    Some(id) => Some(
                        db.run(move |conn| Ok(companies_company::table.find(id).select(Company::as_select()).first(conn)?))
                            .await?,
                    ),
                    None => None,
                };
                Ok((Some(user), company))
            }
            .await;
            match checked {
                Ok((Some(user), company)) if company.as_ref().is_none_or(Company::is_open) => {
                    limits.reset(&ip, &username);
                    if let Err(e) = web.login(&user).await {
                        return server_error(&web, e);
                    }
                    let to = success_url(&web, &get, &post);
                    return never_cache(found(&web, &to));
                }
                // Пароль верный: ожидание одобрения не считается неудачной попыткой.
                Ok((Some(_), Some(company))) if company.is_active && !company.is_approved => {
                    form.non_field_errors.push(COMPANY_PENDING.into());
                }
                Ok((Some(_), _)) => {
                    limits.note_failure(&ip, &username);
                    form.non_field_errors.push(COMPANY_SUSPENDED.into());
                }
                Ok((None, _)) => {
                    limits.note_failure(&ip, &username);
                    form.non_field_errors.push(INVALID_LOGIN.into());
                }
                Err(e) => return server_error(&web, e),
            }
        }
    }
    // Адрес возврата экранируется как в Django: MiniJinja заменил бы ещё и «/» на &#x2f;.
    let next = minijinja::Value::from_safe_string(pyfmt::escape(&redirect_url(&web, &get, &post)));
    let page = context! { form => form.value(), next => next };
    never_cache(render_plain(&web, &get, &post, "login", "cabinet/login.html", page))
}

/// /logout/: только POST (LogoutView), затем на страницу входа или на безопасный next.
pub async fn logout(mut web: Web, body: Bytes) -> Response {
    // Как csrf_protect на dispatch: сначала CSRF, потом метод.
    let post = match common::read_post(&web, &body) {
        Ok(post) => post,
        Err(response) => return response,
    };
    match web.method {
        Method::POST => {}
        Method::OPTIONS => {
            let mut response = web.finish(StatusCode::OK);
            response.headers_mut().insert(header::ALLOW, HeaderValue::from_static("POST, OPTIONS"));
            return response;
        }
        _ => return common::not_allowed(&web, "POST, OPTIONS"),
    }
    if let Err(e) = web.logout().await {
        return server_error(&web, e);
    }
    // Django выходит раньше, чем читает адрес возврата: сессия закрыта и при ответе 400.
    let get = match query(&web) {
        Ok(get) => get,
        Err(response) => return response,
    };
    let next = redirect_url(&web, &get, &post);
    let to = if next.is_empty() { "/login/".to_string() } else { next };
    never_cache(found(&web, &to))
}

/// Поля регистрации в порядке field_order: компания, телефон, логин, пароль.
fn signup_form() -> Form {
    Form::new(vec![
        Field::new("company", "Название компании", Widget::Input("text")).max_length(200),
        Field::new("phone", "Телефон", Widget::Input("tel")).attr("autocomplete", "tel").max_length(30),
        Field::new("username", "Логин", Widget::Input("text")).attr("autocomplete", "username").max_length(60),
        forms::password_field(None),
    ])
}

/// Логин свободен без учёта регистра (username__iexact).
pub fn username_taken(conn: &mut PgConnection, username: &str) -> AppResult<bool> {
    Ok(diesel::select(diesel::dsl::exists(users_user::table.filter(upper(users_user::username).eq(upper(username)))))
        .get_result(conn)?)
}

/// clean_username(): правила логина и занятость.
pub async fn clean_username(web: &Web, form: &mut Form) -> AppResult<Option<String>> {
    let Some(value) = form.field("username").clean_text(Some(60), true) else { return Ok(None) };
    if !forms::username_ok(&value) {
        form.field("username").error(USERNAME_RULES);
        return Ok(None);
    }
    let lookup = value.clone();
    if web.state.db.run(move |conn| username_taken(conn, &lookup)).await? {
        form.field("username").error(USERNAME_TAKEN);
        return Ok(None);
    }
    Ok(Some(value))
}

/// Новый пользователь (create_user): пароль в формате Django, сразу активен.
pub fn create_user(
    conn: &mut PgConnection,
    username: &str,
    password: &str,
    name: &str,
    company_id: i64,
    location: Option<(i64, &str)>,
) -> AppResult<User> {
    let role = location.map(|(_, kind)| kind).unwrap_or(role::COMPANY);
    let inserted = diesel::insert_into(users_user::table)
        .values((
            users_user::password.eq(auth::password::make(password)),
            users_user::is_superuser.eq(false),
            users_user::uid.eq(uuid::Uuid::new_v4()),
            users_user::username.eq(username),
            users_user::name.eq(name),
            users_user::gender.eq(""),
            users_user::is_staff.eq(false),
            users_user::is_active.eq(true),
            users_user::date_joined.eq(time::now()),
            users_user::company_id.eq(Some(company_id)),
            users_user::location_id.eq(location.map(|(id, _)| id)),
            users_user::role.eq(role),
        ))
        .returning(User::as_returning())
        .get_result(conn);
    match inserted {
        Ok(user) => Ok(user),
        // Тот же логин только что занял соседний запрос.
        Err(e) if db::is_unique_violation(&e) => Err(AppError::Op(USERNAME_TAKEN.into())),
        Err(e) => Err(e.into()),
    }
}

/// /signup/: заявка новой компании. Компания и её вход создаются сразу, но работать можно только
/// после одобрения администратором (companies_company.is_approved), поэтому вход не открывается.
pub async fn signup(web: Web, body: Bytes) -> Response {
    let post = match common::read_post(&web, &body) {
        Ok(post) => post,
        Err(response) => return response,
    };
    // Регистрация адрес не читает: лишние параметры в нём не ошибка.
    let get = Params::parse_or_empty(web.query.as_bytes());
    if web.user.is_some() {
        return found(&web, "/");
    }
    let mut form = signup_form();
    // SignupForm(request.POST or None): пустой POST — несвязанная форма без ошибок.
    if !post.is_empty() {
        form.bind(&post);
    }
    if web.method == Method::POST && form.bound {
        let company = form.field("company").clean_text(Some(200), true);
        let phone = form.field("phone").clean_text(Some(30), true);
        let username = match clean_username(&web, &mut form).await {
            Ok(value) => value,
            Err(e) => return server_error(&web, e),
        };
        let password = forms::clean_password(&mut form);
        if let (Some(company), Some(phone), Some(username), Some(password)) = (company, phone, username, password) {
            let created = web
                .state
                .db
                .tx(move |conn| {
                    let company: Company = diesel::insert_into(companies_company::table)
                        .values((
                            companies_company::name.eq(&company),
                            companies_company::tin.eq(""),
                            companies_company::phone.eq(&phone),
                            companies_company::is_active.eq(true),
                            companies_company::is_approved.eq(false),
                            companies_company::created_at.eq(time::now()),
                        ))
                        .returning(Company::as_returning())
                        .get_result(conn)?;
                    create_user(conn, &username, &password, "", company.id, None)
                })
                .await;
            match created {
                Ok(_) => return found(&web, "/signup/sent/"),
                Err(AppError::Op(text)) => form.field("username").error(text),
                Err(e) => return server_error(&web, e),
            }
        }
    }
    render_plain(&web, &get, &post, "signup", "cabinet/signup.html", context! { form => form.value() })
}

/// /signup/sent/: заявка принята, вход откроется после одобрения.
pub async fn signup_sent(web: Web) -> Response {
    if web.user.is_some() {
        return found(&web, "/");
    }
    let get = Params::parse_or_empty(web.query.as_bytes());
    render_plain(&web, &get, &Params::default(), "signup_sent", "cabinet/signup_sent.html", context! {})
}
