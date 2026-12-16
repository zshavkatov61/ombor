//! Профиль в кабинете: страница для всех ролей и смена своего пароля (PasswordChangeForm).
//!
//! После смены эта сессия остаётся под новым ключом, остальные сессии кабинета и программ
//! пользователя завершаются; неверный старый пароль считается неудачным входом.

mod common;
#[path = "cabinet_support/mod.rs"]
mod support;

use std::time::Duration;

use common::*;
use diesel::prelude::*;
use ombor::auth::limits;
use ombor::domain::profile::{MISMATCH, WRONG_OLD};
use ombor::models::{User, WebSession};
use ombor::schema::*;
use support::*;

const NEW: &str = "Novyi-parol-2026";
const CHANGED: &str = "Пароль изменён. Другие ваши сессии в кабинете и в программе завершены: там нужно войти с новым паролем.";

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

fn session_exists(key: &str) -> bool {
    diesel::select(diesel::dsl::exists(django_session::table.find(key))).get_result(&mut conn()).unwrap()
}

fn password_of(user: &User) -> String {
    users_user::table.find(user.id).select(users_user::password).first(&mut conn()).unwrap()
}

/// POST формы смены пароля.
async fn change(browser: &Browser, old: &str, first: &str, second: &str) -> Page {
    browser.post("/profile/", &[("old_password", old), ("new_password1", first), ("new_password2", second)]).await
}

#[tokio::test]
async fn profile_shows_who_and_where_for_every_role() {
    let w = make_world();
    diesel::update(users_user::table.find(w.shop1_user.id))
        .set(users_user::name.eq("Анна Каримова"))
        .execute(&mut conn())
        .unwrap();
    let shop = Browser::login_as(&w.shop1_user.username, IPHONE, "10.0.0.9").await;
    let page = shop.get("/profile/").await;
    assert_eq!(page.status, 200);
    for text in [
        "<h1>Профиль</h1>",
        "<dt>Имя</dt><dd>Анна Каримова</dd>",
        &format!("<dt>Логин</dt><dd>{}</dd>", w.shop1_user.username),
        "<dt>Роль</dt><dd>Кассир</dd>",
        "<dt>Магазин</dt><dd>Магазин 1</dd>",
        &format!("<dt>Компания</dt><dd>{}</dd>", w.company.name),
        "<dt>Откуда</dt><dd>Safari, iPhone, IP 10.0.0.9</dd>",
        "<dt>Вошли</dt>",
        "<dt>Последний вход в кабинет</dt>",
        // В меню профиль открывает карточка с кружком; на странице профиля она отмечена.
        "class=\"who-card\" href=\"/profile/\"",
        "aria-current=\"page\">\n        <span class=\"avatar\"",
        "name=\"old_password\" autocomplete=\"current-password\" required id=\"id_old_password\"",
        "<label for=\"id_new_password2\">Подтверждение нового пароля</label>",
        "<a href=\"/sessions/\">«Сессии»</a>",
    ] {
        assert!(page.contains(text), "{text}: {}", page.text);
    }
    assert!(!page.contains("Других ваших сессий"));
    // Программа кассира — тоже его сессия.
    kassa_token(&w.shop1_user, w.device.id);
    assert!(shop.get("/profile/").await.contains("Других ваших сессий: 1."));

    let manager = support_manager(&w.shop1_user);
    assert!(Browser::force_login(&manager).get("/profile/").await.contains("<dt>Роль</dt><dd>Менеджер</dd>"));
    let page = Browser::force_login(&w.wh1_user).get("/profile/").await;
    assert!(page.contains("<dt>Роль</dt><dd>Сотрудник склада</dd>"), "{}", page.text);
    assert!(page.contains("<dt>Склад</dt><dd>Склад 1</dd>"));
    let page = Browser::force_login(&w.boss).get("/profile/").await;
    assert!(page.contains("<dt>Роль</dt><dd>Компания</dd>"));
    assert!(page.contains("<dt>Имя</dt><dd><span class=\"muted\">не указано</span></dd>"));
    assert!(!page.contains("<dt>Магазин</dt>") && !page.contains("<dt>Склад</dt>"));
    // Карточка входа в меню (кружок с инициалами) ведёт в профиль со всех страниц кабинета.
    assert!(Browser::force_login(&w.boss).get("/").await.contains("<a class=\"who-card\" href=\"/profile/\" title=\"Профиль: "));
}

/// Отметка «менеджер» у входа магазина (её ставит компания).
fn support_manager(user: &User) -> User {
    diesel::update(users_user::table.find(user.id))
        .set(users_user::is_manager.eq(true))
        .returning(User::as_returning())
        .get_result(&mut conn())
        .unwrap()
}

#[tokio::test]
async fn guests_go_to_the_login_page() {
    let page = Browser::new().get("/profile/").await;
    assert_eq!((page.status, page.location.as_deref()), (302, Some("/login/?next=/profile/")));
    let page = Browser::new().get("/profile").await;
    assert_eq!((page.status, page.location.as_deref()), (301, Some("/profile/")));
    let w = make_world();
    let me = Browser::force_login(&w.boss);
    let page = me.post_raw("/profile/", &[("old_password", PASSWORD), ("new_password1", NEW), ("new_password2", NEW)]).await;
    assert_eq!(page.status, 403, "без токена CSRF пароль не меняется");
    assert_eq!(password_of(&w.boss), w.boss.password);
}

#[tokio::test]
async fn password_change_keeps_this_session_and_ends_the_others() {
    let w = make_world();
    let me = Browser::login(&w.shop1_user.username).await;
    let phone = Browser::login_as(&w.shop1_user.username, IPHONE, "10.0.0.8").await;
    let neighbour = Browser::login(&w.shop2_user.username).await;
    let till = kassa_token(&w.shop1_user, w.device.id);
    let neighbour_till = kassa_token(&w.shop2_user, w.device.id);
    let mut denied = server().state.hub.join(vec![format!("token.{till}")]);
    let old_key = me.session_key().unwrap();
    let started = web_sessions_of(&w.shop1_user).into_iter().find(|s| s.session_id == old_key).unwrap().created_at;

    let page = change(&me, PASSWORD, NEW, NEW).await;
    assert_eq!((page.status, page.location.as_deref()), (302, Some("/profile/")));
    // update_session_auth_hash: новый ключ, старый больше не действует.
    let new_key = me.session_key().unwrap();
    assert_ne!(new_key, old_key);
    assert!(!session_exists(&old_key));
    let thief = Browser::new();
    thief.jar.add_cookie_str(&format!("sessionid={old_key}; Path=/"), &server().base.parse().unwrap());
    assert!(!thief.logged_in().await);
    // Эта сессия жива, сообщение на месте, запись о сессии та же (время входа не сбросилось).
    let page = me.get("/profile/").await;
    assert_eq!(page.status, 200);
    assert!(page.contains(CHANGED), "{}", page.text);
    let mine = web_sessions_of(&w.shop1_user);
    assert_eq!(mine.len(), 1);
    assert_eq!((mine[0].session_id.as_str(), mine[0].created_at), (new_key.as_str(), started));
    // Остальные сессии пользователя закончились, чужие нет.
    assert!(!phone.logged_in().await);
    assert!(!token_exists(till));
    let event = tokio::time::timeout(Duration::from_secs(3), denied.events.recv()).await.unwrap();
    assert_eq!(event.as_deref(), Some("denied"));
    assert!(neighbour.logged_in().await);
    assert!(token_exists(neighbour_till));
    // Старый пароль больше не подходит, новый подходит.
    let again = Browser::with_agent(CHROME, "10.0.0.31");
    let page = again.post("/login/", &[("username", &w.shop1_user.username), ("password", PASSWORD)]).await;
    assert_eq!(page.status, 200);
    let page = again.post("/login/", &[("username", &w.shop1_user.username), ("password", NEW)]).await;
    assert_eq!(page.status, 302);
}

#[tokio::test]
async fn company_changes_its_own_password_too() {
    let w = make_world();
    let me = Browser::login(&w.boss.username).await;
    let other = Browser::login_as(&w.boss.username, IPHONE, "10.0.0.8").await;
    assert_eq!(change(&me, PASSWORD, NEW, NEW).await.location.as_deref(), Some("/profile/"));
    assert!(me.logged_in().await);
    assert!(!other.logged_in().await);
    assert_ne!(password_of(&w.boss), w.boss.password);
}

#[tokio::test]
async fn wrong_old_password_and_weak_new_one() {
    let w = make_world();
    let me = Browser::force_login(&w.wh1_user);
    let page = change(&me, "не тот", "123", "123").await;
    assert_eq!(page.status, 200);
    for text in [
        WRONG_OLD,
        "Введённый пароль слишком короткий. Он должен состоять из как минимум 8 символов.",
        "Введённый пароль состоит только из цифр.",
        "aria-invalid=\"true\" aria-describedby=\"id_old_password_error\" id=\"id_old_password\"",
    ] {
        assert!(page.contains(text), "{text}: {}", page.text);
    }
    // Пароли в форму не возвращаются.
    assert!(!page.contains("value=\"123\"") && !page.contains("не тот"));
    // Повтор не совпал: валидаторы повтор уже не проверяют.
    let page = change(&me, PASSWORD, NEW, "12345678").await;
    assert!(page.contains(MISMATCH), "{}", page.text);
    assert!(!page.contains(WRONG_OLD) && !page.contains("только из цифр"));
    // Похож на логин: валидатор знает пользователя.
    let similar = format!("{}!", w.wh1_user.username);
    let page = change(&me, PASSWORD, &similar, &similar).await;
    assert!(page.contains("Введённый пароль слишком похож на Имя пользователя."), "{}", page.text);
    let page = change(&me, "", "", "").await;
    assert_eq!(page.text.matches("<span class=\"error\">Обязательное поле.</span>").count(), 3);
    // Ничего не изменилось, сессия жива.
    assert_eq!(password_of(&w.wh1_user), w.wh1_user.password);
    assert!(me.logged_in().await);
}

#[tokio::test]
async fn guessing_the_old_password_is_limited_like_login() {
    let w = make_world();
    let me = Browser::with_agent(CHROME, "10.0.0.41");
    me.adopt(&w.shop2_user);
    for _ in 0..limits::MAX_FAILURES {
        assert!(change(&me, "не тот", NEW, NEW).await.contains(WRONG_OLD));
    }
    // Теперь не проходит и верный пароль...
    let page = change(&me, PASSWORD, NEW, NEW).await;
    assert_eq!(page.status, 200);
    assert!(page.contains(limits::MESSAGE), "{}", page.text);
    assert_eq!(password_of(&w.shop2_user), w.shop2_user.password);
    // ...и вход под этим логином с того же адреса: счёт общий со входом.
    let login = Browser::with_agent(CHROME, "10.0.0.41");
    let page = login.post("/login/", &[("username", &w.shop2_user.username), ("password", PASSWORD)]).await;
    assert!(page.contains(limits::MESSAGE));
    // С другого адреса пароль меняется.
    let elsewhere = Browser::with_agent(CHROME, "10.0.0.42");
    elsewhere.adopt(&w.shop2_user);
    assert_eq!(change(&elsewhere, PASSWORD, NEW, NEW).await.location.as_deref(), Some("/profile/"));
}
