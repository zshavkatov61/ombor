//! Товары в Excel: выгрузка, загрузка, ошибки файла и строк, доступ.

mod common;
#[path = "cabinet_support/mod.rs"]
mod support;

use std::io::Cursor;
use std::time::Duration;

use calamine::{Data, Reader, Xlsx, open_workbook_from_rs};
use common::*;
use diesel::prelude::*;
use ombor::models::Product;
use ombor::schema::*;
use support::*;

const TITLES: [&str; 14] = [
    "Код",
    "Название",
    "Категория",
    "Артикул",
    "Единица",
    "Цена продажи",
    "Закупочная цена",
    "Минимальный остаток",
    "Штрихкоды",
    "ИКПУ",
    "Код упаковки",
    "НДС",
    "Маркированный",
    "Продаётся",
];

/// Ячейка файла для загрузки: текст, число или пусто.
#[derive(Clone, Debug)]
enum X {
    S(String),
    N(f64),
    E,
}

fn s(text: &str) -> X {
    X::S(text.to_string())
}

fn n(value: f64) -> X {
    X::N(value)
}

/// Строка из текстов: пустой текст — пустая ячейка.
fn texts(cells: &[&str]) -> Vec<X> {
    cells.iter().map(|t| if t.is_empty() { X::E } else { s(t) }).collect()
}

fn xlsx(rows: &[Vec<X>]) -> Vec<u8> {
    let mut book = rust_xlsxwriter::Workbook::new();
    let sheet = book.add_worksheet();
    for (r, row) in rows.iter().enumerate() {
        for (c, cell) in row.iter().enumerate() {
            match cell {
                X::S(text) => sheet.write_string(r as u32, c as u16, text).map(|_| ()).unwrap(),
                X::N(value) => sheet.write_number(r as u32, c as u16, *value).map(|_| ()).unwrap(),
                X::E => {}
            }
        }
    }
    book.save_to_buffer().unwrap()
}

/// Ячейки первого листа как их видит calamine.
fn sheet_rows(data: &[u8]) -> (String, Vec<Vec<Data>>) {
    let mut book: Xlsx<_> = open_workbook_from_rs(Cursor::new(data.to_vec())).unwrap();
    let name = book.sheet_names()[0].clone();
    let range = book.worksheet_range(&name).unwrap();
    (name, range.rows().map(|r| r.to_vec()).collect())
}

/// Выгрузка обратно в ячейки для загрузки, с правкой.
fn to_cells(rows: &[Vec<Data>]) -> Vec<Vec<X>> {
    rows.iter()
        .map(|row| {
            row.iter()
                .map(|cell| match cell {
                    Data::String(text) => s(text),
                    Data::Float(value) => n(*value),
                    Data::Int(value) => n(*value as f64),
                    Data::Empty => X::E,
                    other => panic!("неожиданная ячейка {other:?}"),
                })
                .collect()
        })
        .collect()
}

struct Download {
    status: u16,
    content_type: String,
    disposition: String,
    data: Vec<u8>,
}

async fn download(browser: &Browser) -> Download {
    let response = browser.http.get(url("/products/excel/")).send().await.unwrap();
    let header = |name: &str| response.headers().get(name).and_then(|v| v.to_str().ok()).unwrap_or_default().to_string();
    let (status, content_type, disposition) = (response.status().as_u16(), header("content-type"), header("content-disposition"));
    Download { status, content_type, disposition, data: response.bytes().await.unwrap().to_vec() }
}

/// Форма загрузки (multipart) с токеном CSRF и файлом.
async fn upload_with(browser: &Browser, token: Option<&str>, file_name: &str, data: &[u8]) -> Page {
    let boundary = "----ombor-test-boundary-7MA4YWxk";
    let mut body: Vec<u8> = Vec::new();
    if let Some(token) = token {
        body.extend(
            format!("--{boundary}\r\nContent-Disposition: form-data; name=\"csrfmiddlewaretoken\"\r\n\r\n{token}\r\n").as_bytes(),
        );
    }
    body.extend(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{file_name}\"\r\nContent-Type: application/octet-stream\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(data);
    body.extend(format!("\r\n--{boundary}--\r\n").as_bytes());
    let request = browser
        .http
        .post(url("/products/import/"))
        .header("content-type", format!("multipart/form-data; boundary={boundary}"))
        .body(body);
    browser.send(request).await
}

async fn upload(browser: &Browser, file_name: &str, data: &[u8]) -> Page {
    let token = browser.csrf_now();
    upload_with(browser, Some(&token), file_name, data).await
}

fn product(id: i64) -> Product {
    catalog_product::table.find(id).select(Product::as_select()).first(&mut conn()).unwrap()
}

fn codes(id: i64) -> Vec<String> {
    catalog_barcode::table
        .filter(catalog_barcode::product_id.eq(id))
        .order(catalog_barcode::id.asc())
        .select(catalog_barcode::code)
        .load(&mut conn())
        .unwrap()
}

fn category_name(product: &Product) -> Option<String> {
    product.category_id.map(|id| catalog_category::table.find(id).select(catalog_category::name).first(&mut conn()).unwrap())
}

fn by_name(company_id: i64, name: &str) -> Option<Product> {
    catalog_product::table
        .filter(catalog_product::company_id.eq(company_id))
        .filter(catalog_product::name.eq(name))
        .select(Product::as_select())
        .first(&mut conn())
        .optional()
        .unwrap()
}

/// Всё, что загрузка могла бы поменять у компании: товары, штрихкоды, категории, остатки.
fn snapshot(company_id: i64) -> String {
    let conn = &mut conn();
    let products: Vec<Product> = catalog_product::table
        .filter(catalog_product::company_id.eq(company_id))
        .order(catalog_product::id.asc())
        .select(Product::as_select())
        .load(conn)
        .unwrap();
    let barcodes: Vec<(i64, i64, String)> = catalog_barcode::table
        .filter(catalog_barcode::company_id.eq(company_id))
        .order(catalog_barcode::id.asc())
        .select((catalog_barcode::id, catalog_barcode::product_id, catalog_barcode::code))
        .load(conn)
        .unwrap();
    let categories: Vec<(i64, String)> = catalog_category::table
        .filter(catalog_category::company_id.eq(company_id))
        .order(catalog_category::id.asc())
        .select((catalog_category::id, catalog_category::name))
        .load(conn)
        .unwrap();
    let ids: Vec<i64> = products.iter().map(|p| p.id).collect();
    let stock: i64 = stock_stock::table.filter(stock_stock::product_id.eq_any(&ids)).count().get_result(conn).unwrap();
    format!("{products:?}\n{barcodes:?}\n{categories:?}\n{stock}")
}

fn set_product(id: i64, sku: &str, mxik: &str, active: bool) {
    diesel::update(catalog_product::table.find(id))
        .set((catalog_product::sku.eq(sku), catalog_product::mxik.eq(mxik), catalog_product::is_active.eq(active)))
        .execute(&mut conn())
        .unwrap();
}

#[tokio::test]
async fn export_has_header_and_all_products() {
    let w = make_world();
    let boss = Browser::force_login(&w.boss);
    let conn = &mut conn();
    let old = create_product(conn, &w.company, "Архивный", "l", "100");
    set_product(old.id, "OLD-1", "", false);
    set_product(w.sugar.id, "S-1", "10101001001000000", true);
    let page = boss
        .post(
            &format!("/products/{}/", w.tea.id),
            &[
                ("name", "Чай"),
                ("unit", "pcs"),
                ("sale_price", "15000.50"),
                ("cost_price", "9000"),
                ("min_stock", "2.5"),
                ("vat_percent", "12"),
                ("is_marked", "on"),
                ("is_active", "on"),
                ("category_name", "Напитки"),
                ("barcode_list", "4780000000017\n0478000000002"),
            ],
        )
        .await;
    assert_eq!(page.status, 302, "{}", page.text);

    let file = download(&boss).await;
    assert_eq!(file.status, 200);
    assert_eq!(file.content_type, "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet");
    let today = ombor::domain::reports::today();
    assert!(file.disposition.starts_with(&format!("attachment; filename=\"products-{today}.xlsx\"; filename*=UTF-8''")));
    let encoded = format!("Товары Компания {} {today}.xlsx", w.prefix);
    let encoded: String = percent_encoding::utf8_percent_encode(&encoded, percent_encoding::NON_ALPHANUMERIC)
        .to_string()
        .replace("%2E", ".")
        .replace("%2D", "-");
    assert!(file.disposition.ends_with(&encoded), "{}", file.disposition);

    let (name, rows) = sheet_rows(&file.data);
    assert_eq!(name, "Товары");
    let header: Vec<String> = rows[0].iter().map(|c| c.to_string()).collect();
    assert_eq!(header, TITLES);
    // Все товары компании, и снятые с продажи, по названию.
    let names: Vec<String> = rows[1..].iter().map(|r| r[1].to_string()).collect();
    assert_eq!(names, ["Архивный", "Сахар", "Чай"]);
    let tea = &rows[3];
    assert_eq!(tea[0], Data::Float(w.tea.id as f64));
    assert_eq!(tea[2], Data::String("Напитки".into()));
    assert_eq!(tea[4], Data::String("шт".into()));
    assert_eq!(tea[5], Data::Float(15000.5));
    assert_eq!(tea[6], Data::Float(9000.0));
    assert_eq!(tea[7], Data::Float(2.5));
    // Штрихкоды и коды — текст: Excel не превратит их в 4,78E+12 и не потеряет ведущий ноль.
    assert_eq!(tea[8], Data::String("4780000000017, 0478000000002".into()));
    assert_eq!(tea[11], Data::String("12%".into()));
    assert_eq!(tea[12], Data::String("да".into()));
    assert_eq!(tea[13], Data::String("да".into()));
    let sugar = &rows[2];
    assert_eq!(sugar[3], Data::String("S-1".into()));
    assert_eq!(sugar[4], Data::String("кг".into()));
    assert_eq!(sugar[8], Data::Empty);
    assert_eq!(sugar[9], Data::String("10101001001000000".into()));
    assert_eq!(sugar[11], Data::String("Без НДС".into()));
    assert_eq!(sugar[12], Data::String("нет".into()));
    let old = &rows[1];
    assert_eq!(old[4], Data::String("л".into()));
    assert_eq!(old[13], Data::String("нет".into()));

    // Склад тоже выгружает; страница «Товары» ведёт на выгрузку и загрузку.
    assert_eq!(download(&Browser::force_login(&w.wh1_user)).await.status, 200);
    let list = boss.get("/products/").await;
    assert!(list.contains("href=\"/products/excel/\">Скачать в Excel</a>"), "{}", list.text);
    assert!(list.contains("href=\"/products/import/\">Загрузить из Excel</a>"));
    let form = boss.get("/products/import/").await;
    assert_eq!(form.status, 200);
    assert!(form.contains("enctype=\"multipart/form-data\""));
    assert!(form.contains("href=\"/products/excel/\""));
    assert!(form.contains("«Приход»"));
}

#[tokio::test]
async fn round_trip_updates_only_changed_rows() {
    let w = make_world();
    let boss = Browser::force_login(&w.boss);
    let before_tea = product(w.tea.id);
    let file = download(&boss).await;
    let (_, rows) = sheet_rows(&file.data);

    // Тот же файл без правок ничего не меняет.
    let mut catalog = server().state.hub.join(vec![format!("company.{}", w.company.id)]);
    let page = upload(&boss, "Товары.xlsx", &file.data).await;
    assert_eq!((page.status, page.location.as_deref()), (302, Some("/products/")), "{}", page.text);
    assert!(boss.get("/products/").await.contains("Создано: 0, изменено: 0, без изменений: 2."));
    assert!(tokio::time::timeout(Duration::from_millis(300), catalog.events.recv()).await.is_err(), "событие без изменений");
    assert_eq!(product(w.tea.id).updated_at, before_tea.updated_at);

    // Цена чая и название сахара поменялись, остальное как было.
    let mut cells = to_cells(&rows);
    let row_of = |id: i64| rows.iter().position(|r| r[0] == Data::Float(id as f64)).unwrap();
    cells[row_of(w.tea.id)][5] = n(16500.0);
    cells[row_of(w.sugar.id)][1] = s("Сахар-песок");
    let page = upload(&boss, "Товары.xlsx", &xlsx(&cells)).await;
    assert_eq!(page.status, 302, "{}", page.text);
    assert!(boss.get("/products/").await.contains("Создано: 0, изменено: 2, без изменений: 0."));
    let event = tokio::time::timeout(Duration::from_secs(3), catalog.events.recv()).await.unwrap();
    assert_eq!(event.as_deref(), Some("catalog"));
    assert!(tokio::time::timeout(Duration::from_millis(300), catalog.events.recv()).await.is_err(), "событие одно на загрузку");
    let tea = product(w.tea.id);
    assert_eq!(tea.sale_price, d("16500.00"));
    assert_eq!((tea.name.as_str(), tea.unit.as_str(), tea.cost_price), ("Чай", "pcs", before_tea.cost_price));
    assert_eq!(codes(w.tea.id), ["4780000000017"]);
    let sugar = product(w.sugar.id);
    assert_eq!((sugar.name.as_str(), sugar.unit.as_str(), sugar.sale_price), ("Сахар-песок", "kg", d("12000.00")));
    assert_eq!(qty(&w.wh1, &w.tea), d("0"));
}

#[tokio::test]
async fn import_creates_products_with_categories_and_barcodes() {
    let w = make_world();
    let boss = Browser::force_login(&w.boss);
    let conn = &mut conn();
    // Категория «Напитки» уже есть у чая: новая строка с ней не заводит вторую. Событие
    // от сохранения карточки приходит раньше событий загрузки.
    let mut catalog = server().state.hub.join(vec![format!("company.{}", w.company.id)]);
    boss.post(
        &format!("/products/{}/", w.tea.id),
        &[
            ("name", "Чай"),
            ("unit", "pcs"),
            ("sale_price", "15000"),
            ("cost_price", "0"),
            ("min_stock", "0"),
            ("vat_percent", "0"),
            ("is_active", "on"),
            ("category_name", "Напитки"),
            ("barcode_list", "4780000000017"),
        ],
    )
    .await;
    tokio::time::timeout(Duration::from_secs(3), catalog.events.recv()).await.unwrap();
    let rows = vec![
        texts(&["Название", "Категория", "Штрихкоды", "Цена продажи", "Единица", "НДС", "Маркированный", "Продаётся"]),
        vec![s("Кофе"), s("Напитки"), s("111, 222;333"), s("45 000"), s("кг"), s("12%"), s("да"), X::E],
        vec![s("Печенье"), s("Сладости"), n(4780000000024.0), s("12,5"), s("упак"), s("Без НДС"), s("нет"), s("нет")],
        vec![s("Вода"), X::E, X::E, n(3000.0), X::E, X::E, X::E, X::E],
    ];
    let page = upload(&boss, "новые.xlsx", &xlsx(&rows)).await;
    assert_eq!(page.status, 302, "{}", page.text);
    assert!(boss.get("/products/").await.contains("Создано: 3, изменено: 0, без изменений: 0."));
    let event = tokio::time::timeout(Duration::from_secs(3), catalog.events.recv()).await.unwrap();
    assert_eq!(event.as_deref(), Some("catalog"));
    assert!(tokio::time::timeout(Duration::from_millis(300), catalog.events.recv()).await.is_err());

    let coffee = by_name(w.company.id, "Кофе").unwrap();
    assert_eq!((coffee.unit.as_str(), coffee.sale_price, coffee.vat_percent), ("kg", d("45000.00"), 12));
    assert!(coffee.is_marked && coffee.is_active);
    assert_eq!(codes(coffee.id), ["111", "222", "333"]);
    assert_eq!(category_name(&coffee).as_deref(), Some("Напитки"));
    assert_eq!(coffee.category_id, product(w.tea.id).category_id);
    let cookies = by_name(w.company.id, "Печенье").unwrap();
    assert_eq!((cookies.unit.as_str(), cookies.sale_price, cookies.vat_percent), ("pack", d("12.50"), 0));
    assert!(!cookies.is_marked && !cookies.is_active);
    // Штрихкод, сохранённый в Excel числом, остаётся штрихкодом.
    assert_eq!(codes(cookies.id), ["4780000000024"]);
    assert_eq!(category_name(&cookies).as_deref(), Some("Сладости"));
    // Пустые ячейки нового товара — значения формы по умолчанию.
    let water = by_name(w.company.id, "Вода").unwrap();
    assert_eq!((water.unit.as_str(), water.cost_price, water.min_stock), ("pcs", d("0.00"), d("0.000")));
    assert_eq!((water.sku.as_str(), water.mxik.as_str(), water.vat_percent, water.category_id), ("", "", 0, None));
    assert!(water.is_active && !water.is_marked);
    // Остатки загрузка не трогает.
    let stock: i64 = stock_stock::table
        .filter(stock_stock::product_id.eq_any([coffee.id, cookies.id, water.id]))
        .count()
        .get_result(conn)
        .unwrap();
    assert_eq!(stock, 0);
    let categories: i64 =
        catalog_category::table.filter(catalog_category::company_id.eq(w.company.id)).count().get_result(conn).unwrap();
    assert_eq!(categories, 2);
}

#[tokio::test]
async fn own_sheets_with_other_order_and_missing_columns() {
    let w = make_world();
    let boss = Browser::force_login(&w.boss);
    set_product(w.sugar.id, "S-1", "", true);
    // Название таблицы над заголовком, столбцы в своём порядке, заголовки другим регистром,
    // «Наименование» вместо «Названия». Строки находятся по штрихкоду и артикулу.
    let rows = vec![
        texts(&["Прайс-лист на декабрь"]),
        vec![],
        texts(&["  штрихкоды ", "НАИМЕНОВАНИЕ", "артикул", "Цена"]),
        vec![s("4780000000017"), s("Чай чёрный"), X::E, X::E],
        vec![X::E, s("Сахар белый"), s("S-1"), n(13000.0)],
    ];
    let page = upload(&boss, "прайс.xlsx", &xlsx(&rows)).await;
    assert_eq!(page.status, 302, "{}", page.text);
    assert!(boss.get("/products/").await.contains("Создано: 0, изменено: 2, без изменений: 0."));
    let tea = product(w.tea.id);
    assert_eq!((tea.name.as_str(), tea.sale_price), ("Чай чёрный", d("15000.00")));
    assert_eq!(codes(w.tea.id), ["4780000000017"]);
    let sugar = product(w.sugar.id);
    assert_eq!((sugar.name.as_str(), sugar.sale_price, sugar.sku.as_str()), ("Сахар белый", d("13000.00"), "S-1"));

    // CSV из русского Excel: точка с запятой, Windows-1251, цена с пробелом и запятой.
    let text = "Цена продажи;Название;Единица\r\n1 200,50;\"Мёд \"\"Горный\"\"; 1 кг\";кг\r\n";
    let (bytes, _, _) = encoding_rs::WINDOWS_1251.encode(text);
    let page = upload(&boss, "мёд.csv", &bytes).await;
    assert_eq!(page.status, 302, "{}", page.text);
    let honey = by_name(w.company.id, "Мёд \"Горный\"; 1 кг").unwrap();
    assert_eq!((honey.sale_price, honey.unit.as_str(), honey.is_active), (d("1200.50"), "kg", true));
}

#[tokio::test]
async fn every_error_leaves_the_catalog_unchanged() {
    let w = make_world();
    let boss = Browser::force_login(&w.boss);
    set_product(w.sugar.id, "S-1", "", true);
    let header = texts(&["Код", "Название", "Артикул", "Единица", "Цена продажи", "Штрихкоды", "ИКПУ", "НДС", "Маркированный"]);
    let good = texts(&["", "Хороший товар", "", "шт", "100", "555", "", "", ""]);
    let tea = format!("{}", w.tea.id);
    let sugar = format!("{}", w.sugar.id);
    let cases: Vec<(Vec<Vec<X>>, &str, &str)> = vec![
        (vec![texts(&["", "", "", "", "100", "", "", "", ""])], "Название", "Обязательное поле."),
        (vec![texts(&["", "Товар", "", "", "abc", "", "", "", ""])], "Цена продажи", "Введите число."),
        (
            vec![texts(&["", "Товар", "", "", "-5", "", "", "", ""])],
            "Цена продажи",
            "Убедитесь, что это значение больше либо равно 0.",
        ),
        (vec![texts(&["", "Товар", "", "", "1.234", "", "", "", ""])], "Цена продажи", "не более 2 цифр после запятой"),
        (
            vec![texts(&["", "Товар", "", "штук", "", "", "", "", ""])],
            "Единица",
            "Нет единицы «штук». Можно: шт, кг, л, м, м², упак, компл.",
        ),
        (vec![texts(&["", "Товар", "", "", "", "", "", "5%", ""])], "НДС", "Нужно «Без НДС» или «12%», а не «5%»."),
        (vec![texts(&["", "Товар", "", "", "", "", "", "", "может"])], "Маркированный", "Нужно «да» или «нет», а не «может»."),
        (vec![texts(&["", "Товар", "", "", "", "", "123", "", ""])], "ИКПУ", "ИКПУ состоит из 17 цифр."),
        (vec![texts(&["abc", "Товар", "", "", "", "", "", "", ""])], "Код", "Нужен номер товара из выгрузки"),
        (vec![texts(&["", &"Д".repeat(251), "", "", "", "", "", "", ""])], "Название", "не более 250 символов (сейчас 251)"),
        // Штрихкод другого товара компании.
        (
            vec![texts(&[&sugar, "Сахар", "", "", "", "4780000000017", "", "", ""])],
            "Штрихкоды",
            "Штрихкод 4780000000017 уже у товара «Чай».",
        ),
        // Артикул другого товара компании.
        (vec![texts(&[&tea, "Чай", "S-1", "", "", "", "", "", ""])], "Артикул", "Такой артикул уже есть."),
        // Повторы внутри файла: штрихкод, артикул, один и тот же товар.
        (
            vec![
                texts(&["", "Первый", "", "", "", "777", "", "", ""]),
                texts(&["", "Второй", "", "", "", "888, 777", "", "", ""]),
            ],
            "Штрихкоды",
            "Штрихкод 777 уже есть в строке 3.",
        ),
        (
            vec![texts(&["", "Первый", "A-1", "", "", "", "", "", ""]), texts(&["", "Второй", "A-1", "", "", "", "", "", ""])],
            "Артикул",
            "Артикул «A-1» уже есть в строке 3.",
        ),
        (
            vec![texts(&[&tea, "Чай", "", "", "1", "", "", "", ""]), texts(&[&tea, "Чай 2", "", "", "2", "", "", "", ""])],
            "",
            "Этот товар уже есть в строке 3.",
        ),
    ];
    let before = snapshot(w.company.id);
    for (bad, column, text) in cases {
        let mut rows = vec![header.clone(), good.clone()];
        let last = rows.len() + bad.len();
        rows.extend(bad);
        let page = upload(&boss, "ошибки.xlsx", &xlsx(&rows)).await;
        assert_eq!(page.status, 200, "{text}: {}", page.text);
        assert!(page.contains("Ничего не сохранено."), "{text}");
        let expected = format!("<tr><td class=\"nowrap\">Строка {last}</td><td>{column}</td><td>");
        assert!(page.contains(&expected) && page.contains(text), "нет «{expected}… {text}»: {}", page.text);
        assert!(!page.contains("Строка 2<"), "в хорошей строке нет ошибок: {}", page.text);
        assert_eq!(snapshot(w.company.id), before, "{text}");
    }

    // Несколько ошибок сразу: все строки в списке, номера как в Excel.
    let rows = vec![
        texts(&["Список"]),
        header.clone(),
        texts(&["", "", "", "", "1", "", "", "", ""]),
        good.clone(),
        texts(&["", "Товар", "", "кило", "x", "", "", "", ""]),
    ];
    let page = upload(&boss, "ошибки.xlsx", &xlsx(&rows)).await;
    assert!(page.contains("<td class=\"nowrap\">Строка 3</td><td>Название</td><td>Обязательное поле.</td>"), "{}", page.text);
    assert!(page.contains("<td class=\"nowrap\">Строка 5</td><td>Единица</td>"));
    assert!(page.contains("<td class=\"nowrap\">Строка 5</td><td>Цена продажи</td><td>Введите число.</td>"));
    assert!(page.contains("Ошибки в файле «ошибки.xlsx»"));
    assert_eq!(snapshot(w.company.id), before);
}

#[tokio::test]
async fn wrong_files_are_refused_with_a_reason() {
    let w = make_world();
    let boss = Browser::force_login(&w.boss);
    let before = snapshot(w.company.id);
    let check = |page: Page, text: &str| {
        assert_eq!(page.status, 200, "{text}");
        assert!(
            page.contains(&format!("<p class=\"note error\" role=\"alert\" style=\"margin:0\">{text}")),
            "{text}: {}",
            page.text
        );
    };
    check(upload(&boss, "отчёт.pdf", b"%PDF-1.7 ...").await, "Нужен файл Excel (.xlsx) или CSV.");
    let ole = [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1, 0, 0];
    check(upload(&boss, "старый.xls", &ole).await, "Файлы .xls (Excel 97–2003) и файлы с паролем не читаются.");
    check(upload(&boss, "битый.xlsx", b"not a zip").await, "Файл не открылся как таблица Excel.");
    check(upload(&boss, "архив.xlsx", b"PK\x03\x04 broken").await, "Файл не открылся как таблица Excel.");
    check(upload(&boss, "пусто.xlsx", &[]).await, "Выберите файл.");
    check(
        upload(&boss, "без заголовка.xlsx", &xlsx(&[texts(&["Продукт"]), texts(&["Чай"])])).await,
        "Не нашлась строка заголовков",
    );
    check(
        upload(&boss, "только заголовок.xlsx", &xlsx(&[texts(&["Название", "Цена"])])).await,
        "В файле нет ни одной строки с товаром.",
    );
    check(
        upload(&boss, "дважды.xlsx", &xlsx(&[texts(&["Название", "Цена", "Цена продажи"]), texts(&["Чай", "1", "2"])])).await,
        "Столбец «Цена продажи» в заголовке встречается дважды.",
    );
    let mut many = String::from("Название\n");
    for i in 0..5001 {
        many.push_str(&format!("Товар {i}\n"));
    }
    check(upload(&boss, "много.csv", many.as_bytes()).await, "В файле больше 5000 строк с товарами.");
    check(upload(&boss, "большой.csv", &vec![b'a'; 5 * 1024 * 1024 + 1]).await, "Файл больше 5 МБ.");
    // Форма без файла (обычная, не multipart) — та же подсказка.
    check(boss.post("/products/import/", &[]).await, "Выберите файл.");
    assert_eq!(snapshot(w.company.id), before);

    // 5000 строк — предел, но ещё можно.
    let mut most = String::from("Название;Цена продажи\n");
    for i in 0..5000 {
        most.push_str(&format!("Товар {i};{i}\n"));
    }
    let page = upload(&boss, "предел.csv", most.as_bytes()).await;
    assert_eq!(page.status, 302, "{}", page.text);
    assert!(boss.get("/products/").await.contains("Создано: 5000, изменено: 0, без изменений: 0."));
}

#[tokio::test]
async fn only_company_and_warehouse_with_csrf() {
    let w = make_world();
    let before = snapshot(w.company.id);
    let file = xlsx(&[texts(&["Название"]), texts(&["Чужая рука"])]);
    let shop = Browser::force_login(&w.shop1_user);
    assert_eq!(shop.get("/products/excel/").await.status, 403);
    assert_eq!(shop.get("/products/import/").await.status, 403);
    assert_eq!(upload(&shop, "товары.xlsx", &file).await.status, 403);
    assert_eq!(snapshot(w.company.id), before);
    // Без входа — на страницу входа.
    let guest = Browser::new();
    assert_eq!(guest.get("/products/excel/").await.location.as_deref(), Some("/login/?next=/products/excel/"));
    // Без токена CSRF или с чужим — 403, ничего не записано.
    let boss = Browser::force_login(&w.boss);
    let page = upload_with(&boss, None, "товары.xlsx", &file).await;
    assert_eq!(page.status, 403);
    assert!(page.contains("Проверка CSRF не пройдена"), "{}", page.text);
    assert_eq!(upload_with(&boss, Some(&"x".repeat(32)), "товары.xlsx", &file).await.status, 403);
    assert_eq!(snapshot(w.company.id), before);
    // Склад загружает.
    let wh = Browser::force_login(&w.wh1_user);
    assert_eq!(wh.get("/products/import/").await.status, 200);
    let page = upload(&wh, "товары.xlsx", &file).await;
    assert_eq!(page.status, 302, "{}", page.text);
    assert!(by_name(w.company.id, "Чужая рука").is_some());
}

#[tokio::test]
async fn another_companys_code_is_not_matched() {
    let w = make_world();
    let other = make_world();
    let foreign_before = product(other.tea.id);
    let boss = Browser::force_login(&w.boss);
    let rows = vec![
        vec![s("Код"), s("Название"), s("Цена продажи")],
        vec![n(other.tea.id as f64), s("Мой чай"), n(1.0)],
        // Неизвестный номер тоже не мешает: строка становится новым товаром.
        vec![n(i32::MAX as f64), s("Ещё товар"), n(2.0)],
    ];
    let page = upload(&boss, "чужие коды.xlsx", &xlsx(&rows)).await;
    assert_eq!(page.status, 302, "{}", page.text);
    assert!(boss.get("/products/").await.contains("Создано: 2, изменено: 0, без изменений: 0."));
    let mine = by_name(w.company.id, "Мой чай").unwrap();
    assert_ne!(mine.id, other.tea.id);
    assert_eq!(mine.sale_price, d("1.00"));
    let foreign = product(other.tea.id);
    assert_eq!(
        (foreign.name, foreign.sale_price, foreign.updated_at),
        (foreign_before.name, foreign_before.sale_price, foreign_before.updated_at)
    );
    assert!(by_name(other.company.id, "Мой чай").is_none());
}
