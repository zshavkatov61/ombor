//! Профиль и смена своего пароля в программе: GET /api/v1/profile и POST /api/v1/password,
//! по HTTP и по сокету (оба канала идут через один dispatch).

mod apikit;
mod common;
#[path = "cabinet_support/mod.rs"]
mod support;

use std::time::Duration;

use apikit::*;
use common::*;
use diesel::prelude::*;
use ombor::auth::limits;
use ombor::domain::profile::WRONG_OLD;
use ombor::models::DeviceToken;
use ombor::schema::{users_devicetoken, users_user};
use reqwest::Method;
use serde_json::{Value, json};
use support::Browser;
use uuid::Uuid;

const NEW: &str = "Novyi-parol-2026";

fn change(old: &str, new: &str) -> Value {
    json!({"old_password": old, "new_password": new})
}

fn refused(detail: &str) -> (u16, Value) {
    (400, json!({"detail": detail}))
}

/// Последняя сессия программы пользователя.
fn last_token(user_id: i64) -> DeviceToken {
    users_devicetoken::table
        .filter(users_devicetoken::user_id.eq(user_id))
        .order(users_devicetoken::id.desc())
        .select(DeviceToken::as_select())
        .first(&mut conn())
        .unwrap()
}

/// Вход в программу с любым паролем: статус ответа.
async fn login_with(username: &str, password: &str) -> u16 {
    let body = json!({"username": username, "password": password, "device_uuid": Uuid::new_v4().to_string()});
    Kassa::new().post("login", &body).await.status().as_u16()
}

#[tokio::test]
async fn profile_of_a_cashier() {
    let w = make_world();
    diesel::update(users_user::table.find(w.shop1_user.id)).set(users_user::name.eq("Анна")).execute(&mut conn()).unwrap();
    let kassa = Kassa::enter(&w.shop1_user.username, w.device.uuid).await;
    let token = last_token(w.shop1_user.id);
    let (status, body) = kassa.get_json("profile").await;
    assert_eq!(status, 200);
    assert_eq!(
        body,
        json!({
            "name": "Анна",
            "username": w.shop1_user.username,
            "role": "store",
            "role_label": "Кассир",
            "manager": false,
            "place": "Магазин 1",
            "place_kind": "store",
            "company": w.company.name,
            "device": "Касса 1",
            "logged_in_at": ombor::time::isoformat(token.created_at),
            "last_login": null,
        })
    );
    let keys: Vec<&str> = body.as_object().unwrap().keys().map(String::as_str).collect();
    assert_eq!(keys[..3], ["name", "username", "role"]);
    // last_login — вход в кабинет.
    Browser::login(&w.shop1_user.username).await;
    let (_, body) = kassa.get_json("profile").await;
    assert!(body["last_login"].as_str().is_some_and(|at| at.ends_with("+00:00")), "{body}");
}

#[tokio::test]
async fn profile_of_a_manager_and_of_a_warehouse() {
    let w = make_world();
    let manager = make_manager(&w, &w.shop1, "store", "mgr");
    let kassa = Kassa::enter(&manager.username, w.device.uuid).await;
    let (_, body) = kassa.get_json("profile").await;
    assert_eq!((&body["role_label"], &body["manager"]), (&json!("Менеджер"), &json!(true)));

    let warehouse = Kassa::enter(&w.wh1_user.username, Uuid::new_v4()).await;
    let (status, body) = warehouse.get_json("profile").await;
    assert_eq!(status, 200);
    for (key, value) in [
        ("role", json!("warehouse")),
        ("role_label", json!("Сотрудник склада")),
        ("manager", json!(false)),
        ("place", json!("Склад 1")),
        ("place_kind", json!("warehouse")),
        ("device", json!("Касса у входа")),
    ] {
        assert_eq!(body[key], value, "{key}: {body}");
    }
    let wh_manager = make_manager(&w, &w.wh1, "warehouse", "whmgr");
    let (_, body) = Kassa::enter(&wh_manager.username, Uuid::new_v4()).await.get_json("profile").await;
    assert_eq!(body["role_label"], "Менеджер");
}

#[tokio::test]
async fn session_and_method_rules() {
    let w = make_world();
    let stranger = Kassa::new();
    assert_eq!(stranger.get_json("profile").await.0, 401);
    assert_eq!(stranger.post_json("password", &change(PASSWORD, NEW)).await.0, 401);
    let kassa = Kassa::enter(&w.shop1_user.username, w.device.uuid).await;
    let answer = kassa.get("password").await;
    assert_eq!(answer.headers()["allow"], "POST, OPTIONS");
    assert_eq!(read(answer).await, (405, json!({"detail": "Метод \"GET\" не разрешен."})));
    let answer = kassa.post("profile", &json!({})).await;
    assert_eq!(answer.headers()["allow"], "GET, OPTIONS");
    assert_eq!(answer.status(), 405);
    let (status, about) = read(kassa.request(Method::OPTIONS, "password").send().await.unwrap()).await;
    assert_eq!((status, about["name"].as_str()), (200, Some("Password")));
    let (_, about) = read(kassa.request(Method::OPTIONS, "profile").send().await.unwrap()).await;
    assert_eq!(about["name"], "Profile");
    // Тело не объект JSON.
    assert_eq!(kassa.post_json("password", &json!([PASSWORD, NEW])).await, refused("Ожидается объект JSON."));
}

#[tokio::test]
async fn wrong_old_or_weak_new_password_is_refused() {
    let w = make_world();
    let user = &w.shop2_user;
    let kassa = Kassa::enter(&user.username, Uuid::new_v4()).await;
    assert_eq!(kassa.post_json("password", &change("не тот", NEW)).await, refused(WRONG_OLD));
    // Все проблемы одним текстом.
    assert_eq!(
        kassa.post_json("password", &change(PASSWORD, "12345678")).await,
        refused("Введённый пароль слишком широко распространён. Введённый пароль состоит только из цифр.")
    );
    assert_eq!(
        kassa.post_json("password", &change("не тот", "Qw")).await,
        refused(&format!("{WRONG_OLD} Введённый пароль слишком короткий. Он должен состоять из как минимум 8 символов."))
    );
    let similar = format!("{}!", user.username);
    assert_eq!(
        kassa.post_json("password", &change(PASSWORD, &similar)).await,
        refused("Введённый пароль слишком похож на Имя пользователя.")
    );
    assert_eq!(kassa.post_json("password", &json!({})).await, refused("Введите старый пароль. Введите новый пароль."));
    // Пароль не изменился, сессия жива.
    assert_eq!(kassa.get_json("profile").await.0, 200);
    assert_eq!(login_with(&user.username, PASSWORD).await, 200);
}

#[tokio::test]
async fn guessing_the_old_password_is_limited_like_login() {
    let w = make_world();
    let user = &w.shop1_user;
    let kassa = Kassa::enter(&user.username, w.device.uuid).await;
    for _ in 0..limits::MAX_FAILURES {
        assert_eq!(kassa.post_json("password", &change("не тот", NEW)).await, refused(WRONG_OLD));
    }
    let blocked = (429, json!({"error": limits::MESSAGE}));
    // Теперь не проходит и верный пароль...
    assert_eq!(kassa.post_json("password", &change(PASSWORD, NEW)).await, blocked);
    // ...и вход в программу под этим логином с того же адреса: счёт общий со входом.
    assert_eq!(read(Kassa::new().login(&user.username, Uuid::new_v4(), None).await).await, blocked);
    // С другого адреса пароль меняется.
    let elsewhere = kassa
        .request(Method::POST, "password")
        .header("X-Forwarded-For", "198.51.100.8")
        .json(&change(PASSWORD, NEW))
        .send()
        .await
        .unwrap();
    assert_eq!(read(elsewhere).await, (200, json!({"detail": "Пароль изменён."})));
}

#[tokio::test]
async fn password_change_ends_other_sessions_and_keeps_this_one() {
    let w = make_world();
    let user = &w.shop1_user;
    let here = Kassa::enter(&user.username, w.device.uuid).await;
    let kept = last_token(user.id).id;
    let second = create_device(&mut conn(), &w.shop1, "Касса 2");
    let there = Kassa::enter(&user.username, second.uuid).await;
    let mut there_socket = connect(there.token.as_deref()).await.unwrap();
    let browser = Browser::login(&user.username).await;
    let neighbour = Kassa::enter(&w.shop2_user.username, Uuid::new_v4()).await;

    assert_eq!(here.post_json("password", &change(PASSWORD, NEW)).await, (200, json!({"detail": "Пароль изменён."})));
    // Эта сессия осталась, остальные закончились: другая касса получила denied, кабинет на входе.
    assert_eq!(here.get_json("profile").await.0, 200);
    assert_eq!(tokens_of(user.id), vec![kept]);
    let message = next_text(&mut there_socket, Duration::from_secs(3)).await.expect("нет denied");
    assert_eq!(message, r#"{"type": "event", "what": "denied"}"#);
    assert_eq!(there.get_json("profile").await.0, 401);
    assert!(!browser.logged_in().await);
    assert_eq!(neighbour.get_json("profile").await.0, 200);
    // Старый пароль больше не подходит, новый подходит.
    assert_eq!(login_with(&user.username, PASSWORD).await, 401);
    assert_eq!(login_with(&user.username, NEW).await, 200);
}

#[tokio::test]
async fn profile_and_password_over_the_socket() {
    let w = make_world();
    let user = &w.wh1_user;
    let kassa = Kassa::enter(&user.username, Uuid::new_v4()).await;
    let other = Kassa::enter(&user.username, Uuid::new_v4()).await;
    let mut socket = connect(kassa.token.as_deref()).await.unwrap();
    let answer = ask(&mut socket, 1, "GET", "profile", None).await;
    assert_eq!((&answer["status"], &answer["body"]["role_label"]), (&json!(200), &json!("Сотрудник склада")));
    let answer = ask(&mut socket, 2, "POST", "password", Some(change("не тот", NEW))).await;
    assert_eq!((&answer["status"], &answer["body"]), (&json!(400), &json!({"detail": WRONG_OLD})));
    let answer = ask(&mut socket, 3, "POST", "password", Some(change(PASSWORD, NEW))).await;
    assert_eq!((&answer["status"], &answer["body"]), (&json!(200), &json!({"detail": "Пароль изменён."})));
    // Сокет этой сессии работает дальше, другая сессия закончилась.
    let answer = ask(&mut socket, 4, "GET", "profile", None).await;
    assert_eq!(answer["status"], 200);
    assert_eq!(other.get_json("profile").await.0, 401);
    assert_eq!(login_with(&user.username, NEW).await, 200);
}
