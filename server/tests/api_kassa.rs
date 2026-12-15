//! API кассы по HTTP: backend/tests/test_api.py (KassaApi, SameReceiptTwice) и
//! test_sessions.py::test_kassa_logout_forgets_token.
//!
//! База одна на файл, поэтому проверки «всего в базе» (Sale.objects.count() и т.п.)
//! ограничены компанией или магазином теста.

mod apikit;
mod common;

use std::sync::Arc;

use apikit::*;
use chrono::TimeDelta;
use common::*;
use diesel::prelude::*;
use ombor::domain::{reports, stock};
use ombor::events;
use ombor::models::Location;
use ombor::schema::{catalog_product, companies_device, sales_sale, stock_transfer};
use ombor::time;
use serde_json::{Value, json};
use uuid::Uuid;

/// Вход с паролем «wrong» или настоящим, как KassaApi.login в Django.
async fn login(username: &str, password: &str, device: Uuid) -> u16 {
    let body =
        json!({"username": username, "password": password, "device_uuid": device.to_string(), "device_name": "Касса у входа"});
    Kassa::new().post("login", &body).await.status().as_u16()
}

fn sales_of(store: &Location) -> i64 {
    sales_sale::table.filter(sales_sale::store_id.eq(store.id)).count().get_result(&mut conn()).unwrap()
}

#[tokio::test]
async fn login_rules() {
    let w = make_world();
    let p = &w.prefix;
    assert_eq!(login(&format!("{p}_shop1"), "wrong", w.device.uuid).await, 401);
    assert_eq!(login(&format!("{p}_boss"), PASSWORD, Uuid::new_v4()).await, 403);
    // Склад входит в ту же программу, она откроется в режиме склада.
    let (_, warehouse) = read(Kassa::new().login(&format!("{p}_wh1"), Uuid::new_v4(), None).await).await;
    assert_eq!(warehouse["role"], "warehouse");
    // Касса магазина остаётся за магазином.
    assert_eq!(login(&format!("{p}_wh1"), PASSWORD, w.device.uuid).await, 403);
    assert_eq!(login(&format!("{p}_shop2"), PASSWORD, w.device.uuid).await, 403);
    assert_eq!(login(&format!("{p}_shop1"), PASSWORD, w.device.uuid).await, 200);
}

#[tokio::test]
async fn bruteforce_is_limited() {
    let w = make_world();
    let user = format!("{}_shop1", w.prefix);
    for _ in 0..10 {
        assert_eq!(login(&user, "wrong", w.device.uuid).await, 401);
    }
    let (status, body) = read(Kassa::new().login(&user, w.device.uuid, None).await).await;
    assert_eq!((status, body), (429, json!({"error": "Слишком много попыток входа. Подождите 15 минут."})));
}

#[tokio::test]
async fn disabled_device_loses_access() {
    let w = make_world();
    let kassa = Kassa::enter(&format!("{}_shop1", w.prefix), w.device.uuid).await;
    assert_eq!(kassa.get("stock").await.status(), 200);
    // device.is_active = False; device.save(): в Django post_save рассылал denied.
    server()
        .db
        .tx(move |conn| {
            diesel::update(companies_device::table.find(w.device.id)).set(companies_device::is_active.eq(false)).execute(conn)?;
            events::notify_device_off(conn, w.device.id)?;
            Ok(())
        })
        .await
        .unwrap();
    let (status, body) = kassa.get_json("stock").await;
    assert_eq!((status, body), (401, json!({"detail": "Этот компьютер отключили в кабинете компании."})));
}

#[tokio::test]
async fn no_token_no_data() {
    for path in ["catalog", "stock", "transfers"] {
        assert_eq!(Kassa::new().get(path).await.status(), 401, "{path}");
    }
}

#[tokio::test]
async fn catalog_is_incremental_and_isolated() {
    let w = make_world();
    let other = make_world();
    let kassa = Kassa::enter(&format!("{}_shop1", w.prefix), w.device.uuid).await;
    let old = time::now() - TimeDelta::hours(1);
    diesel::update(catalog_product::table.filter(catalog_product::company_id.eq_any([w.company.id, other.company.id])))
        .set(catalog_product::updated_at.eq(old))
        .execute(&mut conn())
        .unwrap();
    let (_, first) = kassa.get_json("catalog").await;
    let names: Vec<&str> = first["products"].as_array().unwrap().iter().map(|p| p["name"].as_str().unwrap()).collect();
    assert_eq!(names.len(), 2);
    assert!(names.contains(&"Чай") && names.contains(&"Сахар"));
    let cursor = first["cursor"].as_str().unwrap();
    let (_, again) = kassa.get_json(&format!("catalog?cursor={}", urlencode(cursor))).await;
    assert_eq!((&again["products"], &again["cursor"]), (&json!([]), &first["cursor"]));
    // tea.sale_price = 16000; tea.save(): auto_now и событие каталога.
    let tea = w.tea.id;
    let company = w.company.id;
    server()
        .db
        .tx(move |conn| {
            diesel::update(catalog_product::table.find(tea))
                .set((catalog_product::sale_price.eq(d("16000.00")), catalog_product::updated_at.eq(time::now())))
                .execute(conn)?;
            events::notify_catalog(conn, company)?;
            Ok(())
        })
        .await
        .unwrap();
    let (_, changed) = kassa.get_json(&format!("catalog?cursor={}", urlencode(again["cursor"].as_str().unwrap()))).await;
    let changed: Vec<(Value, Value)> =
        changed["products"].as_array().unwrap().iter().map(|p| (p["name"].clone(), p["price"].clone())).collect();
    assert_eq!(changed, vec![(json!("Чай"), json!("16000.00"))]);
}

pub fn urlencode(text: &str) -> String {
    form_urlencoded::byte_serialize(text.as_bytes()).collect()
}

#[tokio::test]
async fn stock_shows_only_linked_warehouses() {
    let w = make_world();
    fill(&w);
    let kassa = Kassa::enter(&format!("{}_shop1", w.prefix), w.device.uuid).await;
    let (_, data) = kassa.get_json("stock").await;
    let names: Vec<&Value> = data["warehouses"].as_array().unwrap().iter().map(|w| &w["name"]).collect();
    assert_eq!(names, vec!["Склад 1"]);
    assert_eq!(data["warehouses"][0]["stock"][w.tea.id.to_string()], "100.000");
}

#[tokio::test]
async fn order_from_kassa_and_receive() {
    let w = make_world();
    fill(&w);
    let kassa = Kassa::enter(&format!("{}_shop1", w.prefix), w.device.uuid).await;
    let order = json!({"uuid": Uuid::new_v4().to_string(), "warehouse": w.wh1.id, "items": [line(&w.tea, "12", None)]});
    let (first, body) = kassa.post_json("transfers", &order).await;
    let (repeat, _) = kassa.post_json("transfers", &order).await;
    assert_eq!((first, repeat), (201, 200));
    let count: i64 =
        stock_transfer::table.filter(stock_transfer::company_id.eq(w.company.id)).count().get_result(&mut conn()).unwrap();
    assert_eq!(count, 1);
    let mut other = order.clone();
    other["uuid"] = json!(Uuid::new_v4().to_string());
    other["warehouse"] = json!(w.wh2.id);
    assert_eq!(kassa.post("transfers", &other).await.status(), 400);
    let pk = body["id"].as_i64().unwrap();
    stock::ship_transfer(&mut conn(), &w.wh1_user, pk, None).unwrap();
    let (_, done) = kassa.post_json(&format!("transfers/{pk}/receive"), &json!({"quantities": {}})).await;
    assert_eq!(done["status"], "received");
    assert_eq!(qty(&w.shop1, &w.tea), d("12"));
}

#[tokio::test]
async fn sales_sync_is_idempotent() {
    let w = make_world();
    let kassa = Kassa::enter(&format!("{}_shop1", w.prefix), w.device.uuid).await;
    let shift = shift_data();
    let sale = sale_data(&shift, &w.sugar, "1.250", "12000");
    for _ in 0..3 {
        let (_, result) = kassa.post_json("sync", &json!({"shifts": [shift], "sales": [sale]})).await;
        assert_eq!(result["sales"], json!({sale["uuid"].as_str().unwrap(): null}));
    }
    assert_eq!(sales_of(&w.shop1), 1);
    assert_eq!(qty(&w.shop1, &w.sugar), d("-1.25"));
    assert!(journal_matches_stock());
}

#[tokio::test]
async fn one_bad_receipt_does_not_block_others() {
    let w = make_world();
    let kassa = Kassa::enter(&format!("{}_shop1", w.prefix), w.device.uuid).await;
    let shift = shift_data();
    let good = sale_data(&shift, &w.tea, "1", "15000");
    let mut bad = sale_data(&shift, &w.tea, "1", "15000");
    bad["total"] = json!("1");
    let (_, result) = kassa.post_json("sync", &json!({"shifts": [shift], "sales": [bad, good]})).await;
    let result = &result["sales"];
    assert_eq!(result[good["uuid"].as_str().unwrap()], Value::Null);
    assert!(result[bad["uuid"].as_str().unwrap()].as_str().unwrap().contains("Итог"));
}

#[tokio::test]
async fn returns_are_limited_by_receipt() {
    let w = make_world();
    let kassa = Kassa::enter(&format!("{}_shop1", w.prefix), w.device.uuid).await;
    let shift = shift_data();
    let sale = sale_data(&shift, &w.tea, "3", "15000");
    let back_of = || {
        let mut back = sale_data(&shift, &w.tea, "2", "15000");
        back["kind"] = json!("return");
        back["origin"] = sale["uuid"].clone();
        back
    };
    let (back, extra) = (back_of(), back_of());
    let (_, result) = kassa.post_json("sync", &json!({"shifts": [shift], "sales": [sale, back, extra]})).await;
    let result = &result["sales"];
    assert_eq!(result[back["uuid"].as_str().unwrap()], Value::Null);
    assert!(result[extra["uuid"].as_str().unwrap()].as_str().unwrap().contains("можно вернуть меньше"));
    assert_eq!(qty(&w.shop1, &w.tea), d("-1"));
    let total = reports::sales_total(&mut conn(), std::slice::from_ref(&w.shop1), &reports::Period::last_days(1)).unwrap();
    assert_eq!((total.revenue, total.receipts), (d("15000"), 1));
}

#[tokio::test]
async fn future_clock_is_clamped() {
    let w = make_world();
    let kassa = Kassa::enter(&format!("{}_shop1", w.prefix), w.device.uuid).await;
    let shift = shift_data();
    let mut sale = sale_data(&shift, &w.tea, "1", "15000");
    sale["sold_at"] = json!(time::isoformat(time::now() + TimeDelta::days(400)));
    kassa.post("sync", &json!({"shifts": [shift], "sales": [sale]})).await;
    let sold_at: time::Moment =
        sales_sale::table.filter(sales_sale::store_id.eq(w.shop1.id)).select(sales_sale::sold_at).first(&mut conn()).unwrap();
    assert!(sold_at < time::now() + TimeDelta::minutes(2));
}

/// test_goods_flow_report: продажи приходят обменом кассы, а не прямым вызовом сервиса.
#[tokio::test]
async fn goods_flow_report() {
    let w = make_world();
    fill(&w);
    let c = &mut conn();
    let arrived = stock::create_shipment(c, &w.wh1_user, &w.wh1, &w.shop1, &json!([line(&w.tea, "20", None)]), "").unwrap();
    stock::receive_transfer(c, &w.shop1_user, arrived.id, None).unwrap();
    stock::create_shipment(c, &w.wh1_user, &w.wh1, &w.shop2, &json!([line(&w.tea, "5", None)]), "").unwrap();
    let kassa = Kassa::enter(&format!("{}_shop1", w.prefix), w.device.uuid).await;
    let shift = shift_data();
    let mut old = sale_data(&shift, &w.tea, "1", "15000");
    old["sold_at"] = json!(time::isoformat(time::now() - TimeDelta::days(10)));
    let body = json!({"shifts": [shift], "sales": [sale_data(&shift, &w.tea, "4", "15000"), old]});
    let (status, result) = kassa.post_json("sync", &body).await;
    assert_eq!(status, 200);
    assert!(result["sales"].as_object().unwrap().values().all(Value::is_null), "{result}");
    let rows = reports::goods_flow(
        c,
        std::slice::from_ref(&w.tea),
        &[w.wh1.clone(), w.wh2.clone()],
        &[w.shop1.clone(), w.shop2.clone()],
        &reports::Period::last_days(7),
    )
    .unwrap();
    let row = &rows[0];
    assert_eq!(
        (row.received, row.shipped, row.in_warehouses, row.in_transit, row.in_stores),
        (d("100"), d("25"), d("75"), d("5"), d("15"))
    );
    assert_eq!((row.sold.day, row.sold.week, row.sold.month), (d("4"), d("4"), d("5")));
}

/// SameReceiptTwice: пять одновременных повторов одного чека по HTTP дают один чек.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn parallel_retries_make_one_sale() {
    let w = make_world();
    let kassa = Arc::new(Kassa::enter(&format!("{}_shop1", w.prefix), w.device.uuid).await);
    let shift = shift_data();
    assert_eq!(kassa.post("sync", &json!({"shifts": [shift]})).await.status(), 200);
    let sale = sale_data(&shift, &w.tea, "1", "15000");
    let body = json!({"sales": [sale]});
    let tasks: Vec<_> = (0..5)
        .map(|_| {
            let (kassa, body) = (kassa.clone(), body.clone());
            tokio::spawn(async move { kassa.post_json("sync", &body).await })
        })
        .collect();
    for task in tasks {
        let (status, result) = task.await.unwrap();
        assert_eq!((status, &result["sales"]), (200, &json!({sale["uuid"].as_str().unwrap(): null})));
    }
    assert_eq!((sales_of(&w.shop1), qty(&w.shop1, &w.tea)), (1, d("-1")));
    assert!(journal_matches_stock());
}

/// test_sessions.py::test_kassa_logout_forgets_token
#[tokio::test]
async fn kassa_logout_forgets_token() {
    let w = make_world();
    let till = Kassa::enter(&format!("{}_shop1", w.prefix), w.device.uuid).await;
    let (status, body) = till.post_json("logout", &json!({})).await;
    assert_eq!((status, body), (200, json!({"ok": true})));
    assert!(tokens_of(w.shop1_user.id).is_empty());
    assert_eq!(till.get("stock").await.status(), 401);
}

/// test_sessions.py::test_company_ends_store_sessions, часть кассы: сессию завершили в кабинете.
#[tokio::test]
async fn ended_session_is_refused_with_its_reason() {
    let w = make_world();
    let till = Kassa::enter(&format!("{}_shop1", w.prefix), w.device.uuid).await;
    ombor::domain::sessions::end_app(&mut conn(), &tokens_of(w.shop1_user.id)).unwrap();
    let (status, body) = till.get_json("stock").await;
    assert_eq!(status, 401);
    assert!(body["detail"].as_str().unwrap().contains("завершена"));
}
