//! «Скачать в Excel» у списков кабинета и строки документа из Excel.

mod common;
#[path = "cabinet_support/mod.rs"]
mod support;

use std::io::Cursor;

use calamine::{Data, Reader, Xlsx, open_workbook_from_rs};
use common::*;
use diesel::prelude::*;
use ombor::schema::*;
use serde_json::Value;
use support::*;

type Book = Vec<(String, Vec<Vec<String>>)>;

/// Листы книги: имя и ячейки текстом (число без «.0», пусто — пустая строка).
fn read_book(data: &[u8]) -> Book {
    let mut book: Xlsx<_> = open_workbook_from_rs(Cursor::new(data.to_vec())).unwrap();
    let names = book.sheet_names();
    names
        .into_iter()
        .map(|name| {
            let range = book.worksheet_range(&name).unwrap();
            let rows = range
                .rows()
                .map(|row| {
                    row.iter()
                        .map(|cell| match cell {
                            Data::Empty => String::new(),
                            Data::Float(value) => format!("{value}"),
                            other => other.to_string(),
                        })
                        .collect()
                })
                .collect();
            (name, rows)
        })
        .collect()
}

/// Скачивает книгу: имя файла из Content-Disposition и листы.
async fn excel(browser: &Browser, path: &str) -> (String, Book) {
    let response = browser.http.get(url(path)).send().await.unwrap();
    assert_eq!(response.status(), 200, "{path}");
    let header = |name: &str| response.headers().get(name).and_then(|v| v.to_str().ok()).unwrap_or_default().to_string();
    assert_eq!(header("content-type"), "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet", "{path}");
    let disposition = header("content-disposition");
    (disposition, read_book(&response.bytes().await.unwrap()))
}

fn names(book: &Book) -> Vec<&str> {
    book.iter().map(|(name, _)| name.as_str()).collect()
}

fn header(book: &Book, sheet: usize) -> Vec<&str> {
    book[sheet].1[0].iter().map(String::as_str).collect()
}

/// Есть ли на листе строка со всеми этими ячейками.
fn has_row(book: &Book, sheet: usize, cells: &[&str]) -> bool {
    book[sheet].1.iter().any(|row| cells.iter().all(|cell| row.iter().any(|c| c == cell)))
}

#[tokio::test]
async fn every_list_downloads_as_excel() {
    let d = docs();
    let w = &d.w;
    let boss = Browser::force_login(&w.boss);

    let (disposition, book) = excel(&boss, "/receipts/?format=xlsx").await;
    assert!(disposition.starts_with("attachment; filename=\"receipts-"), "{disposition}");
    assert_eq!(names(&book), ["Приходы", "Строки"]);
    assert_eq!(header(&book, 0), ["Номер", "Дата", "Склад", "Поставщик", "Товаров", "Сумма", "Оформил", "Отменён"]);
    assert!(has_row(&book, 0, &[&d.receipt.number.to_string(), "Склад 1"]), "{book:?}");
    assert_eq!(header(&book, 1)[4..8], ["Товар", "Артикул", "Единица", "Количество"]);
    assert!(has_row(&book, 1, &[&d.receipt.number.to_string(), "Чай", "шт"]), "{book:?}");

    let (_, book) = excel(&boss, "/transfers/?format=xlsx").await;
    assert_eq!(names(&book), ["Перемещения", "Строки"]);
    assert!(has_row(&book, 0, &[&d.shipment.number.to_string(), "Склад 1", "Магазин 1"]), "{book:?}");
    assert!(has_row(&book, 1, &[&d.shipment.number.to_string(), "Чай", "7"]), "{book:?}");
    // Фильтр страницы действует и на выгрузку: только заявки.
    let (_, book) = excel(&boss, "/transfers/?status=requested&format=xlsx").await;
    assert!(has_row(&book, 0, &[&d.request_doc.number.to_string()]));
    assert!(!has_row(&book, 0, &[&d.shipment.number.to_string(), "Склад 1", "Магазин 1"]), "{book:?}");

    let (_, book) = excel(&boss, "/adjustments/?format=xlsx").await;
    assert_eq!(names(&book), ["Списания и пересчёт", "Строки"]);
    assert_eq!(header(&book, 1)[7..], ["Числилось", "Изменение", "Стало"]);
    assert!(has_row(&book, 1, &[&d.count.number.to_string(), "Сахар", "40"]), "{book:?}");

    let (_, book) = excel(&boss, "/sales/?format=xlsx").await;
    assert_eq!(names(&book), ["Чеки", "Строки"]);
    assert!(has_row(&book, 0, &[&d.sale.number.to_string(), "Продажа", "Магазин 1"]), "{book:?}");
    assert!(has_row(&book, 1, &[&d.sale.number.to_string(), "Чай", "2"]), "{book:?}");

    let (_, book) = excel(&boss, "/stock/?format=xlsx").await;
    assert_eq!(names(&book), ["Остатки"]);
    let titles = header(&book, 0);
    assert_eq!(titles[..5], ["Код", "Товар", "Артикул", "Единица", "Всего"]);
    assert!(titles.contains(&"Склад 1") && titles.contains(&"Магазин 1"), "{titles:?}");
    assert!(has_row(&book, 0, &[&w.tea.id.to_string(), "Чай"]), "{book:?}");

    let (_, book) = excel(&boss, "/goods/?format=xlsx").await;
    assert_eq!(names(&book), ["Движение товаров"]);
    assert!(has_row(&book, 0, &["Чай"]));

    let (_, book) = excel(&boss, "/places/?format=xlsx").await;
    assert_eq!(names(&book), ["Склады и магазины", "Входы"]);
    assert!(has_row(&book, 0, &["Магазин 1", "Магазин", "да"]), "{book:?}");
    assert!(has_row(&book, 1, &[&w.boss.username, "Вся компания"]), "{book:?}");
    assert!(has_row(&book, 1, &[&w.shop1_user.username, "Магазин 1"]), "{book:?}");

    // Кнопки на страницах сохраняют фильтры адреса.
    let page = boss.get("/transfers/?status=requested").await;
    assert!(page.contains("href=\"?status=requested&amp;format=xlsx\""), "{}", page.text);
}

#[tokio::test]
async fn store_downloads_its_own_sales_and_language_follows_the_cabinet() {
    let d = docs();
    let shop = Browser::force_login(&d.w.shop1_user);
    let (_, book) = excel(&shop, "/sales/?format=xlsx").await;
    assert!(has_row(&book, 1, &[&d.sale.number.to_string(), "Чай"]));
    // Приход магазину недоступен, и выгрузка тоже.
    assert_eq!(shop.get("/receipts/?format=xlsx").await.status, 403);
    diesel::update(users_user::table.find(d.w.boss.id)).set(users_user::language.eq("en")).execute(&mut conn()).unwrap();
    let (_, book) = excel(&Browser::force_login(&d.w.boss), "/receipts/?format=xlsx").await;
    assert_eq!(names(&book), ["Goods receipts", "Rows"]);
}

#[tokio::test]
async fn line_template_has_the_import_columns() {
    let w = make_world();
    let boss = Browser::force_login(&w.boss);
    let (disposition, book) = excel(&boss, "/lines/template/?cost=1").await;
    assert!(disposition.contains("filename=\"lines-"), "{disposition}");
    assert_eq!(header(&book, 0), ["Код", "Товар", "Артикул", "Штрихкод", "Количество", "Закупочная цена"]);
    let (_, book) = excel(&boss, "/lines/template/").await;
    assert_eq!(header(&book, 0).len(), 5);
}

/// Ячейка файла для загрузки.
enum X {
    S(&'static str),
    N(f64),
    E,
}

fn xlsx(rows: &[Vec<X>]) -> Vec<u8> {
    let mut book = rust_xlsxwriter::Workbook::new();
    let sheet = book.add_worksheet();
    for (r, row) in rows.iter().enumerate() {
        for (c, cell) in row.iter().enumerate() {
            match cell {
                X::S(text) => sheet.write_string(r as u32, c as u16, *text).map(|_| ()).unwrap(),
                X::N(value) => sheet.write_number(r as u32, c as u16, *value).map(|_| ()).unwrap(),
                X::E => {}
            }
        }
    }
    book.save_to_buffer().unwrap()
}

/// POST /lines/import/ как скрипт редактора: файл и токен формы документа.
async fn import(browser: &Browser, query: &str, token: Option<&str>, data: &[u8]) -> (u16, Value) {
    let boundary = "----ombor-lines-boundary-5DkR2";
    let mut body: Vec<u8> = Vec::new();
    if let Some(token) = token {
        body.extend(
            format!("--{boundary}\r\nContent-Disposition: form-data; name=\"csrfmiddlewaretoken\"\r\n\r\n{token}\r\n").as_bytes(),
        );
    }
    body.extend(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"lines.xlsx\"\r\nContent-Type: application/octet-stream\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(data);
    body.extend(format!("\r\n--{boundary}--\r\n").as_bytes());
    let request = browser
        .http
        .post(url(&format!("/lines/import/{query}")))
        .header("content-type", format!("multipart/form-data; boundary={boundary}"))
        .body(body);
    let page = browser.send(request).await;
    (page.status, serde_json::from_str(&page.text).unwrap_or(Value::Null))
}

#[tokio::test]
async fn lines_come_from_a_file_by_sku_name_and_code() {
    let w = make_world();
    let c = &mut conn();
    diesel::update(catalog_product::table.find(w.tea.id)).set(catalog_product::sku.eq("T-1")).execute(c).unwrap();
    let boss = Browser::force_login(&w.boss);
    let token = boss.csrf_now();
    let file = xlsx(&[
        vec![X::S("Товар"), X::S("Артикул"), X::S("Штрихкод"), X::S("Кол-во"), X::S("Цена")],
        vec![X::E, X::S("t-1"), X::E, X::N(3.0), X::N(1000.0)],
        vec![X::S("сахар"), X::E, X::E, X::N(2.5), X::E],
        vec![X::S("Чай"), X::E, X::E, X::N(2.0), X::E],
        vec![X::S("Кофе"), X::E, X::E, X::N(1.0), X::E],
        vec![X::S("Сахар"), X::E, X::E, X::E, X::E],
        vec![X::S("Сахар"), X::E, X::E, X::S("много"), X::E],
    ]);
    let (status, result) = import(&boss, &format!("?place={}", w.wh1.id), Some(&token), &file).await;
    assert_eq!(status, 200, "{result}");
    let lines = result["lines"].as_array().unwrap();
    assert_eq!(lines.len(), 2, "{result}");
    // Чай по артикулу и по названию — одна строка с суммой, цена из первой строки.
    assert_eq!(
        (lines[0]["product"]["name"].as_str(), lines[0]["qty"].as_str(), lines[0]["cost"].as_str()),
        (Some("Чай"), Some("5"), Some("1000"))
    );
    assert!(lines[0]["product"]["stock"].is_string(), "остаток выбранного склада: {result}");
    assert_eq!((lines[1]["product"]["name"].as_str(), lines[1]["qty"].as_str()), (Some("Сахар"), Some("2.5")));
    assert_eq!(result["skipped"], 1);
    let problems: Vec<(u64, &str)> = result["problems"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| (p["row"].as_u64().unwrap(), p["text"].as_str().unwrap()))
        .collect();
    assert_eq!(problems, [(5, "Не нашёлся товар «Кофе»."), (7, "«много» — не число.")]);

    // Выгрузка остатков как пересчёт: количество из столбца с названием места, ноль остаётся.
    let stock = xlsx(&[
        vec![X::S("Код"), X::S("Товар"), X::S("Всего"), X::S("Склад 1"), X::S("Склад 2")],
        vec![X::N(w.tea.id as f64), X::S("Чай"), X::N(10.0), X::N(7.0), X::N(3.0)],
        vec![X::N(w.sugar.id as f64), X::S("Сахар"), X::N(0.0), X::N(0.0), X::E],
    ]);
    let (_, result) = import(&boss, &format!("?place={}&zero=1", w.wh2.id), Some(&token), &stock).await;
    let picked: Vec<(&str, &str)> = result["lines"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| (l["product"]["name"].as_str().unwrap(), l["qty"].as_str().unwrap()))
        .collect();
    assert_eq!(picked, [("Чай", "3")], "у Сахара на втором складе пусто: {result}");
    let (_, result) = import(&boss, &format!("?place={}&zero=1", w.wh1.id), Some(&token), &stock).await;
    assert_eq!(result["lines"].as_array().unwrap().len(), 2, "{result}");
    assert_eq!(result["lines"][1]["qty"], "0");

    // Файл без столбца количества — понятная ошибка; без токена — отказ CSRF.
    let (status, result) = import(&boss, "", Some(&token), &xlsx(&[vec![X::S("Товар")], vec![X::S("Чай")]])).await;
    assert_eq!(status, 400);
    assert!(result["error"].as_str().unwrap().starts_with("Не нашлась строка заголовков"), "{result}");
    let (status, _) = import(&boss, "", None, &file).await;
    assert_eq!(status, 403);
}

#[tokio::test]
async fn editors_offer_the_file_and_lists_link_to_them() {
    let w = make_world();
    let boss = Browser::force_login(&w.boss);
    for path in ["/receipts/new/", "/transfers/new/?mode=ship", "/adjustments/new/count/"] {
        let page = boss.get(path).await;
        assert!(page.contains("data-import=\"/lines/import/\""), "{path}: {}", page.text);
        assert!(page.contains("data-file-pick>Загрузить из Excel</button>"), "{path}");
    }
    assert!(boss.get("/receipts/new/").await.contains("<a class=\"btn small\" href=\"/lines/template/?cost=1\">"));
    assert!(boss.get("/receipts/").await.contains("href=\"/receipts/new/?import=1\""));
    assert!(boss.get("/stock/").await.contains("href=\"/adjustments/new/count/?import=1\""));
}
