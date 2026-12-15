//! Общее для тестов кабинета: браузер с cookie и CSRF, вход как force_login Django,
//! мир test_web.py (приход, заявка, отгрузка, продажа, пересчёт).

#![allow(dead_code)]

use std::sync::Arc;

use diesel::prelude::*;
use ombor::domain::{sales, stock};
use ombor::models::{Adjustment, Receipt, Sale, Transfer, User};
use ombor::schema::*;
use ombor::web::{self, SessionData};
use reqwest::cookie::{CookieStore, Jar};
use serde_json::{Value, json};

use crate::common::*;

pub const CHROME: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0 Safari/537.36";
pub const IPHONE: &str = "Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Mobile/15E148 Safari/604.1";

/// Ответ страницы.
pub struct Page {
    pub status: u16,
    pub location: Option<String>,
    pub content_type: String,
    pub headers: reqwest::header::HeaderMap,
    pub text: String,
}

impl Page {
    pub fn contains(&self, text: &str) -> bool {
        self.text.contains(text)
    }
}

/// Браузер: свои cookie, CSRF-cookie задан заранее, как у Django test Client.
pub struct Browser {
    pub http: reqwest::Client,
    pub jar: Arc<Jar>,
    pub csrf: String,
}

impl Browser {
    pub fn new() -> Browser {
        Browser::with_agent(CHROME, "10.0.0.7")
    }

    /// Браузер с User-Agent и адресом клиента (X-Forwarded-For, как REMOTE_ADDR в Django).
    pub fn with_agent(agent: &str, ip: &str) -> Browser {
        let jar = Arc::new(Jar::default());
        let csrf = ombor::auth::random_key(32);
        let base = server().base.parse().unwrap();
        jar.add_cookie_str(&format!("csrftoken={csrf}; Path=/"), &base);
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert(reqwest::header::USER_AGENT, agent.parse().unwrap());
        headers.insert("x-forwarded-for", ip.parse().unwrap());
        let http = reqwest::Client::builder()
            .cookie_provider(jar.clone())
            .default_headers(headers)
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();
        Browser { http, jar, csrf }
    }

    /// force_login: готовая сессия пользователя без формы входа.
    pub fn force_login(user: &User) -> Browser {
        let browser = Browser::new();
        browser.adopt(user);
        browser
    }

    /// Вписывает сессию пользователя в этот браузер.
    pub fn adopt(&self, user: &User) {
        let key = ombor::auth::random_key(32);
        let data = SessionData {
            user_id: Some(user.id),
            auth_hash: Some(web::auth_hash(&server().state.config.secret_key, &user.password)),
            messages: Vec::new(),
            extra: Default::default(),
        };
        diesel::insert_into(django_session::table)
            .values((
                django_session::session_key.eq(&key),
                django_session::session_data.eq(serde_json::to_string(&data).unwrap()),
                django_session::expire_date.eq(ombor::time::now() + web::SESSION_AGE),
            ))
            .execute(&mut conn())
            .unwrap();
        // force_login в Django отмечает и время входа (сигнал user_logged_in).
        diesel::update(users_user::table.find(user.id))
            .set(users_user::last_login.eq(Some(ombor::time::now())))
            .execute(&mut conn())
            .unwrap();
        self.jar.add_cookie_str(&format!("sessionid={key}; Path=/"), &server().base.parse().unwrap());
    }

    /// Вход через форму, как настоящий браузер.
    pub async fn login(username: &str) -> Browser {
        Browser::login_as(username, CHROME, "10.0.0.7").await
    }

    pub async fn login_as(username: &str, agent: &str, ip: &str) -> Browser {
        let browser = Browser::with_agent(agent, ip);
        let page = browser.post("/login/", &[("username", username), ("password", PASSWORD)]).await;
        assert_eq!(page.status, 302, "вход {username}: {}", page.text);
        browser
    }

    pub fn session_key(&self) -> Option<String> {
        let base = server().base.parse().unwrap();
        let cookies = self.jar.cookies(&base)?;
        cookies.to_str().ok()?.split(';').find_map(|pair| pair.trim().strip_prefix("sessionid=").map(str::to_string))
    }

    async fn read(response: reqwest::Response) -> Page {
        let status = response.status().as_u16();
        let headers = response.headers().clone();
        let location = headers.get("location").and_then(|v| v.to_str().ok()).map(str::to_string);
        let content_type = headers.get("content-type").and_then(|v| v.to_str().ok()).unwrap_or_default().to_string();
        let text = response.text().await.unwrap();
        Page { status, location, content_type, headers, text }
    }

    pub async fn get(&self, path: &str) -> Page {
        Browser::read(self.http.get(url(path)).send().await.unwrap()).await
    }

    /// Токен из cookie сейчас: после входа сервер выдаёт новый (rotate_token).
    pub fn csrf_now(&self) -> String {
        use reqwest::cookie::CookieStore;
        let base: reqwest::Url = server().base.parse().unwrap();
        let cookies = self.jar.cookies(&base).map(|v| v.to_str().unwrap_or_default().to_string()).unwrap_or_default();
        cookies
            .split(';')
            .find_map(|pair| pair.trim().strip_prefix("csrftoken=").map(str::to_string))
            .unwrap_or_else(|| self.csrf.clone())
    }

    /// POST формы с токеном CSRF.
    pub async fn post(&self, path: &str, fields: &[(&str, &str)]) -> Page {
        let token = self.csrf_now();
        let mut pairs: Vec<(&str, &str)> = vec![("csrfmiddlewaretoken", token.as_str())];
        pairs.extend_from_slice(fields);
        self.post_raw(path, &pairs).await
    }

    /// POST как есть, без токена.
    pub async fn post_raw(&self, path: &str, fields: &[(&str, &str)]) -> Page {
        Browser::read(self.http.post(url(path)).form(fields).send().await.unwrap()).await
    }

    /// POST готового тела формы (application/x-www-form-urlencoded) как есть.
    pub async fn post_body(&self, path: &str, body: String) -> Page {
        let request =
            self.http.post(url(path)).header(reqwest::header::CONTENT_TYPE, "application/x-www-form-urlencoded").body(body);
        self.send(request).await
    }

    /// Запрос, собранный тестом (свои заголовки), с cookie этого браузера.
    pub async fn send(&self, request: reqwest::RequestBuilder) -> Page {
        Browser::read(request.send().await.unwrap()).await
    }

    /// Открывается ли главная (logged_in в тестах Django).
    pub async fn logged_in(&self) -> bool {
        self.get("/").await.status == 200
    }
}

impl Default for Browser {
    fn default() -> Self {
        Browser::new()
    }
}

/// Мир test_web.py: приход, заявка магазина 1 на чай 5, отгрузка чая 7, продажа 2 чая, пересчёт сахара до 40.
pub struct Docs {
    pub w: World,
    pub receipt: Receipt,
    pub request_doc: Transfer,
    pub shipment: Transfer,
    pub sale: Sale,
    pub count: Adjustment,
}

pub fn docs() -> Docs {
    let w = make_world();
    let conn = &mut conn();
    let receipt = fill(&w);
    let request_doc =
        stock::request_transfer(conn, &w.shop1_user, &w.shop1, &w.wh1, &json!([line(&w.tea, "5", None)]), "", None).unwrap();
    let shipment = stock::create_shipment(conn, &w.wh1_user, &w.wh1, &w.shop1, &json!([line(&w.tea, "7", None)]), "").unwrap();
    let shift = shift_data();
    sales::save_shift(conn, &w.device, &w.shop1_user, shift.as_object().unwrap()).unwrap();
    let sale =
        sales::save_sale(conn, &w.device, &w.shop1_user, sale_data(&shift, &w.tea, "2", "15000").as_object().unwrap()).unwrap();
    let count = stock::create_adjustment(conn, &w.wh1_user, &w.wh1, "count", &json!([line(&w.sugar, "40", None)]), "").unwrap();
    Docs { w, receipt, request_doc, shipment, sale, count }
}

/// Сессия кассы, как после входа в API: компьютер и токен.
pub fn kassa_token(user: &User, device_id: i64) -> i64 {
    diesel::insert_into(users_devicetoken::table)
        .values((
            users_devicetoken::token_hash.eq(ombor::auth::hash_token(&ombor::auth::new_token())),
            users_devicetoken::device_id.eq(device_id),
            users_devicetoken::user_id.eq(user.id),
            users_devicetoken::created_at.eq(ombor::time::now()),
            users_devicetoken::last_seen.eq(Some(ombor::time::now())),
        ))
        .returning(users_devicetoken::id)
        .get_result(&mut conn())
        .unwrap()
}

pub fn value_of(page: &Page, name: &str) -> Option<String> {
    let marker = format!("name=\"{name}\" value=\"");
    let start = page.text.find(&marker)? + marker.len();
    let end = page.text[start..].find('"')?;
    Some(page.text[start..start + end].to_string())
}

pub fn json_of(page: &Page) -> Value {
    serde_json::from_str(&page.text).unwrap()
}
