//! Локальная база кассы: каталог, остатки, смены и чеки. Работает без интернета.

use crate::fiscal::{FiscalDriver, FiscalMark};
use crate::num::{self, MONEY, QTY};
use crate::t;
use chrono::{Local, SecondsFormat};
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::path::Path;

pub type Res<T> = Result<T, String>;

/// Остаток своего магазина хранится под этим номером места.
pub const STORE: i64 = 0;

pub(crate) fn sql(e: rusqlite::Error) -> String {
    t!("Ошибка базы кассы: {error}", error = e)
}

pub fn now() -> String {
    Local::now().to_rfc3339_opts(SecondsFormat::Secs, false)
}

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS products (
  id INTEGER PRIMARY KEY, name TEXT NOT NULL, search TEXT NOT NULL, sku TEXT NOT NULL, unit TEXT NOT NULL,
  whole INTEGER NOT NULL, price INTEGER NOT NULL, mxik TEXT NOT NULL, package_code TEXT NOT NULL,
  vat INTEGER NOT NULL, is_marked INTEGER NOT NULL, active INTEGER NOT NULL, category INTEGER NOT NULL DEFAULT 0);
CREATE TABLE IF NOT EXISTS categories (id INTEGER PRIMARY KEY, name TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS barcodes (code TEXT PRIMARY KEY, product INTEGER NOT NULL);
CREATE INDEX IF NOT EXISTS barcodes_product ON barcodes(product);
CREATE TABLE IF NOT EXISTS warehouses (id INTEGER PRIMARY KEY, name TEXT NOT NULL, phone TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS stock (
  place INTEGER NOT NULL, product INTEGER NOT NULL, qty INTEGER NOT NULL, PRIMARY KEY (place, product)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS minimums (product INTEGER PRIMARY KEY, qty INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS shifts (
  uuid TEXT PRIMARY KEY, number INTEGER NOT NULL, opened_at TEXT NOT NULL, opening_cash INTEGER NOT NULL,
  closed_at TEXT, closing_cash INTEGER, synced INTEGER NOT NULL DEFAULT 0);
CREATE TABLE IF NOT EXISTS sales (
  id INTEGER PRIMARY KEY, uuid TEXT NOT NULL UNIQUE, shift TEXT NOT NULL REFERENCES shifts(uuid), kind TEXT NOT NULL,
  origin TEXT, number INTEGER NOT NULL, sold_at TEXT NOT NULL, cashier TEXT NOT NULL, total INTEGER NOT NULL,
  discount INTEGER NOT NULL, cash INTEGER NOT NULL, card INTEGER NOT NULL, given INTEGER NOT NULL,
  fiscal TEXT, synced INTEGER NOT NULL DEFAULT 0, error TEXT);
CREATE INDEX IF NOT EXISTS sales_unsent ON sales(synced) WHERE synced = 0;
CREATE INDEX IF NOT EXISTS sales_origin ON sales(origin);
CREATE TABLE IF NOT EXISTS sale_items (
  sale INTEGER NOT NULL REFERENCES sales(id), pos INTEGER NOT NULL, origin_pos INTEGER, product INTEGER NOT NULL,
  name TEXT NOT NULL, unit TEXT NOT NULL, qty INTEGER NOT NULL, price INTEGER NOT NULL, total INTEGER NOT NULL,
  mark TEXT NOT NULL DEFAULT '', PRIMARY KEY (sale, pos));
";

#[derive(Clone, Debug, Serialize)]
pub struct Product {
    pub id: i64,
    pub name: String,
    pub sku: String,
    pub unit: String,
    pub whole: bool,
    pub price: i64,
    pub is_marked: bool,
    pub stock: i64,
    /// Категория из кабинета (0 — без категории): по ней витрина раскладывает плитки.
    pub category: i64,
    /// Минимальный остаток здесь (0 — не задан).
    pub minimum: i64,
}

impl Product {
    /// Товара мало: его нет или осталось не больше минимума.
    pub fn is_low(&self) -> bool {
        self.stock <= 0 || (self.minimum > 0 && self.stock <= self.minimum)
    }
}

/// Категория каталога для витрины.
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Category {
    pub id: i64,
    pub name: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct Found {
    pub product: Product,
    /// Код маркировки, если отсканировали DataMatrix.
    pub mark: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct Shift {
    pub uuid: String,
    pub number: i64,
    pub opened_at: String,
    pub opening_cash: i64,
    pub closed_at: Option<String>,
    pub closing_cash: Option<i64>,
    pub sales: i64,
    pub returns: i64,
    pub cash_sales: i64,
    pub card_sales: i64,
    pub cash_returns: i64,
    pub card_returns: i64,
    /// Сколько наличных должно лежать в ящике.
    pub expected_cash: i64,
}

#[derive(Clone, Debug, Serialize)]
pub struct Item {
    pub pos: i64,
    pub origin_pos: Option<i64>,
    pub product: i64,
    pub name: String,
    pub unit: String,
    pub qty: i64,
    pub price: i64,
    pub total: i64,
    pub mark: String,
    /// Сколько ещё можно вернуть по этой строке.
    pub returnable: i64,
}

#[derive(Clone, Debug, Serialize)]
pub struct Receipt {
    pub uuid: String,
    pub shift: String,
    pub kind: String,
    pub origin: Option<String>,
    pub number: i64,
    pub sold_at: String,
    pub cashier: String,
    pub total: i64,
    pub discount: i64,
    pub cash: i64,
    pub card: i64,
    pub given: i64,
    pub fiscal: Option<FiscalMark>,
    pub synced: bool,
    pub error: Option<String>,
    pub items: Vec<Item>,
}

#[derive(Debug, Deserialize)]
pub struct CartLine {
    pub product: i64,
    pub qty: i64,
    #[serde(default)]
    pub mark: String,
}

#[derive(Debug, Deserialize)]
pub struct Cart {
    pub lines: Vec<CartLine>,
    pub discount: i64,
    pub card: i64,
    /// Сколько наличных дал покупатель, сдачу считает касса.
    pub given: i64,
    /// Итог, который видел кассир. Если цена успела измениться, продажа не проходит.
    pub expected_total: i64,
}

#[derive(Debug, Deserialize)]
pub struct RefundLine {
    pub pos: i64,
    pub qty: i64,
}

pub struct Db {
    pub(crate) conn: Connection,
}

pub(crate) const PRODUCT: &str = "SELECT p.id, p.name, p.sku, p.unit, p.whole, p.price, p.is_marked, COALESCE(s.qty, 0), p.category, COALESCE(m.qty, 0)
  FROM products p LEFT JOIN stock s ON s.product = p.id AND s.place = 0 LEFT JOIN minimums m ON m.product = p.id";

pub(crate) fn product(row: &Row) -> rusqlite::Result<Product> {
    Ok(Product {
        id: row.get(0)?,
        name: row.get(1)?,
        sku: row.get(2)?,
        unit: row.get(3)?,
        whole: row.get(4)?,
        price: row.get(5)?,
        is_marked: row.get(6)?,
        stock: row.get(7)?,
        category: row.get(8)?,
        minimum: row.get(9)?,
    })
}

pub(crate) fn check_qty(name: &str, unit: &str, whole: bool, qty: i64) -> Res<()> {
    if qty <= 0 {
        return Err(t!("«{name}»: количество должно быть больше нуля", name = name));
    }
    if qty > 9_999_999_000 {
        return Err(t!("«{name}»: слишком большое количество", name = name));
    }
    if whole && qty % 1000 != 0 {
        return Err(t!("«{name}» продаётся целыми: {unit}", name = name, unit = crate::i18n::unit(unit)));
    }
    Ok(())
}

/// DataMatrix маркировки начинается с 01 и 14 цифр GTIN. Возвращает возможные штрихкоды товара.
fn gtin_codes(code: &str) -> Vec<String> {
    let code = code.trim_start_matches(['\u{1d}', '\u{e8}']);
    let Some(gtin) = code.strip_prefix("01").and_then(|rest| rest.get(..14)) else {
        return vec![];
    };
    if code.len() < 18 || !gtin.bytes().all(|b| b.is_ascii_digit()) {
        return vec![];
    }
    let short = gtin.trim_start_matches('0');
    vec![gtin.into(), gtin[1..].into(), format!("{short:0>8}")]
}

impl Db {
    pub fn open(path: &Path) -> Res<Db> {
        let conn = Connection::open(path).map_err(sql)?;
        Db::prepare(conn)
    }

    pub fn memory() -> Res<Db> {
        Db::prepare(Connection::open_in_memory().map_err(sql)?)
    }

    fn prepare(conn: Connection) -> Res<Db> {
        // synchronous=FULL: пробитый чек не пропадёт, даже если выключат свет.
        conn.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL; PRAGMA foreign_keys=ON;").map_err(sql)?;
        conn.execute_batch(SCHEMA).map_err(sql)?;
        // Касса до категорий: столбца нет. Добавляем и забываем курсор каталога, чтобы следующий
        // обмен загрузил каталог целиком уже с категориями.
        let has_category = conn
            .prepare("SELECT 1 FROM pragma_table_info('products') WHERE name = 'category'")
            .and_then(|mut found| found.exists([]))
            .map_err(sql)?;
        if !has_category {
            conn.execute_batch("ALTER TABLE products ADD COLUMN category INTEGER NOT NULL DEFAULT 0; DELETE FROM settings WHERE key = 'cursor';")
                .map_err(sql)?;
        }
        conn.execute_batch(crate::receive::SCHEMA).map_err(sql)?;
        conn.execute_batch(crate::supply::SCHEMA).map_err(sql)?;
        let db = Db { conn };
        if db.get("device_uuid")?.is_none() {
            db.set("device_uuid", &uuid::Uuid::new_v4().to_string())?;
        }
        Ok(db)
    }

    // --- Настройки ---

    pub fn get(&self, key: &str) -> Res<Option<String>> {
        self.conn.query_row("SELECT value FROM settings WHERE key = ?", [key], |r| r.get(0)).optional().map_err(sql)
    }

    pub fn text(&self, key: &str) -> Res<String> {
        Ok(self.get(key)?.unwrap_or_default())
    }

    pub fn set(&self, key: &str, value: &str) -> Res<()> {
        self.conn
            .execute("INSERT INTO settings VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = ?2", [key, value])
            .map_err(sql)?;
        Ok(())
    }

    /// Смена сервера: забыть вход, место, каталог, остатки, смены, чеки, приходы и проверки
    /// поставок прежнего сервера. Остаются номер компьютера, настройки принтера и язык. Что ещё не
    /// отправлено, проверяет вызывающий (sync::change_server).
    pub fn forget_server(&mut self, server: &str) -> Res<()> {
        let tx = self.conn.transaction().map_err(sql)?;
        tx.execute_batch(
            "DELETE FROM sale_items; DELETE FROM sales; DELETE FROM shifts;
             DELETE FROM doc_lines; DELETE FROM docs; DELETE FROM supply_checks;
             DELETE FROM stock; DELETE FROM minimums; DELETE FROM warehouses; DELETE FROM barcodes; DELETE FROM products;
             DELETE FROM settings WHERE key NOT IN ('device_uuid', 'printer', 'language');",
        )
        .map_err(sql)?;
        tx.execute("INSERT INTO settings VALUES ('server', ?1)", [server]).map_err(sql)?;
        tx.commit().map_err(sql)
    }

    /// Копия всей базы рядом с ней (kassa-<что>-<время>.db). Делается перед сменой сервера:
    /// удалённые по согласию чеки можно достать из копии. Возвращает путь; база в памяти
    /// (тесты) не копируется.
    pub fn backup(&self, what: &str) -> Res<Option<std::path::PathBuf>> {
        let Some(file) = self.conn.path().filter(|p| !p.is_empty()) else {
            return Ok(None);
        };
        let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
        let copy = std::path::Path::new(file).with_file_name(format!("kassa-{what}-{stamp}.db"));
        self.conn.execute("VACUUM INTO ?1", [copy.to_string_lossy()]).map_err(sql)?;
        Ok(Some(copy))
    }

    // --- Каталог и остатки ---

    pub fn save_catalog(&mut self, rows: &[Value], cursor: &str) -> Res<()> {
        let tx = self.conn.transaction().map_err(sql)?;
        for p in rows {
            let text = |key: &str| p[key].as_str().unwrap_or_default().to_string();
            let id = p["id"].as_i64().ok_or_else(|| t!("Сервер прислал товар без номера"))?;
            let (name, sku) = (text("name"), text("sku"));
            // LOWER() в SQLite не знает кириллицу, поэтому строка поиска готовится здесь.
            let search = format!("{name} {sku}").to_lowercase();
            tx.execute(
                "INSERT OR REPLACE INTO products (id, name, search, sku, unit, whole, price, mxik, package_code, vat, is_marked, active, category)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                params![
                    id,
                    name,
                    search,
                    sku,
                    text("unit"),
                    p["whole"].as_bool().unwrap_or(true),
                    num::parse(&text("price"), MONEY)?,
                    text("mxik"),
                    text("package_code"),
                    p["vat"].as_i64().unwrap_or(0),
                    p["is_marked"].as_bool().unwrap_or(false),
                    p["active"].as_bool().unwrap_or(true),
                    p["category"].as_i64().unwrap_or(0)
                ],
            )
            .map_err(sql)?;
            tx.execute("DELETE FROM barcodes WHERE product = ?", [id]).map_err(sql)?;
            for code in p["barcodes"].as_array().into_iter().flatten().filter_map(Value::as_str) {
                tx.execute("INSERT OR REPLACE INTO barcodes VALUES (?, ?)", params![code, id]).map_err(sql)?;
            }
        }
        if !cursor.is_empty() {
            tx.execute("INSERT OR REPLACE INTO settings VALUES ('cursor', ?)", [cursor]).map_err(sql)?;
        }
        tx.commit().map_err(sql)
    }

    /// Сколько товаров знает компьютер, вместе со снятыми с продажи.
    pub fn products_count(&self) -> Res<i64> {
        self.conn.query_row("SELECT COUNT(*) FROM products", [], |r| r.get(0)).map_err(sql)
    }

    /// Оставляет только товары, которые есть на сервере. Чеки хранят название сами, история цела.
    pub fn keep_products(&mut self, seen: &HashSet<i64>) -> Res<()> {
        let tx = self.conn.transaction().map_err(sql)?;
        let gone: Vec<i64> = {
            let mut all = tx.prepare("SELECT id FROM products").map_err(sql)?;
            let ids = all.query_map([], |r| r.get(0)).map_err(sql)?.collect::<Result<Vec<i64>, _>>().map_err(sql)?;
            ids.into_iter().filter(|id| !seen.contains(id)).collect()
        };
        for id in gone {
            for query in [
                "DELETE FROM barcodes WHERE product = ?",
                "DELETE FROM stock WHERE product = ?",
                "DELETE FROM minimums WHERE product = ?",
                "DELETE FROM products WHERE id = ?",
            ] {
                tx.execute(query, [id]).map_err(sql)?;
            }
        }
        tx.commit().map_err(sql)
    }

    /// Остатки с сервера. Чеки, которых сервер ещё не видел, вычитаются сразу.
    pub fn save_stock(&mut self, data: &Value) -> Res<()> {
        let tx = self.conn.transaction().map_err(sql)?;
        tx.execute_batch("DELETE FROM stock; DELETE FROM warehouses; DELETE FROM minimums;").map_err(sql)?;
        {
            let mut insert = tx.prepare("INSERT INTO stock VALUES (?, ?, ?)").map_err(sql)?;
            let mut fill = |place: i64, map: &Value| -> Res<()> {
                for (id, qty) in map.as_object().into_iter().flatten() {
                    let id: i64 = id.parse().map_err(|_| t!("Неверный номер товара"))?;
                    let qty = num::parse(qty.as_str().unwrap_or_default(), QTY)?;
                    insert.execute([place, id, qty]).map_err(sql)?;
                }
                Ok(())
            };
            // «own»: остаток своего места (магазина или склада); старый сервер присылал «store».
            fill(STORE, if data["own"].is_object() { &data["own"] } else { &data["store"] })?;
            for w in data["warehouses"].as_array().into_iter().flatten() {
                let id = w["id"].as_i64().ok_or_else(|| t!("Неверный номер склада"))?;
                fill(id, &w["stock"])?;
            }
        }
        // Минимумы своего места. Старый сервер их не присылает: тогда минимум нигде не задан.
        for (id, qty) in data["minimums"].as_object().into_iter().flatten() {
            let id: i64 = id.parse().map_err(|_| t!("Неверный номер товара"))?;
            let qty = num::parse(qty.as_str().unwrap_or_default(), QTY)?;
            tx.execute("INSERT INTO minimums VALUES (?, ?)", [id, qty]).map_err(sql)?;
        }
        for w in data["warehouses"].as_array().into_iter().flatten() {
            tx.execute(
                "INSERT INTO warehouses VALUES (?, ?, ?)",
                params![w["id"].as_i64(), w["name"].as_str(), w["phone"].as_str().unwrap_or_default()],
            )
            .map_err(sql)?;
        }
        tx.execute(
            "INSERT INTO stock
             SELECT 0, i.product, SUM(CASE s.kind WHEN 'sale' THEN -i.qty ELSE i.qty END)
             FROM sale_items i JOIN sales s ON s.id = i.sale WHERE s.synced = 0 GROUP BY i.product
             ON CONFLICT(place, product) DO UPDATE SET qty = qty + excluded.qty",
            [],
        )
        .map_err(sql)?;
        tx.execute(crate::receive::QUEUED_STOCK, []).map_err(sql)?;
        tx.commit().map_err(sql)
    }

    /// Категории каталога целиком (сервер присылает их при каждом обмене).
    pub fn save_categories(&mut self, rows: &[Value]) -> Res<()> {
        let tx = self.conn.transaction().map_err(sql)?;
        tx.execute("DELETE FROM categories", []).map_err(sql)?;
        for c in rows {
            let (Some(id), Some(name)) = (c["id"].as_i64(), c["name"].as_str()) else { continue };
            tx.execute("INSERT OR REPLACE INTO categories VALUES (?, ?)", params![id, name]).map_err(sql)?;
        }
        tx.commit().map_err(sql)
    }

    /// Категории витрины: только те, где есть продаваемые товары, по алфавиту.
    pub fn categories(&self) -> Res<Vec<Category>> {
        let mut statement = self
            .conn
            .prepare("SELECT c.id, c.name FROM categories c WHERE EXISTS (SELECT 1 FROM products p WHERE p.category = c.id AND p.active = 1) ORDER BY c.name")
            .map_err(sql)?;
        let rows = statement.query_map([], |r| Ok(Category { id: r.get(0)?, name: r.get(1)? })).map_err(sql)?;
        rows.collect::<Result<_, _>>().map_err(sql)
    }

    /// Плитки витрины: продаваемые товары категории (None — все), по алфавиту, не больше 120.
    pub fn shelf(&self, category: Option<i64>) -> Res<Vec<Product>> {
        let filter = if category.is_some() { " AND p.category = ?1" } else { "" };
        let query = format!("{PRODUCT} WHERE p.active = 1{filter} ORDER BY p.name LIMIT 120");
        let mut statement = self.conn.prepare(&query).map_err(sql)?;
        let rows = match category {
            Some(id) => statement.query_map([id], product),
            None => statement.query_map([], product),
        }
        .map_err(sql)?;
        rows.collect::<Result<_, _>>().map_err(sql)
    }

    pub fn search(&self, text: &str) -> Res<Vec<Product>> {
        let text = text.trim().to_lowercase();
        let words: Vec<String> = text.split_whitespace().take(6).map(|w| format!("%{}%", w.replace(['%', '_'], ""))).collect();
        let filter = " AND p.search LIKE ?".repeat(words.len());
        let query = format!("{PRODUCT} WHERE p.active = 1{filter} ORDER BY p.name LIMIT 60");
        let mut statement = self.conn.prepare(&query).map_err(sql)?;
        let rows = statement.query_map(rusqlite::params_from_iter(words), product).map_err(sql)?;
        rows.collect::<Result<_, _>>().map_err(sql)
    }

    /// Товар по штрихкоду, артикулу или коду маркировки.
    pub fn scan(&self, code: &str) -> Res<Option<Found>> {
        let code = code.trim();
        let one = |condition: &str, value: &str| {
            self.conn
                .query_row(&format!("{PRODUCT} WHERE p.active = 1 AND {condition}"), [value], product)
                .optional()
                .map_err(sql)
        };
        let by_code = "p.id = (SELECT product FROM barcodes WHERE code = ?)";
        if let Some(product) = one(by_code, code)? {
            return Ok(Some(Found { product, mark: String::new() }));
        }
        for barcode in gtin_codes(code) {
            if let Some(product) = one(by_code, &barcode)? {
                return Ok(Some(Found { product, mark: code.to_string() }));
            }
        }
        if code.is_empty() {
            return Ok(None);
        }
        Ok(one("p.sku = ? COLLATE NOCASE", code)?.map(|product| Found { product, mark: String::new() }))
    }

    pub fn warehouses(&self) -> Res<Value> {
        let mut statement = self.conn.prepare("SELECT id, name, phone FROM warehouses ORDER BY name").map_err(sql)?;
        let rows = statement
            .query_map([], |r| {
                Ok(json!({"id": r.get::<_, i64>(0)?, "name": r.get::<_, String>(1)?, "phone": r.get::<_, String>(2)?}))
            })
            .map_err(sql)?;
        Ok(Value::Array(rows.collect::<Result<_, _>>().map_err(sql)?))
    }

    /// Что есть на складе и сколько этого же товара у нас.
    pub fn warehouse_goods(&self, warehouse: i64, text: &str) -> Res<Value> {
        let like = format!("%{}%", text.trim().to_lowercase().replace(['%', '_'], ""));
        let mut statement = self
            .conn
            .prepare(
                "SELECT p.id, p.name, p.unit, p.whole, w.qty, COALESCE(s.qty, 0) FROM stock w
                 JOIN products p ON p.id = w.product LEFT JOIN stock s ON s.product = p.id AND s.place = 0
                 WHERE w.place = ?1 AND w.qty > 0 AND p.active = 1
                   AND (p.search LIKE ?2 OR p.id = (SELECT product FROM barcodes WHERE code = ?3))
                 ORDER BY p.name LIMIT 300",
            )
            .map_err(sql)?;
        let rows = statement
            .query_map(params![warehouse, like, text.trim()], |r| {
                Ok(json!({
                    "id": r.get::<_, i64>(0)?, "name": r.get::<_, String>(1)?, "unit": r.get::<_, String>(2)?,
                    "whole": r.get::<_, bool>(3)?, "there": r.get::<_, i64>(4)?, "here": r.get::<_, i64>(5)?
                }))
            })
            .map_err(sql)?;
        Ok(Value::Array(rows.collect::<Result<_, _>>().map_err(sql)?))
    }

    // --- Смены ---

    fn shift_where(&self, condition: &str, value: &[&dyn rusqlite::ToSql]) -> Res<Option<Shift>> {
        let query = format!(
            "SELECT h.uuid, h.number, h.opened_at, h.opening_cash, h.closed_at, h.closing_cash,
               COUNT(s.id) FILTER (WHERE s.kind = 'sale'), COUNT(s.id) FILTER (WHERE s.kind = 'return'),
               COALESCE(SUM(s.cash) FILTER (WHERE s.kind = 'sale'), 0),
               COALESCE(SUM(s.card) FILTER (WHERE s.kind = 'sale'), 0),
               COALESCE(SUM(s.cash) FILTER (WHERE s.kind = 'return'), 0),
               COALESCE(SUM(s.card) FILTER (WHERE s.kind = 'return'), 0)
             FROM shifts h LEFT JOIN sales s ON s.shift = h.uuid WHERE {condition} GROUP BY h.uuid"
        );
        self.conn
            .query_row(&query, value, |r| {
                let (opening_cash, cash_sales, cash_returns) = (r.get::<_, i64>(3)?, r.get::<_, i64>(8)?, r.get::<_, i64>(10)?);
                Ok(Shift {
                    uuid: r.get(0)?,
                    number: r.get(1)?,
                    opened_at: r.get(2)?,
                    opening_cash,
                    closed_at: r.get(4)?,
                    closing_cash: r.get(5)?,
                    sales: r.get(6)?,
                    returns: r.get(7)?,
                    cash_sales,
                    card_sales: r.get(9)?,
                    cash_returns,
                    card_returns: r.get(11)?,
                    expected_cash: opening_cash + cash_sales - cash_returns,
                })
            })
            .optional()
            .map_err(sql)
    }

    pub fn current_shift(&self) -> Res<Option<Shift>> {
        self.shift_where("h.closed_at IS NULL", &[])
    }

    /// Сколько наличных насчитали при закрытии прошлой смены: с этого обычно начинается следующая.
    pub fn last_closing_cash(&self) -> Res<i64> {
        let cash: Option<i64> = self
            .conn
            .query_row("SELECT closing_cash FROM shifts WHERE closed_at IS NOT NULL ORDER BY number DESC LIMIT 1", [], |r| {
                r.get(0)
            })
            .optional()
            .map_err(|e| e.to_string())?
            .flatten();
        Ok(cash.unwrap_or(0))
    }

    fn need_shift(&self) -> Res<Shift> {
        self.current_shift()?.ok_or_else(|| t!("Сначала откройте смену"))
    }

    pub fn open_shift(&self, cash: i64) -> Res<Shift> {
        if cash < 0 {
            return Err(t!("Сумма не может быть отрицательной"));
        }
        if self.current_shift()?.is_some() {
            return Err(t!("Смена уже открыта"));
        }
        self.conn
            .execute(
                "INSERT INTO shifts (uuid, number, opened_at, opening_cash)
                 SELECT ?, COALESCE(MAX(number), 0) + 1, ?, ? FROM shifts",
                params![uuid::Uuid::new_v4().to_string(), now(), cash],
            )
            .map_err(sql)?;
        self.need_shift()
    }

    pub fn close_shift(&self, cash: i64) -> Res<Shift> {
        if cash < 0 {
            return Err(t!("Сумма не может быть отрицательной"));
        }
        let shift = self.need_shift()?;
        self.conn
            .execute(
                "UPDATE shifts SET closed_at = ?, closing_cash = ?, synced = 0 WHERE uuid = ?",
                params![now(), cash, shift.uuid],
            )
            .map_err(sql)?;
        self.shift_where("h.uuid = ?", &[&shift.uuid])?.ok_or_else(|| t!("Смена не найдена"))
    }

    // --- Чеки ---

    pub fn sell(&mut self, cart: &Cart, fiscal: &dyn FiscalDriver) -> Res<Receipt> {
        let shift = self.need_shift()?;
        if cart.lines.is_empty() {
            return Err(t!("В чеке нет товаров"));
        }
        let mut items: Vec<Item> = vec![];
        for (line, pos) in cart.lines.iter().zip(1..) {
            let p = self
                .conn
                .query_row(&format!("{PRODUCT} WHERE p.active = 1 AND p.id = ?"), [line.product], product)
                .optional()
                .map_err(sql)?
                .ok_or_else(|| t!("Товар сняли с продажи, уберите его из чека"))?;
            check_qty(&p.name, &p.unit, p.whole, line.qty)?;
            if p.is_marked && (line.mark.is_empty() || line.qty != 1000) {
                return Err(t!("«{name}»: отсканируйте код маркировки с каждой штуки", name = p.name));
            }
            if !line.mark.is_empty() && items.iter().any(|i| i.mark == line.mark) {
                return Err(t!("«{name}»: этот код маркировки уже в чеке", name = p.name));
            }
            items.push(Item {
                pos,
                origin_pos: None,
                product: p.id,
                name: p.name,
                unit: p.unit,
                qty: line.qty,
                price: p.price,
                total: num::line_total(p.price, line.qty),
                mark: line.mark.clone(),
                returnable: line.qty,
            });
        }
        let gross: Vec<i64> = items.iter().map(|i| i.total).collect();
        let sum: i64 = gross.iter().sum();
        if cart.discount < 0 || cart.discount > sum {
            return Err(t!("Скидка больше суммы чека"));
        }
        for (item, part) in items.iter_mut().zip(num::spread_discount(&gross, cart.discount)) {
            item.total -= part;
        }
        let total = sum - cart.discount;
        if total != cart.expected_total {
            return Err(t!("Цены обновились. Проверьте чек и примите оплату ещё раз"));
        }
        if cart.card < 0 || cart.card > total {
            return Err(t!("По карте нельзя принять больше суммы чека"));
        }
        let cash = total - cart.card;
        if cart.given < cash {
            return Err(t!("Не хватает {sum} сум", sum = num::pretty(cash - cart.given, MONEY)));
        }
        let given = if cash == 0 { 0 } else { cart.given };
        self.save("sale", None, shift.uuid, items, cart.discount, cash, cart.card, given, fiscal)
    }

    pub fn refund(&mut self, origin: &str, lines: &[RefundLine], to_card: bool, fiscal: &dyn FiscalDriver) -> Res<Receipt> {
        let shift = self.need_shift()?;
        let sale = self.receipt(origin)?;
        if sale.kind != "sale" {
            return Err(t!("Вернуть можно только продажу"));
        }
        let mut items: Vec<Item> = vec![];
        for line in lines.iter().filter(|l| l.qty != 0) {
            let from = sale.items.iter().find(|i| i.pos == line.pos).ok_or_else(|| t!("В чеке нет такой строки"))?;
            if items.iter().any(|i| i.origin_pos == Some(line.pos)) {
                return Err(t!("Строка указана дважды"));
            }
            let whole: bool = from.qty % 1000 == 0
                && self
                    .conn
                    .query_row("SELECT whole FROM products WHERE id = ?", [from.product], |r| r.get(0))
                    .optional()
                    .map_err(sql)?
                    .unwrap_or(false);
            check_qty(&from.name, &from.unit, whole, line.qty)?;
            if line.qty > from.returnable {
                return Err(t!(
                    "«{name}»: можно вернуть не больше {qty}",
                    name = from.name,
                    qty = num::pretty(from.returnable, QTY)
                ));
            }
            let returned: i64 = self
                .conn
                .query_row(
                    "SELECT COALESCE(SUM(i.total), 0) FROM sale_items i JOIN sales s ON s.id = i.sale
                     WHERE s.origin = ? AND i.origin_pos = ?",
                    params![origin, line.pos],
                    |r| r.get(0),
                )
                .map_err(sql)?;
            // Последний возврат по строке забирает весь остаток суммы, чтобы округления не накапливались.
            let total = if line.qty == from.returnable {
                from.total - returned
            } else {
                (from.total as i128 * line.qty as i128 / from.qty as i128) as i64
            };
            items.push(Item {
                pos: items.len() as i64 + 1,
                origin_pos: Some(line.pos),
                qty: line.qty,
                total: total.min(num::line_total(from.price, line.qty)),
                returnable: 0,
                ..from.clone()
            });
        }
        if items.is_empty() {
            return Err(t!("Выберите, что возвращают"));
        }
        let total: i64 = items.iter().map(|i| i.total).sum();
        let discount = items.iter().map(|i| num::line_total(i.price, i.qty)).sum::<i64>() - total;
        let (cash, card) = if to_card { (0, total) } else { (total, 0) };
        if cash > shift.expected_cash {
            return Err(t!("В кассе только {sum} сум наличными", sum = num::pretty(shift.expected_cash, MONEY)));
        }
        self.save("return", Some(origin.into()), shift.uuid, items, discount, cash, card, cash, fiscal)
    }

    #[allow(clippy::too_many_arguments)]
    fn save(
        &mut self, kind: &str, origin: Option<String>, shift: String, items: Vec<Item>, discount: i64, cash: i64, card: i64,
        given: i64, fiscal: &dyn FiscalDriver,
    ) -> Res<Receipt> {
        let number: i64 = self.conn.query_row("SELECT COALESCE(MAX(number), 0) + 1 FROM sales", [], |r| r.get(0)).map_err(sql)?;
        let mut receipt = Receipt {
            uuid: uuid::Uuid::new_v4().to_string(),
            shift,
            kind: kind.into(),
            origin,
            number,
            sold_at: now(),
            cashier: self.text("cashier")?,
            total: cash + card,
            discount,
            cash,
            card,
            given,
            fiscal: None,
            synced: false,
            error: None,
            items,
        };
        receipt.fiscal = fiscal.register(&receipt)?;
        let mark = receipt.fiscal.as_ref().map(|f| serde_json::to_string(f).unwrap_or_default());
        let tx = self.conn.transaction().map_err(sql)?;
        tx.execute(
            "INSERT INTO sales (uuid, shift, kind, origin, number, sold_at, cashier, total, discount, cash, card, given, fiscal)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            params![
                receipt.uuid,
                receipt.shift,
                receipt.kind,
                receipt.origin,
                number,
                receipt.sold_at,
                receipt.cashier,
                receipt.total,
                discount,
                cash,
                card,
                given,
                mark
            ],
        )
        .map_err(sql)?;
        let id = tx.last_insert_rowid();
        for i in &receipt.items {
            tx.execute(
                "INSERT INTO sale_items VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                params![id, i.pos, i.origin_pos, i.product, i.name, i.unit, i.qty, i.price, i.total, i.mark],
            )
            .map_err(sql)?;
            let delta = if kind == "sale" { -i.qty } else { i.qty };
            tx.execute(
                "INSERT INTO stock VALUES (0, ?1, ?2) ON CONFLICT(place, product) DO UPDATE SET qty = qty + ?2",
                [i.product, delta],
            )
            .map_err(sql)?;
        }
        tx.commit().map_err(sql)?;
        Ok(receipt)
    }

    pub fn receipt(&self, uuid: &str) -> Res<Receipt> {
        let (id, mut receipt) = self
            .conn
            .query_row(
                "SELECT id, uuid, shift, kind, origin, number, sold_at, cashier, total, discount, cash, card, given,
                 fiscal, synced, error FROM sales WHERE uuid = ?",
                [uuid],
                |r| {
                    let fiscal: Option<String> = r.get(13)?;
                    Ok((
                        r.get::<_, i64>(0)?,
                        Receipt {
                            uuid: r.get(1)?,
                            shift: r.get(2)?,
                            kind: r.get(3)?,
                            origin: r.get(4)?,
                            number: r.get(5)?,
                            sold_at: r.get(6)?,
                            cashier: r.get(7)?,
                            total: r.get(8)?,
                            discount: r.get(9)?,
                            cash: r.get(10)?,
                            card: r.get(11)?,
                            given: r.get(12)?,
                            fiscal: fiscal.and_then(|f| serde_json::from_str(&f).ok()),
                            synced: r.get(14)?,
                            error: r.get(15)?,
                            items: vec![],
                        },
                    ))
                },
            )
            .optional()
            .map_err(sql)?
            .ok_or_else(|| t!("Чек не найден"))?;
        let mut statement = self
            .conn
            .prepare(
                "SELECT pos, origin_pos, product, name, unit, qty, price, total, mark,
                   qty - COALESCE((SELECT SUM(b.qty) FROM sale_items b JOIN sales r ON r.id = b.sale
                                   WHERE r.origin = ?2 AND b.origin_pos = sale_items.pos), 0)
                 FROM sale_items WHERE sale = ?1 ORDER BY pos",
            )
            .map_err(sql)?;
        let items = statement
            .query_map(params![id, uuid], |r| {
                Ok(Item {
                    pos: r.get(0)?,
                    origin_pos: r.get(1)?,
                    product: r.get(2)?,
                    name: r.get(3)?,
                    unit: r.get(4)?,
                    qty: r.get(5)?,
                    price: r.get(6)?,
                    total: r.get(7)?,
                    mark: r.get(8)?,
                    returnable: r.get(9)?,
                })
            })
            .map_err(sql)?;
        receipt.items = items.collect::<Result<_, _>>().map_err(sql)?;
        Ok(receipt)
    }

    fn receipts(&self, tail: &str, value: &[&dyn rusqlite::ToSql]) -> Res<Vec<Receipt>> {
        let mut statement = self.conn.prepare(&format!("SELECT uuid FROM sales {tail}")).map_err(sql)?;
        let ids: Vec<String> = statement.query_map(value, |r| r.get(0)).map_err(sql)?.collect::<Result<_, _>>().map_err(sql)?;
        ids.iter().map(|id| self.receipt(id)).collect()
    }

    /// Последние чеки или чек с указанным номером.
    pub fn history(&self, number: Option<i64>) -> Res<Vec<Receipt>> {
        match number {
            Some(n) => self.receipts("WHERE number = ? ORDER BY id DESC", &[&n]),
            None => self.receipts("ORDER BY id DESC LIMIT 100", &[]),
        }
    }

    // --- Отправка на сервер ---

    /// Чеки, которые сервер не принял, повторяются только по просьбе кассира.
    pub fn outbox(&self, retry: bool) -> Res<(Vec<Value>, Vec<Receipt>)> {
        let mut statement = self
            .conn
            .prepare("SELECT uuid, number, opened_at, opening_cash, closed_at, closing_cash FROM shifts WHERE synced = 0 ORDER BY number LIMIT 100")
            .map_err(sql)?;
        let shifts = statement
            .query_map([], |r| {
                let closing: Option<i64> = r.get(5)?;
                Ok(json!({
                    "uuid": r.get::<_, String>(0)?, "number": r.get::<_, i64>(1)?, "opened_at": r.get::<_, String>(2)?,
                    "opening_cash": num::plain(r.get(3)?, MONEY), "closed_at": r.get::<_, Option<String>>(4)?,
                    "closing_cash": closing.map(|c| num::plain(c, MONEY)),
                }))
            })
            .map_err(sql)?
            .collect::<Result<_, _>>()
            .map_err(sql)?;
        let only_new = if retry { "" } else { "AND error IS NULL" };
        Ok((shifts, self.receipts(&format!("WHERE synced = 0 {only_new} ORDER BY id LIMIT 100"), &[])?))
    }

    pub fn mark_sent(&mut self, shifts: &[Value], answer: &Value) -> Res<()> {
        let tx = self.conn.transaction().map_err(sql)?;
        for (uuid, problem) in answer["shifts"].as_object().into_iter().flatten() {
            // Смену могли закрыть, пока шёл запрос: тогда её нужно отправить ещё раз.
            let sent = shifts.iter().find(|s| s["uuid"] == uuid.as_str());
            let closed = sent.and_then(|s| s["closed_at"].as_str());
            if problem.is_null() {
                tx.execute("UPDATE shifts SET synced = 1 WHERE uuid = ? AND closed_at IS ?", params![uuid, closed])
                    .map_err(sql)?;
            }
        }
        for (uuid, problem) in answer["sales"].as_object().into_iter().flatten() {
            tx.execute(
                "UPDATE sales SET synced = ?, error = ? WHERE uuid = ?",
                params![problem.is_null(), problem.as_str(), uuid],
            )
            .map_err(sql)?;
        }
        tx.commit().map_err(sql)
    }

    /// (ещё не отправлено, сервер не принял)
    pub fn unsent(&self) -> Res<(i64, i64)> {
        self.conn
            .query_row("SELECT COUNT(*), COUNT(error) FROM sales WHERE synced = 0", [], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(sql)
    }

    pub fn unsent_shifts(&self) -> Res<i64> {
        self.conn.query_row("SELECT COUNT(*) FROM shifts WHERE synced = 0", [], |r| r.get(0)).map_err(sql)
    }

    /// Закрытые смены, которые сервер ещё не получил (открытая считается отдельно).
    pub fn unsent_closed_shifts(&self) -> Res<i64> {
        self.conn
            .query_row("SELECT COUNT(*) FROM shifts WHERE synced = 0 AND closed_at IS NOT NULL", [], |r| r.get(0))
            .map_err(sql)
    }
}

pub fn receipt_json(r: &Receipt) -> Value {
    json!({
        "uuid": r.uuid, "shift": r.shift, "kind": r.kind, "origin": r.origin, "number": r.number, "sold_at": r.sold_at,
        "total": num::plain(r.total, MONEY), "paid_cash": num::plain(r.cash, MONEY), "paid_card": num::plain(r.card, MONEY),
        "fiscal": r.fiscal,
        "items": r.items.iter().map(|i| json!({
            "product": i.product, "name": i.name, "qty": num::plain(i.qty, QTY), "price": num::plain(i.price, MONEY),
            "total": num::plain(i.total, MONEY), "mark_code": i.mark,
        })).collect::<Vec<_>>(),
    })
}

/// {товар: количество} в формате сервера.
pub fn quantities(map: &HashMap<String, i64>) -> Value {
    map.iter().map(|(k, v)| (k.clone(), Value::from(num::plain(*v, QTY)))).collect::<serde_json::Map<_, _>>().into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fiscal::NoFiscal;

    fn shop() -> Db {
        let mut db = Db::memory().unwrap();
        let goods = json!([
            {"id": 1, "name": "Чай Зелёный", "sku": "T-1", "unit": "шт", "whole": true, "price": "15000.00",
             "barcodes": ["4780000000017"], "active": true},
            {"id": 2, "name": "Сахар", "sku": "", "unit": "кг", "whole": false, "price": "13333.00", "barcodes": [], "active": true},
            {"id": 3, "name": "Вода", "sku": "", "unit": "шт", "whole": true, "price": "4000.00", "is_marked": true,
             "barcodes": ["4780000000024"], "active": true},
        ]);
        db.save_catalog(goods.as_array().unwrap(), "c1").unwrap();
        db.save_stock(&json!({"store": {"1": "10.000"}, "warehouses": [{"id": 7, "name": "Склад", "stock": {"1": "50.000"}}]}))
            .unwrap();
        db
    }

    fn cart(lines: &[(i64, i64)], total: i64) -> Cart {
        Cart {
            lines: lines.iter().map(|(p, q)| CartLine { product: *p, qty: *q, mark: String::new() }).collect(),
            discount: 0,
            card: 0,
            given: total,
            expected_total: total,
        }
    }

    fn stock_of(db: &Db, id: i64) -> i64 {
        db.search("").unwrap().into_iter().find(|p| p.id == id).unwrap().stock
    }

    #[test]
    fn finds_by_cyrillic_barcode_sku_and_marking() {
        let db = shop();
        assert_eq!(db.search("зЕЛён чай").unwrap().len(), 1);
        assert_eq!(db.scan("4780000000017\r\n").unwrap().unwrap().product.id, 1);
        assert_eq!(db.scan("t-1").unwrap().unwrap().product.id, 1);
        let found = db.scan("010478000000002421abcDEF123").unwrap().unwrap();
        assert_eq!((found.product.id, found.mark.as_str()), (3, "010478000000002421abcDEF123"));
        assert!(db.scan("").unwrap().is_none() && db.scan("999").unwrap().is_none());
    }

    #[test]
    fn needs_shift_money_and_fresh_prices() {
        let mut db = shop();
        assert!(db.sell(&cart(&[(1, 1000)], 1_500_000), &NoFiscal).unwrap_err().contains("смену"));
        db.open_shift(0).unwrap();
        assert!(db.sell(&cart(&[(1, 1000)], 1_400_000), &NoFiscal).unwrap_err().contains("Цены"));
        assert!(db.sell(&cart(&[(1, 1500)], 2_250_000), &NoFiscal).unwrap_err().contains("целыми"));
        let mut short = cart(&[(1, 1000)], 1_500_000);
        short.given = 1_000_000;
        assert!(db.sell(&short, &NoFiscal).unwrap_err().contains("5 000"));
        assert_eq!(stock_of(&db, 1), 10_000);
    }

    #[test]
    fn marked_goods_need_their_own_code() {
        let mut db = shop();
        db.open_shift(0).unwrap();
        assert!(db.sell(&cart(&[(3, 1000)], 400_000), &NoFiscal).is_err());
        let mut two = cart(&[(3, 1000), (3, 1000)], 800_000);
        two.lines[0].mark = "A".into();
        two.lines[1].mark = "A".into();
        assert!(db.sell(&two, &NoFiscal).unwrap_err().contains("уже в чеке"));
        two.lines[1].mark = "B".into();
        db.sell(&two, &NoFiscal).unwrap();
    }

    #[test]
    fn new_shift_starts_from_cash_counted_at_last_close() {
        let db = Db::memory().unwrap();
        assert_eq!(db.last_closing_cash().unwrap(), 0);
        db.open_shift(10_000_000).unwrap();
        db.close_shift(25_050_000).unwrap();
        assert_eq!(db.last_closing_cash().unwrap(), 25_050_000);
        // Открытая смена не меняет подсказку, пока её не закроют.
        db.open_shift(25_050_000).unwrap();
        assert_eq!(db.last_closing_cash().unwrap(), 25_050_000);
    }

    #[test]
    fn partial_refunds_add_up_to_exactly_what_was_paid() {
        let mut db = shop();
        db.open_shift(0).unwrap();
        let mut c = cart(&[(1, 3000), (2, 1250)], 0);
        let gross = 4_500_000 + num::line_total(1_333_300, 1250);
        (c.discount, c.expected_total) = (100_001, gross - 100_001);
        (c.given, c.card) = (gross, 0);
        let sale = db.sell(&c, &NoFiscal).unwrap();
        assert_eq!(sale.items.iter().map(|i| i.total).sum::<i64>(), sale.total);
        let mut back = 0;
        for lines in [vec![(1, 1000)], vec![(1, 1000), (2, 333)], vec![(1, 1000)], vec![(2, 917)]] {
            let lines: Vec<_> = lines.into_iter().map(|(pos, qty)| RefundLine { pos, qty }).collect();
            back += db.refund(&sale.uuid, &lines, false, &NoFiscal).unwrap().total;
        }
        assert_eq!(back, sale.total);
        assert!(db.refund(&sale.uuid, &[RefundLine { pos: 1, qty: 1000 }], false, &NoFiscal).is_err());
        assert_eq!(stock_of(&db, 1), 10_000);
        let shift = db.close_shift(0).unwrap();
        assert_eq!((shift.sales, shift.returns, shift.expected_cash), (1, 4, 0));
    }

    #[test]
    fn server_stock_does_not_forget_unsent_sales() {
        let mut db = shop();
        db.open_shift(0).unwrap();
        let sale = db.sell(&cart(&[(1, 2000)], 3_000_000), &NoFiscal).unwrap();
        db.save_stock(&json!({"store": {"1": "10.000"}, "warehouses": []})).unwrap();
        assert_eq!(stock_of(&db, 1), 8_000);
        db.mark_sent(&[], &json!({"shifts": {}, "sales": {sale.uuid.clone(): null}})).unwrap();
        db.save_stock(&json!({"store": {"1": "8.000"}, "warehouses": []})).unwrap();
        assert_eq!(stock_of(&db, 1), 8_000);
    }

    /// Касса, которая работала на прежнем сервере: вход, место, принтер, курсор каталога.
    fn bound(db: &Db) {
        for (key, value) in [
            ("server", "http://localhost:8010"),
            ("store_id", "5"),
            ("store", "Магазин Чиланзар"),
            ("role", "store"),
            ("cashier", "Кассир"),
            ("device", "Касса 1"),
            ("cursor", "c1"),
            ("printer", r#"{"kind":"network","target":"192.168.1.50"}"#),
        ] {
            db.set(key, value).unwrap();
        }
    }

    #[test]
    fn changing_server_keeps_unsent_sales_unless_told_to_drop_them() {
        let mut db = shop();
        bound(&db);
        let device = db.text("device_uuid").unwrap();
        db.open_shift(0).unwrap();
        db.sell(&cart(&[(1, 2000)], 3_000_000), &NoFiscal).unwrap();
        let db = std::sync::Mutex::new(db);
        let online = |_: &str| true;
        let change = |server: &str, force: bool| crate::sync::change_server(&db, server, force, online);
        // Без https интернет-адрес не принимается, тот же адрес тоже, и ничего не удаляется.
        assert!(change("http://ombor.mintora.uz", true).is_err());
        assert_eq!(change("localhost:8010", true), Err("Касса уже работает с этим сервером".to_string()));
        // Сервер по адресу не отвечает: касса остаётся как была.
        assert!(
            crate::sync::change_server(&db, "https://ombor.mintora.uz", true, |_| false).unwrap_err().contains("не отвечает")
        );
        // Открытая смена и неотправленный чек: без согласия не удаляются.
        assert!(change("https://ombor.mintora.uz", false).unwrap_err().contains("закройте смену"));
        crate::sync::lock(&db).close_shift(3_000_000).unwrap();
        assert!(change("https://ombor.mintora.uz", false).unwrap_err().contains("неотправленные"));
        assert_eq!(crate::sync::lock(&db).unsent().unwrap().0, 1);
        assert_eq!(change("ombor.mintora.uz", true), Ok("https://ombor.mintora.uz".to_string()));
        let db = crate::sync::lock(&db);
        assert_eq!(db.text("server").unwrap(), "https://ombor.mintora.uz");
        // Номер компьютера и принтер остаются, всё от прежнего сервера уходит.
        assert_eq!(db.text("device_uuid").unwrap(), device);
        assert!(db.text("printer").unwrap().contains("192.168.1.50"));
        for key in ["store_id", "store", "role", "cashier", "device", "cursor", "token"] {
            assert_eq!(db.text(key).unwrap(), "", "{key}");
        }
        assert!(db.search("").unwrap().is_empty());
        assert_eq!((db.unsent().unwrap().0, db.unsent_shifts().unwrap()), (0, 0));
        assert!(db.current_shift().unwrap().is_none());
    }

    #[test]
    fn shelf_follows_categories_from_the_server() {
        let mut db = shop();
        let goods = json!([
            {"id": 1, "name": "Чай Зелёный", "sku": "T-1", "unit": "шт", "whole": true, "price": "15000.00", "barcodes": [], "active": true, "category": 7},
            {"id": 2, "name": "Сахар", "sku": "", "unit": "кг", "whole": false, "price": "13333.00", "barcodes": [], "active": true, "category": 8},
            {"id": 3, "name": "Вода", "sku": "", "unit": "шт", "whole": true, "price": "4000.00", "barcodes": [], "active": true, "category": 7},
        ]);
        db.save_catalog(goods.as_array().unwrap(), "c2").unwrap();
        db.save_categories(json!([{"id": 7, "name": "Напитки"}, {"id": 8, "name": "Бакалея"}, {"id": 9, "name": "Пусто"}]).as_array().unwrap()).unwrap();
        // Пустая категория на витрине не нужна; порядок — по алфавиту.
        let names: Vec<String> = db.categories().unwrap().into_iter().map(|c| c.name).collect();
        assert_eq!(names, ["Бакалея", "Напитки"]);
        let drinks: Vec<String> = db.shelf(Some(7)).unwrap().into_iter().map(|p| p.name).collect();
        assert_eq!(drinks, ["Вода", "Чай Зелёный"]);
        assert_eq!(db.shelf(None).unwrap().len(), 3);
        // Переименование категории приходит со следующим обменом целиком.
        db.save_categories(json!([{"id": 7, "name": "Вода и чай"}, {"id": 8, "name": "Бакалея"}]).as_array().unwrap()).unwrap();
        assert_eq!(db.categories().unwrap()[1].name, "Вода и чай");
    }

    #[test]
    fn old_base_gets_categories_and_reloads_the_catalog() {
        let dir = std::env::temp_dir().join(format!("kassa-old-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("kassa.db");
        {
            // База кассы до категорий: products без столбца category, каталог уже загружен.
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch("CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
                CREATE TABLE products (id INTEGER PRIMARY KEY, name TEXT NOT NULL, search TEXT NOT NULL, sku TEXT NOT NULL, unit TEXT NOT NULL,
                  whole INTEGER NOT NULL, price INTEGER NOT NULL, mxik TEXT NOT NULL, package_code TEXT NOT NULL,
                  vat INTEGER NOT NULL, is_marked INTEGER NOT NULL, active INTEGER NOT NULL);
                INSERT INTO products VALUES (1, 'Чай', 'чай', '', 'шт', 1, 1500000, '', '', 0, 0, 1);
                INSERT INTO settings VALUES ('cursor', 'c9');").unwrap();
        }
        let db = Db::open(&path).unwrap();
        assert_eq!(db.text("cursor").unwrap(), "", "каталог загрузится заново, уже с категориями");
        assert_eq!(db.shelf(None).unwrap()[0].category, 0);
        drop(db);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn open_shift_can_be_dropped_when_the_old_server_is_gone() {
        let db = shop();
        bound(&db);
        db.open_shift(0).unwrap();
        let db = std::sync::Mutex::new(db);
        let pending = crate::sync::pending(&crate::sync::lock(&db)).unwrap();
        assert_eq!((pending.shift, pending.lost()), (true, 1));
        assert!(crate::sync::change_server(&db, "https://ombor.mintora.uz", true, |_| true).is_ok());
        assert!(crate::sync::lock(&db).current_shift().unwrap().is_none());
    }

    #[test]
    fn refused_warehouse_receipts_count_as_unsent() {
        let mut db = shop();
        bound(&db);
        db.draft_add(1, 2000).unwrap();
        let uuid = db.draft_post().unwrap();
        db.doc_refused(&uuid, "Товар не найден.").unwrap();
        let db = std::sync::Mutex::new(db);
        assert_eq!(crate::sync::pending(&crate::sync::lock(&db)).unwrap().docs, 1);
        assert!(crate::sync::change_server(&db, "https://ombor.mintora.uz", false, |_| true).is_err());
    }

    #[test]
    fn changing_server_after_everything_is_sent_needs_no_confirmation() {
        let mut db = shop();
        bound(&db);
        db.open_shift(0).unwrap();
        let sale = db.sell(&cart(&[(1, 1000)], 1_500_000), &NoFiscal).unwrap();
        db.close_shift(1_500_000).unwrap();
        let (shifts, _) = db.outbox(false).unwrap();
        let uuid = shifts[0]["uuid"].as_str().unwrap().to_string();
        db.mark_sent(&shifts, &json!({"shifts": {uuid: null}, "sales": {sale.uuid.clone(): null}})).unwrap();
        db.draft_add(1, 2000).unwrap();
        db.set("language", "uz-Cyrl").unwrap();
        let db = std::sync::Mutex::new(db);
        let pending = crate::sync::pending(&crate::sync::lock(&db)).unwrap();
        assert_eq!((pending.shift, pending.lost(), pending.draft), (false, 0, 1));
        assert!(crate::sync::change_server(&db, "192.168.1.10:8010", false, |_| true).is_ok());
        let db = crate::sync::lock(&db);
        assert_eq!(db.text("server").unwrap(), "http://192.168.1.10:8010");
        assert_eq!(db.draft_lines().unwrap(), 0);
        // Язык — настройка этого компьютера, а не прежнего сервера.
        assert_eq!(db.text("language").unwrap(), "uz-Cyrl");
    }

    #[test]
    fn shift_closed_during_sync_is_sent_again() {
        let mut db = shop();
        db.open_shift(0).unwrap();
        let (shifts, _) = db.outbox(false).unwrap();
        db.close_shift(0).unwrap();
        let uuid = shifts[0]["uuid"].as_str().unwrap().to_string();
        db.mark_sent(&shifts, &json!({"shifts": {uuid: null}, "sales": {}})).unwrap();
        assert_eq!(db.unsent_shifts().unwrap(), 1);
    }
}
