//! Отчёты: сколько пришло, сколько ушло в магазины, сколько осталось и продано (stock/reports.py).
//!
//! Запросы те же, что строил Django для Postgres, поэтому суммы приходят с тем же числом знаков:
//! пустой отчёт даёт 0, деньги — два знака, количества — три, себестоимость cost*qty — пять.

use std::collections::{BTreeMap, HashMap};

use chrono::{LocalResult, NaiveDate, NaiveTime, Offset, TimeDelta, TimeZone, Utc};
use diesel::prelude::*;
use diesel::sql_types::{Array, BigInt, Date, Nullable, Numeric, Text, Timestamptz};
use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;
use serde::Serialize;
use serde::ser::SerializeStruct;

use crate::error::AppResult;
use crate::models::{Location, Product, movement_kind, transfer_status};
use crate::time::{self, Moment};

/// Дни включительно, по ташкентскому времени.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Period {
    pub first: NaiveDate,
    pub last: NaiveDate,
}

/// В шаблоны период уходит с числом дней: {first, last, days}.
impl Serialize for Period {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut state = serializer.serialize_struct("Period", 3)?;
        state.serialize_field("first", &self.first)?;
        state.serialize_field("last", &self.last)?;
        state.serialize_field("days", &self.days())?;
        state.end()
    }
}

/// timezone.localdate(): сегодня по часам кабинета.
pub fn today() -> NaiveDate {
    time::now().with_timezone(&time::ZONE).date_naive()
}

/// Полночь дня в поясе кабинета (timezone.make_aware(datetime.combine(day, time.min))).
pub fn midnight(day: NaiveDate) -> Moment {
    let naive = day.and_time(NaiveTime::MIN);
    match time::ZONE.from_local_datetime(&naive) {
        LocalResult::Single(moment) | LocalResult::Ambiguous(moment, _) => moment.with_timezone(&Utc),
        LocalResult::None => {
            // Перевод часов: zoneinfo с fold=0 берёт смещение до перехода.
            let before = time::ZONE.offset_from_utc_datetime(&(naive - TimeDelta::days(1))).fix();
            Utc.from_utc_datetime(&(naive - TimeDelta::seconds(i64::from(before.local_minus_utc()))))
        }
    }
}

impl Period {
    pub fn new(first: NaiveDate, last: NaiveDate) -> Period {
        Period { first, last }
    }

    /// Начало первого дня.
    pub fn start(&self) -> Moment {
        midnight(self.first)
    }

    /// Начало дня после последнего (граница не входит).
    pub fn end(&self) -> Moment {
        midnight(self.last.succ_opt().unwrap_or(self.last))
    }

    pub fn days(&self) -> i64 {
        (self.last - self.first).num_days() + 1
    }

    /// Последние days дней, включая сегодня.
    pub fn last_days(days: i64) -> Period {
        let today = today();
        let first = today.checked_sub_signed(TimeDelta::days(days - 1)).unwrap_or(NaiveDate::MIN);
        Period { first, last: today }
    }
}

fn ids(places: &[Location]) -> Vec<i64> {
    places.iter().map(|place| place.id).collect()
}

/// Возвраты вычитаются из продаж.
const SIGNED_TOTAL: &str = "SUM(CASE WHEN s.kind = 'return' THEN (-1 * s.total) ELSE s.total END)";

#[derive(QueryableByName)]
struct Totals {
    #[diesel(sql_type = Numeric)]
    revenue: Decimal,
    #[diesel(sql_type = BigInt)]
    receipts: i64,
    #[diesel(sql_type = Numeric)]
    returns: Decimal,
}

#[derive(QueryableByName)]
struct Single {
    #[diesel(sql_type = Numeric)]
    value: Decimal,
}

/// Итоги продаж: выручка за вычетом возвратов, число чеков продажи, сумма возвратов и прибыль.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SalesTotal {
    pub revenue: Decimal,
    pub receipts: i64,
    pub returns: Decimal,
    pub profit: Decimal,
}

pub fn sales_total(conn: &mut PgConnection, stores: &[Location], period: &Period) -> AppResult<SalesTotal> {
    let totals: Totals = diesel::sql_query(format!(
        "SELECT COALESCE({SIGNED_TOTAL}, 0) AS revenue,
                COUNT(s.id) FILTER (WHERE s.kind = 'sale') AS receipts,
                COALESCE(SUM(s.total) FILTER (WHERE s.kind = 'return'), 0) AS returns
         FROM sales_sale s
         WHERE s.sold_at >= $1 AND s.sold_at < $2 AND s.store_id = ANY($3)"
    ))
    .bind::<Timestamptz, _>(period.start())
    .bind::<Timestamptz, _>(period.end())
    .bind::<Array<BigInt>, _>(ids(stores))
    .get_result(conn)?;
    let cost: Single = diesel::sql_query(
        "SELECT COALESCE(SUM(CASE WHEN s.kind = 'return' THEN (-1 * (i.cost * i.qty)) ELSE (i.cost * i.qty) END), 0) AS value
         FROM sales_saleitem i JOIN sales_sale s ON i.sale_id = s.id
         WHERE s.sold_at >= $1 AND s.sold_at < $2 AND s.store_id = ANY($3)",
    )
    .bind::<Timestamptz, _>(period.start())
    .bind::<Timestamptz, _>(period.end())
    .bind::<Array<BigInt>, _>(ids(stores))
    .get_result(conn)?;
    // Python Decimal при вычитании держит больше знаков из двух (15000.00 - 0.00000 = 15000.00000).
    let mut profit = totals.revenue - cost.value;
    profit.rescale(totals.revenue.scale().max(cost.value.scale()));
    Ok(SalesTotal { revenue: totals.revenue, receipts: totals.receipts, returns: totals.returns, profit })
}

#[derive(QueryableByName)]
struct DayRow {
    #[diesel(sql_type = Date)]
    day: NaiveDate,
    #[diesel(sql_type = Nullable<Numeric>)]
    revenue: Option<Decimal>,
}

/// Столбик графика продаж по дням.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DayRevenue {
    pub day: NaiveDate,
    pub revenue: Decimal,
    /// Высота столбика в процентах от самого высокого дня.
    pub percent: i64,
}

pub fn sales_by_day(conn: &mut PgConnection, stores: &[Location], period: &Period) -> AppResult<Vec<DayRevenue>> {
    let rows: Vec<DayRow> = diesel::sql_query(format!(
        "SELECT (s.sold_at AT TIME ZONE $4)::date AS day, {SIGNED_TOTAL} AS revenue
         FROM sales_sale s
         WHERE s.sold_at >= $1 AND s.sold_at < $2 AND s.store_id = ANY($3)
         GROUP BY 1"
    ))
    .bind::<Timestamptz, _>(period.start())
    .bind::<Timestamptz, _>(period.end())
    .bind::<Array<BigInt>, _>(ids(stores))
    .bind::<Text, _>(time::ZONE.name())
    .load(conn)?;
    let rows: HashMap<NaiveDate, Decimal> = rows.into_iter().map(|row| (row.day, row.revenue.unwrap_or_default())).collect();
    let peak = rows.values().copied().max().unwrap_or(Decimal::ZERO);
    let mut chart = Vec::new();
    let mut day = period.first;
    for _ in 0..period.days().max(0) {
        let revenue = rows.get(&day).copied().unwrap_or(Decimal::ZERO);
        // День, когда возвратов больше продаж, столбика не имеет.
        let percent = if peak > Decimal::ZERO {
            revenue
                .max(Decimal::ZERO)
                .checked_mul(Decimal::ONE_HUNDRED)
                .and_then(|scaled| scaled.checked_div(peak))
                .and_then(|share| share.trunc().to_i64())
                .unwrap_or(0)
        } else {
            0
        };
        chart.push(DayRevenue { day, revenue, percent });
        let Some(next) = day.succ_opt() else { break };
        day = next;
    }
    Ok(chart)
}

#[derive(QueryableByName)]
struct StoreRow {
    #[diesel(sql_type = BigInt)]
    store_id: i64,
    #[diesel(sql_type = Nullable<Numeric>)]
    revenue: Option<Decimal>,
}

/// Выручка по магазинам: {id магазина: сумма}. Магазина без продаж в ответе нет.
pub fn sales_by_store(conn: &mut PgConnection, stores: &[Location], period: &Period) -> AppResult<BTreeMap<i64, Decimal>> {
    let rows: Vec<StoreRow> = diesel::sql_query(format!(
        "SELECT s.store_id, {SIGNED_TOTAL} AS revenue
         FROM sales_sale s
         WHERE s.sold_at >= $1 AND s.sold_at < $2 AND s.store_id = ANY($3)
         GROUP BY 1"
    ))
    .bind::<Timestamptz, _>(period.start())
    .bind::<Timestamptz, _>(period.end())
    .bind::<Array<BigInt>, _>(ids(stores))
    .load(conn)?;
    Ok(rows.into_iter().map(|row| (row.store_id, row.revenue.unwrap_or_default())).collect())
}

/// Строка «что продаётся лучше». В шаблон уходит с ключами Django: product__name, product__unit.
#[derive(Debug, Clone, PartialEq, Serialize, QueryableByName)]
pub struct TopProduct {
    #[diesel(sql_type = BigInt)]
    pub product_id: i64,
    #[serde(rename = "product__name")]
    #[diesel(sql_type = Text)]
    pub product_name: String,
    /// Код единицы (pcs, kg), как values("product__unit").
    #[serde(rename = "product__unit")]
    #[diesel(sql_type = Text)]
    pub product_unit: String,
    #[diesel(sql_type = Numeric)]
    pub qty: Decimal,
    #[diesel(sql_type = Numeric)]
    pub revenue: Decimal,
}

pub fn top_products(conn: &mut PgConnection, stores: &[Location], period: &Period, limit: i64) -> AppResult<Vec<TopProduct>> {
    // При равной выручке порядок у Django не определён; здесь по id товара.
    Ok(diesel::sql_query(
        "SELECT i.product_id, p.name AS product_name, p.unit AS product_unit,
                SUM(CASE WHEN s.kind = 'return' THEN (-1 * i.qty) ELSE i.qty END) AS qty,
                SUM(CASE WHEN s.kind = 'return' THEN (-1 * i.total) ELSE i.total END) AS revenue
         FROM sales_saleitem i
         JOIN sales_sale s ON i.sale_id = s.id
         JOIN catalog_product p ON i.product_id = p.id
         WHERE s.sold_at >= $1 AND s.sold_at < $2 AND s.store_id = ANY($3)
         GROUP BY 1, 2, 3
         ORDER BY 5 DESC, 1
         LIMIT $4",
    )
    .bind::<Timestamptz, _>(period.start())
    .bind::<Timestamptz, _>(period.end())
    .bind::<Array<BigInt>, _>(ids(stores))
    .bind::<BigInt, _>(limit)
    .load(conn)?)
}

/// Сколько продано товара за последние сутки, неделю, месяц и за выбранный период.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Sold {
    pub day: Decimal,
    pub week: Decimal,
    pub month: Decimal,
    pub period: Decimal,
}

/// Путь товара: received и shipped за период, остатки на текущий момент, продажи.
#[derive(Debug, Clone)]
pub struct GoodsRow {
    pub product: Product,
    pub received: Decimal,
    pub shipped: Decimal,
    pub in_warehouses: Decimal,
    pub in_transit: Decimal,
    pub in_stores: Decimal,
    pub sold: Sold,
    pub revenue: Decimal,
}

#[derive(QueryableByName)]
struct ByProduct {
    #[diesel(sql_type = BigInt)]
    product_id: i64,
    #[diesel(sql_type = Nullable<Numeric>)]
    value: Option<Decimal>,
}

fn by_product(rows: Vec<ByProduct>) -> HashMap<i64, Option<Decimal>> {
    rows.into_iter().map(|row| (row.product_id, row.value)).collect()
}

/// dict.get(pk, ZERO)
fn get_or_zero(values: &HashMap<i64, Option<Decimal>>, id: i64) -> Decimal {
    values.get(&id).copied().flatten().unwrap_or(Decimal::ZERO)
}

/// dict.get(pk) or ZERO: пустая сумма и ноль с любыми знаками дают просто 0.
fn get_or_plain_zero(values: &HashMap<i64, Option<Decimal>>, id: i64) -> Decimal {
    values.get(&id).copied().flatten().filter(|value| !value.is_zero()).unwrap_or(Decimal::ZERO)
}

fn sold_between(
    conn: &mut PgConnection,
    expression: &str,
    products: &[i64],
    stores: &[i64],
    period: &Period,
) -> AppResult<HashMap<i64, Option<Decimal>>> {
    let rows: Vec<ByProduct> = diesel::sql_query(format!(
        "SELECT i.product_id, SUM(CASE WHEN s.kind = 'return' THEN (-1 * i.{expression}) ELSE i.{expression} END) AS value
         FROM sales_saleitem i JOIN sales_sale s ON i.sale_id = s.id
         WHERE i.product_id = ANY($1) AND s.sold_at >= $2 AND s.sold_at < $3 AND s.store_id = ANY($4)
         GROUP BY 1"
    ))
    .bind::<Array<BigInt>, _>(products)
    .bind::<Timestamptz, _>(period.start())
    .bind::<Timestamptz, _>(period.end())
    .bind::<Array<BigInt>, _>(stores)
    .load(conn)?;
    Ok(by_product(rows))
}

/// Путь каждого товара: приход на склады, отгрузка в магазины, остатки сейчас, продажи.
/// Строки в порядке products.
pub fn goods_flow(
    conn: &mut PgConnection,
    products: &[Product],
    warehouses: &[Location],
    stores: &[Location],
    period: &Period,
) -> AppResult<Vec<GoodsRow>> {
    if products.is_empty() {
        return Ok(Vec::new());
    }
    let product_ids: Vec<i64> = products.iter().map(|product| product.id).collect();
    let (warehouse_ids, store_ids) = (ids(warehouses), ids(stores));
    let received = by_product(
        diesel::sql_query(
            "SELECT product_id, SUM(delta) AS value FROM stock_movement
             WHERE happened_at >= $1 AND happened_at < $2 AND kind = ANY($3)
               AND location_id = ANY($4) AND product_id = ANY($5)
             GROUP BY 1",
        )
        .bind::<Timestamptz, _>(period.start())
        .bind::<Timestamptz, _>(period.end())
        .bind::<Array<Text>, _>(vec![movement_kind::RECEIPT, movement_kind::RECEIPT_CANCEL])
        .bind::<Array<BigInt>, _>(&warehouse_ids)
        .bind::<Array<BigInt>, _>(&product_ids)
        .load(conn)?,
    );
    let shipped = by_product(
        diesel::sql_query(
            "SELECT i.product_id, SUM(i.shipped_qty) AS value
             FROM stock_transferitem i JOIN stock_transfer t ON i.transfer_id = t.id
             WHERE i.product_id = ANY($1) AND t.source_id = ANY($2) AND t.target_id = ANY($3)
               AND t.shipped_at >= $4 AND t.shipped_at < $5 AND t.status = ANY($6)
             GROUP BY 1",
        )
        .bind::<Array<BigInt>, _>(&product_ids)
        .bind::<Array<BigInt>, _>(&warehouse_ids)
        .bind::<Array<BigInt>, _>(&store_ids)
        .bind::<Timestamptz, _>(period.start())
        .bind::<Timestamptz, _>(period.end())
        .bind::<Array<Text>, _>(vec![transfer_status::SHIPPED, transfer_status::RECEIVED])
        .load(conn)?,
    );
    let in_transit = by_product(
        diesel::sql_query(
            "SELECT i.product_id, SUM(i.shipped_qty) AS value
             FROM stock_transferitem i JOIN stock_transfer t ON i.transfer_id = t.id
             WHERE i.product_id = ANY($1) AND t.source_id = ANY($2) AND t.target_id = ANY($3) AND t.status = $4
             GROUP BY 1",
        )
        .bind::<Array<BigInt>, _>(&product_ids)
        .bind::<Array<BigInt>, _>(&warehouse_ids)
        .bind::<Array<BigInt>, _>(&store_ids)
        .bind::<Text, _>(transfer_status::SHIPPED)
        .load(conn)?,
    );
    let mut stock_in = |places: &[i64]| -> AppResult<HashMap<i64, Option<Decimal>>> {
        Ok(by_product(
            diesel::sql_query(
                "SELECT product_id, SUM(qty) AS value FROM stock_stock
                 WHERE product_id = ANY($1) AND location_id = ANY($2)
                 GROUP BY 1",
            )
            .bind::<Array<BigInt>, _>(&product_ids)
            .bind::<Array<BigInt>, _>(places)
            .load(conn)?,
        ))
    };
    let in_warehouses = stock_in(&warehouse_ids)?;
    let in_stores = stock_in(&store_ids)?;
    let day = sold_between(conn, "qty", &product_ids, &store_ids, &Period::last_days(1))?;
    let week = sold_between(conn, "qty", &product_ids, &store_ids, &Period::last_days(7))?;
    let month = sold_between(conn, "qty", &product_ids, &store_ids, &Period::last_days(30))?;
    let in_period = sold_between(conn, "qty", &product_ids, &store_ids, period)?;
    let revenue = sold_between(conn, "total", &product_ids, &store_ids, period)?;
    Ok(products
        .iter()
        .map(|product| GoodsRow {
            product: product.clone(),
            received: get_or_zero(&received, product.id),
            shipped: get_or_plain_zero(&shipped, product.id),
            in_warehouses: get_or_zero(&in_warehouses, product.id),
            in_transit: get_or_plain_zero(&in_transit, product.id),
            in_stores: get_or_zero(&in_stores, product.id),
            sold: Sold {
                day: get_or_zero(&day, product.id),
                week: get_or_zero(&week, product.id),
                month: get_or_zero(&month, product.id),
                period: get_or_zero(&in_period, product.id),
            },
            revenue: get_or_zero(&revenue, product.id),
        })
        .collect())
}
