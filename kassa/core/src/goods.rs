//! Товары в программе: карточка товара и изменение остатка (оприходование и списание).
//!
//! Остаток меняет только менеджер места. Если в программу вошёл не менеджер, менеджер вводит
//! свой логин и пароль прямо в окне: они уходят на сервер с этим запросом и нигде не хранятся.
//! Решает сервер, на каждый запрос; флаг «менеджер» на компьютере только для показа.

use crate::api::Fail;
use crate::db::{Db, Product, Res, check_qty, sql};
use crate::num::{self, QTY};
use crate::{msg, t};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Изменение остатка проводит сервер, без связи его не сделать.
/// Ключ перевода: на экран — kassa::i18n::t(OFFLINE).
pub const OFFLINE: &str = msg!("Нет связи с сервером: остатки меняются только на связи.");

/// Ошибка запроса к серверу для окна изменения остатка: без связи объясняем, почему нельзя.
pub fn fail(problem: Fail) -> String {
    match problem {
        Fail::Offline(_) => crate::i18n::t(OFFLINE),
        other => other.text(),
    }
}

/// Остаток товара в другом месте (на подключённом складе).
#[derive(Serialize, Debug, PartialEq)]
pub struct Stock {
    pub id: i64,
    pub name: String,
    pub qty: i64,
}

/// Карточка товара. Всё из базы на компьютере, поэтому открывается и без связи.
#[derive(Serialize, Debug)]
pub struct Card {
    #[serde(flatten)]
    pub product: Product,
    pub barcodes: Vec<String>,
    /// Остатки подключённых складов. У программы склада список пуст.
    pub warehouses: Vec<Stock>,
}

/// Минимум и удаление товара тоже проводит сервер. Ключи перевода, как OFFLINE.
pub const OFFLINE_MINIMUM: &str = msg!("Нет связи с сервером: минимум меняется только на связи.");
pub const OFFLINE_REMOVE: &str = msg!("Нет связи с сервером: удалить товар можно только на связи.");

/// Ошибка запроса: без связи — text (ключ перевода), иначе ответ сервера.
pub fn offline_as(text: &'static str) -> impl Fn(Fail) -> String {
    move |problem| match problem {
        Fail::Offline(_) => crate::i18n::t(text),
        other => other.text(),
    }
}

/// Логин и пароль менеджера, который подтверждает изменение. Debug нарочно нет:
/// пароль не должен попасть ни в какой вывод.
#[derive(Deserialize)]
pub struct Manager {
    pub username: String,
    pub password: String,
}

/// Изменение, готовое к отправке, и на сколько оно меняет остаток здесь.
pub struct Change {
    pub body: Value,
    pub delta: i64,
}

/// Проверяет, что ввели в окне, и собирает запрос. kind: add (оприходовать) или writeoff (списать).
pub fn change(db: &Db, kind: &str, product: i64, qty: &str, reason: &str, manager: Option<&Manager>, uuid: &str) -> Res<Change> {
    let sign = match kind {
        "add" => 1,
        "writeoff" => -1,
        _ => return Err(t!("Неизвестный вид изменения")),
    };
    let p = db.product_by_id(product)?;
    let amount = num::parse(qty, QTY)?;
    check_qty(&p.name, &p.unit, p.whole, amount)?;
    let reason: String = reason.trim().chars().take(300).collect();
    if reason.is_empty() {
        return Err(t!("Укажите причину"));
    }
    // Один номер на окно: повтор после обрыва связи сервер второй раз не проведёт.
    let uuid = uuid::Uuid::parse_str(uuid.trim()).map_err(|_| t!("Неверный номер документа"))?;
    let mut body = json!({
        "uuid": uuid.to_string(), "kind": kind, "reason": reason,
        "items": [{"product": product, "qty": num::plain(amount, QTY)}],
    });
    confirmed(&mut body, manager)?;
    Ok(Change { body, delta: sign * amount })
}

/// Логин и пароль менеджера в запросе, если подтверждает он.
pub fn confirmed(body: &mut Value, manager: Option<&Manager>) -> Res<()> {
    let Some(manager) = manager else { return Ok(()) };
    let username = manager.username.trim();
    if username.is_empty() || manager.password.is_empty() {
        return Err(t!("Нужны логин и пароль менеджера"));
    }
    body["manager"] = json!({"username": username, "password": manager.password});
    Ok(())
}

/// Минимум, введённый в окне: ноль или больше, у штучного товара целый.
pub fn minimum(p: &Product, text: &str) -> Res<i64> {
    let amount = num::parse(text, QTY)?;
    if amount < 0 {
        return Err(t!("Нужно число, ноль или больше"));
    }
    if amount != 0 {
        check_qty(&p.name, &p.unit, p.whole, amount)?;
    }
    Ok(amount)
}

impl Db {
    pub fn card(&self, id: i64) -> Res<Card> {
        let product = self.product_by_id(id)?;
        // Порядок штрихкодов как на сервере: каталог записывает их по порядку.
        let mut codes = self.conn.prepare("SELECT code FROM barcodes WHERE product = ? ORDER BY rowid").map_err(sql)?;
        let barcodes = codes.query_map([id], |r| r.get(0)).map_err(sql)?.collect::<Result<_, _>>().map_err(sql)?;
        let mut places = self
            .conn
            .prepare(
                "SELECT w.id, w.name, COALESCE(s.qty, 0) FROM warehouses w
                 LEFT JOIN stock s ON s.place = w.id AND s.product = ? ORDER BY w.name, w.id",
            )
            .map_err(sql)?;
        let warehouses = places
            .query_map([id], |r| Ok(Stock { id: r.get(0)?, name: r.get(1)?, qty: r.get(2)? }))
            .map_err(sql)?
            .collect::<Result<_, _>>()
            .map_err(sql)?;
        Ok(Card { product, barcodes, warehouses })
    }

    /// Сервер сохранил минимум: на компьютере он меняется сразу. Ноль — не следить.
    pub fn save_minimum(&self, product: i64, qty: i64) -> Res<()> {
        let done = if qty > 0 {
            self.conn.execute("INSERT OR REPLACE INTO minimums VALUES (?1, ?2)", [product, qty])
        } else {
            self.conn.execute("DELETE FROM minimums WHERE product = ?1", [product])
        };
        done.map(|_| ()).map_err(sql)
    }

    /// Сервер провёл изменение: остаток на компьютере меняется сразу, точный придёт с обменом.
    /// Возвращает остаток здесь до и после.
    pub fn adjusted(&self, product: i64, answer: &Value, delta: i64) -> Res<(i64, i64)> {
        // На сколько изменил сервер, точнее нашего расчёта (повтор вернёт прежний документ).
        let delta = answer["items"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|item| item["product"].as_i64() == Some(product))
            .and_then(|item| num::parse(item["delta"].as_str()?, QTY).ok())
            .unwrap_or(delta);
        let before = self.product_by_id(product)?.stock;
        self.conn
            .execute(
                "INSERT INTO stock VALUES (0, ?1, ?2) ON CONFLICT(place, product) DO UPDATE SET qty = qty + ?2",
                [product, delta],
            )
            .map_err(sql)?;
        Ok((before, before + delta))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const UUID: &str = "5f0c8a52-2c55-4d2c-9a3a-7c1a8c1f0b11";

    fn shop() -> Db {
        let mut db = Db::memory().unwrap();
        let goods = json!([
            {"id": 1, "name": "Чай", "sku": "T-1", "unit": "шт", "whole": true, "price": "15000.00",
             "barcodes": ["4780000000017", "2000000000015"]},
            {"id": 2, "name": "Сахар", "sku": "", "unit": "кг", "whole": false, "price": "13333.00", "barcodes": []},
        ]);
        db.save_catalog(goods.as_array().unwrap(), "").unwrap();
        db.save_stock(&json!({"own": {"1": "4.000"}, "warehouses": [
            {"id": 7, "name": "Склад Юнусабад", "stock": {"1": "50.000"}},
            {"id": 3, "name": "Склад Чиланзар", "stock": {}},
        ]}))
        .unwrap();
        db
    }

    fn manager(username: &str, password: &str) -> Manager {
        Manager { username: username.into(), password: password.into() }
    }

    /// Текст отказа. У Change нет Debug (в нём пароль), поэтому unwrap_err не подходит.
    fn refused(result: Res<Change>) -> String {
        match result {
            Ok(_) => panic!("ждали отказ"),
            Err(text) => text,
        }
    }

    #[test]
    fn card_shows_barcodes_and_stock_here_and_at_warehouses() {
        let db = shop();
        let card = db.card(1).unwrap();
        assert_eq!((card.product.name.as_str(), card.product.stock, card.product.price), ("Чай", 4000, 1_500_000));
        assert_eq!(card.barcodes, ["4780000000017", "2000000000015"]);
        // Склады по названию; где товара нет, там ноль, а не пропуск.
        assert_eq!(
            card.warehouses,
            [Stock { id: 3, name: "Склад Чиланзар".into(), qty: 0 }, Stock { id: 7, name: "Склад Юнусабад".into(), qty: 50_000 },]
        );
        // Экран получает поля товара на верхнем уровне, рядом штрихкоды и склады.
        let shown = serde_json::to_value(db.card(2).unwrap()).unwrap();
        assert_eq!(
            (&shown["name"], &shown["whole"], &shown["stock"], &shown["barcodes"]),
            (&json!("Сахар"), &json!(false), &json!(0), &json!([]))
        );
        assert!(db.card(99).unwrap_err().contains("не найден"));
    }

    #[test]
    fn minimum_marks_low_stock_and_follows_the_server() {
        let mut db = shop();
        let tea = |db: &Db| db.product_by_id(1).unwrap();
        assert_eq!((tea(&db).minimum, tea(&db).is_low()), (0, false));
        // Ввели в окне: целое для штучного, с запятой для весового, ноль — не следить.
        let sugar = db.product_by_id(2).unwrap();
        assert_eq!((minimum(&tea(&db), "4").unwrap(), minimum(&sugar, "2,5").unwrap(), minimum(&sugar, "0").unwrap()), (4000, 2500, 0));
        assert!(minimum(&tea(&db), "1,5").unwrap_err().contains("целыми"));
        assert_eq!(minimum(&tea(&db), "-1").unwrap_err(), "Нужно число, ноль или больше");
        assert!(minimum(&tea(&db), "").is_err());

        // «Мало» — это столько или меньше; в карточке минимум рядом с остатком.
        db.save_minimum(1, 4000).unwrap();
        assert_eq!((tea(&db).minimum, tea(&db).is_low()), (4000, true));
        assert_eq!(serde_json::to_value(db.card(1).unwrap()).unwrap()["minimum"], 4000);
        db.save_minimum(1, 3000).unwrap();
        assert!(!tea(&db).is_low());
        db.save_minimum(1, 0).unwrap();
        assert_eq!(tea(&db).minimum, 0);

        // Обмен приносит минимумы целиком: снятый на сервере исчезает, старый сервер их не шлёт.
        db.save_stock(&json!({"own": {"1": "4.000"}, "minimums": {"1": "6.000", "2": "1.500"}})).unwrap();
        assert_eq!((tea(&db).minimum, db.product_by_id(2).unwrap().minimum), (6000, 1500));
        db.save_stock(&json!({"own": {"1": "4.000"}, "minimums": {"2": "1.500"}})).unwrap();
        assert_eq!(tea(&db).minimum, 0);
        db.save_stock(&json!({"own": {"1": "4.000"}})).unwrap();
        assert_eq!(db.product_by_id(2).unwrap().minimum, 0);
        // Товара нет совсем — мало и без минимума.
        assert!(db.product_by_id(2).unwrap().is_low());
    }

    #[test]
    fn change_checks_what_was_typed() {
        let db = shop();
        let made = |kind: &str, qty: &str, reason: &str, who: Option<&Manager>| change(&db, kind, 1, qty, reason, who, UUID);
        assert_eq!(refused(made("move", "1", "Брак", None)), "Неизвестный вид изменения");
        assert!(refused(made("add", "0", "Брак", None)).contains("больше нуля"));
        assert!(refused(made("add", "1,5", "Брак", None)).contains("целыми"));
        assert_eq!(refused(made("writeoff", "1", "   ", None)), "Укажите причину");
        assert_eq!(refused(made("writeoff", "1", "Брак", Some(&manager("boss", "")))), "Нужны логин и пароль менеджера");
        assert_eq!(refused(change(&db, "add", 1, "1", "Брак", None, "не номер")), "Неверный номер документа");

        // Вошёл менеджер: подтверждение не нужно, блока manager в запросе нет.
        let own = made("writeoff", " 2 ", " Брак ", None).unwrap();
        assert_eq!(own.delta, -2000);
        assert_eq!(
            own.body,
            json!({"uuid": UUID, "kind": "writeoff", "reason": "Брак", "items": [{"product": 1, "qty": "2.000"}]})
        );
        // Вошёл кассир: логин и пароль менеджера едут с этим запросом.
        let confirmed = change(&db, "add", 2, "0,75", "Нашёлся при пересчёте", Some(&manager(" boss ", "Pa ss")), UUID).unwrap();
        assert_eq!(confirmed.delta, 750);
        assert_eq!(confirmed.body["items"], json!([{"product": 2, "qty": "0.750"}]));
        assert_eq!(confirmed.body["manager"], json!({"username": "boss", "password": "Pa ss"}));
    }

    #[test]
    fn local_stock_changes_at_once() {
        let db = shop();
        // Сервер сообщил, на сколько изменил: верим ему.
        let answer = json!({"id": 5, "items": [{"product": 1, "before": "4.000", "delta": "-3.000", "after": "1.000"}]});
        assert_eq!(db.adjusted(1, &answer, -2000).unwrap(), (4000, 1000));
        assert_eq!(db.product_by_id(1).unwrap().stock, 1000);
        // Ответ без строк (неожиданный): остаток меняется на то, что просили.
        assert_eq!(db.adjusted(2, &json!({"id": 6}), 1250).unwrap(), (0, 1250));
        assert_eq!(db.card(2).unwrap().product.stock, 1250);
        // Следующий обмен пришлёт остаток сервера целиком.
        let mut db = db;
        db.save_stock(&json!({"own": {"1": "1.000", "2": "1.250"}, "warehouses": []})).unwrap();
        assert_eq!((db.product_by_id(1).unwrap().stock, db.product_by_id(2).unwrap().stock), (1000, 1250));
    }

    #[test]
    fn offline_answer_explains_why_stock_cannot_change() {
        assert_eq!(fail(Fail::Offline("Нет связи с сервером (timeout)".into())), OFFLINE);
        assert_eq!(fail(Fail::Refused("Неверный логин или пароль менеджера".into())), "Неверный логин или пароль менеджера");
    }
}
