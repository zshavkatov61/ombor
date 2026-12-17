//! Товары в Excel: выгрузка каталога и загрузка из файла (кнопки на странице «Товары»).
//!
//! Выгрузка — один лист «Товары», строка на товар; «Код» связывает строку с товаром при
//! обратной загрузке. Загрузка читает первый лист .xlsx или CSV, находит столбцы по
//! заголовкам и проверяет каждую строку той же формой, что и карточка товара. Ошибка хоть
//! в одной строке — не сохраняется ничего; иначе всё пишется одной транзакцией. Остатки
//! здесь не меняются (только документами), товары не удаляются.
//!
//! Сервер живёт в 256 МиБ, поэтому память ограничена везде: выгрузка пишет строки во
//! временный файл, ячейки .xlsx читаются потоком, архив проверяется до разбора, а одна
//! выгрузка или загрузка идёт за раз на весь сервер.
//!
//! Язык: выгрузка пишет заголовки, «да/нет», НДС и единицы на языке кабинета. Загрузка узнаёт
//! русские заголовки и значения всегда, а также их переводы на любой из языков кабинета:
//! файл, выгруженный по-узбекски, загружается и у того, кто работает по-русски.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::io::{Cursor, Read};

use axum::body::Bytes;
use axum::extract::multipart::{Field, MultipartError};
use axum::extract::{FromRequest, Multipart, Request};
use axum::http::{HeaderValue, Method, StatusCode, header};
use axum::response::Response;
use calamine::{DataRef, Reader, Xlsx};
use chrono::NaiveDate;
use diesel::prelude::*;
use minijinja::Value;
use minijinja::value::Serde;
use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;
use rust_xlsxwriter::{Format, Workbook, Worksheet, XlsxError};
use serde::Serialize;
use tokio::sync::Semaphore;

use super::common::{self, Params, found, render, say, server_error};
use super::forms::{Data, Form};
use super::goods::{self, Accepted, ProductData};
use crate::db;
use crate::domain::py;
use crate::domain::reports;
use crate::error::{AppError, AppResult};
use crate::events;
use crate::i18n::{self, Locale};
use crate::models::{Product, role, unit};
use crate::schema::{catalog_barcode, catalog_category, catalog_product};
use crate::web::{self, Web};

/// Те же роли, что у страницы «Товары» и карточки товара.
const ROLES: &[&str] = &[role::COMPANY, role::WAREHOUSE];

/// Предел файла: 5000 строк каталога в .xlsx весят около мегабайта.
const MAX_FILE: usize = 5 * 1024 * 1024;
const MAX_ROWS: usize = 5000;
/// Распакованный .xlsx целиком. Архив в 5 МБ может развернуться в гигабайты («zip-бомба»).
const MAX_UNPACKED: u64 = 40 << 20;
/// Таблицу строк и стили calamine держит в памяти целиком, и там они в разы больше своего XML.
const MAX_STRINGS_XML: u64 = 8 << 20;
const MAX_STYLES_XML: u64 = 1 << 20;
/// Текст ячеек, который лежит в памяти до конца проверки.
const MAX_TEXT: usize = 16 << 20;
/// Ячейка длиннее (в байтах) не нужна ни одному полю товара: название — до 250 знаков.
const MAX_CELL: usize = 4000;
/// Заголовок ищется в первых строках: над ним бывает название таблицы.
const HEADER_ROWS: usize = 10;
/// Столбцов до заголовка смотрим не больше: больше в строке заголовков не бывает.
const HEADER_WIDTH: u32 = 256;
/// Ошибок на странице не больше: дальше только их число.
const SHOWN_ERRORS: usize = 200;
/// Товаров за один запрос при выгрузке.
const BATCH: i64 = 500;

/// Одна выгрузка или загрузка за раз на весь сервер: каждая держит в памяти мегабайты.
pub(super) static SLOT: Semaphore = Semaphore::const_new(1);

const NO_FILE: &str = "Выберите файл.";
const BROKEN: &str = "Файл не дошёл целиком. Попробуйте ещё раз.";
const TOO_BIG: &str = "Файл больше 5 МБ. Разделите таблицу на несколько файлов.";
const WRONG_TYPE: &str = "Нужен файл Excel (.xlsx) или CSV.";
const OLD_FORMAT: &str = "Файлы .xls (Excel 97–2003) и файлы с паролем не читаются. Откройте файл в Excel и сохраните \
                          как «Книга Excel (.xlsx)» без пароля.";
const NOT_XLSX: &str = "Файл не открылся как таблица Excel. Сохраните его в Excel как «Книга Excel (.xlsx)».";
const TOO_MUCH: &str = "В файле слишком много данных. Оставьте в книге только лист с товарами.";
const NO_HEADER: &str = "Не нашлась строка заголовков со столбцом «Название». Первая строка таблицы — названия \
                         столбцов, как в выгрузке.";
const NO_ROWS: &str = "В файле нет ни одной строки с товаром.";
const RACE: &str = "Пока шла загрузка, кто-то изменил те же товары. Загрузите файл ещё раз.";

// --- Столбцы ---------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Col {
    Code,
    Name,
    Category,
    Sku,
    Unit,
    SalePrice,
    CostPrice,
    MinStock,
    Barcodes,
    Mxik,
    Package,
    Vat,
    Marked,
    Active,
}

const COLS: usize = 14;

/// Столбцы выгрузки по порядку (порядок как у Col): заголовок и ширина.
const COLUMNS: [(Col, &str, f64); COLS] = [
    (Col::Code, "Код", 9.0),
    (Col::Name, "Название", 42.0),
    (Col::Category, "Категория", 22.0),
    (Col::Sku, "Артикул", 14.0),
    (Col::Unit, "Единица", 10.0),
    (Col::SalePrice, "Цена продажи", 15.0),
    (Col::CostPrice, "Закупочная цена", 17.0),
    (Col::MinStock, "Минимальный остаток", 21.0),
    (Col::Barcodes, "Штрихкоды", 32.0),
    (Col::Mxik, "ИКПУ", 21.0),
    (Col::Package, "Код упаковки", 15.0),
    (Col::Vat, "НДС", 10.0),
    (Col::Marked, "Маркированный", 16.0),
    (Col::Active, "Продаётся", 12.0),
];

/// Другие привычные заголовки своих таблиц (1С, прайс-листы).
const ALIASES: &[(Col, &str)] = &[
    (Col::Name, "наименование"),
    (Col::Name, "товар"),
    (Col::Unit, "ед."),
    (Col::Unit, "ед"),
    (Col::Unit, "ед. изм."),
    (Col::Unit, "единица измерения"),
    (Col::SalePrice, "цена"),
    (Col::CostPrice, "цена закупки"),
    (Col::CostPrice, "закупка"),
    (Col::Barcodes, "штрихкод"),
    (Col::Mxik, "икпу (mxik)"),
    (Col::Mxik, "mxik"),
    (Col::Marked, "маркированный товар"),
];

/// Поля формы товара и их столбцы: ошибка формы показывается с названием столбца.
const FIELDS: &[(&str, Col)] = &[
    ("name", Col::Name),
    ("sku", Col::Sku),
    ("unit", Col::Unit),
    ("sale_price", Col::SalePrice),
    ("cost_price", Col::CostPrice),
    ("min_stock", Col::MinStock),
    ("mxik", Col::Mxik),
    ("package_code", Col::Package),
    ("vat_percent", Col::Vat),
    ("is_marked", Col::Marked),
    ("is_active", Col::Active),
    ("category_name", Col::Category),
    ("barcode_list", Col::Barcodes),
];

fn title(col: Col) -> &'static str {
    COLUMNS[col as usize].1
}

/// Заголовок для сравнения: без регистра, «ё» как «е», пробелы схлопнуты, узбекские
/// апострофы (ʻ ʼ ‘ ’ `) одним знаком: их в таблицах пишут как придётся.
fn header_key(text: &str) -> String {
    let text: String = text
        .to_lowercase()
        .replace('ё', "е")
        .chars()
        .map(|c| if matches!(c, 'ʻ' | 'ʼ' | '‘' | '’' | '`') { '\'' } else { c })
        .collect();
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Значение узнаётся по-русски и в переводе на любой язык кабинета.
fn is_word(key: &str, russian: &str) -> bool {
    Locale::ALL.iter().any(|locale| header_key(i18n::t(*locale, russian)) == key)
}

fn column_for(key: &str) -> Option<Col> {
    COLUMNS
        .iter()
        .find(|(_, name, _)| is_word(key, name))
        .map(|c| c.0)
        .or_else(|| ALIASES.iter().find(|(_, alias)| *alias == key).map(|a| a.0))
}

// --- Выгрузка --------------------------------------------------------------------

/// «Скачать в Excel»: все товары компании, и продающиеся, и снятые, по названию.
pub async fn export(mut web: Web, body: Bytes) -> Response {
    let cab = match common::enter(&mut web, &body, "products_excel", ROLES).await {
        Ok(cab) => cab,
        Err(response) => return response,
    };
    let (company_id, company) = (cab.company.id, cab.company.name.clone());
    let locale = i18n::current();
    let _slot = SLOT.acquire().await;
    match web.state.db.run(move |conn| workbook(conn, company_id, locale)).await {
        Ok(bytes) => {
            let mut response = web.finish(bytes);
            let headers = response.headers_mut();
            headers.insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"),
            );
            if let Ok(value) = HeaderValue::from_str(&disposition(&company, reports::today(), locale)) {
                headers.insert(header::CONTENT_DISPOSITION, value);
            }
            response
        }
        Err(e) => server_error(&web, e),
    }
}

/// «Товары <компания> <дата>.xlsx» на языке кабинета. Имя с кириллицей — в filename*
/// (RFC 5987), а в filename — латиница для старых программ.
fn disposition(company: &str, day: NaiveDate, locale: Locale) -> String {
    const ATTR: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC
        .remove(b'!')
        .remove(b'#')
        .remove(b'$')
        .remove(b'&')
        .remove(b'+')
        .remove(b'-')
        .remove(b'.')
        .remove(b'^')
        .remove(b'_')
        .remove(b'`')
        .remove(b'|')
        .remove(b'~');
    // Знаки, запрещённые в именах файлов Windows, заменяются пробелом.
    let clean: String = company.chars().map(|c| if c.is_control() || "\\/:*?\"<>|".contains(c) { ' ' } else { c }).collect();
    let clean: String = clean.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(80).collect();
    let name = if clean.is_empty() {
        i18n::tf(locale, "Товары {day}.xlsx", &[("day", &day)])
    } else {
        i18n::tf(locale, "Товары {clean} {day}.xlsx", &[("clean", &clean), ("day", &day)])
    };
    format!(
        "attachment; filename=\"products-{day}.xlsx\"; filename*=UTF-8''{}",
        percent_encoding::utf8_percent_encode(&name, ATTR)
    )
}

fn xlsx_error(e: XlsxError) -> AppError {
    AppError::Internal(anyhow::anyhow!("выгрузка в Excel: {e}"))
}

struct Formats {
    bold: Format,
    text: Format,
    money: Format,
}

/// Книга с листом «Товары». Товары читаются пачками, строки сразу уходят во временный файл.
fn workbook(conn: &mut PgConnection, company_id: i64, locale: Locale) -> AppResult<Vec<u8>> {
    let formats = Formats {
        bold: Format::new().set_bold(),
        // Текстовый формат: Excel не превращает штрихкод в 4,78E+12 и при правке ячейки.
        text: Format::new().set_num_format("@"),
        money: Format::new().set_num_format("#,##0.00"),
    };
    let mut book = Workbook::new();
    let sheet = book.add_worksheet_with_constant_memory().map_err(xlsx_error)?;
    sheet.set_name(i18n::t(locale, "Товары")).map_err(xlsx_error)?;
    for (index, (col, name, width)) in COLUMNS.iter().enumerate() {
        let index = index as u16;
        sheet.set_column_width(index, *width).map_err(xlsx_error)?;
        if matches!(col, Col::Name | Col::Category | Col::Sku | Col::Barcodes | Col::Mxik | Col::Package) {
            sheet.set_column_format(index, &formats.text).map_err(xlsx_error)?;
        }
        sheet.write_string_with_format(0, index, i18n::t(locale, name), &formats.bold).map_err(xlsx_error)?;
    }
    sheet.set_freeze_panes(1, 0).map_err(xlsx_error)?;
    let categories: HashMap<i64, String> = catalog_category::table
        .filter(catalog_category::company_id.eq(company_id))
        .select((catalog_category::id, catalog_category::name))
        .load(conn)?
        .into_iter()
        .collect();
    let mut row = 1u32;
    let mut after: Option<(String, i64)> = None;
    loop {
        // Следующая пачка после последнего товара прошлой (по названию и id, как сортировка).
        let mut query = common::company_products(company_id);
        if let Some((name, id)) = after.take() {
            query = query.filter(
                catalog_product::name.gt(name.clone()).or(catalog_product::name.eq(name).and(catalog_product::id.gt(id))),
            );
        }
        let batch: Vec<Product> = query
            .order((catalog_product::name.asc(), catalog_product::id.asc()))
            .limit(BATCH)
            .select(Product::as_select())
            .load(conn)?;
        let ids: Vec<i64> = batch.iter().map(|p| p.id).collect();
        let mut codes: HashMap<i64, Vec<String>> = HashMap::new();
        let barcodes: Vec<(i64, String)> = catalog_barcode::table
            .filter(catalog_barcode::product_id.eq_any(&ids))
            .order(catalog_barcode::id.asc())
            .select((catalog_barcode::product_id, catalog_barcode::code))
            .load(conn)?;
        for (product_id, code) in barcodes {
            codes.entry(product_id).or_default().push(code);
        }
        for product in &batch {
            let category = product.category_id.and_then(|id| categories.get(&id)).map(String::as_str).unwrap_or_default();
            let list = codes.get(&product.id).map(Vec::as_slice).unwrap_or_default();
            write_product_row(sheet, row, product, category, list, &formats, locale).map_err(xlsx_error)?;
            row += 1;
        }
        match batch.last() {
            Some(last) if batch.len() as i64 == BATCH => after = Some((last.name.clone(), last.id)),
            _ => break,
        }
    }
    book.save_to_buffer().map_err(xlsx_error)
}

fn yes_no(value: bool) -> &'static str {
    if value { "да" } else { "нет" }
}

/// Подписи НДС как в форме товара.
fn vat_label(percent: i16) -> String {
    if percent == 0 { "Без НДС".into() } else { format!("{percent}%") }
}

fn number(value: Decimal) -> f64 {
    value.to_f64().unwrap_or_default()
}

fn write_product_row(
    sheet: &mut Worksheet,
    row: u32,
    p: &Product,
    category: &str,
    codes: &[String],
    f: &Formats,
    locale: Locale,
) -> Result<(), XlsxError> {
    let at = |col: Col| col as u16;
    sheet.write_number(row, at(Col::Code), p.id as f64)?;
    for (col, value) in [
        (Col::Name, p.name.as_str()),
        (Col::Category, category),
        (Col::Sku, p.sku.as_str()),
        (Col::Barcodes, codes.join(", ").as_str()),
        (Col::Mxik, p.mxik.as_str()),
        (Col::Package, p.package_code.as_str()),
    ] {
        if !value.is_empty() {
            sheet.write_string_with_format(row, at(col), value, &f.text)?;
        }
    }
    sheet.write_string(row, at(Col::Unit), i18n::t(locale, p.unit_label()))?;
    sheet.write_number_with_format(row, at(Col::SalePrice), number(p.sale_price), &f.money)?;
    sheet.write_number_with_format(row, at(Col::CostPrice), number(p.cost_price), &f.money)?;
    sheet.write_number(row, at(Col::MinStock), number(p.min_stock))?;
    sheet.write_string(row, at(Col::Vat), i18n::translate(locale, &vat_label(p.vat_percent)))?;
    sheet.write_string(row, at(Col::Marked), i18n::t(locale, yes_no(p.is_marked)))?;
    sheet.write_string(row, at(Col::Active), i18n::t(locale, yes_no(p.is_active)))?;
    Ok(())
}

// --- Чтение файла ------------------------------------------------------------------

/// Значение ячейки.
#[derive(Clone, Debug, PartialEq)]
enum Cell {
    Empty,
    Text(String),
    Number(f64),
    Bool(bool),
    /// Ячейка, которую не прочитать: ошибка Excel (#Н/Д) или слишком длинный текст.
    Bad(String),
}

impl Cell {
    fn text(text: &str) -> Cell {
        if text.len() > MAX_CELL {
            Cell::Bad(format!("Слишком длинный текст: больше {MAX_CELL} байт."))
        } else {
            Cell::Text(text.to_string())
        }
    }

    fn is_blank(&self) -> bool {
        match self {
            Cell::Empty => true,
            Cell::Text(text) => py::strip(text).is_empty(),
            _ => false,
        }
    }

    fn from_xlsx(value: &DataRef<'_>) -> Cell {
        match value {
            DataRef::Empty => Cell::Empty,
            DataRef::Int(value) => Cell::Number(*value as f64),
            DataRef::Float(value) => Cell::Number(*value),
            DataRef::Bool(value) => Cell::Bool(*value),
            DataRef::String(text) | DataRef::DateTimeIso(text) | DataRef::DurationIso(text) => Cell::text(text),
            DataRef::SharedString(text) => Cell::text(text),
            DataRef::DateTime(value) => Cell::Number(value.as_f64()),
            DataRef::Error(e) => Cell::Bad(format!("В ячейке ошибка Excel {e}.")),
        }
    }
}

/// Строка файла: номер, как его показывает Excel, и ячейки по столбцам (индекс — Col).
struct Row {
    number: u32,
    cells: Vec<Cell>,
}

/// Прочитанная таблица: какие столбцы есть и строки.
struct Sheet {
    present: Vec<bool>,
    rows: Vec<Row>,
}

/// Заголовок (header_key) → столбец раскладки.
type FindColumn = Box<dyn Fn(&str) -> Option<usize> + Send>;

/// Какие столбцы читает загрузка: товары каталога или строки документа. Столбец — номер
/// в строке Row (у товаров — Col as usize).
struct Layout {
    width: usize,
    /// Заголовок (header_key) → столбец.
    find: FindColumn,
    /// Заголовок столбца для сообщения об ошибке.
    title: Box<dyn Fn(usize) -> String + Send>,
    /// Нашлась ли строка заголовков: по найденным в ней столбцам.
    complete: fn(&[usize]) -> bool,
    no_header: &'static str,
    no_rows: &'static str,
    max_rows: usize,
    too_many: fn() -> String,
}

/// Каталог товаров: обязателен столбец «Название».
fn products_layout() -> Layout {
    Layout {
        width: COLS,
        find: Box::new(|key| column_for(key).map(|col| col as usize)),
        title: Box::new(|index| COLUMNS[index].1.to_string()),
        complete: |columns| columns.contains(&(Col::Name as usize)),
        no_header: NO_HEADER,
        no_rows: NO_ROWS,
        max_rows: MAX_ROWS,
        too_many: || format!("В файле больше {MAX_ROWS} строк с товарами. Разделите его на несколько файлов."),
    }
}

/// Собирает строки листа: ищет заголовок, оставляет нужные столбцы, следит за пределами.
struct Collector {
    layout: Layout,
    /// Номер столбца файла → столбец раскладки; None, пока заголовок не найден.
    header: Option<HashMap<u32, usize>>,
    seen: usize,
    text: usize,
    sheet: Sheet,
}

impl Collector {
    fn new(layout: Layout) -> Collector {
        let sheet = Sheet { present: vec![false; layout.width], rows: Vec::new() };
        Collector { layout, header: None, seen: 0, text: 0, sheet }
    }

    /// Нужна ли ячейка этого столбца: до заголовка — первые столбцы, после — только знакомые.
    fn wants(&self, column: u32) -> bool {
        match &self.header {
            Some(map) => map.contains_key(&column),
            None => column < HEADER_WIDTH,
        }
    }

    /// Следующая строка листа. Err — файл целиком не годится.
    fn row(&mut self, number: u32, cells: Vec<(u32, Cell)>) -> Result<(), String> {
        if cells.iter().all(|(_, cell)| cell.is_blank()) {
            return Ok(());
        }
        let Some(map) = &self.header else {
            return self.find_header(cells);
        };
        if self.sheet.rows.len() >= self.layout.max_rows {
            return Err((self.layout.too_many)());
        }
        let mut row = Row { number, cells: vec![Cell::Empty; self.layout.width] };
        for (column, cell) in cells {
            if let Some(col) = map.get(&column) {
                if let Cell::Text(text) = &cell {
                    self.text += text.len();
                }
                row.cells[*col] = cell;
            }
        }
        if self.text > MAX_TEXT {
            return Err(TOO_MUCH.into());
        }
        self.sheet.rows.push(row);
        Ok(())
    }

    fn find_header(&mut self, cells: Vec<(u32, Cell)>) -> Result<(), String> {
        self.seen += 1;
        let columns: Vec<(u32, usize)> = cells
            .iter()
            .filter_map(|(column, cell)| match cell {
                Cell::Text(text) => (self.layout.find)(&header_key(text)).map(|col| (*column, col)),
                _ => None,
            })
            .collect();
        if !(self.layout.complete)(&columns.iter().map(|(_, col)| *col).collect::<Vec<_>>()) {
            return if self.seen >= HEADER_ROWS { Err(self.layout.no_header.into()) } else { Ok(()) };
        }
        let mut map = HashMap::new();
        for (column, col) in columns {
            if self.sheet.present[col] {
                return Err(format!("Столбец «{column}» в заголовке встречается дважды.", column = (self.layout.title)(col)));
            }
            self.sheet.present[col] = true;
            map.insert(column, col);
        }
        self.header = Some(map);
        Ok(())
    }

    fn finish(self) -> Result<Sheet, String> {
        if self.header.is_none() {
            return Err(self.layout.no_header.into());
        }
        if self.sheet.rows.is_empty() {
            return Err(self.layout.no_rows.into());
        }
        Ok(self.sheet)
    }
}

/// Вид файла по первым байтам и имени.
#[derive(Debug, PartialEq)]
enum Kind {
    Xlsx,
    Csv,
}

fn kind(name: &str, data: &[u8]) -> Result<Kind, &'static str> {
    // Составной файл OLE: старый .xls или .xlsx с паролем.
    const OLE: &[u8] = &[0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];
    let name = name.to_lowercase();
    if data.starts_with(b"PK\x03\x04") {
        Ok(Kind::Xlsx)
    } else if data.starts_with(OLE) || name.ends_with(".xls") {
        Err(OLD_FORMAT)
    } else if name.ends_with(".csv") || name.ends_with(".txt") {
        Ok(Kind::Csv)
    } else if name.ends_with(".xlsx") {
        Err(NOT_XLSX)
    } else {
        Err(WRONG_TYPE)
    }
}

/// Таблица из файла. Работа процессора: вызывается в spawn_blocking.
fn read_table(kind: Kind, data: &[u8], layout: Layout) -> Result<Sheet, String> {
    let mut out = Collector::new(layout);
    match kind {
        Kind::Xlsx => read_xlsx(data, &mut out)?,
        Kind::Csv => read_csv(data, &mut out)?,
    }
    out.finish()
}

/// Архив .xlsx до разбора: каждая часть распаковывается вхолостую со счётчиком, так что
/// calamine потом не развернёт в памяти больше, чем здесь насчитано.
fn check_zip(data: &[u8]) -> Result<(), String> {
    let mut archive = zip::ZipArchive::new(Cursor::new(data)).map_err(|_| NOT_XLSX)?;
    if archive.len() > 1000 {
        return Err(TOO_MUCH.into());
    }
    let mut total = 0u64;
    for index in 0..archive.len() {
        let mut part = archive.by_index(index).map_err(|_| NOT_XLSX)?;
        let name = part.name().map(|n| n.to_ascii_lowercase()).unwrap_or_default();
        let limit = if name.ends_with("sharedstrings.xml") {
            MAX_STRINGS_XML
        } else if name.ends_with("styles.xml") {
            MAX_STYLES_XML
        } else {
            MAX_UNPACKED
        };
        let allowed = limit.min(MAX_UNPACKED - total);
        let read = std::io::copy(&mut (&mut part).take(allowed + 1), &mut std::io::sink()).map_err(|_| NOT_XLSX)?;
        if read > allowed {
            return Err(TOO_MUCH.into());
        }
        total += read;
    }
    Ok(())
}

/// Первый лист .xlsx потоком ячеек: в памяти только текущая строка и нужные столбцы.
fn read_xlsx(data: &[u8], out: &mut Collector) -> Result<(), String> {
    check_zip(data)?;
    let mut book: Xlsx<_> = Xlsx::new(Cursor::new(data)).map_err(|_| NOT_XLSX)?;
    let first = book.sheet_names().into_iter().next().ok_or(NO_HEADER)?;
    let mut cells = book.worksheet_cells_reader(&first).map_err(|_| NOT_XLSX)?;
    let mut current: Option<u32> = None;
    let mut row: Vec<(u32, Cell)> = Vec::new();
    while let Some(cell) = cells.next_cell().map_err(|_| NOT_XLSX)? {
        let (at_row, at_column) = cell.get_position();
        if current != Some(at_row) {
            if let Some(number) = current {
                out.row(number + 1, std::mem::take(&mut row))?;
            }
            current = Some(at_row);
        }
        if out.wants(at_column) {
            row.push((at_column, Cell::from_xlsx(cell.get_value())));
        }
    }
    if let Some(number) = current {
        out.row(number + 1, row)?;
    }
    Ok(())
}

/// CSV из Excel: UTF-8 (с BOM или без), UTF-16 («Текст Юникод») или Windows-1251, как
/// сохраняет русский Excel; разделитель — точка с запятой, запятая или табуляция.
fn read_csv(data: &[u8], out: &mut Collector) -> Result<(), String> {
    let text: Cow<str> = if let Some(rest) = data.strip_prefix(b"\xEF\xBB\xBF") {
        String::from_utf8_lossy(rest)
    } else if data.starts_with(b"\xFF\xFE") {
        encoding_rs::UTF_16LE.decode_with_bom_removal(data).0
    } else {
        match std::str::from_utf8(data) {
            Ok(text) => Cow::Borrowed(text),
            Err(_) => encoding_rs::WINDOWS_1251.decode_without_bom_handling(data).0,
        }
    };
    // Разделитель — тот, что чаще в первых строках: над заголовком бывает строка без него.
    let count = |d: char| text.lines().take(HEADER_ROWS).map(|line| line.matches(d).count()).sum::<usize>();
    let delimiter = [';', ',', '\t'].into_iter().max_by_key(|d| (count(*d), *d == ';')).unwrap_or(';');
    let mut number = 1u32;
    let mut cells: Vec<(u32, Cell)> = Vec::new();
    let mut field = String::new();
    let mut column = 0u32;
    let mut quoted = false;
    let mut chars = text.chars().peekable();
    // Поле копится не длиннее MAX_CELL: длинное станет ошибкой строки, а не мегабайтами в памяти.
    fn push(field: &mut String, column: &mut u32, cells: &mut Vec<(u32, Cell)>, out: &Collector) {
        if out.wants(*column) {
            cells.push((*column, if field.len() > MAX_CELL { Cell::text(field) } else { Cell::Text(std::mem::take(field)) }));
        }
        field.clear();
        *column += 1;
    }
    while let Some(c) = chars.next() {
        if quoted {
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    field.push('"');
                } else {
                    quoted = false;
                }
            } else if field.len() <= MAX_CELL {
                field.push(c);
            }
            continue;
        }
        match c {
            '"' if field.is_empty() => quoted = true,
            '\r' | '\n' => {
                if c == '\r' && chars.peek() == Some(&'\n') {
                    chars.next();
                }
                push(&mut field, &mut column, &mut cells, out);
                out.row(number, std::mem::take(&mut cells))?;
                number += 1;
                column = 0;
            }
            c if c == delimiter => push(&mut field, &mut column, &mut cells, out),
            c => {
                if field.len() <= MAX_CELL {
                    field.push(c);
                }
            }
        }
    }
    if !field.is_empty() || column > 0 {
        push(&mut field, &mut column, &mut cells, out);
        out.row(number, cells)?;
    }
    Ok(())
}

// --- Значения ячеек ----------------------------------------------------------------

/// Число без шума двоичной дроби (0,1+0,2 = 0,30000000000000004 → 0.3).
fn plain_number(value: f64) -> String {
    let text = format!("{value:.6}");
    text.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// Текст ячейки для текстового поля. Целое число — без «.0»: так штрихкод, сохранённый
/// числом, остаётся штрихкодом, если Excel ещё не потерял в нём цифры.
fn text_of(cell: &Cell) -> Result<Option<String>, String> {
    match cell {
        Cell::Empty => Ok(None),
        Cell::Text(text) => {
            let text = py::strip(text);
            Ok((!text.is_empty()).then(|| text.to_string()))
        }
        Cell::Number(value) if value.abs() >= 9_007_199_254_740_992.0 => {
            Err("Число слишком длинное, Excel уже потерял в нём цифры. Сохраните ячейку как текст.".into())
        }
        Cell::Number(value) if value.fract() == 0.0 => Ok(Some(format!("{value:.0}"))),
        Cell::Number(value) => Ok(Some(plain_number(*value))),
        Cell::Bool(value) => Ok(Some(yes_no(*value).into())),
        Cell::Bad(problem) => Err(problem.clone()),
    }
}

/// Число для поля формы: «45 000» и «12,5» понимаются, дальше проверяет форма.
fn number_of(cell: &Cell) -> Result<Option<String>, String> {
    match cell {
        Cell::Number(value) => Ok(Some(plain_number(*value))),
        Cell::Bool(_) => Err("Нужно число.".into()),
        other => Ok(text_of(other)?
            .map(|text| text.chars().filter(|c| !c.is_whitespace()).map(|c| if c == ',' { '.' } else { c }).collect())),
    }
}

/// Единица по подписи из формы (шт, кг…) или по коду (pcs, kg…).
fn unit_of(cell: &Cell) -> Result<Option<String>, String> {
    let Some(text) = text_of(cell)? else { return Ok(None) };
    let key = header_key(&text).trim_end_matches('.').replace("м2", "м²").replace("m2", "m²");
    let known = |label: &str| Locale::ALL.iter().any(|l| header_key(i18n::t(*l, label)).trim_end_matches('.') == key);
    unit::ALL.iter().find(|(code, label)| known(label) || key == *code).map(|(code, _)| Some(code.to_string())).ok_or_else(|| {
        let labels: Vec<&str> = unit::ALL.iter().map(|(_, label)| *label).collect();
        format!("Нет единицы «{value}». Можно: {units}.", value = text, units = labels.join(", "))
    })
}

/// НДС по подписи из формы («Без НДС», «12%») или числом (12, а в ячейке с процентами 0,12).
fn vat_of(cell: &Cell) -> Result<Option<String>, String> {
    let wrong = |value: &str| format!("Нужно «Без НДС» или «12%», а не «{value}».");
    match cell {
        Cell::Number(value) if *value == 0.0 => Ok(Some("0".into())),
        Cell::Number(value) if *value == 12.0 || (*value - 0.12).abs() < 1e-9 => Ok(Some("12".into())),
        Cell::Number(value) => Err(wrong(&plain_number(*value))),
        other => {
            let Some(text) = text_of(other)? else { return Ok(None) };
            let key = header_key(&text).replace([' ', '%'], "");
            let without =
                |russian: &str| Locale::ALL.iter().any(|l| header_key(i18n::t(*l, russian)).replace([' ', '%'], "") == key);
            match key.as_str() {
                "безндс" | "0" | "нет" => Ok(Some("0".into())),
                "12" => Ok(Some("12".into())),
                _ if without("Без НДС") || without("нет") => Ok(Some("0".into())),
                _ => Err(wrong(&text)),
            }
        }
    }
}

/// Да или нет: «да», «нет», 1, 0, true, false (и ИСТИНА/ЛОЖЬ из Excel).
fn flag_of(cell: &Cell) -> Result<Option<bool>, String> {
    match cell {
        Cell::Bool(value) => Ok(Some(*value)),
        Cell::Number(value) if *value == 1.0 => Ok(Some(true)),
        Cell::Number(value) if *value == 0.0 => Ok(Some(false)),
        other => {
            let Some(text) = text_of(other)? else { return Ok(None) };
            let key = header_key(&text);
            match key.as_str() {
                "да" | "1" | "true" | "yes" | "истина" | "+" => Ok(Some(true)),
                "нет" | "0" | "false" | "no" | "ложь" | "-" => Ok(Some(false)),
                _ if is_word(&key, "да") => Ok(Some(true)),
                _ if is_word(&key, "нет") => Ok(Some(false)),
                _ => Err(format!("Нужно «да» или «нет», а не «{value}».", value = text)),
            }
        }
    }
}

/// «Код»: номер товара из выгрузки.
fn code_of(cell: &Cell) -> Result<Option<i64>, String> {
    const WRONG: &str = "Нужен номер товара из выгрузки; для нового товара оставьте ячейку пустой.";
    match cell {
        Cell::Number(value) if value.fract() == 0.0 && *value >= 1.0 && *value < 9e15 => Ok(Some(*value as i64)),
        other => match text_of(other)? {
            None => Ok(None),
            Some(text) => text.parse::<i64>().ok().filter(|id| *id > 0).map(Some).ok_or_else(|| WRONG.into()),
        },
    }
}

/// Штрихкоды через запятую, точку с запятой, пробел или с новой строки; повторы убираются.
fn codes_of(cell: &Cell) -> Result<Option<Vec<String>>, String> {
    let Some(text) = text_of(cell)? else { return Ok(None) };
    let mut list: Vec<String> = Vec::new();
    for code in text.split(|c: char| c == ',' || c == ';' || py::is_space(c)).filter(|c| !c.is_empty()) {
        if !list.iter().any(|known| known == code) {
            list.push(code.to_string());
        }
    }
    Ok(Some(list))
}

/// Строка файла в значениях полей формы. None — ячейки нет или она пустая.
#[derive(Default, Debug)]
struct Input {
    code: Option<i64>,
    name: Option<String>,
    category: Option<String>,
    sku: Option<String>,
    unit: Option<String>,
    sale_price: Option<String>,
    cost_price: Option<String>,
    min_stock: Option<String>,
    codes: Option<Vec<String>>,
    mxik: Option<String>,
    package: Option<String>,
    vat: Option<String>,
    marked: Option<bool>,
    active: Option<bool>,
    /// Ячейки, которые не прочитались: столбец и что не так.
    errors: Vec<(Option<Col>, String)>,
}

fn take<T>(errors: &mut Vec<(Option<Col>, String)>, col: Col, value: Result<Option<T>, String>) -> Option<T> {
    value.unwrap_or_else(|problem| {
        errors.push((Some(col), problem));
        None
    })
}

fn input(row: &Row) -> Input {
    let cell = |col: Col| &row.cells[col as usize];
    let mut errors = Vec::new();
    let e = &mut errors;
    Input {
        code: take(e, Col::Code, code_of(cell(Col::Code))),
        name: take(e, Col::Name, text_of(cell(Col::Name))),
        category: take(e, Col::Category, text_of(cell(Col::Category))),
        sku: take(e, Col::Sku, text_of(cell(Col::Sku))),
        unit: take(e, Col::Unit, unit_of(cell(Col::Unit))),
        sale_price: take(e, Col::SalePrice, number_of(cell(Col::SalePrice))),
        cost_price: take(e, Col::CostPrice, number_of(cell(Col::CostPrice))),
        min_stock: take(e, Col::MinStock, number_of(cell(Col::MinStock))),
        codes: take(e, Col::Barcodes, codes_of(cell(Col::Barcodes))),
        mxik: take(e, Col::Mxik, text_of(cell(Col::Mxik))),
        package: take(e, Col::Package, text_of(cell(Col::Package))),
        vat: take(e, Col::Vat, vat_of(cell(Col::Vat))),
        marked: take(e, Col::Marked, flag_of(cell(Col::Marked))),
        active: take(e, Col::Active, flag_of(cell(Col::Active))),
        errors,
    }
}

// --- Проверка и запись ---------------------------------------------------------------

#[derive(Serialize, Debug)]
struct RowError {
    row: u32,
    /// Заголовок столбца или пусто, если ошибка про строку целиком.
    column: &'static str,
    text: String,
}

/// Что сделать с прошедшей проверку строкой.
struct Plan {
    product_id: Option<i64>,
    data: ProductData,
}

enum Outcome {
    Invalid(Vec<RowError>),
    Saved { created: usize, updated: usize, unchanged: usize },
}

/// Товары компании, которых касается файл: по кодам, артикулам и штрихкодам из строк.
struct Known {
    products: HashMap<i64, Product>,
    by_sku: HashMap<String, i64>,
    by_code: HashMap<String, i64>,
    codes: HashMap<i64, Vec<String>>,
    categories: HashMap<i64, String>,
}

fn known(conn: &mut PgConnection, company_id: i64, inputs: &[&Input]) -> AppResult<Known> {
    let ids: Vec<i64> = inputs.iter().filter_map(|i| i.code).collect();
    let skus: Vec<&str> = inputs.iter().filter_map(|i| i.sku.as_deref()).collect();
    let codes: Vec<&str> = inputs.iter().flat_map(|i| i.codes.iter().flatten()).map(String::as_str).collect();
    let by_sku: HashMap<String, i64> = catalog_product::table
        .filter(catalog_product::company_id.eq(company_id))
        .filter(catalog_product::sku.eq_any(&skus))
        .select((catalog_product::sku, catalog_product::id))
        .load::<(String, i64)>(conn)?
        .into_iter()
        .collect();
    let by_code: HashMap<String, i64> = catalog_barcode::table
        .filter(catalog_barcode::company_id.eq(company_id))
        .filter(catalog_barcode::code.eq_any(&codes))
        .select((catalog_barcode::code, catalog_barcode::product_id))
        .load::<(String, i64)>(conn)?
        .into_iter()
        .collect();
    let mut wanted: Vec<i64> = ids;
    wanted.extend(by_sku.values());
    wanted.extend(by_code.values());
    let products: Vec<Product> = common::company_products(company_id)
        .filter(catalog_product::id.eq_any(&wanted))
        .select(Product::as_select())
        .load(conn)?;
    let ids: Vec<i64> = products.iter().map(|p| p.id).collect();
    let category_ids: Vec<i64> = products.iter().filter_map(|p| p.category_id).collect();
    let mut product_codes: HashMap<i64, Vec<String>> = HashMap::new();
    for (product_id, code) in catalog_barcode::table
        .filter(catalog_barcode::product_id.eq_any(&ids))
        .order(catalog_barcode::id.asc())
        .select((catalog_barcode::product_id, catalog_barcode::code))
        .load::<(i64, String)>(conn)?
    {
        product_codes.entry(product_id).or_default().push(code);
    }
    let categories: HashMap<i64, String> = catalog_category::table
        .filter(catalog_category::id.eq_any(&category_ids))
        .select((catalog_category::id, catalog_category::name))
        .load::<(i64, String)>(conn)?
        .into_iter()
        .collect();
    Ok(Known { products: products.into_iter().map(|p| (p.id, p)).collect(), by_sku, by_code, codes: product_codes, categories })
}

fn put(form: &mut Form, name: &str, data: Data) {
    if let Some(field) = form.fields.iter_mut().find(|f| f.name == name) {
        field.data = data;
    }
}

fn put_text(form: &mut Form, name: &str, value: Option<String>) {
    if value.is_some() {
        put(form, name, Data::Text(value));
    }
}

/// Ничего не меняется: товар уже такой, как в строке.
fn same(product: &Product, category: &str, codes: &[String], data: &ProductData) -> bool {
    let set = |list: &[String]| list.iter().cloned().collect::<HashSet<String>>();
    product.name == data.name
        && product.sku == data.sku
        && product.unit == data.unit
        && product.sale_price == data.sale_price
        && product.cost_price == data.cost_price
        && product.min_stock == data.min_stock
        && product.mxik == data.mxik
        && product.package_code == data.package_code
        && product.vat_percent == data.vat_percent
        && product.is_marked == data.is_marked
        && product.is_active == data.is_active
        && category == data.category_name
        && set(codes) == set(&data.codes)
}

/// Проверка всех строк формой товара, затем запись. Ошибка хоть в одной строке — не
/// пишется ничего. Вызывается внутри транзакции.
fn import_rows(conn: &mut PgConnection, company_id: i64, sheet: Sheet) -> AppResult<Outcome> {
    let inputs: Vec<(u32, Input)> = sheet.rows.iter().map(|row| (row.number, input(row))).collect();
    drop(sheet);
    let known = known(conn, company_id, &inputs.iter().map(|(_, input)| input).collect::<Vec<_>>())?;
    let mut errors: Vec<RowError> = Vec::new();
    let mut plans: Vec<Plan> = Vec::new();
    let mut unchanged = 0usize;
    let mut seen_products: HashMap<i64, u32> = HashMap::new();
    let mut seen_skus: HashMap<String, u32> = HashMap::new();
    let mut seen_codes: HashMap<String, u32> = HashMap::new();
    for (number, input) in inputs {
        let mut problems = input.errors;
        // Чей это товар: по «Коду» своей компании, иначе по артикулу, иначе по штрихкоду.
        let matched: Option<&Product> = input
            .code
            .and_then(|id| known.products.get(&id))
            .or_else(|| input.sku.as_ref().and_then(|sku| known.by_sku.get(sku)).and_then(|id| known.products.get(id)))
            .or_else(|| {
                input.codes.iter().flatten().find_map(|code| known.by_code.get(code)).and_then(|id| known.products.get(id))
            });
        if let Some(product) = matched
            && let Some(first) = seen_products.insert(product.id, number)
        {
            problems.push((None, format!("Этот товар уже есть в строке {first}.")));
        }
        if let Some(sku) = &input.sku
            && let Some(first) = seen_skus.insert(sku.clone(), number)
        {
            problems.push((Some(Col::Sku), format!("Артикул «{sku}» уже есть в строке {first}.")));
        }
        for code in input.codes.iter().flatten() {
            if let Some(first) = seen_codes.insert(code.clone(), number) {
                problems.push((Some(Col::Barcodes), format!("Штрихкод {code} уже есть в строке {first}.")));
            }
        }
        // Форма товара с его значениями (у нового — значения формы по умолчанию), поверх —
        // непустые ячейки файла. Проверяет её та же функция, что и карточку товара.
        let category = matched.map(|p| p.category_id.and_then(|id| known.categories.get(&id)).cloned().unwrap_or_default());
        let codes: &[String] = matched.and_then(|p| known.codes.get(&p.id)).map(Vec::as_slice).unwrap_or_default();
        let mut form = goods::product_form(matched, category.clone(), codes);
        form.bound = true;
        put(&mut form, "name", Data::Text(Some(input.name.unwrap_or_default())));
        put_text(&mut form, "sku", input.sku);
        put_text(&mut form, "unit", input.unit);
        put_text(&mut form, "sale_price", input.sale_price);
        put_text(&mut form, "cost_price", input.cost_price);
        put_text(&mut form, "min_stock", input.min_stock);
        put_text(&mut form, "mxik", input.mxik);
        put_text(&mut form, "package_code", input.package);
        put_text(&mut form, "vat_percent", input.vat);
        put_text(&mut form, "category_name", input.category);
        put_text(&mut form, "barcode_list", input.codes.map(|list| list.join("\n")));
        if let Some(marked) = input.marked {
            put(&mut form, "is_marked", Data::Flag(marked));
        }
        if let Some(active) = input.active {
            put(&mut form, "is_active", Data::Flag(active));
        }
        let cleaned = goods::clean_product(conn, &mut form, company_id, matched.map(|p| p.id), &mut Accepted::default())?;
        for field in &form.fields {
            let col = FIELDS.iter().find(|(name, _)| *name == field.name).map(|(_, col)| *col);
            problems.extend(field.errors.iter().map(|error| (col, error.clone())));
        }
        // Единственная ошибка формы целиком — занятый артикул.
        problems.extend(form.non_field_errors.iter().map(|error| (Some(Col::Sku), error.clone())));
        if !problems.is_empty() {
            errors.extend(problems.into_iter().map(|(col, text)| RowError {
                row: number,
                column: col.map(title).unwrap_or_default(),
                text,
            }));
            continue;
        }
        let Some(mut data) = cleaned else { continue };
        match matched {
            Some(product) => {
                if same(product, category.as_deref().unwrap_or_default(), codes, &data) {
                    unchanged += 1;
                } else {
                    plans.push(Plan { product_id: Some(product.id), data });
                }
            }
            None => {
                // У формы нового товара нет поля «Продаётся»: товар из файла может прийти снятым.
                data.is_active = input.active.unwrap_or(true);
                plans.push(Plan { product_id: None, data });
            }
        }
    }
    if !errors.is_empty() {
        return Ok(Outcome::Invalid(errors));
    }
    let (mut created, mut updated) = (0, 0);
    let mut categories: HashMap<String, i64> = HashMap::new();
    for plan in &plans {
        let category = match plan.data.category_name.as_str() {
            "" => None,
            name => match categories.get(name) {
                Some(id) => Some(*id),
                None => {
                    let id = goods::category_id(conn, company_id, name)?;
                    categories.insert(name.to_string(), id);
                    Some(id)
                }
            },
        };
        goods::write_product(conn, company_id, plan.product_id, &plan.data, category)?;
        if plan.product_id.is_some() {
            updated += 1;
        } else {
            created += 1;
        }
    }
    if !plans.is_empty() {
        // Одно событие на всю загрузку: кассы перечитают каталог один раз.
        events::notify_catalog(conn, company_id)?;
    }
    Ok(Outcome::Saved { created, updated, unchanged })
}

// --- Страница загрузки ------------------------------------------------------------------

/// Что пришло в форме загрузки.
#[derive(Default)]
struct Upload {
    token: Option<String>,
    /// Имя и содержимое файла.
    file: Option<(String, Vec<u8>)>,
    problem: Option<&'static str>,
}

fn failure(e: &MultipartError) -> &'static str {
    if e.status() == StatusCode::PAYLOAD_TOO_LARGE { TOO_BIG } else { BROKEN }
}

/// Поле целиком, если не длиннее limit. Длиннее — дочитывается вхолостую (None): ответ
/// с понятной ошибкой дойдёт до браузера, а не оборвётся вместе с соединением.
async fn read_field(mut field: Field<'_>, limit: usize) -> Result<Option<Vec<u8>>, &'static str> {
    let mut data = Some(Vec::new());
    while let Some(chunk) = field.chunk().await.map_err(|e| failure(&e))? {
        if let Some(buffer) = &mut data {
            if buffer.len() + chunk.len() > limit {
                data = None;
            } else {
                buffer.extend_from_slice(&chunk);
            }
        }
    }
    Ok(data)
}

async fn read_upload(request: Request) -> Upload {
    let mut upload = Upload::default();
    let mut parts = match Multipart::from_request(request, &()).await {
        Ok(parts) => parts,
        Err(_) => {
            upload.problem = Some(BROKEN);
            return upload;
        }
    };
    loop {
        let field = match parts.next_field().await {
            Ok(Some(field)) => field,
            Ok(None) => break,
            Err(e) => {
                upload.problem = Some(failure(&e));
                break;
            }
        };
        let name = field.name().unwrap_or_default().to_string();
        let read = if name == web::CSRF_FIELD && upload.token.is_none() {
            read_field(field, 1024).await.map(|token| {
                upload.token = token.map(|t| String::from_utf8_lossy(&t).into_owned());
            })
        } else if name == "file" && upload.file.is_none() && upload.problem.is_none() {
            let file_name = field.file_name().unwrap_or_default().to_string();
            read_field(field, MAX_FILE).await.map(|data| match data {
                Some(data) => upload.file = Some((file_name, data)),
                None => upload.problem = Some(TOO_BIG),
            })
        } else {
            read_field(field, 0).await.map(|_| ())
        };
        if let Err(problem) = read {
            upload.problem = Some(problem);
            break;
        }
    }
    upload
}

/// «Загрузить из Excel»: форма с файлом; после неудачной загрузки — что не так.
pub async fn import(mut web: Web, request: Request) -> Response {
    let multipart = web.method == Method::POST
        && web
            .headers
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.trim_start().to_ascii_lowercase().starts_with("multipart/form-data"));
    if !multipart {
        // Страница и форма без файла — как остальные страницы кабинета.
        let Ok(body) = axum::body::to_bytes(request.into_body(), crate::app::BODY_LIMIT).await else {
            return web.finish((StatusCode::BAD_REQUEST, "Слишком большой запрос."));
        };
        let cab = match common::enter(&mut web, &body, "products_import", ROLES).await {
            Ok(cab) => cab,
            Err(response) => return response,
        };
        let problem = cab.is_post.then(|| NO_FILE.to_string());
        return page(&mut web, &cab, problem, &[], "").await;
    }
    // CSRF в порядке middleware: источник и cookie — до чтения тела, токен — из самой формы.
    if let Err(e) = web.check_csrf(Some(&web.csrf_token)) {
        return common::csrf_failure(&web, e);
    }
    let cab = match common::admit(&mut web, Params::default(), "products_import", ROLES).await {
        Ok(cab) => cab,
        Err(response) => return response,
    };
    let upload = read_upload(request).await;
    if let Err(e) = web.check_csrf(upload.token.as_deref().filter(|t| !t.is_empty())) {
        return common::csrf_failure(&web, e);
    }
    let (file_name, data) = match (upload.problem, upload.file) {
        (Some(problem), _) => return page(&mut web, &cab, Some(problem.into()), &[], "").await,
        (None, Some((name, data))) if !data.is_empty() => (name, data),
        _ => return page(&mut web, &cab, Some(NO_FILE.into()), &[], "").await,
    };
    let kind = match kind(&file_name, &data) {
        Ok(kind) => kind,
        Err(problem) => return page(&mut web, &cab, Some(problem.into()), &[], &file_name).await,
    };
    let _slot = SLOT.acquire().await;
    let sheet = match tokio::task::spawn_blocking(move || read_table(kind, &data, products_layout())).await {
        Ok(Ok(sheet)) => sheet,
        Ok(Err(problem)) => return page(&mut web, &cab, Some(problem), &[], &file_name).await,
        Err(e) => return server_error(&web, AppError::Internal(anyhow::anyhow!("разбор файла прервался: {e}"))),
    };
    let company_id = cab.company.id;
    match web.state.db.tx(move |conn| import_rows(conn, company_id, sheet)).await {
        Ok(Outcome::Saved { created, updated, unchanged }) => {
            say(&mut web, "success", format!("Создано: {created}, изменено: {updated}, без изменений: {unchanged}.")).await;
            found(&web, &common::path("products", &[]))
        }
        Ok(Outcome::Invalid(errors)) => page(&mut web, &cab, None, &errors, &file_name).await,
        // Тот же артикул или штрихкод только что сохранил кто-то другой: ничего не записано.
        Err(AppError::Db(e)) if db::is_unique_violation(&e) => page(&mut web, &cab, Some(RACE.into()), &[], &file_name).await,
        Err(e) => server_error(&web, e),
    }
}

async fn page(web: &mut Web, cab: &common::Cab, problem: Option<String>, errors: &[RowError], file: &str) -> Response {
    let shown = &errors[..errors.len().min(SHOWN_ERRORS)];
    let units: Vec<&str> = unit::ALL.iter().map(|(_, label)| *label).collect();
    let context = minijinja::context! {
        problem => problem,
        errors => Value::from(Serde(shown)),
        hidden => errors.len() - shown.len(),
        file => file,
        units => units.join(", "),
        max_rows => MAX_ROWS,
    };
    render(web, cab, "cabinet/products_import.html", context).await
}

// --- Строки документа из Excel ----------------------------------------------------
//
// «Загрузить из Excel» в редакторе строк (приход, перемещение, списание и пересчёт): файл
// не проводит документ, а заполняет строки на странице, и человек проверяет их перед
// «Провести». Товар ищется по «Коду» из выгрузок, артикулу, штрихкоду или точному названию.

/// Строк документа в файле не больше.
const MAX_LINES: usize = 2000;
/// Сколько неузнанных строк показать; дальше — только их число.
const SHOWN_PROBLEMS: usize = 50;
const LINES_NO_HEADER: &str = "Не нашлась строка заголовков: нужны столбец товара («Товар», «Артикул», «Штрихкод» или \
                               «Код») и столбец «Количество».";

/// Столбцы строк документа (номер в Row).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Line {
    Code,
    Name,
    Sku,
    Barcode,
    Qty,
    Cost,
}

const LINE_COLUMNS: [(Line, &str); 6] = [
    (Line::Code, "Код"),
    (Line::Name, "Товар"),
    (Line::Sku, "Артикул"),
    (Line::Barcode, "Штрихкод"),
    (Line::Qty, "Количество"),
    (Line::Cost, "Закупочная цена"),
];

/// Заголовки выгрузок кабинета и привычных таблиц (накладные, 1С).
const LINE_ALIASES: &[(Line, &str)] = &[(Line::Name, "Название"), (Line::Barcode, "Штрихкоды")];
const LINE_WORDS: &[(Line, &str)] = &[
    (Line::Name, "наименование"),
    (Line::Name, "наименование товара"),
    (Line::Qty, "кол-во"),
    (Line::Qty, "кол."),
    (Line::Qty, "кол"),
    (Line::Qty, "факт"),
    (Line::Cost, "цена закупки"),
    (Line::Cost, "закупка"),
    (Line::Cost, "цена"),
];

/// Строки документа. place — заголовок-название места: в выгрузке остатков количество места
/// лежит в столбце с его названием, так файл остатков годится для пересчёта.
fn lines_layout(place: Option<String>) -> Layout {
    let place = place.map(|name| header_key(&name));
    Layout {
        width: LINE_COLUMNS.len(),
        find: Box::new(move |key| {
            LINE_COLUMNS
                .iter()
                .chain(LINE_ALIASES)
                .find(|(_, name)| is_word(key, name))
                .map(|c| c.0)
                .or_else(|| LINE_WORDS.iter().find(|(_, word)| *word == key).map(|w| w.0))
                .or_else(|| place.as_deref().filter(|name| *name == key).map(|_| Line::Qty))
                .map(|line| line as usize)
        }),
        title: Box::new(|index| LINE_COLUMNS[index].1.to_string()),
        complete: |columns| {
            columns.contains(&(Line::Qty as usize))
                && [Line::Code, Line::Name, Line::Sku, Line::Barcode].iter().any(|c| columns.contains(&(*c as usize)))
        },
        no_header: LINES_NO_HEADER,
        no_rows: NO_ROWS,
        max_rows: MAX_LINES,
        too_many: || format!("В файле больше {MAX_LINES} строк. Разделите его на несколько файлов."),
    }
}

/// Неузнанная строка файла.
#[derive(Serialize)]
struct LineProblem {
    row: u32,
    text: String,
}

/// Количество или цена из ячейки: пусто — None, не число или меньше нуля — ошибка.
fn amount_of(cell: &Cell, locale: Locale) -> Result<Option<Decimal>, String> {
    let Some(text) = number_of(cell)? else { return Ok(None) };
    let value: Decimal = text.parse().map_err(|_| i18n::tf(locale, "«{value}» — не число.", &[("value", &text)]))?;
    if value < Decimal::ZERO {
        return Err(i18n::tf(locale, "«{value}» меньше нуля.", &[("value", &text)]));
    }
    Ok(Some(value.normalize()))
}

/// Строки из файла: товары и количества, неузнанные строки и сколько пропущено без количества.
fn match_lines(
    conn: &mut PgConnection,
    user: &crate::models::User,
    company_id: i64,
    sheet: Sheet,
    place_id: i64,
    keep_zero: bool,
) -> AppResult<serde_json::Value> {
    use crate::schema::catalog_product as p;
    let locale = i18n::current();
    struct Wanted {
        number: u32,
        code: Option<i64>,
        name: Option<String>,
        sku: Option<String>,
        barcode: Option<String>,
        qty: Decimal,
        cost: Option<Decimal>,
    }
    let mut problems: Vec<LineProblem> = Vec::new();
    let mut wanted: Vec<Wanted> = Vec::new();
    let mut skipped = 0usize;
    for row in &sheet.rows {
        let cell = |line: Line| &row.cells[line as usize];
        let read = (|| -> Result<Option<Wanted>, String> {
            let Some(qty) = amount_of(cell(Line::Qty), locale)? else { return Ok(None) };
            if qty.is_zero() && !keep_zero {
                return Ok(None);
            }
            Ok(Some(Wanted {
                number: row.number,
                code: code_of(cell(Line::Code)).ok().flatten(),
                name: text_of(cell(Line::Name))?,
                sku: text_of(cell(Line::Sku))?,
                barcode: codes_of(cell(Line::Barcode))?.and_then(|codes| codes.into_iter().next()),
                qty,
                cost: amount_of(cell(Line::Cost), locale)?,
            }))
        })();
        match read {
            Ok(Some(line)) => wanted.push(line),
            Ok(None) => skipped += 1,
            Err(text) => problems.push(LineProblem { row: row.number, text: i18n::t(locale, &text).to_string() }),
        }
    }
    drop(sheet);
    let codes: Vec<i64> = wanted.iter().filter_map(|w| w.code).collect();
    let skus: Vec<String> = wanted.iter().filter_map(|w| w.sku.as_ref()).map(|s| s.to_uppercase()).collect();
    let barcodes: Vec<&str> = wanted.iter().filter_map(|w| w.barcode.as_deref()).collect();
    let names: Vec<String> = wanted.iter().filter_map(|w| w.name.as_ref()).map(|n| n.to_uppercase()).collect();
    let by_barcode: HashMap<String, i64> = catalog_barcode::table
        .filter(catalog_barcode::company_id.eq(company_id))
        .filter(catalog_barcode::code.eq_any(&barcodes))
        .select((catalog_barcode::code, catalog_barcode::product_id))
        .load::<(String, i64)>(conn)?
        .into_iter()
        .collect();
    let found: Vec<Product> = common::company_products(company_id)
        .filter(
            p::id
                .eq_any(&codes)
                .or(common::upper(p::sku).eq_any(&skus))
                .or(common::upper(p::name).eq_any(&names))
                .or(p::id.eq_any(by_barcode.values().copied().collect::<Vec<_>>())),
        )
        .order((p::name.asc(), p::id.asc()))
        .select(Product::as_select())
        .load(conn)?;
    let by_id: HashMap<i64, &Product> = found.iter().map(|p| (p.id, p)).collect();
    let mut by_sku: HashMap<String, i64> = HashMap::new();
    let mut by_name: HashMap<String, Vec<i64>> = HashMap::new();
    for product in &found {
        if !product.sku.is_empty() {
            by_sku.insert(product.sku.to_uppercase(), product.id);
        }
        by_name.entry(product.name.to_uppercase()).or_default().push(product.id);
    }
    // Один товар в нескольких строках — одна строка документа с суммой количеств.
    let mut order: Vec<i64> = Vec::new();
    let mut lines: HashMap<i64, (Decimal, Option<Decimal>)> = HashMap::new();
    for line in wanted {
        let named = line.name.as_ref().and_then(|n| by_name.get(&n.to_uppercase()));
        let id = line
            .code
            .filter(|id| by_id.contains_key(id))
            .or_else(|| line.sku.as_ref().and_then(|s| by_sku.get(&s.to_uppercase()).copied()))
            .or_else(|| line.barcode.as_ref().and_then(|b| by_barcode.get(b).copied()))
            .or_else(|| named.filter(|ids| ids.len() == 1).map(|ids| ids[0]));
        let what = line.name.clone().or(line.sku.clone()).or(line.barcode.clone()).or(line.code.map(|c| c.to_string()));
        let Some(id) = id else {
            let text = if named.is_some_and(|ids| ids.len() > 1) {
                i18n::tf(
                    locale,
                    "Товаров с названием «{name}» несколько: укажите артикул или штрихкод.",
                    &[("name", &what.unwrap_or_default())],
                )
            } else {
                i18n::tf(locale, "Не нашёлся товар «{name}».", &[("name", &what.unwrap_or_default())])
            };
            problems.push(LineProblem { row: line.number, text });
            continue;
        };
        if by_id.get(&id).is_some_and(|p| !p.is_active) {
            let name = by_id.get(&id).map(|p| p.name.clone()).unwrap_or_default();
            problems.push(LineProblem {
                row: line.number,
                text: i18n::tf(
                    locale,
                    "Товар «{name}» снят с продажи: верните его в продажу в карточке товара.",
                    &[("name", &name)],
                ),
            });
            continue;
        }
        let entry = lines.entry(id).or_insert_with(|| {
            order.push(id);
            (Decimal::ZERO, None)
        });
        entry.0 += line.qty;
        if line.cost.is_some() {
            entry.1 = line.cost;
        }
    }
    let products: Vec<Product> = order.iter().filter_map(|id| by_id.get(id).map(|p| (*p).clone())).collect();
    let views = goods::editor_products(conn, user, &products, place_id)?;
    let result: Vec<serde_json::Value> = order
        .iter()
        .zip(views)
        .map(|(id, product)| {
            let (qty, cost) = lines[id];
            serde_json::json!({
                "product": product,
                "qty": crate::num::fmt(qty),
                "cost": cost.map(crate::num::fmt),
            })
        })
        .collect();
    problems.sort_by_key(|p| p.row);
    let hidden = problems.len().saturating_sub(SHOWN_PROBLEMS);
    problems.truncate(SHOWN_PROBLEMS);
    Ok(serde_json::json!({ "lines": result, "problems": problems, "hidden": hidden, "skipped": skipped }))
}

fn json_reply(web: &Web, status: StatusCode, value: &serde_json::Value) -> Response {
    let mut response = web.finish((status, value.to_string()));
    response.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
    response
}

/// /lines/import/: файл со строками документа → JSON для редактора строк.
/// Адрес: place — место документа (остаток и столбец места), zero=1 — оставлять нулевое
/// количество (пересчёт: «насчитали ноль»).
pub async fn lines_import(mut web: Web, request: Request) -> Response {
    let error = |web: &Web, text: &str| {
        json_reply(web, StatusCode::BAD_REQUEST, &serde_json::json!({ "error": i18n::t(i18n::current(), text) }))
    };
    let multipart = web.method == Method::POST
        && web
            .headers
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.trim_start().to_ascii_lowercase().starts_with("multipart/form-data"));
    if !multipart {
        return common::not_allowed(&web, "POST");
    }
    if let Err(e) = web.check_csrf(Some(&web.csrf_token)) {
        return common::csrf_failure(&web, e);
    }
    let cab = match common::admit(&mut web, Params::default(), "lines_import", common::ANY_ROLE).await {
        Ok(cab) => cab,
        Err(response) => return response,
    };
    let upload = read_upload(request).await;
    if let Err(e) = web.check_csrf(upload.token.as_deref().filter(|t| !t.is_empty())) {
        return common::csrf_failure(&web, e);
    }
    let (file_name, data) = match (upload.problem, upload.file) {
        (Some(problem), _) => return error(&web, problem),
        (None, Some((name, data))) if !data.is_empty() => (name, data),
        _ => return error(&web, NO_FILE),
    };
    let kind = match kind(&file_name, &data) {
        Ok(kind) => kind,
        Err(problem) => return error(&web, problem),
    };
    let get = Params::parse_or_empty(web.query.as_bytes());
    let (place_id, keep_zero) = (common::to_int(get.get("place")), get.get("zero") == Some("1"));
    let (user, company_id) = (cab.user.clone(), cab.company.id);
    let place_user = user.clone();
    let place: AppResult<Option<String>> = web
        .state
        .db
        .run(move |conn| {
            use crate::schema::companies_location as l;
            Ok(crate::domain::access::visible_locations_query(&place_user)
                .filter(l::id.eq(place_id))
                .select(l::name)
                .first::<String>(conn)
                .optional()?)
        })
        .await;
    let place = match place {
        Ok(place) => place,
        Err(e) => return server_error(&web, e),
    };
    let _slot = SLOT.acquire().await;
    let sheet = match tokio::task::spawn_blocking(move || read_table(kind, &data, lines_layout(place))).await {
        Ok(Ok(sheet)) => sheet,
        Ok(Err(problem)) => return error(&web, &problem),
        Err(e) => return server_error(&web, AppError::Internal(anyhow::anyhow!("разбор файла прервался: {e}"))),
    };
    match web.state.db.run(move |conn| match_lines(conn, &user, company_id, sheet, place_id, keep_zero)).await {
        Ok(value) => json_reply(&web, StatusCode::OK, &value),
        Err(e) => server_error(&web, e),
    }
}

/// /lines/template/: пустая таблица со столбцами для строк документа (cost=1 — с ценой закупки).
pub async fn lines_template(mut web: Web, body: Bytes) -> Response {
    let cab = match common::enter(&mut web, &body, "lines_template", common::ANY_ROLE).await {
        Ok(cab) => cab,
        Err(response) => return response,
    };
    let locale = i18n::current();
    let mut table = super::sheets::Table::new(locale, "Строки")
        .col("Код", 9.0, super::sheets::Kind::Qty)
        .col("Товар", 36.0, super::sheets::Kind::Text)
        .col("Артикул", 14.0, super::sheets::Kind::Text)
        .col("Штрихкод", 18.0, super::sheets::Kind::Text)
        .col("Количество", 12.0, super::sheets::Kind::Qty);
    if cab.get.get("cost") == Some("1") {
        table = table.col("Закупочная цена", 16.0, super::sheets::Kind::Money);
    }
    match super::sheets::book(&[table]) {
        Ok(bytes) => super::sheets::respond(&web, bytes, "Шаблон строк", "lines", &cab.company.name, locale),
        Err(e) => server_error(&web, e),
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;

    fn csv(text: &[u8]) -> Result<Sheet, String> {
        read_table(Kind::Csv, text, products_layout())
    }

    #[test]
    fn columns_follow_col_order() {
        for (index, (col, _, _)) in COLUMNS.iter().enumerate() {
            assert_eq!(*col as usize, index);
        }
        assert_eq!(column_for(&header_key("  Продается ")), Some(Col::Active));
        assert_eq!(column_for(&header_key("Ед. изм.")), Some(Col::Unit));
        assert_eq!(column_for(&header_key("Остаток")), None);
    }

    #[test]
    fn cell_values_like_people_type_them() {
        let t = |text: &str| Cell::Text(text.into());
        assert_eq!(number_of(&t(" 45 000 ")), Ok(Some("45000".into())));
        assert_eq!(number_of(&t("1\u{a0}200,50")), Ok(Some("1200.50".into())));
        assert_eq!(number_of(&Cell::Number(0.1 + 0.2)), Ok(Some("0.3".into())));
        assert_eq!(number_of(&Cell::Number(15000.0)), Ok(Some("15000".into())));
        assert_eq!(number_of(&Cell::Empty), Ok(None));
        assert_eq!(text_of(&Cell::Number(4780000000017.0)), Ok(Some("4780000000017".into())));
        assert!(text_of(&Cell::Number(10101001001000000.0)).is_err());
        assert_eq!(unit_of(&t("Шт.")), Ok(Some("pcs".into())));
        assert_eq!(unit_of(&t("м2")), Ok(Some("m2".into())));
        assert_eq!(unit_of(&t("kg")), Ok(Some("kg".into())));
        assert!(unit_of(&t("штук")).is_err());
        assert_eq!(vat_of(&Cell::Number(0.12)), Ok(Some("12".into())));
        assert_eq!(vat_of(&t("без ндс")), Ok(Some("0".into())));
        assert_eq!(vat_of(&t("12 %")), Ok(Some("12".into())));
        assert!(vat_of(&t("15%")).is_err());
        assert_eq!(flag_of(&t("Да")), Ok(Some(true)));
        assert_eq!(flag_of(&Cell::Bool(false)), Ok(Some(false)));
        assert_eq!(flag_of(&Cell::Number(1.0)), Ok(Some(true)));
        assert!(flag_of(&t("может")).is_err());
        assert_eq!(code_of(&t("15")), Ok(Some(15)));
        assert_eq!(code_of(&Cell::Number(15.0)), Ok(Some(15)));
        assert!(code_of(&Cell::Number(1.5)).is_err());
        assert!(code_of(&t("A-1")).is_err());
        assert_eq!(codes_of(&t("1, 2;3\n1")), Ok(Some(vec!["1".into(), "2".into(), "3".into()])));
        assert!(text_of(&Cell::text(&"я".repeat(MAX_CELL))).is_err());
    }

    #[test]
    fn csv_like_excel_saves_it() {
        // Windows-1251, точка с запятой, кавычки и перенос строки внутри поля.
        let text = "Отчёт\r\nНазвание;Цена продажи;Остаток\r\n\"Мёд\n\"\"Горный\"\"\";1 200,5;7\r\n;;\r\nЧай;5";
        let (bytes, _, _) = encoding_rs::WINDOWS_1251.encode(text);
        let sheet = csv(&bytes).unwrap();
        assert!(sheet.present[Col::Name as usize] && sheet.present[Col::SalePrice as usize]);
        assert!(!sheet.present[Col::Code as usize]);
        let rows: Vec<(u32, &Cell, &Cell)> =
            sheet.rows.iter().map(|r| (r.number, &r.cells[Col::Name as usize], &r.cells[Col::SalePrice as usize])).collect();
        assert_eq!(
            rows,
            [
                (3, &Cell::Text("Мёд\n\"Горный\"".into()), &Cell::Text("1 200,5".into())),
                (5, &Cell::Text("Чай".into()), &Cell::Text("5".into()))
            ]
        );
        // UTF-8 с BOM и запятой.
        let sheet = csv("\u{feff}Название,Цена\nКофе,\"1,5\"\n".as_bytes()).unwrap();
        assert_eq!(sheet.rows[0].cells[Col::SalePrice as usize], Cell::Text("1,5".into()));
        assert_eq!(csv(b"Bezeichnung\nTee\n").err().as_deref(), Some(NO_HEADER));
        // Заголовки выгрузки на другом языке кабинета тоже узнаются.
        assert_eq!(csv(b"Name\nTea\n").unwrap().rows[0].cells[Col::Name as usize], Cell::Text("Tea".into()));
    }

    #[test]
    fn zip_bombs_are_refused_before_parsing() {
        let packed = |name: &str, megabytes: usize| {
            let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
            zip.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
            let block = vec![b' '; 1 << 20];
            for _ in 0..megabytes {
                zip.write_all(&block).unwrap();
            }
            zip.finish().unwrap().into_inner()
        };
        let strings = packed("xl/sharedStrings.xml", 9);
        assert!(strings.len() < 100_000);
        assert_eq!(check_zip(&strings), Err(TOO_MUCH.into()));
        assert_eq!(check_zip(&packed("xl/worksheets/sheet1.xml", 41)), Err(TOO_MUCH.into()));
        assert_eq!(check_zip(&packed("xl/worksheets/sheet1.xml", 2)), Ok(()));
    }

    #[test]
    fn file_name_with_cyrillic() {
        let day = NaiveDate::from_ymd_opt(2026, 12, 16).unwrap();
        assert_eq!(
            disposition("ООО \"Рога/Копыта\"", day, Locale::Ru),
            "attachment; filename=\"products-2026-12-16.xlsx\"; filename*=UTF-8''%D0%A2%D0%BE%D0%B2%D0%B0%D1%80%D1%8B%20%D0%9E%D0%9E%D0%9E%20%D0%A0%D0%BE%D0%B3%D0%B0%20%D0%9A%D0%BE%D0%BF%D1%8B%D1%82%D0%B0%202026-12-16.xlsx"
        );
        assert!(disposition("", day, Locale::Ru).ends_with("%D0%A2%D0%BE%D0%B2%D0%B0%D1%80%D1%8B%202026-12-16.xlsx"));
        // По-английски имя тоже переводится; латиница в filename остаётся той же.
        assert!(disposition("Acme", day, Locale::En).ends_with("UTF-8''Products%20Acme%202026-12-16.xlsx"));
    }

    #[test]
    fn headers_and_values_in_any_language() {
        assert_eq!(column_for(&header_key("Sale price")), Some(Col::SalePrice));
        assert_eq!(column_for(&header_key("Sotish narxi")), Some(Col::SalePrice));
        assert_eq!(column_for(&header_key("Штрих-кодлар")), Some(Col::Barcodes));
        assert_eq!(column_for(&header_key("Oʻlchov birligi")), Some(Col::Unit));
        assert_eq!(column_for(&header_key("O'lchov birligi")), Some(Col::Unit));
        let t = |text: &str| Cell::Text(text.into());
        assert_eq!(unit_of(&t("dona")), Ok(Some("pcs".into())));
        assert_eq!(unit_of(&t("дона")), Ok(Some("pcs".into())));
        assert_eq!(unit_of(&t("qadoq")), Ok(Some("pack".into())));
        assert_eq!(flag_of(&t("ha")), Ok(Some(true)));
        assert_eq!(flag_of(&t("yoʻq")), Ok(Some(false)));
        assert_eq!(flag_of(&t("yöq")), Ok(Some(false)));
        assert_eq!(flag_of(&t("йўқ")), Ok(Some(false)));
        assert_eq!(vat_of(&t("No VAT")), Ok(Some("0".into())));
        assert_eq!(vat_of(&t("QQSsiz")), Ok(Some("0".into())));
    }
}
