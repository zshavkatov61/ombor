//! Настройки из переменных окружения.
//!
//! Имена те же, что у бэкенда на Django (POSTGRES_*, DJANGO_SECRET_KEY, DJANGO_MINIO_*,
//! DJANGO_SUPERUSER_*), поэтому прежний .env на сервере подходит без правок.

use std::env;
use std::net::SocketAddr;
use std::path::Path;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Environment {
    Dev,
    Test,
    Stage,
    Prod,
}

impl Environment {
    /// stage и prod: защищённые куки, HSTS, обязательный сильный секрет.
    pub fn is_secure(&self) -> bool {
        matches!(self, Environment::Stage | Environment::Prod)
    }
}

#[derive(Clone, Debug)]
pub struct S3 {
    /// Адрес, по которому сервер загружает файлы (внутри docker-сети).
    pub endpoint: String,
    /// Адрес, по которому файлы видят браузеры и кассы.
    pub public_url: String,
    pub bucket: String,
    pub access_key: String,
    pub secret_key: String,
    pub region: String,
}

impl S3 {
    /// Публичная ссылка на файл, как у django-storages с custom_domain: <схема>://<хост>/<bucket>/<ключ>.
    pub fn url(&self, key: &str) -> String {
        let raw = if self.public_url.contains("//") { self.public_url.clone() } else { format!("//{}", self.public_url) };
        let (scheme, rest) = match raw.split_once("//") {
            Some((scheme, rest)) => (scheme.trim_end_matches(':'), rest),
            None => ("", raw.as_str()),
        };
        let scheme = if scheme.is_empty() { "http" } else { scheme };
        // Путь из адреса отбрасывается, как в настройках Django: лишний bucket не задвоится.
        let host = rest.split('/').next().unwrap_or_default();
        let key: String = key
            .split('/')
            .map(|part| percent_encoding::utf8_percent_encode(part, PATH).to_string())
            .collect::<Vec<_>>()
            .join("/");
        format!("{scheme}://{host}/{}/{key}", self.bucket)
    }
}

/// Как filepath_to_uri в Django: quote(path, safe="/~!*()'").
const PATH: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'~')
    .remove(b'!')
    .remove(b'*')
    .remove(b'(')
    .remove(b')')
    .remove(b'\'');

#[derive(Clone, Debug)]
pub struct Config {
    pub environment: Environment,
    pub app_name: String,
    pub secret_key: String,
    pub database_url: String,
    pub db_pool_size: u32,
    pub bind: SocketAddr,
    pub superuser_username: String,
    pub superuser_password: Option<String>,
    pub s3: S3,
    pub log_level: String,
    /// DJANGO_CSRF_TRUSTED_ORIGINS: другие адреса, с которых можно отправлять формы.
    pub csrf_trusted_origins: Vec<String>,
}

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct ConfigError(String);

impl Config {
    pub fn from_env() -> Result<Config, ConfigError> {
        Config::from_lookup(|name| env::var(name).ok())
    }

    /// Настройки из любого источника переменных: в тестах из списка, без гонок с окружением.
    fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Result<Config, ConfigError> {
        let var = |name: &str| lookup(name).filter(|v| !v.trim().is_empty());
        let var_or = |name: &str, default: &str| var(name).unwrap_or_else(|| default.to_string());
        // Без ENVIRONMENT боевой режим, как config("ENVIRONMENT", default="prod") в Django:
        // забытая строка в .env не должна снять защиту. Для разработки dev задают явно (.env.example).
        let environment = match var_or("ENVIRONMENT", "prod").as_str() {
            "dev" => Environment::Dev,
            "test" => Environment::Test,
            "stage" => Environment::Stage,
            "prod" => Environment::Prod,
            other => {
                // Как в Django: неизвестное значение (например «production») не должно молча
                // запустить сервер без защиты.
                return Err(ConfigError(format!("ENVIRONMENT должен быть dev, test, stage или prod, а не {other:?}")));
            }
        };
        let secret_key =
            var("SECRET_KEY").or_else(|| var("DJANGO_SECRET_KEY")).unwrap_or_else(|| "django-insecure-dev-only".into());
        if environment.is_secure() && (secret_key.starts_with("django-insecure") || secret_key.len() < 50) {
            return Err(ConfigError("DJANGO_SECRET_KEY: нужен сильный ключ не короче 50 символов".into()));
        }
        let database_url = match var("DATABASE_URL") {
            Some(url) => url,
            None => {
                let user = var_or("POSTGRES_USER", "ombor");
                let password = var_or("POSTGRES_PASSWORD", "");
                let host = var_or("POSTGRES_HOST", "localhost");
                let port = var_or("POSTGRES_PORT", "5432");
                let db = var_or("POSTGRES_DB", "ombor");
                let enc = |s: &str| percent_encoding::utf8_percent_encode(s, percent_encoding::NON_ALPHANUMERIC).to_string();
                format!("postgres://{}:{}@{}:{}/{}", enc(&user), enc(&password), host, port, enc(&db))
            }
        };
        let bind =
            var_or("BIND", "0.0.0.0:8000").parse().map_err(|_| ConfigError("BIND: нужен адрес вида 0.0.0.0:8000".into()))?;
        let db_pool_size = var_or("DB_POOL_SIZE", "8").parse().map_err(|_| ConfigError("DB_POOL_SIZE: нужно число".into()))?;
        let log_level = var("RUST_LOG").unwrap_or_else(|| var_or("DJANGO_LOG_LEVEL", "INFO").to_lowercase());
        Ok(Config {
            environment,
            app_name: var("APP_NAME").or_else(|| var("DJANGO_APP_NAME")).unwrap_or_else(|| "Ombor".into()),
            secret_key,
            database_url,
            db_pool_size,
            bind,
            superuser_username: var_or("DJANGO_SUPERUSER_USERNAME", "admin"),
            superuser_password: var("DJANGO_SUPERUSER_PASSWORD"),
            s3: S3 {
                endpoint: var_or("DJANGO_MINIO_ENDPOINT", "http://localhost:9000"),
                public_url: var_or("DJANGO_MINIO_CUSTOM_URL", "http://localhost:9000"),
                bucket: var_or("DJANGO_MINIO_BUCKET_NAME", "app-bucket"),
                access_key: var_or("DJANGO_MINIO_ACCESS_KEY", "minioadmin"),
                secret_key: var_or("DJANGO_MINIO_SECRET_KEY", "minioadmin"),
                region: var_or("DJANGO_MINIO_REGION", "us-east-1"),
            },
            log_level,
            csrf_trusted_origins: var_or("DJANGO_CSRF_TRUSTED_ORIGINS", "")
                .split(',')
                .map(|s| s.trim().trim_end_matches('/').to_string())
                .filter(|s| !s.is_empty())
                .collect(),
        })
    }
}

/// Читает .env из текущей папки или выше, не перезаписывая уже заданные переменные.
/// Нужен для запуска без docker (`make dev run`); в контейнере переменные задаёт compose.
/// Понимает `${VAR}` внутри значений, как docker compose.
pub fn load_dotenv() {
    let mut dir = env::current_dir().ok();
    while let Some(current) = dir {
        let file = current.join(".env");
        if file.is_file() {
            apply_dotenv(&file);
            return;
        }
        dir = current.parent().map(Path::to_path_buf);
    }
}

fn apply_dotenv(file: &Path) {
    let Ok(text) = std::fs::read_to_string(file) else { return };
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let line = line.strip_prefix("export ").unwrap_or(line);
        let Some((key, value)) = line.split_once('=') else { continue };
        let key = key.trim();
        if key.is_empty() || env::var_os(key).is_some() {
            continue;
        }
        let value = unquote(value.trim());
        let value = interpolate(&value);
        // SAFETY: вызывается один раз в начале main, до запуска потоков.
        unsafe { env::set_var(key, value) };
    }
}

fn unquote(value: &str) -> String {
    for quote in ['"', '\''] {
        if value.len() >= 2 && value.starts_with(quote) && value.ends_with(quote) {
            return value[1..value.len() - 1].to_string();
        }
    }
    // Комментарий в конце строки без кавычек: KEY=value # пояснение
    match value.find(" #") {
        Some(at) => value[..at].trim_end().to_string(),
        None => value.to_string(),
    }
}

fn interpolate(value: &str) -> String {
    let mut out = String::new();
    let mut rest = value;
    while let Some(start) = rest.find("${") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        match after.find('}') {
            Some(end) => {
                let inner = &after[..end];
                let (name, default) = match inner.split_once(":-") {
                    Some((name, default)) => (name, Some(default)),
                    None => (inner, None),
                };
                match (env::var(name).ok().filter(|v| !v.is_empty()), default) {
                    (Some(v), _) => out.push_str(&v),
                    (None, Some(d)) => out.push_str(d),
                    (None, None) => {}
                }
                rest = &after[end + 1..];
            }
            None => {
                out.push_str(&rest[start..]);
                rest = "";
            }
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s3(public_url: &str) -> S3 {
        S3 {
            endpoint: String::new(),
            public_url: public_url.into(),
            bucket: "ombor-bucket".into(),
            access_key: String::new(),
            secret_key: String::new(),
            region: "us-east-1".into(),
        }
    }

    #[test]
    fn file_urls_match_django_storages() {
        assert_eq!(
            s3("http://localhost:9000").url("kassa/Ombor 1.0.exe"),
            "http://localhost:9000/ombor-bucket/kassa/Ombor%201.0.exe"
        );
        assert_eq!(s3("https://cdn.ombor.uz/extra").url("a.exe"), "https://cdn.ombor.uz/ombor-bucket/a.exe");
        assert_eq!(s3("cdn.ombor.uz").url("a.exe"), "http://cdn.ombor.uz/ombor-bucket/a.exe");
    }

    #[test]
    fn missing_environment_means_prod_like_django() {
        let strong = "s".repeat(64);
        let only = |pairs: Vec<(&'static str, String)>| {
            move |name: &str| pairs.iter().find(|(key, _)| *key == name).map(|(_, value)| value.clone())
        };
        // Без ENVIRONMENT и без ключа сервер не стартует, как Django (ImproperlyConfigured).
        let refused = Config::from_lookup(only(vec![])).unwrap_err();
        assert_eq!(refused.to_string(), "DJANGO_SECRET_KEY: нужен сильный ключ не короче 50 символов");
        let refused = Config::from_lookup(only(vec![("ENVIRONMENT", " ".into()), ("DJANGO_SECRET_KEY", "CHANGE_ME".into())]));
        assert!(refused.is_err());
        let config = Config::from_lookup(only(vec![("DJANGO_SECRET_KEY", strong.clone())])).unwrap();
        assert_eq!(config.environment, Environment::Prod);
        assert!(config.environment.is_secure());
        let dev = Config::from_lookup(only(vec![("ENVIRONMENT", "dev".into())])).unwrap();
        assert_eq!((dev.environment, dev.secret_key.as_str()), (Environment::Dev, "django-insecure-dev-only"));
        assert!(Config::from_lookup(only(vec![("ENVIRONMENT", "production".into()), ("DJANGO_SECRET_KEY", strong)])).is_err());
    }

    #[test]
    fn dotenv_values() {
        assert_eq!(unquote("\"a b\""), "a b");
        assert_eq!(unquote("value # note"), "value");
        // SAFETY: тест не запускает потоков, читающих окружение.
        unsafe { env::set_var("OMBOR_TEST_PORT", "9000") };
        assert_eq!(interpolate("http://host:${OMBOR_TEST_PORT}/x"), "http://host:9000/x");
        assert_eq!(interpolate("${OMBOR_TEST_MISSING:-8010}"), "8010");
    }
}
