//! Документы: приход, перемещения, списания и пересчёт (views/docs.py).

use std::collections::HashMap;

use axum::body::Bytes;
use axum::extract::Path;
use axum::response::Response;
use diesel::pg::Pg;
use diesel::prelude::*;
use minijinja::Value;
use minijinja::value::Serde;
use rust_decimal::Decimal;
use serde::Serialize;
use serde_json::json;

use super::common::{
    self, ANY_ROLE, Cab, Pager, Params, found, json_script, not_allowed, not_found, path, pick, places_value, posted_lines,
    render, say, server_error, to_int,
};
use super::filters::group;
use super::home::{transfer_rows, user_names};
use super::sheets::{self, Kind, Table, V};
use crate::domain::access::{self, can_act_for};
use crate::domain::stock::{self as services, Problems, Quantities};
use crate::error::{AppError, AppResult};
use crate::i18n::{self, Locale};
use crate::models::{
    Adjustment, AdjustmentItem, Location, Product, Receipt, ReceiptItem, Supplier, Transfer, TransferItem, User, adjustment_kind,
    role, transfer_problem, transfer_settled, transfer_status,
};
use crate::schema::{
    catalog_product, companies_location, companies_location_warehouses as links, stock_adjustment, stock_adjustmentitem,
    stock_receipt, stock_receiptitem, stock_stock, stock_supplier, stock_transfer, stock_transferitem,
};
use crate::time::Moment;
use crate::web::Web;

/// Результат работы с базой: страница или перенаправление после успешного действия.
enum Outcome {
    Page(Value),
    Missing,
    Done {
        message: String,
        to: String,
    },
    Failed {
        message: String,
        to: String,
    },
    /// «Скачать в Excel»: книга, ключ названия раздела и латиница для имени файла.
    File {
        bytes: Vec<u8>,
        title: &'static str,
        slug: &'static str,
    },
}

async fn finish(web: &mut Web, cab: &Cab, template: &str, outcome: AppResult<Outcome>) -> Response {
    match outcome {
        Ok(Outcome::Page(page)) => render(web, cab, template, page).await,
        Ok(Outcome::File { bytes, title, slug }) => sheets::respond(web, bytes, title, slug, &cab.company.name, i18n::current()),
        Ok(Outcome::Missing) => not_found(web),
        Ok(Outcome::Done { message, to }) => {
            say(web, "success", message).await;
            found(web, &to)
        }
        Ok(Outcome::Failed { message, to }) => {
            say(web, "error", message).await;
            found(web, &to)
        }
        Err(e) => server_error(web, e),
    }
}

fn place_names(conn: &mut PgConnection, ids: Vec<i64>) -> AppResult<HashMap<i64, Location>> {
    let places: Vec<Location> =
        companies_location::table.filter(companies_location::id.eq_any(ids)).select(Location::as_select()).load(conn)?;
    Ok(places.into_iter().map(|p| (p.id, p)).collect())
}

fn own_ids(conn: &mut PgConnection, user: &User) -> AppResult<Vec<i64>> {
    Ok(access::own_locations(conn, user)?.iter().map(|p| p.id).collect())
}

// --- Приход --------------------------------------------------------------------

#[derive(Serialize)]
struct ReceiptRow {
    id: i64,
    number: i32,
    canceled: bool,
    created_at: Moment,
    warehouse: String,
    supplier: String,
    lines: i64,
    total: Option<Decimal>,
    created_by: String,
}

pub async fn receipts(mut web: Web, body: Bytes) -> Response {
    let cab = match common::enter(&mut web, &body, "receipts", &[role::COMPANY, role::WAREHOUSE]).await {
        Ok(cab) => cab,
        Err(response) => return response,
    };
    let (user, get) = (cab.user.clone(), cab.get.clone());
    let (export, locale) = (sheets::wanted(&get), i18n::current());
    let _slot = if export { super::excel::SLOT.acquire().await.ok() } else { None };
    let outcome = web
        .state
        .db
        .run(move |conn| {
            let places = own_ids(conn, &user)?;
            let count: i64 = stock_receipt::table.filter(stock_receipt::warehouse_id.eq_any(&places)).count().get_result(conn)?;
            let pager = Pager::new(count, get.get("page"));
            let (offset, limit) = sheets::window(export, &pager);
            let items: Vec<Receipt> = stock_receipt::table
                .filter(stock_receipt::warehouse_id.eq_any(&places))
                .order(stock_receipt::id.desc())
                .offset(offset)
                .limit(limit)
                .select(Receipt::as_select())
                .load(conn)?;
            let ids: Vec<i64> = items.iter().map(|r| r.id).collect();
            let sums: HashMap<i64, (i64, Option<Decimal>)> = stock_receiptitem::table
                .filter(stock_receiptitem::receipt_id.eq_any(&ids))
                .group_by(stock_receiptitem::receipt_id)
                .select((
                    stock_receiptitem::receipt_id,
                    diesel::dsl::count_star(),
                    diesel::dsl::sum(stock_receiptitem::qty * stock_receiptitem::cost),
                ))
                .load::<(i64, i64, Option<Decimal>)>(conn)?
                .into_iter()
                .map(|(id, lines, total)| (id, (lines, total)))
                .collect();
            let warehouses = place_names(conn, items.iter().map(|r| r.warehouse_id).collect())?;
            let supplier_ids: Vec<i64> = items.iter().filter_map(|r| r.supplier_id).collect();
            let suppliers: HashMap<i64, String> = stock_supplier::table
                .filter(stock_supplier::id.eq_any(supplier_ids))
                .select((stock_supplier::id, stock_supplier::name))
                .load::<(i64, String)>(conn)?
                .into_iter()
                .collect();
            let authors = user_names(conn, items.iter().filter_map(|r| r.created_by_id).collect())?;
            let rows: Vec<ReceiptRow> = items
                .iter()
                .map(|r| {
                    let (lines, total) = sums.get(&r.id).copied().unwrap_or((0, None));
                    ReceiptRow {
                        id: r.id,
                        number: r.number,
                        canceled: r.canceled_at.is_some(),
                        created_at: r.created_at,
                        warehouse: warehouses.get(&r.warehouse_id).map(|p| p.name.clone()).unwrap_or_default(),
                        supplier: r.supplier_id.and_then(|id| suppliers.get(&id).cloned()).unwrap_or_default(),
                        lines,
                        total,
                        created_by: r.created_by_id.and_then(|id| authors.get(&id).cloned()).unwrap_or_default(),
                    }
                })
                .collect();
            if export {
                let bytes = receipts_book(conn, &rows, locale)?;
                return Ok(Outcome::File { bytes, title: "Приход", slug: "receipts" });
            }
            Ok(Outcome::Page(minijinja::context! { page => Value::from(Serde(&pager.page(rows))) }))
        })
        .await;
    finish(&mut web, &cab, "cabinet/receipts.html", outcome).await
}

/// Приходы в Excel: лист документов, как на странице, и лист их строк.
fn receipts_book(conn: &mut PgConnection, rows: &[ReceiptRow], locale: Locale) -> AppResult<Vec<u8>> {
    let mut docs = Table::new(locale, "Приходы")
        .col("Номер", 9.0, Kind::Qty)
        .col("Дата", 17.0, Kind::Time)
        .col("Склад", 24.0, Kind::Text)
        .col("Поставщик", 24.0, Kind::Text)
        .col("Товаров", 10.0, Kind::Qty)
        .col("Сумма", 16.0, Kind::Money)
        .col("Оформил", 20.0, Kind::Text)
        .col("Отменён", 10.0, Kind::Text);
    let canceled = docs.t("да").into_owned();
    for r in rows.iter().take(sheets::LIMIT as usize + 1) {
        docs.push(vec![
            r.number.into(),
            r.created_at.into(),
            r.warehouse.as_str().into(),
            r.supplier.as_str().into(),
            r.lines.into(),
            r.total.into(),
            r.created_by.as_str().into(),
            if r.canceled { canceled.as_str().into() } else { V::Empty },
        ]);
    }
    let by_id: HashMap<i64, &ReceiptRow> = rows.iter().map(|r| (r.id, r)).collect();
    let items: Vec<(ReceiptItem, Product)> = stock_receiptitem::table
        .inner_join(catalog_product::table)
        .filter(stock_receiptitem::receipt_id.eq_any(by_id.keys().copied().collect::<Vec<_>>()))
        .order((stock_receiptitem::receipt_id.desc(), stock_receiptitem::id.asc()))
        .limit(sheets::LIMIT + 1)
        .select((ReceiptItem::as_select(), Product::as_select()))
        .load(conn)?;
    let mut lines = Table::new(locale, "Строки")
        .col("Номер", 9.0, Kind::Qty)
        .col("Дата", 17.0, Kind::Time)
        .col("Склад", 24.0, Kind::Text)
        .col("Поставщик", 24.0, Kind::Text)
        .col("Товар", 36.0, Kind::Text)
        .col("Артикул", 14.0, Kind::Text)
        .col("Единица", 9.0, Kind::Text)
        .col("Количество", 12.0, Kind::Qty)
        .col("Закупочная цена", 16.0, Kind::Money)
        .col("Сумма", 16.0, Kind::Money);
    for (item, product) in &items {
        let Some(r) = by_id.get(&item.receipt_id) else { continue };
        let unit = lines.t(product.unit_label()).into_owned();
        lines.push(vec![
            r.number.into(),
            r.created_at.into(),
            r.warehouse.as_str().into(),
            r.supplier.as_str().into(),
            product.name.as_str().into(),
            product.sku.as_str().into(),
            unit.into(),
            item.qty.into(),
            item.cost.into(),
            (item.qty * item.cost).into(),
        ]);
    }
    sheets::book(&[docs, lines])
}

pub async fn receipt_new(mut web: Web, body: Bytes) -> Response {
    let cab = match common::enter(&mut web, &body, "receipts_new", &[role::COMPANY, role::WAREHOUSE]).await {
        Ok(cab) => cab,
        Err(response) => return response,
    };
    let (user, company_id, post, is_post) = (cab.user.clone(), cab.company.id, cab.post.clone(), cab.is_post);
    let outcome = web
        .state
        .db
        .run(move |conn| {
            let warehouses: Vec<Location> =
                access::own_locations(conn, &user)?.into_iter().filter(|p| p.is_warehouse() && p.is_active).collect();
            let suppliers: Vec<String> = stock_supplier::table
                .filter(stock_supplier::company_id.eq(company_id))
                .order((stock_supplier::name.asc(), stock_supplier::id.asc()))
                .select(stock_supplier::name)
                .load(conn)?;
            let mut chosen = warehouses.first().map(|w| w.id);
            let mut lines = json!([]);
            let mut error = None;
            if is_post {
                let warehouse = pick(&warehouses, post.get("warehouse")).cloned();
                let name = crate::domain::py::cut(crate::domain::py::strip(post.text("supplier")), 200);
                let result = (|| -> AppResult<Receipt> {
                    let Some(warehouse) = &warehouse else { return Err(AppError::op("Выберите склад.")) };
                    let supplier: Option<Supplier> =
                        if name.is_empty() { None } else { Some(services::get_or_create_supplier(conn, company_id, &name)?) };
                    services::create_receipt(
                        conn,
                        &user,
                        warehouse,
                        &posted_lines(&post),
                        supplier.as_ref(),
                        post.text("comment"),
                        None,
                    )
                })();
                match result {
                    Ok(receipt) => {
                        return Ok(Outcome::Done {
                            message: format!("Приход №{number} проведён, товар на складе.", number = receipt.number),
                            to: path("receipts_detail", &[&receipt.id]),
                        });
                    }
                    Err(AppError::Op(text)) => {
                        error = Some(text);
                        lines = posted_lines(&post);
                        chosen = warehouse.map(|w| w.id);
                    }
                    Err(e) => return Err(e),
                }
            }
            Ok(Outcome::Page(minijinja::context! {
                warehouses => places_value(&warehouses),
                suppliers => Value::from(suppliers),
                chosen => chosen,
                error => error,
                lines_script => json_script(&lines, "initial-lines"),
            }))
        })
        .await;
    finish(&mut web, &cab, "cabinet/receipt_new.html", outcome).await
}

#[derive(Serialize)]
struct ItemRow {
    product: String,
    unit: &'static str,
    qty: Decimal,
    cost: Decimal,
    total: Decimal,
}

pub async fn receipt_detail(mut web: Web, Path(pk): Path<String>, body: Bytes) -> Response {
    let Some(pk) = common::pk(&pk) else { return not_found(&web) };
    let cab = match common::enter(&mut web, &body, "receipts_detail", &[role::COMPANY, role::WAREHOUSE]).await {
        Ok(cab) => cab,
        Err(response) => return response,
    };
    let user = cab.user.clone();
    let outcome = web
        .state
        .db
        .run(move |conn| {
            let places = own_ids(conn, &user)?;
            let receipt: Option<Receipt> = stock_receipt::table
                .filter(stock_receipt::id.eq(pk))
                .filter(stock_receipt::warehouse_id.eq_any(&places))
                .select(Receipt::as_select())
                .first(conn)
                .optional()?;
            let Some(receipt) = receipt else { return Ok(Outcome::Missing) };
            let items: Vec<(ReceiptItem, Product)> = stock_receiptitem::table
                .inner_join(catalog_product::table)
                .filter(stock_receiptitem::receipt_id.eq(receipt.id))
                .order(stock_receiptitem::id.asc())
                .select((ReceiptItem::as_select(), Product::as_select()))
                .load(conn)?;
            let rows: Vec<ItemRow> = items
                .iter()
                .map(|(item, product)| ItemRow {
                    product: product.name.clone(),
                    unit: product.unit_label(),
                    qty: item.qty,
                    cost: item.cost,
                    total: item.qty * item.cost,
                })
                .collect();
            let total: Decimal = rows.iter().map(|r| r.total).sum();
            let warehouse = place_names(conn, vec![receipt.warehouse_id])?.remove(&receipt.warehouse_id).map(|p| p.name);
            let supplier: Option<String> = match receipt.supplier_id {
                Some(id) => stock_supplier::table.find(id).select(stock_supplier::name).first(conn).optional()?,
                None => None,
            };
            let author = user_names(conn, receipt.created_by_id.into_iter().collect())?;
            Ok(Outcome::Page(minijinja::context! {
                receipt => minijinja::context! {
                    id => receipt.id,
                    number => receipt.number,
                    canceled => receipt.canceled_at.is_some(),
                    warehouse => warehouse.unwrap_or_default(),
                    supplier => supplier.unwrap_or_default(),
                    created_at => Value::from(Serde(&receipt.created_at)),
                    created_by => receipt.created_by_id.and_then(|id| author.get(&id).cloned()).unwrap_or_default(),
                    comment => receipt.comment.clone(),
                },
                items => Value::from(Serde(&rows)),
                total => total.to_string(),
            }))
        })
        .await;
    finish(&mut web, &cab, "cabinet/receipt_detail.html", outcome).await
}

pub async fn receipt_cancel(mut web: Web, Path(pk): Path<String>, body: Bytes) -> Response {
    let Some(pk) = common::pk(&pk) else { return not_found(&web) };
    let cab = match common::enter(&mut web, &body, "receipts_cancel", &[role::COMPANY, role::WAREHOUSE]).await {
        Ok(cab) => cab,
        Err(response) => return response,
    };
    if !cab.is_post {
        return not_allowed(&web, "POST");
    }
    let user = cab.user.clone();
    let outcome = web
        .state
        .db
        .run(move |conn| {
            let places = own_ids(conn, &user)?;
            let exists: bool = diesel::select(diesel::dsl::exists(
                stock_receipt::table.filter(stock_receipt::id.eq(pk)).filter(stock_receipt::warehouse_id.eq_any(&places)),
            ))
            .get_result(conn)?;
            if !exists {
                return Ok(Outcome::Missing);
            }
            let to = path("receipts_detail", &[&pk]);
            match services::cancel_receipt(conn, &user, pk) {
                Ok(_) => Ok(Outcome::Done {
                    message: "Приход отменён, товар снят с остатка.".into(), to
                }),
                Err(AppError::Op(text)) => Ok(Outcome::Failed { message: format!("Отменить нельзя. {text}"), to }),
                Err(e) => Err(e),
            }
        })
        .await;
    finish(&mut web, &cab, "cabinet/receipt_detail.html", outcome).await
}

// --- Перемещения ---------------------------------------------------------------

/// Перемещения, где отправитель или получатель — свои места (my_transfers).
fn my_transfers(places: &[i64]) -> stock_transfer::BoxedQuery<'static, Pg> {
    stock_transfer::table
        .filter(stock_transfer::source_id.eq_any(places.to_vec()).or(stock_transfer::target_id.eq_any(places.to_vec())))
        .into_boxed()
}

#[derive(Serialize)]
struct StatusTab {
    value: &'static str,
    label: &'static str,
    count: i64,
}

pub async fn transfers(mut web: Web, body: Bytes) -> Response {
    let cab = match common::enter(&mut web, &body, "transfers", ANY_ROLE).await {
        Ok(cab) => cab,
        Err(response) => return response,
    };
    let (user, get) = (cab.user.clone(), cab.get.clone());
    let (export, locale) = (sheets::wanted(&get), i18n::current());
    let _slot = if export { super::excel::SLOT.acquire().await.ok() } else { None };
    let outcome = web
        .state
        .db
        .run(move |conn| {
            let places = own_ids(conn, &user)?;
            let status = get.get("status").filter(|s| transfer_status::ALL.iter().any(|(v, _)| v == s)).map(str::to_string);
            let place = to_int(get.get("place"));
            // Числа на вкладках — с тем же фильтром места, что и список: иначе вкладка обещает
            // документы, которых под ней нет.
            let scope: Vec<i64> = if place != 0 { vec![place] } else { places.clone() };
            let counts: HashMap<String, i64> = stock_transfer::table
                .filter(stock_transfer::source_id.eq_any(&places).or(stock_transfer::target_id.eq_any(&places)))
                .filter(stock_transfer::source_id.eq_any(&scope).or(stock_transfer::target_id.eq_any(&scope)))
                .group_by(stock_transfer::status)
                .select((stock_transfer::status, diesel::dsl::count(stock_transfer::id)))
                .load::<(String, i64)>(conn)?
                .into_iter()
                .collect();
            let filtered = || {
                let mut query = my_transfers(&places);
                if let Some(status) = &status {
                    query = query.filter(stock_transfer::status.eq(status.clone()));
                }
                if place != 0 {
                    query = query.filter(stock_transfer::source_id.eq(place).or(stock_transfer::target_id.eq(place)));
                }
                query
            };
            let count: i64 = filtered().count().get_result(conn)?;
            let pager = Pager::new(count, get.get("page"));
            let (offset, limit) = sheets::window(export, &pager);
            let items: Vec<Transfer> = filtered()
                .order(stock_transfer::id.desc())
                .offset(offset)
                .limit(limit)
                .select(Transfer::as_select())
                .load(conn)?;
            let mut rows = transfer_rows(conn, items)?;
            if export {
                let bytes = transfers_book(conn, &rows, locale)?;
                return Ok(Outcome::File { bytes, title: "Перемещения", slug: "transfers" });
            }
            // Недостачи без решения склада: одним запросом на всю страницу.
            let ids: Vec<i64> = rows.iter().map(|row| row.id).collect();
            let found = services::discrepancies(conn, &ids)?;
            for row in &mut rows {
                row.unsettled = found.get(&row.id).map_or(0, |counts| counts.unsettled);
            }
            let statuses: Vec<StatusTab> = transfer_status::ALL
                .iter()
                .map(|(value, label)| StatusTab { value, label, count: counts.get(*value).copied().unwrap_or(0) })
                .collect();
            // В фильтре — видимые места и все, с кем были перемещения: у склада это и другие
            // склады, которых он не видит, и закрытые места со старыми документами.
            let options: Vec<Location> = if user.is_company() {
                access::visible_locations(conn, &user)?
            } else {
                let mut ids: Vec<i64> = access::visible_locations_query(&user).select(companies_location::id).load(conn)?;
                ids.extend(my_transfers(&places).select(stock_transfer::source_id).distinct().load::<i64>(conn)?);
                ids.extend(my_transfers(&places).select(stock_transfer::target_id).distinct().load::<i64>(conn)?);
                companies_location::table
                    .filter(companies_location::id.eq_any(ids))
                    .order((companies_location::name.asc(), companies_location::id.asc()))
                    .select(Location::as_select())
                    .load(conn)?
            };
            Ok(Outcome::Page(minijinja::context! {
                page => Value::from(Serde(&pager.page(rows))),
                statuses => Value::from(Serde(&statuses)),
                places => places_value(&options),
            }))
        })
        .await;
    finish(&mut web, &cab, "cabinet/transfers.html", outcome).await
}

/// Перемещения в Excel: лист документов и лист строк (заказано, отгружено, принято).
fn transfers_book(conn: &mut PgConnection, rows: &[super::home::TransferRow], locale: Locale) -> AppResult<Vec<u8>> {
    let mut docs = Table::new(locale, "Перемещения")
        .col("Номер", 9.0, Kind::Qty)
        .col("Состояние", 16.0, Kind::Text)
        .col("Откуда", 24.0, Kind::Text)
        .col("Куда", 24.0, Kind::Text)
        .col("Товаров", 10.0, Kind::Qty)
        .col("Создано", 17.0, Kind::Time)
        .col("Кем", 20.0, Kind::Text);
    for r in rows.iter().take(sheets::LIMIT as usize + 1) {
        let status = docs.t(r.status_label).into_owned();
        docs.push(vec![
            r.number.into(),
            status.into(),
            r.source.as_str().into(),
            r.target.as_str().into(),
            r.lines.into(),
            r.created_at.into(),
            r.created_by.as_str().into(),
        ]);
    }
    let by_id: HashMap<i64, &super::home::TransferRow> = rows.iter().map(|r| (r.id, r)).collect();
    let items: Vec<(TransferItem, Product)> = stock_transferitem::table
        .inner_join(catalog_product::table)
        .filter(stock_transferitem::transfer_id.eq_any(by_id.keys().copied().collect::<Vec<_>>()))
        .order((stock_transferitem::transfer_id.desc(), stock_transferitem::id.asc()))
        .limit(sheets::LIMIT + 1)
        .select((TransferItem::as_select(), Product::as_select()))
        .load(conn)?;
    let mut lines = Table::new(locale, "Строки")
        .col("Номер", 9.0, Kind::Qty)
        .col("Состояние", 16.0, Kind::Text)
        .col("Откуда", 24.0, Kind::Text)
        .col("Куда", 24.0, Kind::Text)
        .col("Товар", 36.0, Kind::Text)
        .col("Артикул", 14.0, Kind::Text)
        .col("Единица", 9.0, Kind::Text)
        .col("Заказано", 11.0, Kind::Qty)
        .col("Отгружено", 11.0, Kind::Qty)
        .col("Принято", 11.0, Kind::Qty)
        .col("Комментарий", 30.0, Kind::Text);
    for (item, product) in &items {
        let Some(r) = by_id.get(&item.transfer_id) else { continue };
        let (status, unit) = (lines.t(r.status_label).into_owned(), lines.t(product.unit_label()).into_owned());
        lines.push(vec![
            r.number.into(),
            status.into(),
            r.source.as_str().into(),
            r.target.as_str().into(),
            product.name.as_str().into(),
            product.sku.as_str().into(),
            unit.into(),
            item.requested_qty.into(),
            item.shipped_qty.into(),
            item.received_qty.into(),
            item.note.as_str().into(),
        ]);
    }
    sheets::book(&[docs, lines])
}

/// Можно ли везти из source в target: склад — в подключённые к нему магазины и другие склады,
/// магазин — только в подключённые склады. Те же правила, что у check_route, без запросов к базе.
/// links: пары (магазин, склад).
fn may_go(links: &[(i64, i64)], source: &Location, target: &Location) -> bool {
    if source.id == target.id || source.company_id != target.company_id {
        return false;
    }
    match (source.is_warehouse(), target.is_warehouse()) {
        (true, true) => true,
        (true, false) => links.contains(&(target.id, source.id)),
        (false, true) => links.contains(&(source.id, target.id)),
        (false, false) => false,
    }
}

/// Отправитель в форме: data-targets говорит app.js, какие места оставить в «Куда».
#[derive(Serialize)]
struct SourceView {
    id: i64,
    name: String,
    targets: String,
}

/// Почему форма пуста у склада или магазина, если связь есть, но место на том конце закрыто:
/// «Компания ещё не подключила вас» было бы неправдой.
fn closed_note(user: &User, closed: &[&Location]) -> Option<String> {
    let names: Vec<String> = closed.iter().map(|p| format!("«{}»", p.name)).collect();
    let (one, many, ask) = if user.is_store() {
        ("Склад", "Склады", "подключить вас к другому складу")
    } else {
        ("Магазин", "Магазины", "подключить к вам другой магазин")
    };
    match names.as_slice() {
        [] => None,
        [name] => Some(format!("{one} {name} закрыт. Попросите компанию открыть его или {ask}.")),
        _ => Some(format!("{many} {names} закрыты. Попросите компанию открыть их или {ask}.", names = names.join(", "))),
    }
}

/// mode=request: магазин заказывает. mode=ship: отправитель сразу отгружает.
pub async fn transfer_new(mut web: Web, body: Bytes) -> Response {
    let cab = match common::enter(&mut web, &body, "transfers_new", ANY_ROLE).await {
        Ok(cab) => cab,
        Err(response) => return response,
    };
    let mode = match cab.get.get("mode") {
        Some(mode @ ("request" | "ship")) => mode.to_string(),
        _ => if cab.user.is_store() { "request" } else { "ship" }.to_string(),
    };
    if mode == "request" && cab.user.is_warehouse() {
        return not_found(&web);
    }
    let (user, company_id, get, post, is_post) =
        (cab.user.clone(), cab.company.id, cab.get.clone(), cab.post.clone(), cab.is_post);
    let page_mode = mode.clone();
    let outcome = web
        .state
        .db
        .run(move |conn| {
            let own: Vec<Location> = access::own_locations(conn, &user)?.into_iter().filter(|p| p.is_active).collect();
            let visible = access::visible_locations(conn, &user)?;
            let (sources, pool): (Vec<Location>, Vec<Location>) = if mode == "request" {
                (
                    visible.iter().filter(|p| p.is_warehouse() && p.is_active).cloned().collect(),
                    own.iter().filter(|p| p.is_store()).cloned().collect(),
                )
            } else {
                // Получать может любое работающее место компании: склад отгружает и другим
                // складам, которых он не видит. Лишнее отсеет may_go.
                let all: Vec<Location> = companies_location::table
                    .filter(companies_location::company_id.eq(company_id))
                    .filter(companies_location::is_active.eq(true))
                    .order((companies_location::name.asc(), companies_location::id.asc()))
                    .select(Location::as_select())
                    .load(conn)?;
                (own.clone(), all)
            };
            let ids: Vec<i64> = sources.iter().chain(&pool).map(|p| p.id).collect();
            let pairs: Vec<(i64, i64)> = links::table
                .filter(links::from_location_id.eq_any(&ids))
                .filter(links::to_location_id.eq_any(&ids))
                .select((links::from_location_id, links::to_location_id))
                .load(conn)?;
            // Куда можно из каждого отправителя. Списки «Откуда» и «Куда» — только места хотя бы
            // с одной допустимой парой: иначе форма предлагает то, что check_route всё равно
            // отклонит (магазин в магазин, склад в себя, неподключённый магазин).
            let routes: Vec<(Location, Vec<i64>)> = sources
                .into_iter()
                .map(|source| {
                    let to: Vec<i64> = pool.iter().filter(|t| may_go(&pairs, &source, t)).map(|t| t.id).collect();
                    (source, to)
                })
                .filter(|(_, to)| !to.is_empty())
                .collect();
            let sources: Vec<Location> = routes.iter().map(|(source, _)| source.clone()).collect();
            let targets: Vec<Location> = pool.into_iter().filter(|t| routes.iter().any(|(_, to)| to.contains(&t.id))).collect();
            // Своя подсказка у компании в шаблоне; складу и магазину — закрытые места на том конце связи.
            let closed = if user.is_company() {
                None
            } else {
                closed_note(&user, &visible.iter().filter(|p| !p.is_active).collect::<Vec<_>>())
            };
            let data = if is_post { &post } else { &get };
            let source = pick(&sources, data.get("source")).cloned();
            let target = pick(&targets, data.get("target")).cloned();
            let initial: Vec<serde_json::Value> = get
                .list("product")
                .into_iter()
                .filter(|p| to_int(Some(p)) != 0)
                .map(|p| json!({"product": p, "qty": ""}))
                .collect();
            let mut lines = serde_json::Value::Array(initial);
            let mut error = None;
            if is_post {
                let result = (|| -> AppResult<(Transfer, String)> {
                    let (Some(source), Some(target)) = (&source, &target) else {
                        return Err(AppError::op("Выберите, откуда и куда."));
                    };
                    let comment = post.text("comment");
                    if mode == "request" {
                        let transfer =
                            services::request_transfer(conn, &user, target, source, &posted_lines(&post), comment, None)?;
                        let message =
                            format!("Заявка №{number} отправлена на «{place}».", number = transfer.number, place = source.name);
                        Ok((transfer, message))
                    } else {
                        let transfer = services::create_shipment(conn, &user, source, target, &posted_lines(&post), comment)?;
                        let message = format!(
                            "Отгрузка №{number} в пути. «{place}» подтвердит приёмку.",
                            number = transfer.number,
                            place = target.name
                        );
                        Ok((transfer, message))
                    }
                })();
                match result {
                    Ok((transfer, message)) => {
                        return Ok(Outcome::Done { message, to: path("transfers_detail", &[&transfer.id]) });
                    }
                    Err(AppError::Op(text)) => {
                        error = Some(text);
                        lines = posted_lines(&post);
                    }
                    Err(e) => return Err(e),
                }
            }
            // Сам выбирается только единственный вариант. Получатель — единственный у выбранного
            // отправителя, а пока отправитель не выбран — единственный вообще.
            let source_id = source.map(|p| p.id).or_else(|| (sources.len() == 1).then(|| sources[0].id));
            let target_id = target.map(|p| p.id).or_else(|| {
                let all: Vec<i64> = targets.iter().map(|t| t.id).collect();
                let to = routes.iter().find(|(s, _)| Some(s.id) == source_id).map_or(&all, |(_, to)| to);
                (to.len() == 1).then(|| to[0])
            });
            let source_views: Vec<SourceView> = routes
                .iter()
                .map(|(source, to)| SourceView {
                    id: source.id,
                    name: source.name.clone(),
                    targets: to.iter().map(i64::to_string).collect::<Vec<_>>().join(","),
                })
                .collect();
            Ok(Outcome::Page(minijinja::context! {
                mode => page_mode,
                sources => Value::from(Serde(&source_views)),
                targets => places_value(&targets),
                source => source_id,
                target => target_id,
                closed => closed,
                error => error,
                lines_script => json_script(&lines, "initial-lines"),
            }))
        })
        .await;
    finish(&mut web, &cab, "cabinet/transfer_new.html", outcome).await
}

#[derive(Serialize)]
struct TransferItemRow {
    id: i64,
    product: String,
    unit: &'static str,
    whole_only: bool,
    requested_qty: Option<Decimal>,
    shipped_qty: Option<Decimal>,
    received_qty: Option<Decimal>,
    available: Decimal,
    /// Есть меньше, чем заказано (подсветка).
    short: bool,
    /// Принято меньше без отметки: документ приняли до проверки поставки, решать по нему нечего.
    old_shortage: bool,
    value: String,
    /// Форма приёмки: отметка и комментарий строки (после ошибки — те, что прислали).
    problem_value: String,
    note_value: String,
    /// Принятый документ: отметка получателя, разница с единицей («−2 шт»), решение отправителя.
    problem: String,
    problem_label: &'static str,
    difference: String,
    note: String,
    settled_label: &'static str,
    settled_by: String,
    settled_at: Option<Moment>,
    unsettled: bool,
}

#[derive(Serialize, Default)]
struct Can {
    ship: bool,
    reject: bool,
    receive: bool,
    cancel: bool,
    /// Решить по недостаче: отправитель принятого документа.
    settle: bool,
}

/// Принято минус отгружено для таблицы: «−2 шт», «+0,5 кг»; пусто, если сошлось.
/// Расхождение числом со знаком; единицу шаблон добавляет сам, уже на языке кабинета.
fn difference_text(item: &TransferItem) -> String {
    let diff = item.difference();
    if diff.is_zero() {
        return String::new();
    }
    let sign = if diff > Decimal::ZERO { "+" } else { "" };
    format!("{sign}{}", group(diff, 3))
}

/// Сообщение после приёмки: при расхождениях получатель сразу видит, что будет дальше.
fn received_message(conn: &mut PgConnection, pk: i64, source: &Location, target: &Location) -> AppResult<String> {
    let found = services::discrepancies(conn, &[pk])?.remove(&pk).unwrap_or_default();
    Ok(if found.unsettled > 0 {
        format!(
            "Принято с расхождениями, товар на остатке «{target}». Что делать с недостачей, решит «{source}».",
            target = target.name,
            source = source.name
        )
    } else if found.problems > 0 {
        format!(
            "Принято, товар на остатке «{target}». Лишнее снято с остатка «{source}».",
            target = target.name,
            source = source.name
        )
    } else {
        format!("Принято, товар на остатке «{target}».", target = target.name)
    })
}

/// Решение отправителя по строке с недостачей. Ошибки (уже решено с другого входа, строка без
/// недостачи) возвращают на документ с причиной, как устаревшие кнопки приёмки и отгрузки.
fn settle_work(
    conn: &mut PgConnection,
    user: &User,
    transfer: &Transfer,
    source: &Location,
    post: &Params,
) -> AppResult<Outcome> {
    let to = path("transfers_detail", &[&transfer.id]);
    let how = post.text("how");
    let item = match services::settle_transfer_item(conn, user, transfer.id, to_int(post.get("item")), how) {
        Ok(item) => item,
        Err(AppError::Op(message)) => return Ok(Outcome::Failed { message, to }),
        Err(e) => return Err(e),
    };
    let name: String = catalog_product::table.find(item.product_id).select(catalog_product::name).first(conn)?;
    let message = if how == transfer_settled::RETURNED {
        format!("«{name}»: недостача вернулась на остаток «{place}».", place = source.name)
    } else {
        format!("«{name}»: недостача списана как потеря.")
    };
    Ok(Outcome::Done { message, to })
}

pub async fn transfer_detail(mut web: Web, Path(pk): Path<String>, body: Bytes) -> Response {
    let Some(pk) = common::pk(&pk) else { return not_found(&web) };
    let cab = match common::enter(&mut web, &body, "transfers_detail", ANY_ROLE).await {
        Ok(cab) => cab,
        Err(response) => return response,
    };
    let (user, post, is_post) = (cab.user.clone(), cab.post.clone(), cab.is_post);
    let outcome = web.state.db.run(move |conn| transfer_work(conn, &user, pk, &post, is_post)).await;
    finish(&mut web, &cab, "cabinet/transfer_detail.html", outcome).await
}

fn transfer_work(conn: &mut PgConnection, user: &User, pk: i64, post: &Params, is_post: bool) -> AppResult<Outcome> {
    let places = own_ids(conn, user)?;
    let transfer: Option<Transfer> =
        my_transfers(&places).filter(stock_transfer::id.eq(pk)).select(Transfer::as_select()).first(conn).optional()?;
    let Some(transfer) = transfer else { return Ok(Outcome::Missing) };
    let mut named = place_names(conn, vec![transfer.source_id, transfer.target_id])?;
    let (Some(source), Some(target)) = (named.remove(&transfer.source_id), named.remove(&transfer.target_id)) else {
        return Ok(Outcome::Missing);
    };
    let (from_us, to_us) = (can_act_for(user, &source), can_act_for(user, &target));
    let requested_status = transfer.status == transfer_status::REQUESTED;
    let shipped_status = transfer.status == transfer_status::SHIPPED;
    let can = Can {
        ship: requested_status && from_us,
        reject: requested_status && from_us,
        receive: shipped_status && to_us,
        cancel: (requested_status && to_us) || (shipped_status && from_us),
        settle: transfer.status == transfer_status::RECEIVED && from_us,
    };
    let mut posted: HashMap<String, String> = HashMap::new();
    let mut posted_problems: HashMap<String, String> = HashMap::new();
    let mut posted_notes: HashMap<String, String> = HashMap::new();
    let mut error = None;
    if is_post {
        let action = post.get("action").unwrap_or_default();
        if action == "settle" {
            // Недостачу решает только отправитель; у получателя таких кнопок нет, поэтому 404,
            // как у других чужих действий.
            if !from_us {
                return Ok(Outcome::Missing);
            }
            return settle_work(conn, user, &transfer, &source, post);
        }
        let allowed = match action {
            "ship" => can.ship,
            "reject" => can.reject,
            "receive" => can.receive,
            "cancel" => can.cancel,
            _ => false,
        };
        if !allowed {
            // Кнопка со страницы, открытой раньше: документ тем временем отгрузили, приняли или
            // отменили с другого входа. Это свой документ, поэтому не 404, а он сам с причиной.
            // У заявки, которая всё ещё ждёт отгрузки, такой кнопки не было ни на одной странице.
            let our_side = match action {
                "ship" | "reject" => from_us,
                "receive" => to_us,
                "cancel" => from_us || to_us,
                _ => false,
            };
            if !our_side || requested_status {
                return Ok(Outcome::Missing);
            }
            return Ok(Outcome::Failed {
                message: format!("Документ уже обработан: {status}.", status = transfer.status_label().to_lowercase()),
                to: path("transfers_detail", &[&pk]),
            });
        }
        for (key, value) in post.items() {
            if let Some(id) = key.strip_prefix("qty_") {
                posted.insert(id.to_string(), value.to_string());
            } else if let Some(id) = key.strip_prefix("problem_") {
                posted_problems.insert(id.to_string(), value.to_string());
            } else if let Some(id) = key.strip_prefix("note_") {
                posted_notes.insert(id.to_string(), value.to_string());
            }
        }
        let quantities: Quantities = posted.iter().map(|(k, v)| (k.clone(), json!(v))).collect();
        // Отметки строк в том же виде, что присылает программа. «—» (пусто): расхождение
        // определит количество, как у старых касс.
        let mut problems = Problems::new();
        for id in posted_problems.keys().chain(posted_notes.keys()) {
            let kind = posted_problems.get(id).map_or("", String::as_str);
            let note = posted_notes.get(id).map_or("", String::as_str);
            problems.insert(id.clone(), json!({"kind": kind, "note": note}));
        }
        let to = path("transfers_detail", &[&pk]);
        let result = match action {
            "ship" => services::ship_transfer(conn, user, pk, Some(&quantities))
                .map(|_| "Отгружено. Магазин подтвердит приёмку.".to_string()),
            "receive" => {
                services::receive_transfer_checked(conn, user, pk, Some(&quantities), Some(&problems), post.text("receive_note"))
                    .and_then(|_| received_message(conn, pk, &source, &target))
            }
            "reject" => services::reject_transfer(conn, user, pk, post.text("reason")).map(|_| "Заявка отклонена.".to_string()),
            _ => services::cancel_transfer(conn, user, pk).map(|_| "Документ отменён.".to_string()),
        };
        match result {
            Ok(message) => return Ok(Outcome::Done { message, to }),
            Err(AppError::Op(text)) => error = Some(text),
            Err(e) => return Err(e),
        }
    }
    let items: Vec<(TransferItem, Product)> = stock_transferitem::table
        .inner_join(catalog_product::table)
        .filter(stock_transferitem::transfer_id.eq(transfer.id))
        .order(stock_transferitem::id.asc())
        .select((TransferItem::as_select(), Product::as_select()))
        .load(conn)?;
    let available: HashMap<i64, Decimal> = if can.ship {
        let ids: Vec<i64> = items.iter().map(|(i, _)| i.product_id).collect();
        stock_stock::table
            .filter(stock_stock::location_id.eq(source.id))
            .filter(stock_stock::product_id.eq_any(ids))
            .select((stock_stock::product_id, stock_stock::qty))
            .load::<(i64, Decimal)>(conn)?
            .into_iter()
            .collect()
    } else {
        HashMap::new()
    };
    let authors = user_names(
        conn,
        [transfer.created_by_id, transfer.shipped_by_id, transfer.received_by_id]
            .into_iter()
            .chain(items.iter().map(|(item, _)| item.settled_by_id))
            .flatten()
            .collect(),
    )?;
    let name = |id: Option<i64>| id.and_then(|id| authors.get(&id).cloned()).unwrap_or_default();
    let rows: Vec<TransferItemRow> = items
        .iter()
        .map(|(item, product)| {
            let have = available.get(&item.product_id).copied().unwrap_or(Decimal::ZERO);
            let default = if can.ship {
                Some(item.requested_qty.unwrap_or_default().min(have).max(Decimal::ZERO))
            } else {
                item.shipped_qty
            };
            let shown = match default {
                None => String::new(),
                Some(value) if value.is_zero() => "0".into(),
                Some(value) => crate::num::fmt(value),
            };
            let key = item.id.to_string();
            TransferItemRow {
                id: item.id,
                product: product.name.clone(),
                unit: product.unit_label(),
                whole_only: product.whole_only(),
                requested_qty: item.requested_qty,
                shipped_qty: item.shipped_qty,
                received_qty: item.received_qty,
                available: have,
                short: item.requested_qty.is_some_and(|wanted| have < wanted),
                old_shortage: item.problem.is_empty() && !item.shortage().is_zero(),
                value: posted.get(&key).cloned().unwrap_or(shown),
                problem_value: posted_problems.get(&key).cloned().unwrap_or_default(),
                note_value: posted_notes.get(&key).cloned().unwrap_or_default(),
                problem: item.problem.clone(),
                problem_label: item.problem_label(),
                difference: difference_text(item),
                note: item.note.clone(),
                settled_label: item.settled_label(),
                settled_by: name(item.settled_by_id),
                settled_at: item.settled_at,
                unsettled: item.is_unsettled(),
            }
        })
        .collect();
    let requested = items.iter().any(|(i, _)| i.requested_qty.is_some());
    // Столбцы проверки у принятого документа, если в нём есть что показать.
    let checked = transfer.status == transfer_status::RECEIVED
        && rows.iter().any(|r| !r.difference.is_empty() || !r.problem.is_empty() || !r.note.is_empty());
    Ok(Outcome::Page(minijinja::context! {
        transfer => minijinja::context! {
            id => transfer.id,
            number => transfer.number,
            status => transfer.status.clone(),
            status_label => transfer.status_label(),
            is_return => source.is_store(),
            source => source.name.clone(),
            target => target.name.clone(),
            created_at => Value::from(Serde(&transfer.created_at)),
            created_by => name(transfer.created_by_id),
            shipped_at => Value::from(Serde(&transfer.shipped_at)),
            shipped_by => name(transfer.shipped_by_id),
            received_at => Value::from(Serde(&transfer.received_at)),
            received_by => name(transfer.received_by_id),
            receive_note => transfer.receive_note.clone(),
            comment => transfer.comment.clone(),
            reject_reason => transfer.reject_reason.clone(),
        },
        items => Value::from(Serde(&rows)),
        can => Value::from(Serde(&can)),
        error => error,
        problems => Value::from(Serde(transfer_problem::ALL)),
        receive_note => post.text("receive_note"),
        checked => checked,
        unsettled => rows.iter().any(|r| r.unsettled),
        old_shortage => rows.iter().any(|r| r.old_shortage),
        requested => requested,
    }))
}

// --- Списания и пересчёт ---------------------------------------------------------

#[derive(Serialize)]
struct AdjustmentRow {
    id: i64,
    number: i32,
    kind: &'static str,
    location: String,
    reason: String,
    lines: i64,
    created_at: Moment,
    created_by: String,
    /// Менеджер, который подтвердил изменение в программе продавца.
    approved_by: String,
}

pub async fn adjustments(mut web: Web, body: Bytes) -> Response {
    let cab = match common::enter(&mut web, &body, "adjustments", ANY_ROLE).await {
        Ok(cab) => cab,
        Err(response) => return response,
    };
    let (user, get) = (cab.user.clone(), cab.get.clone());
    let (export, locale) = (sheets::wanted(&get), i18n::current());
    let _slot = if export { super::excel::SLOT.acquire().await.ok() } else { None };
    let outcome = web
        .state
        .db
        .run(move |conn| {
            let places = own_ids(conn, &user)?;
            let count: i64 =
                stock_adjustment::table.filter(stock_adjustment::location_id.eq_any(&places)).count().get_result(conn)?;
            let pager = Pager::new(count, get.get("page"));
            let (offset, limit) = sheets::window(export, &pager);
            let items: Vec<Adjustment> = stock_adjustment::table
                .filter(stock_adjustment::location_id.eq_any(&places))
                .order(stock_adjustment::id.desc())
                .offset(offset)
                .limit(limit)
                .select(Adjustment::as_select())
                .load(conn)?;
            let ids: Vec<i64> = items.iter().map(|a| a.id).collect();
            let lines: HashMap<i64, i64> = stock_adjustmentitem::table
                .filter(stock_adjustmentitem::adjustment_id.eq_any(&ids))
                .group_by(stock_adjustmentitem::adjustment_id)
                .select((stock_adjustmentitem::adjustment_id, diesel::dsl::count_star()))
                .load::<(i64, i64)>(conn)?
                .into_iter()
                .collect();
            let names = place_names(conn, items.iter().map(|a| a.location_id).collect())?;
            let authors = user_names(conn, items.iter().flat_map(|a| [a.created_by_id, a.approved_by_id]).flatten().collect())?;
            let rows: Vec<AdjustmentRow> = items
                .iter()
                .map(|a| AdjustmentRow {
                    id: a.id,
                    number: a.number,
                    kind: a.kind_label(),
                    location: names.get(&a.location_id).map(|p| p.name.clone()).unwrap_or_default(),
                    reason: a.reason.clone(),
                    lines: lines.get(&a.id).copied().unwrap_or(0),
                    created_at: a.created_at,
                    created_by: a.created_by_id.and_then(|id| authors.get(&id).cloned()).unwrap_or_default(),
                    approved_by: a.approved_by_id.and_then(|id| authors.get(&id).cloned()).unwrap_or_default(),
                })
                .collect();
            if export {
                let bytes = adjustments_book(conn, &rows, locale)?;
                return Ok(Outcome::File { bytes, title: "Списания и пересчёт", slug: "adjustments" });
            }
            Ok(Outcome::Page(minijinja::context! { page => Value::from(Serde(&pager.page(rows))) }))
        })
        .await;
    finish(&mut web, &cab, "cabinet/adjustments.html", outcome).await
}

/// Списания и пересчёты в Excel: лист документов и лист строк (числилось, изменение, стало).
fn adjustments_book(conn: &mut PgConnection, rows: &[AdjustmentRow], locale: Locale) -> AppResult<Vec<u8>> {
    let mut docs = Table::new(locale, "Списания и пересчёт")
        .col("Номер", 9.0, Kind::Qty)
        .col("Вид", 16.0, Kind::Text)
        .col("Где", 24.0, Kind::Text)
        .col("Причина", 30.0, Kind::Text)
        .col("Товаров", 10.0, Kind::Qty)
        .col("Дата", 17.0, Kind::Time)
        .col("Кем", 20.0, Kind::Text)
        .col("Подтвердил менеджер", 20.0, Kind::Text);
    for r in rows.iter().take(sheets::LIMIT as usize + 1) {
        let kind = docs.t(r.kind).into_owned();
        docs.push(vec![
            r.number.into(),
            kind.into(),
            r.location.as_str().into(),
            r.reason.as_str().into(),
            r.lines.into(),
            r.created_at.into(),
            r.created_by.as_str().into(),
            r.approved_by.as_str().into(),
        ]);
    }
    let by_id: HashMap<i64, &AdjustmentRow> = rows.iter().map(|r| (r.id, r)).collect();
    let items: Vec<(AdjustmentItem, Product)> = stock_adjustmentitem::table
        .inner_join(catalog_product::table)
        .filter(stock_adjustmentitem::adjustment_id.eq_any(by_id.keys().copied().collect::<Vec<_>>()))
        .order((stock_adjustmentitem::adjustment_id.desc(), stock_adjustmentitem::id.asc()))
        .limit(sheets::LIMIT + 1)
        .select((AdjustmentItem::as_select(), Product::as_select()))
        .load(conn)?;
    let mut lines = Table::new(locale, "Строки")
        .col("Номер", 9.0, Kind::Qty)
        .col("Вид", 16.0, Kind::Text)
        .col("Где", 24.0, Kind::Text)
        .col("Дата", 17.0, Kind::Time)
        .col("Товар", 36.0, Kind::Text)
        .col("Артикул", 14.0, Kind::Text)
        .col("Единица", 9.0, Kind::Text)
        .col("Числилось", 11.0, Kind::Qty)
        .col("Изменение", 11.0, Kind::Qty)
        .col("Стало", 11.0, Kind::Qty);
    for (item, product) in &items {
        let Some(r) = by_id.get(&item.adjustment_id) else { continue };
        let (kind, unit) = (lines.t(r.kind).into_owned(), lines.t(product.unit_label()).into_owned());
        lines.push(vec![
            r.number.into(),
            kind.into(),
            r.location.as_str().into(),
            r.created_at.into(),
            product.name.as_str().into(),
            product.sku.as_str().into(),
            unit.into(),
            item.before.into(),
            item.delta.into(),
            (item.before + item.delta).into(),
        ]);
    }
    sheets::book(&[docs, lines])
}

pub async fn adjustment_new(mut web: Web, Path(kind): Path<String>, body: Bytes) -> Response {
    if !matches!(kind.as_str(), adjustment_kind::WRITEOFF | adjustment_kind::COUNT | adjustment_kind::ADD) {
        return not_found(&web);
    }
    let cab = match common::enter(&mut web, &body, "adjustments_new", ANY_ROLE).await {
        Ok(cab) => cab,
        Err(response) => return response,
    };
    let (user, post, is_post) = (cab.user.clone(), cab.post.clone(), cab.is_post);
    let outcome = web
        .state
        .db
        .run(move |conn| {
            let places: Vec<Location> = access::own_locations(conn, &user)?.into_iter().filter(|p| p.is_active).collect();
            let mut chosen = (places.len() == 1).then(|| places[0].id);
            let mut lines = json!([]);
            let mut error = None;
            if is_post {
                let place = pick(&places, post.get("place")).cloned();
                let result = match &place {
                    None => Err(AppError::op("Выберите склад или магазин.")),
                    Some(place) => {
                        services::create_adjustment(conn, &user, place, &kind, &posted_lines(&post), post.text("reason"))
                    }
                };
                match result {
                    Ok(doc) => {
                        return Ok(Outcome::Done {
                            message: format!(
                                "{kind} №{number}: остатки обновлены.",
                                kind = adjustment_kind::label(&doc.kind),
                                number = doc.number
                            ),
                            to: path("adjustments_detail", &[&doc.id]),
                        });
                    }
                    Err(AppError::Op(text)) => {
                        error = Some(text);
                        lines = posted_lines(&post);
                        chosen = place.map(|p| p.id);
                    }
                    Err(e) => return Err(e),
                }
            }
            Ok(Outcome::Page(minijinja::context! {
                kind => kind,
                places => places_value(&places),
                chosen => chosen,
                error => error,
                lines_script => json_script(&lines, "initial-lines"),
            }))
        })
        .await;
    finish(&mut web, &cab, "cabinet/adjustment_new.html", outcome).await
}

#[derive(Serialize)]
struct AdjustmentItemRow {
    product: String,
    unit: &'static str,
    before: Decimal,
    delta: Decimal,
    positive: bool,
    after: Decimal,
}

pub async fn adjustment_detail(mut web: Web, Path(pk): Path<String>, body: Bytes) -> Response {
    let Some(pk) = common::pk(&pk) else { return not_found(&web) };
    let cab = match common::enter(&mut web, &body, "adjustments_detail", ANY_ROLE).await {
        Ok(cab) => cab,
        Err(response) => return response,
    };
    let user = cab.user.clone();
    let outcome = web
        .state
        .db
        .run(move |conn| {
            let places = own_ids(conn, &user)?;
            let doc: Option<Adjustment> = stock_adjustment::table
                .filter(stock_adjustment::id.eq(pk))
                .filter(stock_adjustment::location_id.eq_any(&places))
                .select(Adjustment::as_select())
                .first(conn)
                .optional()?;
            let Some(doc) = doc else { return Ok(Outcome::Missing) };
            let items: Vec<(AdjustmentItem, Product)> = stock_adjustmentitem::table
                .inner_join(catalog_product::table)
                .filter(stock_adjustmentitem::adjustment_id.eq(doc.id))
                .order(stock_adjustmentitem::id.asc())
                .select((AdjustmentItem::as_select(), Product::as_select()))
                .load(conn)?;
            let rows: Vec<AdjustmentItemRow> = items
                .iter()
                .map(|(item, product)| AdjustmentItemRow {
                    product: product.name.clone(),
                    unit: product.unit_label(),
                    before: item.before,
                    delta: item.delta,
                    positive: item.delta > Decimal::ZERO,
                    after: item.after(),
                })
                .collect();
            let location = place_names(conn, vec![doc.location_id])?.remove(&doc.location_id).map(|p| p.name);
            let author = user_names(conn, [doc.created_by_id, doc.approved_by_id].into_iter().flatten().collect())?;
            Ok(Outcome::Page(minijinja::context! {
                doc => minijinja::context! {
                    id => doc.id,
                    number => doc.number,
                    kind => doc.kind_label(),
                    location => location.unwrap_or_default(),
                    reason => doc.reason.clone(),
                    created_at => Value::from(Serde(&doc.created_at)),
                    created_by => doc.created_by_id.and_then(|id| author.get(&id).cloned()).unwrap_or_default(),
                    approved_by => doc.approved_by_id.and_then(|id| author.get(&id).cloned()).unwrap_or_default(),
                },
                items => Value::from(Serde(&rows)),
            }))
        })
        .await;
    finish(&mut web, &cab, "cabinet/adjustment_detail.html", outcome).await
}
