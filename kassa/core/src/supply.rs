//! Проверка поставки в магазине: кассир сверяет, что приехало, с тем, что отгрузил склад,
//! и отмечает расхождения (недостача, брак, не тот товар, лишнее).
//!
//! Ход проверки лежит на компьютере (supply_checks), пока поставку не приняли: перезапуск
//! программы не заставит считать заново. Что внутри data, решает экран, здесь это просто JSON.

use crate::db::{Db, Res, now, quantities, sql};
use crate::t;
use rusqlite::{OptionalExtension, params};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::collections::HashMap;

pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS supply_checks (transfer INTEGER PRIMARY KEY, data TEXT NOT NULL, updated_at TEXT NOT NULL);
";

/// Отметки расхождения, которые понимает сервер.
const KINDS: [&str; 4] = ["short", "damaged", "wrong", "extra"];

/// Отметка по строке: почему принято не столько, сколько отгружено, и комментарий кассира.
#[derive(Deserialize, Debug, Default)]
pub struct Problem {
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub note: String,
}

/// Комментарии сервер хранит до 300 знаков.
fn short(text: &str) -> String {
    text.trim().chars().take(300).collect()
}

/// Тело запроса «принять поставку». Строка без отметки и комментария не отправляется:
/// для сервера она такая же, как у старой кассы, которая присылала только количество.
pub fn receive_body(counted: &HashMap<String, i64>, problems: &HashMap<String, Problem>, note: &str) -> Res<Value> {
    let mut marks = Map::new();
    for (id, problem) in problems {
        let kind = problem.kind.trim();
        if !kind.is_empty() && !KINDS.contains(&kind) {
            return Err(t!("Неизвестная отметка расхождения"));
        }
        let mut mark = Map::new();
        if !kind.is_empty() {
            mark.insert("kind".into(), kind.into());
        }
        let note = short(&problem.note);
        if !note.is_empty() {
            mark.insert("note".into(), note.into());
        }
        if !mark.is_empty() {
            marks.insert(id.clone(), mark.into());
        }
    }
    Ok(json!({"quantities": quantities(counted), "problems": marks, "note": short(note)}))
}

impl Db {
    /// Сохранённый ход проверки поставки или null. Испорченная запись не мешает открыть
    /// поставку: проверку просто начнут заново.
    pub fn supply_check(&self, transfer: i64) -> Res<Value> {
        let data: Option<String> = self
            .conn
            .query_row("SELECT data FROM supply_checks WHERE transfer = ?", [transfer], |r| r.get(0))
            .optional()
            .map_err(sql)?;
        Ok(data.and_then(|text| serde_json::from_str(&text).ok()).unwrap_or(Value::Null))
    }

    pub fn supply_check_save(&self, transfer: i64, data: &Value) -> Res<()> {
        let text = serde_json::to_string(data).map_err(|e| e.to_string())?;
        self.conn
            .execute(
                "INSERT INTO supply_checks VALUES (?1, ?2, ?3)
                 ON CONFLICT(transfer) DO UPDATE SET data = ?2, updated_at = ?3",
                params![transfer, text, now()],
            )
            .map_err(sql)?;
        Ok(())
    }

    pub fn supply_check_clear(&self, transfer: i64) -> Res<()> {
        self.conn.execute("DELETE FROM supply_checks WHERE transfer = ?", [transfer]).map_err(sql)?;
        Ok(())
    }

    /// Список поставок с сервера: проверки тех, что больше не ждут приёмки (их приняли, в том
    /// числе в кабинете, или отменили), удаляются. Поставки, которой нет в списке, не трогаем:
    /// сервер отдаёт только последние.
    pub fn supply_checks_tidy(&self, answer: &Value) -> Res<()> {
        let done = answer["transfers"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|t| t["status"] != "shipped")
            .filter_map(|t| t["id"].as_i64());
        for id in done {
            self.supply_check_clear(id)?;
        }
        Ok(())
    }

    /// Отмечает у строк поставок, считается ли товар только целыми (whole), по каталогу на
    /// компьютере: экран проверки не даст принять 1,5 шт. Товара нет в каталоге — отметки
    /// нет, количество проверит сервер.
    pub fn supply_units(&self, answer: &mut Value) -> Res<()> {
        let mut whole = self.conn.prepare("SELECT whole FROM products WHERE id = ?").map_err(sql)?;
        for transfer in answer["transfers"].as_array_mut().into_iter().flatten() {
            for item in transfer["items"].as_array_mut().into_iter().flatten() {
                let Some(product) = item["product"].as_i64() else {
                    continue;
                };
                let known: Option<bool> = whole.query_row([product], |r| r.get(0)).optional().map_err(sql)?;
                if let Some(known) = known {
                    item["whole"] = known.into();
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shop() -> Db {
        let mut db = Db::memory().unwrap();
        let goods = json!([
            {"id": 1, "name": "Чай", "unit": "шт", "whole": true, "price": "15000", "barcodes": ["4780000000017"]},
            {"id": 2, "name": "Сахар", "unit": "кг", "whole": false, "price": "12000", "barcodes": []},
        ]);
        db.save_catalog(goods.as_array().unwrap(), "").unwrap();
        db
    }

    fn list(rows: Value) -> Value {
        json!({"transfers": rows})
    }

    #[test]
    fn check_progress_is_kept_until_the_shipment_is_received() {
        let db = shop();
        assert_eq!(db.supply_check(7).unwrap(), Value::Null);
        let first = json!({"lines": {"31": {"qty": 2000, "kind": "", "note": ""}}, "note": ""});
        db.supply_check_save(7, &first).unwrap();
        assert_eq!(db.supply_check(7).unwrap(), first);
        // Повторное сохранение заменяет прежнее, а не добавляет вторую запись.
        let second =
            json!({"lines": {"31": {"qty": 1000, "kind": "short", "note": "Коробка мятая"}}, "note": "Привезли вечером"});
        db.supply_check_save(7, &second).unwrap();
        db.supply_check_save(8, &json!({"lines": {}})).unwrap();
        assert_eq!(db.supply_check(7).unwrap(), second);
        // Приняли на этом компьютере: проверка больше не нужна.
        db.supply_check_clear(7).unwrap();
        assert_eq!(db.supply_check(7).unwrap(), Value::Null);
        assert_eq!(db.supply_check(8).unwrap(), json!({"lines": {}}));
        // Запись, которую не прочитать, не ломает открытие поставки.
        db.conn.execute("UPDATE supply_checks SET data = 'не json' WHERE transfer = 8", []).unwrap();
        assert_eq!(db.supply_check(8).unwrap(), Value::Null);
    }

    #[test]
    fn checks_of_shipments_that_no_longer_wait_are_dropped() {
        let db = shop();
        for id in [1, 2, 3, 4] {
            db.supply_check_save(id, &json!({"lines": {}})).unwrap();
        }
        // 1 приняли в кабинете, 2 ещё ждёт, 3 отменили, 4 в список уже не попала (старая).
        db.supply_checks_tidy(&list(json!([
            {"id": 1, "status": "received"}, {"id": 2, "status": "shipped"}, {"id": 3, "status": "canceled"},
        ])))
        .unwrap();
        let left: Vec<bool> = [1, 2, 3, 4].iter().map(|id| !db.supply_check(*id).unwrap().is_null()).collect();
        assert_eq!(left, [false, true, false, true]);
    }

    #[test]
    fn server_change_forgets_checks() {
        let mut db = shop();
        db.supply_check_save(5, &json!({"lines": {"1": {"qty": 1000}}})).unwrap();
        db.forget_server("https://ombor.mintora.uz").unwrap();
        assert_eq!(db.supply_check(5).unwrap(), Value::Null);
        let rows: i64 = db.conn.query_row("SELECT COUNT(*) FROM supply_checks", [], |r| r.get(0)).unwrap();
        assert_eq!(rows, 0);
    }

    #[test]
    fn receive_sends_only_real_marks() {
        let counted = HashMap::from([("31".to_string(), 8000), ("32".to_string(), 2500), ("33".to_string(), 1000)]);
        let problems = HashMap::from([
            ("31".to_string(), Problem { kind: "damaged".into(), note: "  Две пачки мокрые ".into() }),
            ("32".to_string(), Problem { kind: String::new(), note: "Сошлось после пересчёта".into() }),
            ("33".to_string(), Problem::default()),
        ]);
        let body = receive_body(&counted, &problems, &format!(" {} ", "я".repeat(400))).unwrap();
        assert_eq!(body["quantities"], json!({"31": "8.000", "32": "2.500", "33": "1.000"}));
        // Без отметки сервер решит сам (меньше — недостача, больше — лишнее); пустая строка не уходит.
        assert_eq!(
            body["problems"],
            json!({"31": {"kind": "damaged", "note": "Две пачки мокрые"}, "32": {"note": "Сошлось после пересчёта"}})
        );
        assert_eq!(body["note"].as_str().unwrap().chars().count(), 300);
        let odd = HashMap::from([("31".to_string(), Problem { kind: "lost".into(), note: String::new() })]);
        assert_eq!(receive_body(&counted, &odd, "").unwrap_err(), "Неизвестная отметка расхождения");
    }

    #[test]
    fn shipment_lines_know_whole_units_from_the_catalog() {
        let db = shop();
        let mut answer = list(json!([{"id": 9, "status": "shipped", "items": [
            {"id": 31, "product": 1}, {"id": 32, "product": 2}, {"id": 33, "product": 99},
        ]}]));
        db.supply_units(&mut answer).unwrap();
        let items = &answer["transfers"][0]["items"];
        assert_eq!((&items[0]["whole"], &items[1]["whole"], &items[2]["whole"]), (&json!(true), &json!(false), &Value::Null));
    }
}
