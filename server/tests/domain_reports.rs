//! Отчёты: перенос test_goods_flow_report из backend/tests/test_api.py и проверки того, что видно
//! в кабинете: границы дней по Ташкенту, проценты графика, число знаков сумм как у Django.

mod common;

use chrono::{NaiveDate, TimeDelta};
use common::*;
use ombor::domain::reports::{self, Period};
use ombor::domain::{sales, stock};
use ombor::models::{Device, Location, User};
use ombor::time;
use serde_json::{Value, json};

fn day(text: &str) -> NaiveDate {
    NaiveDate::parse_from_str(text, "%Y-%m-%d").unwrap()
}

fn save_shift(device: &Device, user: &User, data: &Value) {
    sales::save_shift(&mut conn(), device, user, data.as_object().unwrap()).unwrap();
}

fn save_sale(device: &Device, user: &User, data: &Value) {
    sales::save_sale(&mut conn(), device, user, data.as_object().unwrap()).unwrap();
}

/// Чек на время в прошлом: в будущее касса писать не может, а прошлое принимается как есть.
fn sale_at(shift: &Value, product: &ombor::models::Product, amount: &str, price: &str, sold_at: &str) -> Value {
    let mut sale = sale_data(shift, product, amount, price);
    sale["sold_at"] = json!(sold_at);
    sale
}

fn shops(w: &World) -> Vec<Location> {
    vec![w.shop1.clone(), w.shop2.clone()]
}

#[test]
fn goods_flow_report() {
    let w = make_world();
    let shift = shift_data();
    fill(&w);
    let tea = json!([line(&w.tea, "20", None)]);
    let arrived = stock::create_shipment(&mut conn(), &w.wh1_user, &w.wh1, &w.shop1, &tea, "").unwrap();
    stock::receive_transfer(&mut conn(), &w.shop1_user, arrived.id, None).unwrap();
    stock::create_shipment(&mut conn(), &w.wh1_user, &w.wh1, &w.shop2, &json!([line(&w.tea, "5", None)]), "").unwrap();
    save_shift(&w.device, &w.shop1_user, &shift);
    save_sale(&w.device, &w.shop1_user, &sale_data(&shift, &w.tea, "4", "15000"));
    let old = sale_at(&shift, &w.tea, "1", "15000", &time::isoformat(time::now() - TimeDelta::days(10)));
    save_sale(&w.device, &w.shop1_user, &old);
    let rows = reports::goods_flow(
        &mut conn(),
        std::slice::from_ref(&w.tea),
        &[w.wh1.clone(), w.wh2.clone()],
        &shops(&w),
        &Period::last_days(7),
    )
    .unwrap();
    let row = &rows[0];
    assert_eq!(
        (row.received, row.shipped, row.in_warehouses, row.in_transit, row.in_stores),
        (d("100"), d("25"), d("75"), d("5"), d("15"))
    );
    assert_eq!((row.sold.day, row.sold.week, row.sold.month), (d("4"), d("4"), d("5")));
    assert_eq!((row.sold.period, row.revenue), (d("4"), d("60000")));
    // Числа знаков как у Django: суммы из базы, пустое через `or ZERO` — просто 0.
    assert_eq!(
        (row.received.to_string(), row.shipped.to_string(), row.revenue.to_string()),
        ("100.000".into(), "25.000".into(), "60000.00".into())
    );
    let sugar = &reports::goods_flow(
        &mut conn(),
        std::slice::from_ref(&w.sugar),
        std::slice::from_ref(&w.wh1),
        &shops(&w),
        &Period::last_days(7),
    )
    .unwrap()[0];
    assert_eq!(
        (sugar.received.to_string(), sugar.shipped.to_string(), sugar.in_transit.to_string(), sugar.in_stores.to_string()),
        ("50.500".into(), "0".into(), "0".into(), "0".into())
    );
    assert_eq!(sugar.sold.day.to_string(), "0");
    assert!(
        reports::goods_flow(&mut conn(), &[], std::slice::from_ref(&w.wh1), &shops(&w), &Period::last_days(7))
            .unwrap()
            .is_empty()
    );
    assert!(journal_matches_stock());
}

#[test]
fn received_counts_cancellations_in_period() {
    let w = make_world();
    fill(&w);
    let second = fill(&w);
    stock::cancel_receipt(&mut conn(), &w.boss, second.id).unwrap();
    let row = &reports::goods_flow(
        &mut conn(),
        std::slice::from_ref(&w.tea),
        std::slice::from_ref(&w.wh1),
        &shops(&w),
        &Period::last_days(1),
    )
    .unwrap()[0];
    assert_eq!(row.received.to_string(), "100.000");
    // Склад 2 не в списке: его приходы не считаются.
    let none = &reports::goods_flow(
        &mut conn(),
        std::slice::from_ref(&w.tea),
        std::slice::from_ref(&w.wh2),
        &shops(&w),
        &Period::last_days(1),
    )
    .unwrap()[0];
    assert_eq!((none.received.to_string(), none.in_warehouses.to_string()), ("0".into(), "0".into()));
}

#[test]
fn sales_total_keeps_django_scales() {
    let w = make_world();
    let empty = reports::sales_total(&mut conn(), &shops(&w), &Period::last_days(1)).unwrap();
    assert_eq!(
        (empty.revenue.to_string(), empty.receipts, empty.returns.to_string(), empty.profit.to_string()),
        ("0".into(), 0, "0".into(), "0".into())
    );
    fill(&w);
    let shift = shift_data();
    save_shift(&w.device, &w.shop1_user, &shift);
    let sale = sale_data(&shift, &w.tea, "3", "15000");
    save_sale(&w.device, &w.shop1_user, &sale);
    let mut back = sale_data(&shift, &w.tea, "2", "15000");
    back["kind"] = json!("return");
    back["origin"] = sale["uuid"].clone();
    save_sale(&w.device, &w.shop1_user, &back);
    let total = reports::sales_total(&mut conn(), &shops(&w), &Period::last_days(1)).unwrap();
    // Себестоимость cost*qty с пятью знаками, поэтому и прибыль с пятью, как Decimal в Python.
    assert_eq!(
        (total.revenue.to_string(), total.receipts, total.returns.to_string(), total.profit.to_string()),
        ("15000.00".into(), 1, "30000.00".into(), "5000.00000".into())
    );
    assert_eq!(serde_json::to_value(&total).unwrap()["profit"], json!("5000.00000"));
    // Другой магазин и вчерашний день не попадают.
    assert_eq!(reports::sales_total(&mut conn(), std::slice::from_ref(&w.shop2), &Period::last_days(1)).unwrap().receipts, 0);
    let yesterday = Period::new(reports::today() - TimeDelta::days(1), reports::today() - TimeDelta::days(1));
    assert_eq!(reports::sales_total(&mut conn(), &shops(&w), &yesterday).unwrap().receipts, 0);
}

#[test]
fn days_follow_tashkent_clock() {
    let w = make_world();
    let shift = shift_data();
    save_shift(&w.device, &w.shop1_user, &shift);
    // 00:30 по Ташкенту 2 марта — это ещё 1 марта по UTC.
    let first = sale_at(&shift, &w.tea, "1", "100", "2026-03-01T12:00:00+05:00");
    let origin = sale_at(&shift, &w.tea, "3", "100", "2026-03-02T00:30:00+05:00");
    save_sale(&w.device, &w.shop1_user, &first);
    save_sale(&w.device, &w.shop1_user, &origin);
    let mut back = sale_at(&shift, &w.tea, "1", "100", "2026-03-03T23:59:00+05:00");
    back["kind"] = json!("return");
    back["origin"] = origin["uuid"].clone();
    save_sale(&w.device, &w.shop1_user, &back);
    // Продажа 4 марта в 00:00 по Ташкенту уже за границей периода.
    save_sale(&w.device, &w.shop1_user, &sale_at(&shift, &w.tea, "5", "100", "2026-03-04T00:00:00+05:00"));
    let period = Period::new(day("2026-03-01"), day("2026-03-03"));
    assert_eq!(time::isoformat(period.start()), "2026-02-28T19:00:00+00:00");
    assert_eq!(time::isoformat(period.end()), "2026-03-03T19:00:00+00:00");
    assert_eq!(period.days(), 3);
    assert_eq!(serde_json::to_value(period).unwrap(), json!({"first": "2026-03-01", "last": "2026-03-03", "days": 3}));
    let chart = reports::sales_by_day(&mut conn(), &shops(&w), &period).unwrap();
    let got: Vec<(String, String, i64)> = chart.iter().map(|d| (d.day.to_string(), d.revenue.to_string(), d.percent)).collect();
    assert_eq!(
        got,
        [
            ("2026-03-01".to_string(), "100.00".to_string(), 33),
            ("2026-03-02".to_string(), "300.00".to_string(), 100),
            // Возвратов больше продаж: столбика нет.
            ("2026-03-03".to_string(), "-100.00".to_string(), 0),
        ]
    );
    let total = reports::sales_total(&mut conn(), &shops(&w), &period).unwrap();
    assert_eq!((total.revenue.to_string(), total.receipts, total.returns.to_string()), ("300.00".into(), 2, "100.00".into()));
    let by_store = reports::sales_by_store(&mut conn(), &shops(&w), &period).unwrap();
    assert_eq!(by_store.into_iter().collect::<Vec<_>>(), [(w.shop1.id, d("300"))]);
    // Пустой период: дни есть, суммы нулевые.
    let quiet = Period::new(day("2025-01-01"), day("2025-01-02"));
    let chart = reports::sales_by_day(&mut conn(), &shops(&w), &quiet).unwrap();
    assert_eq!(chart.iter().map(|d| (d.revenue.to_string(), d.percent)).collect::<Vec<_>>(), [("0".into(), 0), ("0".into(), 0)]);
    assert_eq!(reports::sales_by_day(&mut conn(), &shops(&w), &Period::last_days(30)).unwrap().len(), 30);
}

#[test]
fn top_products_by_revenue() {
    let w = make_world();
    let shift = shift_data();
    save_shift(&w.device, &w.shop1_user, &shift);
    let tea = sale_data(&shift, &w.tea, "2", "15000");
    save_sale(&w.device, &w.shop1_user, &tea);
    save_sale(&w.device, &w.shop1_user, &sale_data(&shift, &w.sugar, "1.5", "12000"));
    let mut back = sale_data(&shift, &w.tea, "1", "15000");
    back["kind"] = json!("return");
    back["origin"] = tea["uuid"].clone();
    save_sale(&w.device, &w.shop1_user, &back);
    let top = reports::top_products(&mut conn(), &shops(&w), &Period::last_days(1), 10).unwrap();
    let got: Vec<(i64, &str, &str, String, String)> = top
        .iter()
        .map(|t| (t.product_id, t.product_name.as_str(), t.product_unit.as_str(), t.qty.to_string(), t.revenue.to_string()))
        .collect();
    assert_eq!(
        got,
        [
            (w.sugar.id, "Сахар", "kg", "1.500".into(), "18000.00".into()),
            (w.tea.id, "Чай", "pcs", "1.000".into(), "15000.00".into())
        ]
    );
    // В шаблон строка уходит с ключами values() Django.
    let first = serde_json::to_value(&top[0]).unwrap();
    assert_eq!(first["product__name"], json!("Сахар"));
    assert_eq!(first["product__unit"], json!("kg"));
    assert_eq!(reports::top_products(&mut conn(), &shops(&w), &Period::last_days(1), 1).unwrap().len(), 1);
}

#[test]
fn last_days_end_today() {
    let today = reports::today();
    let one = Period::last_days(1);
    assert_eq!((one.first, one.last, one.days()), (today, today, 1));
    let week = Period::last_days(7);
    assert_eq!((week.first, week.days()), (today - TimeDelta::days(6), 7));
    assert_eq!(today, time::now().with_timezone(&time::ZONE).date_naive());
}
