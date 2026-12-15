//! Команды программы: `ombor` (то же, что `ombor serve`), `ombor migrate`, `ombor createsuperuser`...
//!
//! `serve` делает то же, что делал entrypoint.sh у Django: применяет миграции, создаёт
//! суперпользователя из переменных окружения и запускает сервер. Одна команда.

use std::io::{BufRead, Write};
use std::time::Duration;

use clap::{Parser, Subcommand};
use diesel::prelude::*;
use tokio::net::TcpListener;

use crate::app::{self, AppState};
use crate::config::{self, Config};
use crate::db::{self, Db};
use crate::error::{AppError, AppResult};
use crate::schema::users_user;
use crate::{auth, events, time, web};

#[derive(Parser)]
#[command(name = "ombor", version, about = "Сервер Ombor")]
pub struct Cli {
    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Subcommand)]
pub enum Command {
    /// Применить миграции, создать суперпользователя из окружения и запустить сервер.
    Serve,
    /// Только применить миграции.
    Migrate,
    /// Создать суперпользователя (пароль спросит в терминале).
    Createsuperuser {
        #[arg(long)]
        username: Option<String>,
    },
    /// Удалить просроченные сессии кабинета.
    Clearsessions,
    /// Демо-компания с товарами, складами и магазинами (только для разработки).
    SeedDemo,
    /// Проверка для docker: отвечает ли сервер на /healthcheck/ (код выхода 0 или 1).
    Healthcheck,
}

/// Пароли-заглушки из .env.example: такой пароль суперпользователю не ставим.
const PLACEHOLDER_PASSWORDS: &[&str] = &["CHANGE_ME", "12345", "password", "admin"];

pub fn init_logging(config: &Config) {
    use tracing_subscriber::EnvFilter;
    let filter = EnvFilter::try_new(format!("{},tower_http=warn", config.log_level)).unwrap_or_else(|_| EnvFilter::new("info"));
    let builder = tracing_subscriber::fmt().with_env_filter(filter).with_target(false);
    if config.environment.is_secure() {
        let _ = builder.json().try_init();
    } else {
        let _ = builder.try_init();
    }
}

/// Подключение к базе: при старте docker база может ещё подниматься, ждём до минуты.
pub async fn connect(config: &Config) -> AppResult<Db> {
    let mut waited = Duration::ZERO;
    loop {
        match Db::connect(&config.database_url, config.db_pool_size) {
            Ok(db) => return Ok(db),
            Err(e) if waited < Duration::from_secs(60) => {
                tracing::warn!(error = %e, "база ещё не готова, жду");
                tokio::time::sleep(Duration::from_secs(2)).await;
                waited += Duration::from_secs(2);
            }
            Err(e) => return Err(e),
        }
    }
}

pub async fn run(cli: Cli) -> anyhow::Result<()> {
    if matches!(cli.command, Some(Command::Healthcheck)) {
        // Без .env и проверки настроек: в образе нет curl, проверку делает сама программа.
        return healthcheck();
    }
    config::load_dotenv();
    let config = Config::from_env()?;
    init_logging(&config);
    match cli.command.unwrap_or(Command::Serve) {
        Command::Serve => serve(config).await?,
        Command::Migrate => {
            let db = connect(&config).await?;
            let done = db.run(db::migrate).await?;
            println!("Применено миграций: {}", done.len());
        }
        Command::Createsuperuser { username } => {
            let db = connect(&config).await?;
            create_superuser_interactive(&db, username).await?;
        }
        Command::Clearsessions => {
            let db = connect(&config).await?;
            let removed = db.tx(|conn| Ok(web::clear_expired(conn)?)).await?;
            println!("Удалено сессий: {removed}");
        }
        Command::Healthcheck => unreachable!("обработано выше"),
        Command::SeedDemo => {
            // Как seed_demo в Django (if not settings.DEBUG): решает ENVIRONMENT из настроек, а
            // без него это prod. Известные всем пароли демо-входов не должны попасть в бой.
            if config.environment != config::Environment::Dev {
                anyhow::bail!("Пароли демо-компании известны всем, поэтому только при ENVIRONMENT=dev.");
            }
            let db = connect(&config).await?;
            let note = db.tx(crate::cabinet::seed::seed_demo).await?;
            println!("{note}");
        }
    }
    Ok(())
}

async fn serve(config: Config) -> anyhow::Result<()> {
    let db = connect(&config).await?;
    let done = db.run(db::migrate).await?;
    if !done.is_empty() {
        tracing::info!(count = done.len(), "миграции применены");
    }
    // Сессии, оставшиеся от Django (после перехода или отката и возврата): войти по ним нельзя,
    // и страница «Сессии» не должна показывать их живыми.
    let foreign = db.tx(|conn| Ok(web::end_foreign_sessions(conn)?)).await?;
    if foreign > 0 {
        tracing::info!(removed = foreign, "сессии Django удалены, их владельцы войдут заново");
    }
    ensure_superuser(&db, &config).await?;
    let state = AppState::new(db.clone(), config.clone());
    events::spawn_listener(config.database_url.clone(), state.hub.clone());
    spawn_housekeeping(db.clone());
    let listener = TcpListener::bind(config.bind).await?;
    tracing::info!(address = %config.bind, "сервер Ombor запущен");
    let app = app::router(state).into_make_service_with_connect_info::<std::net::SocketAddr>();
    axum::serve(listener, app).with_graceful_shutdown(shutdown_signal()).await?;
    tracing::info!("сервер остановлен");
    Ok(())
}

fn healthcheck() -> anyhow::Result<()> {
    use std::io::Read;
    let bind = std::env::var("BIND").unwrap_or_else(|_| "0.0.0.0:8000".into());
    let port = bind.rsplit(':').next().unwrap_or("8000");
    let address: std::net::SocketAddr = format!("127.0.0.1:{port}").parse()?;
    let mut stream = std::net::TcpStream::connect_timeout(&address, Duration::from_secs(3))?;
    stream.set_read_timeout(Some(Duration::from_secs(3)))?;
    stream.write_all(b"GET /healthcheck/ HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")?;
    let mut answer = String::new();
    stream.read_to_string(&mut answer)?;
    if answer.starts_with("HTTP/1.1 200") {
        Ok(())
    } else {
        anyhow::bail!("сервер ответил: {}", answer.lines().next().unwrap_or_default())
    }
}

/// Раз в час убирает просроченные сессии: Celery beat для этого больше не нужен.
fn spawn_housekeeping(db: Db) {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(3600));
        loop {
            tick.tick().await;
            match db.tx(|conn| Ok(web::clear_expired(conn)?)).await {
                Ok(0) => {}
                Ok(removed) => tracing::info!(removed, "просроченные сессии удалены"),
                Err(e) => tracing::warn!(error = %e, "не удалось удалить просроченные сессии"),
            }
        }
    });
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut signal) = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            signal.recv().await;
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
    tracing::info!("получен сигнал остановки, завершаю запросы");
}

/// Создаёт суперпользователя (вход в админку), если его ещё нет. Возвращает true, если создан.
pub fn create_superuser(conn: &mut PgConnection, username: &str, password: &str) -> AppResult<bool> {
    let exists: bool =
        diesel::select(diesel::dsl::exists(users_user::table.filter(users_user::is_superuser.eq(true)))).get_result(conn)?;
    if exists {
        return Ok(false);
    }
    insert_user(conn, username, password, true)?;
    Ok(true)
}

/// Вставка пользователя без компании (роль «компания», как по умолчанию в Django).
pub fn insert_user(conn: &mut PgConnection, username: &str, password: &str, superuser: bool) -> AppResult<i64> {
    let id = diesel::insert_into(users_user::table)
        .values((
            users_user::password.eq(auth::password::make(password)),
            users_user::is_superuser.eq(superuser),
            users_user::uid.eq(uuid::Uuid::new_v4()),
            users_user::username.eq(username),
            users_user::name.eq(""),
            users_user::gender.eq(""),
            users_user::is_staff.eq(superuser),
            users_user::is_active.eq(true),
            users_user::date_joined.eq(time::now()),
            users_user::role.eq(crate::models::role::COMPANY),
        ))
        .returning(users_user::id)
        .get_result(conn)?;
    Ok(id)
}

async fn ensure_superuser(db: &Db, config: &Config) -> AppResult<()> {
    let weak = config.superuser_password.as_deref().is_none_or(|p| PLACEHOLDER_PASSWORDS.contains(&p));
    if weak {
        let message = "DJANGO_SUPERUSER_PASSWORD не задан или это заглушка: суперпользователь не создан";
        if config.environment.is_secure() {
            // Как в Django: в stage и prod без пароля не стартуем, но только пока суперпользователя нет.
            let exists = db
                .run(|conn| {
                    Ok(diesel::select(diesel::dsl::exists(users_user::table.filter(users_user::is_superuser.eq(true))))
                        .get_result::<bool>(conn)?)
                })
                .await?;
            if !exists {
                return Err(AppError::Internal(anyhow::anyhow!(message)));
            }
        } else {
            tracing::warn!("{message}");
        }
        return Ok(());
    }
    let (username, password) = (config.superuser_username.clone(), config.superuser_password.clone().unwrap_or_default());
    let created = db.tx(move |conn| create_superuser(conn, &username, &password)).await?;
    if created {
        tracing::info!(username = %config.superuser_username, "суперпользователь создан");
    }
    Ok(())
}

async fn create_superuser_interactive(db: &Db, username: Option<String>) -> anyhow::Result<()> {
    let stdin = std::io::stdin();
    let ask = |prompt: &str| -> anyhow::Result<String> {
        print!("{prompt}");
        std::io::stdout().flush()?;
        let mut line = String::new();
        stdin.lock().read_line(&mut line)?;
        Ok(line.trim_end_matches(['\r', '\n']).to_string())
    };
    let username = match username {
        Some(name) => name,
        None => ask("Логин: ")?,
    };
    if username.trim().len() < 5 {
        anyhow::bail!("Логин не короче 5 символов");
    }
    let password = ask("Пароль: ")?;
    if password.len() < 8 {
        anyhow::bail!("Пароль не короче 8 символов");
    }
    let name = username.clone();
    db.tx(move |conn| {
        let taken: bool =
            diesel::select(diesel::dsl::exists(users_user::table.filter(users_user::username.eq(&name)))).get_result(conn)?;
        if taken {
            return Err(AppError::op("Такой логин уже есть"));
        }
        insert_user(conn, &name, &password, true)?;
        Ok(())
    })
    .await?;
    println!("Суперпользователь {username} создан");
    Ok(())
}
