//! Обмен с сервером: отправить чеки, забрать каталог и остатки.
//! База блокируется только на время чтения и записи, не на время запроса.

use crate::api::{Api, Fail, encode};
use crate::db::{Db, Res, now, receipt_json};
use serde_json::{Value, json};
use std::sync::{Mutex, MutexGuard};

pub fn lock(db: &Mutex<Db>) -> MutexGuard<'_, Db> {
    db.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn api(db: &Mutex<Db>) -> Res<Option<Api>> {
    let db = lock(db);
    let token = db.text("token")?;
    Ok(if token.is_empty() { None } else { Some(Api::new(&db.text("server")?, &token)) })
}

pub fn login(db: &Mutex<Db>, server: &str, username: &str, password: &str, device: &str) -> Res<()> {
    let server = crate::api::check_server(server)?;
    let device_uuid = lock(db).text("device_uuid")?;
    let answer = Api::new(&server, "")
        .post(
            "login",
            &json!({
                "username": username.trim(), "password": password, "device_uuid": device_uuid,
                "device_name": device.trim(), "app_version": env!("CARGO_PKG_VERSION"),
            }),
        )
        .map_err(Fail::text)?;
    let db = lock(db);
    let text = |path: &str| answer.pointer(path).and_then(Value::as_str).unwrap_or_default().to_string();
    // Место, к которому привязан компьютер: магазин (касса) или склад.
    let place = if answer["place"].is_object() { "/place" } else { "/store" };
    let store = answer.pointer(&format!("{place}/id")).and_then(Value::as_i64).ok_or("Сервер ответил непонятно")?;
    let store = store.to_string();
    let known = db.text("store_id")?;
    if !known.is_empty() && (known != store || db.text("server")? != server) {
        return Err(format!("Этот компьютер уже работает для «{}»", db.text("store")?));
    }
    db.set("server", &server)?;
    db.set("store_id", &store)?;
    db.set("role", answer["role"].as_str().unwrap_or("store"))?;
    db.set("store", &text(&format!("{place}/name")))?;
    db.set("address", &text(&format!("{place}/address")))?;
    db.set("company", &text("/company/name"))?;
    db.set("tin", &text("/company/tin"))?;
    db.set("cashier", &text("/cashier"))?;
    db.set("device", &text("/device"))?;
    db.set("denied", "")?;
    db.set("token", &text("/token"))
}

/// Выйти можно, только когда сервер получил всё: чеки отправляются от имени вошедшего кассира.
pub fn logout(db: &Mutex<Db>) -> Res<()> {
    {
        let db = lock(db);
        if db.current_shift()?.is_some() {
            return Err("Сначала закройте смену".into());
        }
        if db.unsent()?.0 > 0 || db.unsent_shifts()? > 0 {
            return Err("Есть неотправленные чеки. Дождитесь связи с сервером".into());
        }
    }
    // Сервер забывает сессию кассы. Без связи выход всё равно происходит,
    // а сессию можно завершить в кабинете на странице «Сессии».
    if let Some(api) = api(db)? {
        let _ = api.post("logout", &json!({}));
    }
    lock(db).set("token", "")
}

/// Один проход обмена. retry: ещё раз отправить чеки, которые сервер не принял.
pub fn run(db: &Mutex<Db>, retry: bool) -> Result<(), Fail> {
    let local = Fail::Refused;
    let Some(api) = api(db).map_err(local)? else { return Ok(()) };
    let result = exchange(db, &api, retry);
    if let Err(Fail::Denied(reason)) = &result {
        // Данные остаются на кассе, после входа обмен продолжится.
        let db = lock(db);
        db.set("token", "").map_err(local)?;
        db.set("denied", reason).map_err(local)?;
        crate::link::link().restart();
    }
    result
}

fn exchange(db: &Mutex<Db>, api: &Api, retry: bool) -> Result<(), Fail> {
    let local = Fail::Refused;
    let mut retry = retry;
    loop {
        let (shifts, sales) = lock(db).outbox(retry).map_err(local)?;
        if shifts.is_empty() && sales.is_empty() {
            break;
        }
        let body = json!({"shifts": shifts, "sales": sales.iter().map(receipt_json).collect::<Vec<_>>()});
        let answer = api.post("sync", &body)?;
        lock(db).mark_sent(&shifts, &answer).map_err(local)?;
        // Отклонённая смена осталась бы в очереди навсегда, поэтому полный круг делаем один раз.
        if shifts.len() < 100 && sales.len() < 100 {
            break;
        }
        retry = false;
    }
    // Приходы склада. Отказ сервера по одному документу не мешает отправить остальные.
    loop {
        let docs = lock(db).docs_outbox().map_err(local)?;
        if docs.is_empty() {
            break;
        }
        for (uuid, body) in docs {
            match api.post("receipts", &body) {
                Ok(answer) => lock(db).doc_sent(&uuid, &answer).map_err(local)?,
                Err(Fail::Refused(reason)) => lock(db).doc_refused(&uuid, &reason).map_err(local)?,
                Err(other) => return Err(other),
            }
        }
    }
    loop {
        let cursor = lock(db).text("cursor").map_err(local)?;
        let query = if cursor.is_empty() { "catalog".into() } else { format!("catalog?cursor={}", encode(&cursor)) };
        let page = api.get(&query)?;
        let rows = page["products"].as_array().cloned().unwrap_or_default();
        let next = page["cursor"].as_str().unwrap_or_default();
        lock(db).save_catalog(&rows, next).map_err(local)?;
        if page["more"] != true || next == cursor {
            break;
        }
    }
    let stock = api.get("stock")?;
    let mut db = lock(db);
    db.save_stock(&stock).map_err(local)?;
    db.set("latest_version", stock["kassa_version"].as_str().unwrap_or_default()).map_err(local)?;
    db.set("last_sync", &now()).map_err(local)
}
