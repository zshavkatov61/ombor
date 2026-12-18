//! Все операции, меняющие остатки (stock/services.py).
//!
//! Правила:
//! * остаток меняется только через [`move_stock`], вместе с записью в журнал движений;
//! * документ и остатки блокируются в одной транзакции, строки остатков всегда в порядке
//!   product_id, чтобы параллельные документы не попали во взаимоблокировку;
//! * уйти в минус может только продажа (касса работает без интернета, и чек уже пробит) и склад,
//!   с которого приехало лишнее: товар физически уже уехал оттуда;
//!
//! Каждая операция выполняется в `conn.transaction()`: внутри открытой вызывающим транзакции
//! это точка сохранения, как @transaction.atomic. Ошибка откатывает всю операцию.

use std::collections::{BTreeMap, HashMap, HashSet};

use diesel::dsl::{exists, sql};
use diesel::expression::SqlLiteral;
use diesel::prelude::*;
use diesel::sql_types::{Bool, Numeric};
use rust_decimal::Decimal;
use serde::Serialize;
use serde_json::{Map, Value};
use uuid::Uuid;

use crate::domain::access::can_act_for;
use crate::domain::py;
use crate::error::{AppError, AppResult, op};
use crate::events;
use crate::models::{
    Adjustment, Location, Product, Receipt, Stock, Supplier, Transfer, TransferItem, User, adjustment_kind, movement_kind, role,
    transfer_problem, transfer_settled, transfer_status,
};
use crate::num::{self, Parsed};
use crate::schema::{
    catalog_barcode, catalog_product, companies_location, companies_location_warehouses as links, sales_saleitem,
    stock_adjustment, stock_adjustmentitem, stock_counter, stock_minimum, stock_movement, stock_receipt, stock_receiptitem,
    stock_stock, stock_supplier, stock_transfer, stock_transferitem, users_user,
};
use crate::time::{self, Moment};

pub const MAX_LINES: usize = 500;

/// Количества по строкам документа: {id строки: количество}. Ключи строками, как в JSON и форме.
pub type Quantities = Map<String, Value>;

/// Строка документа после проверки.
#[derive(Debug, Clone)]
pub struct Line {
    pub product: Product,
    pub qty: Decimal,
    pub cost: Decimal,
}

/// Число, которое принял бы Decimal в Python.
enum Amount {
    Exact(Decimal),
    /// Значащих цифр больше, чем помещается в Decimal Rust: здесь цифры обрезаны,
    /// настоящее значение не ноль и по модулю чуть больше.
    Inexact(Decimal),
    /// По модулю больше 10^20.
    Huge {
        negative: bool,
    },
}

/// Ноль без знака: «-0» из формы не должен попасть в базу или сравнение как минус.
fn unsigned_zero(mut value: Decimal) -> Decimal {
    if value.is_zero() {
        value.set_sign_positive(true);
    }
    value
}

fn parse_decimal(value: &Value, what: &str) -> AppResult<Amount> {
    match num::parse_value(value) {
        Parsed::Number(number) => Ok(Amount::Exact(number)),
        Parsed::Inexact(number) => Ok(Amount::Inexact(number)),
        Parsed::TooBig { negative } => Ok(Amount::Huge { negative }),
        Parsed::Invalid => op(format!("{what}: нужно число.")),
    }
}

/// Количество товара: больше нуля (или ноль при allow_zero), не больше 9 999 999, три знака
/// после запятой, у штучного товара целое. Возвращается с тремя знаками.
pub fn parse_qty(value: &Value, product: &Product, allow_zero: bool) -> AppResult<Decimal> {
    let name = &product.name;
    let amount = parse_decimal(value, &format!("Количество «{name}»"))?;
    let not_positive = || AppError::Op(format!("Количество «{name}» должно быть больше нуля."));
    let too_big = || AppError::Op(format!("Количество «{name}» слишком большое."));
    let too_precise = || AppError::Op(format!("Количество «{name}»: не больше трёх знаков после запятой."));
    let qty = match amount {
        Amount::Huge { negative: true } => return Err(not_positive()),
        Amount::Huge { negative: false } => return Err(too_big()),
        Amount::Inexact(cut) if cut.is_sign_negative() => return Err(not_positive()),
        Amount::Inexact(cut) if cut >= num::max_qty() => return Err(too_big()),
        Amount::Inexact(_) => return Err(too_precise()),
        Amount::Exact(qty) => qty,
    };
    if qty < Decimal::ZERO || (qty.is_zero() && !allow_zero) {
        return Err(not_positive());
    }
    if qty > num::max_qty() {
        return Err(too_big());
    }
    let rounded = num::quantize(qty, num::QTY_DP);
    if rounded != qty {
        return Err(too_precise());
    }
    if product.whole_only() && !num::is_integral(qty) {
        return op(format!("«{name}» считается в {unit}, нужно целое число.", unit = product.unit_label()));
    }
    Ok(unsigned_zero(rounded))
}

/// Сумма: от 0 до 99 999 999 999, округляется до копеек (банковское округление).
pub fn parse_money(value: &Value, what: &str) -> AppResult<Decimal> {
    let invalid = || AppError::Op(format!("{what}: недопустимая сумма."));
    match parse_decimal(value, what)? {
        Amount::Huge { .. } => Err(invalid()),
        Amount::Inexact(cut) if cut.is_sign_negative() || cut >= num::max_money() => Err(invalid()),
        // Отброшенные цифры не нули: ровно половина копейки здесь на деле чуть больше половины.
        Amount::Inexact(cut) => Ok(num::quantize_half_up(cut, num::MONEY_DP)),
        Amount::Exact(amount) if amount < Decimal::ZERO || amount > num::max_money() => Err(invalid()),
        Amount::Exact(amount) => Ok(unsigned_zero(num::quantize(amount, num::MONEY_DP))),
    }
}

/// Товары компании по id (Product.objects.in_bulk).
fn products_by_id(conn: &mut PgConnection, ids: &[i64]) -> AppResult<HashMap<i64, Product>> {
    let found: Vec<Product> =
        catalog_product::table.filter(catalog_product::id.eq_any(ids)).select(Product::as_select()).load(conn)?;
    Ok(found.into_iter().map(|product| (product.id, product)).collect())
}

/// int(row["product"]) для каждой строки. None — строка не словарь, нет ключа или не число.
pub(crate) fn product_ids(rows: &[Value]) -> Option<Vec<i64>> {
    rows.iter().map(|row| row.as_object()?.get("product").and_then(py::int_of)).collect()
}

/// Строки документа: список словарей {"product": id, "qty": ..., "cost": ...}.
pub fn parse_lines(
    conn: &mut PgConnection,
    company_id: Option<i64>,
    raw: &Value,
    allow_zero: bool,
    with_cost: bool,
) -> AppResult<Vec<Line>> {
    let rows = match raw {
        Value::Array(rows) if !rows.is_empty() => rows,
        _ => return op("Добавьте хотя бы один товар."),
    };
    if rows.len() > MAX_LINES {
        return op(format!("В одном документе не больше {MAX_LINES} строк."));
    }
    let Some(ids) = product_ids(rows) else {
        return op("Список товаров заполнен неверно.");
    };
    let products = products_by_id(conn, &ids)?;
    let mut lines = Vec::with_capacity(rows.len());
    let mut seen = HashSet::new();
    for (row, id) in rows.iter().zip(&ids) {
        let Some(product) = products.get(id).filter(|p| Some(p.company_id) == company_id) else {
            return op("Товар не найден.");
        };
        if !seen.insert(*id) {
            return op(format!("«{name}» указан дважды.", name = product.name));
        }
        let row = row.as_object().ok_or_else(|| AppError::op("Список товаров заполнен неверно."))?;
        let qty = parse_qty(py::get(row, "qty"), product, allow_zero)?;
        let cost = if with_cost {
            parse_money(py::get(row, "cost"), &format!("Цена «{name}»", name = product.name))?
        } else {
            Decimal::ZERO
        };
        lines.push(Line { product: product.clone(), qty, cost });
    }
    Ok(lines)
}

/// Следующий номер документа компании (receipt, transfer, adjustment). Счётчик блокируется
/// до конца транзакции, поэтому номера идут без повторов и пропусков.
pub fn next_number(conn: &mut PgConnection, company_id: i64, name: &str) -> AppResult<i32> {
    diesel::insert_into(stock_counter::table)
        .values((stock_counter::company_id.eq(company_id), stock_counter::name.eq(name), stock_counter::value.eq(0)))
        .on_conflict_do_nothing()
        .execute(conn)?;
    Ok(diesel::update(stock_counter::table.filter(stock_counter::company_id.eq(company_id)).filter(stock_counter::name.eq(name)))
        .set(stock_counter::value.eq(stock_counter::value + 1))
        .returning(stock_counter::value)
        .get_result(conn)?)
}

/// Заблокированная строка остатка вместе с товаром (для текстов ошибок).
#[derive(Debug, Clone)]
pub struct Locked {
    pub stock: Stock,
    pub product: Product,
}

/// Блокирует остатки места по товарам (недостающие строки создаются с нулём) в порядке product_id.
/// Блокируются только строки stock_stock, товары читаются отдельно, как select_for_update(of=("self",)).
/// Вызывать внутри транзакции: блокировка держится до её конца.
pub fn lock_stock(conn: &mut PgConnection, location: &Location, product_ids: &[i64]) -> AppResult<BTreeMap<i64, Locked>> {
    let mut ids = product_ids.to_vec();
    ids.sort_unstable();
    ids.dedup();
    if ids.is_empty() {
        return Ok(BTreeMap::new());
    }
    let now = time::now();
    let zero = num::quantize(Decimal::ZERO, num::QTY_DP);
    let missing: Vec<_> = ids
        .iter()
        .map(|id| {
            (
                stock_stock::location_id.eq(location.id),
                stock_stock::product_id.eq(*id),
                stock_stock::qty.eq(zero),
                stock_stock::updated_at.eq(now),
            )
        })
        .collect();
    diesel::insert_into(stock_stock::table).values(&missing).on_conflict_do_nothing().execute(conn)?;
    let rows: Vec<Stock> = stock_stock::table
        .filter(stock_stock::location_id.eq(location.id))
        .filter(stock_stock::product_id.eq_any(&ids))
        .order(stock_stock::product_id.asc())
        .for_update()
        .select(Stock::as_select())
        .load(conn)?;
    let mut products = products_by_id(conn, &ids)?;
    Ok(rows
        .into_iter()
        .filter_map(|stock| products.remove(&stock.product_id).map(|product| (stock.product_id, Locked { stock, product })))
        .collect())
}

/// Что записать в журнал вместе с движением.
#[derive(Debug, Clone, Copy)]
pub struct Entry<'a> {
    /// Вид движения (models::movement_kind).
    pub kind: &'a str,
    /// Документ, по которому движение.
    pub doc_id: i64,
    pub user: &'a User,
    /// Когда произошло на самом деле (офлайн-продажа); по умолчанию сейчас.
    pub happened_at: Option<Moment>,
    /// В минус может уйти только продажа, пересчёт и отправитель лишнего при приёмке.
    pub allow_negative: bool,
}

/// Меняет остатки и пишет журнал (move() в Django). deltas: {product_id: изменение}; нулевые
/// пропускаются, без изменений ничего не пишется и событий нет. Вызывается из операций выше, внутри
/// их транзакции; своя точка сохранения не оставляет половину изменений и при вызове без неё.
pub fn move_stock(conn: &mut PgConnection, location: &Location, deltas: &BTreeMap<i64, Decimal>, entry: Entry) -> AppResult<()> {
    let deltas: BTreeMap<i64, Decimal> = deltas.iter().filter(|(_, delta)| !delta.is_zero()).map(|(k, v)| (*k, *v)).collect();
    if deltas.is_empty() {
        return Ok(());
    }
    conn.transaction(|conn| {
        let now = time::now();
        let ids: Vec<i64> = deltas.keys().copied().collect();
        let rows = lock_stock(conn, location, &ids)?;
        // Сначала всё проверяется, потом пишется, как bulk_update после цикла в Django.
        let mut changes = Vec::with_capacity(rows.len());
        for (product_id, row) in &rows {
            let Some(delta) = deltas.get(product_id).copied() else { continue };
            let balance = row.stock.qty + delta;
            if delta < Decimal::ZERO && balance < Decimal::ZERO && !entry.allow_negative {
                return op(format!(
                    "«{name}»: в «{place}» есть {have} {unit}, а нужно {need}.",
                    name = row.product.name,
                    place = location.name,
                    have = num::fmt(row.stock.qty),
                    unit = row.product.unit_label(),
                    need = num::fmt(-delta)
                ));
            }
            changes.push((row.stock.id, *product_id, delta, balance));
        }
        let mut journal = Vec::with_capacity(changes.len());
        for (stock_id, product_id, delta, balance) in changes {
            diesel::update(stock_stock::table.find(stock_id))
                .set((stock_stock::qty.eq(balance), stock_stock::updated_at.eq(now)))
                .execute(conn)?;
            journal.push((
                stock_movement::location_id.eq(location.id),
                stock_movement::product_id.eq(product_id),
                stock_movement::kind.eq(entry.kind),
                stock_movement::delta.eq(delta),
                stock_movement::balance.eq(balance),
                stock_movement::doc_id.eq(Some(entry.doc_id)),
                stock_movement::user_id.eq(Some(entry.user.id)),
                stock_movement::happened_at.eq(entry.happened_at.unwrap_or(now)),
                stock_movement::created_at.eq(now),
            ));
        }
        diesel::insert_into(stock_movement::table).values(&journal).execute(conn)?;
        events::notify_stock(conn, location)?;
        Ok(())
    })
}

/// Пользователь действует от имени места, и место работает.
pub fn require_access(user: &User, location: &Location) -> AppResult<()> {
    if !can_act_for(user, location) {
        return op(format!("Нет доступа к «{place}».", place = location.name));
    }
    if !location.is_active {
        return op(format!("«{place}» закрыт.", place = location.name));
    }
    Ok(())
}

/// comment.strip()[:300]
fn short_text(text: &str) -> String {
    py::cut(py::strip(text), 300)
}

// --- Приход -----------------------------------------------------------------

/// Приход от поставщика на склад. Закупочная цена товара становится ценой прихода.
///
/// Повтор uuid нарушает уникальность: ошибка AppError::Db, её узнаёт db::is_unique_violation.
pub fn create_receipt(
    conn: &mut PgConnection,
    user: &User,
    warehouse: &Location,
    raw_lines: &Value,
    supplier: Option<&Supplier>,
    comment: &str,
    uuid: Option<Uuid>,
) -> AppResult<Receipt> {
    conn.transaction(|conn| {
        require_access(user, warehouse)?;
        if !warehouse.is_warehouse() {
            return op("Приход оформляется на склад.");
        }
        if let Some(supplier) = supplier
            && Some(supplier.company_id) != user.company_id
        {
            return op("Поставщик не найден.");
        }
        let lines = parse_lines(conn, user.company_id, raw_lines, false, true)?;
        // После require_access компания пользователя и склада одна.
        let company_id = warehouse.company_id;
        let number = next_number(conn, company_id, "receipt")?;
        let receipt: Receipt = diesel::insert_into(stock_receipt::table)
            .values((
                stock_receipt::company_id.eq(company_id),
                stock_receipt::warehouse_id.eq(warehouse.id),
                stock_receipt::supplier_id.eq(supplier.map(|s| s.id)),
                stock_receipt::number.eq(number),
                stock_receipt::comment.eq(short_text(comment)),
                stock_receipt::uuid.eq(uuid),
                stock_receipt::created_by_id.eq(Some(user.id)),
                stock_receipt::created_at.eq(time::now()),
                stock_receipt::canceled_at.eq(None::<Moment>),
            ))
            .returning(Receipt::as_returning())
            .get_result(conn)?;
        let items: Vec<_> = lines
            .iter()
            .map(|line| {
                (
                    stock_receiptitem::receipt_id.eq(receipt.id),
                    stock_receiptitem::product_id.eq(line.product.id),
                    stock_receiptitem::qty.eq(line.qty),
                    stock_receiptitem::cost.eq(line.cost),
                )
            })
            .collect();
        diesel::insert_into(stock_receiptitem::table).values(&items).execute(conn)?;
        let deltas: BTreeMap<i64, Decimal> = lines.iter().map(|line| (line.product.id, line.qty)).collect();
        let entry = Entry { kind: movement_kind::RECEIPT, doc_id: receipt.id, user, happened_at: None, allow_negative: false };
        move_stock(conn, warehouse, &deltas, entry)?;
        let mut by_product: Vec<&Line> = lines.iter().collect();
        by_product.sort_by_key(|line| line.product.id);
        for line in by_product {
            if !line.cost.is_zero() && line.cost != line.product.cost_price {
                // Закупочная цена на кассу не уходит: updated_at и событие каталога не нужны.
                diesel::update(catalog_product::table.find(line.product.id))
                    .set(catalog_product::cost_price.eq(line.cost))
                    .execute(conn)?;
            }
        }
        Ok(receipt)
    })
}

/// Отмена прихода: товар снимается с остатка, если он ещё на складе.
/// Чужой или несуществующий приход — AppError::NotFound (DoesNotExist в Django).
pub fn cancel_receipt(conn: &mut PgConnection, user: &User, receipt_id: i64) -> AppResult<Receipt> {
    conn.transaction(|conn| {
        let Some(company_id) = user.company_id else { return Err(AppError::NotFound) };
        let receipt: Receipt = stock_receipt::table
            .filter(stock_receipt::id.eq(receipt_id))
            .filter(stock_receipt::company_id.eq(company_id))
            .for_update()
            .select(Receipt::as_select())
            .first(conn)
            .optional()?
            .ok_or(AppError::NotFound)?;
        let warehouse = location(conn, receipt.warehouse_id)?;
        require_access(user, &warehouse)?;
        if receipt.canceled_at.is_some() {
            return op("Приход уже отменён.");
        }
        let items: Vec<(i64, Decimal)> = stock_receiptitem::table
            .filter(stock_receiptitem::receipt_id.eq(receipt.id))
            .order(stock_receiptitem::id.asc())
            .select((stock_receiptitem::product_id, stock_receiptitem::qty))
            .load(conn)?;
        let deltas: BTreeMap<i64, Decimal> = items.into_iter().map(|(product_id, qty)| (product_id, -qty)).collect();
        let entry =
            Entry { kind: movement_kind::RECEIPT_CANCEL, doc_id: receipt.id, user, happened_at: None, allow_negative: false };
        move_stock(conn, &warehouse, &deltas, entry)?;
        Ok(diesel::update(stock_receipt::table.find(receipt.id))
            .set(stock_receipt::canceled_at.eq(Some(time::now())))
            .returning(Receipt::as_returning())
            .get_result(conn)?)
    })
}

/// Поставщик компании по названию, новый при первом упоминании (Supplier.objects.get_or_create).
pub fn get_or_create_supplier(conn: &mut PgConnection, company_id: i64, name: &str) -> AppResult<Supplier> {
    conn.transaction(|conn| {
        if let Some(found) = find_supplier(conn, company_id, name)? {
            return Ok(found);
        }
        let created: Option<Supplier> = diesel::insert_into(stock_supplier::table)
            .values((stock_supplier::company_id.eq(company_id), stock_supplier::name.eq(name), stock_supplier::phone.eq("")))
            .on_conflict_do_nothing()
            .returning(Supplier::as_returning())
            .get_result(conn)
            .optional()?;
        match created {
            Some(supplier) => Ok(supplier),
            // Того же поставщика только что завёл соседний запрос.
            None => find_supplier(conn, company_id, name)?.ok_or(AppError::NotFound),
        }
    })
}

fn find_supplier(conn: &mut PgConnection, company_id: i64, name: &str) -> AppResult<Option<Supplier>> {
    Ok(stock_supplier::table
        .filter(stock_supplier::company_id.eq(company_id))
        .filter(stock_supplier::name.eq(name))
        .select(Supplier::as_select())
        .first(conn)
        .optional()?)
}

fn location(conn: &mut PgConnection, id: i64) -> AppResult<Location> {
    Ok(companies_location::table.find(id).select(Location::as_select()).first(conn)?)
}

// --- Заявки и перемещения ----------------------------------------------------

/// Можно ли везти товар из source в target.
pub fn check_route(conn: &mut PgConnection, source: &Location, target: &Location) -> AppResult<()> {
    if source.company_id != target.company_id {
        return op("Склад и магазин из разных компаний.");
    }
    if source.id == target.id {
        return op("Отправитель и получатель совпадают.");
    }
    for place in [source, target] {
        if !place.is_active {
            return op(format!("«{place}» закрыт.", place = place.name));
        }
    }
    if source.is_store() && target.is_store() {
        return op("Между магазинами товар перемещается через склад.");
    }
    if source.is_warehouse() && target.is_warehouse() {
        return Ok(());
    }
    let (store, warehouse) = if source.is_store() { (source, target) } else { (target, source) };
    let linked: bool = diesel::select(diesel::dsl::exists(
        links::table.filter(links::from_location_id.eq(store.id)).filter(links::to_location_id.eq(warehouse.id)),
    ))
    .get_result(conn)?;
    if !linked {
        return op(format!(
            "Магазин «{store}» не подключён к складу «{warehouse}».",
            store = store.name,
            warehouse = warehouse.name
        ));
    }
    Ok(())
}

/// Поля нового перемещения.
struct NewTransfer<'a> {
    company_id: i64,
    uuid: Option<Uuid>,
    source: &'a Location,
    target: &'a Location,
    status: &'a str,
    comment: &'a str,
    user: &'a User,
    shipped_at: Option<Moment>,
}

/// Новое перемещение: номер, запись и сообщение обоим местам (post_save в Django).
fn insert_transfer(conn: &mut PgConnection, new: NewTransfer) -> AppResult<Transfer> {
    let now = time::now();
    let shipped_by = new.shipped_at.map(|_| new.user.id);
    let number = next_number(conn, new.company_id, "transfer")?;
    let transfer: Transfer = diesel::insert_into(stock_transfer::table)
        .values((
            stock_transfer::company_id.eq(new.company_id),
            stock_transfer::number.eq(number),
            stock_transfer::uuid.eq(new.uuid),
            stock_transfer::source_id.eq(new.source.id),
            stock_transfer::target_id.eq(new.target.id),
            stock_transfer::status.eq(new.status),
            stock_transfer::comment.eq(short_text(new.comment)),
            stock_transfer::reject_reason.eq(""),
            stock_transfer::created_by_id.eq(Some(new.user.id)),
            stock_transfer::shipped_by_id.eq(shipped_by),
            stock_transfer::received_by_id.eq(None::<i64>),
            stock_transfer::created_at.eq(now),
            stock_transfer::shipped_at.eq(new.shipped_at),
            stock_transfer::received_at.eq(None::<Moment>),
            stock_transfer::updated_at.eq(now),
        ))
        .returning(Transfer::as_returning())
        .get_result(conn)?;
    events::notify_transfer(conn, transfer.source_id, transfer.target_id)?;
    Ok(transfer)
}

/// transfer.save(): поля, которые меняют операции, updated_at (auto_now) и сообщение обоим местам.
fn save_transfer(conn: &mut PgConnection, transfer: &Transfer) -> AppResult<Transfer> {
    let saved: Transfer = diesel::update(stock_transfer::table.find(transfer.id))
        .set((
            stock_transfer::status.eq(&transfer.status),
            stock_transfer::reject_reason.eq(&transfer.reject_reason),
            stock_transfer::shipped_by_id.eq(transfer.shipped_by_id),
            stock_transfer::shipped_at.eq(transfer.shipped_at),
            stock_transfer::received_by_id.eq(transfer.received_by_id),
            stock_transfer::received_at.eq(transfer.received_at),
            stock_transfer::receive_note.eq(&transfer.receive_note),
            stock_transfer::updated_at.eq(time::now()),
        ))
        .returning(Transfer::as_returning())
        .get_result(conn)?;
    events::notify_transfer(conn, saved.source_id, saved.target_id)?;
    Ok(saved)
}

/// Магазин заказывает товар со склада. Остатки пока не меняются.
///
/// Повтор uuid нарушает уникальность: ошибка AppError::Db, её узнаёт db::is_unique_violation.
pub fn request_transfer(
    conn: &mut PgConnection,
    user: &User,
    store: &Location,
    warehouse: &Location,
    raw_lines: &Value,
    comment: &str,
    uuid: Option<Uuid>,
) -> AppResult<Transfer> {
    conn.transaction(|conn| {
        require_access(user, store)?;
        if !store.is_store() || !warehouse.is_warehouse() {
            return op("Заявку магазин отправляет на склад.");
        }
        check_route(conn, warehouse, store)?;
        let lines = parse_lines(conn, user.company_id, raw_lines, false, false)?;
        let new = NewTransfer {
            company_id: store.company_id,
            uuid,
            source: warehouse,
            target: store,
            status: transfer_status::REQUESTED,
            comment,
            user,
            shipped_at: None,
        };
        let transfer = insert_transfer(conn, new)?;
        let items: Vec<_> = lines
            .iter()
            .map(|line| {
                (
                    stock_transferitem::transfer_id.eq(transfer.id),
                    stock_transferitem::product_id.eq(line.product.id),
                    stock_transferitem::requested_qty.eq(Some(line.qty)),
                )
            })
            .collect();
        diesel::insert_into(stock_transferitem::table).values(&items).execute(conn)?;
        Ok(transfer)
    })
}

/// Отгрузка без заявки: склад в магазин, магазин обратно на склад, склад на склад.
pub fn create_shipment(
    conn: &mut PgConnection,
    user: &User,
    source: &Location,
    target: &Location,
    raw_lines: &Value,
    comment: &str,
) -> AppResult<Transfer> {
    conn.transaction(|conn| {
        require_access(user, source)?;
        check_route(conn, source, target)?;
        let lines = parse_lines(conn, user.company_id, raw_lines, false, false)?;
        let new = NewTransfer {
            company_id: source.company_id,
            uuid: None,
            source,
            target,
            status: transfer_status::SHIPPED,
            comment,
            user,
            shipped_at: Some(time::now()),
        };
        let transfer = insert_transfer(conn, new)?;
        let items: Vec<_> = lines
            .iter()
            .map(|line| {
                (
                    stock_transferitem::transfer_id.eq(transfer.id),
                    stock_transferitem::product_id.eq(line.product.id),
                    stock_transferitem::shipped_qty.eq(Some(line.qty)),
                )
            })
            .collect();
        diesel::insert_into(stock_transferitem::table).values(&items).execute(conn)?;
        let deltas: BTreeMap<i64, Decimal> = lines.iter().map(|line| (line.product.id, -line.qty)).collect();
        let entry = Entry { kind: movement_kind::SHIP, doc_id: transfer.id, user, happened_at: None, allow_negative: false };
        move_stock(conn, source, &deltas, entry)?;
        Ok(transfer)
    })
}

/// Перемещение компании пользователя, заблокированное до конца транзакции, с обоими местами.
struct LockedTransfer {
    transfer: Transfer,
    source: Location,
    target: Location,
}

fn locked_transfer(conn: &mut PgConnection, user: &User, transfer_id: i64) -> AppResult<LockedTransfer> {
    let not_found = || AppError::op("Документ не найден.");
    let company_id = user.company_id.ok_or_else(not_found)?;
    let transfer: Transfer = stock_transfer::table
        .filter(stock_transfer::id.eq(transfer_id))
        .filter(stock_transfer::company_id.eq(company_id))
        .for_update()
        .select(Transfer::as_select())
        .first(conn)
        .optional()?
        .ok_or_else(not_found)?;
    let source = location(conn, transfer.source_id)?;
    let target = location(conn, transfer.target_id)?;
    Ok(LockedTransfer { transfer, source, target })
}

/// Строки перемещения с товарами в порядке id (TransferItem.Meta.ordering).
fn transfer_items(conn: &mut PgConnection, transfer_id: i64) -> AppResult<Vec<(TransferItem, Product)>> {
    Ok(stock_transferitem::table
        .inner_join(catalog_product::table)
        .filter(stock_transferitem::transfer_id.eq(transfer_id))
        .order(stock_transferitem::id.asc())
        .select((TransferItem::as_select(), Product::as_select()))
        .load(conn)?)
}

/// Количества по строкам: чего нет в quantities, берётся из документа (default).
fn parse_quantities(
    items: &[(TransferItem, Product)],
    quantities: Option<&Quantities>,
    default: fn(&TransferItem) -> Option<Decimal>,
) -> AppResult<Vec<Decimal>> {
    let empty = Quantities::new();
    let given = quantities.unwrap_or(&empty);
    let known: HashSet<String> = items.iter().map(|(item, _)| item.id.to_string()).collect();
    if given.keys().any(|key| !known.contains(key)) {
        return op("В документе нет такой строки.");
    }
    items
        .iter()
        .map(|(item, product)| {
            let fallback = match default(item) {
                Some(qty) => Value::String(qty.to_string()),
                None => Value::Null,
            };
            parse_qty(given.get(&item.id.to_string()).unwrap_or(&fallback), product, true)
        })
        .collect()
}

fn status_text(transfer: &Transfer) -> String {
    transfer.status_label().to_lowercase()
}

/// Склад отгружает заявку. quantities: {id строки: сколько отгрузить}, по умолчанию сколько заказано.
pub fn ship_transfer(
    conn: &mut PgConnection,
    user: &User,
    transfer_id: i64,
    quantities: Option<&Quantities>,
) -> AppResult<Transfer> {
    conn.transaction(|conn| {
        let LockedTransfer { mut transfer, source, .. } = locked_transfer(conn, user, transfer_id)?;
        require_access(user, &source)?;
        if transfer.status != transfer_status::REQUESTED {
            return op(format!("Заявку уже обработали: {status}.", status = status_text(&transfer)));
        }
        let items = transfer_items(conn, transfer.id)?;
        let shipped = parse_quantities(&items, quantities, |item| item.requested_qty)?;
        if shipped.iter().all(Decimal::is_zero) {
            return op("Нечего отгружать. Если товара нет, отклоните заявку.");
        }
        let mut deltas = BTreeMap::new();
        for ((item, _), qty) in items.iter().zip(&shipped) {
            diesel::update(stock_transferitem::table.find(item.id))
                .set(stock_transferitem::shipped_qty.eq(Some(*qty)))
                .execute(conn)?;
            deltas.insert(item.product_id, -*qty);
        }
        let entry = Entry { kind: movement_kind::SHIP, doc_id: transfer.id, user, happened_at: None, allow_negative: false };
        move_stock(conn, &source, &deltas, entry)?;
        transfer.status = transfer_status::SHIPPED.into();
        transfer.shipped_by_id = Some(user.id);
        transfer.shipped_at = Some(time::now());
        save_transfer(conn, &transfer)
    })
}

/// Отметки получателя по строкам: {id строки: {"kind": "short", "note": "..."}}. Ключи строками, как в JSON.
/// kind — models::transfer_problem; без kind (null, "") расхождение определяется по количеству.
pub type Problems = Map<String, Value>;

/// Отметка строки после разбора.
struct Mark {
    kind: Option<&'static str>,
    note: String,
}

/// Отметки по строкам документа. Строка не из документа и неизвестный вид — ошибка.
fn parse_problems(items: &[(TransferItem, Product)], problems: Option<&Problems>) -> AppResult<HashMap<i64, Mark>> {
    let mut marks = HashMap::new();
    let Some(problems) = problems else { return Ok(marks) };
    let known: HashMap<String, i64> = items.iter().map(|(item, _)| (item.id.to_string(), item.id)).collect();
    let unknown = || AppError::op("Неизвестная отметка расхождения.");
    for (key, value) in problems {
        let Some(id) = known.get(key) else {
            return op("В документе нет такой строки.");
        };
        let (kind, note) = match value {
            Value::Null => (&Value::Null, &Value::Null),
            Value::Object(fields) => (py::get(fields, "kind"), py::get(fields, "note")),
            _ => return Err(unknown()),
        };
        let kind = match kind {
            Value::Null => None,
            Value::String(text) if text.is_empty() => None,
            Value::String(text) => {
                Some(transfer_problem::ALL.iter().map(|(code, _)| *code).find(|code| code == text).ok_or_else(unknown)?)
            }
            _ => return Err(unknown()),
        };
        let note = match note {
            Value::Null => String::new(),
            other => short_text(&py::str_of(other)),
        };
        marks.insert(*id, Mark { kind, note });
    }
    Ok(marks)
}

/// Получатель принимает отгрузку. quantities: {id строки: сколько принято}, по умолчанию сколько отгружено.
///
/// То же, что [`receive_transfer_checked`] без отметок и комментария: принято меньше — недостача,
/// больше — лишнее.
pub fn receive_transfer(
    conn: &mut PgConnection,
    user: &User,
    transfer_id: i64,
    quantities: Option<&Quantities>,
) -> AppResult<Transfer> {
    receive_transfer_checked(conn, user, transfer_id, quantities, None, "")
}

/// Получатель принимает отгрузку после проверки.
///
/// quantities: {id строки: сколько принято на остаток}, по умолчанию сколько отгружено. problems:
/// почему принято не столько, сколько отгружено ([`Problems`]); note — общий комментарий к приёмке.
/// Принято меньше: недостача, брак или не тот товар (без отметки — недостача), по такой строке
/// потом решает склад ([`settle_transfer_item`]). Принято больше: лишнее, оно сразу уходит
/// с остатка отправителя, даже в минус.
pub fn receive_transfer_checked(
    conn: &mut PgConnection,
    user: &User,
    transfer_id: i64,
    quantities: Option<&Quantities>,
    problems: Option<&Problems>,
    note: &str,
) -> AppResult<Transfer> {
    conn.transaction(|conn| {
        let LockedTransfer { mut transfer, source, target } = locked_transfer(conn, user, transfer_id)?;
        require_access(user, &target)?;
        if transfer.status != transfer_status::SHIPPED {
            return op(format!("Принять нельзя: {status}.", status = status_text(&transfer)));
        }
        let items = transfer_items(conn, transfer.id)?;
        let received = parse_quantities(&items, quantities, |item| item.shipped_qty)?;
        let mut marks = parse_problems(&items, problems)?;
        let mut arrived: BTreeMap<i64, Decimal> = BTreeMap::new();
        let mut surplus: BTreeMap<i64, Decimal> = BTreeMap::new();
        for ((item, product), qty) in items.iter().zip(&received) {
            let mark = marks.remove(&item.id);
            let (given, line_note) = mark.map(|m| (m.kind, m.note)).unwrap_or_default();
            let diff = *qty - item.shipped_qty.unwrap_or_default();
            let problem = if diff.is_zero() {
                ""
            } else if diff < Decimal::ZERO {
                match given {
                    // Старые кассы присылают только количества.
                    None => transfer_problem::SHORT,
                    Some(transfer_problem::EXTRA) => {
                        return op(format!(
                            "«{name}»: принято меньше, чем отгружено, отметка «Лишнее» не подходит.",
                            name = product.name
                        ));
                    }
                    Some(kind) => kind,
                }
            } else {
                match given {
                    None | Some(transfer_problem::EXTRA) => transfer_problem::EXTRA,
                    Some(_) => {
                        return op(format!("«{name}»: принято больше, чем отгружено, отметьте «Лишнее».", name = product.name));
                    }
                }
            };
            diesel::update(stock_transferitem::table.find(item.id))
                .set((
                    stock_transferitem::received_qty.eq(Some(*qty)),
                    stock_transferitem::problem.eq(problem),
                    stock_transferitem::note.eq(&line_note),
                ))
                .execute(conn)?;
            *arrived.entry(item.product_id).or_default() += *qty;
            if problem == transfer_problem::EXTRA {
                *surplus.entry(item.product_id).or_default() -= diff;
            }
        }
        let arrive = Entry { kind: movement_kind::ARRIVE, doc_id: transfer.id, user, happened_at: None, allow_negative: false };
        let ship = Entry { kind: movement_kind::SHIP, doc_id: transfer.id, user, happened_at: None, allow_negative: true };
        // Остатки двух мест блокируются в порядке id места, как товары внутри места: встречные
        // приёмки с лишним не будут ждать друг друга по кругу.
        if source.id < target.id {
            move_stock(conn, &source, &surplus, ship)?;
            move_stock(conn, &target, &arrived, arrive)?;
        } else {
            move_stock(conn, &target, &arrived, arrive)?;
            move_stock(conn, &source, &surplus, ship)?;
        }
        transfer.status = transfer_status::RECEIVED.into();
        transfer.received_by_id = Some(user.id);
        transfer.received_at = Some(time::now());
        transfer.receive_note = short_text(note);
        save_transfer(conn, &transfer)
    })
}

/// Склад решает, что делать с недостачей по строке принятой поставки (how — models::transfer_settled):
/// returned — товар вернулся на остаток отправителя, lost — остаток не меняется.
pub fn settle_transfer_item(
    conn: &mut PgConnection,
    user: &User,
    transfer_id: i64,
    item_id: i64,
    how: &str,
) -> AppResult<TransferItem> {
    conn.transaction(|conn| {
        let LockedTransfer { transfer, source, .. } = locked_transfer(conn, user, transfer_id)?;
        require_access(user, &source)?;
        if !transfer_settled::is_known(how) {
            return op("Неизвестное решение по расхождению.");
        }
        if transfer.status != transfer_status::RECEIVED {
            return op("Сначала получатель должен принять поставку.");
        }
        // Строки меняются только под блокировкой перемещения, поэтому своя блокировка им не нужна.
        let item: Option<TransferItem> = stock_transferitem::table
            .filter(stock_transferitem::id.eq(item_id))
            .filter(stock_transferitem::transfer_id.eq(transfer.id))
            .select(TransferItem::as_select())
            .first(conn)
            .optional()?;
        let Some(item) = item.filter(|item| transfer_problem::needs_settling(&item.problem)) else {
            return op("В этой строке нет недостачи.");
        };
        if !item.settled.is_empty() {
            return op(format!("Расхождение уже решено: {status}.", status = item.settled_label().to_lowercase()));
        }
        if how == transfer_settled::RETURNED {
            let deltas = BTreeMap::from([(item.product_id, item.shortage())]);
            let entry = Entry { kind: movement_kind::BACK, doc_id: transfer.id, user, happened_at: None, allow_negative: false };
            move_stock(conn, &source, &deltas, entry)?;
        }
        let item: TransferItem = diesel::update(stock_transferitem::table.find(item.id))
            .set((
                stock_transferitem::settled.eq(how),
                stock_transferitem::settled_by_id.eq(Some(user.id)),
                stock_transferitem::settled_at.eq(Some(time::now())),
            ))
            .returning(TransferItem::as_returning())
            .get_result(conn)?;
        // Как transfer.save(): updated_at и сообщение обоим местам (у магазина пропадает «ждёт решения»).
        save_transfer(conn, &transfer)?;
        Ok(item)
    })
}

/// Расхождения перемещения: строки с отметкой и недостачи, по которым склад ещё не решил.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Discrepancies {
    pub problems: i64,
    pub unsettled: i64,
}

/// Расхождения по списку перемещений одним запросом. Перемещения без расхождений в ответ не попадают
/// (`get(..).copied().unwrap_or_default()`).
pub fn discrepancies(conn: &mut PgConnection, transfer_ids: &[i64]) -> AppResult<HashMap<i64, Discrepancies>> {
    let mut found: HashMap<i64, Discrepancies> = HashMap::new();
    if transfer_ids.is_empty() {
        return Ok(found);
    }
    let rows: Vec<(i64, String, String)> = stock_transferitem::table
        .filter(stock_transferitem::transfer_id.eq_any(transfer_ids))
        .filter(stock_transferitem::problem.ne(""))
        .select((stock_transferitem::transfer_id, stock_transferitem::problem, stock_transferitem::settled))
        .load(conn)?;
    for (transfer_id, problem, settled) in rows {
        let counts = found.entry(transfer_id).or_default();
        counts.problems += 1;
        if transfer_problem::needs_settling(&problem) && settled.is_empty() {
            counts.unsettled += 1;
        }
    }
    Ok(found)
}

/// Склад отказывается отгружать заявку.
pub fn reject_transfer(conn: &mut PgConnection, user: &User, transfer_id: i64, reason: &str) -> AppResult<Transfer> {
    conn.transaction(|conn| {
        let LockedTransfer { mut transfer, source, .. } = locked_transfer(conn, user, transfer_id)?;
        require_access(user, &source)?;
        if transfer.status != transfer_status::REQUESTED {
            return op("Отклонить можно только заявку, которую ещё не отгрузили.");
        }
        transfer.status = transfer_status::REJECTED.into();
        transfer.reject_reason = short_text(reason);
        save_transfer(conn, &transfer)
    })
}

/// Заявку отменяет получатель, отгрузку в пути отменяет отправитель (товар возвращается).
pub fn cancel_transfer(conn: &mut PgConnection, user: &User, transfer_id: i64) -> AppResult<Transfer> {
    conn.transaction(|conn| {
        let LockedTransfer { mut transfer, source, target } = locked_transfer(conn, user, transfer_id)?;
        if transfer.status == transfer_status::REQUESTED {
            require_access(user, &target)?;
        } else if transfer.status == transfer_status::SHIPPED {
            require_access(user, &source)?;
            let items: Vec<(i64, Option<Decimal>)> = stock_transferitem::table
                .filter(stock_transferitem::transfer_id.eq(transfer.id))
                .order(stock_transferitem::id.asc())
                .select((stock_transferitem::product_id, stock_transferitem::shipped_qty))
                .load(conn)?;
            let deltas: BTreeMap<i64, Decimal> =
                items.into_iter().filter_map(|(product_id, qty)| qty.map(|qty| (product_id, qty))).collect();
            let entry =
                Entry { kind: movement_kind::SHIP_CANCEL, doc_id: transfer.id, user, happened_at: None, allow_negative: false };
            move_stock(conn, &source, &deltas, entry)?;
        } else {
            return op(format!("Отменить нельзя: {status}.", status = status_text(&transfer)));
        }
        transfer.status = transfer_status::CANCELED.into();
        save_transfer(conn, &transfer)
    })
}

// --- Списание, инвентаризация, оприходование ---------------------------------

/// Списание, пересчёт или оприходование без uuid и подтверждения менеджера (кабинет).
/// Подробности в [`create_adjustment_with`].
pub fn create_adjustment(
    conn: &mut PgConnection,
    user: &User,
    location: &Location,
    kind: &str,
    raw_lines: &Value,
    reason: &str,
) -> AppResult<Adjustment> {
    create_adjustment_with(conn, user, location, kind, raw_lines, reason, None, None)
}

/// Списание (kind = "writeoff"): qty — сколько списать, причина обязательна.
/// Инвентаризация (kind = "count"): qty — сколько насчитали, остаток может стать любым.
/// Оприходование (kind = "add"): qty — сколько добавить, причина обязательна.
///
/// uuid — документ из программы; повтор того же uuid в том же месте нарушает уникальность:
/// ошибка AppError::Db, её узнаёт db::is_unique_violation (уже проведённый найдёт [`find_adjustment`]).
/// approved_by — менеджер места, который подтвердил изменение своим логином и паролем; кто он
/// такой, проверяет вызывающий (API), здесь только запись и защита от чужого.
#[allow(clippy::too_many_arguments)]
pub fn create_adjustment_with(
    conn: &mut PgConnection,
    user: &User,
    location: &Location,
    kind: &str,
    raw_lines: &Value,
    reason: &str,
    uuid: Option<Uuid>,
    approved_by: Option<&User>,
) -> AppResult<Adjustment> {
    conn.transaction(|conn| {
        require_access(user, location)?;
        let movement = match kind {
            adjustment_kind::WRITEOFF => movement_kind::WRITEOFF,
            adjustment_kind::COUNT => movement_kind::COUNT,
            adjustment_kind::ADD => movement_kind::ADD,
            _ => return op("Неизвестный вид изменения."),
        };
        let is_count = kind == adjustment_kind::COUNT;
        if !is_count && py::strip(reason).is_empty() {
            let what = if kind == adjustment_kind::ADD { "оприходования" } else { "списания" };
            return op(format!("Укажите причину {what}."));
        }
        if let Some(manager) = approved_by
            && !is_manager_of(manager, location)
        {
            return op(format!("{user} не менеджер «{place}».", user = manager.display_name(), place = location.name));
        }
        let lines = parse_lines(conn, user.company_id, raw_lines, is_count, false)?;
        let number = next_number(conn, location.company_id, "adjustment")?;
        let adjustment: Adjustment = diesel::insert_into(stock_adjustment::table)
            .values((
                stock_adjustment::company_id.eq(location.company_id),
                stock_adjustment::number.eq(number),
                stock_adjustment::kind.eq(kind),
                stock_adjustment::location_id.eq(location.id),
                stock_adjustment::reason.eq(short_text(reason)),
                stock_adjustment::created_by_id.eq(Some(user.id)),
                stock_adjustment::created_at.eq(time::now()),
                stock_adjustment::uuid.eq(uuid),
                stock_adjustment::approved_by_id.eq(approved_by.map(|manager| manager.id)),
            ))
            .returning(Adjustment::as_returning())
            .get_result(conn)?;
        let ids: Vec<i64> = lines.iter().map(|line| line.product.id).collect();
        let rows = lock_stock(conn, location, &ids)?;
        let mut items = Vec::with_capacity(lines.len());
        let mut deltas = BTreeMap::new();
        for line in &lines {
            let before = rows.get(&line.product.id).map(|row| row.stock.qty).unwrap_or_default();
            let delta = match kind {
                adjustment_kind::COUNT => line.qty - before,
                adjustment_kind::ADD => line.qty,
                _ => -line.qty,
            };
            items.push((
                stock_adjustmentitem::adjustment_id.eq(adjustment.id),
                stock_adjustmentitem::product_id.eq(line.product.id),
                stock_adjustmentitem::before.eq(before),
                stock_adjustmentitem::delta.eq(delta),
            ));
            deltas.insert(line.product.id, delta);
        }
        diesel::insert_into(stock_adjustmentitem::table).values(&items).execute(conn)?;
        let entry = Entry { kind: movement, doc_id: adjustment.id, user, happened_at: None, allow_negative: is_count };
        move_stock(conn, location, &deltas, entry)?;
        Ok(adjustment)
    })
}

/// Уже проведённый документ места с этим uuid (повторная отправка из программы).
pub fn find_adjustment(conn: &mut PgConnection, location: &Location, uuid: Uuid) -> AppResult<Option<Adjustment>> {
    Ok(stock_adjustment::table
        .filter(stock_adjustment::location_id.eq(location.id))
        .filter(stock_adjustment::uuid.eq(uuid))
        .select(Adjustment::as_select())
        .first(conn)
        .optional()?)
}

/// Роль пользователя склада или магазина, который работает в этом месте.
fn role_of(place: &Location) -> &'static str {
    if place.is_store() { role::STORE } else { role::WAREHOUSE }
}

/// Действующий менеджер именно этого места: пользователь склада или магазина с отметкой «менеджер».
/// Аккаунт компании менеджером не бывает.
pub fn is_manager_of(user: &User, place: &Location) -> bool {
    user.is_manager
        && user.is_active
        && user.company_id == Some(place.company_id)
        && user.location_id == Some(place.id)
        && user.role == role_of(place)
}

/// Есть ли у места действующий менеджер (иначе программе остаётся «обратитесь к администраторам»).
pub fn has_manager(conn: &mut PgConnection, place: &Location) -> AppResult<bool> {
    Ok(diesel::select(diesel::dsl::exists(
        users_user::table
            .filter(users_user::location_id.eq(place.id))
            .filter(users_user::company_id.eq(place.company_id))
            .filter(users_user::role.eq(role_of(place)))
            .filter(users_user::is_manager.eq(true))
            .filter(users_user::is_active.eq(true)),
    ))
    .get_result(conn)?)
}

// --- Минимальный остаток места и удаление товара из программы ---------------

/// Кто подтверждает минимум и удаление товара: менеджер места или руководитель его компании.
pub fn may_confirm(user: &User, place: &Location) -> bool {
    is_manager_of(user, place) || (user.is_company() && user.is_active && user.company_id == Some(place.company_id))
}

/// Минимум товара в месте строки stock_stock: свой, а если не задан — общий из карточки товара.
/// Нужны таблицы stock_stock и catalog_product в том же запросе.
const PLACE_MINIMUM: &str = "COALESCE((SELECT m.qty FROM stock_minimum m \
     WHERE m.location_id = stock_stock.location_id AND m.product_id = stock_stock.product_id), catalog_product.min_stock)";

/// Действующий минимум строки остатка (см. [`PLACE_MINIMUM`]).
pub fn place_minimum() -> SqlLiteral<Numeric> {
    sql::<Numeric>(PLACE_MINIMUM)
}

/// Остаток подошёл к минимуму: минимум задан, и товара здесь столько или меньше.
pub fn is_low() -> SqlLiteral<Bool> {
    sql::<Bool>(&format!("({PLACE_MINIMUM} > 0 AND stock_stock.qty <= {PLACE_MINIMUM})"))
}

/// Действующие минимумы места: {id товара: минимум}, только у продаваемых товаров и больше нуля.
pub fn minimums(conn: &mut PgConnection, place: &Location) -> AppResult<BTreeMap<i64, Decimal>> {
    let shared: Vec<(i64, Decimal)> = catalog_product::table
        .filter(catalog_product::company_id.eq(place.company_id))
        .filter(catalog_product::is_active.eq(true))
        .filter(catalog_product::min_stock.gt(Decimal::ZERO))
        .select((catalog_product::id, catalog_product::min_stock))
        .load(conn)?;
    let own: Vec<(i64, Decimal)> = stock_minimum::table
        .inner_join(catalog_product::table)
        .filter(stock_minimum::location_id.eq(place.id))
        .filter(catalog_product::is_active.eq(true))
        .select((stock_minimum::product_id, stock_minimum::qty))
        .load(conn)?;
    let mut all: BTreeMap<i64, Decimal> = shared.into_iter().collect();
    all.extend(own);
    all.retain(|_, qty| *qty > Decimal::ZERO);
    Ok(all)
}

/// Задаёт минимум товара в одном месте; ноль — за остатком здесь не следят, даже если общий задан.
pub fn set_minimum(conn: &mut PgConnection, place: &Location, product: &Product, qty: Decimal) -> AppResult<()> {
    conn.transaction(|conn| {
        let now = time::now();
        diesel::insert_into(stock_minimum::table)
            .values((
                stock_minimum::location_id.eq(place.id),
                stock_minimum::product_id.eq(product.id),
                stock_minimum::qty.eq(qty),
                stock_minimum::updated_at.eq(now),
            ))
            .on_conflict((stock_minimum::location_id, stock_minimum::product_id))
            .do_update()
            .set((stock_minimum::qty.eq(qty), stock_minimum::updated_at.eq(now)))
            .execute(conn)?;
        // Товара здесь ещё не было: нулевая строка остатка, иначе «Заканчивается» его не увидит.
        lock_stock(conn, place, &[product.id])?;
        events::notify(conn, &events::group::place(place.id), events::what::STOCK)?;
        Ok(())
    })
}

/// Товар компании по id; чужой, удалённый и неизвестный — «Товар не найден.»
pub fn active_product(conn: &mut PgConnection, company_id: i64, id: i64) -> AppResult<Product> {
    catalog_product::table
        .find(id)
        .filter(catalog_product::company_id.eq(company_id))
        .filter(catalog_product::is_active.eq(true))
        .select(Product::as_select())
        .first(conn)
        .optional()?
        .ok_or_else(|| AppError::op("Товар не найден."))
}

/// Можно ли убрать товар. Ok(true) — с ним ещё ничего не делали; Ok(false) — есть история.
/// Товар на остатке (и в минусе тоже) или в незаконченном перемещении убрать нельзя.
pub fn can_remove(conn: &mut PgConnection, product: &Product) -> AppResult<bool> {
    let name = &product.name;
    let left: Option<(String, Decimal)> = stock_stock::table
        .inner_join(companies_location::table)
        .filter(stock_stock::product_id.eq(product.id))
        .filter(stock_stock::qty.ne(Decimal::ZERO))
        .order((companies_location::kind.desc(), companies_location::name.asc(), stock_stock::id.asc()))
        .select((companies_location::name, stock_stock::qty))
        .first(conn)
        .optional()?;
    if let Some((place, qty)) = left {
        let (negative, qty, unit) = (qty < Decimal::ZERO, num::fmt(qty), product.unit_label());
        if negative {
            return op(format!("Остаток «{name}» в минусе: «{place}», {qty} {unit}. Сначала добавьте товар до нуля."));
        }
        return op(format!("«{name}» ещё есть на остатке: «{place}», {qty} {unit}. Сначала спишите остаток до нуля."));
    }
    let busy: Option<i32> = stock_transferitem::table
        .inner_join(stock_transfer::table)
        .filter(stock_transferitem::product_id.eq(product.id))
        .filter(stock_transfer::status.eq_any([transfer_status::REQUESTED, transfer_status::SHIPPED]))
        .order(stock_transfer::id.asc())
        .select(stock_transfer::number)
        .first(conn)
        .optional()?;
    if let Some(number) = busy {
        return op(format!("«{name}» есть в незаконченном перемещении №{number}. Сначала закончите его."));
    }
    let used: bool = diesel::select(
        exists(sales_saleitem::table.filter(sales_saleitem::product_id.eq(product.id)))
            .or(exists(stock_movement::table.filter(stock_movement::product_id.eq(product.id))))
            .or(exists(stock_receiptitem::table.filter(stock_receiptitem::product_id.eq(product.id))))
            .or(exists(stock_transferitem::table.filter(stock_transferitem::product_id.eq(product.id))))
            .or(exists(stock_adjustmentitem::table.filter(stock_adjustmentitem::product_id.eq(product.id)))),
    )
    .get_result(conn)?;
    Ok(!used)
}

/// Убирает товар из касс и складов. Запись остаётся («Не продаётся»): касса без связи могла его
/// продать, и такой чек должен дойти. У товара без истории освобождаются и штрихкоды.
pub fn remove_product(conn: &mut PgConnection, company_id: i64, id: i64) -> AppResult<Product> {
    conn.transaction(|conn| {
        let product = active_product(conn, company_id, id)?;
        catalog_product::table.find(id).select(catalog_product::id).for_no_key_update().first::<i64>(conn)?;
        // Остатки заблокированы: приход или продажа не проскочат между проверкой и удалением.
        stock_stock::table
            .filter(stock_stock::product_id.eq(id))
            .order(stock_stock::id.asc())
            .select(stock_stock::id)
            .for_update()
            .load::<i64>(conn)?;
        if can_remove(conn, &product)? {
            diesel::delete(catalog_barcode::table.filter(catalog_barcode::product_id.eq(id))).execute(conn)?;
        }
        let removed = diesel::update(catalog_product::table.find(id))
            .set((catalog_product::is_active.eq(false), catalog_product::updated_at.eq(time::now())))
            .returning(Product::as_returning())
            .get_result(conn)?;
        events::notify_catalog(conn, company_id)?;
        Ok(removed)
    })
}
