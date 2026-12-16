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
    let settings =
        printer::Settings { kind: "network".into(), target: listener.local_addr().unwrap().to_string(), ..Default::default() };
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

/// Проверка поставки с расхождениями и изменение остатка с подтверждением менеджера, против
/// сервера с демо-данными и менеджером demo_mgr3 в магазине demo_shop3:
/// OMBOR_TEST_SERVER=http://localhost:8090 cargo test --test live
#[test]
fn shipment_check_and_manager() {
    use kassa::goods::{self, Manager};
    use kassa::supply::{self, Problem};
    use std::collections::HashMap;
    let Ok(server) = std::env::var("OMBOR_TEST_SERVER") else {
        eprintln!("OMBOR_TEST_SERVER не задан, пропускаю");
        return;
    };
    let db = Mutex::new(Db::memory().unwrap());
    let lock = || sync::lock(&db);
    sync::login(&db, &server, "demo_shop3", "Demo-2026", "Касса проверки").unwrap();
    assert_ne!(lock().text("manager").unwrap(), "1", "кассир не менеджер");
    sync::run(&db, false).unwrap();
    let api = Api::new(&server, &lock().text("token").unwrap());

    // Поставка в пути: первой строки приехало на 2 меньше, второй на 1 больше.
    let list = api.get("transfers").unwrap();
    let shipped = list["transfers"].as_array().unwrap().iter().find(|t| t["incoming"] == true && t["status"] == "shipped");
    let shipped = shipped.expect("в демо-данных у магазина 3 есть поставка в пути").clone();
    let items = shipped["items"].as_array().unwrap();
    let qty = |v: &serde_json::Value| num::parse(v.as_str().unwrap(), num::QTY).unwrap();
    let (first, second) = (&items[0], &items[1]);
    let mut counted = HashMap::new();
    counted.insert(first["id"].to_string(), qty(&first["shipped"]) - 2_000);
    counted.insert(second["id"].to_string(), qty(&second["shipped"]) + 1_000);
    let mut problems = HashMap::new();
    problems.insert(first["id"].to_string(), Problem { kind: "short".into(), note: "коробка вскрыта".into() });
    let body = supply::receive_body(&counted, &problems, "водитель опоздал").unwrap();
    let done = api.post(&format!("transfers/{}/receive", shipped["id"]), &body).unwrap();
    assert_eq!(
        (done["status"].as_str(), done["problems"].as_i64(), done["unsettled"].as_i64()),
        (Some("received"), Some(2), Some(1))
    );
    assert_eq!(done["receive_note"], "водитель опоздал");
    let lines = done["items"].as_array().unwrap();
    assert_eq!((lines[0]["problem"].as_str(), lines[0]["problem_label"].as_str()), (Some("short"), Some("Недостача")));
    assert_eq!(lines[0]["note"], "коробка вскрыта");
    assert_eq!((lines[1]["problem"].as_str(), lines[1]["problem_label"].as_str()), (Some("extra"), Some("Лишнее")));
    assert_eq!((lines[0]["settled"].as_str(), lines[0]["settled_label"].as_str()), (Some(""), Some("")));
    let again = api.post(&format!("transfers/{}/receive", shipped["id"]), &body).unwrap_err().text();
    assert!(again.contains("Принять нельзя"), "{again}");

    // Остаток меняет менеджер: кассир без его логина, с чужим логином и с неверным паролем не может.
    sync::run(&db, false).unwrap();
    let info = api.get("adjustments").unwrap();
    assert_eq!((info["manager"].as_bool(), info["has_manager"].as_bool()), (Some(false), Some(true)));
    let product = lines[0]["product"].as_i64().unwrap();
    let before = lock().card(product).unwrap().product.stock;
    let id = uuid();
    let send = |manager: Option<&Manager>| {
        let change = goods::change(&lock(), "add", product, "3", "Нашёлся при пересчёте", manager, &id).unwrap();
        api.post("adjustments", &change.body).map_err(|e| e.text())
    };
    assert!(send(None).unwrap_err().contains("Нужны логин и пароль менеджера"));
    let wrong = Manager { username: "demo_mgr3".into(), password: "не тот".into() };
    assert!(send(Some(&wrong)).unwrap_err().contains("Неверный логин или пароль менеджера"));
    let stranger = Manager { username: "demo_shop1".into(), password: "Demo-2026".into() };
    let refused = send(Some(&stranger)).unwrap_err();
    assert!(refused.contains("не менеджер «Магазин Юнусабад»"), "{refused}");
    let manager = Manager { username: "demo_mgr3".into(), password: "Demo-2026".into() };
    let change = goods::change(&lock(), "add", product, "3", "Нашёлся при пересчёте", Some(&manager), &id).unwrap();
    let made = api.post("adjustments", &change.body).unwrap();
    assert_eq!((made["kind"].as_str(), made["approved_by"].as_str()), (Some("add"), Some("Менеджер Ахмад")));
    assert_eq!(qty(&made["items"][0]["delta"]), 3_000);
    let (was, now) = lock().adjusted(product, &made, change.delta).unwrap();
    assert_eq!((was, now), (before, before + 3_000));
    assert_eq!(api.post("adjustments", &change.body).unwrap()["id"], made["id"], "повтор не проводится второй раз");
    sync::run(&db, false).unwrap();
    assert_eq!(lock().card(product).unwrap().product.stock, before + 3_000);

    // Вошёл сам менеджер: подтверждать не нужно.
    sync::logout(&db).unwrap();
    sync::login(&db, &server, "demo_mgr3", "Demo-2026", "Касса проверки").unwrap();
    assert_eq!(lock().text("manager").unwrap(), "1");
    let api = Api::new(&server, &lock().text("token").unwrap());
    let change = goods::change(&lock(), "writeoff", product, "1", "Брак", None, &uuid()).unwrap();
    let made = api.post("adjustments", &change.body).unwrap();
    assert!(made["approved_by"].is_null());
    assert_eq!(qty(&made["items"][0]["delta"]), -1_000);
    sync::logout(&db).unwrap();

    // В магазине без менеджера кассиру отвечают, что нужно обратиться к администраторам.
    // Другой магазин — другая касса: компьютер привязан к одному месту.
    let db = Mutex::new(Db::memory().unwrap());
    let lock = || sync::lock(&db);
    sync::login(&db, &server, "demo_shop1", "Demo-2026", "Касса магазина 1").unwrap();
    sync::run(&db, false).unwrap();
    let api = Api::new(&server, &lock().text("token").unwrap());
    let info = api.get("adjustments").unwrap();
    assert_eq!((info["manager"].as_bool(), info["has_manager"].as_bool()), (Some(false), Some(false)));
    let change = goods::change(&lock(), "writeoff", product, "1", "Брак", None, &uuid()).unwrap();
    let refused = api.post("adjustments", &change.body).unwrap_err().text();
    assert!(refused.contains("обратитесь к администраторам"), "{refused}");
    sync::logout(&db).unwrap();
}
