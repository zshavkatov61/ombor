//! Касса против настоящего сервера с демо-данными:
//! OMBOR_TEST_SERVER=http://localhost:8010 cargo test --test live
//! Без переменной тест пропускается.

use kassa::api::Api;
use kassa::db::{Cart, CartLine, Db, RefundLine};
use kassa::fiscal::NoFiscal;
use kassa::{num, printer, sync};
use serde_json::json;
use std::io::Read;
use std::net::TcpListener;
use std::sync::Mutex;

#[test]
fn full_day_at_the_shop() {
    let Ok(server) = std::env::var("OMBOR_TEST_SERVER") else {
        eprintln!("OMBOR_TEST_SERVER не задан, пропускаю");
        return;
    };
    let db = Mutex::new(Db::memory().unwrap());
    let lock = || sync::lock(&db);
    assert!(sync::login(&db, &server, "demo_shop1", "wrong", "Тест").unwrap_err().contains("Неверный"));
    assert!(sync::login(&db, &server, "demo_boss", "Demo-2026", "Тест").unwrap_err().contains("магазина"));
    sync::login(&db, &server, "demo_shop1", "Demo-2026", "Тестовая касса").unwrap();
    sync::run(&db, false).unwrap();

    let rice = lock().scan("2000000000015").unwrap().unwrap().product;
    assert_eq!(rice.name, "Рис лазер");
    assert!(rice.stock > 0);
    lock().open_shift(num::parse("100 000", num::MONEY).unwrap()).unwrap();
    let qty = 1_250;
    let total = num::line_total(rice.price, qty) - 50_000;
    let cart = Cart {
        lines: vec![CartLine { product: rice.id, qty, mark: String::new() }],
        discount: 50_000,
        card: 100_000,
        given: total,
        expected_total: total,
    };
    let sale = lock().sell(&cart, &NoFiscal).unwrap();

    // Чек уходит на «принтер» целиком.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let settings = printer::Settings {
        kind: "network".into(),
        target: listener.local_addr().unwrap().to_string(),
        ..Default::default()
    };
    let bytes = printer::receipt_bytes(&lock(), &settings, &sale).unwrap();
    printer::send(&settings, &bytes).unwrap();
    let mut got = vec![];
    listener.accept().unwrap().0.read_to_end(&mut got).unwrap();
    assert_eq!(got, bytes);

    sync::run(&db, false).unwrap();
    assert_eq!(lock().unsent().unwrap(), (0, 0), "{:?}", lock().receipt(&sale.uuid).unwrap().error);
    assert_eq!(lock().scan("2000000000015").unwrap().unwrap().product.stock, rice.stock - qty);

    let back = lock().refund(&sale.uuid, &[RefundLine { pos: 1, qty }], false, &NoFiscal).unwrap();
    assert_eq!(back.total, sale.total);
    assert!(sync::logout(&db).unwrap_err().contains("смену"));
    lock().close_shift(0).unwrap();
    sync::run(&db, false).unwrap();
    assert_eq!(lock().unsent().unwrap(), (0, 0), "{:?}", lock().receipt(&back.uuid).unwrap().error);
    assert_eq!(lock().unsent_shifts().unwrap(), 0);
    assert_eq!(lock().scan("2000000000015").unwrap().unwrap().product.stock, rice.stock);

    // Заявка на склад и её отмена.
    let api = Api::new(&server, &lock().text("token").unwrap());
    let warehouse = lock().warehouses().unwrap()[0]["id"].clone();
    let goods = lock().warehouse_goods(warehouse.as_i64().unwrap(), "рис").unwrap();
    assert!(goods[0]["there"].as_i64().unwrap() > 0);
    let order = json!({"uuid": uuid(), "warehouse": warehouse, "items": [{"product": rice.id, "qty": "2.5"}]});
    let created = api.post("transfers", &order).unwrap();
    assert_eq!(api.post("transfers", &order).unwrap()["id"], created["id"]);
    let canceled = api.post(&format!("transfers/{}/cancel", created["id"]), &json!({})).unwrap();
    assert_eq!(canceled["status"], "canceled");

    sync::logout(&db).unwrap();
    // Сервер недоступен: касса не падает и честно говорит, что связи нет.
    let dead = Api::new("http://127.0.0.1:9", "").get("stock");
    assert!(matches!(dead, Err(kassa::api::Fail::Offline(_))));
}

fn uuid() -> String {
    Db::memory().unwrap().text("device_uuid").unwrap()
}
