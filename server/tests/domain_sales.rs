//! Смены и чеки касс: перенос сервисной части backend/tests/test_api.py (sync через save_shift
//! и save_sale напрямую, HTTP переносит API) и тексты ошибок, снятые с Django.

mod common;

use std::sync::{Arc, Barrier};

use chrono::TimeDelta;
use common::*;
use diesel::prelude::*;
use ombor::domain::reports::{self, Period};
use ombor::domain::{py, sales};
use ombor::error::AppError;
use ombor::models::{Device, Movement, Sale, SaleItem, Shift, User};
use ombor::schema::*;
use ombor::time;
use serde_json::{Value, json};

fn op_text<T: std::fmt::Debug>(result: Result<T, AppError>) -> String {
    match result {
        Err(AppError::Op(text)) => text,
        other => panic!("ожидалась OperationError, получено {other:?}"),
    }
}

fn object(value: &Value) -> &serde_json::Map<String, Value> {
    value.as_object().unwrap()
}

fn save_shift(device: &Device, user: &User, data: &Value) -> Result<Shift, AppError> {
    sales::save_shift(&mut conn(), device, user, object(data))
}

fn save_sale(device: &Device, user: &User, data: &Value) -> Result<Sale, AppError> {
    sales::save_sale(&mut conn(), device, user, object(data))
}

/// Цикл представления sync: каждая запись отдельно, ошибка одной не мешает остальным.
fn sync(device: &Device, user: &User, shifts: &[Value], sales: &[Value]) -> Value {
    let mut result = json!({"shifts": {}, "sales": {}});
    for (key, rows) in [("shifts", shifts), ("sales", sales)] {
        for row in rows {
            let outcome = if key == "shifts" {
                save_shift(device, user, row).map(|_| ())
            } else {
                save_sale(device, user, row).map(|_| ())
            };
            let value = match outcome {
                Ok(()) => Value::Null,
                Err(AppError::Op(text)) => Value::String(text),
                Err(e) => panic!("{e:?}"),
            };
            result[key][py::str_of(&row["uuid"])] = value;
        }
    }
    result
}

fn sale_by_uuid(data: &Value) -> Sale {
    let uuid: uuid::Uuid = data["uuid"].as_str().unwrap().parse().unwrap();
    sales_sale::table.filter(sales_sale::uuid.eq(uuid)).select(Sale::as_select()).first(&mut conn()).unwrap()
}

fn sales_count(store_id: i64) -> i64 {
    sales_sale::table.filter(sales_sale::store_id.eq(store_id)).count().get_result(&mut conn()).unwrap()
}

fn with(mut data: Value, changes: Value) -> Value {
    for (key, value) in changes.as_object().unwrap() {
        data[key] = value.clone();
    }
    data
}

// --- KassaApi (сервисная часть) -------------------------------------------------

#[test]
fn sales_sync_is_idempotent() {
    let w = make_world();
    let shift = shift_data();
    let sale = sale_data(&shift, &w.sugar, "1.250", "12000");
    for _ in 0..3 {
        let result = sync(&w.device, &w.shop1_user, std::slice::from_ref(&shift), std::slice::from_ref(&sale));
        assert_eq!(result["sales"], json!({sale["uuid"].as_str().unwrap(): null}));
        assert_eq!(result["shifts"], json!({shift["uuid"].as_str().unwrap(): null}));
    }
    assert_eq!(sales_count(w.shop1.id), 1);
    assert_eq!(qty(&w.shop1, &w.sugar), d("-1.25"));
    assert!(journal_matches_stock());
}

#[test]
fn one_bad_receipt_does_not_block_others() {
    let w = make_world();
    let shift = shift_data();
    let good = sale_data(&shift, &w.tea, "1", "15000");
    let bad = with(sale_data(&shift, &w.tea, "1", "15000"), json!({"total": "1"}));
    let result = sync(&w.device, &w.shop1_user, &[shift], &[bad.clone(), good.clone()]);
    let result = &result["sales"];
    assert_eq!(result[good["uuid"].as_str().unwrap()], Value::Null);
    assert!(result[bad["uuid"].as_str().unwrap()].as_str().unwrap().contains("Итог"));
    assert_eq!(result[bad["uuid"].as_str().unwrap()], "Итог чека не равен сумме строк.");
    assert!(journal_matches_stock());
}

#[test]
fn returns_are_limited_by_receipt() {
    let w = make_world();
    let shift = shift_data();
    let sale = sale_data(&shift, &w.tea, "3", "15000");
    let back = with(sale_data(&shift, &w.tea, "2", "15000"), json!({"kind": "return", "origin": sale["uuid"]}));
    let extra = with(sale_data(&shift, &w.tea, "2", "15000"), json!({"kind": "return", "origin": sale["uuid"]}));
    let result = sync(&w.device, &w.shop1_user, &[shift], &[sale, back.clone(), extra.clone()]);
    let result = &result["sales"];
    assert_eq!(result[back["uuid"].as_str().unwrap()], Value::Null);
    let text = result[extra["uuid"].as_str().unwrap()].as_str().unwrap();
    assert!(text.contains("можно вернуть меньше"), "{text}");
    assert_eq!(text, "«Чай»: по чеку №1 можно вернуть меньше, чем 2.");
    assert_eq!(qty(&w.shop1, &w.tea), d("-1"));
    let total = reports::sales_total(&mut conn(), std::slice::from_ref(&w.shop1), &Period::last_days(1)).unwrap();
    assert_eq!((total.revenue, total.receipts), (d("15000"), 1));
    assert!(journal_matches_stock());
}

#[test]
fn future_clock_is_clamped() {
    let w = make_world();
    let shift = shift_data();
    let sale =
        with(sale_data(&shift, &w.tea, "1", "15000"), json!({"sold_at": time::isoformat(time::now() + TimeDelta::days(400))}));
    sync(&w.device, &w.shop1_user, &[shift], std::slice::from_ref(&sale));
    assert!(sale_by_uuid(&sale).sold_at < time::now() + TimeDelta::minutes(2));
}

// --- SameReceiptTwice --------------------------------------------------------------

#[test]
fn parallel_retries_make_one_sale() {
    let w = make_world();
    let shift = shift_data();
    save_shift(&w.device, &w.shop1_user, &shift).unwrap();
    let sale = sale_data(&shift, &w.tea, "1", "15000");
    let barrier = Arc::new(Barrier::new(5));
    let threads: Vec<_> = (0..5)
        .map(|_| {
            let (device, user, sale, barrier) = (w.device.clone(), w.shop1_user.clone(), sale.clone(), barrier.clone());
            std::thread::spawn(move || {
                let mut conn = conn();
                barrier.wait();
                sales::save_sale(&mut conn, &device, &user, object(&sale)).map(|_| ()).err()
            })
        })
        .collect();
    let errors: Vec<AppError> = threads.into_iter().filter_map(|t| t.join().unwrap()).collect();
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!((sales_count(w.shop1.id), qty(&w.shop1, &w.tea)), (1, d("-1")));
    assert!(journal_matches_stock());
}

// --- Что легко сломать при переносе ------------------------------------------------

#[test]
fn shift_rules_match_django() {
    let w = make_world();
    let shift = shift_data();
    let saved = save_shift(&w.device, &w.shop1_user, &shift).unwrap();
    assert_eq!((saved.number, saved.store_id, saved.cashier_id), (1, w.shop1.id, Some(w.shop1_user.id)));
    assert_eq!(saved.opening_cash.to_string(), "0.00");
    // Значения по умолчанию разбираются и для уже сохранённой смены (get_or_create(defaults=...)).
    assert_eq!(op_text(save_shift(&w.device, &w.shop1_user, &with(shift.clone(), json!({"number": true})))), "Неверный номер.");
    assert_eq!(
        op_text(save_shift(&w.device, &w.shop1_user, &with(shift.clone(), json!({"opened_at": "2026-12-14T10:00:00"})))),
        "Открытие смены: неверное время."
    );
    // Явный null — ошибка, отсутствующий ключ — ноль.
    let fresh = with(shift_data(), json!({"opening_cash": null}));
    assert_eq!(op_text(save_shift(&w.device, &w.shop1_user, &fresh)), "Деньги на начало: нужно число.");
    let mut no_cash = shift_data();
    no_cash.as_object_mut().unwrap().remove("opening_cash");
    assert_eq!(save_shift(&w.device, &w.shop1_user, &no_cash).unwrap().opening_cash.to_string(), "0.00");
    let other = create_device(&mut conn(), &w.shop1, "Касса 2");
    assert_eq!(op_text(save_shift(&other, &w.shop1_user, &shift)), "Смена открыта на другой кассе.");
    assert_eq!(save_shift(&w.device, &w.shop1_user, &with(shift.clone(), json!({"closed_at": ""}))).unwrap().closed_at, None);
    assert_eq!(save_shift(&w.device, &w.shop1_user, &with(shift.clone(), json!({"closed_at": 0}))).unwrap().closed_at, None);
    assert_eq!(
        op_text(save_shift(&w.device, &w.shop1_user, &with(shift.clone(), json!({"closed_at": "вчера"})))),
        "Закрытие смены: неверное время."
    );
    let first = time::now();
    let closed =
        save_shift(&w.device, &w.shop1_user, &with(shift.clone(), json!({"closed_at": time::isoformat(first)}))).unwrap();
    assert_eq!((closed.closed_at, closed.closing_cash.map(|c| c.to_string())), (Some(first), Some("0.00".into())));
    // Закрытую смену повтор не меняет.
    let later = with(shift.clone(), json!({"closed_at": time::isoformat(first + TimeDelta::hours(1)), "closing_cash": "5"}));
    let again = save_shift(&w.device, &w.shop1_user, &later).unwrap();
    assert_eq!((again.closed_at, again.closing_cash), (closed.closed_at, closed.closing_cash));
}

#[test]
fn sale_errors_match_django() {
    let w = make_world();
    let shift = shift_data();
    save_shift(&w.device, &w.shop1_user, &shift).unwrap();
    let base = sale_data(&shift, &w.tea, "1", "15000");
    let send = |changes: Value| op_text(save_sale(&w.device, &w.shop1_user, &with(base.clone(), changes)));
    let tea = w.tea.id;
    let cases = [
        (json!({"uuid": "x"}), "Неверный uuid чека."),
        (json!({"uuid": null}), "Неверный uuid чека."),
        (json!({"shift": null}), "Неверный uuid смены."),
        (json!({"shift": uuid::Uuid::new_v4().to_string()}), "Смена не найдена."),
        (json!({"kind": "gift"}), "Неверный вид чека."),
        (json!({"kind": "gift", "items": {}}), "Неверный вид чека."),
        (json!({"items": {}}), "В чеке нет товаров."),
        (json!({"items": []}), "В чеке нет товаров."),
        (json!({"items": vec![json!({"product": tea}); 501]}), "В чеке нет товаров."),
        (json!({"items": [{"qty": 1}]}), "Список товаров заполнен неверно."),
        (json!({"items": [{"product": 999_999_999, "qty": 1}]}), "Товар не найден."),
        (
            json!({"items": [{"product": tea, "qty": "0.5", "price": "1", "total": "0.5"}]}),
            "«Чай» считается в шт, нужно целое число.",
        ),
        (json!({"items": [{"product": tea, "qty": "1", "price": "x", "total": "1"}]}), "Цена: нужно число."),
        (json!({"items": [{"product": tea, "qty": "1", "price": "1", "total": "-1"}]}), "Сумма: недопустимая сумма."),
        (json!({"total": "1"}), "Итог чека не равен сумме строк."),
        (json!({"total": null}), "Итого: нужно число."),
        (json!({"paid_cash": "1"}), "Оплата не равна итогу чека."),
        (json!({"paid_card": null}), "Карта: нужно число."),
        (
            json!({"items": [{"product": tea, "qty": "1", "price": "100", "total": "100.01"}], "total": "100.01", "paid_cash": "100.01"}),
            "«Чай»: сумма больше, чем цена на количество.",
        ),
        (json!({"number": 1.0}), "Неверный номер."),
        (json!({"number": true}), "Неверный номер."),
        (json!({"number": 0}), "Неверный номер."),
        (json!({"number": 2_000_000_000}), "Неверный номер."),
        (json!({"number": "1"}), "Неверный номер."),
        (json!({"number": 0, "sold_at": "вчера"}), "Неверный номер."),
        (json!({"sold_at": "2026-12-14T10:00:00"}), "Время продажи: неверное время."),
        (json!({"sold_at": null}), "Время продажи: неверное время."),
        (json!({"kind": "return"}), "Неверный uuid исходного чека."),
        (json!({"kind": "return", "origin": uuid::Uuid::new_v4().to_string()}), "Исходный чек не найден."),
    ];
    for (changes, message) in cases {
        assert_eq!(send(changes.clone()), message, "{changes}");
    }
    assert_eq!(sales_count(w.shop1.id), 0);
    // Чек с тем же uuid из другого магазина.
    save_sale(&w.device, &w.shop1_user, &base).unwrap();
    let device2 = create_device(&mut conn(), &w.shop2, "К");
    let shift2 = shift_data();
    save_shift(&device2, &w.shop2_user, &shift2).unwrap();
    assert_eq!(
        op_text(save_sale(&device2, &w.shop2_user, &with(base.clone(), json!({"shift": shift2["uuid"]})))),
        "Чек принадлежит другому магазину."
    );
    // Смена чужой кассы не находится.
    assert_eq!(
        op_text(save_sale(&device2, &w.shop2_user, &with(base, json!({"uuid": uuid::Uuid::new_v4().to_string()})))),
        "Смена не найдена."
    );
    assert!(journal_matches_stock());
}

#[test]
fn sale_is_stored_like_django() {
    let w = make_world();
    fill(&w);
    let shift = shift_data();
    save_shift(&w.device, &w.shop1_user, &shift).unwrap();
    let mut big = sale_data(&shift, &w.tea, "3", "15000");
    big["items"][0]["name"] = json!(format!("  Чай особый {}", "x".repeat(300)));
    big["items"][0]["mark_code"] = json!(12345);
    big["items"][0]["total"] = json!("40000");
    big = with(
        big,
        json!({
            "total": "40000", "paid_cash": "30000", "paid_card": "10000", "number": 7,
            "fiscal": {"driver": "d".repeat(40), "number": 123456, "sign": null, "url": "http://x"},
        }),
    );
    let sale = save_sale(&w.device, &w.shop1_user, &big).unwrap();
    assert_eq!(
        (sale.kind.as_str(), sale.number, sale.total.to_string(), sale.discount.to_string()),
        ("sale", 7, "40000.00".into(), "5000.00".into())
    );
    assert_eq!((sale.paid_cash.to_string(), sale.paid_card.to_string()), ("30000.00".into(), "10000.00".into()));
    assert_eq!((sale.store_id, sale.cashier_id, sale.origin_id), (w.shop1.id, Some(w.shop1_user.id), None));
    assert_eq!(
        (&*sale.fiscal_driver, &*sale.fiscal_terminal, &*sale.fiscal_number, &*sale.fiscal_sign, &*sale.fiscal_url),
        ("d".repeat(30).as_str(), "", "123456", "", "http://x")
    );
    let item: SaleItem = sales_saleitem::table
        .filter(sales_saleitem::sale_id.eq(sale.id))
        .select(SaleItem::as_select())
        .first(&mut conn())
        .unwrap();
    assert_eq!(item.name.chars().count(), 250);
    assert!(item.name.starts_with("  Чай особый x"));
    assert_eq!(
        (item.mark_code.as_str(), item.cost.to_string(), item.qty.to_string()),
        ("12345", "10000.00".into(), "3.000".into())
    );
    let movement: Movement = stock_movement::table
        .filter(stock_movement::doc_id.eq(sale.id))
        .select(Movement::as_select())
        .first(&mut conn())
        .unwrap();
    assert_eq!(
        (movement.kind.as_str(), movement.delta.to_string(), movement.happened_at),
        ("sale", "-3.000".into(), sale.sold_at)
    );

    // Цена закупки возврата берётся из исходного чека, а не из карточки.
    diesel::update(catalog_product::table.find(w.tea.id))
        .set(catalog_product::cost_price.eq(d("1.00")))
        .execute(&mut conn())
        .unwrap();
    let back = with(sale_data(&shift, &w.tea, "1", "15000"), json!({"kind": "return", "origin": big["uuid"]}));
    let returned = save_sale(&w.device, &w.shop1_user, &back).unwrap();
    assert_eq!(returned.origin_id, Some(sale.id));
    let cost: rust_decimal::Decimal = sales_saleitem::table
        .filter(sales_saleitem::sale_id.eq(returned.id))
        .select(sales_saleitem::cost)
        .first(&mut conn())
        .unwrap();
    assert_eq!(cost.to_string(), "10000.00");
    // Сумма возврата ограничена оплаченным по чеку: 40000 - 15000.
    let mut over = with(
        sale_data(&shift, &w.tea, "1", "50000"),
        json!({"kind": "return", "origin": big["uuid"], "total": "25000.01", "paid_cash": "25000.01"}),
    );
    over["items"][0]["total"] = json!("25000.01");
    assert_eq!(op_text(save_sale(&w.device, &w.shop1_user, &over)), "Сумма возврата больше остатка по чеку №7.");
    let all = with(sale_data(&shift, &w.tea, "3", "13000"), json!({"kind": "return", "origin": big["uuid"]}));
    assert_eq!(op_text(save_sale(&w.device, &w.shop1_user, &all)), "«Чай»: по чеку №7 можно вернуть меньше, чем 3.");
    // Возврат по возврату не ищется: исходный чек только продажа.
    let chained = with(sale_data(&shift, &w.tea, "1", "1"), json!({"kind": "return", "origin": back["uuid"]}));
    assert_eq!(op_text(save_sale(&w.device, &w.shop1_user, &chained)), "Исходный чек не найден.");
    assert_eq!(qty(&w.shop1, &w.tea), d("-2"));
    assert!(journal_matches_stock());
}

#[test]
fn line_total_is_checked_half_up() {
    let w = make_world();
    let shift = shift_data();
    save_shift(&w.device, &w.shop1_user, &shift).unwrap();
    // 0,5 кг по 0,01 = 0,005: ROUND_HALF_UP даёт 0,01 (банковское дало бы 0,00 и отказ).
    let half = with(
        sale_data(&shift, &w.sugar, "0.5", "0.01"),
        json!({"items": [{"product": w.sugar.id, "qty": "0.5", "price": "0.01", "total": "0.01"}], "total": "0.01", "paid_cash": "0.01"}),
    );
    let sale = save_sale(&w.device, &w.shop1_user, &half).unwrap();
    assert_eq!((sale.total.to_string(), sale.discount.to_string()), ("0.01".into(), "0.00".into()));
    // Одинаковые товары в чеке складываются в одно движение.
    let twice = with(
        sale_data(&shift, &w.sugar, "1", "100"),
        json!({
            "items": [
                {"product": w.sugar.id, "qty": "1", "price": "100", "total": "100"},
                {"product": w.sugar.id, "qty": "0.5", "price": "100", "total": "50", "name": ""},
            ],
            "total": "150", "paid_cash": "100", "paid_card": "50",
        }),
    );
    let sale = save_sale(&w.device, &w.shop1_user, &twice).unwrap();
    let deltas: Vec<rust_decimal::Decimal> = stock_movement::table
        .filter(stock_movement::doc_id.eq(sale.id))
        .filter(stock_movement::kind.eq("sale"))
        .select(stock_movement::delta)
        .load(&mut conn())
        .unwrap();
    assert_eq!(deltas, [d("-1.5")]);
    let names: Vec<String> = sales_saleitem::table
        .filter(sales_saleitem::sale_id.eq(sale.id))
        .order(sales_saleitem::id.asc())
        .select(sales_saleitem::name)
        .load(&mut conn())
        .unwrap();
    assert_eq!(names, ["Сахар", "Сахар"]);
    assert_eq!(qty(&w.shop1, &w.sugar), d("-2"));
    assert!(journal_matches_stock());
}

#[test]
fn fiscal_that_is_not_an_object_is_ignored() {
    // В Django такой fiscal ронял запрос (AttributeError, 500); здесь он просто пуст.
    let w = make_world();
    let shift = shift_data();
    save_shift(&w.device, &w.shop1_user, &shift).unwrap();
    for fiscal in [json!("abc"), json!([1]), json!(true), json!(0)] {
        let sale =
            save_sale(&w.device, &w.shop1_user, &with(sale_data(&shift, &w.tea, "1", "1"), json!({"fiscal": fiscal}))).unwrap();
        assert_eq!((sale.fiscal_driver.as_str(), sale.fiscal_number.as_str()), ("", ""));
    }
}

#[test]
fn parse_helpers_like_python() {
    let u = "12345678-1234-5678-1234-567812345678";
    assert_eq!(sales::parse_uuid(&json!(format!("{{{u}}}")), "uuid").unwrap().to_string(), u);
    assert_eq!(op_text(sales::parse_uuid(&json!(12), "номер компьютера")), "Неверный номер компьютера.");
    assert_eq!(sales::parse_number(&json!(1_999_999_999)).unwrap(), 1_999_999_999);
    for bad in [json!(-1), json!(1.5), json!(null), json!("7"), json!(false), json!(u64::MAX)] {
        assert_eq!(op_text(sales::parse_number(&bad)), "Неверный номер.", "{bad}");
    }
    let moment = sales::parse_time(&json!("2026-12-14T14:38:48+05:00"), "Время").unwrap();
    assert_eq!(time::isoformat(moment), "2026-12-14T09:38:48+00:00");
    assert_eq!(op_text(sales::parse_time(&json!(20261214), "Время")), "Время: неверное время.");
}
