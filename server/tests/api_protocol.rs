//! Что касса видит в ответах API: поля JSON и их порядок, форматы строк, тексты ошибок,
//! коды и заголовки. Ожидания сняты с Django и DRF в контейнере (config.settings.test).

mod apikit;
mod common;

use std::sync::Arc;

use apikit::*;
use chrono::TimeDelta;
use common::*;
use diesel::prelude::*;
use ombor::domain::stock;
use ombor::models::Device;
use ombor::schema::*;
use ombor::time;
use reqwest::Method;
use serde_json::{Value, json};
use uuid::Uuid;

fn keys(value: &Value) -> Vec<&str> {
    value.as_object().unwrap().keys().map(String::as_str).collect()
}

/// Запрос с любым телом и Content-Type.
async fn raw(kassa: &Kassa, method: &str, path: &str, body: &[u8], content_type: Option<&str>) -> reqwest::Response {
    let mut request = kassa.request(Method::from_bytes(method.as_bytes()).unwrap(), path).body(body.to_vec());
    if let Some(content_type) = content_type {
        request = request.header("Content-Type", content_type);
    }
    request.send().await.unwrap()
}

fn device(id: i64) -> Device {
    companies_device::table.find(id).select(Device::as_select()).first(&mut conn()).unwrap()
}

// --- Вход ----------------------------------------------------------------------

#[tokio::test]
async fn login_answer_is_byte_for_byte_drf() {
    let w = make_world();
    let answer = Kassa::new().login(&format!("{}_shop1", w.prefix), w.device.uuid, Some("Касса у входа")).await;
    assert_eq!(answer.status(), 200);
    assert_eq!(answer.headers()["content-type"], "application/json");
    assert_eq!(answer.headers()["allow"], "POST, OPTIONS");
    assert_eq!(answer.headers()["content-language"], "ru");
    assert_eq!(answer.headers()["vary"], "Accept, Accept-Language, Cookie, origin");
    assert!(answer.headers().get("www-authenticate").is_none());
    let text = answer.text().await.unwrap();
    let body: Value = serde_json::from_str(&text).unwrap();
    let token = body["token"].as_str().unwrap();
    assert_eq!(token.len(), 43);
    assert!(token.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'));
    let place = format!(r#"{{"id":{},"name":"Магазин 1","address":"","kind":"store"}}"#, w.shop1.id);
    let expected = format!(
        r#"{{"token":"{token}","role":"store","company":{{"name":"{}","tin":""}},"place":{place},"store":{place},"cashier":"{}_shop1","device":"Касса 1","manager":false}}"#,
        w.company.name, w.prefix
    );
    assert_eq!(text, expected);
}

#[tokio::test]
async fn login_names_new_computers_and_replaces_old_sessions() {
    let w = make_world();
    // Новый компьютер склада без названия — «Склад»; длинное название режется до 100 знаков.
    let computer = Uuid::new_v4();
    let (_, body) = read(Kassa::new().login(&format!("{}_wh1", w.prefix), computer, None).await).await;
    assert_eq!(body["device"], "Склад");
    let shop_computer = Uuid::new_v4();
    let long = format!("  {}  ", "к".repeat(150));
    let body = json!({"username": format!("{}_shop2", w.prefix), "password": PASSWORD, "device_uuid": shop_computer,
        "device_name": long, "app_version": "0.1.0-very-long-version-name"});
    let (status, answer) = Kassa::new().post_json("login", &body).await;
    assert_eq!(status, 200);
    assert_eq!(answer["device"], json!("к".repeat(100)));
    let saved: Device = companies_device::table
        .filter(companies_device::uuid.eq(shop_computer))
        .select(Device::as_select())
        .first(&mut conn())
        .unwrap();
    assert_eq!((saved.location_id, saved.app_version.as_str()), (w.shop2.id, "0.1.0-very-long-vers"));
    assert!(saved.last_seen.is_some());
    // Пустое название у магазина — «Касса»; существующий компьютер своё название не меняет.
    let (_, again) = read(Kassa::new().login(&format!("{}_shop1", w.prefix), w.device.uuid, Some("  ")).await).await;
    assert_eq!(again["device"], "Касса 1");
    // Повторный вход того же кассира на том же компьютере завершает прежнюю сессию.
    let first = Kassa::enter(&format!("{}_shop1", w.prefix), w.device.uuid).await;
    let second = Kassa::enter(&format!("{}_shop1", w.prefix), w.device.uuid).await;
    assert_eq!(tokens_of(w.shop1_user.id).len(), 1);
    assert_eq!(first.get_json("stock").await, (401, json!({"detail": "Сессия кассы завершена. Войдите заново."})));
    assert_eq!(second.get("stock").await.status(), 200);
}

#[tokio::test]
async fn login_refusals() {
    let w = make_world();
    let wrong = json!({"username": format!("{}_shop1", w.prefix), "password": "x", "device_uuid": w.device.uuid});
    let answer = Kassa::new().post("login", &wrong).await;
    // Ответ 401 от самого view: без WWW-Authenticate и с ключом error, а не detail.
    assert!(answer.headers().get("www-authenticate").is_none());
    assert_eq!(read(answer).await, (401, json!({"error": "Неверный логин или пароль."})));
    let bad_uuid = json!({"username": format!("{}_shop1", w.prefix), "password": PASSWORD, "device_uuid": "zzz"});
    assert_eq!(Kassa::new().post_json("login", &bad_uuid).await, (400, json!({"error": "Неверный номер компьютера."})));
    let (status, body) = read(Kassa::new().login(&format!("{}_wh1", w.prefix), w.device.uuid, None).await).await;
    assert_eq!((status, body), (403, json!({"error": "Этот компьютер привязан к другому месту: «Магазин 1»."})));
    diesel::update(companies_device::table.find(w.device.id))
        .set(companies_device::is_active.eq(false))
        .execute(&mut conn())
        .unwrap();
    let (status, body) = read(Kassa::new().login(&format!("{}_shop1", w.prefix), w.device.uuid, None).await).await;
    assert_eq!((status, body), (403, json!({"error": "Этот компьютер отключили в кабинете компании."})));
    diesel::update(companies_location::table.find(w.shop2.id))
        .set(companies_location::is_active.eq(false))
        .execute(&mut conn())
        .unwrap();
    let (status, body) = read(Kassa::new().login(&format!("{}_shop2", w.prefix), Uuid::new_v4(), None).await).await;
    assert_eq!((status, body), (403, json!({"error": "Магазин закрыт."})));
    diesel::update(companies_company::table.find(w.company.id))
        .set(companies_company::is_active.eq(false))
        .execute(&mut conn())
        .unwrap();
    let (status, body) = read(Kassa::new().login(&format!("{}_wh2", w.prefix), Uuid::new_v4(), None).await).await;
    assert_eq!((status, body), (403, json!({"error": "Склад закрыт."})));
}

/// Компания с сайта ждёт одобрения администратора: касса не входит, а начатая сессия закрыта.
#[tokio::test]
async fn kassa_waits_for_company_approval() {
    let w = make_world();
    let kassa = Kassa::enter(&format!("{}_shop1", w.prefix), w.device.uuid).await;
    diesel::update(companies_company::table.find(w.company.id))
        .set(companies_company::is_approved.eq(false))
        .execute(&mut conn())
        .unwrap();
    let (status, body) = read(Kassa::new().login(&format!("{}_wh1", w.prefix), Uuid::new_v4(), None).await).await;
    assert_eq!((status, body), (403, json!({"error": "Компания ещё не одобрена администратором."})));
    assert_eq!(kassa.get_json("stock").await, (401, json!({"detail": "Доступ закрыт."})));
}

// --- Проверка токена -------------------------------------------------------------

#[tokio::test]
async fn token_errors_like_drf() {
    let w = make_world();
    let kassa = Kassa::enter(&format!("{}_shop1", w.prefix), w.device.uuid).await;
    let token = kassa.token.clone().unwrap();
    let with = |header: String| {
        let request = reqwest::Client::new().get(url("/api/v1/stock"));
        async move { request.header("Authorization", header).send().await.unwrap() }
    };
    let missing = Kassa::new().get("stock").await;
    assert_eq!(missing.headers()["www-authenticate"], "Token");
    assert_eq!(missing.headers()["allow"], "GET, OPTIONS");
    assert_eq!(missing.status(), 401);
    assert_eq!(missing.text().await.unwrap(), r#"{"detail":"Учетные данные не были предоставлены."}"#);
    let cases = [
        ("Bearer x".to_string(), "Учетные данные не были предоставлены."),
        ("Token".to_string(), "Неверный токен."),
        (format!("Token {token} extra"), "Неверный токен."),
        ("Token stale".to_string(), "Сессия кассы завершена. Войдите заново."),
    ];
    for (header, detail) in cases {
        let answer = with(header.clone()).await;
        assert_eq!(answer.headers()["www-authenticate"], "Token", "{header}");
        assert_eq!(read(answer).await, (401, json!({"detail": detail})), "{header}");
    }
    // Схема без учёта регистра, лишние пробелы не мешают.
    assert_eq!(with(format!("  tOkEn   {token} ")).await.status(), 200);
    // Кассир отключён, магазин закрыт, компания отключена: «Доступ закрыт.».
    let c = &mut conn();
    diesel::update(users_user::table.find(w.shop1_user.id)).set(users_user::is_active.eq(false)).execute(c).unwrap();
    assert_eq!(kassa.get_json("stock").await, (401, json!({"detail": "Доступ закрыт."})));
    diesel::update(users_user::table.find(w.shop1_user.id)).set(users_user::is_active.eq(true)).execute(c).unwrap();
    diesel::update(companies_location::table.find(w.shop1.id)).set(companies_location::is_active.eq(false)).execute(c).unwrap();
    assert_eq!(kassa.get_json("stock").await, (401, json!({"detail": "Доступ закрыт."})));
    diesel::update(companies_location::table.find(w.shop1.id)).set(companies_location::is_active.eq(true)).execute(c).unwrap();
    diesel::update(companies_company::table.find(w.company.id)).set(companies_company::is_active.eq(false)).execute(c).unwrap();
    assert_eq!(kassa.get_json("stock").await, (401, json!({"detail": "Доступ закрыт."})));
}

#[tokio::test]
async fn activity_is_touched_once_a_minute_and_version_every_time() {
    let w = make_world();
    let kassa = Kassa::enter(&format!("{}_shop1", w.prefix), w.device.uuid).await;
    let token_seen = || -> Option<time::Moment> {
        users_devicetoken::table
            .filter(users_devicetoken::user_id.eq(w.shop1_user.id))
            .select(users_devicetoken::last_seen)
            .first(&mut conn())
            .unwrap()
    };
    let before = token_seen();
    kassa.get("stock").await;
    assert_eq!(token_seen(), before, "чаще раза в минуту не пишем");
    // Давно не было на связи: отметка и адрес обновляются.
    let old = time::now() - TimeDelta::minutes(5);
    diesel::update(users_devicetoken::table.filter(users_devicetoken::user_id.eq(w.shop1_user.id)))
        .set(users_devicetoken::last_seen.eq(Some(old)))
        .execute(&mut conn())
        .unwrap();
    diesel::update(companies_device::table.find(w.device.id))
        .set(companies_device::last_seen.eq(Some(old)))
        .execute(&mut conn())
        .unwrap();
    let answer = kassa
        .request(Method::GET, "stock")
        .header("X-Forwarded-For", "203.0.113.7, 10.0.0.1")
        .header("X-Kassa-Version", "1.2.3-abcdefghijklmnopqrstuvwxyz")
        .send()
        .await
        .unwrap();
    assert_eq!(answer.status(), 200);
    assert!(token_seen().unwrap() > old);
    let ip: Option<ipnet::IpNet> = users_devicetoken::table
        .filter(users_devicetoken::user_id.eq(w.shop1_user.id))
        .select(users_devicetoken::ip)
        .first(&mut conn())
        .unwrap();
    assert_eq!(ombor::auth::show_ip(&ip), "203.0.113.7");
    let saved = device(w.device.id);
    assert!(saved.last_seen.unwrap() > old);
    assert_eq!(saved.app_version, "1.2.3-abcdefghijklmn");
}

// --- Метод, тело, адреса ----------------------------------------------------------

#[tokio::test]
async fn methods_bodies_and_paths_like_drf() {
    let w = make_world();
    let open = Kassa::new();
    let (status, body) = open.get_json("login").await;
    assert_eq!((status, body), (405, json!({"detail": "Метод \"GET\" не разрешен."})));
    assert_eq!(
        raw(&open, "PUT", "login", b"{}", Some("application/json")).await.text().await.unwrap(),
        r#"{"detail":"Метод \"PUT\" не разрешен."}"#
    );
    let head = raw(&open, "HEAD", "login", b"", None).await;
    assert_eq!(head.status(), 405);
    assert_eq!(head.text().await.unwrap(), "");
    // Сначала вход, потом метод: без токена любой метод — 401.
    assert_eq!(open.get("sync").await.status(), 401);
    let kassa = Kassa::enter(&format!("{}_shop1", w.prefix), w.device.uuid).await;
    assert_eq!(kassa.get_json("sync").await, (405, json!({"detail": "Метод \"GET\" не разрешен."})));
    assert_eq!(raw(&kassa, "HEAD", "stock", b"", None).await.status(), 405);
    // Метод приводится к верхнему регистру, как request.method в Django.
    assert_eq!(raw(&kassa, "get", "stock", b"", None).await.status(), 200);

    let login_body = |body: &'static [u8], content_type: Option<&'static str>| async move {
        read(raw(&Kassa::new(), "POST", "login", body, content_type).await).await
    };
    assert_eq!(
        login_body(b"{\"a\":", Some("application/json")).await,
        (400, json!({"detail": "JSON parse error - Expecting value: line 1 column 6 (char 5)"}))
    );
    assert_eq!(login_body(b"[1]", Some("application/json")).await, (400, json!({"detail": "Ожидается объект JSON."})));
    assert_eq!(
        login_body(b"{\"a\":1}", Some("text/plain")).await,
        (415, json!({"detail": "Неподдерживаемый тип данных \"text/plain\" в запросе."}))
    );
    assert_eq!(login_body(b"{\"a\":1}", None).await, (415, json!({"detail": "Неподдерживаемый тип данных \"\" в запросе."})));
    // Пустое тело DRF считает пустым объектом.
    assert_eq!(login_body(b"", Some("application/json")).await, (401, json!({"error": "Неверный логин или пароль."})));
    assert_eq!(
        login_body(b"{\"a\": NaN}", Some("application/json; charset=utf-8")).await,
        (400, json!({"detail": "JSON parse error - Out of range float values are not JSON compliant: 'NaN'"}))
    );
    // Проверка места раньше разбора тела, «не найдено» тоже.
    assert_eq!(
        read(raw(&kassa, "POST", "receipts", b"{bad", Some("application/json")).await).await,
        (403, json!({"error": "Это доступно только программе склада."}))
    );
    assert_eq!(
        read(raw(&kassa, "POST", "transfers/999999999/receive", b"{bad", Some("application/json")).await).await,
        (404, json!({"detail": "No Transfer matches the given query."}))
    );
    assert_eq!(
        read(raw(&kassa, "POST", "transfers/99999999999999999999999/cancel", b"", None).await).await,
        (404, json!({"detail": "No Transfer matches the given query."}))
    );
    // Только точные адреса; путь раскодируется, как у Django.
    assert_eq!(kassa.get("stock/").await.status(), 404);
    assert_eq!(kassa.get("nowhere").await.status(), 404);
    assert_eq!(kassa.get("st%6Fck").await.status(), 200);
}

#[tokio::test]
async fn options_describe_views_after_login() {
    let w = make_world();
    let (status, body) = read(raw(&Kassa::new(), "OPTIONS", "login", b"", None).await).await;
    assert_eq!(status, 200);
    assert_eq!(
        body,
        json!({"name": "Login", "description": "", "renders": ["application/json", "text/html"], "parses": ["application/json"]})
    );
    let (_, update) = read(raw(&Kassa::new(), "OPTIONS", "kassa/update", b"", None).await).await;
    assert_eq!(
        (update["name"].as_str().unwrap(), update["description"].as_str().unwrap()),
        (
            "Kassa Update",
            "Обновление для updater-а Tauri: 204, если обновлять нечего.\n\nОткрыт без входа: экран входа тоже проверяет \
             обновления. Установщик кассы не секрет,\nа подменить его нельзя: касса проверяет подпись нашим ключом."
        )
    );
    assert_eq!(raw(&Kassa::new(), "OPTIONS", "stock", b"", None).await.status(), 401);
    let kassa = Kassa::enter(&format!("{}_shop1", w.prefix), w.device.uuid).await;
    let answer = raw(&kassa, "OPTIONS", "transfers/5/cancel", b"", None).await;
    assert_eq!(answer.headers()["allow"], "POST, OPTIONS");
    assert_eq!(read(answer).await.1["name"], "Transfer Action");
    let (_, body) = read(raw(&kassa, "OPTIONS", "receipts", b"", None).await).await;
    assert_eq!(
        body["description"],
        "Приходы склада. POST проводит приход со сканера; повтор с тем же uuid вернёт уже проведённый."
    );
}

// --- Каталог и остатки -------------------------------------------------------------

#[tokio::test]
async fn catalog_shape_and_cursor() {
    let w = make_world();
    let kassa = Kassa::enter(&format!("{}_shop1", w.prefix), w.device.uuid).await;
    let (status, body) = kassa.get_json("catalog").await;
    assert_eq!(status, 200);
    assert_eq!(keys(&body), ["products", "cursor", "more", "categories", "total"]);
    let products = body["products"].as_array().unwrap();
    let tea = products.iter().find(|p| p["id"] == json!(w.tea.id)).unwrap();
    assert_eq!(
        *tea,
        json!({"id": w.tea.id, "name": "Чай", "sku": "", "unit": "шт", "whole": true, "price": "15000.00",
            "barcodes": ["4780000000017"], "mxik": "", "package_code": "", "vat": 0, "is_marked": false, "active": true, "category": w.tea.category_id})
    );
    assert_eq!(
        keys(tea),
        [
            "id",
            "name",
            "sku",
            "unit",
            "whole",
            "price",
            "barcodes",
            "mxik",
            "package_code",
            "vat",
            "is_marked",
            "active",
            "category"
        ]
    );
    let sugar = products.iter().find(|p| p["id"] == json!(w.sugar.id)).unwrap();
    assert_eq!((&sugar["unit"], &sugar["whole"], &sugar["barcodes"]), (&json!("кг"), &json!(false), &json!([])));
    // Свежие товары: курсор отстаёт на две минуты от «сейчас» и кончается на «|0».
    let cursor = body["cursor"].as_str().unwrap();
    let (stamp, id) = cursor.split_once('|').unwrap();
    assert_eq!(id, "0");
    assert!(stamp.ends_with("+00:00"), "{cursor}");
    let edge = chrono::DateTime::parse_from_rfc3339(stamp).unwrap().to_utc();
    let lag = time::now() - edge;
    assert!(lag >= TimeDelta::minutes(2) && lag < TimeDelta::minutes(2) + TimeDelta::seconds(30), "{cursor}");
    // Неверный курсор, время без пояса, id не число.
    for bad in ["abc", "2026-12-14T09:38:48", "2026-12-14T09:38:48%2B00:00%7Cx"] {
        assert_eq!(kassa.get_json(&format!("catalog?cursor={bad}")).await, (400, json!({"error": "Неверный курсор."})), "{bad}");
    }
    // Пустой ответ возвращает курсор как пришёл.
    let future = "2999-01-01T00:00:00+05:00|7";
    let (_, empty) = kassa
        .get_json(&format!("catalog?cursor={}", form_urlencoded::byte_serialize(future.as_bytes()).collect::<String>()))
        .await;
    assert_eq!(empty, json!({"products": [], "cursor": future, "more": false, "categories": [], "total": empty["total"]}));
    // Пустой cursor — весь каталог.
    assert_eq!(kassa.get_json("catalog?cursor=").await.1["products"].as_array().unwrap().len(), 2);
}

/// Категории компании приходят с каждым каталогом целиком: витрина кассы раскладывает по ним товары.
#[tokio::test]
async fn catalog_carries_categories() {
    let w = make_world();
    let category: i64 = diesel::insert_into(catalog_category::table)
        .values((catalog_category::name.eq("Чай и кофе"), catalog_category::company_id.eq(w.company.id)))
        .returning(catalog_category::id)
        .get_result(&mut conn())
        .unwrap();
    diesel::update(catalog_product::table.find(w.tea.id))
        .set(catalog_product::category_id.eq(Some(category)))
        .execute(&mut conn())
        .unwrap();
    let kassa = Kassa::enter(&format!("{}_shop1", w.prefix), w.device.uuid).await;
    let (_, body) = kassa.get_json("catalog").await;
    assert_eq!(body["categories"], json!([{"id": category, "name": "Чай и кофе"}]));
    let tea = body["products"].as_array().unwrap().iter().find(|p| p["id"] == json!(w.tea.id)).unwrap().clone();
    assert_eq!(tea["category"], json!(category));
}

#[tokio::test]
async fn catalog_pages_by_a_thousand() {
    let w = make_world();
    // Ещё 999 товаров, всего 1001; все изменены давно, по одному времени: порядок по id.
    let old = time::now() - TimeDelta::hours(3);
    diesel::sql_query(
        "INSERT INTO catalog_product (name, sku, unit, sale_price, cost_price, min_stock, mxik, package_code, vat_percent,
         is_marked, is_active, created_at, updated_at, category_id, company_id)
         SELECT 'Товар ' || n, '', 'pcs', 100.00, 0.00, 0.000, '', '', 0, false, true, $1, $1, NULL, $2
         FROM generate_series(1, 999) AS n",
    )
    .bind::<diesel::sql_types::Timestamptz, _>(old)
    .bind::<diesel::sql_types::BigInt, _>(w.company.id)
    .execute(&mut conn())
    .unwrap();
    diesel::update(catalog_product::table.filter(catalog_product::company_id.eq(w.company.id)))
        .set(catalog_product::updated_at.eq(old))
        .execute(&mut conn())
        .unwrap();
    let kassa = Kassa::enter(&format!("{}_shop1", w.prefix), w.device.uuid).await;
    let (_, first) = kassa.get_json("catalog").await;
    let products = first["products"].as_array().unwrap();
    assert_eq!((products.len(), &first["more"]), (1000, &json!(true)));
    let last = &products[999];
    assert_eq!(first["cursor"], json!(format!("{}|{}", time::isoformat(old), last["id"])));
    let cursor: String = form_urlencoded::byte_serialize(first["cursor"].as_str().unwrap().as_bytes()).collect();
    let (_, second) = kassa.get_json(&format!("catalog?cursor={cursor}")).await;
    assert_eq!((second["products"].as_array().unwrap().len(), &second["more"]), (1, &json!(false)));
    // Последняя страница давно изменённых товаров: курсор на последний товар, а не на «сейчас».
    let id = second["products"][0]["id"].as_i64().unwrap();
    assert_eq!(second["cursor"], json!(format!("{}|{id}", time::isoformat(old))));
    assert!(id > last["id"].as_i64().unwrap());
}

#[tokio::test]
async fn stock_shape() {
    let w = make_world();
    fill(&w);
    stock::create_receipt(&mut conn(), &w.wh2_user, &w.wh2, &json!([line(&w.tea, "3", Some("1"))]), None, "", None).unwrap();
    // Нулевой остаток не показывается.
    stock::create_shipment(&mut conn(), &w.wh2_user, &w.wh2, &w.shop2, &json!([line(&w.tea, "3", None)]), "").unwrap();
    let kassa = Kassa::enter(&format!("{}_shop2", w.prefix), Uuid::new_v4()).await;
    let (_, body) = kassa.get_json("stock").await;
    assert_eq!(keys(&body), ["own", "store", "minimums", "warehouses", "kassa_version"]);
    assert_eq!(body["own"], json!({}));
    let names: Vec<&str> = body["warehouses"].as_array().unwrap().iter().map(|w| w["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["Склад 1", "Склад 2"]);
    let first = &body["warehouses"][0];
    assert_eq!(keys(first), ["id", "name", "phone", "stock"]);
    assert_eq!(first["stock"], json!({w.tea.id.to_string(): "100.000", w.sugar.id.to_string(): "50.500"}));
    assert_eq!(body["warehouses"][1]["stock"], json!({}));
    // Закрытый склад магазину не показывается.
    diesel::update(companies_location::table.find(w.wh2.id))
        .set(companies_location::is_active.eq(false))
        .execute(&mut conn())
        .unwrap();
    let (_, body) = kassa.get_json("stock").await;
    assert_eq!(body["warehouses"].as_array().unwrap().len(), 1);
}

// --- Обмен чеками ------------------------------------------------------------------

#[tokio::test]
async fn sync_rules_like_django() {
    let w = make_world();
    let kassa = Kassa::enter(&format!("{}_shop1", w.prefix), w.device.uuid).await;
    let too_many = json!({"shifts": vec![json!({}); 201]});
    assert_eq!(kassa.post_json("sync", &too_many).await, (400, json!({"error": "За один раз не больше 200 записей."})));
    assert_eq!(
        kassa.post_json("sync", &json!({"sales": "abc"})).await,
        (400, json!({"error": "За один раз не больше 200 записей."}))
    );
    assert_eq!(kassa.post_json("sync", &json!({"shifts": {}, "sales": 0})).await, (200, json!({"shifts": {}, "sales": {}})));
    // Ответ по str(uuid): без uuid — «None», число — его запись.
    let (_, result) = kassa.post_json("sync", &json!({"shifts": [{"number": 1}, {"uuid": 5}]})).await;
    assert_eq!(result, json!({"shifts": {"None": "Неверный uuid смены.", "5": "Неверный uuid смены."}, "sales": {}}));
    // Не словарь прерывает запрос, но смены до него уже приняты.
    let shift = shift_data();
    let (status, body) = kassa.post_json("sync", &json!({"shifts": [shift, "x"]})).await;
    assert_eq!((status, body), (400, json!({"error": "Неверный формат данных."})));
    let saved: i64 = sales_shift::table
        .filter(sales_shift::uuid.eq(Uuid::parse_str(shift["uuid"].as_str().unwrap()).unwrap()))
        .count()
        .get_result(&mut conn())
        .unwrap();
    assert_eq!(saved, 1);
    // Склад чеки не шлёт.
    let warehouse = Kassa::enter(&format!("{}_wh1", w.prefix), Uuid::new_v4()).await;
    assert_eq!(warehouse.post_json("sync", &json!({})).await, (403, json!({"error": "Это доступно только кассе магазина."})));
}

// --- Перемещения -------------------------------------------------------------------

#[tokio::test]
async fn transfer_json_shape_and_errors() {
    let w = make_world();
    fill(&w);
    let kassa = Kassa::enter(&format!("{}_shop1", w.prefix), w.device.uuid).await;
    let doc = Uuid::new_v4();
    let order = json!({"uuid": doc, "warehouse": w.wh1.id, "items": [line(&w.tea, "12", None)], "comment": "  срочно "});
    let (status, created) = kassa.post_json("transfers", &order).await;
    assert_eq!(status, 201, "{created}");
    // Поля проверки поставки идут после прежних: порядок, который знают старые кассы, тот же.
    assert_eq!(
        keys(&created),
        [
            "id",
            "number",
            "status",
            "status_label",
            "incoming",
            "partner",
            "comment",
            "reject_reason",
            "created_at",
            "items",
            "receive_note",
            "problems",
            "unsettled"
        ]
    );
    let created_at = created["created_at"].as_str().unwrap();
    assert!(created_at.ends_with("+00:00") && created_at.contains('T'), "{created_at}");
    let item = &created["items"][0];
    assert_eq!(
        keys(item),
        [
            "id",
            "product",
            "name",
            "unit",
            "requested",
            "shipped",
            "received",
            "problem",
            "problem_label",
            "note",
            "settled",
            "settled_label"
        ]
    );
    assert_eq!((&created["receive_note"], &created["problems"], &created["unsettled"]), (&json!(""), &json!(0), &json!(0)));
    assert_eq!(
        (&item["problem"], &item["problem_label"], &item["note"], &item["settled"], &item["settled_label"]),
        (&json!(""), &json!(""), &json!(""), &json!(""), &json!(""))
    );
    assert_eq!(
        (&created["status"], &created["status_label"], &created["incoming"], &created["partner"], &created["comment"]),
        (&json!("requested"), &json!("Ждёт отгрузки"), &json!(true), &json!("Склад 1"), &json!("срочно"))
    );
    assert_eq!(
        (&item["product"], &item["name"], &item["unit"], &item["requested"], &item["shipped"], &item["received"]),
        (&json!(w.tea.id), &json!("Чай"), &json!("шт"), &json!("12.000"), &Value::Null, &Value::Null)
    );
    // Ошибки заявки.
    assert_eq!(kassa.post_json("transfers", &json!({"uuid": "x"})).await, (400, json!({"error": "Неверный uuid заявки."})));
    let fresh = || Uuid::new_v4().to_string();
    assert_eq!(
        kassa.post_json("transfers", &json!({"uuid": fresh(), "warehouse": "abc"})).await,
        (400, json!({"error": "Неверный формат данных."}))
    );
    assert_eq!(
        kassa.post_json("transfers", &json!({"uuid": fresh(), "warehouse": [1]})).await,
        (400, json!({"error": "Неверный формат данных."}))
    );
    assert_eq!(
        kassa.post_json("transfers", &json!({"uuid": fresh(), "warehouse": w.wh2.id})).await,
        (400, json!({"error": "Магазин не подключён к этому складу."}))
    );
    assert_eq!(
        kassa.post_json("transfers", &json!({"uuid": fresh(), "warehouse": w.wh1.id.to_string()})).await,
        (400, json!({"error": "Добавьте хотя бы один товар."}))
    );
    // Действия: не словарь в quantities, отмена своей заявки, чужое перемещение.
    let pk = created["id"].as_i64().unwrap();
    assert_eq!(
        kassa.post_json(&format!("transfers/{pk}/receive"), &json!({"quantities": [1]})).await,
        (400, json!({"error": "Неверный формат данных."}))
    );
    assert_eq!(
        kassa.post_json(&format!("transfers/{pk}/receive"), &json!({})).await,
        (400, json!({"error": "Принять нельзя: ждёт отгрузки."}))
    );
    let (status, canceled) = kassa.post_json(&format!("transfers/{pk}/cancel"), &json!({})).await;
    assert_eq!((status, &canceled["status"], &canceled["status_label"]), (200, &json!("canceled"), &json!("Отменено")));
    let foreign =
        stock::create_shipment(&mut conn(), &w.wh1_user, &w.wh1, &w.shop2, &json!([line(&w.tea, "1", None)]), "").unwrap();
    assert_eq!(
        kassa.post_json(&format!("transfers/{}/receive", foreign.id), &json!({})).await,
        (404, json!({"detail": "No Transfer matches the given query."}))
    );
    // Возврат на склад виден как исходящий; список новыми вперёд, чужих перемещений нет.
    let arrived =
        stock::create_shipment(&mut conn(), &w.wh1_user, &w.wh1, &w.shop1, &json!([line(&w.tea, "2", None)]), "").unwrap();
    let (status, received) = kassa.post_json(&format!("transfers/{}/receive", arrived.id), &json!({"quantities": null})).await;
    assert_eq!((status, &received["status"], &received["items"][0]["received"]), (200, &json!("received"), &json!("2.000")));
    let back =
        stock::create_shipment(&mut conn(), &w.shop1_user, &w.shop1, &w.wh1, &json!([line(&w.tea, "1", None)]), "").unwrap();
    let (_, list) = kassa.get_json("transfers").await;
    let list = list["transfers"].as_array().unwrap();
    let ids: Vec<i64> = list.iter().map(|t| t["id"].as_i64().unwrap()).collect();
    assert_eq!(ids, vec![back.id, arrived.id, pk]);
    assert_eq!(
        (&list[0]["incoming"], &list[0]["partner"], &list[0]["items"][0]["shipped"]),
        (&json!(false), &json!("Склад 1"), &json!("1.000"))
    );
}

// --- Склад ---------------------------------------------------------------------------

#[tokio::test]
async fn receipt_json_shape_and_errors() {
    let w = make_world();
    let kassa = Kassa::enter(&format!("{}_wh1", w.prefix), Uuid::new_v4()).await;
    let doc = Uuid::new_v4();
    let body = json!({"uuid": doc, "items": [{"product": w.tea.id, "qty": "2", "cost": ""}], "supplier": "", "comment": 5});
    let (status, created) = kassa.post_json("receipts", &body).await;
    assert_eq!(status, 201, "{created}");
    assert_eq!(keys(&created), ["id", "uuid", "number", "created_at", "supplier", "comment", "lines", "canceled"]);
    assert_eq!(
        (&created["uuid"], &created["supplier"], &created["comment"], &created["lines"], &created["canceled"]),
        (&json!(doc.to_string()), &json!(""), &json!("5"), &json!(1), &json!(false))
    );
    assert_eq!(kassa.post_json("receipts", &json!({"uuid": "x"})).await, (400, json!({"error": "Неверный номер документа."})));
    assert_eq!(
        kassa.post_json("receipts", &json!({"uuid": Uuid::new_v4(), "items": {"product": 1}})).await,
        (400, json!({"error": "Неверный формат данных."}))
    );
    assert_eq!(
        kassa.post_json("receipts", &json!({"uuid": Uuid::new_v4(), "items": []})).await,
        (400, json!({"error": "Добавьте хотя бы один товар."}))
    );
    let (_, list) = kassa.get_json("receipts").await;
    assert_eq!(list, json!({"receipts": [created]}));
    // Поставщики компании по названию.
    for name in ["Бета", "Альфа"] {
        let body = json!({"uuid": Uuid::new_v4(), "supplier": format!("  {name}  "), "items": [line(&w.tea, "1", Some("1"))]});
        assert_eq!(kassa.post("receipts", &body).await.status(), 201);
    }
    assert_eq!(kassa.get_json("suppliers").await, (200, json!({"suppliers": ["Альфа", "Бета"]})));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn same_receipt_twice_at_once_is_one_receipt() {
    let w = make_world();
    let kassa = Arc::new(Kassa::enter(&format!("{}_wh1", w.prefix), Uuid::new_v4()).await);
    let body = json!({"uuid": Uuid::new_v4(), "supplier": "Новый", "items": [line(&w.tea, "5", Some("100"))]});
    let tasks: Vec<_> = (0..5)
        .map(|_| {
            let (kassa, body) = (kassa.clone(), body.clone());
            tokio::spawn(async move { kassa.post_json("receipts", &body).await })
        })
        .collect();
    let mut statuses = Vec::new();
    let mut numbers = Vec::new();
    for task in tasks {
        let (status, answer) = task.await.unwrap();
        statuses.push(status);
        numbers.push(answer["number"].clone());
    }
    statuses.sort();
    assert_eq!(statuses, vec![200, 200, 200, 200, 201]);
    assert!(numbers.windows(2).all(|pair| pair[0] == pair[1]), "{numbers:?}");
    assert_eq!(qty(&w.wh1, &w.tea), d("5"));
}

#[tokio::test]
async fn new_product_answer_and_conflict() {
    let w = make_world();
    let kassa = Kassa::enter(&format!("{}_wh1", w.prefix), Uuid::new_v4()).await;
    let mut events = server().state.hub.join(vec![ombor::events::group::company(w.company.id)]);
    let (status, created) =
        kassa.post_json("products", &json!({"name": "  Мука  ", "unit": "kg", "price": "-0", "cost": "1,5"})).await;
    assert_eq!(status, 201);
    assert_eq!(
        created,
        json!({"id": created["id"], "name": "Мука", "sku": "", "unit": "кг", "whole": false, "price": "-0.00", "barcodes": [],
            "mxik": "", "package_code": "", "vat": 0, "is_marked": false, "active": true, "category": null})
    );
    let saved: (rust_decimal::Decimal, rust_decimal::Decimal) = catalog_product::table
        .find(created["id"].as_i64().unwrap())
        .select((catalog_product::sale_price, catalog_product::cost_price))
        .first(&mut conn())
        .unwrap();
    assert_eq!((saved.0.to_string(), saved.1.to_string()), ("0.00".to_string(), "1.50".to_string()));
    let heard = tokio::time::timeout(std::time::Duration::from_secs(3), events.events.recv()).await.unwrap();
    assert_eq!(heard.as_deref(), Some("catalog"));
    let (status, conflict) = kassa.post_json("products", &json!({"name": "Чай 2", "barcode": " 4780000000017 "})).await;
    assert_eq!(status, 409);
    assert_eq!(keys(&conflict), ["error", "product"]);
    assert_eq!(conflict["error"], "Штрихкод уже у товара «Чай».");
    assert_eq!(conflict["product"]["barcodes"], json!(["4780000000017"]));
    for price in ["abc", "-1", "100000000000", "1 000\u{a0}5"] {
        assert_eq!(
            kassa.post_json("products", &json!({"name": "Х", "price": price})).await,
            (400, json!({"error": "Цена указана неверно."})),
            "{price}"
        );
    }
    assert_eq!(kassa.post_json("products", &json!({"name": "Х", "unit": "m2"})).await.1["unit"], "м²");
}
