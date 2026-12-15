//! Остатки и документы: перенос backend/tests/test_stock.py и проверки того, что легко сломать
//! при переносе (тексты ошибок, номера документов, журнал, события, закупочная цена).

mod common;

use std::sync::{Arc, Barrier};
use std::time::Duration;

use common::*;
use diesel::prelude::*;
use ombor::domain::stock::{self, Quantities};
use ombor::error::AppError;
use ombor::models::{Movement, Product, Transfer, TransferItem, transfer_status};
use ombor::schema::*;
use serde_json::{Value, json};

/// Текст OperationError (assertRaisesMessage).
fn op_text<T: std::fmt::Debug>(result: Result<T, AppError>) -> String {
    match result {
        Err(AppError::Op(text)) => text,
        other => panic!("ожидалась OperationError, получено {other:?}"),
    }
}

fn lines(rows: &[Value]) -> Value {
    Value::Array(rows.to_vec())
}

fn quantities(pairs: &[(i64, Value)]) -> Quantities {
    pairs.iter().map(|(id, value)| (id.to_string(), value.clone())).collect()
}

fn items_of(transfer: &Transfer) -> Vec<TransferItem> {
    stock_transferitem::table
        .filter(stock_transferitem::transfer_id.eq(transfer.id))
        .order(stock_transferitem::id.asc())
        .select(TransferItem::as_select())
        .load(&mut conn())
        .unwrap()
}

fn reload(transfer: &Transfer) -> Transfer {
    stock_transfer::table.find(transfer.id).select(Transfer::as_select()).first(&mut conn()).unwrap()
}

fn product(id: i64) -> Product {
    catalog_product::table.find(id).select(Product::as_select()).first(&mut conn()).unwrap()
}

fn request(w: &World, rows: &[Value]) -> Transfer {
    stock::request_transfer(&mut conn(), &w.shop1_user, &w.shop1, &w.wh1, &lines(rows), "", None).unwrap()
}

// --- StockFlow ---------------------------------------------------------------

#[test]
fn request_ship_receive_with_shortage() {
    let w = make_world();
    fill(&w);
    let t = request(&w, &[line(&w.tea, "30", None), line(&w.sugar, "5.5", None)]);
    assert_eq!(qty(&w.wh1, &w.tea), d("100"));
    let items = items_of(&t);
    let tea = &items[0];
    stock::ship_transfer(&mut conn(), &w.wh1_user, t.id, Some(&quantities(&[(tea.id, json!("20"))]))).unwrap();
    assert_eq!((qty(&w.wh1, &w.tea), qty(&w.shop1, &w.tea)), (d("80"), d("0")));
    assert_eq!(qty(&w.wh1, &w.sugar), d("45"));
    stock::receive_transfer(&mut conn(), &w.shop1_user, t.id, Some(&quantities(&[(tea.id, json!(18))]))).unwrap();
    assert_eq!((qty(&w.shop1, &w.tea), qty(&w.shop1, &w.sugar)), (d("18"), d("5.5")));
    let tea = &items_of(&t)[0];
    assert_eq!(tea.shortage(), d("2"));
    assert!(journal_matches_stock());
}

#[test]
fn cannot_do_step_twice() {
    let w = make_world();
    fill(&w);
    let t = request(&w, &[line(&w.tea, "10", None)]);
    stock::ship_transfer(&mut conn(), &w.wh1_user, t.id, None).unwrap();
    assert_eq!(op_text(stock::ship_transfer(&mut conn(), &w.wh1_user, t.id, None)), "Заявку уже обработали: в пути.");
    stock::receive_transfer(&mut conn(), &w.shop1_user, t.id, None).unwrap();
    assert_eq!(op_text(stock::receive_transfer(&mut conn(), &w.shop1_user, t.id, None)), "Принять нельзя: принято.");
    assert_eq!(op_text(stock::cancel_transfer(&mut conn(), &w.wh1_user, t.id)), "Отменить нельзя: принято.");
    assert_eq!((qty(&w.wh1, &w.tea), qty(&w.shop1, &w.tea)), (d("90"), d("10")));
    assert!(journal_matches_stock());
}

#[test]
fn cannot_ship_more_than_available() {
    let w = make_world();
    fill_with(&w, "5", "50.5");
    let t = request(&w, &[line(&w.tea, "10", None)]);
    let text = op_text(stock::ship_transfer(&mut conn(), &w.wh1_user, t.id, None));
    assert!(text.contains("есть 5 шт, а нужно 10"), "{text}");
    assert_eq!(text, "«Чай»: в «Склад 1» есть 5 шт, а нужно 10.");
    let t = reload(&t);
    assert_eq!((t.status.as_str(), qty(&w.wh1, &w.tea)), (transfer_status::REQUESTED, d("5")));
    // Откат целиком: отгруженное количество в строке не осталось.
    assert_eq!(items_of(&t)[0].shipped_qty, None);
    assert!(journal_matches_stock());
}

#[test]
fn cannot_receive_more_than_shipped() {
    let w = make_world();
    fill(&w);
    let t = stock::create_shipment(&mut conn(), &w.wh1_user, &w.wh1, &w.shop1, &lines(&[line(&w.tea, "10", None)]), "").unwrap();
    let item = &items_of(&t)[0];
    let text = op_text(stock::receive_transfer(&mut conn(), &w.shop1_user, t.id, Some(&quantities(&[(item.id, json!(11))]))));
    assert_eq!(text, "«Чай»: отгружено 10, принять больше нельзя.");
    assert!(journal_matches_stock());
}

#[test]
fn cancel_shipment_returns_goods() {
    let w = make_world();
    fill(&w);
    let t = stock::create_shipment(&mut conn(), &w.wh1_user, &w.wh1, &w.shop1, &lines(&[line(&w.tea, "10", None)]), "").unwrap();
    assert_eq!(op_text(stock::cancel_transfer(&mut conn(), &w.shop1_user, t.id)), "Нет доступа к «Склад 1».");
    let canceled = stock::cancel_transfer(&mut conn(), &w.wh1_user, t.id).unwrap();
    assert_eq!(canceled.status, transfer_status::CANCELED);
    assert_eq!(qty(&w.wh1, &w.tea), d("100"));
    assert!(journal_matches_stock());
}

#[test]
fn return_from_store_to_warehouse() {
    let w = make_world();
    fill(&w);
    let there =
        stock::create_shipment(&mut conn(), &w.wh1_user, &w.wh1, &w.shop1, &lines(&[line(&w.tea, "10", None)]), "").unwrap();
    stock::receive_transfer(&mut conn(), &w.shop1_user, there.id, None).unwrap();
    let back =
        stock::create_shipment(&mut conn(), &w.shop1_user, &w.shop1, &w.wh1, &lines(&[line(&w.tea, "4", None)]), "").unwrap();
    // is_return: отправитель — магазин.
    assert_eq!(back.source_id, w.shop1.id);
    assert!(w.shop1.is_store());
    stock::receive_transfer(&mut conn(), &w.wh1_user, back.id, None).unwrap();
    assert_eq!((qty(&w.wh1, &w.tea), qty(&w.shop1, &w.tea)), (d("94"), d("6")));
    assert!(journal_matches_stock());
}

#[test]
fn routes_follow_links() {
    let w = make_world();
    fill(&w);
    let text = op_text(stock::request_transfer(
        &mut conn(),
        &w.shop1_user,
        &w.shop1,
        &w.wh2,
        &lines(&[line(&w.tea, "1", None)]),
        "",
        None,
    ));
    assert!(text.contains("не подключён"), "{text}");
    assert_eq!(text, "Магазин «Магазин 1» не подключён к складу «Склад 2».");
    assert_eq!(
        op_text(stock::create_shipment(&mut conn(), &w.boss, &w.shop1, &w.shop2, &lines(&[line(&w.tea, "1", None)]), "")),
        "Между магазинами товар перемещается через склад."
    );
    stock::create_shipment(&mut conn(), &w.boss, &w.wh1, &w.wh2, &lines(&[line(&w.tea, "1", None)]), "").unwrap();
    assert!(journal_matches_stock());
}

#[test]
fn accounts_act_only_for_themselves() {
    let w = make_world();
    fill(&w);
    let t = request(&w, &[line(&w.tea, "1", None)]);
    for user in [&w.shop1_user, &w.shop2_user, &w.wh2_user] {
        assert_eq!(op_text(stock::ship_transfer(&mut conn(), user, t.id, None)), "Нет доступа к «Склад 1».");
    }
    let text =
        op_text(stock::create_receipt(&mut conn(), &w.wh2_user, &w.wh1, &lines(&[line(&w.tea, "1", Some("1"))]), None, "", None));
    assert_eq!(text, "Нет доступа к «Склад 1».");
    stock::ship_transfer(&mut conn(), &w.boss, t.id, None).unwrap();
    assert!(journal_matches_stock());
}

#[test]
fn companies_are_isolated() {
    let w = make_world();
    let other = make_world();
    fill(&w);
    let t = request(&w, &[line(&w.tea, "1", None)]);
    assert_eq!(op_text(stock::ship_transfer(&mut conn(), &other.boss, t.id, None)), "Документ не найден.");
    let text =
        op_text(stock::create_receipt(&mut conn(), &w.boss, &w.wh1, &lines(&[line(&other.tea, "1", Some("1"))]), None, "", None));
    assert!(text.contains("Товар не найден"), "{text}");
    let text = op_text(stock::create_receipt(
        &mut conn(),
        &other.boss,
        &w.wh1,
        &lines(&[line(&other.tea, "1", Some("1"))]),
        None,
        "",
        None,
    ));
    assert_eq!(text, "Нет доступа к «Склад 1».");
    assert!(journal_matches_stock());
}

#[test]
fn bad_quantities() {
    let w = make_world();
    let cases = [
        (json!("0"), "Количество «Чай» должно быть больше нуля."),
        (json!("-1"), "Количество «Чай» должно быть больше нуля."),
        (json!("1.5"), "«Чай» считается в шт, нужно целое число."),
        (json!("abc"), "Количество «Чай»: нужно число."),
        (json!("NaN"), "Количество «Чай»: нужно число."),
        (json!("Infinity"), "Количество «Чай»: нужно число."),
        (json!(null), "Количество «Чай»: нужно число."),
        (json!("1e30"), "Количество «Чай» слишком большое."),
    ];
    for (value, message) in cases {
        let row = json!([{"product": w.tea.id, "qty": value, "cost": "1"}]);
        assert_eq!(op_text(stock::create_receipt(&mut conn(), &w.boss, &w.wh1, &row, None, "", None)), message, "{value}");
    }
    let twice = lines(&[line(&w.tea, "1", Some("1")), line(&w.tea, "2", Some("1"))]);
    let text = op_text(stock::create_receipt(&mut conn(), &w.boss, &w.wh1, &twice, None, "", None));
    assert!(text.contains("указан дважды"), "{text}");
    assert_eq!(text, "«Чай» указан дважды.");
    let receipts: i64 =
        stock_receipt::table.filter(stock_receipt::company_id.eq(w.company.id)).count().get_result(&mut conn()).unwrap();
    assert_eq!(receipts, 0);
    assert!(journal_matches_stock());
}

#[test]
fn cancel_receipt_only_while_goods_are_there() {
    let w = make_world();
    let receipt = fill(&w);
    stock::create_shipment(&mut conn(), &w.wh1_user, &w.wh1, &w.shop1, &lines(&[line(&w.tea, "1", None)]), "").unwrap();
    assert_eq!(op_text(stock::cancel_receipt(&mut conn(), &w.boss, receipt.id)), "«Чай»: в «Склад 1» есть 99 шт, а нужно 100.");
    let second = fill(&w);
    let canceled = stock::cancel_receipt(&mut conn(), &w.boss, second.id).unwrap();
    assert!(canceled.canceled_at.is_some());
    assert_eq!(qty(&w.wh1, &w.tea), d("99"));
    assert!(journal_matches_stock());
}

#[test]
fn writeoff_and_count() {
    let w = make_world();
    fill(&w);
    stock::create_adjustment(&mut conn(), &w.wh1_user, &w.wh1, "writeoff", &lines(&[line(&w.tea, "3", None)]), "Бой").unwrap();
    assert_eq!(qty(&w.wh1, &w.tea), d("97"));
    stock::create_adjustment(
        &mut conn(),
        &w.wh1_user,
        &w.wh1,
        "count",
        &lines(&[line(&w.tea, "90", None), line(&w.sugar, "0", None)]),
        "",
    )
    .unwrap();
    assert_eq!((qty(&w.wh1, &w.tea), qty(&w.wh1, &w.sugar)), (d("90"), d("0")));
    let text =
        op_text(stock::create_adjustment(&mut conn(), &w.wh1_user, &w.wh1, "writeoff", &lines(&[line(&w.tea, "1", None)]), ""));
    assert_eq!(text, "Укажите причину списания.");
    assert!(journal_matches_stock());
}

// --- Concurrency --------------------------------------------------------------

#[test]
fn two_shipments_cannot_take_the_same_goods() {
    let w = make_world();
    fill_with(&w, "10", "50.5");
    let ids: Vec<i64> = (0..6).map(|_| request(&w, &[line(&w.tea, "7", None)]).id).collect();
    let barrier = Arc::new(Barrier::new(ids.len()));
    let threads: Vec<_> = ids
        .into_iter()
        .map(|id| {
            let (user, barrier) = (w.wh1_user.clone(), barrier.clone());
            std::thread::spawn(move || {
                // У каждого потока своё соединение, как у потоков Django.
                let mut conn = conn();
                barrier.wait();
                match stock::ship_transfer(&mut conn, &user, id, None) {
                    Ok(_) => "ok",
                    Err(AppError::Op(_)) => "no",
                    Err(e) => panic!("{e:?}"),
                }
            })
        })
        .collect();
    let mut results: Vec<&str> = threads.into_iter().map(|t| t.join().unwrap()).collect();
    results.sort();
    assert_eq!(results, ["no", "no", "no", "no", "no", "ok"]);
    assert_eq!(qty(&w.wh1, &w.tea), d("3"));
    assert!(journal_matches_stock());
}

// --- Что легко сломать при переносе ------------------------------------------------

#[test]
fn line_errors_match_django() {
    let w = make_world();
    let other = make_world();
    let receipt = |raw: Value| op_text(stock::create_receipt(&mut conn(), &w.boss, &w.wh1, &raw, None, "", None));
    assert_eq!(receipt(json!("abc")), "Добавьте хотя бы один товар.");
    assert_eq!(receipt(json!(null)), "Добавьте хотя бы один товар.");
    assert_eq!(receipt(json!([])), "Добавьте хотя бы один товар.");
    assert_eq!(receipt(Value::Array(vec![line(&w.tea, "1", Some("1")); 501])), "В одном документе не больше 500 строк.");
    for broken in [json!([1]), json!([{"qty": 1, "cost": 1}]), json!([{"product": null, "qty": 1}]), json!([{"product": "1.0"}])]
    {
        assert_eq!(receipt(broken.clone()), "Список товаров заполнен неверно.", "{broken}");
    }
    // Ошибка всего списка раньше ошибок строк: вторая строка сломана, первая с неверным количеством.
    assert_eq!(receipt(json!([{"product": w.tea.id, "qty": "x"}, {"cost": 1}])), "Список товаров заполнен неверно.");
    for missing in [json!("99999999999999999999"), json!(-5), json!(other.tea.id)] {
        assert_eq!(receipt(json!([{"product": missing, "qty": 1, "cost": 1}])), "Товар не найден.", "{missing}");
    }
    // Строки проверяются по очереди: неверное количество первой строки раньше повтора товара.
    assert_eq!(receipt(json!([line(&w.tea, "x", Some("1")), line(&w.tea, "1", Some("1"))])), "Количество «Чай»: нужно число.");
    assert_eq!(receipt(json!([{"product": w.tea.id, "qty": 1}])), "Цена «Чай»: нужно число.");
    assert_eq!(receipt(json!([{"product": w.tea.id, "qty": 1, "cost": "-1"}])), "Цена «Чай»: недопустимая сумма.");
    // int(): дробь отбрасывается, строка с пробелами и подчёркиваниями годится.
    let id_float = json!(w.tea.id as f64 + 0.7);
    let id_text = json!(format!(" {} ", w.tea.id));
    for id in [id_float, id_text] {
        let done = stock::create_receipt(
            &mut conn(),
            &w.boss,
            &w.wh1,
            &json!([{"product": id, "qty": "1", "cost": "1"}]),
            None,
            "",
            None,
        )
        .unwrap();
        let product_id: i64 = stock_receiptitem::table
            .filter(stock_receiptitem::receipt_id.eq(done.id))
            .select(stock_receiptitem::product_id)
            .first(&mut conn())
            .unwrap();
        assert_eq!(product_id, w.tea.id);
    }
    assert!(journal_matches_stock());
}

#[test]
fn receipt_rules_and_stored_values() {
    let w = make_world();
    let other = make_world();
    let one = lines(&[line(&w.tea, "1", Some("1"))]);
    assert_eq!(
        op_text(stock::create_receipt(&mut conn(), &w.boss, &w.shop1, &one, None, "", None)),
        "Приход оформляется на склад."
    );
    let foreign = stock::get_or_create_supplier(&mut conn(), other.company.id, "Чужой").unwrap();
    assert_eq!(
        op_text(stock::create_receipt(&mut conn(), &w.boss, &w.wh1, &one, Some(&foreign), "", None)),
        "Поставщик не найден."
    );
    // get_or_create: тот же поставщик по названию.
    let supplier = stock::get_or_create_supplier(&mut conn(), w.company.id, "Оптовик").unwrap();
    assert_eq!(stock::get_or_create_supplier(&mut conn(), w.company.id, "Оптовик").unwrap().id, supplier.id);
    let comment = format!("  {}  ", "к".repeat(400));
    let rows = lines(&[line(&w.sugar, "1,250", Some("9 000,5")), line(&w.tea, "2", Some("10000"))]);
    let receipt = stock::create_receipt(&mut conn(), &w.boss, &w.wh1, &rows, Some(&supplier), &comment, None).unwrap();
    assert_eq!(receipt.comment.chars().count(), 300);
    assert!(receipt.comment.chars().all(|c| c == 'к'));
    assert_eq!(receipt.supplier_id, Some(supplier.id));
    assert_eq!(receipt.number, 1);
    // Строки прихода в порядке документа, количества и цены с числом знаков столбца.
    let items: Vec<(i64, String, String)> = stock_receiptitem::table
        .filter(stock_receiptitem::receipt_id.eq(receipt.id))
        .order(stock_receiptitem::id.asc())
        .select((stock_receiptitem::product_id, stock_receiptitem::qty, stock_receiptitem::cost))
        .load::<(i64, rust_decimal::Decimal, rust_decimal::Decimal)>(&mut conn())
        .unwrap()
        .into_iter()
        .map(|(id, qty, cost)| (id, qty.to_string(), cost.to_string()))
        .collect();
    assert_eq!(items, [(w.sugar.id, "1.250".into(), "9000.50".into()), (w.tea.id, "2.000".into(), "10000.00".into())]);
    // Журнал в порядке product_id, а не строк документа.
    let journal: Vec<Movement> = stock_movement::table
        .filter(stock_movement::doc_id.eq(receipt.id))
        .filter(stock_movement::kind.eq("receipt"))
        .order(stock_movement::id.asc())
        .select(Movement::as_select())
        .load(&mut conn())
        .unwrap();
    let mut expected = vec![w.tea.id, w.sugar.id];
    expected.sort();
    assert_eq!(journal.iter().map(|m| m.product_id).collect::<Vec<_>>(), expected);
    assert!(journal.iter().all(|m| m.user_id == Some(w.boss.id) && m.location_id == w.wh1.id));
    // Закупочная цена обновлена простым UPDATE: updated_at товара не тронут.
    let sugar = product(w.sugar.id);
    assert_eq!(sugar.cost_price.to_string(), "9000.50");
    assert_eq!(sugar.updated_at, w.sugar.updated_at);
    // Нулевая цена прихода закупочную не меняет.
    stock::create_receipt(&mut conn(), &w.boss, &w.wh1, &lines(&[line(&w.sugar, "1", Some("0"))]), None, "", None).unwrap();
    assert_eq!(product(w.sugar.id).cost_price.to_string(), "9000.50");
    stock::cancel_receipt(&mut conn(), &w.boss, receipt.id).unwrap();
    assert_eq!(op_text(stock::cancel_receipt(&mut conn(), &w.boss, receipt.id)), "Приход уже отменён.");
    // Чужой приход: DoesNotExist, а не текст.
    assert!(matches!(stock::cancel_receipt(&mut conn(), &other.boss, receipt.id), Err(AppError::NotFound)));
    assert!(journal_matches_stock());
}

#[test]
fn numbers_go_in_order_per_company_and_kind() {
    let w = make_world();
    let other = make_world();
    let numbers: Vec<i32> = (0..3).map(|_| fill(&w).number).collect();
    assert_eq!(numbers, [1, 2, 3]);
    assert_eq!(fill(&other).number, 1);
    let t1 = request(&w, &[line(&w.tea, "1", None)]);
    let t2 = stock::create_shipment(&mut conn(), &w.wh1_user, &w.wh1, &w.shop1, &lines(&[line(&w.tea, "1", None)]), "").unwrap();
    assert_eq!((t1.number, t2.number), (1, 2));
    let adjustment =
        stock::create_adjustment(&mut conn(), &w.wh1_user, &w.wh1, "count", &lines(&[line(&w.tea, "5", None)]), "").unwrap();
    assert_eq!(adjustment.number, 1);
    // Ошибка после выдачи номера откатывает и номер.
    let bad = stock::create_shipment(&mut conn(), &w.wh1_user, &w.wh1, &w.shop1, &lines(&[line(&w.tea, "100", None)]), "");
    assert!(bad.is_err());
    let t3 = stock::create_shipment(&mut conn(), &w.wh1_user, &w.wh1, &w.shop1, &lines(&[line(&w.tea, "1", None)]), "").unwrap();
    assert_eq!(t3.number, 3);
    assert!(journal_matches_stock());
}

#[test]
fn transfer_rules_and_messages() {
    let w = make_world();
    let other = make_world();
    fill(&w);
    let one = lines(&[line(&w.tea, "1", None)]);
    assert_eq!(
        op_text(stock::request_transfer(&mut conn(), &w.shop1_user, &w.shop1, &w.shop2, &one, "", None)),
        "Заявку магазин отправляет на склад."
    );
    assert_eq!(
        op_text(stock::create_shipment(&mut conn(), &w.boss, &w.wh1, &other.shop1, &one, "")),
        "Склад и магазин из разных компаний."
    );
    assert_eq!(
        op_text(stock::create_shipment(&mut conn(), &w.boss, &w.wh1, &w.wh1, &one, "")),
        "Отправитель и получатель совпадают."
    );
    let t = request(&w, &[line(&w.tea, "2", None), line(&w.sugar, "1.5", None)]);
    let items = items_of(&t);
    let ship = |q: Quantities| op_text(stock::ship_transfer(&mut conn(), &w.wh1_user, t.id, Some(&q)));
    assert_eq!(ship(quantities(&[(999_999_999, json!(1))])), "В документе нет такой строки.");
    assert_eq!(
        ship(quantities(&[(items[0].id, json!(0)), (items[1].id, json!("0"))])),
        "Нечего отгружать. Если товара нет, отклоните заявку."
    );
    assert_eq!(ship(quantities(&[(items[0].id, json!("1.5"))])), "«Чай» считается в шт, нужно целое число.");
    assert_eq!(op_text(stock::receive_transfer(&mut conn(), &w.shop1_user, t.id, None)), "Принять нельзя: ждёт отгрузки.");
    assert_eq!(op_text(stock::reject_transfer(&mut conn(), &w.shop1_user, t.id, "x")), "Нет доступа к «Склад 1».");
    let before = reload(&t);
    std::thread::sleep(Duration::from_millis(5));
    let rejected = stock::reject_transfer(&mut conn(), &w.wh1_user, t.id, "  Нет товара  ").unwrap();
    assert_eq!((rejected.status.as_str(), rejected.reject_reason.as_str()), (transfer_status::REJECTED, "Нет товара"));
    assert!(rejected.updated_at > before.updated_at, "auto_now");
    assert_eq!(
        op_text(stock::reject_transfer(&mut conn(), &w.wh1_user, t.id, "x")),
        "Отклонить можно только заявку, которую ещё не отгрузили."
    );
    assert_eq!(op_text(stock::ship_transfer(&mut conn(), &w.wh1_user, t.id, None)), "Заявку уже обработали: отклонено.");
    assert_eq!(op_text(stock::cancel_transfer(&mut conn(), &w.shop1_user, t.id)), "Отменить нельзя: отклонено.");
    assert_eq!(op_text(stock::ship_transfer(&mut conn(), &w.wh1_user, 999_999_999, None)), "Документ не найден.");
    // Заявку отменяет магазин, а не склад.
    let t2 = request(&w, &[line(&w.tea, "2", None)]);
    assert_eq!(op_text(stock::cancel_transfer(&mut conn(), &w.wh1_user, t2.id)), "Нет доступа к «Магазин 1».");
    assert_eq!(stock::cancel_transfer(&mut conn(), &w.shop1_user, t2.id).unwrap().status, transfer_status::CANCELED);
    // Закрытое место.
    diesel::update(companies_location::table.find(w.wh2.id))
        .set(companies_location::is_active.eq(false))
        .execute(&mut conn())
        .unwrap();
    let mut closed = w.wh2.clone();
    closed.is_active = false;
    assert_eq!(op_text(stock::create_shipment(&mut conn(), &w.boss, &w.wh1, &closed, &one, "")), "«Склад 2» закрыт.");
    let receipt_one = lines(&[line(&w.tea, "1", Some("1"))]);
    assert_eq!(op_text(stock::create_receipt(&mut conn(), &w.boss, &closed, &receipt_one, None, "", None)), "«Склад 2» закрыт.");
    assert_eq!(qty(&w.wh1, &w.tea), d("100"));
    assert!(journal_matches_stock());
}

#[test]
fn shipment_stores_who_and_when() {
    let w = make_world();
    fill(&w);
    let t = stock::create_shipment(&mut conn(), &w.wh1_user, &w.wh1, &w.shop1, &lines(&[line(&w.tea, "3", None)]), " Срочно ")
        .unwrap();
    assert_eq!((t.status.as_str(), t.comment.as_str()), (transfer_status::SHIPPED, "Срочно"));
    assert_eq!((t.created_by_id, t.shipped_by_id, t.received_by_id), (Some(w.wh1_user.id), Some(w.wh1_user.id), None));
    assert!(t.shipped_at.is_some() && t.received_at.is_none() && t.uuid.is_none());
    let item = &items_of(&t)[0];
    assert_eq!((item.requested_qty, item.shipped_qty, item.received_qty), (None, Some(d("3")), None));
    let done = stock::receive_transfer(&mut conn(), &w.shop1_user, t.id, None).unwrap();
    assert_eq!((done.status.as_str(), done.received_by_id), (transfer_status::RECEIVED, Some(w.shop1_user.id)));
    assert!(done.received_at.is_some() && done.updated_at >= t.updated_at);
    // Повтор uuid заявки — нарушение уникальности, как IntegrityError.
    let uuid = uuid::Uuid::new_v4();
    let one = lines(&[line(&w.tea, "1", None)]);
    let first = stock::request_transfer(&mut conn(), &w.shop1_user, &w.shop1, &w.wh1, &one, "", Some(uuid)).unwrap();
    assert_eq!(first.uuid, Some(uuid));
    match stock::request_transfer(&mut conn(), &w.shop1_user, &w.shop1, &w.wh1, &one, "", Some(uuid)) {
        Err(AppError::Db(e)) => assert!(ombor::db::is_unique_violation(&e)),
        other => panic!("{other:?}"),
    }
    assert!(journal_matches_stock());
}

#[test]
fn adjustment_items_and_journal() {
    let w = make_world();
    fill(&w);
    let count = stock::create_adjustment(
        &mut conn(),
        &w.wh1_user,
        &w.wh1,
        "count",
        &lines(&[line(&w.tea, "100", None), line(&w.sugar, "60", None)]),
        "  Пересчёт  ",
    )
    .unwrap();
    assert_eq!((count.kind.as_str(), count.reason.as_str()), ("count", "Пересчёт"));
    let items: Vec<(i64, String, String)> = stock_adjustmentitem::table
        .filter(stock_adjustmentitem::adjustment_id.eq(count.id))
        .order(stock_adjustmentitem::id.asc())
        .select((stock_adjustmentitem::product_id, stock_adjustmentitem::before, stock_adjustmentitem::delta))
        .load::<(i64, rust_decimal::Decimal, rust_decimal::Decimal)>(&mut conn())
        .unwrap()
        .into_iter()
        .map(|(id, before, delta)| (id, before.to_string(), delta.to_string()))
        .collect();
    assert_eq!(items, [(w.tea.id, "100.000".into(), "0.000".into()), (w.sugar.id, "50.500".into(), "9.500".into())]);
    // Нулевая разница в журнал не попадает.
    let kinds: Vec<(i64, String)> = stock_movement::table
        .filter(stock_movement::doc_id.eq(count.id))
        .filter(stock_movement::kind.eq("count"))
        .select((stock_movement::product_id, stock_movement::kind))
        .load(&mut conn())
        .unwrap();
    assert_eq!(kinds, [(w.sugar.id, "count".to_string())]);
    // Насчитать меньше нуля нельзя, списать больше остатка тоже.
    assert_eq!(
        op_text(stock::create_adjustment(&mut conn(), &w.wh1_user, &w.wh1, "count", &lines(&[line(&w.tea, "-1", None)]), "")),
        "Количество «Чай» должно быть больше нуля."
    );
    assert_eq!(
        op_text(stock::create_adjustment(
            &mut conn(),
            &w.wh1_user,
            &w.wh1,
            "writeoff",
            &lines(&[line(&w.tea, "500", None)]),
            "x"
        )),
        "«Чай»: в «Склад 1» есть 100 шт, а нужно 500."
    );
    assert_eq!(
        op_text(stock::create_adjustment(
            &mut conn(),
            &w.wh1_user,
            &w.wh1,
            "writeoff",
            &lines(&[line(&w.tea, "1", None)]),
            " \t "
        )),
        "Укажите причину списания."
    );
    assert!(journal_matches_stock());
}

#[test]
fn qty_and_money_like_python_decimal() {
    let w = make_world();
    let (tea, sugar) = (&w.tea, &w.sugar);
    let qty_of = |value: Value, product: &Product| match stock::parse_qty(&value, product, false) {
        Ok(qty) => qty.to_string(),
        Err(AppError::Op(text)) => text,
        Err(e) => panic!("{e:?}"),
    };
    // Ожидания сняты с Django (stock.services.parse_qty) в контейнере.
    let cases = [
        (json!("1.5"), "1.500", "«Чай» считается в шт, нужно целое число."),
        (json!("-0"), "Количество «Сахар» должно быть больше нуля.", "Количество «Чай» должно быть больше нуля."),
        (json!("1e-3"), "0.001", "«Чай» считается в шт, нужно целое число."),
        (
            json!("0.0001"),
            "Количество «Сахар»: не больше трёх знаков после запятой.",
            "Количество «Чай»: не больше трёх знаков после запятой.",
        ),
        (
            json!("12.3456789012345678901234567890123"),
            "Количество «Сахар»: не больше трёх знаков после запятой.",
            "Количество «Чай»: не больше трёх знаков после запятой.",
        ),
        (
            json!("-0.000000000000000000000000000000001"),
            "Количество «Сахар» должно быть больше нуля.",
            "Количество «Чай» должно быть больше нуля.",
        ),
        (
            json!("0.0000000000000000000000000000000001"),
            "Количество «Сахар»: не больше трёх знаков после запятой.",
            "Количество «Чай»: не больше трёх знаков после запятой.",
        ),
        (json!("9999999.0000000000000000000000001"), "Количество «Сахар» слишком большое.", "Количество «Чай» слишком большое."),
        (json!("9999999.000"), "9999999.000", "9999999.000"),
        (json!("1,5"), "1.500", "«Чай» считается в шт, нужно целое число."),
        (json!("1 000"), "1000.000", "1000.000"),
        (json!("1\u{a0}000"), "1000.000", "1000.000"),
        (json!(" 7 "), "7.000", "7.000"),
        (json!("1_000"), "1000.000", "1000.000"),
        (json!("-1e40"), "Количество «Сахар» должно быть больше нуля.", "Количество «Чай» должно быть больше нуля."),
        (json!("1e40"), "Количество «Сахар» слишком большое.", "Количество «Чай» слишком большое."),
        (json!(true), "Количество «Сахар»: нужно число.", "Количество «Чай»: нужно число."),
        (json!(2.5), "2.500", "«Чай» считается в шт, нужно целое число."),
        (json!(3), "3.000", "3.000"),
        (json!([1]), "Количество «Сахар»: нужно число.", "Количество «Чай»: нужно число."),
    ];
    for (value, for_sugar, for_tea) in cases {
        assert_eq!(qty_of(value.clone(), sugar), for_sugar, "{value}");
        assert_eq!(qty_of(value.clone(), tea), for_tea, "{value}");
    }
    assert_eq!(stock::parse_qty(&json!("0"), tea, true).unwrap().to_string(), "0.000");
    assert_eq!(stock::parse_qty(&json!("-0"), tea, true).unwrap().to_string(), "0.000");
    let money = |value: Value| match stock::parse_money(&value, "Цена") {
        Ok(amount) => amount.to_string(),
        Err(AppError::Op(text)) => text,
        Err(e) => panic!("{e:?}"),
    };
    let cases = [
        (json!("1.005"), "1.00"),
        (json!("1.015"), "1.02"),
        (json!("99999999999.995"), "Цена: недопустимая сумма."),
        (json!("99999999999"), "99999999999.00"),
        (json!("99999999999.004"), "Цена: недопустимая сумма."),
        (json!("0.005000000000000000000000000000001"), "0.01"),
        (json!("0.0049999999999999999999999999999999"), "0.00"),
        (json!("-0"), "0.00"),
        (json!("-0.001"), "Цена: недопустимая сумма."),
        (json!("abc"), "Цена: нужно число."),
        (json!(null), "Цена: нужно число."),
        (json!(12000), "12000.00"),
        (json!(1.5), "1.50"),
        (json!("1e11"), "Цена: недопустимая сумма."),
        (json!("1e12"), "Цена: недопустимая сумма."),
        (json!("100000000000.0000000000000000000001"), "Цена: недопустимая сумма."),
        (json!("99999999998.9999999999999999999999999"), "99999999999.00"),
    ];
    for (value, expected) in cases {
        assert_eq!(money(value.clone()), expected, "{value}");
    }
}

#[test]
fn events_reach_both_places_after_commit() {
    let w = make_world();
    fill(&w);
    let hub = server().state.hub.clone();
    let mut wh1 = hub.join(vec![ombor::events::group::place(w.wh1.id)]);
    let mut shop1 = hub.join(vec![ombor::events::group::place(w.shop1.id)]);
    let mut shop2 = hub.join(vec![ombor::events::group::place(w.shop2.id)]);
    let mut wh2 = hub.join(vec![ombor::events::group::place(w.wh2.id)]);
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let drain = |member: &mut ombor::events::Membership| -> Vec<String> {
        runtime.block_on(async {
            let mut got = Vec::new();
            while let Ok(Some(what)) = tokio::time::timeout(Duration::from_millis(700), member.events.recv()).await {
                got.push(what);
            }
            got.sort();
            got
        })
    };
    // События прихода могли дойти уже после подписки: сначала всё старое вычитывается.
    for member in [&mut wh1, &mut shop1, &mut shop2, &mut wh2] {
        drain(member);
    }
    // Ошибка в середине отгрузки откатывает и события.
    let fail = stock::create_shipment(&mut conn(), &w.wh1_user, &w.wh1, &w.shop1, &lines(&[line(&w.tea, "1000", None)]), "");
    assert!(fail.is_err());
    assert_eq!(drain(&mut wh1), Vec::<String>::new());
    stock::create_shipment(&mut conn(), &w.wh1_user, &w.wh1, &w.shop1, &lines(&[line(&w.tea, "1", None)]), "").unwrap();
    // Перемещение — обоим местам; остаток склада — ещё и подключённым магазинам.
    assert_eq!(drain(&mut wh1), ["stock", "transfers"]);
    assert_eq!(drain(&mut shop1), ["stock", "transfers"]);
    assert_eq!(drain(&mut shop2), ["stock"]);
    assert_eq!(drain(&mut wh2), Vec::<String>::new());
}
