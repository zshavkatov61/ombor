//! Кто что видит (companies/access.py) и сессии касс и кабинета (users/sessions.py).

mod common;

use std::time::Duration;

use chrono::TimeDelta;
use common::*;
use diesel::prelude::*;
use ombor::domain::access::{self, can_act_for};
use ombor::domain::sessions;
use ombor::models::{Device, Location, User};
use ombor::schema::*;
use ombor::{auth, time, web};

fn names(places: &[Location]) -> Vec<&str> {
    places.iter().map(|place| place.name.as_str()).collect()
}

fn create_token(device: &Device, user: &User) -> i64 {
    diesel::insert_into(users_devicetoken::table)
        .values((
            users_devicetoken::device_id.eq(device.id),
            users_devicetoken::user_id.eq(user.id),
            users_devicetoken::token_hash.eq(auth::hash_token(&auth::new_token())),
            users_devicetoken::created_at.eq(time::now()),
        ))
        .returning(users_devicetoken::id)
        .get_result(&mut conn())
        .unwrap()
}

fn create_web_session(user: &User, expires_in: TimeDelta) -> String {
    let key = auth::random_key(32);
    let conn = &mut conn();
    diesel::insert_into(django_session::table)
        .values((
            django_session::session_key.eq(&key),
            django_session::session_data.eq("{}"),
            django_session::expire_date.eq(time::now() + expires_in),
        ))
        .execute(conn)
        .unwrap();
    web::track(conn, &key, user.id, None, "Mozilla/5.0 (Windows NT 10.0) Chrome/120.0", time::now()).unwrap();
    key
}

fn set_active(table_user: Option<&User>, device: Option<&Device>, active: bool) {
    if let Some(user) = table_user {
        diesel::update(users_user::table.find(user.id)).set(users_user::is_active.eq(active)).execute(&mut conn()).unwrap();
    }
    if let Some(device) = device {
        diesel::update(companies_device::table.find(device.id))
            .set(companies_device::is_active.eq(active))
            .execute(&mut conn())
            .unwrap();
    }
}

#[test]
fn places_by_role() {
    let w = make_world();
    let own = |user: &User| access::own_locations(&mut conn(), user).unwrap();
    let visible = |user: &User| access::visible_locations(&mut conn(), user).unwrap();
    assert_eq!(names(&own(&w.boss)), ["Магазин 1", "Магазин 2", "Склад 1", "Склад 2"]);
    assert_eq!(names(&visible(&w.boss)), ["Магазин 1", "Магазин 2", "Склад 1", "Склад 2"]);
    assert_eq!(names(&own(&w.shop1_user)), ["Магазин 1"]);
    // Магазин видит себя и подключённые склады, склад — себя и подключённые магазины.
    assert_eq!(names(&visible(&w.shop1_user)), ["Магазин 1", "Склад 1"]);
    assert_eq!(names(&visible(&w.shop2_user)), ["Магазин 2", "Склад 1", "Склад 2"]);
    assert_eq!(names(&visible(&w.wh1_user)), ["Магазин 1", "Магазин 2", "Склад 1"]);
    assert_eq!(names(&visible(&w.wh2_user)), ["Магазин 2", "Склад 2"]);
    assert_eq!(names(&own(&w.wh2_user)), ["Склад 2"]);
    // Запрос дополняется своими условиями, как QuerySet.
    let warehouses: Vec<i64> = access::visible_locations_query(&w.shop2_user)
        .filter(companies_location::kind.eq("warehouse"))
        .order(companies_location::name.asc())
        .select(companies_location::id)
        .load(&mut conn())
        .unwrap();
    assert_eq!(warehouses, [w.wh1.id, w.wh2.id]);
    // Без компании ничего не видно.
    let mut nobody = w.boss.clone();
    nobody.company_id = None;
    assert!(own(&nobody).is_empty() && visible(&nobody).is_empty());
}

#[test]
fn acting_for_places() {
    let w = make_world();
    let other = make_world();
    for place in [&w.wh1, &w.wh2, &w.shop1, &w.shop2] {
        assert!(can_act_for(&w.boss, place));
        assert!(!can_act_for(&other.boss, place));
    }
    assert!(can_act_for(&w.shop1_user, &w.shop1));
    assert!(!can_act_for(&w.shop1_user, &w.wh1));
    assert!(!can_act_for(&w.wh1_user, &w.shop1));
    let mut nobody = w.boss.clone();
    nobody.company_id = None;
    assert!(!can_act_for(&nobody, &w.wh1));
}

#[test]
fn app_sessions_are_visible_by_place() {
    let w = make_world();
    let wh_device = create_device(&mut conn(), &w.wh1, "Склад, ноутбук");
    let off_device = create_device(&mut conn(), &w.shop1, "Старая касса");
    let shop = create_token(&w.device, &w.shop1_user);
    let warehouse = create_token(&wh_device, &w.wh1_user);
    let on_off_device = create_token(&off_device, &w.shop1_user);
    set_active(None, Some(&off_device), false);
    let ids =
        |user: &User| -> Vec<i64> { sessions::app_sessions(&mut conn(), user).unwrap().iter().map(|s| s.token.id).collect() };
    assert_eq!(ids(&w.boss), [shop, warehouse]);
    assert_eq!(ids(&w.shop1_user), [shop]);
    assert_eq!(ids(&w.wh1_user), [warehouse]);
    assert!(ids(&w.shop2_user).is_empty());
    let found = sessions::app_sessions(&mut conn(), &w.boss).unwrap();
    assert_eq!((found[0].device.id, found[0].location.id, found[0].user.id), (w.device.id, w.shop1.id, w.shop1_user.id));
    // Отключённый вход не показывается.
    set_active(Some(&w.wh1_user), None, false);
    assert_eq!(ids(&w.boss), [shop]);
    let _ = on_off_device;
}

#[test]
fn ending_app_sessions_tells_each_kassa() {
    let w = make_world();
    let first = create_token(&w.device, &w.shop1_user);
    let second = create_token(&w.device, &w.shop2_user);
    let hub = server().state.hub.clone();
    let mut a = hub.join(vec![ombor::events::group::token(first)]);
    let mut b = hub.join(vec![ombor::events::group::token(second)]);
    assert_eq!(sessions::end_app(&mut conn(), &[first, second, 999_999_999]).unwrap(), 2);
    assert_eq!(sessions::end_app(&mut conn(), &[]).unwrap(), 0);
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    for member in [&mut a, &mut b] {
        let got = runtime.block_on(async { tokio::time::timeout(Duration::from_secs(3), member.events.recv()).await }).unwrap();
        assert_eq!(got.as_deref(), Some("denied"));
    }
    let left: i64 =
        users_devicetoken::table.filter(users_devicetoken::device_id.eq(w.device.id)).count().get_result(&mut conn()).unwrap();
    assert_eq!(left, 0);
}

#[test]
fn ending_everywhere_after_password_change() {
    let w = make_world();
    let token = create_token(&w.device, &w.shop1_user);
    let kept = create_token(&w.device, &w.shop2_user);
    let key = create_web_session(&w.shop1_user, TimeDelta::days(1));
    let other_key = create_web_session(&w.boss, TimeDelta::days(1));
    sessions::end_everywhere(&mut conn(), &w.shop1_user).unwrap();
    let tokens: Vec<i64> = users_devicetoken::table
        .filter(users_devicetoken::id.eq_any([token, kept]))
        .select(users_devicetoken::id)
        .load(&mut conn())
        .unwrap();
    assert_eq!(tokens, [kept]);
    let keys: Vec<String> = django_session::table
        .filter(django_session::session_key.eq_any([&key, &other_key]))
        .select(django_session::session_key)
        .load(&mut conn())
        .unwrap();
    assert_eq!(keys, [other_key]);
    let rows: i64 =
        users_websession::table.filter(users_websession::session_id.eq(&key)).count().get_result(&mut conn()).unwrap();
    assert_eq!(rows, 0);
}

#[test]
fn web_sessions_are_visible_by_place() {
    let w = make_world();
    let boss = create_web_session(&w.boss, TimeDelta::days(1));
    let shop = create_web_session(&w.shop1_user, TimeDelta::days(1));
    let warehouse = create_web_session(&w.wh1_user, TimeDelta::days(1));
    let _expired = create_web_session(&w.shop1_user, TimeDelta::seconds(-1));
    let keys = |user: &User| -> Vec<String> {
        sessions::web_sessions(&mut conn(), user).unwrap().into_iter().map(|row| row.session.session_id).collect()
    };
    assert_eq!(keys(&w.boss), [boss.clone(), shop.clone(), warehouse.clone()]);
    assert_eq!(keys(&w.shop1_user), std::slice::from_ref(&shop));
    assert_eq!(keys(&w.wh1_user), std::slice::from_ref(&warehouse));
    let rows = sessions::web_sessions(&mut conn(), &w.boss).unwrap();
    assert_eq!((rows[0].location.as_ref().map(|l| l.id), rows[1].location.as_ref().map(|l| l.id)), (None, Some(w.shop1.id)));
    // Отключённый вход не показывается; завершение по ключам.
    set_active(Some(&w.wh1_user), None, false);
    assert_eq!(keys(&w.boss), [boss.clone(), shop.clone()]);
    assert_eq!(sessions::end_web(&mut conn(), &[shop.clone(), "нет-такого".into()]).unwrap(), 2);
    assert_eq!(keys(&w.boss), [boss]);
}
