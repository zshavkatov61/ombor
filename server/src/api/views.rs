//! Обработчики API (api/views.py). Работают на одном соединении с базой: каждая запись
//! фиксируется сама, транзакции там же, где они были в Django (сервисы domain открывают свои).
//! Кроме входа и изменения остатка с паролем менеджера: пароль считается без соединения
//! (см. [`login`] и [`adjust`]).

use std::borrow::Cow;
use std::collections::HashMap;
use std::net::SocketAddr;

use axum::http::{HeaderMap, StatusCode};
use chrono::TimeDelta;
use diesel::prelude::*;
use diesel::result::{DatabaseErrorKind, Error as DbError};
use rust_decimal::Decimal;
use serde_json::{Map, Value, json};
use uuid::Uuid;

use super::auth::{self, NOT_AUTHENTICATED, Session};
use super::{Action, Call, Context, Reply, Route, drf};
use crate::app::AppState;
use crate::auth::limits;
use crate::domain::{profile, py, sales, sessions, stock};
use crate::error::{AppError, AppResult};
use crate::models::{
    Adjustment, AdjustmentItem, Company, Device, KassaRelease, Location, Product, Receipt, Transfer, TransferItem, User,
    adjustment_kind, place_kind, release_app, unit,
};
use crate::num::{self, Parsed};
use crate::schema::{
    catalog_barcode, catalog_category, catalog_product, companies_company, companies_device, companies_location,
    companies_location_warehouses as links, releases_kassarelease, stock_adjustment, stock_adjustmentitem, stock_receipt,
    stock_receiptitem, stock_stock, stock_supplier, stock_transfer, stock_transferitem, users_user,
};
use crate::time::{self, Moment, ParsedTime};
use crate::{db, events};

pub const CATALOG_PAGE: usize = 1000;
/// Товар, сохранённый в ещё не завершённой транзакции, получит updated_at раньше, чем станет
/// виден. Поэтому курсор отстаёт от текущего времени, а касса спокойно получает повторы.
pub const CATALOG_LAG: TimeDelta = TimeDelta::minutes(2);
pub const SYNC_LIMIT: usize = 200;

const BAD_FORMAT: &str = "Неверный формат данных.";
const NO_TRANSFER: &str = "No Transfer matches the given query.";

/// Запрос целиком: вход, метод, обработчик. Ошибки превращаются в ответ здесь же.
pub fn handle(conn: &mut PgConnection, context: &Context, call: &Call) -> Reply {
    reply_of(run(conn, context, call))
}

fn reply_of(result: AppResult<Reply>) -> Reply {
    match result {
        Ok(reply) => reply,
        // NotFound сервисы отдают только в гонках, где у Django был IntegrityError: это 500,
        // а не 404 (свой 404 обработчики отвечают сами).
        Err(AppError::NotFound) => Reply::from_error(AppError::Internal(anyhow::anyhow!("запись пропала во время запроса"))),
        Err(error) => Reply::from_error(error),
    }
}

fn run(conn: &mut PgConnection, context: &Context, call: &Call) -> AppResult<Reply> {
    let session = if call.route.is_open() {
        None
    } else {
        match auth::authenticate(conn, &call.headers, call.peer)? {
            Some(session) => Some(session),
            None => return Err(AppError::Unauthorized(NOT_AUTHENTICATED.into())),
        }
    };
    let method = call.method.as_str();
    if method == "OPTIONS" {
        return Ok(metadata(&call.route));
    }
    if !call.route.methods().contains(&method) {
        return Ok(Reply::json(StatusCode::METHOD_NOT_ALLOWED, json!({"detail": format!("Метод \"{method}\" не разрешен.")})));
    }
    let Some(session) = session else {
        return match call.route {
            // POST login dispatch отдаёт асинхронному login(): пароль считается без соединения.
            Route::Login => Err(AppError::Internal(anyhow::anyhow!("вход кассы мимо dispatch"))),
            _ => kassa_update(conn, context, call),
        };
    };
    let session = &session;
    match &call.route {
        Route::Logout => logout(conn, session),
        Route::Catalog => catalog(conn, call, session),
        Route::Stock => stock_view(conn, call, session),
        Route::Sync => sync(conn, call, session),
        Route::Transfers if method == "GET" => list_transfers(conn, session),
        Route::Transfers => order_transfer(conn, call, session),
        Route::TransferAction(pk, action) => transfer_action(conn, call, session, pk, *action),
        Route::Receipts if method == "GET" => list_receipts(conn, session),
        Route::Receipts => add_receipt(conn, call, session),
        Route::Suppliers => suppliers(conn, session),
        Route::Products => add_product(conn, call, session),
        Route::Adjustments if method == "GET" => list_adjustments(conn, session),
        // POST dispatch отдаёт асинхронному adjust(): пароль менеджера считается без соединения.
        Route::Adjustments => Err(AppError::Internal(anyhow::anyhow!("изменение остатка мимо dispatch"))),
        Route::ProductRemove(id) if method == "GET" => removal_view(conn, session, *id),
        Route::Minimum(_) | Route::ProductRemove(_) => {
            Err(AppError::Internal(anyhow::anyhow!("минимум или удаление товара мимо dispatch")))
        }
        Route::Profile => Ok(profile_view(session)),
        // POST dispatch отдаёт асинхронному change_password(): пароли считаются без соединения.
        Route::Password => Err(AppError::Internal(anyhow::anyhow!("смена пароля мимо dispatch"))),
        Route::Login | Route::KassaUpdate => Err(AppError::Internal(anyhow::anyhow!("открытый адрес с сессией"))),
    }
}

/// Ответ на OPTIONS (SimpleMetadata DRF).
fn metadata(route: &Route) -> Reply {
    let (name, description) = route.about();
    Reply::ok(json!({
        "name": name,
        "description": description,
        "renders": ["application/json", "text/html"],
        "parses": ["application/json"],
    }))
}

/// body(): данные запроса должны быть объектом JSON.
fn body(call: &Call) -> AppResult<Cow<'_, Map<String, Value>>> {
    match drf::data(call)? {
        Cow::Borrowed(Value::Object(map)) => Ok(Cow::Borrowed(map)),
        Cow::Owned(Value::Object(map)) => Ok(Cow::Owned(map)),
        _ => Err(AppError::BadRequest("Ожидается объект JSON.".into())),
    }
}

/// only("store") / only("warehouse"): запрос только для программы магазина или склада.
fn only(session: &Session, kind: &str) -> AppResult<()> {
    if session.location.kind != kind {
        let what = if kind == place_kind::STORE { "кассе магазина" } else { "программе склада" };
        return Err(AppError::Forbidden(format!("Это доступно только {what}.")));
    }
    Ok(())
}

/// str(value or ""): пустая строка для None, 0, false, пустых строк и списков.
fn text_or_empty(value: &Value) -> String {
    if py::truthy(value) { py::str_of(value) } else { String::new() }
}

/// get_FOO_display(): подпись или само значение, если его нет среди вариантов.
fn display(label: &'static str, value: &str) -> String {
    if label.is_empty() { value.to_string() } else { label.to_string() }
}

// --- Вход и выход ------------------------------------------------------------

/// Поля входа. Читаются из тела сразу, чтобы тело (и его место в бюджете памяти) не ждало,
/// пока считается пароль; ошибка номера компьютера выдаётся там же, где в Django.
struct Entry {
    username: String,
    password: String,
    uuid: AppResult<Uuid>,
    device_name: String,
    app_version: String,
}

/// Вход кассы. Пароль считается без соединения с базой (auth::authenticate_pooled): соединение
/// берётся только на поиск пользователя и потом на выдачу токена.
pub async fn login(state: &AppState, context: &Context, call: Call) -> Reply {
    reply_of(enter(state, context, call).await)
}

async fn enter(state: &AppState, context: &Context, call: Call) -> AppResult<Reply> {
    let entry = {
        let data = body(&call)?;
        Entry {
            username: text_or_empty(py::get(&data, "username")),
            password: text_or_empty(py::get(&data, "password")),
            uuid: sales::parse_uuid(py::get(&data, "device_uuid"), "номер компьютера"),
            device_name: py::cut(py::strip(&text_or_empty(py::get(&data, "device_name"))), 100),
            app_version: py::cut(&text_or_empty(py::get(&data, "app_version")), 20),
        }
    };
    // Тело и его место в бюджете отпускаются сразу (оставшиеся поля жили бы до конца входа).
    let Call { headers, peer, body, budget, .. } = call;
    drop((body, budget));
    let ip = crate::auth::client_ip(&headers, peer);
    if context.limits.is_blocked(&ip, &entry.username) {
        return Ok(Reply::error(StatusCode::TOO_MANY_REQUESTS, limits::MESSAGE));
    }
    let Some(user) = crate::auth::authenticate_pooled(&state.db, &entry.username, &entry.password).await? else {
        context.limits.note_failure(&ip, &entry.username);
        return Ok(Reply::error(StatusCode::UNAUTHORIZED, "Неверный логин или пароль."));
    };
    context.limits.reset(&ip, &entry.username);
    if user.is_company() {
        return Ok(Reply::error(StatusCode::FORBIDDEN, "В программу входят под аккаунтом магазина или склада."));
    }
    state.db.run(move |conn| issue(conn, &headers, peer, user, entry)).await
}

/// Пароль подошёл: место открыто, компьютер свой — новая сессия.
fn issue(conn: &mut PgConnection, headers: &HeaderMap, peer: Option<SocketAddr>, user: User, entry: Entry) -> AppResult<Reply> {
    // У склада и магазина место есть всегда (ограничение в базе).
    let location_id = user.location_id.ok_or_else(|| AppError::Internal(anyhow::anyhow!("у кассира нет места")))?;
    let (place, company): (Location, Company) = companies_location::table
        .inner_join(companies_company::table)
        .filter(companies_location::id.eq(location_id))
        .select((Location::as_select(), Company::as_select()))
        .first(conn)?;
    if place.is_active && company.is_active && !company.is_approved {
        return Ok(Reply::error(StatusCode::FORBIDDEN, "Компания ещё не одобрена администратором."));
    }
    if !place.is_active || !company.is_active {
        return Ok(Reply::error(
            StatusCode::FORBIDDEN,
            format!("{kind} закрыт.", kind = display(place.kind_label(), &place.kind)),
        ));
    }
    let uuid = entry.uuid?;
    let name = if !entry.device_name.is_empty() {
        entry.device_name
    } else if place.is_store() {
        "Касса".to_string()
    } else {
        "Склад".to_string()
    };
    let device = device_for(conn, uuid, &place, &name)?;
    if device.location_id != place.id {
        let other: String = companies_location::table.find(device.location_id).select(companies_location::name).first(conn)?;
        return Ok(Reply::error(StatusCode::FORBIDDEN, format!("Этот компьютер привязан к другому месту: «{other}».")));
    }
    if !device.is_active {
        return Ok(Reply::error(StatusCode::FORBIDDEN, auth::DEVICE_OFF));
    }
    diesel::update(companies_device::table.find(device.id))
        .set((companies_device::app_version.eq(&entry.app_version), companies_device::last_seen.eq(Some(time::now()))))
        .execute(conn)?;
    let token = auth::issue_token(conn, headers, peer, &device, &user)?;
    let about = json!({"id": place.id, "name": place.name, "address": place.address, "kind": place.kind});
    Ok(Reply::ok(json!({
        "token": token,
        "role": place.kind,
        "company": {"name": company.name, "tin": company.tin},
        "place": about,
        // Старые кассы читают «store».
        "store": about,
        "cashier": user.display_name(),
        "device": device.name,
        // Программе для показа: права менеджера сервер проверяет сам на каждое изменение остатка.
        "manager": stock::is_manager_of(&user, &place),
    })))
}

/// Device.objects.get_or_create(uuid=..., defaults={"location": place, "name": name}).
fn device_for(conn: &mut PgConnection, uuid: Uuid, place: &Location, name: &str) -> AppResult<Device> {
    let find = |conn: &mut PgConnection| -> AppResult<Option<Device>> {
        Ok(companies_device::table.filter(companies_device::uuid.eq(uuid)).select(Device::as_select()).first(conn).optional()?)
    };
    if let Some(device) = find(conn)? {
        return Ok(device);
    }
    let created: Option<Device> = diesel::insert_into(companies_device::table)
        .values((
            companies_device::uuid.eq(uuid),
            companies_device::location_id.eq(place.id),
            companies_device::name.eq(name),
            companies_device::is_active.eq(true),
            companies_device::app_version.eq(""),
            companies_device::last_seen.eq(None::<Moment>),
            companies_device::created_at.eq(time::now()),
        ))
        .on_conflict(companies_device::uuid)
        .do_nothing()
        .returning(Device::as_returning())
        .get_result(conn)
        .optional()?;
    match created {
        Some(device) => Ok(device),
        // Тот же компьютер только что завёл соседний запрос.
        None => find(conn)?.ok_or_else(|| AppError::Internal(anyhow::anyhow!("компьютер пропал после конфликта"))),
    }
}

/// Касса выходит: сервер забывает её сессию (и сокет этой сессии получает denied).
fn logout(conn: &mut PgConnection, session: &Session) -> AppResult<Reply> {
    sessions::end_app(conn, &[session.token.id])?;
    Ok(Reply::ok(json!({"ok": true})))
}

// --- Каталог и остатки -------------------------------------------------------

/// Изменения каталога с прошлого раза. Без cursor отдаёт весь каталог.
fn catalog(conn: &mut PgConnection, call: &Call, session: &Session) -> AppResult<Reply> {
    let mut query =
        catalog_product::table.filter(catalog_product::company_id.nullable().eq(session.user.company_id)).into_boxed();
    let cursor = call.param("cursor");
    if let Some(cursor) = cursor.as_deref().filter(|c| !c.is_empty()) {
        let Some((moment, last_id)) = parse_cursor(cursor) else {
            return Ok(Reply::error(StatusCode::BAD_REQUEST, "Неверный курсор."));
        };
        query = query.filter(
            catalog_product::updated_at
                .gt(moment)
                .or(catalog_product::updated_at.eq(moment).and(catalog_product::id.gt(last_id))),
        );
    }
    let mut rows: Vec<Product> = query
        .order((catalog_product::updated_at.asc(), catalog_product::id.asc()))
        .limit(CATALOG_PAGE as i64 + 1)
        .select(Product::as_select())
        .load(conn)?;
    let more = rows.len() > CATALOG_PAGE;
    rows.truncate(CATALOG_PAGE);
    let mut next = cursor.unwrap_or_default();
    if let Some(last) = rows.last() {
        let edge = time::now() - CATALOG_LAG;
        next = if !more && last.updated_at > edge {
            format!("{}|0", time::isoformat(edge))
        } else {
            format!("{}|{}", time::isoformat(last.updated_at), last.id)
        };
    }
    let mut codes = barcodes(conn, &rows.iter().map(|p| p.id).collect::<Vec<_>>())?;
    let products: Vec<Value> = rows.iter().map(|p| product_json(p, codes.remove(&p.id).unwrap_or_default())).collect();
    // Категории компании целиком при каждом обмене: их мало, а переименование категории не
    // меняет товары и курсор бы его не заметил. Касса раскладывает по ним витрину.
    let categories: Vec<(i64, String)> = catalog_category::table
        .filter(catalog_category::company_id.nullable().eq(session.user.company_id))
        .order((catalog_category::name.asc(), catalog_category::id.asc()))
        .select((catalog_category::id, catalog_category::name))
        .load(conn)?;
    let categories: Vec<Value> = categories.into_iter().map(|(id, name)| json!({"id": id, "name": name})).collect();
    Ok(Reply::ok(json!({"products": products, "cursor": next, "more": more, "categories": categories})))
}

/// «isoformat|id»: время с поясом и id последнего товара (пусто — 0).
fn parse_cursor(cursor: &str) -> Option<(Moment, i64)> {
    let (stamp, last_id) = cursor.split_once('|').unwrap_or((cursor, ""));
    let moment = match time::parse_datetime(stamp)? {
        ParsedTime::Aware(moment) => moment.to_utc(),
        ParsedTime::Naive(_) => return None,
    };
    let last_id = if last_id.is_empty() {
        0
    } else {
        // int(): пробелы по краям, знак, подчёркивания; огромное число ничего не найдёт, как в Django.
        let (negative, magnitude) = py::parse_int(last_id, 10)?;
        let magnitude = i64::try_from(magnitude).unwrap_or(i64::MAX);
        if negative { -magnitude } else { magnitude }
    };
    Some((moment, last_id))
}

/// Штрихкоды товаров в порядке id (Barcode.Meta.ordering).
fn barcodes(conn: &mut PgConnection, product_ids: &[i64]) -> AppResult<HashMap<i64, Vec<String>>> {
    let rows: Vec<(i64, String)> = catalog_barcode::table
        .filter(catalog_barcode::product_id.eq_any(product_ids))
        .order(catalog_barcode::id.asc())
        .select((catalog_barcode::product_id, catalog_barcode::code))
        .load(conn)?;
    let mut out: HashMap<i64, Vec<String>> = HashMap::new();
    for (product_id, code) in rows {
        out.entry(product_id).or_default().push(code);
    }
    Ok(out)
}

/// product_json(): поля и их порядок как у кассы. price — str(Decimal) с двумя знаками.
pub fn product_json(product: &Product, codes: Vec<String>) -> Value {
    product_json_priced(product, codes, num::plain(product.sale_price))
}

fn product_json_priced(product: &Product, codes: Vec<String>, price: String) -> Value {
    json!({
        "id": product.id,
        "name": product.name,
        "sku": product.sku,
        "unit": display(product.unit_label(), &product.unit),
        "whole": product.whole_only(),
        "price": price,
        "barcodes": codes,
        "mxik": product.mxik,
        "package_code": product.package_code,
        "vat": product.vat_percent,
        "is_marked": product.is_marked,
        "active": product.is_active,
        "category": product.category_id,
    })
}

/// Ненулевые остатки места: {"<id товара>": "12.500"}.
fn stock_map(conn: &mut PgConnection, location_id: i64) -> AppResult<Value> {
    let rows: Vec<(i64, Decimal)> = stock_stock::table
        .filter(stock_stock::location_id.eq(location_id))
        .filter(stock_stock::qty.ne(Decimal::ZERO))
        .order(stock_stock::product_id.asc())
        .select((stock_stock::product_id, stock_stock::qty))
        .load(conn)?;
    Ok(Value::Object(
        rows.into_iter().map(|(product_id, qty)| (product_id.to_string(), Value::String(num::plain(qty)))).collect(),
    ))
}

/// Остатки своего места, а магазину ещё и подключённых складов, одним ответом.
fn stock_view(conn: &mut PgConnection, call: &Call, session: &Session) -> AppResult<Reply> {
    let place = &session.location;
    let latest = latest_release(conn, release_app::of(call.param("app").as_deref()))?;
    let own = stock_map(conn, place.id)?;
    let minimums: Map<String, Value> =
        stock::minimums(conn, place)?.into_iter().map(|(id, qty)| (id.to_string(), Value::String(num::plain(qty)))).collect();
    let mut warehouses = Vec::new();
    if place.is_store() {
        let linked: Vec<Location> = companies_location::table
            .filter(
                companies_location::id
                    .eq_any(links::table.filter(links::from_location_id.eq(place.id)).select(links::to_location_id)),
            )
            .filter(companies_location::is_active.eq(true))
            .order((companies_location::name.asc(), companies_location::id.asc()))
            .select(Location::as_select())
            .load(conn)?;
        for warehouse in linked {
            let stock = stock_map(conn, warehouse.id)?;
            warehouses.push(json!({"id": warehouse.id, "name": warehouse.name, "phone": warehouse.phone, "stock": stock}));
        }
    }
    Ok(Reply::ok(json!({
        "own": own,
        "store": own,
        // Минимумы своего места, уже с учётом общего из карточки товара: {"<id товара>": "10.000"}.
        "minimums": minimums,
        "warehouses": warehouses,
        // Касса сравнивает со своей версией и сразу проверяет обновление. Версия своей программы:
        // касса на GPUI спрашивает stock?app=gpui, без параметра — версия Tauri.
        "kassa_version": latest.map(|release| release.version).unwrap_or_default(),
    })))
}

// --- Обновление кассы --------------------------------------------------------

/// version_key(): «1.10.0» больше «1.9.3». Часть не число (по правилам int()) — пустой ключ,
/// он меньше любого.
fn version_key(version: &str) -> Vec<i128> {
    let mut key = Vec::new();
    for part in version.split('.') {
        let Some((negative, magnitude)) = py::parse_int(part, 10) else {
            return Vec::new();
        };
        let magnitude = i128::try_from(magnitude).unwrap_or(i128::MAX);
        key.push(if negative { -magnitude } else { magnitude });
    }
    key
}

/// KassaRelease.latest(): самая новая по номеру из выпущенных версий программы app (release_app);
/// при равных — первая по -created_at.
fn latest_release(conn: &mut PgConnection, app: &str) -> AppResult<Option<KassaRelease>> {
    let releases: Vec<KassaRelease> = releases_kassarelease::table
        .filter(releases_kassarelease::is_published.eq(true))
        .filter(releases_kassarelease::app.eq(app))
        .order((releases_kassarelease::created_at.desc(), releases_kassarelease::id.desc()))
        .select(KassaRelease::as_select())
        .load(conn)?;
    let mut best: Option<(Vec<i128>, KassaRelease)> = None;
    for release in releases {
        let key = version_key(&release.version);
        if best.as_ref().is_none_or(|(top, _)| key > *top) {
            best = Some((key, release));
        }
    }
    Ok(best.map(|(_, release)| release))
}

/// Обновление для updater-а Tauri: 204, если обновлять нечего. Открыт без входа: экран входа
/// тоже проверяет обновления, а подменить установщик нельзя, касса проверяет подпись.
/// Касса на GPUI добавляет app=gpui и получает в том же виде свой .exe и его подпись minisign;
/// без параметра версии сравниваются только с версиями Tauri.
fn kassa_update(conn: &mut PgConnection, context: &Context, call: &Call) -> AppResult<Reply> {
    let current = call.param("version").unwrap_or_default();
    if call.param("target").as_deref() != Some("windows") || call.param("arch").as_deref() != Some("x86_64") {
        return Ok(Reply::empty(StatusCode::NO_CONTENT));
    }
    let Some(latest) = latest_release(conn, release_app::of(call.param("app").as_deref()))? else {
        return Ok(Reply::empty(StatusCode::NO_CONTENT));
    };
    if version_key(&latest.version) <= version_key(&current) {
        return Ok(Reply::empty(StatusCode::NO_CONTENT));
    }
    Ok(Reply::ok(json!({
        "version": latest.version,
        "notes": latest.notes,
        "pub_date": time::isoformat(latest.created_at),
        "url": context.config.s3.url(&latest.installer),
        "signature": latest.signature,
    })))
}

// --- Обмен чеками ------------------------------------------------------------

/// Смены и чеки с кассы. Ошибка в одном чеке не мешает принять остальные: каждая запись
/// в своей транзакции, принятые остаются, даже если дальше запрос прервётся.
fn sync(conn: &mut PgConnection, call: &Call, session: &Session) -> AppResult<Reply> {
    only(session, place_kind::STORE)?;
    let data = body(call)?;
    let mut result = Map::new();
    for key in ["shifts", "sales"] {
        let empty = Vec::new();
        let rows = match py::get(&data, key) {
            Value::Array(rows) if rows.len() <= SYNC_LIMIT => rows,
            value if !py::truthy(value) => &empty,
            _ => return Ok(Reply::error(StatusCode::BAD_REQUEST, format!("За один раз не больше {SYNC_LIMIT} записей."))),
        };
        let mut answers = Map::new();
        for row in rows {
            let Value::Object(row) = row else {
                return Ok(Reply::error(StatusCode::BAD_REQUEST, BAD_FORMAT));
            };
            let saved = if key == "shifts" {
                sales::save_shift(conn, &session.device, &session.user, row).map(|_| ())
            } else {
                sales::save_sale(conn, &session.device, &session.user, row).map(|_| ())
            };
            let answer = match saved {
                Ok(()) => Value::Null,
                Err(AppError::Op(message)) => Value::String(message),
                // Остальное (ошибка базы, гонка) прерывает запрос, как исключение в Django.
                Err(other) => return Err(other),
            };
            answers.insert(py::str_of(py::get(row, "uuid")), answer);
        }
        result.insert(key.to_string(), Value::Object(answers));
    }
    Ok(Reply::ok(Value::Object(result)))
}

// --- Перемещения -------------------------------------------------------------

/// Перемещения магазина (в него и из него), новые первыми.
fn store_transfers(store: &Location) -> stock_transfer::BoxedQuery<'static, diesel::pg::Pg> {
    stock_transfer::table
        .filter(stock_transfer::source_id.eq(store.id).or(stock_transfer::target_id.eq(store.id)))
        .order(stock_transfer::id.desc())
        .into_boxed()
}

fn find_store_transfer(conn: &mut PgConnection, store: &Location, id: i64) -> AppResult<Option<Transfer>> {
    Ok(store_transfers(store).filter(stock_transfer::id.eq(id)).select(Transfer::as_select()).first(conn).optional()?)
}

/// transfer_json() для списка: места и строки читаются одним запросом на всех. Расхождения
/// считаются по тем же строкам (как stock::discrepancies), без своего запроса. Новые поля
/// после прежних: порядок, который знают старые кассы, не меняется.
fn transfers_json(conn: &mut PgConnection, transfers: &[Transfer], store: &Location) -> AppResult<Vec<Value>> {
    let ids: Vec<i64> = transfers.iter().map(|t| t.id).collect();
    let places: Vec<i64> = transfers.iter().flat_map(|t| [t.source_id, t.target_id]).collect();
    let names: HashMap<i64, String> = companies_location::table
        .filter(companies_location::id.eq_any(&places))
        .select((companies_location::id, companies_location::name))
        .load::<(i64, String)>(conn)?
        .into_iter()
        .collect();
    let rows: Vec<(TransferItem, Product)> = stock_transferitem::table
        .inner_join(catalog_product::table)
        .filter(stock_transferitem::transfer_id.eq_any(&ids))
        .order(stock_transferitem::id.asc())
        .select((TransferItem::as_select(), Product::as_select()))
        .load(conn)?;
    let mut items: HashMap<i64, Vec<Value>> = HashMap::new();
    let mut found: HashMap<i64, stock::Discrepancies> = HashMap::new();
    for (item, product) in rows {
        if !item.problem.is_empty() {
            let counts = found.entry(item.transfer_id).or_default();
            counts.problems += 1;
            counts.unsettled += i64::from(item.is_unsettled());
        }
        let qty = |value: Option<Decimal>| value.map(num::plain);
        items.entry(item.transfer_id).or_default().push(json!({
            "id": item.id,
            "product": item.product_id,
            "name": product.name,
            "unit": display(product.unit_label(), &product.unit),
            "requested": qty(item.requested_qty),
            "shipped": qty(item.shipped_qty),
            "received": qty(item.received_qty),
            "problem": item.problem,
            "problem_label": item.problem_label(),
            "note": item.note,
            "settled": item.settled,
            "settled_label": item.settled_label(),
        }));
    }
    let name = |id: i64| names.get(&id).cloned().unwrap_or_default();
    Ok(transfers
        .iter()
        .map(|t| {
            let incoming = t.target_id == store.id;
            let counts = found.get(&t.id).copied().unwrap_or_default();
            json!({
                "id": t.id,
                "number": t.number,
                "status": t.status,
                "status_label": display(t.status_label(), &t.status),
                "incoming": incoming,
                "partner": if incoming { name(t.source_id) } else { name(t.target_id) },
                "comment": t.comment,
                "reject_reason": t.reject_reason,
                "created_at": time::isoformat(t.created_at),
                "items": items.remove(&t.id).unwrap_or_default(),
                "receive_note": t.receive_note,
                "problems": counts.problems,
                "unsettled": counts.unsettled,
            })
        })
        .collect())
}

fn transfer_json(conn: &mut PgConnection, transfer: &Transfer, store: &Location) -> AppResult<Value> {
    Ok(transfers_json(conn, std::slice::from_ref(transfer), store)?.pop().unwrap_or_default())
}

fn list_transfers(conn: &mut PgConnection, session: &Session) -> AppResult<Reply> {
    only(session, place_kind::STORE)?;
    let store = &session.location;
    let rows: Vec<Transfer> = store_transfers(store).limit(100).select(Transfer::as_select()).load(conn)?;
    Ok(Reply::ok(json!({"transfers": transfers_json(conn, &rows, store)?})))
}

/// Заявка кассы на склад. Повтор того же uuid возвращает уже созданную.
fn order_transfer(conn: &mut PgConnection, call: &Call, session: &Session) -> AppResult<Reply> {
    only(session, place_kind::STORE)?;
    let store = &session.location;
    let data = body(call)?;
    let uuid = sales::parse_uuid(py::get(&data, "uuid"), "uuid заявки")?;
    let existing: Option<Transfer> =
        store_transfers(store).filter(stock_transfer::uuid.eq(uuid)).select(Transfer::as_select()).first(conn).optional()?;
    if let Some(existing) = existing {
        return Ok(Reply::ok(transfer_json(conn, &existing, store)?));
    }
    // filter(pk=data.get("warehouse") or 0): int() значения; не число — «Неверный формат данных.».
    let warehouse_id = match py::get(&data, "warehouse") {
        value if !py::truthy(value) => 0,
        value => match py::int_of(value) {
            Some(id) => id,
            None => return Ok(Reply::error(StatusCode::BAD_REQUEST, BAD_FORMAT)),
        },
    };
    let warehouse: Option<Location> = companies_location::table
        .filter(companies_location::id.eq(warehouse_id))
        .filter(
            companies_location::id
                .eq_any(links::table.filter(links::from_location_id.eq(store.id)).select(links::to_location_id)),
        )
        .select(Location::as_select())
        .first(conn)
        .optional()?;
    let Some(warehouse) = warehouse else {
        return Ok(Reply::error(StatusCode::BAD_REQUEST, "Магазин не подключён к этому складу."));
    };
    let comment = text_or_empty(py::get(&data, "comment"));
    let created = stock::request_transfer(conn, &session.user, store, &warehouse, py::get(&data, "items"), &comment, Some(uuid))?;
    let created = find_store_transfer(conn, store, created.id)?
        .ok_or_else(|| AppError::Internal(anyhow::anyhow!("новая заявка не найдена")))?;
    Ok(Reply::json(StatusCode::CREATED, transfer_json(conn, &created, store)?))
}

/// Магазин принимает поставку или отменяет свою заявку.
fn transfer_action(conn: &mut PgConnection, call: &Call, session: &Session, pk: &str, action: Action) -> AppResult<Reply> {
    only(session, place_kind::STORE)?;
    let store = &session.location;
    // get_object_or_404: число вне диапазона id тоже «не найдено».
    let Ok(id) = pk.parse::<i64>() else {
        return Ok(no_transfer());
    };
    if find_store_transfer(conn, store, id)?.is_none() {
        return Ok(no_transfer());
    }
    match action {
        Action::Receive => {
            let data = body(call)?;
            let empty = Value::Object(Map::new());
            let quantities = match py::get(&data, "quantities") {
                value if !py::truthy(value) => &empty,
                value => value,
            };
            let Value::Object(quantities) = quantities else {
                return Ok(Reply::error(StatusCode::BAD_REQUEST, BAD_FORMAT));
            };
            // Отметки расхождений и комментарий проверки. Кассы до 0.3.0 их не присылают:
            // тогда недостача и лишнее отмечаются по количеству.
            let problems = match py::get(&data, "problems") {
                value if !py::truthy(value) => None,
                Value::Object(problems) => Some(problems),
                _ => return Ok(Reply::error(StatusCode::BAD_REQUEST, BAD_FORMAT)),
            };
            let note = text_or_empty(py::get(&data, "note"));
            stock::receive_transfer_checked(conn, &session.user, id, Some(quantities), problems, &note)?;
        }
        Action::Cancel => {
            stock::cancel_transfer(conn, &session.user, id)?;
        }
    }
    let transfer = find_store_transfer(conn, store, id)?
        .ok_or_else(|| AppError::Internal(anyhow::anyhow!("перемещение пропало после действия")))?;
    Ok(Reply::ok(transfer_json(conn, &transfer, store)?))
}

/// Http404 от get_object_or_404: DRF отдаёт текст исключения Django как есть.
fn no_transfer() -> Reply {
    Reply::json(StatusCode::NOT_FOUND, json!({"detail": NO_TRANSFER}))
}

// --- Склад: приходы, поставщики, новые товары -------------------------------

/// Приходы склада с названием поставщика и числом строк (annotate(line_count=Count("items"))).
fn warehouse_receipts(
    conn: &mut PgConnection,
    warehouse: &Location,
    uuid: Option<Uuid>,
    id: Option<i64>,
    limit: i64,
) -> AppResult<Vec<Value>> {
    let mut query = stock_receipt::table
        .left_join(stock_supplier::table)
        .filter(stock_receipt::warehouse_id.eq(warehouse.id))
        .order(stock_receipt::id.desc())
        .limit(limit)
        .select((Receipt::as_select(), stock_supplier::name.nullable()))
        .into_boxed();
    if let Some(uuid) = uuid {
        query = query.filter(stock_receipt::uuid.eq(uuid));
    }
    if let Some(id) = id {
        query = query.filter(stock_receipt::id.eq(id));
    }
    let rows: Vec<(Receipt, Option<String>)> = query.load(conn)?;
    let ids: Vec<i64> = rows.iter().map(|(receipt, _)| receipt.id).collect();
    let counts: HashMap<i64, i64> = stock_receiptitem::table
        .filter(stock_receiptitem::receipt_id.eq_any(&ids))
        .group_by(stock_receiptitem::receipt_id)
        .select((stock_receiptitem::receipt_id, diesel::dsl::count_star()))
        .load::<(i64, i64)>(conn)?
        .into_iter()
        .collect();
    Ok(rows
        .into_iter()
        .map(|(receipt, supplier)| {
            json!({
                "id": receipt.id,
                "uuid": receipt.uuid.map(|u| u.to_string()),
                "number": receipt.number,
                "created_at": time::isoformat(receipt.created_at),
                "supplier": supplier.unwrap_or_default(),
                "comment": receipt.comment,
                "lines": counts.get(&receipt.id).copied().unwrap_or(0),
                "canceled": receipt.canceled_at.is_some(),
            })
        })
        .collect())
}

fn list_receipts(conn: &mut PgConnection, session: &Session) -> AppResult<Reply> {
    only(session, place_kind::WAREHOUSE)?;
    Ok(Reply::ok(json!({"receipts": warehouse_receipts(conn, &session.location, None, None, 50)?})))
}

/// Приход со сканера; повтор с тем же uuid вернёт уже проведённый.
fn add_receipt(conn: &mut PgConnection, call: &Call, session: &Session) -> AppResult<Reply> {
    only(session, place_kind::WAREHOUSE)?;
    let warehouse = &session.location;
    let data = body(call)?;
    let uuid = sales::parse_uuid(py::get(&data, "uuid"), "номер документа")?;
    if let Some(done) = warehouse_receipts(conn, warehouse, Some(uuid), None, 1)?.pop() {
        return Ok(Reply::ok(done));
    }
    let Value::Array(items) = py::get(&data, "items") else {
        return Ok(Reply::error(StatusCode::BAD_REQUEST, BAD_FORMAT));
    };
    if !items.iter().all(Value::is_object) {
        return Ok(Reply::error(StatusCode::BAD_REQUEST, BAD_FORMAT));
    }
    let lines = Value::Array(with_costs(conn, warehouse.company_id, items)?);
    let supplier_name = py::cut(py::strip(&text_or_empty(py::get(&data, "supplier"))), 200);
    let comment = text_or_empty(py::get(&data, "comment"));
    let (user, place) = (&session.user, warehouse);
    let created = conn.transaction(|conn| {
        let supplier = if supplier_name.is_empty() {
            None
        } else {
            Some(stock::get_or_create_supplier(conn, place.company_id, &supplier_name)?)
        };
        stock::create_receipt(conn, user, place, &lines, supplier.as_ref(), &comment, Some(uuid))
    });
    let receipt = match created {
        Ok(receipt) => receipt,
        // Тот же приход пришёл дважды одновременно: второй получает уже проведённый.
        Err(AppError::Db(error)) if db::is_unique_violation(&error) => {
            return match warehouse_receipts(conn, warehouse, Some(uuid), None, 1)?.pop() {
                Some(done) => Ok(Reply::ok(done)),
                None => Err(AppError::Db(error)),
            };
        }
        Err(other) => return Err(other),
    };
    let created = warehouse_receipts(conn, warehouse, None, Some(receipt.id), 1)?
        .pop()
        .ok_or_else(|| AppError::Internal(anyhow::anyhow!("новый приход не найден")))?;
    Ok(Reply::json(StatusCode::CREATED, created))
}

/// Цену закупки со сканера не вводят: без cost берётся текущая из карточки товара.
///
/// Как в Django: в запрос цен идут только целые id (bool в Python тоже int), а строка без
/// цены получает цену товара, найденного по её значению product, или 0.
fn with_costs(conn: &mut PgConnection, company_id: i64, items: &[Value]) -> AppResult<Vec<Value>> {
    let whole = |value: &Value| -> Option<i64> {
        match value {
            Value::Bool(flag) => Some(i64::from(*flag)),
            Value::Number(number) => number.as_i64(),
            _ => None,
        }
    };
    let ids: Vec<i64> = items.iter().filter_map(|row| whole(&row["product"])).collect();
    let costs: HashMap<i64, Decimal> = catalog_product::table
        .filter(catalog_product::company_id.eq(company_id))
        .filter(catalog_product::id.eq_any(&ids))
        .select((catalog_product::id, catalog_product::cost_price))
        .load::<(i64, Decimal)>(conn)?
        .into_iter()
        .collect();
    // Ключ словаря Python: 5.0 == 5 и True == 1 находят ту же цену.
    let key = |value: &Value| -> Option<i64> {
        match value {
            Value::Number(number) => {
                number.as_i64().or_else(|| number.as_f64().filter(|f| f.fract() == 0.0 && f.abs() < 9.0e18).map(|f| f as i64))
            }
            other => whole(other),
        }
    };
    Ok(items
        .iter()
        .map(|row| {
            let mut row = row.as_object().cloned().unwrap_or_default();
            let missing = matches!(row.get("cost"), None | Some(Value::Null)) || row.get("cost") == Some(&json!(""));
            if missing {
                let cost = key(py::get(&row, "product")).and_then(|id| costs.get(&id));
                let cost = match cost {
                    Some(cost) => Value::String(num::plain(*cost)),
                    None => json!(0),
                };
                row.insert("cost".into(), cost);
            }
            Value::Object(row)
        })
        .collect())
}

fn suppliers(conn: &mut PgConnection, session: &Session) -> AppResult<Reply> {
    only(session, place_kind::WAREHOUSE)?;
    let names: Vec<String> = stock_supplier::table
        .filter(stock_supplier::company_id.eq(session.location.company_id))
        .order((stock_supplier::name.asc(), stock_supplier::id.asc()))
        .limit(500)
        .select(stock_supplier::name)
        .load(conn)?;
    Ok(Reply::ok(json!({"suppliers": names})))
}

/// Цена товара со склада: Decimal(str(value or "0") без пробелов, с точкой). Ответ — значение
/// с двумя знаками и его запись, как str() у Decimal в памяти Django («-0.00» для «-0»).
fn parse_price(value: &Value) -> Option<(Decimal, String)> {
    let raw = if py::truthy(value) { py::str_of(value) } else { "0".to_string() };
    let cleaned = raw.replace(' ', "").replace(',', ".");
    let cleaned = py::strip(&cleaned);
    // Decimal() убирает пробелы только по краям: неразрывный пробел внутри — ошибка.
    if cleaned.contains('\u{a0}') {
        return None;
    }
    let limit = Decimal::from(100_000_000_000i64);
    let price = match num::parse_text(cleaned) {
        Parsed::Number(number) if number >= Decimal::ZERO && number < limit => num::quantize(number, num::MONEY_DP),
        // Отброшенные цифры не нули: ровно половина копейки здесь на деле чуть больше половины.
        Parsed::Inexact(cut) if !cut.is_sign_negative() && cut < limit => num::quantize_half_up(cut, num::MONEY_DP),
        _ => return None,
    };
    let negative_zero = price.is_zero() && cleaned.starts_with('-');
    let text = if negative_zero { format!("-{}", num::plain(price)) } else { num::plain(price) };
    Some((price, text))
}

/// Новый товар по штрихкоду, которого нет в каталоге. Остальное можно дополнить в кабинете.
/// Новый товар компании. Заводят и склад (неизвестный штрихкод при приёмке), и касса магазина
/// («Новый товар» в «Товарах»): остальное дополняют в кабинете.
fn add_product(conn: &mut PgConnection, call: &Call, session: &Session) -> AppResult<Reply> {
    let data = body(call)?;
    let company_id = session.location.company_id;
    let name = py::cut(py::strip(&text_or_empty(py::get(&data, "name"))), 250);
    let code = py::cut(py::strip(&text_or_empty(py::get(&data, "barcode"))), 64);
    let unit = match py::get(&data, "unit") {
        value if py::truthy(value) => py::str_of(value),
        _ => unit::PCS.to_string(),
    };
    if name.is_empty() {
        return Ok(Reply::error(StatusCode::BAD_REQUEST, "Введите название товара."));
    }
    if !unit::is_known(&unit) {
        return Ok(Reply::error(StatusCode::BAD_REQUEST, "Неизвестная единица."));
    }
    let (Some((price, price_text)), Some((cost, _))) =
        (parse_price(py::get(&data, "price")), parse_price(py::get(&data, "cost")))
    else {
        return Ok(Reply::error(StatusCode::BAD_REQUEST, "Цена указана неверно."));
    };
    // Минимум здесь можно указать сразу. Пусто (или старая касса) — не задан.
    let minimum = text_or_empty(py::get(&data, "minimum"));
    let minimum = py::strip(&minimum);
    if !code.is_empty() {
        let taken: Option<Product> = catalog_barcode::table
            .inner_join(catalog_product::table)
            .filter(catalog_barcode::company_id.eq(company_id))
            .filter(catalog_barcode::code.eq(&code))
            .order(catalog_barcode::id.asc())
            .select(Product::as_select())
            .first(conn)
            .optional()?;
        if let Some(taken) = taken {
            if !taken.is_active {
                let text = format!("Штрихкод у удалённого товара «{name}». Вернуть товар можно в кабинете.", name = taken.name);
                return Ok(Reply::error(StatusCode::CONFLICT, text));
            }
            let codes = barcodes(conn, &[taken.id])?.remove(&taken.id).unwrap_or_default();
            return Ok(Reply::json(
                StatusCode::CONFLICT,
                json!({"error": format!("Штрихкод уже у товара «{name}».", name = taken.name), "product": product_json(&taken, codes)}),
            ));
        }
    }
    let created = conn.transaction(|conn| -> AppResult<Product> {
        let now = time::now();
        let product: Product = diesel::insert_into(catalog_product::table)
            .values((
                catalog_product::company_id.eq(company_id),
                catalog_product::name.eq(&name),
                catalog_product::sku.eq(""),
                catalog_product::unit.eq(&unit),
                catalog_product::sale_price.eq(price),
                catalog_product::cost_price.eq(cost),
                catalog_product::min_stock.eq(num::quantize(Decimal::ZERO, num::QTY_DP)),
                catalog_product::mxik.eq(""),
                catalog_product::package_code.eq(""),
                catalog_product::vat_percent.eq(0i16),
                catalog_product::is_marked.eq(false),
                catalog_product::is_active.eq(true),
                catalog_product::created_at.eq(now),
                catalog_product::updated_at.eq(now),
                catalog_product::category_id.eq(None::<i64>),
            ))
            .returning(Product::as_returning())
            .get_result(conn)?;
        events::notify_catalog(conn, company_id)?;
        if !code.is_empty() {
            diesel::insert_into(catalog_barcode::table)
                .values((
                    catalog_barcode::company_id.eq(company_id),
                    catalog_barcode::product_id.eq(product.id),
                    catalog_barcode::code.eq(&code),
                ))
                .execute(conn)?;
            events::notify_catalog(conn, company_id)?;
        }
        if !minimum.is_empty() {
            let qty = stock::parse_qty(&Value::String(minimum.to_string()), &product, true)?;
            stock::set_minimum(conn, &session.location, &product, qty)?;
        }
        Ok(product)
    });
    let product = match created {
        Ok(product) => product,
        Err(AppError::Db(DbError::DatabaseError(kind, _))) if is_integrity(&kind) => {
            return Ok(Reply::error(StatusCode::CONFLICT, "Такой товар уже есть."));
        }
        Err(other) => return Err(other),
    };
    let codes = barcodes(conn, &[product.id])?.remove(&product.id).unwrap_or_default();
    Ok(Reply::json(StatusCode::CREATED, product_json_priced(&product, codes, price_text)))
}

/// IntegrityError в Django: нарушение уникальности, ключа, NOT NULL или CHECK.
fn is_integrity(kind: &DatabaseErrorKind) -> bool {
    matches!(
        kind,
        DatabaseErrorKind::UniqueViolation
            | DatabaseErrorKind::ForeignKeyViolation
            | DatabaseErrorKind::NotNullViolation
            | DatabaseErrorKind::CheckViolation
    )
}

// --- Оприходование и списание из программы ----------------------------------

/// Сколько последних изменений остатка отдаёт GET adjustments.
pub const ADJUSTMENTS_SHOWN: i64 = 30;

const NEED_MANAGER: &str = "Нужны логин и пароль менеджера.";
/// Один текст на неизвестный логин, отключённого и неверный пароль: ответ не подсказывает, какие логины есть.
const BAD_MANAGER: &str = "Неверный логин или пароль менеджера.";
/// Длиннее не бывает (логином служит и почта, до 254 знаков). Такие логин и пароль не проверяются:
/// пока считается пароль, они живут вне бюджета памяти, тело запроса к этому времени уже отпущено.
const MAX_MANAGER_LOGIN: usize = 254;
const MAX_MANAGER_PASSWORD: usize = 4096;

/// Права менеджера в программе и последние изменения остатков места, новые первыми.
fn list_adjustments(conn: &mut PgConnection, session: &Session) -> AppResult<Reply> {
    let place = &session.location;
    let rows: Vec<Adjustment> = stock_adjustment::table
        .filter(stock_adjustment::location_id.eq(place.id))
        .order(stock_adjustment::id.desc())
        .limit(ADJUSTMENTS_SHOWN)
        .select(Adjustment::as_select())
        .load(conn)?;
    Ok(Reply::ok(json!({
        "manager": stock::is_manager_of(&session.user, place),
        "has_manager": stock::has_manager(conn, place)?,
        "adjustments": adjustments_json(conn, &rows)?,
    })))
}

/// Изменения остатка со строками и именами: строки и люди читаются одним запросом на всех.
fn adjustments_json(conn: &mut PgConnection, adjustments: &[Adjustment]) -> AppResult<Vec<Value>> {
    let ids: Vec<i64> = adjustments.iter().map(|a| a.id).collect();
    let rows: Vec<(AdjustmentItem, Product)> = stock_adjustmentitem::table
        .inner_join(catalog_product::table)
        .filter(stock_adjustmentitem::adjustment_id.eq_any(&ids))
        .order(stock_adjustmentitem::id.asc())
        .select((AdjustmentItem::as_select(), Product::as_select()))
        .load(conn)?;
    let mut items: HashMap<i64, Vec<Value>> = HashMap::new();
    for (item, product) in rows {
        items.entry(item.adjustment_id).or_default().push(json!({
            "product": item.product_id,
            "name": product.name,
            "unit": display(product.unit_label(), &product.unit),
            "before": num::plain(item.before),
            "delta": num::plain(item.delta),
            "after": num::plain(item.after()),
        }));
    }
    let people: Vec<i64> = adjustments.iter().flat_map(|a| [a.created_by_id, a.approved_by_id]).flatten().collect();
    let names: HashMap<i64, String> = users_user::table
        .filter(users_user::id.eq_any(&people))
        .select(User::as_select())
        .load::<User>(conn)?
        .into_iter()
        .map(|user| (user.id, user.display_name().to_string()))
        .collect();
    let name = |id: Option<i64>| id.and_then(|id| names.get(&id).cloned());
    Ok(adjustments
        .iter()
        .map(|a| {
            json!({
                "id": a.id,
                "uuid": a.uuid.map(|u| u.to_string()),
                "number": a.number,
                "kind": a.kind,
                "kind_label": display(a.kind_label(), &a.kind),
                "reason": a.reason,
                "created_at": time::isoformat(a.created_at),
                // Пользователя могли удалить: тогда пусто, как у partner перемещения.
                "user": name(a.created_by_id).unwrap_or_default(),
                "approved_by": name(a.approved_by_id),
                "items": items.remove(&a.id).unwrap_or_default(),
            })
        })
        .collect())
}

fn adjustment_json(conn: &mut PgConnection, adjustment: &Adjustment) -> AppResult<Value> {
    Ok(adjustments_json(conn, std::slice::from_ref(adjustment))?.pop().unwrap_or_default())
}

/// Документ из программы после проверки: строки уже разобраны, причина обрезана.
struct Order {
    uuid: Uuid,
    kind: String,
    reason: String,
    items: Value,
}

/// Логин и пароль менеджера из запроса. Debug нарочно нет: пароль не должен попасть ни в какой вывод.
struct Credentials {
    username: String,
    password: String,
}

/// Что подтверждает менеджер.
enum Task {
    /// Оприходование или списание: только менеджер места.
    Adjust(Order),
    /// Минимум товара здесь: менеджер места или руководитель компании.
    Minimum { product: i64, qty: Decimal },
    /// Удаление товара: менеджер склада или руководитель компании.
    Remove { product: i64 },
}

impl Task {
    fn allowed(&self, user: &User, place: &Location) -> bool {
        match self {
            Task::Adjust(_) => stock::is_manager_of(user, place),
            Task::Minimum { .. } | Task::Remove { .. } => stock::may_confirm(user, place),
        }
    }

    fn run(&self, conn: &mut PgConnection, session: &Session, approver: Option<&User>) -> AppResult<Reply> {
        let place = &session.location;
        match self {
            Task::Adjust(order) => make_adjustment(conn, session, order, approver),
            Task::Minimum { product, qty } => {
                let product = stock::active_product(conn, place.company_id, *product)?;
                stock::set_minimum(conn, place, &product, *qty)?;
                Ok(Reply::ok(json!({"product": product.id, "minimum": num::plain(*qty)})))
            }
            Task::Remove { product } => {
                let removed = stock::remove_product(conn, place.company_id, *product)?;
                let codes = barcodes(conn, &[removed.id])?.remove(&removed.id).unwrap_or_default();
                Ok(Reply::ok(product_json(&removed, codes)))
            }
        }
    }
}

/// Действие, которое ждёт проверки менеджера, вместе с сессией программы.
struct Pending {
    session: Session,
    task: Task,
    manager: Credentials,
}

/// Чем кончилась первая часть запроса.
enum Step {
    Done(Reply),
    Confirm(Box<Pending>),
}

/// Оприходование, списание, минимум и удаление товара из программы. Менеджер места делает это сам;
/// за другого вошедшего логин и пароль вводит тот, кому это можно ([`Task::allowed`]). Пароль считается без соединения с базой
/// и уже без тела запроса, как при входе.
pub async fn adjust(state: &AppState, context: &Context, call: Call) -> Reply {
    reply_of(adjust_confirmed(state, context, call).await)
}

async fn adjust_confirmed(state: &AppState, context: &Context, call: Call) -> AppResult<Reply> {
    let ip = crate::auth::client_ip(&call.headers, call.peer);
    // Тело и его место в бюджете памяти отпускаются вместе с call в конце первой части.
    let pending = match state.db.run(move |conn| prepare(conn, &call)).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Confirm(pending) => pending,
    };
    let Pending { session, task, manager: Credentials { username, password } } = *pending;
    if context.limits.is_blocked(&ip, &username) {
        return Ok(Reply::error(StatusCode::TOO_MANY_REQUESTS, limits::MESSAGE));
    }
    let approver = crate::auth::authenticate_pooled(&state.db, &username, &password).await?;
    drop(password);
    let Some(approver) = approver else {
        context.limits.note_failure(&ip, &username);
        return Ok(Reply::error(StatusCode::FORBIDDEN, BAD_MANAGER));
    };
    context.limits.reset(&ip, &username);
    let place = &session.location;
    if !task.allowed(&approver, place) {
        return Ok(Reply::error(
            StatusCode::FORBIDDEN,
            format!("{user} не менеджер «{place}».", user = approver.display_name(), place = place.name),
        ));
    }
    state.db.run(move |conn| task.run(conn, &session, Some(&approver))).await
}

/// Первая часть: вход по токену, тело и само действие, проверенное до пароля.
fn prepare(conn: &mut PgConnection, call: &Call) -> AppResult<Step> {
    let Some(session) = auth::authenticate(conn, &call.headers, call.peer)? else {
        return Err(AppError::Unauthorized(NOT_AUTHENTICATED.into()));
    };
    let company_id = session.location.company_id;
    match call.route {
        Route::Minimum(id) => {
            let data = body(call)?;
            let product = stock::active_product(conn, company_id, id)?;
            let qty = stock::parse_qty(py::get(&data, "qty"), &product, true)?;
            confirm(conn, session, Task::Minimum { product: id, qty }, &data)
        }
        Route::ProductRemove(id) => {
            only(&session, place_kind::WAREHOUSE)?;
            let data = body(call)?;
            let product = stock::active_product(conn, company_id, id)?;
            stock::can_remove(conn, &product)?;
            confirm(conn, session, Task::Remove { product: id }, &data)
        }
        _ => prepare_adjustment(conn, call, session),
    }
}

/// Кому можно — делает сразу, за остальных нужен логин и пароль менеджера из блока manager.
fn confirm(conn: &mut PgConnection, session: Session, task: Task, data: &Map<String, Value>) -> AppResult<Step> {
    if task.allowed(&session.user, &session.location) {
        return task.run(conn, &session, None).map(Step::Done);
    }
    let field = |key: &str| match py::get(data, "manager") {
        Value::Object(block) => text_or_empty(py::get(block, key)),
        _ => String::new(),
    };
    let (username, password) = (py::strip(&field("username")).to_string(), field("password"));
    if username.is_empty() || password.is_empty() {
        return Ok(Step::Done(Reply::error(StatusCode::FORBIDDEN, NEED_MANAGER)));
    }
    if username.chars().count() > MAX_MANAGER_LOGIN || password.chars().count() > MAX_MANAGER_PASSWORD {
        return Ok(Step::Done(Reply::error(StatusCode::FORBIDDEN, BAD_MANAGER)));
    }
    Ok(Step::Confirm(Box::new(Pending { session, task, manager: Credentials { username, password } })))
}

/// Что будет при удалении товара: unused — с ним ещё ничего не делали. Нельзя — ошибка с причиной.
fn removal_view(conn: &mut PgConnection, session: &Session, id: i64) -> AppResult<Reply> {
    only(session, place_kind::WAREHOUSE)?;
    let product = stock::active_product(conn, session.location.company_id, id)?;
    let unused = stock::can_remove(conn, &product)?;
    Ok(Reply::ok(
        json!({"product": product.id, "unused": unused, "manager": stock::may_confirm(&session.user, &session.location)}),
    ))
}

/// Оприходование и списание: повтор, документ и кто его подтверждает. Менеджер места проводит
/// документ сразу; за остальных нужен менеджер, если он у места есть.
fn prepare_adjustment(conn: &mut PgConnection, call: &Call, session: Session) -> AppResult<Step> {
    let place = &session.location;
    let data = body(call)?;
    let uuid = sales::parse_uuid(py::get(&data, "uuid"), "номер документа")?;
    // Повтор после обрыва связи: документ уже проведён, подтверждать нечего.
    if let Some(done) = stock::find_adjustment(conn, place, uuid)? {
        return Ok(Step::Done(Reply::ok(adjustment_json(conn, &done)?)));
    }
    let kind = text_or_empty(py::get(&data, "kind"));
    if kind != adjustment_kind::ADD && kind != adjustment_kind::WRITEOFF {
        return Ok(Step::Done(Reply::error(StatusCode::BAD_REQUEST, "Неизвестный вид изменения.")));
    }
    let reason = py::cut(py::strip(&text_or_empty(py::get(&data, "reason"))), 300);
    if reason.is_empty() {
        return Ok(Step::Done(Reply::error(StatusCode::BAD_REQUEST, "Укажите причину.")));
    }
    // Строки проверяются до пароля: ошибка в документе не тратит попытку менеджера. Дальше идут
    // разобранные строки, а не всё, что прислала программа.
    let lines = stock::parse_lines(conn, session.user.company_id, py::get(&data, "items"), false, false)?;
    let items = lines.iter().map(|line| json!({"product": line.product.id, "qty": num::plain(line.qty)})).collect();
    let order = Order { uuid, kind, reason, items: Value::Array(items) };
    if !stock::is_manager_of(&session.user, place) && !stock::has_manager(conn, place)? {
        let text = format!(
            "Добавлять и списывать товар может только менеджер. У «{place}» менеджера нет: обратитесь к администраторам.",
            place = place.name
        );
        return Ok(Step::Done(Reply::error(StatusCode::FORBIDDEN, text)));
    }
    confirm(conn, session, Task::Adjust(order), &data)
}

/// Проводит документ. Тот же uuid, только что проведённый соседним запросом, отдаётся как готовый.
fn make_adjustment(conn: &mut PgConnection, session: &Session, order: &Order, approver: Option<&User>) -> AppResult<Reply> {
    let place = &session.location;
    let Order { uuid, kind, reason, items } = order;
    match stock::create_adjustment_with(conn, &session.user, place, kind, items, reason, Some(*uuid), approver) {
        Ok(made) => Ok(Reply::json(StatusCode::CREATED, adjustment_json(conn, &made)?)),
        Err(AppError::Db(error)) if db::is_unique_violation(&error) => match stock::find_adjustment(conn, place, *uuid)? {
            Some(done) => Ok(Reply::ok(adjustment_json(conn, &done)?)),
            None => Err(AppError::Db(error)),
        },
        Err(other) => Err(other),
    }
}

// --- Профиль и смена пароля -------------------------------------------------------

/// Кто вошёл в программу. Всё уже прочитано при проверке токена: запросов к базе больше нет.
fn profile_view(session: &Session) -> Reply {
    let (user, place) = (&session.user, &session.location);
    Reply::ok(json!({
        "name": user.name,
        "username": user.username,
        "role": user.role,
        "role_label": profile::role_label(user, Some(place)),
        "manager": stock::is_manager_of(user, place),
        "place": place.name,
        "place_kind": place.kind,
        "company": session.company.name,
        "device": session.device.name,
        // Вход этой сессии программы; last_login — последний вход в кабинет.
        "logged_in_at": time::isoformat(session.token.created_at),
        "last_login": user.last_login.map(time::isoformat),
    }))
}

/// Старый и новый пароль из запроса. Debug нарочно нет: пароли не должны попасть ни в какой вывод.
struct NewPassword {
    old: String,
    new: String,
}

/// Отказ смены пароля: одним текстом все проблемы, как их покажет окно программы.
fn password_refused(problems: &[String]) -> Reply {
    Reply::json(StatusCode::BAD_REQUEST, json!({"detail": problems.join(" ")}))
}

/// Смена своего пароля из программы. Старый пароль проверяется и новый хэш считается без
/// соединения с базой, как при входе; неверный старый пароль считается неудачным входом.
/// Остальные сессии программы и кабинета завершаются, эта сессия остаётся.
pub async fn change_password(state: &AppState, context: &Context, call: Call) -> Reply {
    reply_of(password_changed(state, context, call).await)
}

async fn password_changed(state: &AppState, context: &Context, call: Call) -> AppResult<Reply> {
    let ip = crate::auth::client_ip(&call.headers, call.peer);
    // Тело и его место в бюджете памяти отпускаются вместе с call в конце первой части.
    let (session, NewPassword { old, new }) = state.db.run(move |conn| read_new_password(conn, &call)).await?;
    let username = session.user.username.clone();
    if context.limits.is_blocked(&ip, &username) {
        return Ok(Reply::error(StatusCode::TOO_MANY_REQUESTS, limits::MESSAGE));
    }
    let mut problems = Vec::new();
    if old.is_empty() {
        problems.push("Введите старый пароль.".to_string());
    } else {
        let encoded = session.user.password.clone();
        // Длиннее предела пароль не совпадёт: считать его незачем, но попытка засчитывается.
        let right = old.chars().count() <= profile::MAX_PASSWORD
            && crate::auth::hashing(move || crate::auth::password::verify(&old, &encoded)).await?;
        if right {
            context.limits.reset(&ip, &username);
        } else {
            context.limits.note_failure(&ip, &username);
            problems.push(profile::WRONG_OLD.to_string());
        }
    }
    problems.extend(new_password_problems(&new, &username));
    if !problems.is_empty() {
        return Ok(password_refused(&problems));
    }
    let fresh = crate::auth::hashing(move || crate::auth::password::make(&new)).await?;
    let token = session.token.id;
    let saved = state.db.run(move |conn| profile::save_password(conn, &session.user, &fresh, profile::Keep::App(token))).await?;
    Ok(match saved {
        Some(_) => Reply::ok(json!({"detail": "Пароль изменён."})),
        None => password_refused(&[profile::WRONG_OLD.to_string()]),
    })
}

/// Новый пароль: обязателен, без ноль-байта и не длиннее предела, затем валидаторы с логином
/// (validate_password(password, user) у PasswordChangeForm).
fn new_password_problems(password: &str, username: &str) -> Vec<String> {
    if password.is_empty() {
        return vec!["Введите новый пароль.".into()];
    }
    if password.chars().count() > profile::MAX_PASSWORD {
        return vec![format!("Новый пароль слишком длинный: не больше {limit} символов.", limit = profile::MAX_PASSWORD)];
    }
    let mut problems = Vec::new();
    if password.contains('\0') {
        problems.push(format!("{}.", crate::cabinet::forms::NULL_CHARACTER));
    }
    problems.extend(crate::auth::validators::validate(password, Some(username)));
    problems
}

/// Первая часть: вход по токену и поля запроса.
fn read_new_password(conn: &mut PgConnection, call: &Call) -> AppResult<(Session, NewPassword)> {
    let Some(session) = auth::authenticate(conn, &call.headers, call.peer)? else {
        return Err(AppError::Unauthorized(NOT_AUTHENTICATED.into()));
    };
    let data = body(call)?;
    // Пароль берётся как есть, без strip(): пробелы по краям — часть пароля, как в формах Django.
    let field = |key: &str| match py::get(&data, key) {
        Value::String(text) => text.clone(),
        _ => String::new(),
    };
    let passwords = NewPassword { old: field("old_password"), new: field("new_password") };
    Ok((session, passwords))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_passwords_are_checked_with_the_login() {
        assert_eq!(new_password_problems("", "magazin1"), ["Введите новый пароль."]);
        assert_eq!(new_password_problems("magazin1x", "magazin1"), ["Введённый пароль слишком похож на Имя пользователя."]);
        assert_eq!(
            new_password_problems("12345678", "magazin1"),
            ["Введённый пароль слишком широко распространён.", "Введённый пароль состоит только из цифр."]
        );
        assert_eq!(new_password_problems("Ахмад\x001234", "magazin1"), ["Данные содержат запрещённый символ: ноль-байт."]);
        assert!(new_password_problems(&"x".repeat(profile::MAX_PASSWORD + 1), "magazin1")[0].contains("слишком длинный"));
        assert!(new_password_problems("Ахмад1234", "magazin1").is_empty());
    }

    #[test]
    fn versions_compare_as_python_int_tuples() {
        assert!(version_key("0.10.0") > version_key("0.9.5"));
        assert!(version_key("1.0.0") > version_key("0.99.99"));
        assert_eq!(version_key("1_0.2"), vec![10, 2]);
        assert_eq!(version_key(" 1 .+2"), vec![1, 2]);
        assert!(version_key("x.1").is_empty());
        assert!(version_key("").is_empty());
        assert!(version_key("1..2").is_empty());
        assert!(Vec::<i128>::new() < version_key("0.0.1"));
    }

    #[test]
    fn cursor_is_isoformat_and_id() {
        let (moment, id) = parse_cursor("2026-12-14T09:38:48.123456+00:00|42").unwrap();
        assert_eq!((time::isoformat(moment), id), ("2026-12-14T09:38:48.123456+00:00".to_string(), 42));
        assert_eq!(
            parse_cursor("2026-12-14T14:38:48+05:00").map(|(m, id)| (time::isoformat(m), id)),
            Some(("2026-12-14T09:38:48+00:00".into(), 0))
        );
        assert_eq!(parse_cursor("2026-12-14T09:38:48+00:00| 7 ").map(|(_, id)| id), Some(7));
        assert_eq!(parse_cursor("2026-12-14T09:38:48+00:00|-3").map(|(_, id)| id), Some(-3));
        for bad in ["abc", "2026-12-14T09:38:48", "2026-12-14T09:38:48+00:00|x", "2026-12-14T09:38:48+00:00|1.5", "|5"] {
            assert_eq!(parse_cursor(bad), None, "{bad}");
        }
    }

    #[test]
    fn prices_like_decimal_in_products_view() {
        let price = |value: Value| parse_price(&value).map(|(_, text)| text);
        assert_eq!(price(json!("45 000")), Some("45000.00".into()));
        assert_eq!(price(json!("12,5")), Some("12.50".into()));
        assert_eq!(price(json!(null)), Some("0.00".into()));
        assert_eq!(price(json!(0)), Some("0.00".into()));
        assert_eq!(price(json!(1.005)), Some("1.00".into()));
        assert_eq!(price(json!("0.015")), Some("0.02".into()));
        assert_eq!(price(json!("-0")), Some("-0.00".into()));
        assert_eq!(price(json!(" 7\u{a0}")), Some("7.00".into()));
        for bad in [
            json!("1\u{a0}000"),
            json!("-1"),
            json!("abc"),
            json!(true),
            json!("100000000000"),
            json!("1e11"),
            json!("NaN"),
            json!("Infinity"),
        ] {
            assert_eq!(price(bad.clone()), None, "{bad}");
        }
        assert_eq!(price(json!("99999999999.99")), Some("99999999999.99".into()));
    }
}
