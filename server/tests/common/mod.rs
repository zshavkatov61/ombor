//! Общее для интеграционных тестов: своя база на каждый тестовый файл, один сервер на файл,
//! «мир» с компанией, складами, магазинами и товарами (make_world из тестов Django).
//!
//! База: TEST_DATABASE_URL (по умолчанию Postgres из `make rust-test-db` на 127.0.0.1:55432).
//! Тесты одного файла идут параллельно в одной базе и не мешают друг другу: у каждого
//! теста своя компания и свои логины (префикс из счётчика).

#![allow(dead_code)]

use std::net::SocketAddr;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

use diesel::connection::SimpleConnection;
use diesel::prelude::*;
use ombor::app::{self, AppState};
use ombor::config::{Config, Environment, S3};
use ombor::db::{self, Db};
use ombor::models::{Company, Device, Location, Product, User};
use ombor::schema::*;
use ombor::{events, time};
use rust_decimal::Decimal;
use serde_json::{Value, json};
use std::str::FromStr;
use uuid::Uuid;

pub const PASSWORD: &str = "Parol-2026";

pub fn d(s: &str) -> Decimal {
    Decimal::from_str(s).unwrap()
}

pub struct Server {
    pub base: String,
    pub db: Db,
    pub state: AppState,
}

fn admin_url() -> String {
    std::env::var("TEST_DATABASE_URL").unwrap_or_else(|_| "postgres://ombor:ombor@127.0.0.1:55432/postgres".into())
}

fn database_name() -> String {
    let exe = std::env::current_exe().unwrap();
    let name = exe.file_stem().unwrap().to_string_lossy().to_string();
    // ombor_test_<файл>_<pid>: тестовые файлы и параллельные прогоны не делят базу.
    let base: String = name.split('-').next().unwrap_or("t").chars().filter(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
    format!("ombor_test_{}_{}", base, std::process::id())
}

fn with_database(url: &str, name: &str) -> String {
    match url.rsplit_once('/') {
        Some((head, _)) => format!("{head}/{name}"),
        None => format!("{url}/{name}"),
    }
}

pub fn test_config(database_url: String) -> Config {
    Config {
        environment: Environment::Test,
        app_name: "Ombor".into(),
        secret_key: "test-secret-key-that-is-long-enough-for-tests-0123456789".into(),
        database_url,
        db_pool_size: 16,
        bind: "127.0.0.1:0".parse().unwrap(),
        superuser_username: "admin".into(),
        superuser_password: None,
        s3: S3 {
            endpoint: "http://127.0.0.1:9".into(),
            public_url: "http://localhost:9000".into(),
            bucket: "ombor-bucket".into(),
            access_key: "test".into(),
            secret_key: "test".into(),
            region: "us-east-1".into(),
        },
        log_level: "warn".into(),
        csrf_trusted_origins: vec![],
    }
}

/// Правка настроек сервера тестового файла (например, адрес S3 для тестов загрузки).
static CONFIG_HOOK: OnceLock<fn(&mut Config)> = OnceLock::new();

/// Задаёт правку настроек; вызывать до первого server() в тестовом файле.
pub fn configure(hook: fn(&mut Config)) {
    let _ = CONFIG_HOOK.set(hook);
}

/// test_config с правкой из configure().
pub fn test_config_with(database_url: String) -> Config {
    let mut config = test_config(database_url);
    if let Some(hook) = CONFIG_HOOK.get() {
        hook(&mut config);
    }
    config
}

/// Сервер на случайном порту в своём потоке: живёт до конца тестового файла.
pub fn server() -> &'static Server {
    static SERVER: OnceLock<Server> = OnceLock::new();
    SERVER.get_or_init(|| {
        // SAFETY: до запуска сервера и первого хэширования пароля, в одном потоке инициализации.
        unsafe { std::env::set_var("OMBOR_PASSWORD_ITERATIONS", "1000") };
        let name = database_name();
        let mut admin = PgConnection::establish(&admin_url()).expect("нет тестового Postgres: make rust-test-db");
        // Базы прошлых прогонов этого файла: удаляются, если ими никто не пользуется.
        #[derive(QueryableByName)]
        struct Name {
            #[diesel(sql_type = diesel::sql_types::Text)]
            datname: String,
        }
        let prefix = name.rsplit_once('_').map(|(head, _)| format!("{head}_")).unwrap_or_default();
        let old: Vec<Name> = diesel::sql_query("SELECT datname FROM pg_database WHERE starts_with(datname, $1)")
            .bind::<diesel::sql_types::Text, _>(&prefix)
            .load(&mut admin)
            .unwrap_or_default();
        for old in old.into_iter().filter(|o| o.datname != name) {
            let _ = admin.batch_execute(&format!("DROP DATABASE IF EXISTS {}", old.datname));
        }
        // Два отдельных запроса: несколько команд в одном идут одной транзакцией, а DROP DATABASE так нельзя.
        admin.batch_execute(&format!("DROP DATABASE IF EXISTS {name} WITH (FORCE)")).unwrap();
        admin.batch_execute(&format!("CREATE DATABASE {name}")).unwrap();
        let url = with_database(&admin_url(), &name);
        let db = Db::connect(&url, 16).unwrap();
        db::migrate(&mut db.get().unwrap()).unwrap();
        let state = AppState::new(db.clone(), test_config_with(url.clone()));
        events::spawn_listener(url, state.hub.clone());
        // Пока LISTEN не действует, NOTIFY пропадает: тестам нужен слушатель с самого начала.
        let started = std::time::Instant::now();
        while !state.hub.is_listening() {
            assert!(started.elapsed() < std::time::Duration::from_secs(10), "слушатель событий не подключился");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let (sender, receiver) = std::sync::mpsc::channel();
        let router_state = state.clone();
        std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
            runtime.block_on(async move {
                let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                sender.send(listener.local_addr().unwrap()).unwrap();
                let app = app::router(router_state).into_make_service_with_connect_info::<SocketAddr>();
                axum::serve(listener, app).await.unwrap();
            });
        });
        let address = receiver.recv().unwrap();
        Server { base: format!("http://{address}"), db, state }
    })
}

pub fn conn() -> db::Conn {
    server().db.get().unwrap()
}

/// Отдельная пустая база для теста, который портит схему (миграции поверх базы Django).
/// Имя начинается как у базы файла: её уберёт следующий прогон вместе со старыми.
pub fn scratch_database(suffix: &str) -> String {
    // Сначала база файла: её создание убирает чужие базы с тем же началом имени.
    server();
    let name = format!("{}_{suffix}", database_name());
    let mut admin = PgConnection::establish(&admin_url()).unwrap();
    admin.batch_execute(&format!("DROP DATABASE IF EXISTS {name} WITH (FORCE)")).unwrap();
    admin.batch_execute(&format!("CREATE DATABASE {name}")).unwrap();
    with_database(&admin_url(), &name)
}

/// Убирает базу из scratch_database.
pub fn drop_scratch_database(url: &str) {
    let name = url.rsplit('/').next().unwrap_or_default();
    let mut admin = PgConnection::establish(&admin_url()).unwrap();
    let _ = admin.batch_execute(&format!("DROP DATABASE IF EXISTS {name} WITH (FORCE)"));
}

/// Уникальный префикс для логинов и названий в этом тесте.
pub fn prefix() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    format!("t{}x{}", std::process::id() % 10_000, NEXT.fetch_add(1, Ordering::Relaxed))
}

/// Компания с двумя складами и двумя магазинами. Магазин 1 подключён только к складу 1,
/// магазин 2 к обоим. Как make_world() в backend/tests/base.py.
pub struct World {
    pub prefix: String,
    pub company: Company,
    pub wh1: Location,
    pub wh2: Location,
    pub shop1: Location,
    pub shop2: Location,
    pub boss: User,
    pub wh1_user: User,
    pub wh2_user: User,
    pub shop1_user: User,
    pub shop2_user: User,
    pub tea: Product,
    pub sugar: Product,
    pub device: Device,
}

pub fn create_company(conn: &mut PgConnection, name: &str) -> Company {
    diesel::insert_into(companies_company::table)
        .values((
            companies_company::name.eq(name),
            companies_company::tin.eq(""),
            companies_company::phone.eq(""),
            companies_company::is_active.eq(true),
            companies_company::created_at.eq(time::now()),
        ))
        .returning(Company::as_returning())
        .get_result(conn)
        .unwrap()
}

/// Одобряет компанию пользователя, как администратор одобряет заявку с /signup/.
pub fn approve_company_of(username: &str) {
    let conn = &mut conn();
    let company_id: Option<i64> =
        users_user::table.filter(users_user::username.eq(username)).select(users_user::company_id).first(conn).unwrap();
    diesel::update(companies_company::table.find(company_id.unwrap()))
        .set(companies_company::is_approved.eq(true))
        .execute(conn)
        .unwrap();
}

pub fn create_location(conn: &mut PgConnection, company: &Company, kind: &str, name: &str) -> Location {
    diesel::insert_into(companies_location::table)
        .values((
            companies_location::company_id.eq(company.id),
            companies_location::kind.eq(kind),
            companies_location::name.eq(name),
            companies_location::address.eq(""),
            companies_location::phone.eq(""),
            companies_location::is_active.eq(true),
            companies_location::created_at.eq(time::now()),
        ))
        .returning(Location::as_returning())
        .get_result(conn)
        .unwrap()
}

/// Магазин заказывает со склада (Location.warehouses).
pub fn link(conn: &mut PgConnection, store: &Location, warehouse: &Location) {
    diesel::insert_into(companies_location_warehouses::table)
        .values((
            companies_location_warehouses::from_location_id.eq(store.id),
            companies_location_warehouses::to_location_id.eq(warehouse.id),
        ))
        .execute(conn)
        .unwrap();
}

pub fn create_user(conn: &mut PgConnection, username: &str, company: &Company, role: &str, location: Option<&Location>) -> User {
    diesel::insert_into(users_user::table)
        .values((
            users_user::password.eq(ombor::auth::password::make(PASSWORD)),
            users_user::is_superuser.eq(false),
            users_user::uid.eq(Uuid::new_v4()),
            users_user::username.eq(username),
            users_user::name.eq(""),
            users_user::gender.eq(""),
            users_user::is_staff.eq(false),
            users_user::is_active.eq(true),
            users_user::date_joined.eq(time::now()),
            users_user::company_id.eq(Some(company.id)),
            users_user::location_id.eq(location.map(|l| l.id)),
            users_user::role.eq(role),
        ))
        .returning(User::as_returning())
        .get_result(conn)
        .unwrap()
}

pub fn create_product(conn: &mut PgConnection, company: &Company, name: &str, unit: &str, price: &str) -> Product {
    let now = time::now();
    diesel::insert_into(catalog_product::table)
        .values((
            catalog_product::company_id.eq(company.id),
            catalog_product::name.eq(name),
            catalog_product::sku.eq(""),
            catalog_product::unit.eq(unit),
            catalog_product::sale_price.eq(ombor::num::quantize(d(price), 2)),
            catalog_product::cost_price.eq(ombor::num::quantize(Decimal::ZERO, 2)),
            catalog_product::min_stock.eq(ombor::num::quantize(Decimal::ZERO, 3)),
            catalog_product::mxik.eq(""),
            catalog_product::package_code.eq(""),
            catalog_product::vat_percent.eq(0i16),
            catalog_product::is_marked.eq(false),
            catalog_product::is_active.eq(true),
            catalog_product::created_at.eq(now),
            catalog_product::updated_at.eq(now),
        ))
        .returning(Product::as_returning())
        .get_result(conn)
        .unwrap()
}

pub fn create_barcode(conn: &mut PgConnection, product: &Product, code: &str) {
    diesel::insert_into(catalog_barcode::table)
        .values((
            catalog_barcode::company_id.eq(product.company_id),
            catalog_barcode::product_id.eq(product.id),
            catalog_barcode::code.eq(code),
        ))
        .execute(conn)
        .unwrap();
}

pub fn create_device(conn: &mut PgConnection, location: &Location, name: &str) -> Device {
    diesel::insert_into(companies_device::table)
        .values((
            companies_device::uuid.eq(Uuid::new_v4()),
            companies_device::location_id.eq(location.id),
            companies_device::name.eq(name),
            companies_device::is_active.eq(true),
            companies_device::app_version.eq(""),
            companies_device::created_at.eq(time::now()),
        ))
        .returning(Device::as_returning())
        .get_result(conn)
        .unwrap()
}

pub fn make_world() -> World {
    let conn = &mut conn();
    let p = prefix();
    let company = create_company(conn, &format!("Компания {p}"));
    let wh1 = create_location(conn, &company, "warehouse", "Склад 1");
    let wh2 = create_location(conn, &company, "warehouse", "Склад 2");
    let shop1 = create_location(conn, &company, "store", "Магазин 1");
    let shop2 = create_location(conn, &company, "store", "Магазин 2");
    link(conn, &shop1, &wh1);
    link(conn, &shop2, &wh1);
    link(conn, &shop2, &wh2);
    let boss = create_user(conn, &format!("{p}_boss"), &company, "company", None);
    let wh1_user = create_user(conn, &format!("{p}_wh1"), &company, "warehouse", Some(&wh1));
    let wh2_user = create_user(conn, &format!("{p}_wh2"), &company, "warehouse", Some(&wh2));
    let shop1_user = create_user(conn, &format!("{p}_shop1"), &company, "store", Some(&shop1));
    let shop2_user = create_user(conn, &format!("{p}_shop2"), &company, "store", Some(&shop2));
    let tea = create_product(conn, &company, "Чай", "pcs", "15000");
    let sugar = create_product(conn, &company, "Сахар", "kg", "12000");
    create_barcode(conn, &tea, "4780000000017");
    let device = create_device(conn, &shop1, "Касса 1");
    World { prefix: p, company, wh1, wh2, shop1, shop2, boss, wh1_user, wh2_user, shop1_user, shop2_user, tea, sugar, device }
}

/// Остаток товара в месте (0, если строки нет).
pub fn qty(location: &Location, product: &Product) -> Decimal {
    stock_stock::table
        .filter(stock_stock::location_id.eq(location.id))
        .filter(stock_stock::product_id.eq(product.id))
        .select(stock_stock::qty)
        .first(&mut conn())
        .optional()
        .unwrap()
        .unwrap_or(Decimal::ZERO)
}

/// Главный инвариант: сумма журнала по каждому месту и товару равна остатку.
pub fn journal_matches_stock() -> bool {
    #[derive(QueryableByName)]
    struct Mismatch {
        #[diesel(sql_type = diesel::sql_types::BigInt)]
        n: i64,
    }
    let row: Mismatch = diesel::sql_query(
        "SELECT count(*) AS n FROM stock_stock s
         LEFT JOIN (SELECT location_id, product_id, sum(delta) AS total FROM stock_movement GROUP BY 1, 2) m
           ON m.location_id = s.location_id AND m.product_id = s.product_id
         WHERE coalesce(m.total, 0) <> s.qty",
    )
    .get_result(&mut conn())
    .unwrap();
    row.n == 0
}

/// Строка документа {"product": id, "qty": "..."[, "cost": "..."]}.
pub fn line(product: &Product, amount: &str, cost: Option<&str>) -> Value {
    let mut row = json!({"product": product.id, "qty": amount});
    if let Some(cost) = cost {
        row["cost"] = json!(cost);
    }
    row
}

pub fn shift_data() -> Value {
    json!({
        "uuid": Uuid::new_v4().to_string(),
        "number": 1,
        "opened_at": time::isoformat(time::now()),
        "opening_cash": "0",
    })
}

pub fn sale_data(shift: &Value, product: &Product, amount: &str, price: &str) -> Value {
    let total = ombor::num::quantize(d(amount) * d(price), 2).to_string();
    json!({
        "uuid": Uuid::new_v4().to_string(),
        "shift": shift["uuid"],
        "kind": "sale",
        "number": 1,
        "sold_at": time::isoformat(time::now()),
        "total": total,
        "paid_cash": total,
        "paid_card": "0",
        "items": [{"product": product.id, "qty": amount, "price": price, "total": total}],
    })
}

/// HTTP-клиент с cookie (для кабинета и админки).
pub fn browser() -> reqwest::Client {
    reqwest::Client::builder().cookie_store(true).redirect(reqwest::redirect::Policy::none()).build().unwrap()
}

pub fn url(path: &str) -> String {
    format!("{}{}", server().base, path)
}

/// Приход на склад 1: чай 100 по 10000 и сахар 50,5 по 9000 (fill() из тестов Django).
pub fn fill(w: &World) -> ombor::models::Receipt {
    fill_with(w, "100", "50.5")
}

/// fill(w, tea=..., sugar=...)
pub fn fill_with(w: &World, tea: &str, sugar: &str) -> ombor::models::Receipt {
    let lines = json!([line(&w.tea, tea, Some("10000")), line(&w.sugar, sugar, Some("9000"))]);
    ombor::domain::stock::create_receipt(&mut conn(), &w.wh1_user, &w.wh1, &lines, None, "", None).unwrap()
}
