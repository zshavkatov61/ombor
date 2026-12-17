//! Продажи магазинов: сводка, график, лучшие товары, чеки (views/sales.py).

use std::collections::HashMap;

use axum::body::Bytes;
use axum::extract::Path;
use axum::response::Response;
use diesel::prelude::*;
use minijinja::Value;
use minijinja::value::Serde;
use rust_decimal::Decimal;
use serde::Serialize;

use super::common::{self, Pager, not_found, period_from, period_value, places_value, render, server_error, to_int};
use super::home::user_names;
use super::sheets::{self, Kind, Table};
use crate::domain::access;
use crate::domain::reports;
use crate::error::AppResult;
use crate::i18n::{self, Locale};
use crate::models::{Device, Location, Product, Sale, SaleItem, Shift, role, sale_kind};
use crate::schema::{catalog_product, companies_device, companies_location, sales_sale, sales_saleitem, sales_shift};
use crate::time::Moment;
use crate::web::Web;

const SALES_ROLES: &[&str] = &[role::COMPANY, role::STORE];

#[derive(Serialize)]
struct SaleRow {
    id: i64,
    number: i32,
    kind: String,
    sold_at: Moment,
    store: String,
    device: String,
    cashier: String,
    paid_cash: Decimal,
    paid_card: Decimal,
    total: Decimal,
}

#[derive(Serialize)]
struct StoreRevenue {
    name: String,
    revenue: Decimal,
}

/// Названия касс по сменам (shift__device).
fn devices_of_shifts(conn: &mut PgConnection, shift_ids: Vec<i64>) -> AppResult<HashMap<i64, (Shift, Device)>> {
    let rows: Vec<(Shift, Device)> = sales_shift::table
        .inner_join(companies_device::table)
        .filter(sales_shift::id.eq_any(shift_ids))
        .select((Shift::as_select(), Device::as_select()))
        .load(conn)?;
    Ok(rows.into_iter().map(|(shift, device)| (shift.id, (shift, device))).collect())
}

pub async fn sales(mut web: Web, body: Bytes) -> Response {
    let cab = match common::enter(&mut web, &body, "sales", SALES_ROLES).await {
        Ok(cab) => cab,
        Err(response) => return response,
    };
    let (user, get) = (cab.user.clone(), cab.get.clone());
    let (period, days) = period_from(&cab.get, 7);
    let (export, locale) = (sheets::wanted(&get), i18n::current());
    let _slot = if export { super::excel::SLOT.acquire().await.ok() } else { None };
    let outcome = web
        .state
        .db
        .run(move |conn| {
            let stores: Vec<Location> = access::own_locations(conn, &user)?.into_iter().filter(|p| p.is_store()).collect();
            let wanted = to_int(get.get("store"));
            let chosen = stores.iter().find(|s| s.id == wanted).cloned();
            let scope: Vec<Location> = match &chosen {
                Some(store) => vec![store.clone()],
                None => stores.clone(),
            };
            let scope_ids: Vec<i64> = scope.iter().map(|s| s.id).collect();
            let filtered = || {
                sales_sale::table
                    .filter(sales_sale::store_id.eq_any(scope_ids.clone()))
                    .filter(sales_sale::sold_at.ge(period.start()))
                    .filter(sales_sale::sold_at.lt(period.end()))
            };
            let count: i64 = filtered().count().get_result(conn)?;
            let pager = Pager::new(count, get.get("page"));
            let (offset, limit) = sheets::window(export, &pager);
            let receipts: Vec<Sale> = filtered()
                .order((sales_sale::sold_at.desc(), sales_sale::id.desc()))
                .offset(offset)
                .limit(limit)
                .select(Sale::as_select())
                .load(conn)?;
            let devices = devices_of_shifts(conn, receipts.iter().map(|s| s.shift_id).collect())?;
            let cashiers = user_names(conn, receipts.iter().filter_map(|s| s.cashier_id).collect())?;
            let names: HashMap<i64, String> = stores.iter().map(|s| (s.id, s.name.clone())).collect();
            let rows: Vec<SaleRow> = receipts
                .iter()
                .map(|s| SaleRow {
                    id: s.id,
                    number: s.number,
                    kind: s.kind.clone(),
                    sold_at: s.sold_at,
                    store: names.get(&s.store_id).cloned().unwrap_or_default(),
                    device: devices.get(&s.shift_id).map(|(_, d)| d.name.clone()).unwrap_or_default(),
                    cashier: s.cashier_id.and_then(|id| cashiers.get(&id).cloned()).unwrap_or_default(),
                    paid_cash: s.paid_cash,
                    paid_card: s.paid_card,
                    total: s.total,
                })
                .collect();
            if export {
                return Ok(Err(sales_book(conn, &rows, locale)?));
            }
            let revenue = reports::sales_by_store(conn, &scope, &period)?;
            let total = reports::sales_total(conn, &scope, &period)?;
            let chart = if period.days() > 1 { reports::sales_by_day(conn, &scope, &period)? } else { Vec::new() };
            // Сортировка устойчивая: при равной выручке магазины остаются по названию.
            let mut by_store: Vec<StoreRevenue> = scope
                .iter()
                .map(|s| StoreRevenue { name: s.name.clone(), revenue: revenue.get(&s.id).copied().unwrap_or(Decimal::ZERO) })
                .collect();
            by_store.sort_by_key(|s| std::cmp::Reverse(s.revenue));
            let top = reports::top_products(conn, &scope, &period, 10)?;
            Ok(Ok(minijinja::context! {
                stores => places_value(&stores),
                chosen => chosen.map(|s| s.id),
                total => Value::from(Serde(&total)),
                chart => Value::from(Serde(&chart)),
                by_store => Value::from(Serde(&by_store)),
                top => Value::from(Serde(&top)),
                page => Value::from(Serde(&pager.page(rows))),
            }))
        })
        .await;
    match outcome {
        Ok(Ok(page)) => {
            let page = minijinja::context! { period => period_value(&period), days => days, ..page };
            render(&mut web, &cab, "cabinet/sales.html", page).await
        }
        Ok(Err(bytes)) => sheets::respond(&web, bytes, "Продажи", "sales", &cab.company.name, locale),
        Err(e) => server_error(&web, e),
    }
}

/// Чеки за период в Excel: лист чеков и лист их строк. У возврата суммы и количество со
/// знаком минус: так итоги в Excel сходятся с выручкой.
fn sales_book(conn: &mut PgConnection, rows: &[SaleRow], locale: Locale) -> AppResult<Vec<u8>> {
    let sign = |row: &SaleRow| if row.kind == sale_kind::RETURN { -Decimal::ONE } else { Decimal::ONE };
    let mut receipts = Table::new(locale, "Чеки")
        .col("Чек", 9.0, Kind::Qty)
        .col("Вид", 12.0, Kind::Text)
        .col("Время", 17.0, Kind::Time)
        .col("Магазин", 24.0, Kind::Text)
        .col("Касса", 18.0, Kind::Text)
        .col("Кассир", 20.0, Kind::Text)
        .col("Наличные", 15.0, Kind::Money)
        .col("Карта", 15.0, Kind::Money)
        .col("Итого", 15.0, Kind::Money);
    for r in rows.iter().take(sheets::LIMIT as usize + 1) {
        let kind = receipts.t(sale_kind::label(&r.kind)).into_owned();
        receipts.push(vec![
            r.number.into(),
            kind.into(),
            r.sold_at.into(),
            r.store.as_str().into(),
            r.device.as_str().into(),
            r.cashier.as_str().into(),
            (r.paid_cash * sign(r)).into(),
            (r.paid_card * sign(r)).into(),
            (r.total * sign(r)).into(),
        ]);
    }
    let by_id: std::collections::HashMap<i64, &SaleRow> = rows.iter().map(|r| (r.id, r)).collect();
    let items: Vec<(SaleItem, Product)> = sales_saleitem::table
        .inner_join(catalog_product::table)
        .filter(sales_saleitem::sale_id.eq_any(by_id.keys().copied().collect::<Vec<_>>()))
        .order((sales_saleitem::sale_id.desc(), sales_saleitem::id.asc()))
        .limit(sheets::LIMIT + 1)
        .select((SaleItem::as_select(), Product::as_select()))
        .load(conn)?;
    let mut lines = Table::new(locale, "Строки")
        .col("Чек", 9.0, Kind::Qty)
        .col("Вид", 12.0, Kind::Text)
        .col("Время", 17.0, Kind::Time)
        .col("Магазин", 24.0, Kind::Text)
        .col("Товар", 36.0, Kind::Text)
        .col("Артикул", 14.0, Kind::Text)
        .col("Единица", 9.0, Kind::Text)
        .col("Количество", 12.0, Kind::Qty)
        .col("Цена", 15.0, Kind::Money)
        .col("Сумма", 15.0, Kind::Money);
    for (item, product) in &items {
        let Some(r) = by_id.get(&item.sale_id) else { continue };
        let (kind, unit) = (lines.t(sale_kind::label(&r.kind)).into_owned(), lines.t(product.unit_label()).into_owned());
        // Название — как в чеке: у товара его могли с тех пор поменять.
        let name = if item.name.is_empty() { product.name.as_str() } else { item.name.as_str() };
        lines.push(vec![
            r.number.into(),
            kind.into(),
            r.sold_at.into(),
            r.store.as_str().into(),
            name.into(),
            product.sku.as_str().into(),
            unit.into(),
            (item.qty * sign(r)).into(),
            item.price.into(),
            (item.total * sign(r)).into(),
        ]);
    }
    sheets::book(&[receipts, lines])
}

#[derive(Serialize)]
struct SaleItemRow {
    name: String,
    qty: Decimal,
    price: Decimal,
    total: Decimal,
}

#[derive(Serialize)]
struct ReturnRow {
    id: i64,
    number: i32,
    sold_at: Moment,
    total: Decimal,
}

pub async fn sale_detail(mut web: Web, Path(pk): Path<String>, body: Bytes) -> Response {
    let Some(pk) = common::pk(&pk) else { return not_found(&web) };
    let cab = match common::enter(&mut web, &body, "sales_detail", SALES_ROLES).await {
        Ok(cab) => cab,
        Err(response) => return response,
    };
    let user = cab.user.clone();
    let outcome = web
        .state
        .db
        .run(move |conn| {
            let own: Vec<i64> = access::own_locations(conn, &user)?.iter().map(|p| p.id).collect();
            let sale: Option<Sale> = sales_sale::table
                .filter(sales_sale::id.eq(pk))
                .filter(sales_sale::store_id.eq_any(&own))
                .select(Sale::as_select())
                .first(conn)
                .optional()?;
            let Some(sale) = sale else { return Ok(None) };
            let store: String = companies_location::table.find(sale.store_id).select(companies_location::name).first(conn)?;
            let shift = devices_of_shifts(conn, vec![sale.shift_id])?.remove(&sale.shift_id);
            let cashier = user_names(conn, sale.cashier_id.into_iter().collect())?;
            let origin: Option<(i64, i32)> = match sale.origin_id {
                Some(id) => sales_sale::table.find(id).select((sales_sale::id, sales_sale::number)).first(conn).optional()?,
                None => None,
            };
            let items: Vec<SaleItem> = sales_saleitem::table
                .filter(sales_saleitem::sale_id.eq(sale.id))
                .order(sales_saleitem::id.asc())
                .select(SaleItem::as_select())
                .load(conn)?;
            let items: Vec<SaleItemRow> =
                items.into_iter().map(|i| SaleItemRow { name: i.name, qty: i.qty, price: i.price, total: i.total }).collect();
            let returns: Vec<Sale> = sales_sale::table
                .filter(sales_sale::origin_id.eq(sale.id))
                .order((sales_sale::sold_at.desc(), sales_sale::id.desc()))
                .select(Sale::as_select())
                .load(conn)?;
            let returns: Vec<ReturnRow> = returns
                .into_iter()
                .map(|r| ReturnRow { id: r.id, number: r.number, sold_at: r.sold_at, total: r.total })
                .collect();
            let (shift_number, device) = match &shift {
                Some((shift, device)) => (shift.number, device.name.clone()),
                None => (0, String::new()),
            };
            Ok(Some(minijinja::context! {
                sale => minijinja::context! {
                    id => sale.id,
                    number => sale.number,
                    kind_label => sale_kind::label(&sale.kind),
                    store => store,
                    device => device,
                    sold_at => Value::from(Serde(&sale.sold_at)),
                    cashier => sale.cashier_id.and_then(|id| cashier.get(&id).cloned()).unwrap_or_default(),
                    shift_number => shift_number,
                    origin => origin.map(|(id, number)| minijinja::context! { id => id, number => number }),
                    fiscal_sign => sale.fiscal_sign.clone(),
                    fiscal_terminal => sale.fiscal_terminal.clone(),
                    fiscal_number => sale.fiscal_number.clone(),
                    has_discount => !sale.discount.is_zero(),
                    discount => sale.discount.to_string(),
                    total => sale.total.to_string(),
                    paid_cash => sale.paid_cash.to_string(),
                    paid_card => sale.paid_card.to_string(),
                },
                items => Value::from(Serde(&items)),
                returns => Value::from(Serde(&returns)),
            }))
        })
        .await;
    match outcome {
        Ok(Some(page)) => render(&mut web, &cab, "cabinet/sale_detail.html", page).await,
        Ok(None) => not_found(&web),
        Err(e) => server_error(&web, e),
    }
}
