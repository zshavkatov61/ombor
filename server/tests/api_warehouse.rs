//! Программа Ombor на складе: тот же вход, приход со сканера, быстрый новый товар
//! (backend/tests/test_warehouse_app.py, части API; страница сессий — тесты кабинета).

mod apikit;
mod common;

use apikit::*;
use common::*;
use diesel::prelude::*;
use ombor::models::{Device, Product, Receipt};
use ombor::schema::{
    catalog_barcode, catalog_product, companies_device, stock_receipt, stock_receiptitem, stock_supplier, users_user,
};
use rust_decimal::Decimal;
use serde_json::{Value, json};
use uuid::Uuid;

/// Вход без названия компьютера, как WarehouseApp.enter: клиент с токеном, если вход удался.
async fn enter(username: &str, device: Uuid) -> (Kassa, u16, Value) {
    let mut kassa = Kassa::new();
    let (status, body) = read(kassa.login(username, device, None).await).await;
    if status == 200 {
        kassa.token = Some(body["token"].as_str().unwrap().to_string());
    }
    (kassa, status, body)
}

async fn receipt(kassa: &Kassa, items: Value, doc: Option<Uuid>) -> (u16, Value) {
    let doc = doc.unwrap_or_else(Uuid::new_v4);
    kassa.post_json("receipts", &json!({"uuid": doc.to_string(), "supplier": "ООО Поставщик", "items": items})).await
}

fn receipts_of(warehouse_id: i64) -> Vec<Receipt> {
    stock_receipt::table
        .filter(stock_receipt::warehouse_id.eq(warehouse_id))
        .select(Receipt::as_select())
        .load(&mut conn())
        .unwrap()
}

#[tokio::test]
async fn warehouse_enters_the_same_program() {
    let w = make_world();
    let computer = Uuid::new_v4();
    let (_, status, data) = enter(&format!("{}_wh1", w.prefix), computer).await;
    assert_eq!(status, 200, "{data}");
    assert_eq!(
        (&data["role"], &data["place"]["name"], &data["place"]["kind"]),
        (&json!("warehouse"), &json!("Склад 1"), &json!("warehouse"))
    );
    let device: Device = companies_device::table
        .filter(companies_device::uuid.eq(computer))
        .select(Device::as_select())
        .first(&mut conn())
        .unwrap();
    assert_eq!((device.location_id, device.name.as_str()), (w.wh1.id, "Склад"));
}

#[tokio::test]
async fn company_account_and_foreign_place_are_refused() {
    let w = make_world();
    let computer = Uuid::new_v4();
    let (_, status, _) = enter(&format!("{}_boss", w.prefix), computer).await;
    assert_eq!(status, 403);
    enter(&format!("{}_wh1", w.prefix), computer).await;
    // Тот же компьютер, но уже привязан к складу.
    let (_, status, answer) = enter(&format!("{}_shop1", w.prefix), computer).await;
    assert_eq!(status, 403);
    assert!(answer["error"].as_str().unwrap().contains("Склад 1"), "{answer}");
}

#[tokio::test]
async fn each_place_gets_only_its_own_requests() {
    let w = make_world();
    let (warehouse, _, _) = enter(&format!("{}_wh1", w.prefix), Uuid::new_v4()).await;
    let (store, _, _) = enter(&format!("{}_shop1", w.prefix), w.device.uuid).await;
    for path in ["sync", "transfers"] {
        assert_eq!(warehouse.post(path, &json!({})).await.status(), 403, "{path}");
    }
    assert_eq!(store.post("receipts", &json!({})).await.status(), 403);
    assert_eq!(store.get("suppliers").await.status(), 403);
    let (_, stock) = warehouse.get_json("stock").await;
    assert_eq!((&stock["own"], &stock["warehouses"]), (&json!({}), &json!([])));
}

#[tokio::test]
async fn scanned_receipt_adds_stock_once() {
    let w = make_world();
    diesel::update(catalog_product::table.find(w.tea.id))
        .set(catalog_product::cost_price.eq(d("9000.00")))
        .execute(&mut conn())
        .unwrap();
    let (kassa, _, _) = enter(&format!("{}_wh1", w.prefix), Uuid::new_v4()).await;
    let doc = Uuid::new_v4();
    let items = json!([{"product": w.tea.id, "qty": "12"}, {"product": w.sugar.id, "qty": "2.5", "cost": "8000"}]);
    let (status, answer) = receipt(&kassa, items.clone(), Some(doc)).await;
    assert_eq!(status, 201, "{answer}");
    assert_eq!((&answer["lines"], &answer["supplier"]), (&json!(2), &json!("ООО Поставщик")));
    // Касса отправила повторно после обрыва связи.
    let (status, again) = receipt(&kassa, items, Some(doc)).await;
    assert_eq!(status, 200);
    assert_eq!(again["number"], answer["number"]);
    assert_eq!((qty(&w.wh1, &w.tea), qty(&w.wh1, &w.sugar)), (d("12"), d("2.5")));
    let receipts = receipts_of(w.wh1.id);
    assert_eq!(receipts.len(), 1);
    let receipt = &receipts[0];
    let author: String =
        users_user::table.find(receipt.created_by_id.unwrap()).select(users_user::username).first(&mut conn()).unwrap();
    assert_eq!(author, format!("{}_wh1", w.prefix));
    let mut costs: Vec<(i64, Decimal)> = stock_receiptitem::table
        .filter(stock_receiptitem::receipt_id.eq(receipt.id))
        .select((stock_receiptitem::product_id, stock_receiptitem::cost))
        .load(&mut conn())
        .unwrap();
    costs.sort();
    assert_eq!(costs, vec![(w.tea.id, d("9000")), (w.sugar.id, d("8000"))]);
    let suppliers: Vec<String> = stock_supplier::table
        .filter(stock_supplier::company_id.eq(w.company.id))
        .select(stock_supplier::name)
        .load(&mut conn())
        .unwrap();
    assert_eq!(suppliers, vec!["ООО Поставщик"]);
    let (_, listed) = kassa.get_json("receipts").await;
    let numbers: Vec<&Value> = listed["receipts"].as_array().unwrap().iter().map(|r| &r["number"]).collect();
    assert_eq!(numbers, vec![&json!(receipt.number)]);
    let (_, stock) = kassa.get_json("stock").await;
    assert_eq!(stock["own"][w.tea.id.to_string()], "12.000");
}

#[tokio::test]
async fn receipt_checks_goods() {
    let w = make_world();
    let (kassa, _, _) = enter(&format!("{}_wh1", w.prefix), Uuid::new_v4()).await;
    let other = make_world();
    assert_eq!(receipt(&kassa, json!([]), None).await.0, 400);
    assert_eq!(receipt(&kassa, json!([{"product": other.tea.id, "qty": "1"}]), None).await.0, 400);
    assert_eq!(receipt(&kassa, json!([{"product": w.tea.id, "qty": "0"}]), None).await.0, 400);
    // Штучный товар.
    assert_eq!(receipt(&kassa, json!([{"product": w.tea.id, "qty": "1.5"}]), None).await.0, 400);
    assert_eq!(receipt(&kassa, json!(["чай"]), None).await.0, 400);
    assert!(receipts_of(w.wh1.id).is_empty());
}

#[tokio::test]
async fn unknown_barcode_becomes_a_product() {
    let w = make_world();
    let (kassa, _, _) = enter(&format!("{}_wh1", w.prefix), Uuid::new_v4()).await;
    let body = json!({"name": "Кофе молотый", "unit": "pcs", "price": "45 000", "barcode": "4780000000999"});
    let (status, answer) = kassa.post_json("products", &body).await;
    assert_eq!(status, 201, "{answer}");
    let product: Product = catalog_product::table
        .filter(catalog_product::company_id.eq(w.company.id))
        .filter(catalog_product::name.eq("Кофе молотый"))
        .select(Product::as_select())
        .first(&mut conn())
        .unwrap();
    assert_eq!(product.sale_price, d("45000"));
    assert_eq!(answer["barcodes"], json!(["4780000000999"]));
    let (status, twice) = kassa.post_json("products", &json!({"name": "Кофе", "barcode": "4780000000999"})).await;
    assert_eq!(status, 409);
    assert_eq!(twice["product"]["id"], json!(product.id));
    let codes: i64 = catalog_barcode::table
        .filter(catalog_barcode::company_id.eq(w.company.id))
        .filter(catalog_barcode::code.eq("4780000000999"))
        .count()
        .get_result(&mut conn())
        .unwrap();
    assert_eq!(codes, 1);
    assert_eq!(kassa.post("products", &json!({"name": ""})).await.status(), 400);
    assert_eq!(kassa.post("products", &json!({"name": "X", "unit": "ящик"})).await.status(), 400);
    // Новый товар сразу можно принять.
    let (status, received) = receipt(&kassa, json!([{"product": product.id, "qty": "3"}]), None).await;
    assert_eq!(status, 201, "{received}");
    assert_eq!(qty(&w.wh1, &product), d("3"));
}

/// Касса магазина тоже заводит товар («Новый товар» в «Товарах»), он сразу в каталоге компании.
#[tokio::test]
async fn store_kassa_creates_a_product_too() {
    let w = make_world();
    let (store, _, _) = enter(&format!("{}_shop1", w.prefix), w.device.uuid).await;
    let body = json!({"name": "Печенье овсяное", "unit": "pcs", "price": "12 000", "barcode": "4780000000777"});
    let (status, answer) = store.post_json("products", &body).await;
    assert_eq!(status, 201, "{answer}");
    let product: Product = catalog_product::table
        .filter(catalog_product::company_id.eq(w.company.id))
        .filter(catalog_product::name.eq("Печенье овсяное"))
        .select(Product::as_select())
        .first(&mut conn())
        .unwrap();
    assert_eq!(product.sale_price, d("12000"));
    assert_eq!(answer["barcodes"], json!(["4780000000777"]));
    assert_eq!(store.post("products", &json!({"name": ""})).await.status(), 400);
}

/// Склад меняет остаток в той же программе: менеджер склада сам, кладовщик с его логином и паролем.
#[tokio::test]
async fn warehouse_adds_and_writes_off_like_a_store() {
    let w = make_world();
    fill(&w);
    let (kassa, _, entered) = enter(&format!("{}_wh1", w.prefix), Uuid::new_v4()).await;
    assert_eq!(entered["manager"], json!(false));
    let (status, info) = kassa.get_json("adjustments").await;
    assert_eq!(info, json!({"manager": false, "has_manager": false, "adjustments": []}), "{status}");
    let off = adjustment("writeoff", &w.sugar, "0.5", "Порча");
    let nobody = "Добавлять и списывать товар может только менеджер. У «Склад 1» менеджера нет: обратитесь к администраторам.";
    assert_eq!(kassa.post_json("adjustments", &off).await, (403, json!({"error": nobody})));
    let mgr = make_manager(&w, &w.wh1, "warehouse", "mgr");
    // Менеджер магазина складу не менеджер, и менеджер другого склада тоже.
    for other in [make_manager(&w, &w.shop1, "store", "shopmgr"), make_manager(&w, &w.wh2, "warehouse", "wh2mgr")] {
        assert_eq!(
            kassa.post_json("adjustments", &with_manager(&off, &other.username, PASSWORD)).await,
            (403, json!({"error": format!("{} не менеджер «Склад 1».", other.username)}))
        );
    }
    let (status, made) = kassa.post_json("adjustments", &with_manager(&off, &mgr.username, PASSWORD)).await;
    assert_eq!(status, 201, "{made}");
    assert_eq!(
        (&made["user"], &made["approved_by"], &made["items"][0]["after"]),
        (&json!(format!("{}_wh1", w.prefix)), &json!(mgr.username), &json!("50.000"))
    );
    // Менеджер склада в своей программе проводит без подтверждения.
    let (manager, status, entered) = enter(&mgr.username, Uuid::new_v4()).await;
    assert_eq!((status, &entered["manager"]), (200, &json!(true)));
    let (status, added) = manager.post_json("adjustments", &adjustment("add", &w.tea, "5", "Нашёлся при пересчёте")).await;
    assert_eq!((status, &added["approved_by"], &added["items"][0]["after"]), (201, &Value::Null, &json!("105.000")));
    let (_, list) = kassa.get_json("adjustments").await;
    assert_eq!(list, json!({"manager": false, "has_manager": true, "adjustments": [added, made]}));
    assert_eq!((qty(&w.wh1, &w.sugar), qty(&w.wh1, &w.tea)), (d("50"), d("105")));
    assert!(journal_matches_stock());
}
