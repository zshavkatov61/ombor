//! «Скачать в Excel» у списков кабинета: те же строки и фильтры, что на странице, но все
//! сразу. Каждая страница собирает свои листы (Table), здесь — книга и ответ с файлом.
//!
//! Память: листы пишутся в режиме постоянной памяти, строк на лист не больше LIMIT (дальше —
//! строка-примечание), и одна выгрузка или загрузка идёт за раз на весь сервер (excel::SLOT).

use std::borrow::Cow;

use axum::http::{HeaderValue, header};
use axum::response::Response;
use chrono::{Datelike, NaiveDate, Timelike};
use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;
use rust_xlsxwriter::{ExcelDateTime, Format, Workbook, XlsxError};

use crate::error::{AppError, AppResult};
use crate::i18n::{self, Locale};
use crate::time::{self, Moment};
use crate::web::Web;

/// Строк на лист не больше. Запросы берут на одну больше: так видно, что есть ещё.
pub const LIMIT: i64 = 20_000;

/// Как показывать столбец.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Text,
    /// Количество: целое без дробной части, дробное как есть.
    Qty,
    Money,
    Time,
}

pub struct Column {
    title: String,
    width: f64,
    kind: Kind,
}

/// Значение ячейки.
pub enum V {
    Text(String),
    Num(Decimal),
    Time(Moment),
    Empty,
}

impl From<String> for V {
    fn from(text: String) -> V {
        V::Text(text)
    }
}

impl From<&str> for V {
    fn from(text: &str) -> V {
        V::Text(text.to_string())
    }
}

impl From<Decimal> for V {
    fn from(value: Decimal) -> V {
        V::Num(value)
    }
}

impl From<Option<Decimal>> for V {
    fn from(value: Option<Decimal>) -> V {
        value.map_or(V::Empty, V::Num)
    }
}

impl From<i64> for V {
    fn from(value: i64) -> V {
        V::Num(Decimal::from(value))
    }
}

impl From<i32> for V {
    fn from(value: i32) -> V {
        V::Num(Decimal::from(value))
    }
}

impl From<Moment> for V {
    fn from(value: Moment) -> V {
        V::Time(value)
    }
}

impl From<Option<Moment>> for V {
    fn from(value: Option<Moment>) -> V {
        value.map_or(V::Empty, V::Time)
    }
}

/// Лист книги: название, столбцы и строки. Заголовки и название — уже на языке кабинета.
pub struct Table {
    locale: Locale,
    name: String,
    columns: Vec<Column>,
    rows: Vec<Vec<V>>,
}

impl Table {
    pub fn new(locale: Locale, name: &str) -> Table {
        Table { locale, name: i18n::t(locale, name).to_string(), columns: Vec::new(), rows: Vec::new() }
    }

    /// Столбец с заголовком-ключом перевода.
    pub fn col(mut self, title: &str, width: f64, kind: Kind) -> Table {
        self.columns.push(Column { title: i18n::t(self.locale, title).to_string(), width, kind });
        self
    }

    /// Столбец с готовым заголовком (название склада или магазина).
    pub fn col_named(mut self, title: &str, width: f64, kind: Kind) -> Table {
        self.columns.push(Column { title: title.to_string(), width, kind });
        self
    }

    pub fn push(&mut self, row: Vec<V>) {
        self.rows.push(row);
    }

    /// Перевод на язык листа (подписи статусов, видов документов, «да»).
    pub fn t<'a>(&self, text: &'a str) -> Cow<'a, str> {
        Cow::Owned(i18n::t(self.locale, text).to_string())
    }
}

fn xlsx_error(e: XlsxError) -> AppError {
    AppError::Internal(anyhow::anyhow!("выгрузка в Excel: {e}"))
}

/// Время Ташкента ячейкой даты Excel: сортируется и считается как дата.
fn excel_time(moment: Moment) -> Result<ExcelDateTime, XlsxError> {
    let local = time::local(moment);
    ExcelDateTime::from_ymd(local.year() as u16, local.month() as u8, local.day() as u8)?.and_hms(
        local.hour() as u16,
        local.minute() as u8,
        local.second(),
    )
}

/// Книга из листов. Работа процессора: вызывается внутри db.run (поток для блокирующей работы).
pub fn book(tables: &[Table]) -> AppResult<Vec<u8>> {
    let bold = Format::new().set_bold();
    let text = Format::new().set_num_format("@");
    let money = Format::new().set_num_format("#,##0.00");
    let moment = Format::new().set_num_format("dd.mm.yyyy hh:mm");
    let muted = Format::new().set_italic();
    let mut workbook = Workbook::new();
    for table in tables {
        let sheet = workbook.add_worksheet_with_constant_memory().map_err(xlsx_error)?;
        // Имя листа в Excel — до 31 знака и без []:*?/\.
        let name: String =
            table.name.chars().filter(|c| !"[]:*?/\\".contains(*c)).take(31).collect::<String>().trim().to_string();
        sheet.set_name(if name.is_empty() { "1".to_string() } else { name }).map_err(xlsx_error)?;
        for (index, column) in table.columns.iter().enumerate() {
            let index = index as u16;
            sheet.set_column_width(index, column.width).map_err(xlsx_error)?;
            if column.kind == Kind::Text {
                // Текстовый формат: артикул «00123» и штрихкод не становятся числами при правке.
                sheet.set_column_format(index, &text).map_err(xlsx_error)?;
            }
            sheet.write_string_with_format(0, index, &column.title, &bold).map_err(xlsx_error)?;
        }
        sheet.set_freeze_panes(1, 0).map_err(xlsx_error)?;
        let shown = table.rows.len().min(LIMIT as usize);
        for (at, cells) in table.rows.iter().take(shown).enumerate() {
            let row = at as u32 + 1;
            for (index, value) in cells.iter().enumerate() {
                let column = index as u16;
                let kind = table.columns.get(index).map_or(Kind::Text, |c| c.kind);
                match value {
                    V::Empty => {}
                    V::Text(value) if value.is_empty() => {}
                    V::Text(value) => {
                        sheet.write_string_with_format(row, column, value, &text).map_err(xlsx_error)?;
                    }
                    V::Num(value) => {
                        let number = value.to_f64().unwrap_or_default();
                        if kind == Kind::Money {
                            sheet.write_number_with_format(row, column, number, &money).map_err(xlsx_error)?;
                        } else {
                            sheet.write_number(row, column, number).map_err(xlsx_error)?;
                        }
                    }
                    V::Time(value) => {
                        sheet
                            .write_datetime_with_format(row, column, excel_time(*value).map_err(xlsx_error)?, &moment)
                            .map_err(xlsx_error)?;
                    }
                }
            }
        }
        if table.rows.len() > shown {
            let note = i18n::tf(
                table.locale,
                "Показаны первые {limit} строк: сузьте период или фильтры, чтобы выгрузить остальные.",
                &[("limit", &LIMIT)],
            );
            sheet.write_string_with_format(shown as u32 + 2, 0, note, &muted).map_err(xlsx_error)?;
        }
    }
    workbook.save_to_buffer().map_err(xlsx_error)
}

/// «<Раздел> <компания> <дата>.xlsx» на языке кабинета. Имя с кириллицей — в filename*
/// (RFC 5987), в filename — латиница для старых программ.
fn attachment(title: &str, slug: &str, company: &str, day: NaiveDate) -> String {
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
    let clean = |text: &str| -> String {
        let text: String = text.chars().map(|c| if c.is_control() || "\\/:*?\"<>|".contains(c) { ' ' } else { c }).collect();
        text.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(80).collect()
    };
    let name =
        [clean(title), clean(company), day.to_string()].into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join(" ");
    format!(
        "attachment; filename=\"{slug}-{day}.xlsx\"; filename*=UTF-8''{}",
        percent_encoding::utf8_percent_encode(&format!("{name}.xlsx"), ATTR)
    )
}

/// Ответ с книгой. title — ключ перевода названия раздела, slug — латиница для filename.
pub fn respond(web: &Web, bytes: Vec<u8>, title: &str, slug: &str, company: &str, locale: Locale) -> Response {
    let mut response = web.finish(bytes);
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"),
    );
    let disposition = attachment(i18n::t(locale, title), slug, company, crate::domain::reports::today());
    if let Ok(value) = HeaderValue::from_str(&disposition) {
        headers.insert(header::CONTENT_DISPOSITION, value);
    }
    response
}

/// Выгрузка ли это: «Скачать в Excel» добавляет к адресу страницы format=xlsx.
pub fn wanted(get: &super::common::Params) -> bool {
    get.get("format") == Some("xlsx")
}

/// Смещение и предел строк: выгрузке — все (до LIMIT и ещё одна), странице — её страница.
pub fn window(export: bool, pager: &super::common::Pager) -> (i64, i64) {
    if export { (0, LIMIT + 1) } else { (pager.offset(), super::common::PAGE_SIZE) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_names_keep_cyrillic_and_drop_forbidden_signs() {
        let day = NaiveDate::from_ymd_opt(2026, 12, 17).unwrap();
        let value = attachment("Приход", "receipts", "ООО \"Савдо\"/Юг", day);
        assert!(value.starts_with("attachment; filename=\"receipts-2026-12-17.xlsx\"; filename*=UTF-8''"), "{value}");
        let encoded = value.split("UTF-8''").nth(1).unwrap();
        let decoded = percent_encoding::percent_decode_str(encoded).decode_utf8().unwrap();
        assert_eq!(decoded, "Приход ООО Савдо Юг 2026-12-17.xlsx");
    }

    #[test]
    fn rows_over_the_limit_get_a_note() {
        let mut table = Table::new(Locale::Ru, "Строки").col("Товар", 30.0, Kind::Text).col("Количество", 12.0, Kind::Qty);
        for n in 0..(LIMIT + 1) {
            table.push(vec![V::from(format!("Товар {n}")), V::from(Decimal::from(n))]);
        }
        let bytes = book(&[table]).unwrap();
        assert!(bytes.starts_with(b"PK"));
    }
}
