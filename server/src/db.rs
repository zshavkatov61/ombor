//! Соединения с Postgres.
//!
//! Diesel работает с синхронными соединениями из пула r2d2. Каждый запрос к базе
//! выполняется в потоке spawn_blocking, поэтому потоки Tokio никогда не ждут базу.

use std::time::Duration;

use diesel::connection::SimpleConnection;
use diesel::pg::PgConnection;
use diesel::prelude::*;
use diesel::r2d2::{ConnectionManager, CustomizeConnection, Pool, PooledConnection};
use diesel::sql_types::{Bool, Text};
use diesel_migrations::{EmbeddedMigrations, MigrationHarness, embed_migrations};

use crate::error::AppError;

pub type PgPool = Pool<ConnectionManager<PgConnection>>;
pub type Conn = PooledConnection<ConnectionManager<PgConnection>>;

pub const MIGRATIONS: EmbeddedMigrations = embed_migrations!("migrations");

/// Версия первой миграции: схема, которую создал Django.
pub const BASELINE: &str = "20261214000000";

/// Миграции Django, после которых схема совпадает с BASELINE.
const DJANGO_MIGRATIONS: &[(&str, &str)] = &[
    ("contenttypes", "0001_initial"),
    ("contenttypes", "0002_remove_content_type_name"),
    ("auth", "0001_initial"),
    ("auth", "0002_alter_permission_name_max_length"),
    ("auth", "0003_alter_user_email_max_length"),
    ("auth", "0004_alter_user_username_opts"),
    ("auth", "0005_alter_user_last_login_null"),
    ("auth", "0006_require_contenttypes_0002"),
    ("auth", "0007_alter_validators_add_error_messages"),
    ("auth", "0008_alter_user_username_max_length"),
    ("auth", "0009_alter_user_last_name_max_length"),
    ("auth", "0010_alter_group_name_max_length"),
    ("auth", "0011_update_proxy_permissions"),
    ("auth", "0012_alter_user_first_name_max_length"),
    ("users", "0001_initial"),
    ("admin", "0001_initial"),
    ("admin", "0002_logentry_remove_auto_add"),
    ("admin", "0003_logentry_add_action_flag_choices"),
    ("companies", "0001_initial"),
    ("catalog", "0001_initial"),
    ("sales", "0001_initial"),
    ("sessions", "0001_initial"),
    ("stock", "0001_initial"),
    ("users", "0002_ombor_roles_and_sessions"),
    ("releases", "0001_kassa_release"),
    ("companies", "0002_device_location"),
    ("stock", "0002_receipt_uuid"),
];

#[derive(Debug)]
struct SessionSettings;

impl CustomizeConnection<PgConnection, diesel::r2d2::Error> for SessionSettings {
    fn on_acquire(&self, conn: &mut PgConnection) -> Result<(), diesel::r2d2::Error> {
        // Зависший запрос или забытая транзакция не держат соединение и блокировки вечно.
        conn.batch_execute("SET statement_timeout = '30s'; SET idle_in_transaction_session_timeout = '60s'; SET TIME ZONE 'UTC';")
            .map_err(diesel::r2d2::Error::QueryError)
    }
}

#[derive(Clone)]
pub struct Db {
    pool: PgPool,
}

impl Db {
    pub fn connect(url: &str, size: u32) -> Result<Db, AppError> {
        let manager = ConnectionManager::<PgConnection>::new(url);
        let pool = Pool::builder()
            .max_size(size.max(1))
            .min_idle(Some(1))
            .connection_timeout(Duration::from_secs(10))
            .idle_timeout(Some(Duration::from_secs(300)))
            .connection_customizer(Box::new(SessionSettings))
            .build(manager)
            .map_err(|e| AppError::Internal(anyhow::anyhow!("нет связи с базой: {e}")))?;
        Ok(Db { pool })
    }

    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    /// Соединение для синхронного кода (команды, тесты, фоновые потоки).
    pub fn get(&self) -> Result<Conn, AppError> {
        Ok(self.pool.get()?)
    }

    /// Выполняет работу с базой в потоке spawn_blocking. Язык запроса (i18n::current) едет
    /// с работой: формы и подписи, собранные внутри, выходят на языке кабинета.
    pub async fn run<T, F>(&self, work: F) -> Result<T, AppError>
    where
        F: FnOnce(&mut PgConnection) -> Result<T, AppError> + Send + 'static,
        T: Send + 'static,
    {
        let pool = self.pool.clone();
        let locale = crate::i18n::current();
        tokio::task::spawn_blocking(move || {
            let mut conn = pool.get()?;
            crate::i18n::with(locale, || work(&mut conn))
        })
        .await
        .map_err(|e| AppError::Internal(anyhow::anyhow!("задача базы прервалась: {e}")))?
    }

    /// То же в одной транзакции: ошибка откатывает всё.
    pub async fn tx<T, F>(&self, work: F) -> Result<T, AppError>
    where
        F: FnOnce(&mut PgConnection) -> Result<T, AppError> + Send + 'static,
        T: Send + 'static,
    {
        self.run(move |conn| conn.transaction(work)).await
    }
}

#[derive(QueryableByName)]
struct Flag {
    #[diesel(sql_type = Bool)]
    flag: bool,
}

#[derive(QueryableByName)]
struct Name {
    #[diesel(sql_type = Text)]
    name: String,
}

fn table_exists(conn: &mut PgConnection, table: &str) -> QueryResult<bool> {
    diesel::sql_query("SELECT to_regclass($1) IS NOT NULL AS flag")
        .bind::<Text, _>(format!("public.{table}"))
        .get_result::<Flag>(conn)
        .map(|r| r.flag)
}

/// Применяет миграции. База, которую создал и ведёт Django, получает отметку о первой
/// миграции без её выполнения: таблицы уже есть и совпадают.
pub fn migrate(conn: &mut PgConnection) -> Result<Vec<String>, AppError> {
    // Несколько копий сервера могут стартовать одновременно: миграции идут по очереди.
    conn.batch_execute("SELECT pg_advisory_lock(7231001)")?;
    let result = migrate_locked(conn);
    let _ = conn.batch_execute("SELECT pg_advisory_unlock(7231001)");
    result
}

fn migrate_locked(conn: &mut PgConnection) -> Result<Vec<String>, AppError> {
    // django_migrations есть и в нашей базе (её заполняет BASELINE), поэтому проверка идёт при
    // каждом запуске: копия старой базы Django, восстановленная поверх нашей, иначе запустилась
    // бы «здоровой», а запросы касс падали бы с 500.
    if table_exists(conn, "django_migrations")? {
        conn.transaction(adopt_django_schema)?;
    }
    if table_exists(conn, "__diesel_schema_migrations")? {
        conn.transaction(unmark_lost_migrations)?;
    }
    let done = conn.run_pending_migrations(MIGRATIONS).map_err(|e| AppError::Internal(anyhow::anyhow!("миграции: {e}")))?;
    Ok(done.into_iter().map(|v| v.to_string()).collect())
}

/// Миграции сервера после BASELINE и по одному столбцу, который каждая добавляет. Новой
/// миграции нужна строка здесь, а её DDL — с IF NOT EXISTS.
const SERVER_MIGRATIONS: &[(&str, &str, &str)] = &[
    ("20261216000000", "users_user", "is_manager"),
    ("20261216100000", "releases_kassarelease", "app"),
    ("20261217000000", "users_user", "language"),
    ("20261217100000", "companies_company", "is_approved"),
    ("20261218000000", "stock_minimum", "qty"),
];

/// Копия старой базы, восстановленная поверх нашей, приносит таблицы без новых столбцов, а отметки
/// в __diesel_schema_migrations (её в копии нет) остаются: сервер запустился бы «здоровым» и падал
/// с 500. Отметка без своего столбца снимается, и миграция выполняется снова.
fn unmark_lost_migrations(conn: &mut PgConnection) -> Result<(), AppError> {
    for (version, table, column) in SERVER_MIGRATIONS {
        if column_exists(conn, table, column)? {
            continue;
        }
        let unmarked = diesel::sql_query("DELETE FROM __diesel_schema_migrations WHERE version = $1")
            .bind::<Text, _>(*version)
            .execute(conn)?;
        if unmarked > 0 {
            tracing::warn!("миграция {version} отмечена, но столбца {table}.{column} нет: она выполнится снова");
        }
    }
    Ok(())
}

/// Миграции Django, которых нет в первом коммите: сервер применяет их сам, Django в образе нет.
const DJANGO_UPGRADES: &[(&str, &str)] = &[("companies", "0002_device_location"), ("stock", "0002_receipt_uuid")];

/// База от Django: проверяет его миграции, недостающие из DJANGO_UPGRADES применяет так же,
/// как schema editor Django на Postgres, и отмечает схему как BASELINE без её выполнения.
/// Всё в одной транзакции: обрыв посередине не оставит полуготовой базы.
fn adopt_django_schema(conn: &mut PgConnection) -> Result<(), AppError> {
    let applied: Vec<String> = diesel::sql_query("SELECT app || '.' || name AS name FROM django_migrations")
        .load::<Name>(conn)?
        .into_iter()
        .map(|r| r.name)
        .collect();
    let missing: Vec<(&str, &str)> =
        DJANGO_MIGRATIONS.iter().copied().filter(|(app, name)| !applied.contains(&format!("{app}.{name}"))).collect();
    let blocking: Vec<String> =
        missing.iter().filter(|m| !DJANGO_UPGRADES.contains(m)).map(|(app, name)| format!("{app}.{name}")).collect();
    if !blocking.is_empty() {
        return Err(AppError::Internal(anyhow::anyhow!(
            "база создана Django, но в ней не хватает миграций: {}. Примените их в Django и запустите снова.",
            blocking.join(", ")
        )));
    }
    for (app, name) in missing {
        if app == "companies" {
            device_location(conn)?;
        } else {
            receipt_uuid(conn)?;
        }
        diesel::sql_query("INSERT INTO django_migrations (app, name, applied) VALUES ($1, $2, now())")
            .bind::<Text, _>(app)
            .bind::<Text, _>(name)
            .execute(conn)?;
        tracing::info!("применена миграция Django {app}.{name}");
    }
    // IF NOT EXISTS: прежняя версия могла оборваться между созданием таблицы и отметкой.
    conn.batch_execute(
        "CREATE TABLE IF NOT EXISTS __diesel_schema_migrations (
            version VARCHAR(50) PRIMARY KEY NOT NULL,
            run_on TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP
        )",
    )?;
    let marked = diesel::sql_query("INSERT INTO __diesel_schema_migrations (version) VALUES ($1) ON CONFLICT DO NOTHING")
        .bind::<Text, _>(BASELINE)
        .execute(conn)?;
    if marked > 0 {
        tracing::info!("база Django отмечена как начальная схема ({BASELINE})");
    }
    Ok(())
}

fn column_exists(conn: &mut PgConnection, table: &str, column: &str) -> QueryResult<bool> {
    diesel::sql_query(
        "SELECT EXISTS (SELECT 1 FROM information_schema.columns
                        WHERE table_schema = 'public' AND table_name = $1 AND column_name = $2) AS flag",
    )
    .bind::<Text, _>(table)
    .bind::<Text, _>(column)
    .get_result::<Flag>(conn)
    .map(|r| r.flag)
}

/// companies.0002_device_location: store_id становится location_id. Django снимает внешний
/// ключ (его имя берётся из базы), переименовывает столбец и ставит ключ под новым именем;
/// индекс остаётся со старым именем companies_device_store_id_09dcd80a.
fn device_location(conn: &mut PgConnection) -> QueryResult<()> {
    if !column_exists(conn, "companies_device", "store_id")? {
        return Ok(());
    }
    let keys: Vec<Name> = diesel::sql_query(
        "SELECT c.conname::text AS name FROM pg_constraint c
         JOIN pg_attribute a ON a.attrelid = c.conrelid AND a.attnum = ANY (c.conkey)
         WHERE c.conrelid = 'public.companies_device'::regclass AND c.contype = 'f' AND a.attname = 'store_id'",
    )
    .load(conn)?;
    for key in keys {
        conn.batch_execute(&format!("ALTER TABLE companies_device DROP CONSTRAINT \"{}\"", key.name.replace('"', "\"\"")))?;
    }
    conn.batch_execute(
        "ALTER TABLE companies_device RENAME COLUMN store_id TO location_id;
         ALTER TABLE companies_device ADD CONSTRAINT companies_device_location_id_9f5bcdcb_fk_companies_location_id
             FOREIGN KEY (location_id) REFERENCES companies_location (id) DEFERRABLE INITIALLY DEFERRED;",
    )
}

/// stock.0002_receipt_uuid: AddField(UUIDField(null=True, unique=True)), ограничение stock_receipt_uuid_key.
fn receipt_uuid(conn: &mut PgConnection) -> QueryResult<()> {
    if column_exists(conn, "stock_receipt", "uuid")? {
        return Ok(());
    }
    conn.batch_execute("ALTER TABLE stock_receipt ADD COLUMN uuid uuid NULL UNIQUE")
}

/// Ошибка уникальности (повтор того же документа, занятое имя).
pub fn is_unique_violation(error: &diesel::result::Error) -> bool {
    matches!(error, diesel::result::Error::DatabaseError(diesel::result::DatabaseErrorKind::UniqueViolation, _))
}

/// Нарушение внешнего ключа: на запись ссылаются (PROTECT) или её уже нет.
pub fn is_foreign_key_violation(error: &diesel::result::Error) -> bool {
    matches!(error, diesel::result::Error::DatabaseError(diesel::result::DatabaseErrorKind::ForeignKeyViolation, _))
}
