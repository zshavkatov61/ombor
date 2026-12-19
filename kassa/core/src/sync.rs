//! Обмен с сервером: отправить чеки, забрать каталог и остатки.
//! База блокируется только на время чтения и записи, не на время запроса.

use crate::api::{Api, Fail, encode};
use crate::db::{Db, Res, now, receipt_json};
use crate::t;
use serde_json::{Value, json};
use std::collections::HashSet;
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
    let mut db = lock(db);
    let text = |path: &str| answer.pointer(path).and_then(Value::as_str).unwrap_or_default().to_string();
    // Место, к которому привязан компьютер: магазин (касса) или склад.
    let place = if answer["place"].is_object() { "/place" } else { "/store" };
    let store = answer.pointer(&format!("{place}/id")).and_then(Value::as_i64).ok_or_else(|| t!("Сервер ответил непонятно"))?;
    let store = store.to_string();
    let known = db.text("store_id")?;
    if !known.is_empty() && db.text("server")? != server {
        return Err(t!("Этот компьютер уже работает для «{place}»", place = db.text("store")?));
    }
    if !known.is_empty() && known != store {
        // Сервер впустил в другое место: компьютер перенесли в админке или в кабинете (вход
        // в чужое место сервер не пускает сам). Каталог, остатки и чеки прежнего места здесь
        // больше не нужны, но неотправленное пропасть не должно.
        let old = db.text("store")?;
        if pending(&db)?.lost() > 0 {
            drop(db);
            // Сессию, которую сервер только что выдал, закрываем: касса в неё не входит.
            let _ = Api::new(&server, &text("/token")).post("logout", &json!({}));
            return Err(t!(
                "Компьютер перенесли в «{new}», но в «{old}» на нём остались открытая смена или неотправленные чеки и приходы. Верните его в «{old}», войдите, закройте смену и дождитесь отправки",
                new = text(&format!("{place}/name")),
                old = old
            ));
        }
        db.backup("before-place-change")?;
        db.forget_server(&server)?;
    }
    db.set("server", &server)?;
    db.set("store_id", &store)?;
    db.set("role", answer["role"].as_str().unwrap_or("store"))?;
    db.set("store", &text(&format!("{place}/name")))?;
    db.set("address", &text(&format!("{place}/address")))?;
    db.set("company", &text("/company/name"))?;
    db.set("tin", &text("/company/tin"))?;
    db.set("cashier", &text("/cashier"))?;
    // Только для показа: менять остатки без логина менеджера сервер разрешает сам. Старый
    // сервер флага не присылает, тогда вошедший не менеджер.
    db.set("manager", if answer["manager"] == true { "1" } else { "" })?;
    db.set("device", &text("/device"))?;
    db.set("denied", "")?;
    db.set("token", &text("/token"))
}

/// Вошедший в программу — менеджер своего склада или магазина (по ответу сервера при входе).
pub fn is_manager(db: &Db) -> Res<bool> {
    Ok(db.text("manager")? == "1")
}

/// Выйти можно, только когда сервер получил всё: чеки отправляются от имени вошедшего кассира.
pub fn logout(db: &Mutex<Db>) -> Res<()> {
    {
        let db = lock(db);
        if db.current_shift()?.is_some() {
            return Err(t!("Сначала закройте смену"));
        }
        if db.unsent()?.0 > 0 || db.unsent_shifts()? > 0 {
            return Err(t!("Есть неотправленные чеки. Дождитесь связи с сервером"));
        }
    }
    // Сервер забывает сессию кассы. Без связи выход всё равно происходит,
    // а сессию можно завершить в кабинете на странице «Сессии».
    if let Some(api) = api(db)? {
        let _ = api.post("logout", &json!({}));
    }
    lock(db).set("token", "")
}

/// Что пропадёт при смене сервера: окно смены сервера показывает это до подтверждения.
#[derive(serde::Serialize, Debug, PartialEq)]
pub struct Pending {
    /// Открыта смена: на новый сервер она не переходит.
    pub shift: bool,
    pub sales: i64,
    pub shifts: i64,
    /// Приходы склада в очереди и те, что сервер не принял: товар пришёл, а на сервере его нет.
    pub docs: i64,
    pub draft: i64,
}

impl Pending {
    /// Чего не будет ни на каком сервере, если сменить сервер с удалением.
    pub fn lost(&self) -> i64 {
        self.sales + self.shifts + self.docs + i64::from(self.shift)
    }
}

pub fn pending(db: &Db) -> Res<Pending> {
    let (queued, refused) = db.docs_waiting()?;
    Ok(Pending {
        shift: db.current_shift()?.is_some(),
        sales: db.unsent()?.0,
        shifts: db.unsent_closed_shifts()?,
        docs: queued + refused,
        draft: db.draft_lines()?,
    })
}

/// Смена сервера из настроек или с экрана входа. Касса забывает всё, что относится к прежнему
/// серверу, и просит войти заново. Открытая смена и неотправленное (чеки, смены, приходы)
/// удаляются только с согласия (force): прежнего сервера может уже не быть. Перед удалением
/// рядом с базой сохраняется её копия.
/// reachable: отвечает ли по адресу сервер Ombor (api::probe; в тестах подставляется своя).
pub fn change_server(db: &Mutex<Db>, server: &str, force: bool, reachable: impl Fn(&str) -> bool) -> Res<String> {
    let server = crate::api::check_server(server)?;
    if lock(db).text("server")? == server {
        return Err(t!("Касса уже работает с этим сервером"));
    }
    if !reachable(&server) {
        return Err(t!("По адресу {server} сервер Ombor не отвечает. Проверьте адрес и связь", server = server));
    }
    // Проверка, копия и удаление под одной блокировкой: продажа или обмен между ними
    // не попадут в удаление без согласия.
    let previous = {
        let mut db = lock(db);
        let pending = pending(&db)?;
        if pending.lost() > 0 && !force {
            return Err(if pending.shift {
                t!("Сначала закройте смену или отметьте, что её можно удалить")
            } else {
                t!("Есть неотправленные чеки или приходы. Дождитесь связи с сервером или отметьте их удаление")
            });
        }
        let token = db.text("token")?;
        let previous = if token.is_empty() { None } else { Some(Api::new(&db.text("server")?, &token)) };
        db.backup("before-server-change")?;
        db.forget_server(&server)?;
        previous
    };
    // Прежний сервер забывает сессию кассы, если он ещё доступен. Ждать его ответа незачем:
    // без связи сессию можно завершить в кабинете на странице «Сессии».
    if let Some(api) = previous {
        std::thread::spawn(move || {
            let _ = api.post("logout", &json!({}));
        });
    }
    Ok(server)
}

/// База для записи ответа сервера, если вход за время запроса не сменился: после смены
/// сервера или выхода ответ прежней сессии не должен попасть в базу.
fn current<'a>(db: &'a Mutex<Db>, api: &Api) -> Result<MutexGuard<'a, Db>, Fail> {
    let db = lock(db);
    let token = db.text("token").map_err(Fail::Refused)?;
    if token != api.token() {
        return Err(Fail::Offline(t!("Вход сменился во время обмена")));
    }
    Ok(db)
}

/// Один проход обмена. retry: ещё раз отправить чеки, которые сервер не принял.
pub fn run(db: &Mutex<Db>, retry: bool) -> Result<(), Fail> {
    let local = Fail::Refused;
    let Some(api) = api(db).map_err(local)? else {
        return Ok(());
    };
    let result = exchange(db, &api, retry);
    if let Err(Fail::Denied(reason)) = &result {
        // Данные остаются на кассе, после входа обмен продолжится. Отказ касается только той
        // сессии, с которой шёл запрос: новый вход (в том числе на другом сервере) не трогаем.
        let db = lock(db);
        if db.text("token").map_err(local)? == api.token() {
            db.set("token", "").map_err(local)?;
            db.set("denied", reason).map_err(local)?;
            crate::link::link().restart();
        }
    }
    result
}

/// Изменения каталога с прошлого раза, а с seen — весь каталог сначала: номера его товаров
/// складываются туда. Возвращает, сколько товаров у компании на сервере.
fn pull_catalog(db: &Mutex<Db>, api: &Api, mut seen: Option<&mut HashSet<i64>>) -> Result<Option<i64>, Fail> {
    let local = Fail::Refused;
    let mut cursor = if seen.is_some() { String::new() } else { lock(db).text("cursor").map_err(local)? };
    loop {
        let query = if cursor.is_empty() { "catalog".into() } else { format!("catalog?cursor={}", encode(&cursor)) };
        let page = api.get(&query)?;
        let rows = page["products"].as_array().cloned().unwrap_or_default();
        let next = page["cursor"].as_str().unwrap_or_default();
        if let Some(seen) = &mut seen {
            seen.extend(rows.iter().filter_map(|row| row["id"].as_i64()));
        }
        let mut store = current(db, api)?;
        store.save_catalog(&rows, next).map_err(local)?;
        // Старый сервер категорий не присылает: тогда прежние остаются.
        if let Some(categories) = page["categories"].as_array() {
            store.save_categories(categories).map_err(local)?;
        }
        drop(store);
        if page["more"] != true || next == cursor {
            return Ok(page["total"].as_i64());
        }
        cursor = next.to_string();
    }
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
        current(db, api)?.mark_sent(&shifts, &answer).map_err(local)?;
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
                Ok(answer) => current(db, api)?.doc_sent(&uuid, &answer).map_err(local)?,
                Err(Fail::Refused(reason)) => current(db, api)?.doc_refused(&uuid, &reason).map_err(local)?,
                Err(other) => return Err(other),
            }
        }
    }
    let total = pull_catalog(db, api, None)?;
    // Товар, стёртый на сервере, в изменениях не приходит: просто у нас товаров больше. Тогда каталог
    // читается целиком, и чего в нём нет, того нет и здесь. Старый сервер число не присылает.
    if let Some(total) = total
        && lock(db).products_count().map_err(local)? != total
    {
        let mut seen = HashSet::new();
        pull_catalog(db, api, Some(&mut seen))?;
        current(db, api)?.keep_products(&seen).map_err(local)?;
    }
    let stock = api.get("stock")?;
    let mut db = current(db, api)?;
    db.save_stock(&stock).map_err(local)?;
    db.set("latest_version", stock["kassa_version"].as_str().unwrap_or_default()).map_err(local)?;
    db.set("last_sync", &now()).map_err(local)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;

    /// Сервер на несколько запросов подряд: на каждый отвечает следующим из answers.
    /// Возвращает адрес и то, что пришло: путь и тело каждого запроса.
    fn serve(answers: Vec<Value>) -> (String, std::thread::JoinHandle<Vec<(String, Value)>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let handle = std::thread::spawn(move || {
            let mut got = vec![];
            for answer in answers {
                let (mut stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let (mut first, mut length) = (String::new(), 0);
                reader.read_line(&mut first).unwrap();
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap() < 3 {
                        break;
                    }
                    if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        length = value.trim().parse().unwrap();
                    }
                }
                let mut body = vec![0; length];
                reader.read_exact(&mut body).unwrap();
                let text = answer.to_string();
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    text.len()
                );
                stream.write_all(head.as_bytes()).and_then(|_| stream.write_all(text.as_bytes())).unwrap();
                let path = first.split(' ').nth(1).unwrap_or_default().to_string();
                got.push((path, serde_json::from_slice(&body).unwrap_or_default()));
            }
            got
        });
        (address, handle)
    }

    /// Ответ сервера на вход кассира. manager: None — старый сервер, который флага не знает.
    fn entered(manager: Option<bool>) -> Value {
        let mut answer = json!({
            "token": "t-1", "role": "store", "place": {"id": 5, "name": "Магазин Чиланзар", "address": "", "kind": "store"},
            "company": {"name": "ООО Омбор", "tin": "123456789"}, "cashier": "Анна", "device": "Касса 1",
        });
        if let Some(manager) = manager {
            answer["manager"] = manager.into();
        }
        answer
    }

    #[test]
    fn login_remembers_whether_the_user_is_a_manager() {
        let db = Mutex::new(Db::memory().unwrap());
        assert!(!is_manager(&lock(&db)).unwrap());
        let (server, requests) = serve(vec![entered(Some(true)), entered(Some(false)), entered(Some(true)), entered(None)]);
        let manager_after_login = || {
            login(&db, &server, " anna ", "Secret-1", "Касса 1").unwrap();
            is_manager(&lock(&db)).unwrap()
        };
        assert!(manager_after_login());
        let (cashier, token) = {
            let db = lock(&db);
            (db.text("cashier").unwrap(), db.text("token").unwrap())
        };
        assert_eq!((cashier.as_str(), token.as_str()), ("Анна", "t-1"));
        // Сняли с менеджеров: следующий вход это видит.
        assert!(!manager_after_login());
        assert!(manager_after_login());
        // Старый сервер флага не присылает: вошедший не менеджер.
        assert!(!manager_after_login());
        let requests = requests.join().unwrap();
        assert_eq!(requests.len(), 4);
        let (path, body) = &requests[0];
        assert_eq!((path.as_str(), &body["username"], &body["password"]), ("/api/v1/login", &json!("anna"), &json!("Secret-1")));
    }

    #[test]
    fn product_erased_on_the_server_leaves_the_computer() {
        let item = |id: i64, name: &str| {
            json!({"id": id, "name": name, "sku": "", "unit": "шт", "whole": true, "price": "15000.00",
                "barcodes": [format!("478000000000{id}")], "active": true})
        };
        let page = |items: &[Value], cursor: &str, total: Option<i64>| {
            let mut page = json!({"products": items, "cursor": cursor, "more": false});
            if let Some(total) = total {
                page["total"] = total.into();
            }
            page
        };
        let stock = json!({"own": {"1": "4.000"}, "warehouses": []});
        let (tea, sugar) = (item(1, "Чай"), item(2, "Сахар"));
        let (server, requests) = serve(vec![
            entered(None),
            // Первый обмен: каталог целиком, числа сходятся.
            page(&[tea.clone(), sugar.clone()], "c1", Some(2)),
            stock.clone(),
            // Сахар стёрли в админке: изменений нет, товаров на один меньше — каталог читается заново.
            page(&[], "c1", Some(1)),
            page(std::slice::from_ref(&tea), "c2", Some(1)),
            stock.clone(),
            // Старый сервер число не присылает: ничего не сверяем и не стираем.
            page(&[], "c2", None),
            stock.clone(),
        ]);
        let db = Mutex::new(Db::memory().unwrap());
        login(&db, &server, "anna", "Secret-1", "Касса 1").unwrap();
        let exchange = || run(&db, false).map_err(Fail::text).unwrap();
        exchange();
        assert_eq!(lock(&db).products_count().unwrap(), 2);
        exchange();
        {
            let db = lock(&db);
            let names: Vec<String> = db.search("").unwrap().into_iter().map(|p| p.name).collect();
            assert_eq!(names, ["Чай"]);
            assert!(db.scan("4780000000002").unwrap().is_none() && db.scan("4780000000001").unwrap().is_some());
            assert_eq!(db.text("cursor").unwrap(), "c2");
        }
        exchange();
        assert_eq!(lock(&db).products_count().unwrap(), 1);
        let paths: Vec<String> = requests.join().unwrap().into_iter().map(|(path, _)| path).collect();
        assert_eq!(
            paths[1..],
            ["/api/v1/catalog", "/api/v1/stock", "/api/v1/catalog?cursor=c1", "/api/v1/catalog", "/api/v1/stock", "/api/v1/catalog?cursor=c2", "/api/v1/stock"]
        );
    }

    /// Ответ на вход после переноса компьютера на склад «Склад Юнусабад».
    fn moved() -> Value {
        json!({
            "token": "t-2", "role": "warehouse", "place": {"id": 7, "name": "Склад Юнусабад", "address": "", "kind": "warehouse"},
            "company": {"name": "ООО Омбор", "tin": "123456789"}, "cashier": "Бахтиёр", "device": "Касса 1",
        })
    }

    #[test]
    fn computer_moved_on_the_server_follows_it() {
        let db = Mutex::new(Db::memory().unwrap());
        let (server, requests) = serve(vec![entered(None), moved(), json!({}), moved()]);
        login(&db, &server, "anna", "Secret-1", "Касса 1").unwrap();
        {
            let mut db = lock(&db);
            let goods = json!([{"id": 1, "name": "Чай", "sku": "", "unit": "шт", "whole": true, "price": "15000.00", "barcodes": [], "active": true}]);
            db.save_catalog(goods.as_array().unwrap(), "c1").unwrap();
            db.set("printer", r#"{"kind":"network","target":"192.168.1.50"}"#).unwrap();
            db.open_shift(0).unwrap();
        }
        // Открытая смена прежнего места: перенос не принимается, на кассе ничего не меняется,
        // а выданная сервером сессия закрывается.
        let error = login(&db, &server, "sklad", "Secret-1", "Касса 1").unwrap_err();
        assert!(error.contains("«Склад Юнусабад»") && error.contains("«Магазин Чиланзар»"), "{error}");
        {
            let db = lock(&db);
            assert_eq!((db.text("store_id").unwrap().as_str(), db.text("token").unwrap().as_str()), ("5", "t-1"));
            assert!(db.current_shift().unwrap().is_some());
            assert_eq!(db.search("").unwrap().len(), 1);
        }
        // Смену закрыли (здесь — убрали), отправлять нечего: касса переходит на новое место
        // и забывает каталог прежнего, принтер остаётся.
        lock(&db).conn.execute_batch("DELETE FROM shifts").unwrap();
        login(&db, &server, "sklad", "Secret-1", "Касса 1").unwrap();
        {
            let db = lock(&db);
            for (key, value) in [("store_id", "7"), ("store", "Склад Юнусабад"), ("role", "warehouse"), ("token", "t-2"), ("cashier", "Бахтиёр")] {
                assert_eq!(db.text(key).unwrap(), value, "{key}");
            }
            assert!(db.search("").unwrap().is_empty());
            assert!(db.text("printer").unwrap().contains("192.168.1.50"));
        }
        let requests = requests.join().unwrap();
        let paths: Vec<&str> = requests.iter().map(|(path, _)| path.as_str()).collect();
        assert_eq!(paths, ["/api/v1/login", "/api/v1/login", "/api/v1/logout", "/api/v1/login"]);
    }
}
