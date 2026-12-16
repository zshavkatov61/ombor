//! Приём смен и чеков с касс (sales/services.py).
//!
//! Касса работает без интернета, поэтому каждый чек имеет uuid, созданный на кассе:
//! повторная отправка того же чека ничего не меняет.

use std::collections::{BTreeMap, HashMap};

use chrono::TimeDelta;
use diesel::prelude::*;
use rust_decimal::Decimal;
use serde_json::{Map, Value};
use uuid::Uuid;

use crate::domain::py;
use crate::domain::stock::{self, Entry, parse_money, parse_qty};
use crate::error::{AppError, AppResult, op};
use crate::models::{Device, Location, Product, Sale, SaleItem, Shift, User, movement_kind, sale_kind};
use crate::num;
use crate::schema::{catalog_product, companies_location, sales_sale, sales_saleitem, sales_shift};
use crate::time::{self, Moment};

pub const MAX_ITEMS: usize = 500;

/// UUID(str(value)): ошибка «Неверный {what}.».
pub fn parse_uuid(value: &Value, what: &str) -> AppResult<Uuid> {
    py::uuid_of(&py::str_of(value)).ok_or_else(|| AppError::Op(format!("Неверный {what}.")))
}

/// Время с поясом. Часы на компьютере могут спешить: в будущее дальше минуты продажи не пишем.
pub fn parse_time(value: &Value, what: &str) -> AppResult<Moment> {
    let Some(moment) = time::parse_aware(&py::str_of(value)) else {
        return op(format!("{what}: неверное время."));
    };
    Ok(moment.min(time::now() + TimeDelta::minutes(1)))
}

/// Номер смены или чека: целое JSON (не bool и не дробь) от 1 до 1 999 999 999.
pub fn parse_number(value: &Value) -> AppResult<i32> {
    match value {
        Value::Number(number) => match number.as_i64() {
            Some(n) if 0 < n && n < 2_000_000_000 => Ok(n as i32),
            _ => op("Неверный номер."),
        },
        _ => op("Неверный номер."),
    }
}

/// data.get(key, 0): отсутствующий ключ — ноль, а явный null — ошибка разбора.
fn or_zero<'a>(data: &'a Map<String, Value>, key: &str, zero: &'a Value) -> &'a Value {
    data.get(key).unwrap_or(zero)
}

/// Смена кассы: создаётся при первом приёме, закрывается, когда касса пришлёт closed_at.
pub fn save_shift(conn: &mut PgConnection, device: &Device, user: &User, data: &Map<String, Value>) -> AppResult<Shift> {
    conn.transaction(|conn| {
        let uuid = parse_uuid(py::get(data, "uuid"), "uuid смены")?;
        // get_or_create(defaults=...): значения для новой смены разбираются до поиска,
        // поэтому их ошибки видны и при повторной отправке существующей смены.
        let zero = Value::from(0);
        let number = parse_number(py::get(data, "number"))?;
        let opened_at = parse_time(py::get(data, "opened_at"), "Открытие смены")?;
        let opening_cash = parse_money(or_zero(data, "opening_cash", &zero), "Деньги на начало")?;
        let mut shift = match find_shift(conn, uuid)? {
            Some(shift) => shift,
            None => {
                let created: Option<Shift> = diesel::insert_into(sales_shift::table)
                    .values((
                        sales_shift::uuid.eq(uuid),
                        sales_shift::device_id.eq(device.id),
                        sales_shift::store_id.eq(device.location_id),
                        sales_shift::number.eq(number),
                        sales_shift::cashier_id.eq(Some(user.id)),
                        sales_shift::opened_at.eq(opened_at),
                        sales_shift::closed_at.eq(None::<Moment>),
                        sales_shift::opening_cash.eq(opening_cash),
                        sales_shift::closing_cash.eq(None::<Decimal>),
                    ))
                    .on_conflict(sales_shift::uuid)
                    .do_nothing()
                    .returning(Shift::as_returning())
                    .get_result(conn)
                    .optional()?;
                match created {
                    Some(shift) => shift,
                    // Ту же смену только что сохранил соседний запрос.
                    None => find_shift(conn, uuid)?.ok_or(AppError::NotFound)?,
                }
            }
        };
        if shift.device_id != device.id {
            return op("Смена открыта на другой кассе.");
        }
        if py::truthy(py::get(data, "closed_at")) && shift.closed_at.is_none() {
            let closed_at = parse_time(py::get(data, "closed_at"), "Закрытие смены")?;
            let closing_cash = parse_money(or_zero(data, "closing_cash", &zero), "Деньги на конец")?;
            shift = diesel::update(sales_shift::table.find(shift.id))
                .set((sales_shift::closed_at.eq(Some(closed_at)), sales_shift::closing_cash.eq(Some(closing_cash))))
                .returning(Shift::as_returning())
                .get_result(conn)?;
        }
        Ok(shift)
    })
}

fn find_shift(conn: &mut PgConnection, uuid: Uuid) -> AppResult<Option<Shift>> {
    Ok(sales_shift::table.filter(sales_shift::uuid.eq(uuid)).select(Shift::as_select()).first(conn).optional()?)
}

/// Строка чека до сохранения.
struct NewItem {
    product_id: i64,
    name: String,
    qty: Decimal,
    price: Decimal,
    total: Decimal,
    cost: Decimal,
    mark_code: String,
}

fn parse_items(conn: &mut PgConnection, company_id: i64, raw: &Value) -> AppResult<Vec<NewItem>> {
    let rows = match raw {
        Value::Array(rows) if !rows.is_empty() && rows.len() <= MAX_ITEMS => rows,
        _ => return op("В чеке нет товаров."),
    };
    let Some(ids) = stock::product_ids(rows) else {
        return op("Список товаров заполнен неверно.");
    };
    let found: Vec<Product> =
        catalog_product::table.filter(catalog_product::id.eq_any(&ids)).select(Product::as_select()).load(conn)?;
    let products: HashMap<i64, Product> = found.into_iter().map(|product| (product.id, product)).collect();
    let mut items = Vec::with_capacity(rows.len());
    for (row, id) in rows.iter().zip(&ids) {
        let Some(product) = products.get(id).filter(|p| p.company_id == company_id) else {
            return op("Товар не найден.");
        };
        let row = row.as_object().ok_or_else(|| AppError::op("Список товаров заполнен неверно."))?;
        let qty = parse_qty(py::get(row, "qty"), product, false)?;
        let price = parse_money(py::get(row, "price"), "Цена")?;
        let total = parse_money(py::get(row, "total"), "Сумма")?;
        if total > num::quantize_half_up(price * qty, num::MONEY_DP) {
            return op(format!("«{name}»: сумма больше, чем цена на количество.", name = product.name));
        }
        let name = py::get(row, "name");
        let name = if py::truthy(name) { py::str_of(name) } else { product.name.clone() };
        let mark_code = py::get(row, "mark_code");
        let mark_code = if py::truthy(mark_code) { py::cut(&py::str_of(mark_code), 200) } else { String::new() };
        items.push(NewItem {
            product_id: product.id,
            name: py::cut(&name, 250),
            qty,
            price,
            total,
            cost: product.cost_price,
            mark_code,
        });
    }
    Ok(items)
}

/// Вернуть можно не больше, чем продали по этому чеку с учётом прошлых возвратов.
/// Закупочная цена возврата берётся из исходного чека.
fn check_return(conn: &mut PgConnection, origin: &Sale, items: &mut [NewItem], total: Decimal) -> AppResult<()> {
    let mut left: HashMap<i64, Decimal> = HashMap::new();
    let mut costs: HashMap<i64, Decimal> = HashMap::new();
    let sold: Vec<SaleItem> = sales_saleitem::table
        .filter(sales_saleitem::sale_id.eq(origin.id))
        .order(sales_saleitem::id.asc())
        .select(SaleItem::as_select())
        .load(conn)?;
    for item in &sold {
        *left.entry(item.product_id).or_default() += item.qty;
        costs.insert(item.product_id, item.cost);
    }
    let returns: Vec<(i64, Decimal)> =
        sales_sale::table.filter(sales_sale::origin_id.eq(origin.id)).select((sales_sale::id, sales_sale::total)).load(conn)?;
    let mut paid_left = origin.total;
    for (_, returned) in &returns {
        paid_left -= *returned;
    }
    let return_ids: Vec<i64> = returns.iter().map(|(id, _)| *id).collect();
    let returned: Vec<(i64, Decimal)> = sales_saleitem::table
        .filter(sales_saleitem::sale_id.eq_any(&return_ids))
        .select((sales_saleitem::product_id, sales_saleitem::qty))
        .load(conn)?;
    for (product_id, qty) in returned {
        *left.entry(product_id).or_default() -= qty;
    }
    for item in items.iter_mut() {
        let rest = left.entry(item.product_id).or_default();
        *rest -= item.qty;
        if *rest < Decimal::ZERO {
            return op(format!(
                "«{name}»: по чеку №{number} можно вернуть меньше, чем {qty}.",
                name = item.name,
                number = origin.number,
                qty = num::fmt(item.qty)
            ));
        }
        if let Some(cost) = costs.get(&item.product_id) {
            item.cost = *cost;
        }
    }
    if total > paid_left {
        return op(format!("Сумма возврата больше остатка по чеку №{number}.", number = origin.number));
    }
    Ok(())
}

/// Чек продажи или возврата. Повтор того же uuid возвращает уже сохранённый чек.
pub fn save_sale(conn: &mut PgConnection, device: &Device, user: &User, data: &Map<String, Value>) -> AppResult<Sale> {
    conn.transaction(|conn| {
        let uuid = parse_uuid(py::get(data, "uuid"), "uuid чека")?;
        // Блокировка смены ставит чеки одной кассы в очередь, поэтому два одновременных
        // повтора одного чека не проведут его дважды.
        let shift_uuid = parse_uuid(py::get(data, "shift"), "uuid смены")?;
        let shift: Option<Shift> = sales_shift::table
            .filter(sales_shift::uuid.eq(shift_uuid))
            .filter(sales_shift::device_id.eq(device.id))
            .for_update()
            .select(Shift::as_select())
            .first(conn)
            .optional()?;
        let Some(shift) = shift else {
            return op("Смена не найдена.");
        };
        let existing: Option<Sale> = sales_sale::table
            .filter(sales_sale::uuid.eq(uuid))
            .order((sales_sale::sold_at.desc(), sales_sale::id.desc()))
            .select(Sale::as_select())
            .first(conn)
            .optional()?;
        if let Some(existing) = existing {
            if existing.store_id != device.location_id {
                return op("Чек принадлежит другому магазину.");
            }
            return Ok(existing);
        }

        let kind = match py::get(data, "kind") {
            Value::String(kind) if kind == sale_kind::SALE || kind == sale_kind::RETURN => kind.as_str(),
            _ => return op("Неверный вид чека."),
        };
        let store: Location = companies_location::table.find(device.location_id).select(Location::as_select()).first(conn)?;
        let mut items = parse_items(conn, store.company_id, py::get(data, "items"))?;
        let zero = Value::from(0);
        let total = parse_money(py::get(data, "total"), "Итого")?;
        let cash = parse_money(or_zero(data, "paid_cash", &zero), "Наличные")?;
        let card = parse_money(or_zero(data, "paid_card", &zero), "Карта")?;
        if total != items.iter().map(|item| item.total).sum::<Decimal>() {
            return op("Итог чека не равен сумме строк.");
        }
        if cash + card != total {
            return op("Оплата не равна итогу чека.");
        }

        let mut origin_id = None;
        if kind == sale_kind::RETURN {
            let origin_uuid = parse_uuid(py::get(data, "origin"), "uuid исходного чека")?;
            let origin: Option<Sale> = sales_sale::table
                .filter(sales_sale::uuid.eq(origin_uuid))
                .filter(sales_sale::store_id.eq(store.id))
                .filter(sales_sale::kind.eq(sale_kind::SALE))
                .order((sales_sale::sold_at.desc(), sales_sale::id.desc()))
                .for_update()
                .select(Sale::as_select())
                .first(conn)
                .optional()?;
            let Some(origin) = origin else {
                return op("Исходный чек не найден.");
            };
            check_return(conn, &origin, &mut items, total)?;
            origin_id = Some(origin.id);
        }

        let gross: Decimal = items.iter().map(|item| num::quantize_half_up(item.price * item.qty, num::MONEY_DP)).sum();
        // Не словарь в fiscal Django ронял с ошибкой 500; здесь такой fiscal просто пуст.
        let fiscal = match py::get(data, "fiscal") {
            Value::Object(fiscal) => Some(fiscal),
            _ => None,
        };
        let fiscal_text = |key: &str, limit: usize| -> String {
            match fiscal.map(|fiscal| py::get(fiscal, key)) {
                Some(value) if py::truthy(value) => py::cut(&py::str_of(value), limit),
                _ => String::new(),
            }
        };
        let number = parse_number(py::get(data, "number"))?;
        let sold_at = parse_time(py::get(data, "sold_at"), "Время продажи")?;
        let sale: Sale = diesel::insert_into(sales_sale::table)
            .values((
                sales_sale::uuid.eq(uuid),
                sales_sale::kind.eq(kind),
                sales_sale::origin_id.eq(origin_id),
                sales_sale::shift_id.eq(shift.id),
                sales_sale::store_id.eq(store.id),
                sales_sale::cashier_id.eq(Some(user.id)),
                sales_sale::number.eq(number),
                sales_sale::total.eq(total),
                sales_sale::discount.eq(gross - total),
                sales_sale::paid_cash.eq(cash),
                sales_sale::paid_card.eq(card),
                sales_sale::sold_at.eq(sold_at),
                sales_sale::created_at.eq(time::now()),
                sales_sale::fiscal_driver.eq(fiscal_text("driver", 30)),
                sales_sale::fiscal_terminal.eq(fiscal_text("terminal", 40)),
                sales_sale::fiscal_number.eq(fiscal_text("number", 40)),
                sales_sale::fiscal_sign.eq(fiscal_text("sign", 60)),
                sales_sale::fiscal_url.eq(fiscal_text("url", 500)),
            ))
            .returning(Sale::as_returning())
            .get_result(conn)?;
        let rows: Vec<_> = items
            .iter()
            .map(|item| {
                (
                    sales_saleitem::sale_id.eq(sale.id),
                    sales_saleitem::product_id.eq(item.product_id),
                    sales_saleitem::name.eq(&item.name),
                    sales_saleitem::qty.eq(item.qty),
                    sales_saleitem::price.eq(item.price),
                    sales_saleitem::total.eq(item.total),
                    sales_saleitem::cost.eq(item.cost),
                    sales_saleitem::mark_code.eq(&item.mark_code),
                )
            })
            .collect();
        diesel::insert_into(sales_saleitem::table).values(&rows).execute(conn)?;
        // Продажа уменьшает остаток, возврат увеличивает; одинаковые товары складываются.
        let sign = if kind == sale_kind::SALE { Decimal::NEGATIVE_ONE } else { Decimal::ONE };
        let mut deltas: BTreeMap<i64, Decimal> = BTreeMap::new();
        for item in &items {
            *deltas.entry(item.product_id).or_default() += sign * item.qty;
        }
        let movement = if kind == sale_kind::SALE { movement_kind::SALE } else { movement_kind::RETURN };
        let entry = Entry { kind: movement, doc_id: sale.id, user, happened_at: Some(sale.sold_at), allow_negative: true };
        stock::move_stock(conn, &store, &deltas, entry)?;
        Ok(sale)
    })
}
