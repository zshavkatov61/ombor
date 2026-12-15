//! Файлы в S3 (MinIO): установщики кассы и фото пользователей.
//!
//! Маленький клиент вместо boto3: PUT, HEAD и DELETE с подписью AWS SigV4, адреса в стиле
//! path (как addressing_style="path" у django-storages). Имена файлов строятся как у
//! FileField в Django: upload_to, get_valid_filename и случайный суффикс, если имя занято.

use std::sync::OnceLock;
use std::time::Duration;

use axum::body::Bytes;
use hmac::{Hmac, Mac};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use rand::Rng;
use sha2::{Digest, Sha256};

use crate::config::S3;
use crate::time;

/// Варианты, которые stdimage строит рядом с фото (DEFAULT_VARIATIONS форка).
pub const VARIATIONS: &[&str] = &["thumbnail", "small", "medium", "large"];

/// Незарезервированные символы URI по SigV4: всё остальное кодируется.
const UNRESERVED: &AsciiSet = &NON_ALPHANUMERIC.remove(b'-').remove(b'_').remove(b'.').remove(b'~');

#[derive(Debug, thiserror::Error)]
#[error("хранилище: {0}")]
pub struct StorageError(String);

fn client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(600))
            .build()
            .unwrap_or_default()
    })
}

fn hmac(key: &[u8], data: &str) -> Vec<u8> {
    let Ok(mut mac) = Hmac::<Sha256>::new_from_slice(key) else { return Vec::new() };
    mac.update(data.as_bytes());
    mac.finalize().into_bytes().to_vec()
}

/// Путь объекта: /bucket/ключ, каждая часть ключа закодирована (S3 кодирует один раз).
fn object_path(config: &S3, key: &str) -> String {
    let encoded: Vec<String> = key.split('/').map(|part| utf8_percent_encode(part, UNRESERVED).to_string()).collect();
    format!("/{}/{}", utf8_percent_encode(&config.bucket, UNRESERVED), encoded.join("/"))
}

/// Заголовки запроса с подписью SigV4: (имя, значение).
fn signed_headers(
    config: &S3,
    method: &str,
    host: &str,
    path: &str,
    payload_hash: &str,
    now: chrono::DateTime<chrono::Utc>,
) -> Vec<(String, String)> {
    let amz_date = now.format("%Y%m%dT%H%M%SZ").to_string();
    let day = now.format("%Y%m%d").to_string();
    let canonical_headers = format!("host:{host}\nx-amz-content-sha256:{payload_hash}\nx-amz-date:{amz_date}\n");
    let signed = "host;x-amz-content-sha256;x-amz-date";
    let canonical_request = format!("{method}\n{path}\n\n{canonical_headers}\n{signed}\n{payload_hash}");
    let scope = format!("{day}/{}/s3/aws4_request", config.region);
    let string_to_sign =
        format!("AWS4-HMAC-SHA256\n{amz_date}\n{scope}\n{}", hex::encode(Sha256::digest(canonical_request.as_bytes())));
    let k_date = hmac(format!("AWS4{}", config.secret_key).as_bytes(), &day);
    let k_region = hmac(&k_date, &config.region);
    let k_service = hmac(&k_region, "s3");
    let k_signing = hmac(&k_service, "aws4_request");
    let signature = hex::encode(hmac(&k_signing, &string_to_sign));
    vec![
        ("x-amz-date".into(), amz_date),
        ("x-amz-content-sha256".into(), payload_hash.to_string()),
        (
            "authorization".into(),
            format!("AWS4-HMAC-SHA256 Credential={}/{scope}, SignedHeaders={signed}, Signature={signature}", config.access_key),
        ),
    ]
}

async fn send(
    config: &S3,
    method: reqwest::Method,
    key: &str,
    body: Option<(Bytes, &str)>,
) -> Result<reqwest::StatusCode, StorageError> {
    let base = config.endpoint.trim_end_matches('/');
    let url = reqwest::Url::parse(&format!("{base}{}", object_path(config, key))).map_err(|e| StorageError(e.to_string()))?;
    let host = match (url.host_str(), url.port()) {
        (Some(host), Some(port)) => format!("{host}:{port}"),
        (Some(host), None) => host.to_string(),
        _ => return Err(StorageError("в адресе хранилища нет хоста".into())),
    };
    let payload =
        body.as_ref().map(|(data, _)| hex::encode(Sha256::digest(data))).unwrap_or_else(|| hex::encode(Sha256::digest(b"")));
    let headers = signed_headers(config, method.as_str(), &host, url.path(), &payload, chrono::Utc::now());
    let mut request = client().request(method, url);
    for (name, value) in headers {
        request = request.header(name, value);
    }
    if let Some((data, content_type)) = body {
        request = request.header("content-type", content_type).header("content-length", data.len()).body(data);
    }
    let response = request.send().await.map_err(|e| StorageError(e.to_string()))?;
    Ok(response.status())
}

/// Есть ли объект (exists в django-storages).
pub async fn exists(config: &S3, key: &str) -> Result<bool, StorageError> {
    let status = send(config, reqwest::Method::HEAD, key, None).await?;
    match status.as_u16() {
        200..=299 => Ok(true),
        404 => Ok(false),
        other => Err(StorageError(format!("HEAD {key}: {other}"))),
    }
}

pub async fn put(config: &S3, key: &str, data: Bytes, content_type: &str) -> Result<(), StorageError> {
    let status = send(config, reqwest::Method::PUT, key, Some((data, content_type))).await?;
    if status.is_success() { Ok(()) } else { Err(StorageError(format!("PUT {key}: {status}"))) }
}

/// Удаление; отсутствие объекта не ошибка.
pub async fn delete(config: &S3, key: &str) -> Result<(), StorageError> {
    let status = send(config, reqwest::Method::DELETE, key, None).await?;
    if status.is_success() || status.as_u16() == 404 { Ok(()) } else { Err(StorageError(format!("DELETE {key}: {status}"))) }
}

/// Удаляет файлы после фиксации (django-cleanup): ошибки только в журнал.
pub async fn delete_quietly(config: &S3, keys: Vec<String>) {
    for key in keys {
        if let Err(e) = delete(config, &key).await {
            tracing::warn!(error = %e, key, "не удалось удалить файл из хранилища");
        }
    }
}

/// Фото и его варианты stdimage: «users/…/a.jpg» и «users/…/a.small.webp».
pub fn with_variations(name: &str) -> Vec<String> {
    let mut out = vec![name.to_string()];
    let (dir, file) = match name.rsplit_once('/') {
        Some((dir, file)) => (format!("{dir}/"), file),
        None => (String::new(), name),
    };
    let stem = match file.rfind('.') {
        Some(at) if at > 0 => &file[..at],
        _ => file,
    };
    for variation in VARIATIONS {
        out.push(format!("{dir}{stem}.{variation}.webp"));
    }
    out
}

/// Имя файла из формы: последняя часть пути без непечатаемых символов (sanitize_file_name).
pub fn upload_name(raw: &str) -> String {
    let name = raw.rsplit('/').next().unwrap_or(raw);
    let name = name.rsplit('\\').next().unwrap_or(name);
    name.chars().filter(|c| !c.is_control()).collect()
}

/// get_valid_filename: пробелы в «_», остаются буквы, цифры, «-», «_» и «.».
pub fn valid_filename(name: &str) -> String {
    name.trim().replace(' ', "_").chars().filter(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.')).collect()
}

/// Каталог upload_to с датой: «users/%Y/%m/%d/» по местному времени, как datetime.now().
pub fn upload_dir(upload_to: &str) -> String {
    let local = time::local(time::now());
    upload_to
        .replace("%Y", &local.format("%Y").to_string())
        .replace("%m", &local.format("%m").to_string())
        .replace("%d", &local.format("%d").to_string())
}

/// Все расширения как PurePath.suffixes: «a.tar.gz» → «.tar.gz».
fn suffixes(file_name: &str) -> String {
    if file_name.ends_with('.') {
        return String::new();
    }
    let trimmed = file_name.trim_start_matches('.');
    match trimmed.split_once('.') {
        Some((_, rest)) => format!(".{rest}"),
        None => String::new(),
    }
}

fn random_suffix() -> String {
    const CHARS: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
    let mut rng = rand::rng();
    (0..7).map(|_| CHARS[rng.random_range(0..CHARS.len())] as char).collect()
}

/// Storage.get_available_name: если имя занято или длиннее max_length, к основе имени
/// добавляется «_» и 7 случайных знаков (основа укорачивается, чтобы влезть).
pub async fn available_name(config: &S3, name: &str, max_length: usize) -> Result<String, StorageError> {
    let (dir, file) = match name.rsplit_once('/') {
        Some((dir, file)) => (format!("{dir}/"), file.to_string()),
        None => (String::new(), name.to_string()),
    };
    let ext = suffixes(&file);
    let mut root = file.strip_suffix(ext.as_str()).unwrap_or(&file).to_string();
    let mut candidate = name.to_string();
    let mut attempts = 0;
    while exists(config, &candidate).await? || (max_length > 0 && candidate.chars().count() > max_length) {
        attempts += 1;
        if attempts > 100 {
            return Err(StorageError("не удалось подобрать свободное имя файла".into()));
        }
        candidate = format!("{dir}{root}_{}{ext}", random_suffix());
        if max_length == 0 {
            continue;
        }
        let length = candidate.chars().count();
        if length > max_length {
            let cut = length - max_length;
            let keep = root.chars().count().saturating_sub(cut);
            if keep == 0 {
                return Err(StorageError("имя файла слишком длинное".into()));
            }
            root = root.chars().take(keep).collect();
            candidate = format!("{dir}{root}_{}{ext}", random_suffix());
        }
    }
    Ok(candidate)
}

/// Загружает файл формы: ключ «upload_to/имя» (с суффиксом, если занято), как FieldFile.save.
pub async fn save_upload(
    config: &S3,
    upload_to: &str,
    filename: &str,
    data: Bytes,
    content_type: &str,
    max_length: usize,
) -> Result<String, StorageError> {
    let mut name = valid_filename(&upload_name(filename));
    if name.is_empty() || name == "." || name == ".." {
        name = "file".into();
    }
    let key = format!("{}{name}", upload_dir(upload_to));
    let key = available_name(config, &key, max_length).await?;
    let content_type = if content_type.is_empty() || content_type == "application/octet-stream" {
        mime_guess::from_path(&key).first_raw().unwrap_or("application/octet-stream").to_string()
    } else {
        content_type.to_string()
    };
    put(config, &key, data, &content_type).await?;
    Ok(key)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s3() -> S3 {
        S3 {
            endpoint: "http://minio:9000".into(),
            public_url: "http://localhost:9000".into(),
            bucket: "ombor-bucket".into(),
            access_key: "AKIDEXAMPLE".into(),
            secret_key: "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY".into(),
            region: "us-east-1".into(),
        }
    }

    #[test]
    fn names_follow_django_rules() {
        assert_eq!(valid_filename("Ombor Kassa_0.4.0_x64-setup.exe"), "Ombor_Kassa_0.4.0_x64-setup.exe");
        assert_eq!(valid_filename("john's portrait in 2004.jpg"), "johns_portrait_in_2004.jpg");
        assert_eq!(upload_name("C:\\Users\\a\\photo.jpg"), "photo.jpg");
        assert_eq!(suffixes("Ombor_Kassa_0.4.0_x64-setup.exe"), ".4.0_x64-setup.exe");
        assert_eq!(suffixes("photo.jpg"), ".jpg");
        assert_eq!(suffixes(".bashrc"), "");
        assert_eq!(
            with_variations("users/2026/12/14/a.jpg"),
            [
                "users/2026/12/14/a.jpg",
                "users/2026/12/14/a.thumbnail.webp",
                "users/2026/12/14/a.small.webp",
                "users/2026/12/14/a.medium.webp",
                "users/2026/12/14/a.large.webp"
            ]
        );
    }

    #[test]
    fn signature_matches_aws_example_shape() {
        let config = s3();
        assert_eq!(object_path(&config, "kassa/Ombor Kassa 1.0.exe"), "/ombor-bucket/kassa/Ombor%20Kassa%201.0.exe");
        let now = chrono::DateTime::parse_from_rfc3339("2013-05-24T00:00:00Z").unwrap().with_timezone(&chrono::Utc);
        let empty = hex::encode(Sha256::digest(b""));
        let headers = signed_headers(&config, "HEAD", "minio:9000", "/ombor-bucket/a.exe", &empty, now);
        let auth = &headers.iter().find(|(n, _)| n == "authorization").unwrap().1;
        assert!(auth.starts_with("AWS4-HMAC-SHA256 Credential=AKIDEXAMPLE/20130524/us-east-1/s3/aws4_request, SignedHeaders=host;x-amz-content-sha256;x-amz-date, Signature="));
        assert_eq!(auth.rsplit('=').next().unwrap().len(), 64);
    }
}
