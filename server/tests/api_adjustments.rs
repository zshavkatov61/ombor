//! Оприходование и списание в программе (GET и POST adjustments): остаток меняет менеджер места,
//! за другого вошедшего логин и пароль вводит менеджер; повтор по uuid; что видит программа.

mod apikit;
mod common;

use std::sync::Arc;

use apikit::*;
use common::*;
use diesel::prelude::*;
use ombor::auth::limits;
use ombor::domain::stock;
use ombor::models::{Adjustment, Location, User};
use ombor::schema::{stock_adjustment, stock_movement, users_user};
use reqwest::Method;
use rust_decimal::Decimal;
use serde_json::{Value, json};
use uuid::Uuid;

fn keys(value: &Value) -> Vec<&str> {
    value.as_object().unwrap().keys().map(String::as_str).collect()
}

/// Документы места в базе, новые первыми.
fn adjustments_of(place: &Location) -> Vec<Adjustment> {
    stock_adjustment::table
        .filter(stock_adjustment::location_id.eq(place.id))
        .order(stock_adjustment::id.desc())
        .select(Adjustment::as_select())
        .load(&mut conn())
        .unwrap()
}

fn set_active(user: &User, on: bool) {
    diesel::update(users_user::table.find(user.id)).set(users_user::is_active.eq(on)).execute(&mut conn()).unwrap();
}

/// Магазин 1 с товаром: чай 10 шт и сахар 5,5 кг приняты со склада 1.
fn stocked(w: &World) {
    fill(w);
    let c = &mut conn();
    let lines = json!([line(&w.tea, "10", None), line(&w.sugar, "5.5", None)]);
    let t = stock::create_shipment(c, &w.wh1_user, &w.wh1, &w.shop1, &lines, "").unwrap();
    stock::receive_transfer(c, &w.shop1_user, t.id, None).unwrap();
}

/// Вход в программу: ответ целиком (флаг manager в нём).
async fn login_answer(username: &str) -> Value {
    let (status, body) = read(Kassa::new().login(username, Uuid::new_v4(), None).await).await;
    assert_eq!(status, 200, "{body}");
    body
}

#[tokio::test]
async fn manager_changes_stock_without_confirmation() {
    let w = make_world();
    stocked(&w);
    let mgr = make_manager(&w, &w.shop1, "store", "mgr");
    assert_eq!(login_answer(&mgr.username).await["manager"], json!(true));
    let kassa = Kassa::enter(&mgr.username, Uuid::new_v4()).await;
    assert_eq!(kassa.get_json("adjustments").await, (200, json!({"manager": true, "has_manager": true, "adjustments": []})));

    let add = adjustment("add", &w.tea, "3", "  Нашёлся при пересчёте ");
    let (status, made) = kassa.post_json("adjustments", &add).await;
    assert_eq!(status, 201, "{made}");
    assert_eq!(
        keys(&made),
        ["id", "uuid", "number", "kind", "kind_label", "reason", "created_at", "user", "approved_by", "items"]
    );
    assert_eq!(
        made,
        json!({"id": made["id"], "uuid": add["uuid"], "number": 1, "kind": "add", "kind_label": "Оприходование",
            "reason": "Нашёлся при пересчёте", "created_at": made["created_at"], "user": mgr.username, "approved_by": null,
            "items": [{"product": w.tea.id, "name": "Чай", "unit": "шт", "before": "10.000", "delta": "3.000", "after": "13.000"}]})
    );
    assert_eq!(keys(&made["items"][0]), ["product", "name", "unit", "before", "delta", "after"]);
    let created_at = made["created_at"].as_str().unwrap();
    assert!(created_at.ends_with("+00:00") && created_at.contains('T'), "{created_at}");

    // Списание весового товара, количество как его вводят (с запятой).
    let (status, off) = kassa.post_json("adjustments", &adjustment("writeoff", &w.sugar, "1,25", "Порча")).await;
    assert_eq!(status, 201, "{off}");
    assert_eq!((&off["number"], &off["kind"], &off["kind_label"]), (&json!(2), &json!("writeoff"), &json!("Списание")));
    assert_eq!(
        off["items"],
        json!([{"product": w.sugar.id, "name": "Сахар", "unit": "кг", "before": "5.500", "delta": "-1.250", "after": "4.250"}])
    );
    // Больше, чем есть, не списать.
    assert_eq!(
        kassa.post_json("adjustments", &adjustment("writeoff", &w.tea, "14", "Брак")).await,
        (400, json!({"error": "«Чай»: в «Магазин 1» есть 13 шт, а нужно 14."}))
    );
    assert_eq!((qty(&w.shop1, &w.tea), qty(&w.shop1, &w.sugar)), (d("13"), d("4.25")));

    let saved = adjustments_of(&w.shop1);
    let who: Vec<(&str, Option<i64>, Option<i64>)> =
        saved.iter().map(|a| (a.kind.as_str(), a.created_by_id, a.approved_by_id)).collect();
    assert_eq!(who, [("writeoff", Some(mgr.id), None), ("add", Some(mgr.id), None)]);
    let moves: Vec<(String, Decimal)> = stock_movement::table
        .filter(stock_movement::location_id.eq(w.shop1.id))
        .filter(stock_movement::kind.eq_any(["add", "writeoff"]))
        .order(stock_movement::id.asc())
        .select((stock_movement::kind, stock_movement::delta))
        .load(&mut conn())
        .unwrap();
    assert_eq!(moves, [("add".to_string(), d("3")), ("writeoff".to_string(), d("-1.25"))]);
    // Список: новые первыми, в том же виде, что и ответ.
    let (_, list) = kassa.get_json("adjustments").await;
    assert_eq!(list["adjustments"], json!([off, made]));
    assert!(journal_matches_stock());
}

#[tokio::test]
async fn cashier_needs_the_manager_login() {
    let w = make_world();
    stocked(&w);
    let mgr = make_manager(&w, &w.shop1, "store", "mgr");
    diesel::update(users_user::table.find(mgr.id)).set(users_user::name.eq("Анна Каримова")).execute(&mut conn()).unwrap();
    // Отключённый менеджер не подтверждает, но магазину хватает и одного действующего.
    let retired = make_manager(&w, &w.shop1, "store", "old");
    set_active(&retired, false);
    let helper = create_user(&mut conn(), &format!("{}_helper", w.prefix), &w.company, "store", Some(&w.shop1));
    let other_shop = make_manager(&w, &w.shop2, "store", "mgr2");
    let warehouse = make_manager(&w, &w.wh1, "warehouse", "whmgr");
    let boss = set_manager(&w.boss, true);
    assert_eq!(login_answer(&w.shop1_user.username).await["manager"], json!(false));
    let kassa = Kassa::enter(&w.shop1_user.username, w.device.uuid).await;
    let (status, info) = kassa.get_json("adjustments").await;
    assert_eq!((status, &info["manager"], &info["has_manager"]), (200, &json!(false), &json!(true)));

    let add = adjustment("add", &w.tea, "2", "Вернули без чека");
    let refused = |text: &str| (403, json!({"error": text}));
    let need = refused("Нужны логин и пароль менеджера.");
    assert_eq!(kassa.post_json("adjustments", &add).await, need);
    let blocks = [
        json!(null),
        json!("x"),
        json!([mgr.username, PASSWORD]),
        json!({}),
        json!({"username": "  ", "password": PASSWORD}),
        json!({"username": mgr.username, "password": ""}),
        json!({"username": mgr.username}),
    ];
    for block in blocks {
        let mut body = add.clone();
        body["manager"] = block.clone();
        assert_eq!(kassa.post_json("adjustments", &body).await, need, "{block}");
    }
    // Неизвестный логин, отключённый, неверный пароль: один ответ на всё.
    let wrong = refused("Неверный логин или пароль менеджера.");
    // Логин и пароль длиннее настоящих отвергаются сразу.
    let (long_login, long_password) = ("я".repeat(300), "x".repeat(5000));
    for (username, password) in [
        (mgr.username.as_str(), "не тот"),
        ("nobody-at-all", PASSWORD),
        (retired.username.as_str(), PASSWORD),
        (long_login.as_str(), PASSWORD),
        (mgr.username.as_str(), long_password.as_str()),
    ] {
        assert_eq!(kassa.post_json("adjustments", &with_manager(&add, username, password)).await, wrong, "{username}");
    }
    // Пароль верный, но это не менеджер этого магазина.
    for user in [&w.shop1_user, &helper, &other_shop, &warehouse, &boss] {
        assert_eq!(
            kassa.post_json("adjustments", &with_manager(&add, &user.username, PASSWORD)).await,
            refused(&format!("{} не менеджер «Магазин 1».", user.username)),
            "{}",
            user.username
        );
    }
    assert!(adjustments_of(&w.shop1).is_empty());
    assert_eq!(qty(&w.shop1, &w.tea), d("10"));

    // Менеджер ввёл свой логин (с пробелами, как набрали) и пароль: провёл кассир, подтвердил менеджер.
    let answer = kassa.post("adjustments", &with_manager(&add, &format!(" {} ", mgr.username), PASSWORD)).await;
    assert_eq!(answer.status(), 201);
    let text = answer.text().await.unwrap();
    assert!(!text.contains(PASSWORD), "пароль в ответе: {text}");
    let made: Value = serde_json::from_str(&text).unwrap();
    assert_eq!((&made["user"], &made["approved_by"]), (&json!(w.shop1_user.username), &json!("Анна Каримова")));
    assert_eq!(made["items"][0]["after"], "12.000");
    let saved = &adjustments_of(&w.shop1)[0];
    assert_eq!(
        (saved.created_by_id, saved.approved_by_id, saved.uuid),
        (Some(w.shop1_user.id), Some(mgr.id), Some(add_uuid(&add)))
    );
    assert_eq!(qty(&w.shop1, &w.tea), d("12"));
    let (_, list) = kassa.get_json("adjustments").await;
    assert_eq!(list["adjustments"], json!([made]));
    // Менеджер, которого сняли с менеджеров, больше не подтверждает (у магазина есть другой).
    make_manager(&w, &w.shop1, "store", "deputy");
    set_manager(&mgr, false);
    let writeoff = adjustment("writeoff", &w.tea, "1", "Брак");
    assert_eq!(
        kassa.post_json("adjustments", &with_manager(&writeoff, &mgr.username, PASSWORD)).await,
        refused("Анна Каримова не менеджер «Магазин 1».")
    );
    assert!(journal_matches_stock());
}

fn add_uuid(body: &Value) -> Uuid {
    Uuid::parse_str(body["uuid"].as_str().unwrap()).unwrap()
}

#[tokio::test]
async fn without_a_manager_only_admins_can_help() {
    let w = make_world();
    let shop1_manager = make_manager(&w, &w.shop1, "store", "mgr");
    // Отключённый менеджер и аккаунт компании с отметкой магазину 2 не помогут.
    let retired = make_manager(&w, &w.shop2, "store", "old");
    set_active(&retired, false);
    set_manager(&w.boss, true);
    let kassa = Kassa::enter(&w.shop2_user.username, Uuid::new_v4()).await;
    assert_eq!(kassa.get_json("adjustments").await, (200, json!({"manager": false, "has_manager": false, "adjustments": []})));
    let text = "Добавлять и списывать товар может только менеджер. У «Магазин 2» менеджера нет: обратитесь к администраторам.";
    let add = adjustment("add", &w.tea, "1", "Нашёлся");
    for body in [
        add.clone(),
        with_manager(&add, &shop1_manager.username, PASSWORD),
        with_manager(&add, &w.boss.username, PASSWORD),
        with_manager(&add, &retired.username, PASSWORD),
    ] {
        assert_eq!(kassa.post_json("adjustments", &body).await, (403, json!({"error": text})));
    }
    assert!(adjustments_of(&w.shop2).is_empty());
    // Админка назначила менеджера: теперь нужен его логин и пароль.
    let mgr = make_manager(&w, &w.shop2, "store", "mgr2");
    assert_eq!(kassa.get_json("adjustments").await.1["has_manager"], json!(true));
    assert_eq!(kassa.post_json("adjustments", &add).await, (403, json!({"error": "Нужны логин и пароль менеджера."})));
    assert_eq!(kassa.post_json("adjustments", &with_manager(&add, &mgr.username, PASSWORD)).await.0, 201);
    assert_eq!(qty(&w.shop2, &w.tea), d("1"));
}

#[tokio::test]
async fn manager_password_guessing_is_limited_like_login() {
    let w = make_world();
    let mgr = make_manager(&w, &w.shop1, "store", "mgr");
    let kassa = Kassa::enter(&w.shop1_user.username, w.device.uuid).await;
    let add = adjustment("add", &w.tea, "1", "Нашёлся");
    let guess = with_manager(&add, &mgr.username, "не тот");
    let wrong = (403, json!({"error": "Неверный логин или пароль менеджера."}));
    // Удачная проверка обнуляет счёт.
    for _ in 1..limits::MAX_FAILURES {
        assert_eq!(kassa.post_json("adjustments", &guess).await, wrong);
    }
    let fresh = with_manager(&adjustment("add", &w.tea, "1", "Нашёлся"), &mgr.username, PASSWORD);
    assert_eq!(kassa.post_json("adjustments", &fresh).await.0, 201);
    for _ in 0..limits::MAX_FAILURES {
        assert_eq!(kassa.post_json("adjustments", &guess).await, wrong);
    }
    let blocked = (429, json!({"error": limits::MESSAGE}));
    // Теперь не проходит и верный пароль...
    assert_eq!(kassa.post_json("adjustments", &with_manager(&add, &mgr.username, PASSWORD)).await, blocked);
    // ...и вход в программу под этим логином с того же адреса: счёт общий со входом.
    assert_eq!(read(Kassa::new().login(&mgr.username, Uuid::new_v4(), None).await).await, blocked);
    // Документ без логина менеджера счёт не трогает и отвечает как обычно.
    assert_eq!(kassa.post_json("adjustments", &add).await, (403, json!({"error": "Нужны логин и пароль менеджера."})));
    // С другого адреса пароль проверяется.
    let elsewhere = kassa
        .request(Method::POST, "adjustments")
        .header("X-Forwarded-For", "198.51.100.7")
        .json(&with_manager(&add, &mgr.username, PASSWORD))
        .send()
        .await
        .unwrap();
    assert_eq!(read(elsewhere).await.0, 201);
    assert_eq!(qty(&w.shop1, &w.tea), d("2"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_same_document_is_made_once() {
    let w = make_world();
    let mgr = make_manager(&w, &w.shop1, "store", "mgr");
    let kassa = Kassa::enter(&w.shop1_user.username, w.device.uuid).await;
    let add = adjustment("add", &w.tea, "4", "Нашёлся");
    let confirmed = with_manager(&add, &mgr.username, PASSWORD);
    let (status, made) = kassa.post_json("adjustments", &confirmed).await;
    assert_eq!(status, 201, "{made}");
    // Повтор после обрыва связи: тот же документ, и пароль уже не проверяется (окно его стёрло).
    assert_eq!(kassa.post_json("adjustments", &confirmed).await, (200, made.clone()));
    assert_eq!(kassa.post_json("adjustments", &add).await, (200, made.clone()));
    assert_eq!(kassa.post_json("adjustments", &with_manager(&add, &mgr.username, "не тот")).await, (200, made.clone()));
    assert_eq!(qty(&w.shop1, &w.tea), d("4"));
    // Тот же uuid у другого магазина — свой документ.
    let other_mgr = make_manager(&w, &w.shop2, "store", "mgr2");
    let other = Kassa::enter(&other_mgr.username, Uuid::new_v4()).await;
    let (status, theirs) = other.post_json("adjustments", &add).await;
    assert_eq!((status, &theirs["uuid"], &theirs["number"]), (201, &made["uuid"], &json!(2)));
    assert_eq!((qty(&w.shop1, &w.tea), qty(&w.shop2, &w.tea)), (d("4"), d("4")));

    // Пять одновременных повторов нового документа: проведён один раз, все получают его.
    let kassa = Arc::new(kassa);
    let again = with_manager(&adjustment("writeoff", &w.tea, "1", "Брак"), &mgr.username, PASSWORD);
    let tasks: Vec<_> = (0..5)
        .map(|_| {
            let (kassa, body) = (kassa.clone(), again.clone());
            tokio::spawn(async move { kassa.post_json("adjustments", &body).await })
        })
        .collect();
    let mut statuses = Vec::new();
    let mut answers = Vec::new();
    for task in tasks {
        let (status, answer) = task.await.unwrap();
        statuses.push(status);
        answers.push(answer);
    }
    statuses.sort();
    assert_eq!(statuses, [200, 200, 200, 200, 201]);
    assert!(answers.windows(2).all(|pair| pair[0] == pair[1]), "{answers:?}");
    assert_eq!(qty(&w.shop1, &w.tea), d("3"));
    assert_eq!(adjustments_of(&w.shop1).len(), 2);
    assert!(journal_matches_stock());
}

#[tokio::test]
async fn documents_are_checked_before_the_password() {
    let w = make_world();
    let other = make_world();
    let mgr = make_manager(&w, &w.shop1, "store", "mgr");
    let kassa = Kassa::enter(&w.shop1_user.username, w.device.uuid).await;
    let mut no_kind = adjustment("add", &w.tea, "1", "Нашёлся");
    no_kind.as_object_mut().unwrap().remove("kind");
    let mut no_reason = adjustment("add", &w.tea, "1", "");
    no_reason.as_object_mut().unwrap().remove("reason");
    let cases = [
        (json!({"kind": "add", "reason": "x", "items": [line(&w.tea, "1", None)]}), "Неверный номер документа."),
        (json!({"uuid": "x", "kind": "add", "reason": "x", "items": [line(&w.tea, "1", None)]}), "Неверный номер документа."),
        (adjustment("count", &w.tea, "1", "Пересчёт"), "Неизвестный вид изменения."),
        (adjustment("return", &w.tea, "1", "Вернули"), "Неизвестный вид изменения."),
        (no_kind, "Неизвестный вид изменения."),
        (adjustment("add", &w.tea, "1", " \t "), "Укажите причину."),
        (no_reason, "Укажите причину."),
        (adjustment("writeoff", &w.tea, "0", "Брак"), "Количество «Чай» должно быть больше нуля."),
        (adjustment("add", &w.tea, "-1", "Нашёлся"), "Количество «Чай» должно быть больше нуля."),
        (adjustment("add", &w.tea, "1.5", "Нашёлся"), "«Чай» считается в шт, нужно целое число."),
        (adjustment("add", &w.sugar, "abc", "Нашёлся"), "Количество «Сахар»: нужно число."),
        (adjustment("add", &other.tea, "1", "Нашёлся"), "Товар не найден."),
        (json!({"uuid": Uuid::new_v4(), "kind": "add", "reason": "x", "items": []}), "Добавьте хотя бы один товар."),
        (json!({"uuid": Uuid::new_v4(), "kind": "add", "reason": "x"}), "Добавьте хотя бы один товар."),
        (
            json!({"uuid": Uuid::new_v4(), "kind": "add", "reason": "x", "items": [line(&w.tea, "1", None), line(&w.tea, "2", None)]}),
            "«Чай» указан дважды.",
        ),
    ];
    // Каждая ошибка с неверным паролем менеджера: до пароля дело не доходит, попытки не считаются.
    for (body, text) in &cases {
        let body = with_manager(body, &mgr.username, "не тот");
        assert_eq!(kassa.post_json("adjustments", &body).await, (400, json!({"error": text})), "{text}");
    }
    assert_eq!(kassa.post_json("adjustments", &json!([1])).await, (400, json!({"detail": "Ожидается объект JSON."})));
    assert!(adjustments_of(&w.shop1).is_empty());
    let good = with_manager(&adjustment("add", &w.tea, "1", "Нашёлся"), &mgr.username, PASSWORD);
    assert_eq!(kassa.post_json("adjustments", &good).await.0, 201);
}

#[tokio::test]
async fn route_methods_and_options() {
    let w = make_world();
    let open = Kassa::new();
    // Сначала вход: без токена любой метод — 401, тело не разбирается.
    for method in ["GET", "POST", "OPTIONS", "PUT"] {
        let answer = open.request(Method::from_bytes(method.as_bytes()).unwrap(), "adjustments").json(&json!([1])).send().await;
        let answer = answer.unwrap();
        assert_eq!(
            (answer.headers()["www-authenticate"].to_str().unwrap(), answer.headers()["allow"].to_str().unwrap()),
            ("Token", "GET, POST, OPTIONS")
        );
        assert_eq!(read(answer).await, (401, json!({"detail": "Учетные данные не были предоставлены."})), "{method}");
    }
    let stale = open.request(Method::POST, "adjustments").header("Authorization", "Token stale").json(&json!({})).send().await;
    assert_eq!(read(stale.unwrap()).await, (401, json!({"detail": "Сессия кассы завершена. Войдите заново."})));
    let kassa = Kassa::enter(&w.shop1_user.username, w.device.uuid).await;
    let options = kassa.request(Method::OPTIONS, "adjustments").send().await.unwrap();
    assert_eq!(options.headers()["allow"], "GET, POST, OPTIONS");
    assert_eq!(
        read(options).await,
        (
            200,
            json!({
                "name": "Adjustments",
                "description": "Оприходование и списание в программе. Остаток меняет менеджер места: за другого вошедшего \
                    он вводит свой логин и пароль. Повтор с тем же uuid вернёт уже проведённое.",
                "renders": ["application/json", "text/html"],
                "parses": ["application/json"],
            })
        )
    );
    let put = kassa.request(Method::PUT, "adjustments").json(&json!({})).send().await.unwrap();
    assert_eq!(put.headers()["allow"], "GET, POST, OPTIONS");
    assert_eq!(read(put).await, (405, json!({"detail": "Метод \"PUT\" не разрешен."})));
    let head = kassa.request(Method::HEAD, "adjustments").send().await.unwrap();
    assert_eq!(head.status(), 405);
    let answer = kassa.get("adjustments").await;
    assert_eq!(
        (answer.headers()["allow"].to_str().unwrap(), answer.headers()["content-type"].to_str().unwrap()),
        ("GET, POST, OPTIONS", "application/json")
    );
    // Тело не JSON: как у остальных адресов.
    let plain = kassa.request(Method::POST, "adjustments").header("Content-Type", "text/plain").body("{}").send().await.unwrap();
    assert_eq!(read(plain).await, (415, json!({"detail": "Неподдерживаемый тип данных \"text/plain\" в запросе."})));
    // Только точный адрес.
    assert_eq!(kassa.get("adjustments/").await.status(), 404);
    assert_eq!(kassa.get("adjustments/1").await.status(), 404);
}

#[tokio::test]
async fn list_shows_the_latest_thirty_of_this_place() {
    let w = make_world();
    stocked(&w);
    let c = &mut conn();
    // Кабинет: пересчёт и оприходования без uuid и подтверждения; у магазина 2 свои.
    let count =
        stock::create_adjustment(c, &w.shop1_user, &w.shop1, "count", &json!([line(&w.sugar, "5", None)]), "Пересчёт").unwrap();
    let mut made = vec![count.id];
    for _ in 0..30 {
        let one =
            stock::create_adjustment(c, &w.shop1_user, &w.shop1, "add", &json!([line(&w.tea, "1", None)]), "Нашли").unwrap();
        made.push(one.id);
    }
    stock::create_adjustment(c, &w.shop2_user, &w.shop2, "add", &json!([line(&w.tea, "1", None)]), "Нашли").unwrap();
    let kassa = Kassa::enter(&w.shop1_user.username, w.device.uuid).await;
    let (status, list) = kassa.get_json("adjustments").await;
    assert_eq!(status, 200);
    assert_eq!(keys(&list), ["manager", "has_manager", "adjustments"]);
    let shown: Vec<i64> = list["adjustments"].as_array().unwrap().iter().map(|a| a["id"].as_i64().unwrap()).collect();
    let newest: Vec<i64> = made.iter().rev().take(30).copied().collect();
    assert_eq!(shown, newest);
    let last = &list["adjustments"][0];
    assert_eq!(
        (&last["uuid"], &last["kind_label"], &last["user"], &last["approved_by"], &last["items"][0]["after"]),
        (&Value::Null, &json!("Оприходование"), &json!(w.shop1_user.username), &Value::Null, &json!("40.000"))
    );
    // Пересчёт тоже виден, пока он среди последних.
    stock::create_adjustment(c, &w.shop1_user, &w.shop1, "count", &json!([line(&w.tea, "7", None)]), "Пересчёт").unwrap();
    let (_, list) = kassa.get_json("adjustments").await;
    let first = &list["adjustments"][0];
    assert_eq!(
        (&first["kind"], &first["kind_label"], &first["items"][0]["delta"], &first["items"][0]["after"]),
        (&json!("count"), &json!("Инвентаризация"), &json!("-33.000"), &json!("7.000"))
    );
    assert_eq!(list["adjustments"].as_array().unwrap().len(), 30);
}
