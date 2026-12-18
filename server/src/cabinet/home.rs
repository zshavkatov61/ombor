//! Обзор (views/home.py): у компании, склада и магазина свой.

use std::collections::{BTreeMap, HashMap};

use axum::body::Bytes;
use axum::response::Response;
use diesel::prelude::*;
use minijinja::Value;
use minijinja::value::Serde;
use rust_decimal::Decimal;
use serde::Serialize;

use super::common::{self, ANY_ROLE, render, server_error};
use crate::domain::access;
use crate::domain::reports::{self, Period};
use crate::domain::stock;
use crate::error::AppResult;
use crate::models::{Location, Product, Stock, Transfer, User, place_kind, transfer_status};
use crate::schema::{
    catalog_product, companies_device, companies_location, stock_stock, stock_transfer, stock_transferitem, users_user,
};
use crate::web::Web;

const PERIODS: [(&str, i64); 3] = [("Сегодня", 1), ("7 дней", 7), ("30 дней", 30)];

/// Строка таблицы перемещений: номер, откуда, куда, число строк, кто создал.
#[derive(Serialize, Clone)]
pub struct TransferRow {
    pub id: i64,
    pub number: i32,
    pub status: String,
    pub status_label: &'static str,
    pub source: String,
    pub target: String,
    pub source_is_store: bool,
    pub lines: i64,
    pub created_at: crate::time::Moment,
    pub created_by: String,
    /// Строки с недостачей, по которым отправитель ещё не решил. Считает только список
    /// перемещений: в очередях на главной принятых документов нет.
    pub unsettled: i64,
}

/// Названия мест, число строк и авторы для списка перемещений (select_related и annotate).
pub fn transfer_rows(conn: &mut PgConnection, transfers: Vec<Transfer>) -> AppResult<Vec<TransferRow>> {
    let ids: Vec<i64> = transfers.iter().map(|t| t.id).collect();
    let mut place_ids: Vec<i64> = transfers.iter().flat_map(|t| [t.source_id, t.target_id]).collect();
    place_ids.sort_unstable();
    place_ids.dedup();
    let places: HashMap<i64, Location> = companies_location::table
        .filter(companies_location::id.eq_any(&place_ids))
        .select(Location::as_select())
        .load(conn)?
        .into_iter()
        .map(|place| (place.id, place))
        .collect();
    let lines: HashMap<i64, i64> = stock_transferitem::table
        .filter(stock_transferitem::transfer_id.eq_any(&ids))
        .group_by(stock_transferitem::transfer_id)
        .select((stock_transferitem::transfer_id, diesel::dsl::count_star()))
        .load::<(i64, i64)>(conn)?
        .into_iter()
        .collect();
    let authors = user_names(conn, transfers.iter().filter_map(|t| t.created_by_id).collect())?;
    Ok(transfers
        .into_iter()
        .map(|t| {
            let source = places.get(&t.source_id);
            TransferRow {
                id: t.id,
                number: t.number,
                status_label: t.status_label(),
                status: t.status.clone(),
                source: source.map(|p| p.name.clone()).unwrap_or_default(),
                source_is_store: source.is_some_and(Location::is_store),
                target: places.get(&t.target_id).map(|p| p.name.clone()).unwrap_or_default(),
                lines: lines.get(&t.id).copied().unwrap_or(0),
                created_at: t.created_at,
                created_by: t.created_by_id.and_then(|id| authors.get(&id).cloned()).unwrap_or_default(),
                unsettled: 0,
            }
        })
        .collect())
}

/// display_name пользователей по id (пусто, если пользователя нет).
pub fn user_names(conn: &mut PgConnection, mut ids: Vec<i64>) -> AppResult<HashMap<i64, String>> {
    ids.sort_unstable();
    ids.dedup();
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let users: Vec<User> = users_user::table.filter(users_user::id.eq_any(&ids)).select(User::as_select()).load(conn)?;
    Ok(users.into_iter().map(|u| (u.id, u.display_name().to_string())).collect())
}

/// Остаток, который подходит к минимуму.
#[derive(Serialize)]
struct LowRow {
    product_id: i64,
    product: String,
    location: String,
    qty: Decimal,
    unit: &'static str,
    min_stock: Decimal,
}

/// low_stock(places): остаток не больше минимума у продаваемых товаров с заданным минимумом
/// (своим у места или общим из карточки товара).
fn low_stock(conn: &mut PgConnection, places: &[i64], limit: Option<i64>) -> AppResult<(Vec<LowRow>, i64)> {
    let filtered = || {
        stock_stock::table
            .inner_join(catalog_product::table)
            .inner_join(companies_location::table)
            .filter(stock_stock::location_id.eq_any(places.to_vec()))
            .filter(catalog_product::is_active.eq(true))
            .filter(stock::is_low())
    };
    let count: i64 = filtered().count().get_result(conn)?;
    let rows: Vec<(Stock, Product, Location, Decimal)> = filtered()
        .order((stock_stock::qty.asc(), catalog_product::name.asc(), stock_stock::id.asc()))
        .limit(limit.unwrap_or(i64::MAX))
        .select((Stock::as_select(), Product::as_select(), Location::as_select(), stock::place_minimum()))
        .load(conn)?;
    let rows = rows
        .into_iter()
        .map(|(stock, product, location, minimum)| LowRow {
            product_id: product.id,
            unit: product.unit_label(),
            product: product.name,
            location: location.name,
            qty: stock.qty,
            min_stock: minimum,
        })
        .collect();
    Ok((rows, count))
}

/// Перемещения по условию, по возрастанию id (старые сверху), не больше десяти.
fn first_transfers(
    conn: &mut PgConnection,
    filter: impl FnOnce(stock_transfer::BoxedQuery<'static, diesel::pg::Pg>) -> stock_transfer::BoxedQuery<'static, diesel::pg::Pg>,
) -> AppResult<Vec<TransferRow>> {
    let query = filter(stock_transfer::table.into_boxed());
    let transfers: Vec<Transfer> = query.order(stock_transfer::id.asc()).limit(10).select(Transfer::as_select()).load(conn)?;
    transfer_rows(conn, transfers)
}

#[derive(Serialize)]
struct Totals {
    label: &'static str,
    days: i64,
    revenue: Decimal,
    receipts: i64,
    returns: Decimal,
    profit: Decimal,
}

#[derive(Serialize)]
struct StoreRow {
    place: StorePlace,
    revenue: Vec<Decimal>,
}

#[derive(Serialize)]
struct StorePlace {
    id: i64,
    name: String,
    kassas: i64,
}

/// Главная: очередь перемещений, что заканчивается, продажи.
pub async fn home(mut web: Web, body: Bytes) -> Response {
    let cab = match common::enter(&mut web, &body, "home", ANY_ROLE).await {
        Ok(cab) => cab,
        Err(response) => return response,
    };
    let user = cab.user.clone();
    let company_id = cab.company.id;
    let loaded = web.state.db.run(move |conn| build(conn, &user, company_id)).await;
    match loaded {
        Ok((template, page)) => render(&mut web, &cab, template, page).await,
        Err(e) => server_error(&web, e),
    }
}

fn build(conn: &mut PgConnection, user: &User, company_id: i64) -> AppResult<(&'static str, Value)> {
    let places: Vec<Location> = access::own_locations(conn, user)?.into_iter().filter(|p| p.is_active).collect();
    let ids: Vec<i64> = places.iter().map(|p| p.id).collect();
    let to_ship = first_transfers(conn, |q| {
        q.filter(stock_transfer::source_id.eq_any(ids.clone())).filter(stock_transfer::status.eq(transfer_status::REQUESTED))
    })?;
    let to_receive = first_transfers(conn, |q| {
        q.filter(stock_transfer::target_id.eq_any(ids.clone())).filter(stock_transfer::status.eq(transfer_status::SHIPPED))
    })?;
    let (low, low_count) = low_stock(conn, &ids, Some(10))?;
    let negative_count: i64 = stock_stock::table
        .filter(stock_stock::location_id.eq_any(&ids))
        .filter(stock_stock::qty.lt(Decimal::ZERO))
        .count()
        .get_result(conn)?;
    let common = minijinja::context! {
        to_ship => Value::from(Serde(&to_ship)),
        to_receive => Value::from(Serde(&to_receive)),
        low => Value::from(Serde(&low)),
        low_count => low_count,
        negative_count => negative_count,
    };
    if user.is_warehouse() {
        let partners: Vec<Location> =
            access::visible_locations(conn, user)?.into_iter().filter(|p| p.kind == place_kind::STORE && p.is_active).collect();
        let page = minijinja::context! { partners => common::places_value(&partners), ..common };
        return Ok(("cabinet/home_warehouse.html", page));
    }
    let stores: Vec<Location> = places.iter().filter(|p| p.is_store()).cloned().collect();
    let mut totals = Vec::new();
    for (label, days) in PERIODS {
        let total = reports::sales_total(conn, &stores, &Period::last_days(days))?;
        totals.push(Totals {
            label,
            days,
            revenue: total.revenue,
            receipts: total.receipts,
            returns: total.returns,
            profit: total.profit,
        });
    }
    let chart = reports::sales_by_day(conn, &stores, &Period::last_days(30))?;
    let sales = minijinja::context! {
        totals => Value::from(Serde(&totals)),
        chart => Value::from(Serde(&chart)),
        ..common
    };
    if user.is_store() {
        let here = user.location_id;
        let waiting = first_transfers(conn, |q| {
            q.filter(stock_transfer::target_id.nullable().eq(here)).filter(stock_transfer::status.eq(transfer_status::REQUESTED))
        })?;
        let page = minijinja::context! { waiting => Value::from(Serde(&waiting)), ..sales };
        return Ok(("cabinet/home_store.html", page));
    }
    let mut by_period: Vec<BTreeMap<i64, Decimal>> = Vec::new();
    for (_, days) in PERIODS {
        by_period.push(reports::sales_by_store(conn, &stores, &Period::last_days(days))?);
    }
    let store_ids: Vec<i64> = stores.iter().map(|s| s.id).collect();
    let kassas: HashMap<i64, i64> = companies_device::table
        .filter(companies_device::location_id.eq_any(&store_ids))
        .filter(companies_device::is_active.eq(true))
        .group_by(companies_device::location_id)
        .select((companies_device::location_id, diesel::dsl::count_star()))
        .load::<(i64, i64)>(conn)?
        .into_iter()
        .collect();
    let rows: Vec<StoreRow> = stores
        .iter()
        .map(|store| StoreRow {
            place: StorePlace { id: store.id, name: store.name.clone(), kassas: kassas.get(&store.id).copied().unwrap_or(0) },
            revenue: by_period.iter().map(|revenue| revenue.get(&store.id).copied().unwrap_or(Decimal::ZERO)).collect(),
        })
        .collect();
    let has_products: bool =
        diesel::select(diesel::dsl::exists(catalog_product::table.filter(catalog_product::company_id.eq(company_id))))
            .get_result(conn)?;
    let page = minijinja::context! {
        stores => Value::from(Serde(&rows)),
        has_places => !places.is_empty(),
        has_products => has_products,
        ..sales
    };
    Ok(("cabinet/home_company.html", page))
}
