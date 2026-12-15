//! Сессии кабинета и касс: перенос backend/tests/test_sessions.py (кроме выхода кассы через API)
//! и test_warehouse_app.py::test_warehouse_sessions_are_visible_to_the_warehouse.
//!
//! Вход кассы в Django шёл через API; здесь сессия кассы — строка DeviceToken, а «касса
//! разлогинена» проверяется тем, что строки нет и её сокет получил denied.

mod common;
#[path = "cabinet_support/mod.rs"]
mod support;

use std::time::Duration;

use common::*;
use diesel::prelude::*;
use ombor::models::{User, WebSession};
use ombor::schema::*;
use support::*;

fn web_sessions_of(user: &User) -> Vec<WebSession> {
    users_websession::table
        .filter(users_websession::user_id.eq(user.id))
        .select(WebSession::as_select())
        .load(&mut conn())
        .unwrap()
}

fn token_exists(id: i64) -> bool {
    diesel::select(diesel::dsl::exists(users_devicetoken::table.find(id))).get_result(&mut conn()).unwrap()
}

fn tokens_of(user: &User) -> i64 {
    users_devicetoken::table.filter(users_devicetoken::user_id.eq(user.id)).count().get_result(&mut conn()).unwrap()
}

/// Ключи сессий пользователей компании.
fn session_keys(company_id: i64) -> Vec<String> {
    users_websession::table
        .inner_join(users_user::table)
        .filter(users_user::company_id.eq(company_id))
        .select(users_websession::session_id)
        .load(&mut conn())
        .unwrap()
}

#[tokio::test]
async fn login_is_recorded_and_listed() {
    let w = make_world();
    let boss = Browser::login(&w.boss.username).await;
    Browser::login_as(&w.shop1_user.username, IPHONE, "10.0.0.7").await;
    kassa_token(&w.shop1_user, w.device.id);
    let web = &web_sessions_of(&w.boss)[0];
    assert_eq!((ombor::auth::show_ip(&web.ip).as_str(), web.user_agent.as_str()), ("10.0.0.7", CHROME));
    let page = boss.get("/sessions/").await;
    for text in ["Chrome, Windows", "Safari, iPhone", "Касса «Касса 1»", "Ваша сессия", w.shop1_user.username.as_str()]
    {
        assert!(page.contains(text), "{text}: {}", page.text);
    }
    for key in session_keys(w.company.id) {
        assert!(!page.contains(&key), "ключ сессии это пароль от неё");
    }
}

#[tokio::test]
async fn company_ends_store_sessions() {
    let w = make_world();
    let boss = Browser::login(&w.boss.username).await;
    let shop = Browser::login(&w.shop1_user.username).await;
    let token = kassa_token(&w.shop1_user, w.device.id);
    let mut denied = server().state.hub.join(vec![format!("token.{token}")]);
    let web = web_sessions_of(&w.shop1_user)[0].id;
    let page = boss.post(&format!("/sessions/web/{web}/end/"), &[]).await;
    assert_eq!((page.status, page.location.as_deref()), (302, Some("/sessions/")));
    boss.post(&format!("/sessions/app/{token}/end/"), &[]).await;
    assert!(!shop.logged_in().await);
    assert!(!token_exists(token));
    let event = tokio::time::timeout(Duration::from_secs(3), denied.events.recv()).await.unwrap();
    assert_eq!(event.as_deref(), Some("denied"));
    let page = boss.get("/sessions/").await;
    assert!(page.contains("Сессия кассы «Касса 1» завершена. Кассир войдёт заново, чеки на кассе не пропадут."), "{}", page.text);
    assert!(boss.logged_in().await);
}

#[tokio::test]
async fn own_session_is_ended_by_logout_only() {
    let w = make_world();
    let boss = Browser::login(&w.boss.username).await;
    let mine = web_sessions_of(&w.boss)[0].id;
    boss.post(&format!("/sessions/web/{mine}/end/"), &[]).await;
    let page = boss.get("/").await;
    assert_eq!(page.status, 200);
    assert!(page.contains("Это ваша сессия. Чтобы её закончить, нажмите «Выйти»."));
    let out = boss.post("/logout/", &[]).await;
    assert_eq!((out.status, out.location.as_deref()), (302, Some("/login/")));
    assert!(web_sessions_of(&w.boss).is_empty());
    assert!(!boss.logged_in().await);
}

#[tokio::test]
async fn end_others_keeps_mine() {
    let w = make_world();
    let first = Browser::login(&w.shop1_user.username).await;
    let second = Browser::login(&w.shop1_user.username).await;
    let till = kassa_token(&w.shop1_user, w.device.id);
    let neighbour = Browser::login(&w.shop2_user.username).await;
    first.post("/sessions/end-others/", &[]).await;
    let page = first.get("/").await;
    assert_eq!(page.status, 200);
    assert!(page.contains("Завершено сессий: 2."), "{}", page.text);
    assert!(!second.logged_in().await);
    assert!(!token_exists(till));
    assert!(neighbour.logged_in().await);
    first.post("/sessions/end-others/", &[]).await;
    assert!(first.get("/sessions/").await.contains("Других сессий нет."));
}

#[tokio::test]
async fn company_filter_limits_end_others() {
    let w = make_world();
    let boss = Browser::login(&w.boss.username).await;
    let shop1 = Browser::login(&w.shop1_user.username).await;
    let shop2 = Browser::login(&w.shop2_user.username).await;
    let place = w.shop1.id.to_string();
    let page = boss.post("/sessions/end-others/", &[("place", &place)]).await;
    assert_eq!(page.location, Some(format!("/sessions/?place={place}")));
    assert!(!shop1.logged_in().await);
    assert!(shop2.logged_in().await);
    assert!(boss.logged_in().await);
}

#[tokio::test]
async fn scope() {
    let w = make_world();
    let other = make_world();
    let shop1 = Browser::login(&w.shop1_user.username).await;
    let wh1 = Browser::login(&w.wh1_user.username).await;
    let own_token = kassa_token(&w.shop1_user, w.device.id);
    Browser::login(&w.shop2_user.username).await;
    let shop2_web = web_sessions_of(&w.shop2_user)[0].id;
    let stranger = Browser::login(&other.boss.username).await;
    let stranger_web = web_sessions_of(&other.boss)[0].id;

    let page = shop1.get("/sessions/").await;
    assert!(page.contains("Касса «Касса 1»"));
    assert!(!page.contains(&w.shop2_user.username));
    assert!(!wh1.get("/sessions/").await.contains("Касса «"));
    assert!(!stranger.get("/sessions/").await.contains(&w.shop1_user.username));

    assert_eq!(shop1.post(&format!("/sessions/web/{shop2_web}/end/"), &[]).await.status, 404);
    assert_eq!(wh1.post(&format!("/sessions/app/{own_token}/end/"), &[]).await.status, 404);
    assert_eq!(stranger.post(&format!("/sessions/app/{own_token}/end/"), &[]).await.status, 404);
    assert_eq!(shop1.post(&format!("/sessions/web/{stranger_web}/end/"), &[]).await.status, 404);
    stranger.post("/sessions/end-others/", &[]).await;
    assert!(token_exists(own_token));
    let page = shop1.get(&format!("/sessions/web/{shop2_web}/end/")).await;
    assert_eq!(page.status, 405);
    assert_eq!(page.headers.get("allow").and_then(|v| v.to_str().ok()), Some("POST"));
}

#[tokio::test]
async fn password_change_and_disable_end_everything() {
    let w = make_world();
    let boss = Browser::login(&w.boss.username).await;
    let shop = Browser::login(&w.shop1_user.username).await;
    let till = kassa_token(&w.shop1_user, w.device.id);
    let page = boss
        .post(
            &format!("/places/users/{}/password/", w.shop1_user.id),
            &[("password", "Novyi-parol-2026"), ("password2", "Novyi-parol-2026")],
        )
        .await;
    assert_eq!(page.location, Some(format!("/places/{}/", w.shop1.id)));
    assert!(web_sessions_of(&w.shop1_user).is_empty());
    assert_eq!(tokens_of(&w.shop1_user), 0);
    assert!(!token_exists(till));
    assert!(!shop.logged_in().await);
    // Новый пароль работает.
    let again = Browser::new();
    let page = again.post("/login/", &[("username", &w.shop1_user.username), ("password", "Novyi-parol-2026")]).await;
    assert_eq!(page.status, 302);

    let wh = Browser::login(&w.wh1_user.username).await;
    let wh_till = kassa_token(&w.wh1_user, w.device.id);
    let page = boss.post(&format!("/places/users/{}/toggle/", w.wh1_user.id), &[]).await;
    assert_eq!(page.location, Some(format!("/places/{}/", w.wh1.id)));
    assert!(web_sessions_of(&w.wh1_user).is_empty());
    assert!(!wh.logged_in().await);
    assert!(!token_exists(wh_till));
}

#[tokio::test]
async fn expired_and_cleared_sessions_disappear() {
    let w = make_world();
    let boss = Browser::login(&w.boss.username).await;
    Browser::login(&w.shop1_user.username).await;
    let mine = boss.session_key().unwrap();
    let others: Vec<String> = session_keys(w.company.id).into_iter().filter(|k| *k != mine).collect();
    diesel::update(django_session::table.filter(django_session::session_key.eq_any(&others)))
        .set(django_session::expire_date.eq(ombor::time::now() - chrono::TimeDelta::minutes(1)))
        .execute(&mut conn())
        .unwrap();
    assert!(!boss.get("/sessions/").await.contains(&w.shop1_user.username));
    // Session.objects.filter(expire_date__lt=now).delete(): записи о сессиях уходят вместе с ними.
    ombor::web::end_sessions(&mut conn(), &others).unwrap();
    assert_eq!(session_keys(w.company.id).len(), 1);
}

#[tokio::test]
async fn old_session_without_record_is_picked_up() {
    let w = make_world();
    let boss = Browser::login(&w.boss.username).await;
    diesel::delete(users_websession::table.filter(users_websession::user_id.eq(w.boss.id))).execute(&mut conn()).unwrap();
    assert!(boss.logged_in().await);
    assert!(!web_sessions_of(&w.boss).is_empty());
}

#[tokio::test]
async fn warehouse_sessions_are_visible_to_the_warehouse() {
    let w = make_world();
    let computer = create_device(&mut conn(), &w.wh1, "Склад");
    kassa_token(&w.wh1_user, computer.id);
    let page = Browser::force_login(&w.wh1_user).get("/sessions/").await;
    assert!(page.contains("Программа склада «Склад»"), "{}", page.text);
    assert!(Browser::force_login(&w.boss).get(&format!("/places/{}/", w.wh1.id)).await.contains("Программа склада"));
}

#[tokio::test]
async fn sessions_page_filters_and_order() {
    let w = make_world();
    let boss = Browser::login(&w.boss.username).await;
    Browser::login(&w.shop1_user.username).await;
    kassa_token(&w.shop1_user, w.device.id);
    // Только кабинет компании: ни магазина, ни кассы.
    let page = boss.get("/sessions/?place=company&kind=web").await;
    assert!(page.contains("Ваша сессия"));
    assert!(!page.contains(&w.shop1_user.username));
    assert!(page.contains("<option value=\"company\" selected>Аккаунты компании</option>"));
    assert!(!page.contains("Завершить все"), "других сессий в списке нет");
    // Только кассы магазина 1.
    let page = boss.get(&format!("/sessions/?place={}&kind=app", w.shop1.id)).await;
    assert!(page.contains("Касса «Касса 1»"));
    assert!(!page.contains("Ваша сессия"));
    assert!(page.contains("Завершить все в списке, кроме моей"));
    // Склад не может фильтровать по чужим местам: фильтр места сбрасывается.
    let wh = Browser::force_login(&w.wh1_user);
    let page = wh.get(&format!("/sessions/?place={}", w.shop1.id)).await;
    assert!(!page.contains("Чьи сессии"));
    // Своя сессия первой.
    let page = boss.get("/sessions/").await;
    let mine = page.text.find("Ваша сессия").unwrap();
    let shop = page.text.find(&format!("<td>{}</td>", w.shop1_user.username)).unwrap();
    assert!(mine < shop);
}
