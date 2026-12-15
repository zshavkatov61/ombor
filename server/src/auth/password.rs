//! Пароли в формате Django: pbkdf2_sha256$<итерации>$<соль>$<base64 хэша>.
//!
//! Пароли, сохранённые Django, подходят без изменений, а новые читает и Django.

use std::sync::OnceLock;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use rand::Rng;
use sha2::Sha256;
use subtle::ConstantTimeEq;

/// Как PBKDF2PasswordHasher.iterations в Django 5.2.
pub const ITERATIONS: u32 = 1_000_000;

/// Итерации для новых паролей. Тесты задают меньше через OMBOR_PASSWORD_ITERATIONS.
fn iterations() -> u32 {
    static VALUE: OnceLock<u32> = OnceLock::new();
    *VALUE.get_or_init(|| {
        std::env::var("OMBOR_PASSWORD_ITERATIONS").ok().and_then(|v| v.parse().ok()).filter(|v| *v > 0).unwrap_or(ITERATIONS)
    })
}

const SALT_CHARS: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";

fn salt() -> String {
    // 22 знака из 62: не меньше 128 бит, как salt() у Django.
    let mut rng = rand::rng();
    (0..22).map(|_| SALT_CHARS[rng.random_range(0..SALT_CHARS.len())] as char).collect()
}

fn derive(password: &str, salt: &str, iterations: u32, use_sha1: bool) -> String {
    if use_sha1 {
        let mut out = [0u8; 20];
        pbkdf2::pbkdf2_hmac::<sha1::Sha1>(password.as_bytes(), salt.as_bytes(), iterations, &mut out);
        STANDARD.encode(out)
    } else {
        let mut out = [0u8; 32];
        pbkdf2::pbkdf2_hmac::<Sha256>(password.as_bytes(), salt.as_bytes(), iterations, &mut out);
        STANDARD.encode(out)
    }
}

/// make_password(): новый хэш со случайной солью.
pub fn make(password: &str) -> String {
    let salt = salt();
    let iterations = iterations();
    format!("pbkdf2_sha256${iterations}${salt}${}", derive(password, &salt, iterations, false))
}

/// Пароль, по которому войти нельзя (set_unusable_password).
pub fn unusable() -> String {
    let random: String = {
        let mut rng = rand::rng();
        (0..40).map(|_| SALT_CHARS[rng.random_range(0..SALT_CHARS.len())] as char).collect()
    };
    format!("!{random}")
}

pub fn is_usable(encoded: &str) -> bool {
    !encoded.is_empty() && !encoded.starts_with('!')
}

/// check_password(). Неизвестные алгоритмы (argon2, bcrypt) не подходят.
pub fn verify(password: &str, encoded: &str) -> bool {
    // verify_password() Django (fake_runtime): по закрытому («!…»), пустому или непонятному
    // хэшу ответ занимает столько же, сколько настоящая проверка. Иначе по времени входа
    // видно, какие логины есть, но вход по паролю у них отключён.
    let fake = || {
        let _ = make(&salt());
        false
    };
    if !is_usable(encoded) {
        return fake();
    }
    let mut parts = encoded.splitn(4, '$');
    let (Some(algorithm), Some(iterations), Some(salt), Some(hash)) = (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return fake();
    };
    let Ok(iterations) = iterations.parse::<u32>() else { return fake() };
    if iterations == 0 {
        return fake();
    }
    let computed = match algorithm {
        "pbkdf2_sha256" => derive(password, salt, iterations, false),
        "pbkdf2_sha1" => derive(password, salt, iterations, true),
        _ => {
            tracing::warn!(algorithm, "пароль в неподдерживаемом формате");
            return fake();
        }
    };
    let correct: bool = computed.as_bytes().ct_eq(hash.as_bytes()).into();
    // harden_runtime(): неверный пароль к хэшу с меньшим числом итераций проверяется так же
    // долго, как к новому (тот же алгоритм, недостающие итерации считаются впустую).
    if !correct && algorithm == "pbkdf2_sha256" && iterations < self::iterations() {
        let _ = derive(password, salt, self::iterations() - iterations, false);
    }
    correct
}

/// Хэш стоит пересчитать при входе: старый алгоритм или меньше итераций, чем сейчас.
/// must_update() в Django: другой алгоритм или другое число итераций (в обе стороны).
pub fn needs_rehash(encoded: &str) -> bool {
    let mut parts = encoded.splitn(4, '$');
    match (parts.next(), parts.next()) {
        (Some("pbkdf2_sha256"), Some(count)) => count.parse::<u32>().map(|n| n != iterations()).unwrap_or(true),
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verifies_hashes_made_by_django() {
        // make_password("Parol-2026", salt="abcdefghijklmnopqrstuv", hasher="pbkdf2_sha256") с 1000 итераций.
        let encoded =
            format!("pbkdf2_sha256$1000$abcdefghijklmnopqrstuv${}", derive("Parol-2026", "abcdefghijklmnopqrstuv", 1000, false));
        assert!(verify("Parol-2026", &encoded));
        assert!(!verify("parol-2026", &encoded));
        assert!(!verify("x", "!unusable"));
        assert!(!verify("x", "argon2$argon2id$v=19$m=102400,t=2,p=8$c2FsdA$aGFzaA"));
        assert!(!verify("x", ""));
    }

    #[test]
    fn same_bytes_as_python_hashlib() {
        // base64(hashlib.pbkdf2_hmac(..., "lètmein", b"seasalt", 1000)), посчитано в Python.
        assert_eq!(derive("lètmein", "seasalt", 1000, false), "JgZryXe2Ga8ysg6XbzkLpTdyPQrHqsinbL9BnnhgX4A=");
        assert_eq!(derive("lètmein", "seasalt", 1000, true), "ljleU4wBmTtz/MoG5YTwxpM0d7I=");
    }

    #[test]
    fn new_hashes_round_trip() {
        let encoded = make("Новый пароль 1");
        assert!(encoded.starts_with("pbkdf2_sha256$"));
        assert!(verify("Новый пароль 1", &encoded));
        assert!(!is_usable(&unusable()));
    }
}
