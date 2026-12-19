//! Минимальный остаток места: кто задаёт, что видит касса, что попадает в «Заканчивается» в кабинете.
//! И как касса узнаёт о товаре, которого на сервере больше нет.

mod apikit;
mod common;

use apikit::*;
use common::*;
use diesel::prelude::*;
use ombor::domain::stock;
use ombor::models::{Location, Product};
use ombor::schema::{catalog_product, stock_minimum};
use rust_decimal::Decimal;
use serde_json::{Value, json};
use uuid::Uuid;

fn own_minimum(place: &Location, product: &Product) -> Option<Decimal> {
    stock_minimum::table
        .filter(stock_minimum::location_id.eq(place.id))
        .filter(stock_minimum::product_id.eq(product.id))
        .select(stock_minimum::qty)
        .first(&mut conn())
        .optional()
        .unwrap()
}

fn set_shared_minimum(product: &Product, qty: &str) {
    diesel::update(catalog_product::table.find(product.id))
        .set(catalog_product::min_stock.eq(d(qty)))
        .execute(&mut conn())
        .unwrap();
}

async fn minimums(kassa: &Kassa) -> Value {
    let (status, body) = kassa.get_json("stock").await;
    assert_eq!(status, 200, "{body}");
    body["minimums"].clone()
}

/// Что из склада 1 и магазина 1 попало в «Заканчивается»: (место, остаток, минимум).
fn low(w: &World, product: &Product) -> Vec<(i64, Decimal, Decimal)> {
    use ombor::schema::stock_stock;
    stock_stock::table
        .inner_join(catalog_product::table)
        .filter(stock_stock::location_id.eq_any([w.wh1.id, w.shop1.id, w.shop2.id]))
        .filter(stock_stock::product_id.eq(product.id))
        .filter(stock::is_low())
        .order(stock_stock::location_id.asc())
        .select((stock_stock::location_id, stock_stock::qty, stock::place_minimum()))
        .load(&mut conn())
        .unwrap()
}

#[tokio::test]
async fn each_place_has_its_own_minimum() {
    let w = make_world();
    fill(&w);
    let shop_manager = make_manager(&w, &w.shop1, "store", "mgr");
    let wh_manager = make_manager(&w, &w.wh1, "warehouse", "whmgr");
    let shop = Kassa::enter(&shop_manager.username, Uuid::new_v4()).await;
    let second = Kassa::enter(&w.shop2_user.username, Uuid::new_v4()).await;
    let warehouse = Kassa::enter(&wh_manager.username, Uuid::new_v4()).await;
    assert_eq!(minimums(&shop).await, json!({}));

    // Общий минимум из карточки товара действует везде.
    set_shared_minimum(&w.tea, "7");
    let key = w.tea.id.to_string();
    assert_eq!(minimums(&shop).await, json!({&key: "7.000"}));
    assert_eq!(minimums(&warehouse).await, json!({&key: "7.000"}));

    // Магазин задал свой: у остальных остался общий.
    let path = format!("products/{}/minimum", w.tea.id);
    assert_eq!(shop.post_json(&path, &json!({"qty": "12"})).await, (200, json!({"product": w.tea.id, "minimum": "12.000"})));
    assert_eq!(minimums(&shop).await, json!({&key: "12.000"}));
    assert_eq!(minimums(&second).await, json!({&key: "7.000"}));
    assert_eq!(minimums(&warehouse).await, json!({&key: "7.000"}));
    // Товара в магазине ещё не было, но минимум задан: он сразу в «Заканчивается».
    assert_eq!(low(&w, &w.tea), [(w.shop1.id, d("0"), d("12"))]);

    // Ноль — не следить, даже если общий задан; повтор меняет ту же строку.
    assert_eq!(shop.post_json(&path, &json!({"qty": "0"})).await.0, 200);
    assert_eq!(own_minimum(&w.shop1, &w.tea), Some(d("0")));
    assert_eq!(minimums(&shop).await, json!({}));
    assert_eq!(low(&w, &w.tea), []);

    // Минимум — это «столько или меньше»: ровно столько уже мало.
    let here = qty(&w.wh1, &w.tea);
    let sent = json!({"qty": here.normalize().to_string()});
    assert_eq!(warehouse.post_json(&path, &sent).await.0, 200);
    assert_eq!(low(&w, &w.tea), [(w.wh1.id, here, here)]);

    // Весовой товар — дробью и с запятой, штучный — только целым.
    let sugar = format!("products/{}/minimum", w.sugar.id);
    assert_eq!(shop.post_json(&sugar, &json!({"qty": "2,5"})).await.1["minimum"], "2.500");
    for (qty, text) in [
        (json!("1.5"), "«Чай» считается в шт, нужно целое число."),
        (json!("-1"), "Количество «Чай» должно быть больше нуля."),
        (json!("много"), "Количество «Чай»: нужно число."),
    ] {
        assert_eq!(shop.post_json(&path, &json!({"qty": qty})).await, (400, json!({"error": text})), "{qty}");
    }
    assert_eq!(own_minimum(&w.shop1, &w.tea), Some(d("0")));
}

#[tokio::test]
async fn cashier_changes_the_minimum_only_with_a_manager() {
    let w = make_world();
    let mgr = make_manager(&w, &w.shop1, "store", "mgr");
    let other = make_manager(&w, &w.shop2, "store", "mgr2");
    let kassa = Kassa::enter(&w.shop1_user.username, w.device.uuid).await;
    let path = format!("products/{}/minimum", w.tea.id);
    let ask = json!({"qty": "5"});
    let refused = |text: &str| (403, json!({"error": text}));
    assert_eq!(kassa.post_json(&path, &ask).await, refused("Нужны логин и пароль менеджера."));
    let wrong = refused("Неверный логин или пароль менеджера.");
    assert_eq!(kassa.post_json(&path, &with_manager(&ask, &mgr.username, "не тот")).await, wrong);
    for user in [&other, &w.shop1_user] {
        let text = format!("{} не менеджер «Магазин 1».", user.username);
        assert_eq!(kassa.post_json(&path, &with_manager(&ask, &user.username, PASSWORD)).await, refused(&text));
    }
    assert_eq!(own_minimum(&w.shop1, &w.tea), None);
    assert_eq!(kassa.post_json(&path, &with_manager(&ask, &mgr.username, PASSWORD)).await.0, 200);
    assert_eq!(own_minimum(&w.shop1, &w.tea), Some(d("5")));
    // Руководитель компании — тоже: «менеджер и выше».
    let more = with_manager(&json!({"qty": "6"}), &w.boss.username, PASSWORD);
    assert_eq!(kassa.post_json(&path, &more).await.0, 200);
    assert_eq!(own_minimum(&w.shop1, &w.tea), Some(d("6")));

    // Чужой и неизвестный товар, чужой метод.
    let stranger = make_world();
    for id in [stranger.tea.id, i64::MAX] {
        let answer = kassa.post_json(&format!("products/{id}/minimum"), &ask).await;
        assert_eq!(answer, (400, json!({"error": "Товар не найден."})));
    }
    assert_eq!(kassa.get_json(&path).await.0, 405);
    for path in ["products/abc/minimum", "products//minimum", "products/1/other", "products/99999999999999999999/minimum"] {
        assert_eq!(kassa.post(path, &ask).await.status(), 404, "{path}");
    }
}

#[tokio::test]
async fn new_product_may_come_with_a_minimum() {
    let w = make_world();
    let kassa = Kassa::enter(&w.shop1_user.username, w.device.uuid).await;
    let new = |name: &str, minimum: Value| json!({"name": name, "unit": "pcs", "price": "1000", "minimum": minimum});
    let (status, made) = kassa.post_json("products", &new("Лимонад", json!("8"))).await;
    assert_eq!(status, 201, "{made}");
    assert_eq!(minimums(&kassa).await, json!({made["id"].to_string(): "8.000"}));
    assert_eq!(kassa.post_json("products", &new("Квас", json!(""))).await.0, 201);
    // Ошибка в минимуме: товар не создаётся наполовину.
    let answer = kassa.post_json("products", &new("Морс", json!("1.5"))).await;
    assert_eq!(answer, (400, json!({"error": "«Морс» считается в шт, нужно целое число."})));
    let count: i64 = catalog_product::table
        .filter(catalog_product::company_id.eq(w.company.id))
        .filter(catalog_product::name.eq("Морс"))
        .count()
        .get_result(&mut conn())
        .unwrap();
    assert_eq!(count, 0);
}

#[tokio::test]
async fn barcode_of_a_hidden_product_is_explained() {
    let w = make_world();
    let kassa = Kassa::enter(&w.shop1_user.username, w.device.uuid).await;
    create_barcode(&mut conn(), &w.tea, "4780000000333");
    diesel::update(catalog_product::table.find(w.tea.id)).set(catalog_product::is_active.eq(false)).execute(&mut conn()).unwrap();
    let taken = json!({"name": "Чай новый", "unit": "pcs", "price": "1", "barcode": "4780000000333"});
    let text = "Штрихкод у товара «Чай», он снят с продажи. Вернуть его можно в кабинете.";
    assert_eq!(kassa.post_json("products", &taken).await, (409, json!({"error": text})));
    // Минимум снятому с продажи не задают, и среди минимумов его нет.
    set_shared_minimum(&w.tea, "7");
    let path = format!("products/{}/minimum", w.tea.id);
    assert_eq!(kassa.post_json(&path, &json!({"qty": "5"})).await, (400, json!({"error": "Товар не найден."})));
    assert_eq!(minimums(&kassa).await, json!({}));
}

#[tokio::test]
async fn catalog_tells_how_many_products_there_are() {
    let w = make_world();
    let kassa = Kassa::enter(&w.shop1_user.username, w.device.uuid).await;
    let total = async || kassa.get_json("catalog?cursor=2099-01-01T00:00:00%2B00:00%7C0").await.1["total"].clone();
    let before = total().await.as_i64().unwrap();
    let extra = create_product(&mut conn(), &w.company, "Тест 2", "pcs", "0");
    stock::set_minimum(&mut conn(), &w.shop1, &extra, d("3")).unwrap();
    assert_eq!(total().await, json!(before + 1));
    // Товар стёрли: минимум уходит вместе с ним, касса видит, что товаров стало меньше.
    diesel::delete(ombor::schema::stock_stock::table.filter(ombor::schema::stock_stock::product_id.eq(extra.id)))
        .execute(&mut conn())
        .unwrap();
    diesel::delete(catalog_product::table.find(extra.id)).execute(&mut conn()).unwrap();
    assert_eq!(own_minimum(&w.shop1, &extra), None);
    assert_eq!(total().await, json!(before));
}
