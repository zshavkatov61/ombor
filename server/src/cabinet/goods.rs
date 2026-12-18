//! Остатки, движение товаров, каталог и поиск товара для строк документа (views/goods.py).

use std::collections::{HashMap, HashSet};

use axum::body::Bytes;
use axum::http::{HeaderValue, header};
use axum::response::Response;
use diesel::prelude::*;
use minijinja::Value;
use minijinja::value::Serde;
use rust_decimal::Decimal;
use serde::Serialize;
use serde_json::json;

use super::common::{
    self, ANY_ROLE, Pager, Params, ProductQuery, company_products, found, not_found, period_from, period_value, render, say,
    search_products, server_error, to_int, upper, with_category,
};
use super::forms::{Data, Field, Form, Widget};
use super::pyfmt;
use super::sheets::{self, Kind, Table, V};
use crate::db;
use crate::domain::access;
use crate::domain::py;
use crate::domain::reports::{self, Period};
use crate::domain::stock;
use crate::error::{AppError, AppResult};
use crate::events;
use crate::i18n::{self, Locale};
use crate::models::{Category, Location, Movement, Product, Stock, User, movement_kind, place_kind, role, unit};
use crate::schema::{
    catalog_barcode, catalog_category, catalog_product, companies_location, stock_minimum, stock_movement, stock_stock,
};
use crate::time::{self, Moment};
use crate::web::Web;

/// Категории компании по названию: для фильтра и подсказок.
fn categories(conn: &mut PgConnection, company_id: i64) -> AppResult<Vec<Category>> {
    Ok(catalog_category::table
        .filter(catalog_category::company_id.eq(company_id))
        .order((catalog_category::name.asc(), catalog_category::id.asc()))
        .select(Category::as_select())
        .load(conn)?)
}

#[derive(Serialize)]
struct CategoryView {
    id: i64,
    name: String,
}

fn categories_value(list: &[Category]) -> Value {
    let views: Vec<CategoryView> = list.iter().map(|c| CategoryView { id: c.id, name: c.name.clone() }).collect();
    Value::from(Serde(&views))
}

/// Товар в таблицах: название, единица, артикул.
#[derive(Serialize)]
struct ProductBrief {
    id: i64,
    name: String,
    unit: &'static str,
    sku: String,
}

impl From<&Product> for ProductBrief {
    fn from(p: &Product) -> ProductBrief {
        ProductBrief { id: p.id, name: p.name.clone(), unit: p.unit_label(), sku: p.sku.clone() }
    }
}

// --- Остатки -----------------------------------------------------------------

#[derive(Serialize)]
struct Cell {
    qty: Option<Decimal>,
    /// Не пусто и не ноль: показывать число.
    shown: bool,
    edge: bool,
    minus: bool,
    low: bool,
}

#[derive(Serialize)]
struct StockRow {
    product: ProductBrief,
    cells: Vec<Cell>,
    total: Decimal,
}

#[derive(Serialize)]
struct Column {
    id: i64,
    name: String,
    edge: bool,
}

#[derive(Serialize)]
struct Group {
    label: &'static str,
    size: usize,
    kind: &'static str,
}

/// Главная таблица: товары по строкам, склады и магазины по столбцам.
pub async fn stock(mut web: Web, body: Bytes) -> Response {
    let cab = match common::enter(&mut web, &body, "stock", ANY_ROLE).await {
        Ok(cab) => cab,
        Err(response) => return response,
    };
    let (user, company_id, get) = (cab.user.clone(), cab.company.id, cab.get.clone());
    let locale = i18n::current();
    let export = sheets::wanted(&get).then_some(locale);
    let _slot = if export.is_some() { super::excel::SLOT.acquire().await.ok() } else { None };
    match web.state.db.run(move |conn| stock_page(conn, &user, company_id, &get, export)).await {
        Ok(Ok(page)) => render(&mut web, &cab, "cabinet/stock.html", page).await,
        Ok(Err(bytes)) => sheets::respond(&web, bytes, "Остатки", "stock", &cab.company.name, locale),
        Err(e) => server_error(&web, e),
    }
}

/// Страница остатков или, при выгрузке (export — язык книги), книга Excel с теми же строками.
fn stock_page(
    conn: &mut PgConnection,
    user: &User,
    company_id: i64,
    get: &Params,
    export: Option<Locale>,
) -> AppResult<Result<Value, Vec<u8>>> {
    use crate::schema::companies_location as places_t;
    // Магазин видит свой остаток первым, остальные начинают со складов.
    let query = access::visible_locations_query(user);
    let query = if user.is_store() {
        query.order((places_t::kind.asc(), places_t::name.asc()))
    } else {
        query.order((places_t::kind.desc(), places_t::name.asc()))
    };
    let visible: Vec<Location> = query.select(Location::as_select()).load(conn)?;
    let mut places: Vec<Location> = visible.iter().filter(|p| p.is_active).cloned().collect();
    let chosen = to_int(get.get("place"));
    // Выбранное место показывается и закрытым (кнопка «Остатки» на его карточке: что ещё надо
    // вывезти), а чужое или неизвестное — пустой таблицей, а не остатками всех мест.
    let picked = visible.iter().find(|p| p.id == chosen);
    let columns: Vec<Location> = match picked {
        Some(place) => vec![place.clone()],
        None if chosen == 0 => places.clone(),
        None => Vec::new(),
    };
    if let Some(place) = picked.filter(|p| !p.is_active) {
        places.push(Location { name: format!("{name} (закрыт)", name = place.name), ..place.clone() });
    }
    let column_ids: Vec<i64> = columns.iter().map(|c| c.id).collect();
    let state = get.get("state").unwrap_or_default().to_string();
    let filtered = || -> ProductQuery {
        let query = company_products(company_id).filter(catalog_product::is_active.eq(true));
        let query = search_products(with_category(query, get), get.get("q"));
        let here = || {
            stock_stock::table
                .filter(stock_stock::product_id.eq(catalog_product::id))
                .filter(stock_stock::location_id.eq_any(column_ids.clone()))
        };
        match state.as_str() {
            "some" => query.filter(diesel::dsl::exists(here().filter(stock_stock::qty.gt(Decimal::ZERO)))),
            "low" => query.filter(diesel::dsl::exists(here().filter(stock::is_low()))),
            "minus" => query.filter(diesel::dsl::exists(here().filter(stock_stock::qty.lt(Decimal::ZERO)))),
            _ => query,
        }
    };
    let count: i64 = filtered().count().get_result(conn)?;
    let pager = Pager::new(count, get.get("page"));
    let (offset, limit) = sheets::window(export.is_some(), &pager);
    let products: Vec<Product> = filtered()
        .order((catalog_product::name.asc(), catalog_product::id.asc()))
        .offset(offset)
        .limit(limit)
        .select(Product::as_select())
        .load(conn)?;
    let mut groups = Vec::new();
    for (kind, label) in [(place_kind::WAREHOUSE, "Склады"), (place_kind::STORE, "Магазины")] {
        let size = columns.iter().filter(|p| p.kind == kind).count();
        if size > 0 {
            groups.push(Group { label, size, kind });
        }
    }
    if let Some(first) = columns.first() {
        groups.sort_by_key(|g| g.kind != first.kind);
    }
    let first_of_kind: HashSet<usize> = groups.iter().filter_map(|g| columns.iter().position(|p| p.kind == g.kind)).collect();
    let product_ids: Vec<i64> = products.iter().map(|p| p.id).collect();
    let cells: HashMap<(i64, i64), Decimal> = stock_stock::table
        .filter(stock_stock::product_id.eq_any(&product_ids))
        .filter(stock_stock::location_id.eq_any(&column_ids))
        .select(Stock::as_select())
        .load(conn)?
        .into_iter()
        .map(|s| ((s.product_id, s.location_id), s.qty))
        .collect();
    // Минимум у места свой, если его там задали, иначе общий из карточки товара.
    let own_minimums: HashMap<(i64, i64), Decimal> = stock_minimum::table
        .filter(stock_minimum::product_id.eq_any(&product_ids))
        .filter(stock_minimum::location_id.eq_any(&column_ids))
        .select((stock_minimum::product_id, stock_minimum::location_id, stock_minimum::qty))
        .load::<(i64, i64, Decimal)>(conn)?
        .into_iter()
        .map(|(product, place, qty)| ((product, place), qty))
        .collect();
    let rows: Vec<StockRow> = products
        .iter()
        .map(|product| {
            let values: Vec<Option<Decimal>> = columns.iter().map(|place| cells.get(&(product.id, place.id)).copied()).collect();
            let total = values.iter().flatten().filter(|v| !v.is_zero()).copied().sum();
            StockRow {
                product: ProductBrief::from(product),
                cells: values
                    .iter()
                    .enumerate()
                    .map(|(i, value)| {
                        let minimum = own_minimums.get(&(product.id, columns[i].id)).copied().unwrap_or(product.min_stock);
                        Cell {
                            qty: *value,
                            shown: value.is_some_and(|v| !v.is_zero()),
                            edge: first_of_kind.contains(&i),
                            minus: value.is_some_and(|v| v < Decimal::ZERO),
                            low: value.is_some_and(|v| v >= Decimal::ZERO && minimum > Decimal::ZERO && v <= minimum),
                        }
                    })
                    .collect(),
                total,
            }
        })
        .collect();
    if let Some(locale) = export {
        // Столбцы мест — как на странице: сначала склады (у магазина — он сам), потом магазины.
        let mut table = Table::new(locale, "Остатки")
            .col("Код", 9.0, Kind::Qty)
            .col("Товар", 36.0, Kind::Text)
            .col("Артикул", 14.0, Kind::Text)
            .col("Единица", 9.0, Kind::Text)
            .col("Всего", 12.0, Kind::Qty);
        for place in &columns {
            table = table.col_named(&place.name, 16.0_f64.max(place.name.chars().count() as f64 + 2.0).min(30.0), Kind::Qty);
        }
        for (product, row) in products.iter().zip(&rows) {
            let unit = table.t(product.unit_label()).into_owned();
            let mut cells: Vec<V> =
                vec![product.id.into(), product.name.as_str().into(), product.sku.as_str().into(), unit.into(), row.total.into()];
            cells.extend(row.cells.iter().map(|cell| V::from(cell.qty.filter(|q| !q.is_zero()))));
            table.push(cells);
        }
        return Ok(Err(sheets::book(&[table])?));
    }
    let column_views: Vec<Column> = columns
        .iter()
        .enumerate()
        .map(|(i, p)| Column { id: p.id, name: p.name.clone(), edge: i == 0 || columns[i - 1].kind != p.kind })
        .collect();
    let categories = categories(conn, company_id)?;
    Ok(Ok(minijinja::context! {
        places => common::places_value(&places),
        columns => Value::from(Serde(&column_views)),
        groups => Value::from(Serde(&groups)),
        rows => Value::from(Serde(&rows)),
        page => Value::from(Serde(&pager.page(Vec::<()>::new()))),
        chosen => chosen,
        missing => chosen != 0 && picked.is_none(),
        categories => categories_value(&categories),
    }))
}

// --- Движение товаров ----------------------------------------------------------

#[derive(Serialize)]
struct FlowRow {
    product: ProductBrief,
    received: Decimal,
    shipped: Decimal,
    in_warehouses: Decimal,
    in_transit: Decimal,
    in_stores: Decimal,
    sold: reports::Sold,
}

/// Сколько пришло, сколько отправлено в магазины, сколько осталось и продано.
pub async fn goods(mut web: Web, body: Bytes) -> Response {
    let cab = match common::enter(&mut web, &body, "goods", ANY_ROLE).await {
        Ok(cab) => cab,
        Err(response) => return response,
    };
    let (user, company_id, get) = (cab.user.clone(), cab.company.id, cab.get.clone());
    let (period, days) = period_from(&cab.get, 30);
    let csv = cab.get.get("format") == Some("csv");
    let (xlsx, locale) = (sheets::wanted(&cab.get), i18n::current());
    let _slot = if xlsx { super::excel::SLOT.acquire().await.ok() } else { None };
    let loaded = web
        .state
        .db
        .run(move |conn| {
            let places = access::visible_locations(conn, &user)?;
            let warehouses: Vec<Location> = places.iter().filter(|p| p.is_warehouse()).cloned().collect();
            let stores: Vec<Location> = places.iter().filter(|p| p.is_store()).cloned().collect();
            let filtered = || search_products(with_category(company_products(company_id), &get), get.get("q"));
            let order = (catalog_product::name.asc(), catalog_product::id.asc());
            if csv {
                let products: Vec<Product> = filtered().order(order).select(Product::as_select()).load(conn)?;
                let rows = reports::goods_flow(conn, &products, &warehouses, &stores, &period)?;
                return Ok(Err(Download::Csv(goods_csv(&user, &rows, i18n::current()))));
            }
            if xlsx {
                let products: Vec<Product> =
                    filtered().order(order).limit(sheets::LIMIT + 1).select(Product::as_select()).load(conn)?;
                let rows = reports::goods_flow(conn, &products, &warehouses, &stores, &period)?;
                return Ok(Err(Download::Xlsx(goods_book(&user, &rows, locale)?)));
            }
            let count: i64 = filtered().count().get_result(conn)?;
            let pager = Pager::new(count, get.get("page"));
            let products: Vec<Product> = filtered()
                .order(order)
                .offset(pager.offset())
                .limit(common::PAGE_SIZE)
                .select(Product::as_select())
                .load(conn)?;
            let rows: Vec<FlowRow> = reports::goods_flow(conn, &products, &warehouses, &stores, &period)?
                .into_iter()
                .map(|row| FlowRow {
                    product: ProductBrief::from(&row.product),
                    received: row.received,
                    shipped: row.shipped,
                    in_warehouses: row.in_warehouses,
                    in_transit: row.in_transit,
                    in_stores: row.in_stores,
                    sold: row.sold,
                })
                .collect();
            let categories = categories(conn, company_id)?;
            Ok(Ok(minijinja::context! {
                rows => Value::from(Serde(&rows)),
                page => Value::from(Serde(&pager.page(Vec::<()>::new()))),
                categories => categories_value(&categories),
            }))
        })
        .await;
    match loaded {
        Ok(Ok(page)) => {
            let page = minijinja::context! { period => period_value(&period), days => days, ..page };
            render(&mut web, &cab, "cabinet/goods.html", page).await
        }
        Ok(Err(Download::Csv(text))) => csv_response(&web, &period, text),
        Ok(Err(Download::Xlsx(bytes))) => sheets::respond(&web, bytes, "Движение товаров", "goods", &cab.company.name, locale),
        Err(e) => server_error(&web, e),
    }
}

/// Файл вместо страницы: CSV (прежняя ссылка) или книга Excel.
enum Download {
    Csv(String),
    Xlsx(Vec<u8>),
}

/// Движение товаров в Excel: те же столбцы, что в CSV, числами.
fn goods_book(user: &User, rows: &[reports::GoodsRow], locale: Locale) -> AppResult<Vec<u8>> {
    let mut table = Table::new(locale, "Движение товаров").col("Товар", 36.0, Kind::Text).col("Артикул", 14.0, Kind::Text).col(
        "Единица",
        9.0,
        Kind::Text,
    );
    if !user.is_store() {
        table = table.col("Пришло на склады за период", 16.0, Kind::Qty);
    }
    for title in [
        "Отгружено в магазины за период",
        "На складах сейчас",
        "В пути сейчас",
        "В магазинах сейчас",
        "Продано сегодня",
        "Продано за 7 дней",
        "Продано за 30 дней",
        "Продано за период",
    ] {
        table = table.col(title, 16.0, Kind::Qty);
    }
    for row in rows {
        let unit = table.t(row.product.unit_label()).into_owned();
        let mut cells: Vec<V> = vec![row.product.name.as_str().into(), row.product.sku.as_str().into(), unit.into()];
        if !user.is_store() {
            cells.push(row.received.into());
        }
        for value in [
            row.shipped,
            row.in_warehouses,
            row.in_transit,
            row.in_stores,
            row.sold.day,
            row.sold.week,
            row.sold.month,
            row.sold.period,
        ] {
            cells.push(value.into());
        }
        table.push(cells);
    }
    sheets::book(&[table])
}

/// Число для Excel: без лишних нулей, с запятой; ноль любой точности — «0».
fn csv_number(value: Decimal) -> String {
    if value.is_zero() { "0".into() } else { crate::num::fmt(value).replace('.', ",") }
}

fn goods_csv(user: &User, rows: &[reports::GoodsRow], locale: Locale) -> String {
    let mut out = String::from("\u{feff}");
    let mut header: Vec<String> = ["Товар", "Артикул", "Ед."].iter().map(|title| i18n::t(locale, title).to_string()).collect();
    if !user.is_store() {
        header.push(i18n::t(locale, "Пришло на склады за период").into());
    }
    for title in [
        "Отгружено в магазины за период",
        "На складах сейчас",
        "В пути сейчас",
        "В магазинах сейчас",
        "Продано сегодня",
        "Продано за 7 дней",
        "Продано за 30 дней",
        "Продано за период",
    ] {
        header.push(i18n::t(locale, title).into());
    }
    out.push_str(&pyfmt::csv_row(&header));
    for row in rows {
        let mut cells = vec![
            pyfmt::csv_text(&row.product.name),
            pyfmt::csv_text(&row.product.sku),
            i18n::t(locale, row.product.unit_label()).to_string(),
        ];
        if !user.is_store() {
            cells.push(csv_number(row.received));
        }
        for value in [
            row.shipped,
            row.in_warehouses,
            row.in_transit,
            row.in_stores,
            row.sold.day,
            row.sold.week,
            row.sold.month,
            row.sold.period,
        ] {
            cells.push(csv_number(value));
        }
        out.push_str(&pyfmt::csv_row(&cells));
    }
    out
}

fn csv_response(web: &Web, period: &Period, text: String) -> Response {
    let mut response = web.finish(text);
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("text/csv; charset=utf-8"));
    if let Ok(value) = HeaderValue::from_str(&format!("attachment; filename=\"ombor-{}-{}.csv\"", period.first, period.last)) {
        headers.insert(header::CONTENT_DISPOSITION, value);
    }
    response
}

// --- Каталог -------------------------------------------------------------------

#[derive(Serialize)]
struct ProductRow {
    id: i64,
    name: String,
    unit: &'static str,
    sku: String,
    category: String,
    barcodes: Vec<String>,
    cost_price: Decimal,
    sale_price: Decimal,
}

/// Список товаров с поиском, категорией и снятыми с продажи.
pub async fn products(mut web: Web, body: Bytes) -> Response {
    let cab = match common::enter(&mut web, &body, "products", &[role::COMPANY, role::WAREHOUSE]).await {
        Ok(cab) => cab,
        Err(response) => return response,
    };
    let (company_id, get) = (cab.company.id, cab.get.clone());
    let loaded = web
        .state
        .db
        .run(move |conn| {
            let active = get.get("state") != Some("off");
            let filtered = || {
                let query = with_category(company_products(company_id), &get).filter(catalog_product::is_active.eq(active));
                search_products(query, get.get("q"))
            };
            let count: i64 = filtered().count().get_result(conn)?;
            let pager = Pager::new(count, get.get("page"));
            let items: Vec<Product> = filtered()
                .order((catalog_product::name.asc(), catalog_product::id.asc()))
                .offset(pager.offset())
                .limit(common::PAGE_SIZE)
                .select(Product::as_select())
                .load(conn)?;
            let ids: Vec<i64> = items.iter().map(|p| p.id).collect();
            let mut codes: HashMap<i64, Vec<String>> = HashMap::new();
            let barcodes: Vec<(i64, String)> = catalog_barcode::table
                .filter(catalog_barcode::product_id.eq_any(&ids))
                .order(catalog_barcode::id.asc())
                .select((catalog_barcode::product_id, catalog_barcode::code))
                .load(conn)?;
            for (product_id, code) in barcodes {
                codes.entry(product_id).or_default().push(code);
            }
            let categories = categories(conn, company_id)?;
            let names: HashMap<i64, String> = categories.iter().map(|c| (c.id, c.name.clone())).collect();
            let rows: Vec<ProductRow> = items
                .into_iter()
                .map(|p| ProductRow {
                    id: p.id,
                    unit: p.unit_label(),
                    category: p.category_id.and_then(|id| names.get(&id).cloned()).unwrap_or_default(),
                    barcodes: codes.remove(&p.id).unwrap_or_default(),
                    cost_price: p.cost_price,
                    sale_price: p.sale_price,
                    name: p.name,
                    sku: p.sku,
                })
                .collect();
            Ok(minijinja::context! {
                page => Value::from(Serde(&pager.page(rows))),
                categories => categories_value(&categories),
            })
        })
        .await;
    match loaded {
        Ok(page) => render(&mut web, &cab, "cabinet/products.html", page).await,
        Err(e) => server_error(&web, e),
    }
}

/// Новый товар.
pub async fn product_new(web: Web, body: Bytes) -> Response {
    product_page(web, body, None).await
}

/// Карточка товара.
pub async fn product_edit(web: Web, axum::extract::Path(pk): axum::extract::Path<String>, body: Bytes) -> Response {
    match common::pk(&pk) {
        Some(pk) => product_page(web, body, Some(pk)).await,
        None => not_found(&web),
    }
}

/// Товар, каким его показывает страница: после неудачной проверки поля, прошедшие её,
/// уже стоят в нём (construct_instance в Django).
#[derive(Serialize)]
struct ProductView {
    pk: Option<i64>,
    name: String,
    mxik: String,
    unit: &'static str,
}

#[derive(Serialize)]
struct PlaceStock {
    location: String,
    qty: Decimal,
}

#[derive(Serialize)]
struct JournalRow {
    happened_at: Moment,
    kind: &'static str,
    location: String,
    delta: Decimal,
    positive: bool,
    balance: Decimal,
}

/// Что сохранить: проверенные значения формы.
pub(super) struct ProductData {
    pub(super) name: String,
    pub(super) sku: String,
    pub(super) unit: String,
    pub(super) sale_price: Decimal,
    pub(super) cost_price: Decimal,
    pub(super) min_stock: Decimal,
    pub(super) mxik: String,
    pub(super) package_code: String,
    pub(super) vat_percent: i16,
    pub(super) is_marked: bool,
    pub(super) is_active: bool,
    pub(super) category_name: String,
    pub(super) codes: Vec<String>,
}

fn text(value: &str) -> Data {
    Data::Text(Some(value.to_string()))
}

pub(super) fn product_form(product: Option<&Product>, category: Option<String>, codes: &[String]) -> Form {
    let units: Vec<(String, String)> = unit::ALL.iter().map(|(code, label)| (code.to_string(), label.to_string())).collect();
    let vats = vec![("0".to_string(), "Без НДС".to_string()), ("12".to_string(), "12%".to_string())];
    // Новый товар: значения по умолчанию модели (Decimal("0") печатается как «0»).
    let (name, sku, unit_code, sale, cost, min, mxik, package, vat, marked) = match product {
        Some(p) => (
            p.name.clone(),
            p.sku.clone(),
            p.unit.clone(),
            p.sale_price.to_string(),
            p.cost_price.to_string(),
            p.min_stock.to_string(),
            p.mxik.clone(),
            p.package_code.clone(),
            p.vat_percent.to_string(),
            p.is_marked,
        ),
        None => (
            String::new(),
            String::new(),
            unit::PCS.to_string(),
            "0".into(),
            "0".into(),
            "0".into(),
            String::new(),
            String::new(),
            "0".into(),
            false,
        ),
    };
    let mut fields = vec![
        Field::new("name", "Название", Widget::Input("text")).max_length(250).initial(text(&name)),
        Field::new("sku", "Артикул", Widget::Input("text")).optional().max_length(60).initial(text(&sku)),
        Field::new("unit", "Единица", Widget::Select(units)).initial(text(&unit_code)),
        Field::new("sale_price", "Цена продажи", Widget::Input("number"))
            .attr("step", "0.01")
            .attr("min", "0")
            .initial(text(&sale)),
        Field::new("cost_price", "Закупочная цена", Widget::Input("number"))
            .help("Обновляется при каждом приходе.")
            .attr("step", "0.01")
            .attr("min", "0")
            .initial(text(&cost)),
        Field::new("min_stock", "Минимальный остаток", Widget::Input("number"))
            .help(
                "Останется столько или меньше — товар попадёт в «Заканчивается». Магазин и склад могут задать свой в программе.",
            )
            .attr("step", "0.001")
            .attr("min", "0")
            .initial(text(&min)),
        Field::new("mxik", "ИКПУ (MXIK)", Widget::Input("text"))
            .optional()
            .max_length(17)
            .attr("inputmode", "numeric")
            .initial(text(&mxik)),
        Field::new("package_code", "Код упаковки", Widget::Input("text")).optional().max_length(20).initial(text(&package)),
        Field::new("vat_percent", "НДС", Widget::Select(vats)).initial(text(&vat)),
        Field::new("is_marked", "Маркированный товар", Widget::Checkbox).optional().initial(Data::Flag(marked)),
    ];
    if let Some(p) = product {
        fields.push(Field::new("is_active", "Продаётся", Widget::Checkbox).optional().initial(Data::Flag(p.is_active)));
    }
    fields.push(
        Field::new("category_name", "Категория", Widget::Input("text"))
            .optional()
            .help("Новая категория создастся сама.")
            .attr("list", "categories")
            .attr("autocomplete", "off")
            .max_length(120)
            .initial(Data::Text(category)),
    );
    fields.push(
        Field::new("barcode_list", "Штрихкоды", Widget::Textarea)
            .optional()
            .help("По одному в строке. Можно сканировать прямо сюда.")
            .attr("cols", "40")
            .attr("rows", "2")
            .initial(if product.is_some() { text(&codes.join("\n")) } else { Data::Text(None) }),
    );
    Form::new(fields)
}

/// MinValueValidator(0) модели: после проверки формы, только у прошедших её полей.
fn not_negative(form: &mut Form, name: &str, value: Option<Decimal>) -> Option<Decimal> {
    let value = value?;
    if value < Decimal::ZERO {
        form.field(name).error("Убедитесь, что это значение больше либо равно 0.");
        return None;
    }
    Some(value)
}

/// Значения, которые форма приняла до проверок модели: Django уже записал их в товар
/// (construct_instance), и страница с ошибками показывает их.
#[derive(Default)]
pub(super) struct Accepted {
    name: Option<String>,
    mxik: Option<String>,
    unit: Option<String>,
}

/// Проверка формы товара: поля, штрихкоды, затем правила модели и уникальность артикула.
pub(super) fn clean_product(
    conn: &mut PgConnection,
    form: &mut Form,
    company_id: i64,
    product_id: Option<i64>,
    accepted: &mut Accepted,
) -> AppResult<Option<ProductData>> {
    let name = form.field("name").clean_text(Some(250), true);
    let sku = form.field("sku").clean_text(Some(60), true);
    let unit_code = form.field("unit").clean_choice();
    let sale = form.field("sale_price").clean_decimal(2);
    let cost = form.field("cost_price").clean_decimal(2);
    let min = form.field("min_stock").clean_decimal(3);
    let mxik = form.field("mxik").clean_text(Some(17), true);
    let package = form.field("package_code").clean_text(Some(20), true);
    let vat = form.field("vat_percent").clean_choice();
    let is_marked = form.field("is_marked").flag();
    let is_active = form.get("is_active").map(|f| f.flag()).unwrap_or(true);
    let category_name = form.field("category_name").clean_text(Some(120), true);
    let barcode_text = form.field("barcode_list").clean_text(None, true);
    *accepted = Accepted { name: name.clone(), mxik: mxik.clone(), unit: unit_code.clone() };
    let mut codes: Option<Vec<String>> = None;
    if let Some(raw) = barcode_text {
        let mut list: Vec<String> = Vec::new();
        for code in raw.split(py::is_space).filter(|c| !c.is_empty()) {
            if !list.iter().any(|c| c == code) {
                list.push(code.to_string());
            }
        }
        if let Some(long) = list.iter().find(|code| code.chars().count() > 64) {
            form.field("barcode_list").error(format!("Слишком длинный штрихкод: {code}…", code = py::cut(long, 20)));
        } else if list.is_empty() {
            // Без штрихкодов искать занятые незачем: загрузка из Excel проверяет так тысячи строк.
            codes = Some(list);
        } else {
            let mut taken = catalog_barcode::table
                .inner_join(catalog_product::table)
                .filter(catalog_barcode::company_id.eq(company_id))
                .filter(catalog_barcode::code.eq_any(&list))
                .into_boxed();
            if let Some(id) = product_id {
                taken = taken.filter(catalog_barcode::product_id.ne(id));
            }
            let found: Option<(String, String)> = taken
                .order(catalog_barcode::id.asc())
                .select((catalog_barcode::code, catalog_product::name))
                .first(conn)
                .optional()?;
            match found {
                Some((code, owner)) => form.field("barcode_list").error(format!("Штрихкод {code} уже у товара «{owner}».")),
                None => codes = Some(list),
            }
        }
    }
    // Правила модели (Model.full_clean) для полей, которые форма приняла.
    let sale = not_negative(form, "sale_price", sale);
    let cost = not_negative(form, "cost_price", cost);
    let min = not_negative(form, "min_stock", min);
    let mxik = match mxik {
        Some(value) if !value.is_empty() && !(value.chars().count() == 17 && value.bytes().all(|b| b.is_ascii_digit())) => {
            form.field("mxik").error("ИКПУ состоит из 17 цифр.");
            None
        }
        other => other,
    };
    if let Some(sku) = sku.as_deref().filter(|s| !s.is_empty()) {
        let mut same = catalog_product::table
            .filter(catalog_product::company_id.eq(company_id))
            .filter(catalog_product::sku.eq(sku))
            .into_boxed();
        if let Some(id) = product_id {
            same = same.filter(catalog_product::id.ne(id));
        }
        if diesel::select(diesel::dsl::exists(same)).get_result::<bool>(conn)? {
            form.non_field_errors.push("Такой артикул уже есть.".into());
        }
    }
    if form.has_errors() {
        return Ok(None);
    }
    let (Some(name), Some(sku), Some(unit_code), Some(sale), Some(cost), Some(min), Some(mxik), Some(package), Some(vat)) =
        (name, sku, unit_code, sale, cost, min, mxik, package, vat)
    else {
        return Ok(None);
    };
    Ok(Some(ProductData {
        name,
        sku,
        unit: unit_code,
        sale_price: crate::num::quantize(sale, 2),
        cost_price: crate::num::quantize(cost, 2),
        min_stock: crate::num::quantize(min, 3),
        mxik,
        package_code: package,
        vat_percent: vat.parse().unwrap_or(0),
        is_marked,
        is_active,
        category_name: category_name.unwrap_or_default(),
        codes: codes.unwrap_or_default(),
    }))
}

/// Category.objects.get_or_create(company, name).
pub(super) fn category_id(conn: &mut PgConnection, company_id: i64, name: &str) -> AppResult<i64> {
    diesel::insert_into(catalog_category::table)
        .values((catalog_category::company_id.eq(company_id), catalog_category::name.eq(name)))
        .on_conflict_do_nothing()
        .execute(conn)?;
    Ok(catalog_category::table
        .filter(catalog_category::company_id.eq(company_id))
        .filter(catalog_category::name.eq(name))
        .select(catalog_category::id)
        .first(conn)?)
}

/// ProductForm.save(): категория, товар, штрихкоды. Каждое сохранение товара и удаление
/// штрихкода сообщает кассам об изменении каталога (post_save и post_delete в Django).
fn save_product(conn: &mut PgConnection, company_id: i64, product_id: Option<i64>, data: &ProductData) -> AppResult<Product> {
    conn.transaction(|conn| {
        let category =
            if data.category_name.is_empty() { None } else { Some(category_id(conn, company_id, &data.category_name)?) };
        let (product, removed) = write_product(conn, company_id, product_id, data, category)?;
        for _ in 0..=removed {
            events::notify_catalog(conn, company_id)?;
        }
        Ok(product)
    })
}

/// Запись товара и его штрихкодов без событий: загрузка из Excel пишет так сотни товаров
/// и сообщает кассам один раз. Возвращает товар и число удалённых штрихкодов. Новый товар
/// из формы всегда продаётся (поля «Продаётся» у неё нет), из Excel — как в файле.
pub(super) fn write_product(
    conn: &mut PgConnection,
    company_id: i64,
    product_id: Option<i64>,
    data: &ProductData,
    category: Option<i64>,
) -> AppResult<(Product, usize)> {
    let now = time::now();
    let product: Product = match product_id {
        Some(id) => diesel::update(catalog_product::table.find(id))
            .set((
                catalog_product::name.eq(&data.name),
                catalog_product::sku.eq(&data.sku),
                catalog_product::unit.eq(&data.unit),
                catalog_product::sale_price.eq(data.sale_price),
                catalog_product::cost_price.eq(data.cost_price),
                catalog_product::min_stock.eq(data.min_stock),
                catalog_product::mxik.eq(&data.mxik),
                catalog_product::package_code.eq(&data.package_code),
                catalog_product::vat_percent.eq(data.vat_percent),
                catalog_product::is_marked.eq(data.is_marked),
                catalog_product::is_active.eq(data.is_active),
                catalog_product::category_id.eq(category),
                catalog_product::updated_at.eq(now),
            ))
            .returning(Product::as_returning())
            .get_result(conn)?,
        None => diesel::insert_into(catalog_product::table)
            .values((
                catalog_product::company_id.eq(company_id),
                catalog_product::name.eq(&data.name),
                catalog_product::sku.eq(&data.sku),
                catalog_product::unit.eq(&data.unit),
                catalog_product::sale_price.eq(data.sale_price),
                catalog_product::cost_price.eq(data.cost_price),
                catalog_product::min_stock.eq(data.min_stock),
                catalog_product::mxik.eq(&data.mxik),
                catalog_product::package_code.eq(&data.package_code),
                catalog_product::vat_percent.eq(data.vat_percent),
                catalog_product::is_marked.eq(data.is_marked),
                catalog_product::is_active.eq(data.is_active),
                catalog_product::category_id.eq(category),
                catalog_product::created_at.eq(now),
                catalog_product::updated_at.eq(now),
            ))
            .returning(Product::as_returning())
            .get_result(conn)?,
    };
    // У нового товара штрихкодов ещё нет: удалять и сверять нечего.
    let (removed, have): (Vec<i64>, Vec<String>) = if product_id.is_some() {
        let removed = diesel::delete(
            catalog_barcode::table
                .filter(catalog_barcode::product_id.eq(product.id))
                .filter(diesel::dsl::not(catalog_barcode::code.eq_any(&data.codes))),
        )
        .returning(catalog_barcode::id)
        .get_results(conn)?;
        let have =
            catalog_barcode::table.filter(catalog_barcode::product_id.eq(product.id)).select(catalog_barcode::code).load(conn)?;
        (removed, have)
    } else {
        (Vec::new(), Vec::new())
    };
    let new: Vec<_> = data
        .codes
        .iter()
        .filter(|code| !have.contains(code))
        .map(|code| {
            (
                catalog_barcode::company_id.eq(company_id),
                catalog_barcode::product_id.eq(product.id),
                catalog_barcode::code.eq(code),
            )
        })
        .collect();
    if !new.is_empty() {
        diesel::insert_into(catalog_barcode::table).values(&new).execute(conn)?;
    }
    Ok((product, removed.len()))
}

/// Карточка товара: форма, где лежит и последние движения.
async fn product_page(mut web: Web, body: Bytes, pk: Option<i64>) -> Response {
    let name = if pk.is_some() { "products_edit" } else { "products_new" };
    let cab = match common::enter(&mut web, &body, name, &[role::COMPANY, role::WAREHOUSE]).await {
        Ok(cab) => cab,
        Err(response) => return response,
    };
    let company_id = cab.company.id;
    let post = cab.post.clone();
    let is_post = cab.is_post;
    let user = cab.user.clone();
    let outcome = web.state.db.run(move |conn| product_work(conn, &user, company_id, pk, is_post, &post)).await;
    match outcome {
        Ok(ProductOutcome::Missing) => not_found(&web),
        Ok(ProductOutcome::Saved(name)) => {
            say(&mut web, "success", format!("Товар «{name}» сохранён.")).await;
            if cab.post.contains("more") { found(&web, "/products/new/") } else { found(&web, "/products/") }
        }
        Ok(ProductOutcome::Page(page)) => render(&mut web, &cab, "cabinet/product_edit.html", page).await,
        Err(e) => server_error(&web, e),
    }
}

enum ProductOutcome {
    Missing,
    /// Название сохранённого товара для сообщения.
    Saved(String),
    Page(Value),
}

fn product_work(
    conn: &mut PgConnection,
    user: &User,
    company_id: i64,
    pk: Option<i64>,
    is_post: bool,
    post: &Params,
) -> AppResult<ProductOutcome> {
    let product: Option<Product> = match pk {
        Some(id) => {
            let found: Option<Product> = catalog_product::table
                .filter(catalog_product::id.eq(id))
                .filter(catalog_product::company_id.eq(company_id))
                .select(Product::as_select())
                .first(conn)
                .optional()?;
            match found {
                Some(product) => Some(product),
                None => return Ok(ProductOutcome::Missing),
            }
        }
        None => None,
    };
    let category = match product.as_ref().and_then(|p| p.category_id) {
        Some(id) => catalog_category::table.find(id).select(catalog_category::name).first::<String>(conn).optional()?,
        None => None,
    };
    let codes: Vec<String> = match &product {
        Some(p) => catalog_barcode::table
            .filter(catalog_barcode::product_id.eq(p.id))
            .order(catalog_barcode::id.asc())
            .select(catalog_barcode::code)
            .load(conn)?,
        None => Vec::new(),
    };
    let initial_category = if product.is_some() { Some(category.unwrap_or_default()) } else { None };
    let mut form = product_form(product.as_ref(), initial_category, &codes);
    // ProductForm(request.POST or None)
    if !post.is_empty() {
        form.bind(post);
    }
    let mut shown = ProductView {
        pk: product.as_ref().map(|p| p.id),
        name: product.as_ref().map(|p| p.name.clone()).unwrap_or_default(),
        mxik: product.as_ref().map(|p| p.mxik.clone()).unwrap_or_default(),
        unit: product.as_ref().map(|p| p.unit_label()).unwrap_or(unit::label(unit::PCS)),
    };
    if is_post && form.bound {
        let mut accepted = Accepted::default();
        match clean_product(conn, &mut form, company_id, product.as_ref().map(|p| p.id), &mut accepted)? {
            Some(data) => match save_product(conn, company_id, product.as_ref().map(|p| p.id), &data) {
                Ok(saved) => return Ok(ProductOutcome::Saved(saved.name)),
                Err(AppError::Db(e)) if db::is_unique_violation(&e) => {
                    // Тот же артикул или штрихкод только что сохранил соседний запрос: повторная
                    // проверка найдёт его и покажет обычный текст ошибки.
                    let mut retry = product_form(product.as_ref(), None, &codes);
                    retry.bind(post);
                    let mut ignored = Accepted::default();
                    clean_product(conn, &mut retry, company_id, product.as_ref().map(|p| p.id), &mut ignored)?;
                    if !retry.has_errors() {
                        return Err(AppError::Db(e));
                    }
                    form = retry;
                }
                Err(e) => return Err(e),
            },
            None => {
                if let Some(name) = accepted.name {
                    shown.name = name;
                }
                if let Some(mxik) = accepted.mxik {
                    shown.mxik = mxik;
                }
                if let Some(code) = accepted.unit {
                    shown.unit = unit::label(&code);
                }
            }
        }
    }
    let categories = categories(conn, company_id)?;
    let names: Vec<String> = categories.iter().map(|c| c.name.clone()).collect();
    let mut page = minijinja::context! {
        form => form.value(),
        product => Value::from(Serde(&shown)),
        categories => Value::from(names),
    };
    if let Some(product) = &product {
        let places: Vec<i64> = access::own_locations(conn, user)?.iter().map(|p| p.id).collect();
        let stock: Vec<(Stock, Location)> = stock_stock::table
            .inner_join(companies_location::table)
            .filter(stock_stock::product_id.eq(product.id))
            .filter(stock_stock::location_id.eq_any(&places))
            .order(stock_stock::id.asc())
            .select((Stock::as_select(), Location::as_select()))
            .load(conn)?;
        let stock: Vec<PlaceStock> = stock.into_iter().map(|(s, l)| PlaceStock { location: l.name, qty: s.qty }).collect();
        let journal: Vec<(Movement, Location)> = stock_movement::table
            .inner_join(companies_location::table)
            .filter(stock_movement::product_id.eq(product.id))
            .filter(stock_movement::location_id.eq_any(&places))
            .order(stock_movement::id.desc())
            .limit(50)
            .select((Movement::as_select(), Location::as_select()))
            .load(conn)?;
        let journal: Vec<JournalRow> = journal
            .into_iter()
            .map(|(m, l)| JournalRow {
                happened_at: m.happened_at,
                kind: movement_kind::label(&m.kind),
                location: l.name,
                positive: m.delta > Decimal::ZERO,
                delta: m.delta,
                balance: m.balance,
            })
            .collect();
        page = minijinja::context! {
            stock => Value::from(Serde(&stock)),
            journal => Value::from(Serde(&journal)),
            ..page
        };
    }
    Ok(ProductOutcome::Page(page))
}

// --- Поиск товара для строк документа --------------------------------------------

/// Поиск товара для строк документа. place показывает остаток в выбранном месте.
pub async fn lookup(mut web: Web, body: Bytes) -> Response {
    let cab = match common::enter(&mut web, &body, "lookup", ANY_ROLE).await {
        Ok(cab) => cab,
        Err(response) => return response,
    };
    let (user, company_id, get) = (cab.user.clone(), cab.company.id, cab.get.clone());
    let loaded = web.state.db.run(move |conn| lookup_json(conn, &user, company_id, &get)).await;
    match loaded {
        Ok(json) => {
            let mut response = web.finish(json);
            response.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
            response
        }
        Err(e) => server_error(&web, e),
    }
}

fn lookup_json(conn: &mut PgConnection, user: &User, company_id: i64, get: &Params) -> AppResult<String> {
    let text = py::strip(get.get("q").unwrap_or_default()).to_string();
    let base = || company_products(company_id).filter(catalog_product::is_active.eq(true));
    let order = (catalog_product::name.asc(), catalog_product::id.asc());
    let ids: Vec<i64> =
        get.get("ids").unwrap_or_default().split(',').filter(|x| !x.is_empty()).map(|x| to_int(Some(x))).take(500).collect();
    let found: Vec<Product> = if !ids.is_empty() {
        base().filter(catalog_product::id.eq_any(ids)).order(order).select(Product::as_select()).load(conn)?
    } else {
        let exact = || {
            let by_code = catalog_barcode::table
                .filter(catalog_barcode::product_id.eq(catalog_product::id))
                .filter(catalog_barcode::code.eq(text.clone()));
            base().filter(diesel::dsl::exists(by_code).or(upper(catalog_product::sku).eq(upper(text.clone()))))
        };
        let use_exact = !text.is_empty() && diesel::select(diesel::dsl::exists(exact())).get_result::<bool>(conn)?;
        let query = if use_exact { exact() } else { search_products(base(), Some(&text)) };
        query.order(order).limit(12).select(Product::as_select()).load(conn)?
    };
    let products = editor_products(conn, user, &found, to_int(get.get("place")))?;
    Ok(pyfmt::json_dumps(&json!({ "products": products }), false))
}

/// Товары для редактора строк документа: название, единица, цена закупки и остаток на месте
/// place_id (если оно видно пользователю). Общая для поиска и загрузки строк из Excel.
pub(super) fn editor_products(
    conn: &mut PgConnection,
    user: &User,
    found: &[Product],
    place_id: i64,
) -> AppResult<Vec<serde_json::Value>> {
    let place: Option<Location> = access::visible_locations_query(user)
        .filter(companies_location::id.eq(place_id))
        .select(Location::as_select())
        .first(conn)
        .optional()?;
    let amounts: HashMap<i64, Decimal> = match &place {
        Some(place) => stock_stock::table
            .filter(stock_stock::location_id.eq(place.id))
            .filter(stock_stock::product_id.eq_any(found.iter().map(|p| p.id).collect::<Vec<_>>()))
            .select((stock_stock::product_id, stock_stock::qty))
            .load::<(i64, Decimal)>(conn)?
            .into_iter()
            .collect(),
        None => HashMap::new(),
    };
    let products: Vec<serde_json::Value> = found
        .iter()
        .map(|p| {
            // f"{amounts.get(p.pk, 0):f}": у товара без строки остатка Python печатает 0 как «0.000000».
            let stock = place.as_ref().map(|_| amounts.get(&p.id).map(|q| q.to_string()).unwrap_or_else(|| "0.000000".into()));
            json!({
                "id": p.id,
                "name": p.name,
                "sku": p.sku,
                "unit": i18n::tr(p.unit_label()),
                "whole": p.whole_only(),
                "cost": if user.is_store() { String::new() } else { crate::num::fmt(p.cost_price) },
                "stock": stock,
            })
        })
        .collect();
    Ok(products)
}
