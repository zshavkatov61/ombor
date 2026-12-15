//! Приход на склад со сканера: черновик на компьютере, затем документ на сервере.
//!
//! Кладовщик сканирует товар и вводит количество; повторный скан прибавляет к строке.
//! «Провести» ставит документ в очередь, обмен отправляет его с uuid, поэтому повтор
//! после обрыва связи не создаст второй приход. Пока документ не дошёл до сервера,
//! его количество уже видно в остатках склада на этом компьютере.

use crate::db::{Db, PRODUCT, Product, Res, check_qty, now, product, sql};
use crate::num::{self, QTY};
use rusqlite::{OptionalExtension, params};
use serde::Serialize;
use serde_json::{Value, json};

pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS docs (
  uuid TEXT PRIMARY KEY, state TEXT NOT NULL, supplier TEXT NOT NULL DEFAULT '', comment TEXT NOT NULL DEFAULT '',
  created_at TEXT NOT NULL, posted_at TEXT, number INTEGER, error TEXT);
CREATE TABLE IF NOT EXISTS doc_lines (
  doc TEXT NOT NULL REFERENCES docs(uuid) ON DELETE CASCADE, product INTEGER NOT NULL, qty INTEGER NOT NULL,
  pos INTEGER NOT NULL, PRIMARY KEY (doc, product));
";

/// Приход ещё не проведён и лежит в очереди: его количество уже учтено в остатке на компьютере.
pub const QUEUED_STOCK: &str = "INSERT INTO stock
  SELECT 0, l.product, SUM(l.qty) FROM doc_lines l JOIN docs d ON d.uuid = l.doc WHERE d.state = 'queued'
  GROUP BY l.product
  ON CONFLICT(place, product) DO UPDATE SET qty = qty + excluded.qty";

#[derive(Serialize, Debug)]
pub struct Line {
    pub product: i64,
    pub name: String,
    pub unit: String,
    pub whole: bool,
    pub qty: i64,
    /// Сколько уже лежит на складе, без этого прихода.
    pub stock: i64,
}

#[derive(Serialize, Debug, Default)]
pub struct Draft {
    pub uuid: String,
    pub supplier: String,
    pub comment: String,
    pub lines: Vec<Line>,
}

#[derive(Serialize, Debug)]
pub struct Doc {
    pub uuid: String,
    /// queued: ждёт связи, sent: проведён на сервере, refused: сервер не принял.
    pub state: String,
    pub supplier: String,
    pub posted_at: Option<String>,
    pub number: Option<i64>,
    pub error: Option<String>,
    pub lines: i64,
}

impl Db {
    fn draft_uuid(&self) -> Res<Option<String>> {
        self.conn.query_row("SELECT uuid FROM docs WHERE state = 'draft'", [], |r| r.get(0)).optional().map_err(sql)
    }

    fn open_draft(&self) -> Res<String> {
        if let Some(uuid) = self.draft_uuid()? {
            return Ok(uuid);
        }
        let uuid = uuid::Uuid::new_v4().to_string();
        self.conn
            .execute("INSERT INTO docs (uuid, state, created_at) VALUES (?, 'draft', ?)", params![uuid, now()])
            .map_err(sql)?;
        Ok(uuid)
    }

    pub fn product_by_id(&self, id: i64) -> Res<Product> {
        self.conn
            .query_row(&format!("{PRODUCT} WHERE p.id = ?"), [id], product)
            .optional()
            .map_err(sql)?
            .ok_or_else(|| "Товар не найден, обновите данные".into())
    }

    pub fn draft(&self) -> Res<Draft> {
        let Some(uuid) = self.draft_uuid()? else { return Ok(Draft::default()) };
        let (supplier, comment) = self
            .conn
            .query_row("SELECT supplier, comment FROM docs WHERE uuid = ?", [&uuid], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(sql)?;
        let mut statement = self
            .conn
            .prepare(
                "SELECT l.product, p.name, p.unit, p.whole, l.qty, COALESCE(s.qty, 0)
                 FROM doc_lines l JOIN products p ON p.id = l.product
                 LEFT JOIN stock s ON s.place = 0 AND s.product = l.product
                 WHERE l.doc = ? ORDER BY l.pos DESC",
            )
            .map_err(sql)?;
        let lines = statement
            .query_map([&uuid], |r| {
                Ok(Line {
                    product: r.get(0)?,
                    name: r.get(1)?,
                    unit: r.get(2)?,
                    whole: r.get(3)?,
                    qty: r.get(4)?,
                    stock: r.get(5)?,
                })
            })
            .map_err(sql)?
            .collect::<Result<_, _>>()
            .map_err(sql)?;
        Ok(Draft { uuid, supplier, comment, lines })
    }

    /// Скан с количеством: тот же товар ещё раз прибавляется к своей строке и поднимается наверх.
    pub fn draft_add(&self, product_id: i64, qty: i64) -> Res<Draft> {
        let p = self.product_by_id(product_id)?;
        check_qty(&p.name, &p.unit, p.whole, qty)?;
        let uuid = self.open_draft()?;
        let had: i64 = self
            .conn
            .query_row("SELECT qty FROM doc_lines WHERE doc = ? AND product = ?", params![uuid, product_id], |r| r.get(0))
            .optional()
            .map_err(sql)?
            .unwrap_or(0);
        check_qty(&p.name, &p.unit, p.whole, had + qty)?;
        self.conn
            .execute(
                "INSERT INTO doc_lines (doc, product, qty, pos)
                 VALUES (?1, ?2, ?3, (SELECT COALESCE(MAX(pos), 0) + 1 FROM doc_lines WHERE doc = ?1))
                 ON CONFLICT(doc, product) DO UPDATE SET qty = excluded.qty, pos = excluded.pos",
                params![uuid, product_id, had + qty],
            )
            .map_err(sql)?;
        self.draft()
    }

    /// Исправить количество в строке; 0 убирает строку.
    pub fn draft_set(&self, product_id: i64, qty: i64) -> Res<Draft> {
        let uuid = self.draft_uuid()?.ok_or("Приход пуст")?;
        if qty == 0 {
            self.conn
                .execute("DELETE FROM doc_lines WHERE doc = ? AND product = ?", params![uuid, product_id])
                .map_err(sql)?;
        } else {
            let p = self.product_by_id(product_id)?;
            check_qty(&p.name, &p.unit, p.whole, qty)?;
            self.conn
                .execute("UPDATE doc_lines SET qty = ? WHERE doc = ? AND product = ?", params![qty, uuid, product_id])
                .map_err(sql)?;
        }
        self.draft()
    }

    pub fn draft_meta(&self, supplier: &str, comment: &str) -> Res<()> {
        let uuid = self.open_draft()?;
        let supplier: String = supplier.trim().chars().take(200).collect();
        let comment: String = comment.trim().chars().take(300).collect();
        self.conn
            .execute("UPDATE docs SET supplier = ?, comment = ? WHERE uuid = ?", params![supplier, comment, uuid])
            .map_err(sql)?;
        Ok(())
    }

    /// «Провести»: документ уходит в очередь, остаток на компьютере растёт сразу.
    pub fn draft_post(&mut self) -> Res<String> {
        let uuid = self.draft_uuid()?.ok_or("Отсканируйте хотя бы один товар")?;
        let tx = self.conn.transaction().map_err(sql)?;
        let lines: i64 =
            tx.query_row("SELECT COUNT(*) FROM doc_lines WHERE doc = ?", [&uuid], |r| r.get(0)).map_err(sql)?;
        if lines == 0 {
            return Err("Отсканируйте хотя бы один товар".into());
        }
        tx.execute("UPDATE docs SET state = 'queued', posted_at = ? WHERE uuid = ?", params![now(), uuid])
            .map_err(sql)?;
        tx.execute(
            "INSERT INTO stock SELECT 0, product, qty FROM doc_lines WHERE doc = ?
             ON CONFLICT(place, product) DO UPDATE SET qty = qty + excluded.qty",
            [&uuid],
        )
        .map_err(sql)?;
        tx.commit().map_err(sql)?;
        Ok(uuid)
    }

    /// Строк в черновике прихода (для окна смены сервера: черновик пропадёт).
    pub fn draft_lines(&self) -> Res<i64> {
        self.conn
            .query_row(
                "SELECT COUNT(*) FROM doc_lines l JOIN docs d ON d.uuid = l.doc WHERE d.state = 'draft'",
                [],
                |r| r.get(0),
            )
            .map_err(sql)
    }

    pub fn draft_clear(&self) -> Res<()> {
        self.conn.execute("DELETE FROM docs WHERE state = 'draft'", []).map_err(sql)?;
        Ok(())
    }

    /// Проведённые, но ещё не отправленные приходы в формате сервера.
    pub fn docs_outbox(&self) -> Res<Vec<(String, Value)>> {
        let mut statement = self
            .conn
            .prepare("SELECT uuid, supplier, comment FROM docs WHERE state = 'queued' ORDER BY posted_at, rowid LIMIT 20")
            .map_err(sql)?;
        let heads: Vec<(String, String, String)> = statement
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .map_err(sql)?
            .collect::<Result<_, _>>()
            .map_err(sql)?;
        let mut items = self.conn.prepare("SELECT product, qty FROM doc_lines WHERE doc = ? ORDER BY pos").map_err(sql)?;
        heads
            .into_iter()
            .map(|(uuid, supplier, comment)| {
                let lines: Vec<Value> = items
                    .query_map([&uuid], |r| {
                        Ok(json!({"product": r.get::<_, i64>(0)?, "qty": num::plain(r.get(1)?, QTY)}))
                    })
                    .map_err(sql)?
                    .collect::<Result<_, _>>()
                    .map_err(sql)?;
                let body = json!({"uuid": uuid, "supplier": supplier, "comment": comment, "items": lines});
                Ok((uuid, body))
            })
            .collect()
    }

    pub fn doc_sent(&self, uuid: &str, answer: &Value) -> Res<()> {
        self.conn
            .execute(
                "UPDATE docs SET state = 'sent', number = ?, error = NULL WHERE uuid = ?",
                params![answer["number"].as_i64(), uuid],
            )
            .map_err(sql)?;
        Ok(())
    }

    /// Сервер не принял: количество больше не считаем в остатке, документ можно вернуть в черновик.
    pub fn doc_refused(&self, uuid: &str, error: &str) -> Res<()> {
        self.conn
            .execute("UPDATE docs SET state = 'refused', error = ? WHERE uuid = ?", params![error, uuid])
            .map_err(sql)?;
        Ok(())
    }

    /// Сколько приходов ждут отправки и сколько сервер не принял.
    pub fn docs_waiting(&self) -> Res<(i64, i64)> {
        self.conn
            .query_row(
                "SELECT COUNT(*) FILTER (WHERE state = 'queued'), COUNT(*) FILTER (WHERE state = 'refused') FROM docs",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .map_err(sql)
    }

    pub fn docs(&self) -> Res<Vec<Doc>> {
        let mut statement = self
            .conn
            .prepare(
                "SELECT d.uuid, d.state, d.supplier, d.posted_at, d.number, d.error, COUNT(l.product)
                 FROM docs d LEFT JOIN doc_lines l ON l.doc = d.uuid
                 WHERE d.state != 'draft' GROUP BY d.uuid ORDER BY d.posted_at DESC LIMIT 100",
            )
            .map_err(sql)?;
        statement
            .query_map([], |r| {
                Ok(Doc {
                    uuid: r.get(0)?,
                    state: r.get(1)?,
                    supplier: r.get(2)?,
                    posted_at: r.get(3)?,
                    number: r.get(4)?,
                    error: r.get(5)?,
                    lines: r.get(6)?,
                })
            })
            .map_err(sql)?
            .collect::<Result<_, _>>()
            .map_err(sql)
    }

    /// Непринятый приход снова становится черновиком: исправить и провести ещё раз.
    pub fn doc_reopen(&self, uuid: &str) -> Res<()> {
        if self.draft_uuid()?.is_some() {
            return Err("Сначала проведите или очистите текущий приход".into());
        }
        let changed = self
            .conn
            .execute(
                "UPDATE docs SET state = 'draft', posted_at = NULL, error = NULL WHERE uuid = ? AND state = 'refused'",
                [uuid],
            )
            .map_err(sql)?;
        if changed == 0 {
            return Err("Вернуть можно только приход, который сервер не принял".into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn warehouse() -> Db {
        let mut db = Db::memory().unwrap();
        let goods = json!([
            {"id": 1, "name": "Чай", "unit": "шт", "whole": true, "price": "15000", "barcodes": ["4780000000017"]},
            {"id": 2, "name": "Сахар", "unit": "кг", "whole": false, "price": "12000", "barcodes": []},
        ]);
        db.save_catalog(goods.as_array().unwrap(), "").unwrap();
        db.save_stock(&json!({"own": {"1": "5.000"}, "warehouses": []})).unwrap();
        db
    }

    #[test]
    fn scans_add_up_and_newest_is_on_top() {
        let db = warehouse();
        db.draft_add(1, 3000).unwrap();
        db.draft_add(2, 2500).unwrap();
        let draft = db.draft_add(1, 2000).unwrap();
        assert_eq!(draft.lines.iter().map(|l| (l.product, l.qty)).collect::<Vec<_>>(), vec![(1, 5000), (2, 2500)]);
        assert_eq!(draft.lines[0].stock, 5000);
        assert!(db.draft_add(1, 1500).unwrap_err().contains("целыми"));
        assert!(db.draft_add(1, 0).is_err());
        let draft = db.draft_set(2, 0).unwrap();
        assert_eq!(draft.lines.len(), 1);
    }

    #[test]
    fn posted_receipt_counts_until_the_server_has_it() {
        let mut db = warehouse();
        db.draft_meta("ООО Поставщик", "").unwrap();
        db.draft_add(1, 10000).unwrap();
        let uuid = db.draft_post().unwrap();
        assert!(db.draft().unwrap().lines.is_empty());
        assert_eq!(db.product_by_id(1).unwrap().stock, 15000);
        // Обмен пересобирает остаток из ответа сервера: неотправленный приход не теряется.
        db.save_stock(&json!({"own": {"1": "5.000"}, "warehouses": []})).unwrap();
        assert_eq!(db.product_by_id(1).unwrap().stock, 15000);
        let outbox = db.docs_outbox().unwrap();
        assert_eq!(outbox[0].1["supplier"], "ООО Поставщик");
        assert_eq!(outbox[0].1["items"], json!([{"product": 1, "qty": "10.000"}]));
        db.doc_sent(&uuid, &json!({"number": 7})).unwrap();
        assert!(db.docs_outbox().unwrap().is_empty());
        db.save_stock(&json!({"own": {"1": "15.000"}, "warehouses": []})).unwrap();
        assert_eq!(db.product_by_id(1).unwrap().stock, 15000);
        assert_eq!(db.docs().unwrap()[0].number, Some(7));
    }

    #[test]
    fn refused_receipt_can_be_fixed_and_sent_again() {
        let mut db = warehouse();
        db.draft_add(2, 1000).unwrap();
        let uuid = db.draft_post().unwrap();
        db.doc_refused(&uuid, "Товар не найден").unwrap();
        db.save_stock(&json!({"own": {}, "warehouses": []})).unwrap();
        assert_eq!(db.product_by_id(2).unwrap().stock, 0);
        db.draft_add(1, 1000).unwrap();
        assert!(db.doc_reopen(&uuid).is_err());
        db.draft_clear().unwrap();
        db.doc_reopen(&uuid).unwrap();
        assert_eq!(db.draft().unwrap().uuid, uuid);
        assert!(db.draft_post().is_ok());
    }
}
