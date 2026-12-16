//! Касса для тестов API: HTTP-клиент с токеном и сокет /ws/kassa/ (APIClient и
//! WebsocketCommunicator из тестов Django).

#![allow(dead_code)]

use std::collections::BTreeSet;
use std::time::Duration;

use diesel::prelude::*;
use futures_util::{SinkExt, StreamExt};
use ombor::models::{Location, Product, User};
use reqwest::{Method, Response};
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use uuid::Uuid;

use crate::common::*;

pub const API: &str = "/api/v1/";

/// Ответ: статус и тело JSON (Null, если тело пустое или не JSON).
pub async fn read(response: Response) -> (u16, Value) {
    let status = response.status().as_u16();
    let text = response.text().await.unwrap();
    (status, serde_json::from_str(&text).unwrap_or(Value::Null))
}

/// Программа кассы или склада: запросы с токеном, если он есть.
pub struct Kassa {
    pub client: reqwest::Client,
    pub token: Option<String>,
}

impl Default for Kassa {
    fn default() -> Self {
        Kassa::new()
    }
}

impl Kassa {
    pub fn new() -> Kassa {
        Kassa { client: reqwest::Client::new(), token: None }
    }

    /// POST /api/v1/login с паролем из make_world.
    pub async fn login(&self, username: &str, device: Uuid, device_name: Option<&str>) -> Response {
        let mut body = json!({"username": username, "password": PASSWORD, "device_uuid": device.to_string()});
        if let Some(name) = device_name {
            body["device_name"] = json!(name);
        }
        self.post("login", &body).await
    }

    /// Вход, который должен получиться; дальше запросы идут с токеном.
    pub async fn enter(username: &str, device: Uuid) -> Kassa {
        let mut kassa = Kassa::new();
        let (status, body) = read(kassa.login(username, device, Some("Касса у входа")).await).await;
        assert_eq!(status, 200, "{body}");
        kassa.token = Some(body["token"].as_str().unwrap().to_string());
        kassa
    }

    pub fn request(&self, method: Method, path: &str) -> reqwest::RequestBuilder {
        let mut request = self.client.request(method, url(&format!("{API}{path}")));
        if let Some(token) = &self.token {
            request = request.header("Authorization", format!("Token {token}"));
        }
        request
    }

    pub async fn get(&self, path: &str) -> Response {
        self.request(Method::GET, path).send().await.unwrap()
    }

    pub async fn post(&self, path: &str, body: &Value) -> Response {
        self.request(Method::POST, path).json(body).send().await.unwrap()
    }

    pub async fn get_json(&self, path: &str) -> (u16, Value) {
        read(self.get(path).await).await
    }

    pub async fn post_json(&self, path: &str, body: &Value) -> (u16, Value) {
        read(self.post(path, body).await).await
    }
}

/// Сокет кассы с заголовками рукопожатия.
pub type Socket = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

pub fn socket_url() -> String {
    url("/ws/kassa/").replacen("http://", "ws://", 1)
}

/// Подключение с токеном (None — без Authorization) и версией кассы 0.2.0.
pub async fn connect(token: Option<&str>) -> Result<Socket, tokio_tungstenite::tungstenite::Error> {
    let mut request = socket_url().into_client_request().unwrap();
    request.headers_mut().insert("X-Kassa-Version", "0.2.0".parse().unwrap());
    if let Some(token) = token {
        request.headers_mut().insert("Authorization", format!("Token {token}").parse().unwrap());
    }
    tokio_tungstenite::connect_async(request).await.map(|(socket, _)| socket)
}

pub async fn send(socket: &mut Socket, message: &Value) {
    socket.send(Message::Text(message.to_string().into())).await.unwrap();
}

/// Следующее текстовое сообщение как есть (ждём не дольше wait).
pub async fn next_text(socket: &mut Socket, wait: Duration) -> Option<String> {
    let deadline = tokio::time::Instant::now() + wait;
    loop {
        let message = tokio::time::timeout_at(deadline, socket.next()).await.ok()??.ok()?;
        match message {
            Message::Text(text) => return Some(text.to_string()),
            Message::Close(_) => return None,
            _ => continue,
        }
    }
}

/// Запрос по сокету и его ответ (события до ответа пропускаются, как в тестах Django).
pub async fn ask(socket: &mut Socket, id: u64, method: &str, path: &str, body: Option<Value>) -> Value {
    send(socket, &json!({"type": "request", "id": id, "method": method, "path": path, "body": body})).await;
    loop {
        let text = next_text(socket, Duration::from_secs(10)).await.expect("нет ответа");
        let answer: Value = serde_json::from_str(&text).unwrap();
        if answer["type"] == "response" {
            assert_eq!(answer["id"], json!(id));
            return answer;
        }
    }
}

/// Все события, пришедшие до quiet тишины (события идут через NOTIFY с небольшой задержкой).
pub async fn events(socket: &mut Socket, quiet: Duration) -> BTreeSet<String> {
    let mut seen = BTreeSet::new();
    while let Some(text) = next_text(socket, quiet).await {
        let message: Value = serde_json::from_str(&text).unwrap();
        if message["type"] == "event" {
            seen.insert(message["what"].as_str().unwrap().to_string());
        }
    }
    seen
}

/// Сколько ждать тишины, чтобы считать, что событий больше нет.
pub const QUIET: Duration = Duration::from_millis(800);

/// Сессии (токены) пользователя в базе.
pub fn tokens_of(user_id: i64) -> Vec<i64> {
    use ombor::schema::users_devicetoken as tokens;
    tokens::table.filter(tokens::user_id.eq(user_id)).select(tokens::id).load(&mut conn()).unwrap()
}

/// Отметка «менеджер» (её ставит админка).
pub fn set_manager(user: &User, on: bool) -> User {
    use ombor::schema::users_user;
    diesel::update(users_user::table.find(user.id))
        .set(users_user::is_manager.eq(on))
        .returning(User::as_returning())
        .get_result(&mut conn())
        .unwrap()
}

/// Новый пользователь места с отметкой «менеджер» и паролем PASSWORD.
pub fn make_manager(w: &World, place: &Location, role: &str, suffix: &str) -> User {
    let user = create_user(&mut conn(), &format!("{}_{suffix}", w.prefix), &w.company, role, Some(place));
    set_manager(&user, true)
}

/// Тело POST adjustments: один товар, свой uuid, без логина менеджера.
pub fn adjustment(kind: &str, product: &Product, amount: &str, reason: &str) -> Value {
    json!({"uuid": Uuid::new_v4().to_string(), "kind": kind, "reason": reason, "items": [line(product, amount, None)]})
}

/// То же тело с логином и паролем менеджера, как их шлёт программа.
pub fn with_manager(body: &Value, username: &str, password: &str) -> Value {
    let mut body = body.clone();
    body["manager"] = json!({"username": username, "password": password});
    body
}
