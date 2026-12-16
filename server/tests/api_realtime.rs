//! WebSocket кассы: backend/tests/test_realtime.py и то, что видит касса в сообщениях
//! (формат json.dumps, id как пришёл, порядок ответов, закрытие 4401).
//!
//! События идут через NOTIFY и приходят с задержкой, поэтому их ждём до тишины. Тесты файла
//! идут по очереди: событие новой версии получают все кассы сразу.

mod apikit;
mod common;

use std::time::Duration;

use apikit::*;
use common::*;
use diesel::prelude::*;
use futures_util::{SinkExt, StreamExt};
use ombor::domain::{sessions, stock};
use ombor::events;
use ombor::schema::{catalog_product, companies_device, releases_kassarelease, sales_sale};
use ombor::time;
use serde_json::{Value, json};
use tokio::sync::{Mutex, MutexGuard};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use uuid::Uuid;

static ONE_AT_A_TIME: Mutex<()> = Mutex::const_new(());

/// setUp из KassaSocket: склады с товаром и вход кассы магазина 1.
async fn setup() -> (MutexGuard<'static, ()>, World, String) {
    let guard = ONE_AT_A_TIME.lock().await;
    let w = make_world();
    fill(&w);
    stock::create_receipt(&mut conn(), &w.wh2_user, &w.wh2, &json!([line(&w.tea, "10", Some("10000"))]), None, "", None).unwrap();
    let kassa = Kassa::enter(&format!("{}_shop1", w.prefix), w.device.uuid).await;
    (guard, w, kassa.token.unwrap())
}

async fn open(token: &str) -> Socket {
    let mut socket = connect(Some(token)).await.expect("сокет не открылся");
    // События от подготовки мира могли ещё не дойти: ждём, пока всё стихнет.
    events(&mut socket, QUIET).await;
    socket
}

/// Изменения делаются отдельно от сокета, как в настоящем view.
fn ship(w: &World, source: &ombor::models::Location, target: &ombor::models::Location) {
    stock::create_shipment(&mut conn(), &w.boss, source, target, &json!([line(&w.tea, "1", None)]), "").unwrap();
}

#[tokio::test]
async fn handshake_needs_a_live_session() {
    let (_alone, _w, token) = setup().await;
    for bad in [None, Some("stale")] {
        let refused = connect(bad).await;
        match refused {
            Err(tokio_tungstenite::tungstenite::Error::Http(response)) => assert_eq!(response.status(), 403, "{bad:?}"),
            other => panic!("рукопожатие без сессии прошло: {bad:?} {:?}", other.map(|_| ())),
        }
    }
    let mut socket = connect(Some(&token)).await.unwrap();
    socket.close(None).await.unwrap();
}

#[tokio::test]
async fn requests_go_through_the_same_views() {
    let (_alone, w, token) = setup().await;
    let mut socket = open(&token).await;
    let stock = ask(&mut socket, 1, "GET", "stock", None).await;
    assert_eq!(stock["status"], 200);
    assert_eq!(stock["body"]["store"], json!({}));
    assert!(stock["body"]["warehouses"][0]["stock"].get(w.tea.id.to_string()).is_some());
    let catalog = ask(&mut socket, 2, "GET", "catalog", None).await;
    assert_eq!(catalog["body"]["products"].as_array().unwrap().len(), 2);
    let shift = shift_data();
    let sale = sale_data(&shift, &w.tea, "1", "15000");
    let synced = ask(&mut socket, 3, "POST", "sync", Some(json!({"shifts": [shift], "sales": [sale]}))).await;
    assert_eq!(synced["status"], 200, "{synced}");
    assert_eq!(synced["body"]["sales"][sale["uuid"].as_str().unwrap()], Value::Null);
    // Повтор не создаёт второй чек.
    let again = ask(&mut socket, 4, "POST", "sync", Some(json!({"shifts": [shift], "sales": [sale]}))).await;
    assert_eq!(again["body"]["sales"][sale["uuid"].as_str().unwrap()], Value::Null);
    assert_eq!(ask(&mut socket, 5, "GET", "nowhere", None).await["status"], 404);
    assert_eq!(ask(&mut socket, 6, "GET", "../admin/", None).await["status"], 400);
    socket.close(None).await.unwrap();
    let sales: i64 = sales_sale::table.filter(sales_sale::store_id.eq(w.shop1.id)).count().get_result(&mut conn()).unwrap();
    assert_eq!(sales, 1);
    let version: String =
        companies_device::table.find(w.device.id).select(companies_device::app_version).first(&mut conn()).unwrap();
    assert_eq!(version, "0.2.0");
}

#[tokio::test]
async fn server_tells_only_the_right_store() {
    let (_alone, w, token) = setup().await;
    let mut socket = open(&token).await;
    // Склад 1 отгружает в магазин 1: касса магазина 1 узнаёт о поставке и об остатке склада.
    ship(&w, &w.wh1, &w.shop1);
    let seen = events(&mut socket, QUIET).await;
    assert!(seen.contains("transfers") && seen.contains("stock"), "{seen:?}");
    // Склад 2 подключён только к магазину 2: магазину 1 до него дела нет.
    ship(&w, &w.wh2, &w.shop2);
    assert!(events(&mut socket, QUIET).await.is_empty());
    // product.name = "Чай зелёный"; product.save(): post_save сообщал каталог компании.
    let (tea, company) = (w.tea.id, w.company.id);
    server()
        .db
        .tx(move |conn| {
            diesel::update(catalog_product::table.find(tea))
                .set((catalog_product::name.eq("Чай зелёный"), catalog_product::updated_at.eq(time::now())))
                .execute(conn)?;
            events::notify_catalog(conn, company)?;
            Ok(())
        })
        .await
        .unwrap();
    assert!(events(&mut socket, QUIET).await.contains("catalog"));
    socket.close(None).await.unwrap();
}

#[tokio::test]
async fn warehouse_computer_hears_about_its_stock() {
    let (_alone, w, token) = setup().await;
    let warehouse_token = Kassa::enter(&format!("{}_wh1", w.prefix), Uuid::new_v4()).await.token.unwrap();
    let mut warehouse = open(&warehouse_token).await;
    let mut store = open(&token).await;
    ship(&w, &w.wh1, &w.shop1);
    assert!(events(&mut warehouse, QUIET).await.contains("stock"));
    assert!(events(&mut store, QUIET).await.contains("stock"));
}

#[tokio::test]
async fn ended_session_closes_the_socket() {
    let (_alone, w, token) = setup().await;
    let mut socket = open(&token).await;
    // DeviceToken.objects.all().delete(): здесь — сессии этого мира.
    sessions::end_app(&mut conn(), &tokens_of(w.shop1_user.id)).unwrap();
    let message = next_text(&mut socket, Duration::from_secs(3)).await.expect("нет denied");
    assert_eq!(message, r#"{"type": "event", "what": "denied"}"#);
    assert_eq!(closed_with(&mut socket).await, Some(CloseCode::Library(4401)));
}

#[tokio::test]
async fn new_kassa_version_is_announced() {
    let (_alone, _w, token) = setup().await;
    let mut socket = open(&token).await;
    {
        let conn = &mut conn();
        conn.transaction(|conn| {
            diesel::delete(releases_kassarelease::table.filter(releases_kassarelease::version.eq("9.0.0"))).execute(conn)?;
            diesel::insert_into(releases_kassarelease::table)
                .values((
                    releases_kassarelease::version.eq("9.0.0"),
                    releases_kassarelease::installer.eq("kassa/k.exe"),
                    releases_kassarelease::signature.eq("sig"),
                    releases_kassarelease::notes.eq(""),
                    releases_kassarelease::is_published.eq(true),
                    releases_kassarelease::created_at.eq(time::now()),
                ))
                .execute(conn)?;
            events::notify_release(conn)
        })
        .unwrap();
    }
    assert!(events(&mut socket, QUIET).await.contains("update"));
    socket.close(None).await.unwrap();
}

/// Код закрытия, которым сервер закрыл сокет.
async fn closed_with(socket: &mut Socket) -> Option<CloseCode> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    loop {
        match tokio::time::timeout_at(deadline, socket.next()).await.ok()?? {
            Ok(Message::Close(frame)) => return frame.map(|frame| frame.code),
            Ok(_) => continue,
            Err(_) => return None,
        }
    }
}

// --- Что видит касса: формат сообщений ----------------------------------------------

/// Сообщения как json.dumps у Channels: пробелы после «,» и «:», не-ASCII как \uXXXX.
#[tokio::test]
async fn frames_are_byte_for_byte_like_channels() {
    let (_alone, _w, token) = setup().await;
    let mut socket = open(&token).await;
    send(&mut socket, &json!({"type": "request", "id": 5, "method": "GET", "path": "nowhere"})).await;
    assert_eq!(
        next_text(&mut socket, Duration::from_secs(5)).await.unwrap(),
        r#"{"type": "response", "id": 5, "status": 404, "body": {"error": "\u041d\u0435\u0442 \u0442\u0430\u043a\u043e\u0433\u043e \u0430\u0434\u0440\u0435\u0441\u0430."}}"#
    );
    send(&mut socket, &json!({"type": "request", "id": [1], "method": "PUT", "path": "stock"})).await;
    assert_eq!(
        next_text(&mut socket, Duration::from_secs(5)).await.unwrap(),
        r#"{"type": "response", "id": [1], "status": 400, "body": {"error": "\u041d\u0435\u0432\u0435\u0440\u043d\u044b\u0439 \u0437\u0430\u043f\u0440\u043e\u0441."}}"#
    );
    // Без id ответ всё равно приходит, с id null; ответ 204 — с body null.
    send(
        &mut socket,
        &json!({"type": "request", "method": "GET", "path": "kassa/update?version=0.1.0&target=linux&arch=x86_64"}),
    )
    .await;
    assert_eq!(
        next_text(&mut socket, Duration::from_secs(5)).await.unwrap(),
        r#"{"type": "response", "id": null, "status": 204, "body": null}"#
    );
    send(&mut socket, &json!({"type": "request", "id": 2.5, "method": "GET", "path": "sync"})).await;
    assert_eq!(
        next_text(&mut socket, Duration::from_secs(5)).await.unwrap(),
        r#"{"type": "response", "id": 2.5, "status": 405, "body": {"detail": "\u041c\u0435\u0442\u043e\u0434 \"GET\" \u043d\u0435 \u0440\u0430\u0437\u0440\u0435\u0448\u0435\u043d."}}"#
    );
    send(&mut socket, &json!({"type": "request", "id": "x", "method": "post", "path": "sync", "body": [1]})).await;
    assert_eq!(
        next_text(&mut socket, Duration::from_secs(5)).await.unwrap(),
        r#"{"type": "response", "id": "x", "status": 400, "body": {"detail": "\u041e\u0436\u0438\u0434\u0430\u0435\u0442\u0441\u044f \u043e\u0431\u044a\u0435\u043a\u0442 JSON."}}"#
    );
    send(&mut socket, &json!({"type": "request", "id": 8, "method": "POST", "path": "transfers/99999999/receive", "body": {}}))
        .await;
    assert_eq!(
        next_text(&mut socket, Duration::from_secs(5)).await.unwrap(),
        r#"{"type": "response", "id": 8, "status": 404, "body": {"detail": "No Transfer matches the given query."}}"#
    );
    socket.close(None).await.unwrap();
}

/// Не запросы молча пропускаются; запросы одной кассы отвечаются по порядку; ping получает pong.
#[tokio::test]
async fn other_messages_are_ignored_and_order_is_kept() {
    let (_alone, w, token) = setup().await;
    let mut socket = open(&token).await;
    socket.send(Message::Text(r#"{"type": "nope", "id": 1}"#.into())).await.unwrap();
    socket.send(Message::Text("[1, 2]".into())).await.unwrap();
    socket.send(Message::Text("не json".into())).await.unwrap();
    socket.send(Message::Binary(vec![1, 2, 3].into())).await.unwrap();
    socket.send(Message::Ping(b"are you there".to_vec().into())).await.unwrap();
    let pong = tokio::time::timeout(Duration::from_secs(3), socket.next()).await.unwrap().unwrap().unwrap();
    assert_eq!(pong, Message::Pong(b"are you there".to_vec().into()));
    let shift = shift_data();
    let sales: Vec<Value> = (0..3).map(|_| sale_data(&shift, &w.tea, "1", "15000")).collect();
    send(&mut socket, &json!({"type": "request", "id": 1, "method": "POST", "path": "sync", "body": {"shifts": [shift]}})).await;
    for (i, sale) in sales.iter().enumerate() {
        let body = json!({"sales": [sale]});
        send(&mut socket, &json!({"type": "request", "id": i + 2, "method": "POST", "path": "sync", "body": body})).await;
    }
    // Ответ «нет такого адреса» готов сразу, но идёт после ответов на прежние запросы.
    send(&mut socket, &json!({"type": "request", "id": 5, "method": "GET", "path": "nowhere"})).await;
    let mut ids = Vec::new();
    while ids.len() < 5 {
        let text = next_text(&mut socket, Duration::from_secs(10)).await.expect("ответы пропали");
        let message: Value = serde_json::from_str(&text).unwrap();
        if message["type"] == "response" {
            let expected = if message["id"] == 5 { 404 } else { 200 };
            assert_eq!(message["status"], expected, "{message}");
            ids.push(message["id"].as_u64().unwrap());
        }
    }
    assert_eq!(ids, vec![1, 2, 3, 4, 5]);
    socket.close(None).await.unwrap();
}

/// Выход по сокету: ответ, затем denied своей же сессии и закрытие 4401 (как у Django).
#[tokio::test]
async fn logout_over_the_socket_closes_it() {
    let (_alone, w, token) = setup().await;
    let mut socket = open(&token).await;
    let answer = ask(&mut socket, 20, "POST", "logout", None).await;
    assert_eq!((answer["status"].clone(), answer["body"].clone()), (json!(200), json!({"ok": true})));
    assert_eq!(next_text(&mut socket, Duration::from_secs(3)).await.unwrap(), r#"{"type": "event", "what": "denied"}"#);
    assert_eq!(closed_with(&mut socket).await, Some(CloseCode::Library(4401)));
    assert!(tokens_of(w.shop1_user.id).is_empty());
}

/// Строка запроса в пути раскодируется как QUERY_STRING; последнее значение побеждает.
#[tokio::test]
async fn query_string_in_path_is_decoded() {
    let (_alone, _w, token) = setup().await;
    let mut socket = open(&token).await;
    let bad = ask(&mut socket, 1, "GET", "catalog?cursor=abc", None).await;
    assert_eq!((bad["status"].clone(), bad["body"].clone()), (json!(400), json!({"error": "Неверный курсор."})));
    let good = ask(&mut socket, 2, "GET", "catalog?cursor=a+b&cursor=2000-01-01T00%3A00%3A00%2B00%3A00%7C0", None).await;
    assert_eq!(good["status"], 200);
    assert_eq!(good["body"]["products"].as_array().unwrap().len(), 2);
    socket.close(None).await.unwrap();
}

// --- Проверка поставки и изменение остатка по сокету ----------------------------------

/// Оприходование по сокету идёт тем же путём, что и по HTTP: пароль менеджера, повтор по uuid.
#[tokio::test]
async fn adjustments_go_over_the_socket() {
    let (_alone, w, token) = setup().await;
    let mgr = make_manager(&w, &w.shop1, "store", "mgr");
    let mut socket = open(&token).await;
    let info = ask(&mut socket, 1, "GET", "adjustments", None).await;
    assert_eq!(
        (info["status"].clone(), info["body"]["manager"].clone(), info["body"]["has_manager"].clone()),
        (json!(200), json!(false), json!(true))
    );
    let add = adjustment("add", &w.tea, "2", "Нашёлся при пересчёте");
    let need = ask(&mut socket, 2, "POST", "adjustments", Some(add.clone())).await;
    assert_eq!((need["status"].clone(), need["body"].clone()), (json!(403), json!({"error": "Нужны логин и пароль менеджера."})));
    let wrong = ask(&mut socket, 3, "POST", "adjustments", Some(with_manager(&add, &mgr.username, "не тот"))).await;
    assert_eq!(
        (wrong["status"].clone(), wrong["body"].clone()),
        (json!(403), json!({"error": "Неверный логин или пароль менеджера."}))
    );
    let made = ask(&mut socket, 4, "POST", "adjustments", Some(with_manager(&add, &mgr.username, PASSWORD))).await;
    assert_eq!(made["status"], 201, "{made}");
    assert_eq!(
        (made["body"]["user"].clone(), made["body"]["approved_by"].clone(), made["body"]["items"][0]["after"].clone()),
        (json!(w.shop1_user.username), json!(mgr.username), json!("2.000"))
    );
    // Остаток изменился: касса узнаёт об этом, как после любого движения.
    assert!(events(&mut socket, QUIET).await.contains("stock"));
    let again = ask(&mut socket, 5, "POST", "adjustments", Some(add)).await;
    assert_eq!((again["status"].clone(), again["body"].clone()), (json!(200), made["body"].clone()));
    assert_eq!(qty(&w.shop1, &w.tea), d("2"));
    // Других методов по сокету нет, а OPTIONS и PUT — только по HTTP.
    let put = ask(&mut socket, 6, "PUT", "adjustments", None).await;
    assert_eq!((put["status"].clone(), put["body"].clone()), (json!(400), json!({"error": "Неверный запрос."})));
    socket.close(None).await.unwrap();
}

/// Приёмка с отметками по сокету: тело сообщения разбирается так же, как тело HTTP.
#[tokio::test]
async fn shipment_check_goes_over_the_socket() {
    let (_alone, w, token) = setup().await;
    let lines = json!([line(&w.tea, "3", None), line(&w.sugar, "2", None)]);
    let t = stock::create_shipment(&mut conn(), &w.wh1_user, &w.wh1, &w.shop1, &lines, "").unwrap();
    let mut socket = open(&token).await;
    let list = ask(&mut socket, 1, "GET", "transfers", None).await;
    let shipped = list["body"]["transfers"].as_array().unwrap().iter().find(|x| x["id"] == json!(t.id)).unwrap().clone();
    let id = |n: usize| shipped["items"][n]["id"].as_i64().unwrap().to_string();
    let body = json!({
        "quantities": {id(0): "2", id(1): "2"},
        "problems": {id(0): {"kind": "damaged", "note": "помята"}},
        "note": "Принимал Иван",
    });
    let done = ask(&mut socket, 2, "POST", &format!("transfers/{}/receive", t.id), Some(body)).await;
    assert_eq!(done["status"], 200, "{done}");
    let done = &done["body"];
    assert_eq!(
        (&done["status"], &done["receive_note"], &done["problems"], &done["unsettled"]),
        (&json!("received"), &json!("Принимал Иван"), &json!(1), &json!(1))
    );
    assert_eq!(
        (&done["items"][0]["problem_label"], &done["items"][0]["note"], &done["items"][1]["problem"]),
        (&json!("Брак"), &json!("помята"), &json!(""))
    );
    let refused = ask(&mut socket, 3, "POST", &format!("transfers/{}/receive", t.id), Some(json!({"problems": [1]}))).await;
    assert_eq!((refused["status"].clone(), refused["body"].clone()), (json!(400), json!({"error": "Неверный формат данных."})));
    assert_eq!(qty(&w.shop1, &w.tea), d("2"));
    socket.close(None).await.unwrap();
}
