//! Основа сервера: миграции на чистой базе, здоровье, статика, события через NOTIFY.

mod common;

use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::http::{Request, StatusCode};
use common::*;
use diesel::connection::SimpleConnection;
use diesel::migration::{Migration, MigrationSource};
use diesel::pg::Pg;
use diesel::prelude::*;
use ombor::models::User;
use ombor::schema::*;
use serde_json::{Value, json};
use tower::ServiceExt;

#[tokio::test]
async fn health_and_static() {
    let base = &server().base;
    let health: serde_json::Value = reqwest::get(format!("{base}/healthcheck/")).await.unwrap().json().await.unwrap();
    assert_eq!(health, serde_json::json!({"status": "ok"}));
    let css = reqwest::get(format!("{base}/static/cabinet/app.css")).await.unwrap();
    assert_eq!(css.status(), 200);
    assert!(css.headers()["cache-control"].to_str().unwrap().contains("immutable"));
    assert_eq!(reqwest::get(format!("{base}/static/nope.css")).await.unwrap().status(), 404);
}

#[test]
fn baseline_creates_django_tables_and_reference_rows() {
    let conn = &mut conn();
    let types: i64 = django_content_type::table.count().get_result(conn).unwrap();
    let permissions: i64 = auth_permission::table.count().get_result(conn).unwrap();
    let migrations: i64 = django_migrations::table.count().get_result(conn).unwrap();
    assert_eq!((types, permissions, migrations), (29, 117, 27));
    // Повторный запуск миграций ничего не делает.
    assert!(ombor::db::migrate(conn).unwrap().is_empty());
}

#[test]
fn world_is_isolated_per_test() {
    let a = make_world();
    let b = make_world();
    assert_ne!(a.company.id, b.company.id);
    assert_ne!(a.shop1_user.username, b.shop1_user.username);
    assert!(journal_matches_stock());
}

#[test]
fn superuser_is_created_once() {
    let conn = &mut conn();
    // В тестовой базе могут быть суперпользователи из других тестов: проверяем только повтор.
    let first = ombor::cli::create_superuser(conn, &format!("{}_root", prefix()), "Root-pass-2026").unwrap();
    let second = ombor::cli::create_superuser(conn, &format!("{}_root2", prefix()), "Root-pass-2026").unwrap();
    assert!(!second, "второй суперпользователь не создаётся");
    let _ = first;
}

#[tokio::test]
async fn notify_reaches_members_of_the_group_after_commit() {
    let hub = server().state.hub.clone();
    let mut member = hub.join(vec!["place.999001".into()]);
    let mut other = hub.join(vec!["place.999002".into()]);
    let db = server().db.clone();
    db.tx(|conn| {
        ombor::events::notify(conn, "place.999001", "stock")?;
        Ok(())
    })
    .await
    .unwrap();
    let got = tokio::time::timeout(Duration::from_secs(3), member.events.recv()).await.unwrap();
    assert_eq!(got.as_deref(), Some("stock"));
    assert!(tokio::time::timeout(Duration::from_millis(300), other.events.recv()).await.is_err());
    // Откаченная транзакция ничего не сообщает.
    let _ = db
        .tx(|conn| {
            ombor::events::notify(conn, "place.999001", "catalog")?;
            Err::<(), _>(ombor::error::AppError::op("откат"))
        })
        .await;
    assert!(tokio::time::timeout(Duration::from_millis(400), member.events.recv()).await.is_err());
}

/// Сессия кассы магазина 1, как после входа в API: заголовок Authorization.
fn kassa_auth(w: &World) -> String {
    let token = ombor::auth::new_token();
    diesel::insert_into(users_devicetoken::table)
        .values((
            users_devicetoken::token_hash.eq(ombor::auth::hash_token(&token)),
            users_devicetoken::device_id.eq(w.device.id),
            users_devicetoken::user_id.eq(w.shop1_user.id),
            users_devicetoken::created_at.eq(ombor::time::now()),
            users_devicetoken::last_seen.eq(Some(ombor::time::now())),
        ))
        .execute(&mut conn())
        .unwrap();
    format!("Token {token}")
}

#[tokio::test]
async fn broken_times_and_numbers_are_row_errors_not_500() {
    let w = make_world();
    let auth = kassa_auth(&w);
    let client = reqwest::Client::new();
    // Короткая дата и буква в поясе: в Django 400, здесь была паника и 500.
    for cursor in ["2026-1-1", "2026-12-1|5", "2026-12-14T09:38+1é2|1", "2026-12-14T09:38+😀"] {
        let response =
            client.get(url("/api/v1/catalog")).query(&[("cursor", cursor)]).header("authorization", &auth).send().await.unwrap();
        assert_eq!(response.status(), 400, "{cursor}");
        assert_eq!(response.json::<Value>().await.unwrap(), json!({"error": "Неверный курсор."}), "{cursor}");
    }
    // Ошибка только у своей записи, остальные приняты; порядок в миллиарды не валит сервер.
    let shift = shift_data();
    let mut bad_time = shift_data();
    bad_time["opened_at"] = json!("2026-1-1");
    let mut bad_cash = shift_data();
    bad_cash["opening_cash"] = json!("1e-99999999999999999999");
    let mut tiny_cash = shift_data();
    tiny_cash["number"] = json!(2);
    tiny_cash["opening_cash"] = json!("1e-100000000");
    let first = sale_data(&shift, &w.tea, "1", "15000");
    let mut short = sale_data(&shift, &w.tea, "1", "15000");
    short["sold_at"] = json!("2026-1-1");
    let mut letter = sale_data(&shift, &w.tea, "1", "15000");
    letter["sold_at"] = json!("2026-12-14T09:38+1é2");
    let last = sale_data(&shift, &w.tea, "1", "15000");
    let batch = json!({"shifts": [shift, bad_time, bad_cash, tiny_cash], "sales": [first, short, letter, last]});
    let response = client.post(url("/api/v1/sync")).header("authorization", &auth).json(&batch).send().await.unwrap();
    assert_eq!(response.status(), 200);
    let answer: Value = response.json().await.unwrap();
    let uuid = |row: &Value| row["uuid"].as_str().unwrap().to_string();
    assert_eq!(
        answer["shifts"],
        json!({
            uuid(&shift): null,
            uuid(&bad_time): "Открытие смены: неверное время.",
            uuid(&bad_cash): "Деньги на начало: нужно число.",
            uuid(&tiny_cash): null,
        })
    );
    assert_eq!(
        answer["sales"],
        json!({
            uuid(&first): null,
            uuid(&short): "Время продажи: неверное время.",
            uuid(&letter): "Время продажи: неверное время.",
            uuid(&last): null,
        })
    );
    let cash: rust_decimal::Decimal = sales_shift::table
        .filter(sales_shift::uuid.eq(uuid::Uuid::parse_str(&uuid(&tiny_cash)).unwrap()))
        .select(sales_shift::opening_cash)
        .first(&mut conn())
        .unwrap();
    assert_eq!(cash.to_string(), "0.00");
}

#[test]
fn huge_exponents_give_django_messages() {
    use ombor::domain::stock::{parse_money, parse_qty};
    let w = make_world();
    let money = |v: &str| parse_money(&json!(v), "Деньги на начало").map(|d| d.to_string()).map_err(|e| e.to_string());
    let qty = |v: &str| parse_qty(&json!(v), &w.tea, false).map(|d| d.to_string()).map_err(|e| e.to_string());
    let err = |text: &str| Err::<String, String>(text.to_string());
    // Ответы Django 5.2 (stock.services) на те же строки.
    assert_eq!(money("1e-99999999999999999999"), err("Деньги на начало: нужно число."));
    assert_eq!(qty("1e-99999999999999999999"), err("Количество «Чай»: нужно число."));
    assert_eq!(money("1e-1000000000000"), Ok("0.00".to_string()));
    assert_eq!(qty("1e-1000000000000"), err("Количество «Чай»: не больше трёх знаков после запятой."));
    assert_eq!(money("-1e-1000000000000"), err("Деньги на начало: недопустимая сумма."));
    assert_eq!(qty("-1e-1000000000000"), err("Количество «Чай» должно быть больше нуля."));
    assert_eq!(money("1e1000000000000000000"), err("Деньги на начало: нужно число."));
    assert_eq!(qty("1e1000000000000000000"), err("Количество «Чай»: нужно число."));
    assert_eq!(money("1e999999999999999999"), err("Деньги на начало: недопустимая сумма."));
    assert_eq!(qty("1e999999999999999999"), err("Количество «Чай» слишком большое."));
}

#[tokio::test]
async fn stage_and_prod_send_plain_http_to_https() {
    let mut config = test_config(server().state.config.database_url.clone());
    config.environment = ombor::config::Environment::Prod;
    let app = ombor::app::router(ombor::app::AppState::new(server().db.clone(), config));
    let send = |method: &str, path: &str, headers: &[(&str, &str)]| {
        let mut request = Request::builder().method(method).uri(path).header("host", "shop.uz");
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        app.clone().oneshot(request.body(Body::empty()).unwrap())
    };
    // SECURE_SSL_REDIRECT: 301 на тот же адрес по https, без HSTS, но с остальными заголовками.
    let response = send("GET", "/login/?next=/stock/", &[]).await.unwrap();
    assert_eq!(response.status(), StatusCode::MOVED_PERMANENTLY);
    assert_eq!(response.headers()["location"], "https://shop.uz/login/?next=/stock/");
    assert!(response.headers().get("strict-transport-security").is_none());
    assert_eq!(response.headers()["x-content-type-options"], "nosniff");
    let response = send("GET", "/login/", &[("x-forwarded-proto", "http")]).await.unwrap();
    assert_eq!(response.headers()["location"], "https://shop.uz/login/");
    let response = send("POST", "/api/v1/login", &[]).await.unwrap();
    assert_eq!(response.status(), StatusCode::MOVED_PERMANENTLY);
    assert_eq!(response.headers()["location"], "https://shop.uz/api/v1/login");
    let response = send("GET", "/ws/kassa/", &[]).await.unwrap();
    assert_eq!(response.status(), StatusCode::MOVED_PERMANENTLY);
    // Исключения: /healthcheck/ (SECURE_REDIRECT_EXEMPT) и рукопожатие WebSocket.
    let response = send("GET", "/healthcheck/", &[]).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert!(response.headers().get("strict-transport-security").is_none());
    let handshake = [
        ("upgrade", "websocket"),
        ("connection", "Upgrade"),
        ("sec-websocket-version", "13"),
        ("sec-websocket-key", "dGhlIHNhbXBsZSBub25jZQ=="),
    ];
    assert_ne!(send("GET", "/ws/kassa/", &handshake).await.unwrap().status(), StatusCode::MOVED_PERMANENTLY);
    // По https страница открывается, HSTS только здесь.
    let response = send("GET", "/login/", &[("x-forwarded-proto", "https")]).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()["strict-transport-security"], "max-age=31536000; includeSubDomains; preload");
    // Хост не по правилам: 400, как DisallowedHost, а не переход на чужой адрес.
    let response = app
        .clone()
        .oneshot(Request::builder().uri("/login/").header("host", "evil.example/x").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    // dev и test без перехода и без HSTS, как в Django.
    let response = reqwest::get(url("/login/")).await.unwrap();
    assert_eq!(response.status(), 200);
    assert!(response.headers().get("strict-transport-security").is_none());
}

async fn wait_for(what: &str, check: impl Fn() -> bool) {
    let started = Instant::now();
    while !check() {
        assert!(started.elapsed() < Duration::from_secs(15), "не дождались: {what}");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn listener_comes_back_quickly_and_wakes_every_socket() {
    // Свой слушатель со своим именем: его соединение можно оборвать, не трогая сервер файла.
    let name = format!("ombor_probe_{}", std::process::id());
    let hub = Arc::new(ombor::events::Hub::default());
    ombor::events::spawn_listener(format!("{}?application_name={name}", server().state.config.database_url), hub.clone());
    wait_for("первый LISTEN", || hub.is_listening()).await;
    let mut kassa = hub.join(vec![ombor::events::group::ALL_KASSAS.into()]);
    // Первое подключение ничего не рассылает: пропускать было нечего.
    assert!(kassa.events.try_recv().is_err());
    for round in 1..=4 {
        let killed = diesel::sql_query("SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE application_name = $1")
            .bind::<diesel::sql_types::Text, _>(&name)
            .execute(&mut conn())
            .unwrap();
        assert_eq!(killed, 1);
        wait_for("обрыв замечен", || !hub.is_listening()).await;
        let lost = Instant::now();
        wait_for("LISTEN снова", || hub.is_listening()).await;
        // Раньше пауза росла с каждым перезапуском базы (0,5; 1; 2; 4 с) и не сбрасывалась.
        assert!(lost.elapsed() < Duration::from_secs(3), "переподключение {round}: {:?}", lost.elapsed());
        // NOTIFY без LISTEN пропали: все соединения получают повод сверить данные.
        let mut got = Vec::new();
        for _ in 0..3 {
            got.push(tokio::time::timeout(Duration::from_secs(3), kassa.events.recv()).await.unwrap().unwrap());
        }
        got.sort();
        assert_eq!(got, ["catalog", "stock", "transfers"], "переподключение {round}");
    }
}

#[derive(QueryableByName)]
struct Line {
    #[diesel(sql_type = diesel::sql_types::Text)]
    line: String,
}

/// Таблицы, которые меняют миграции после BASELINE: две миграции Django и миграции сервера.
const CHANGED_TABLES: &str = "'companies_device', 'stock_receipt', 'users_user', 'stock_transfer', 'stock_transferitem', \
     'stock_adjustment', 'releases_kassarelease'";

/// Столбцы по порядку (с умолчаниями), ограничения и индексы таблиц из CHANGED_TABLES.
fn schema_of(conn: &mut PgConnection) -> Vec<String> {
    diesel::sql_query(format!(
        "SELECT table_name || ' ' || row_number() OVER (PARTITION BY table_name ORDER BY ordinal_position) || ' ' ||
                column_name || ' ' || data_type || ' ' || is_nullable || ' ' || coalesce(column_default, '') AS line
           FROM information_schema.columns
          WHERE table_schema = 'public' AND table_name IN ({CHANGED_TABLES})
         UNION ALL
         SELECT conrelid::regclass::text || ' ' || conname || ' ' || pg_get_constraintdef(oid) FROM pg_constraint
          WHERE conrelid::regclass::text IN ({CHANGED_TABLES})
         UNION ALL
         SELECT tablename || ' ' || indexdef FROM pg_indexes
          WHERE schemaname = 'public' AND tablename IN ({CHANGED_TABLES})
         ORDER BY 1"
    ))
    .load::<Line>(conn)
    .unwrap()
    .into_iter()
    .map(|l| l.line)
    .collect()
}

/// Номера версий кассы, когда столбца app ещё нет (схема Django).
fn release_versions(conn: &mut PgConnection) -> Vec<String> {
    diesel::sql_query("SELECT version AS line FROM releases_kassarelease ORDER BY id")
        .load::<Line>(conn)
        .unwrap()
        .into_iter()
        .map(|l| l.line)
        .collect()
}

/// Миграции сервера после BASELINE, по порядку.
fn later_migrations() -> Vec<Box<dyn Migration<Pg>>> {
    let mut found: Vec<Box<dyn Migration<Pg>>> = MigrationSource::<Pg>::migrations(&ombor::db::MIGRATIONS)
        .unwrap()
        .into_iter()
        .filter(|m| m.name().version().to_string().as_str() > ombor::db::BASELINE)
        .collect();
    found.sort_by_key(|m| m.name().version().to_string());
    found
}

#[test]
fn django_database_gets_its_last_two_migrations_on_start() {
    let scratch = scratch_database("dj");
    let reference = schema_of(&mut conn());
    let later = later_migrations();
    let later_versions: Vec<String> = later.iter().map(|m| m.name().version().to_string()).collect();
    assert!(!later_versions.is_empty(), "миграции сервера после BASELINE");
    let all_versions: Vec<String> = std::iter::once(ombor::db::BASELINE.to_string()).chain(later_versions.clone()).collect();
    {
        let db = ombor::db::Db::connect(&scratch, 2).unwrap();
        let conn = &mut db.get().unwrap();
        ombor::db::migrate(conn).unwrap();
        let company = create_company(conn, "Компания Django");
        let shop = create_location(conn, &company, "store", "Магазин");
        let device = create_device(conn, &shop, "Касса");
        // INSERT Django без столбца app: после отката на Django версии кассы продолжают загружаться.
        conn.batch_execute(
            "INSERT INTO releases_kassarelease (version, installer, signature, notes, is_published, created_at)
             VALUES ('0.1.0', 'kassa/setup.exe', 'sig', '', true, now())",
        )
        .unwrap();
        let release_apps = |conn: &mut PgConnection| -> Vec<String> {
            diesel::sql_query("SELECT app || ' ' || version AS line FROM releases_kassarelease ORDER BY id")
                .load::<Line>(conn)
                .unwrap()
                .into_iter()
                .map(|l| l.line)
                .collect()
        };
        assert_eq!(release_apps(conn), ["tauri 0.1.0"]);
        // Схема коммита Django без companies.0002 и stock.0002 (DDL из sqlmigrate на Postgres, обратно).
        let to_django_head = "
            ALTER TABLE companies_device DROP CONSTRAINT companies_device_location_id_9f5bcdcb_fk_companies_location_id;
            ALTER TABLE companies_device RENAME COLUMN location_id TO store_id;
            ALTER TABLE companies_device ADD CONSTRAINT companies_device_store_id_09dcd80a_fk_companies_location_id
                FOREIGN KEY (store_id) REFERENCES companies_location (id) DEFERRABLE INITIALLY DEFERRED;
            ALTER TABLE stock_receipt DROP COLUMN uuid;
            DELETE FROM django_migrations
             WHERE (app, name) IN (('companies', '0002_device_location'), ('stock', '0002_receipt_uuid'));";
        // Таблицы базы Django ещё и без столбцов миграций сервера: их down.sql, от новых к старым.
        // Отметки в __diesel_schema_migrations при этом остаются, как при восстановлении копии.
        let to_django_tables = |conn: &mut PgConnection| {
            for migration in later.iter().rev() {
                migration.revert(conn).unwrap();
            }
            conn.batch_execute(to_django_head).unwrap();
        };
        let migrations = |conn: &mut PgConnection| -> i64 { django_migrations::table.count().get_result(conn).unwrap() };
        let baseline = |conn: &mut PgConnection| -> Vec<String> {
            diesel::sql_query("SELECT version AS line FROM __diesel_schema_migrations ORDER BY version")
                .load::<Line>(conn)
                .unwrap()
                .into_iter()
                .map(|l| l.line)
                .collect()
        };
        // 1. Первый запуск на боевой базе Django: обе миграции применяются, схема отмечается как
        // BASELINE, миграции сервера выполняются.
        to_django_tables(conn);
        conn.batch_execute("DROP TABLE __diesel_schema_migrations").unwrap();
        assert_eq!(ombor::db::migrate(conn).unwrap(), later_versions);
        assert_eq!(schema_of(conn), reference);
        assert_eq!((migrations(conn), baseline(conn)), (27, all_versions.clone()));
        let location: i64 = companies_device::table.find(device.id).select(companies_device::location_id).first(conn).unwrap();
        assert_eq!(location, shop.id);
        // Версии из базы Django — версии Tauri; номер уникален уже в пределах программы.
        assert_eq!(release_apps(conn), ["tauri 0.1.0"]);
        conn.batch_execute(
            "INSERT INTO releases_kassarelease (app, version, installer, signature, notes, is_published, created_at)
             VALUES ('gpui', '0.1.0', 'kassa/gpui.exe', 'sig', '', true, now())",
        )
        .unwrap();
        assert_eq!(release_apps(conn), ["tauri 0.1.0", "gpui 0.1.0"]);
        // 2. Поверх нашей базы восстановили копию до перехода: отметки есть, схема старая. Миграции
        // сервера, чьих столбцов нет, выполняются снова: иначе каждый запрос падал бы с 500.
        // Версии GPUI откат убирает: без столбца app кассы на Tauri приняли бы их за свои.
        to_django_tables(conn);
        assert_eq!(release_versions(conn), ["0.1.0"]);
        assert_eq!(ombor::db::migrate(conn).unwrap(), later_versions);
        assert_eq!((schema_of(conn), migrations(conn)), (reference.clone(), 27));
        assert_eq!(baseline(conn), all_versions);
        assert_eq!(release_apps(conn), ["tauri 0.1.0"]);
        assert!(ombor::db::migrate(conn).unwrap().is_empty());
        // 3. Прежняя версия оборвалась между созданием таблицы отметок и отметкой. Столбцы миграций
        // сервера здесь уже есть: их DDL с IF NOT EXISTS проходит повторно без ошибки.
        conn.batch_execute("DELETE FROM __diesel_schema_migrations").unwrap();
        assert_eq!(ombor::db::migrate(conn).unwrap(), later_versions);
        assert_eq!((schema_of(conn), baseline(conn)), (reference.clone(), all_versions.clone()));
        // 4. Нет более ранней миграции: сервер не стартует и ничего не меняет.
        to_django_tables(conn);
        conn.batch_execute("DELETE FROM django_migrations WHERE app = 'releases'").unwrap();
        let error = ombor::db::migrate(conn).unwrap_err().to_string();
        assert!(error.contains("не хватает миграций: releases.0001_kassa_release. Примените их в Django"), "{error}");
        assert_eq!(migrations(conn), 24);
        let old = diesel::sql_query(
            "SELECT column_name::text AS line FROM information_schema.columns
              WHERE table_schema = 'public' AND table_name = 'companies_device' AND column_name = 'store_id'",
        )
        .load::<Line>(conn)
        .unwrap();
        assert_eq!(old.len(), 1, "транзакция откатилась, столбец прежний");
    }
    drop_scratch_database(&scratch);
}

fn insert_session(user: &User, data: &str) -> String {
    let key = ombor::auth::random_key(32);
    let conn = &mut conn();
    let now = ombor::time::now();
    diesel::insert_into(django_session::table)
        .values((
            django_session::session_key.eq(&key),
            django_session::session_data.eq(data),
            django_session::expire_date.eq(now + chrono::TimeDelta::days(10)),
        ))
        .execute(conn)
        .unwrap();
    diesel::insert_into(users_websession::table)
        .values((
            users_websession::session_id.eq(&key),
            users_websession::user_id.eq(user.id),
            users_websession::user_agent.eq("Mozilla/5.0 (Windows NT 10.0) Chrome/131.0"),
            users_websession::created_at.eq(now),
            users_websession::last_seen.eq(now),
        ))
        .execute(conn)
        .unwrap();
    key
}

fn session_rows(key: &str) -> (i64, i64) {
    let conn = &mut conn();
    let sessions = django_session::table.filter(django_session::session_key.eq(key)).count().get_result(conn).unwrap();
    let records = users_websession::table.filter(users_websession::session_id.eq(key)).count().get_result(conn).unwrap();
    (sessions, records)
}

fn signed(user: &User) -> String {
    let data = ombor::web::SessionData {
        user_id: Some(user.id),
        auth_hash: Some(ombor::web::auth_hash(&server().state.config.secret_key, &user.password)),
        ..Default::default()
    };
    serde_json::to_string(&data).unwrap()
}

#[test]
fn sessions_left_by_django_are_removed() {
    let w = make_world();
    // Так Django 5.2 кодирует сессию (signing.dumps): по ней на этот сервер не войти.
    let django = insert_session(
        &w.boss,
        ".eJyrVopPLC3JiC8tTi2Kz0xRslIyVdJBFktKTM5OzQNJpGQl5qXn6yXn55UUZSbpgZToQWWL9XzzU1JznKBqUQzISCzOAOquoBAo1QIAknhEUQ:1xdCiW:o7JsJbNa5Q3FBiVDlM1prP5dceGWpdqjJcJXLuqmlBM",
    );
    let ours = insert_session(&w.boss, &signed(&w.boss));
    assert!(ombor::web::end_foreign_sessions(&mut conn()).unwrap() >= 1);
    assert_eq!(session_rows(&django), (0, 0));
    assert_eq!(session_rows(&ours), (1, 1));
}

#[tokio::test]
async fn session_signed_for_another_password_ends_like_django() {
    let w = make_world();
    let client = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).build().unwrap();
    let open = |key: &str| client.get(url("/")).header("cookie", format!("sessionid={key}")).send();
    // Подпись от другого пароля: get_user() делает flush, запись о сессии уходит.
    let mut stale: ombor::web::SessionData = serde_json::from_str(&signed(&w.boss)).unwrap();
    stale.auth_hash = Some("0".repeat(64));
    let key = insert_session(&w.boss, &serde_json::to_string(&stale).unwrap());
    let response = open(&key).await.unwrap();
    assert_eq!(response.status(), 302);
    assert!(response.headers().get_all("set-cookie").iter().any(|c| c.to_str().unwrap().starts_with("sessionid=; ")));
    assert_eq!(session_rows(&key), (0, 0));
    // Верная подпись: вход действует.
    let key = insert_session(&w.boss, &signed(&w.boss));
    assert_eq!(open(&key).await.unwrap().status(), 200);
    // Вход отключён: просто гость, сессия не удаляется (как get_user без flush).
    diesel::update(users_user::table.find(w.shop2_user.id)).set(users_user::is_active.eq(false)).execute(&mut conn()).unwrap();
    let key = insert_session(&w.shop2_user, &signed(&w.shop2_user));
    assert_eq!(open(&key).await.unwrap().status(), 302);
    assert_eq!(session_rows(&key), (1, 1));
}

#[tokio::test]
async fn nul_byte_in_login_is_a_wrong_login_not_500() {
    let client = reqwest::Client::new();
    let body = json!({"username": "a\u{0}b", "password": "x", "device_uuid": uuid::Uuid::new_v4().to_string()});
    let response = client.post(url("/api/v1/login")).json(&body).send().await.unwrap();
    assert_eq!(response.status(), 401);
    assert_eq!(response.json::<Value>().await.unwrap(), json!({"error": "Неверный логин или пароль."}));
    let token = ombor::auth::random_key(32);
    for path in ["/login/", "/admin/login/"] {
        let response = client
            .post(url(path))
            .header("cookie", format!("csrftoken={token}"))
            .form(&[("csrfmiddlewaretoken", token.as_str()), ("username", "a\u{0}b"), ("password", "x")])
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 200, "{path}");
    }
}

#[tokio::test]
async fn password_check_outside_the_pool_matches_authenticate() {
    let w = make_world();
    let db = &server().db;
    let found = ombor::auth::authenticate_pooled(db, &w.boss.username, PASSWORD).await.unwrap();
    assert_eq!(found.map(|u| u.id), Some(w.boss.id));
    assert!(ombor::auth::authenticate_pooled(db, &w.boss.username, "wrong").await.unwrap().is_none());
    assert!(ombor::auth::authenticate_pooled(db, &format!("{}_nobody", w.prefix), PASSWORD).await.unwrap().is_none());
    assert!(ombor::auth::authenticate_pooled(db, "a\u{0}b", PASSWORD).await.unwrap().is_none());
    assert!(ombor::auth::authenticate(&mut conn(), "a\u{0}b@x.uz", PASSWORD).unwrap().is_none());
    // Хэш Django с другим числом итераций пересчитывается при входе, как check_password(setter).
    let old = "pbkdf2_sha256$2000$abcdefghijklmnopqrstuv$GSkmNxbslV3kHJDFA8IDF0gvU4M5QnNfd+qpNMPGp8A=";
    diesel::update(users_user::table.find(w.wh2_user.id)).set(users_user::password.eq(old)).execute(&mut conn()).unwrap();
    let user = ombor::auth::authenticate_pooled(db, &w.wh2_user.username, PASSWORD).await.unwrap().unwrap();
    assert!(user.password.starts_with("pbkdf2_sha256$1000$"), "{}", user.password);
    let saved: String = users_user::table.find(w.wh2_user.id).select(users_user::password).first(&mut conn()).unwrap();
    assert_eq!(saved, user.password);
    // Вход отключён: пароль верный, но пользователя нет.
    diesel::update(users_user::table.find(w.wh2_user.id)).set(users_user::is_active.eq(false)).execute(&mut conn()).unwrap();
    assert!(ombor::auth::authenticate_pooled(db, &w.wh2_user.username, PASSWORD).await.unwrap().is_none());
}

/// POST формы входа кабинета с cookie и токеном; ответ: код и текст.
async fn login_post(cookie: &str, form_token: &str, headers: &[(&str, String)]) -> (u16, String) {
    let client = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).build().unwrap();
    let username = format!("{}_csrf", prefix());
    let mut request = client.post(url("/login/")).header("cookie", cookie).form(&[
        ("csrfmiddlewaretoken", form_token),
        ("username", username.as_str()),
        ("password", "x"),
    ]);
    for (name, value) in headers {
        request = request.header(*name, value);
    }
    let response = request.send().await.unwrap();
    (response.status().as_u16(), response.text().await.unwrap())
}

#[tokio::test]
async fn csrf_checks_the_source_like_django() {
    let host = server().base.trim_start_matches("http://").to_string();
    let token = ombor::auth::random_key(32);
    let other = ombor::auth::random_key(32);
    let cookie = format!("csrftoken={token}");
    let foreign = "Проверка CSRF не пройдена: запрос с чужого сайта.";
    let refused = |(status, text): (u16, String)| status == 403 && text.contains(foreign);
    // Свой Origin проходит, «null», чужая схема и X-Forwarded-Host нет.
    assert_eq!(login_post(&cookie, &token, &[("origin", format!("http://{host}"))]).await.0, 200);
    assert!(refused(login_post(&cookie, &token, &[("origin", "null".into())]).await));
    assert!(refused(login_post(&cookie, &token, &[("origin", format!("https://{host}"))]).await));
    let spoofed = [("origin", "http://evil.example".to_string()), ("x-forwarded-host", "evil.example".to_string())];
    assert!(refused(login_post(&cookie, &token, &spoofed).await));
    // По https без Origin нужен Referer этого сайта по https.
    let https = ("x-forwarded-proto", "https".to_string());
    assert!(refused(login_post(&cookie, &token, std::slice::from_ref(&https)).await));
    assert!(refused(login_post(&cookie, &token, &[https.clone(), ("referer", format!("http://{host}/login/"))]).await));
    assert_eq!(login_post(&cookie, &token, &[https.clone(), ("referer", format!("https://{host}/login/"))]).await.0, 200);
    assert_eq!(login_post(&cookie, &token, &[https, ("origin", format!("https://{host}"))]).await.0, 200);
    // Повтор cookie: побеждает последняя, как parse_cookie в Django.
    assert_eq!(login_post(&format!("csrftoken={other}; csrftoken={token}"), &token, &[]).await.0, 200);
    assert_eq!(login_post(&format!("csrftoken={token}; csrftoken={other}"), &token, &[]).await.0, 403);
}
