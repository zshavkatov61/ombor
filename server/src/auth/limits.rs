//! Защита от перебора паролей: общая для кабинета, админки и кассы.
//!
//! В Django счётчики жили в Redis. Здесь они в памяти процесса: сервер один, а после
//! перезапуска счёт начинается заново, как после очистки кэша.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

pub const MAX_FAILURES: u32 = 10;
pub const WINDOW: Duration = Duration::from_secs(15 * 60);
pub const MESSAGE: &str = "Слишком много попыток входа. Подождите 15 минут.";

#[derive(Default)]
pub struct Limits {
    failures: Mutex<HashMap<String, (u32, Instant)>>,
}

fn key(ip: &str, username: &str) -> String {
    let raw = format!("{ip}|{}", username.trim().to_lowercase());
    hex::encode(Sha256::digest(raw.as_bytes()))
}

impl Limits {
    pub fn is_blocked(&self, ip: &str, username: &str) -> bool {
        let now = Instant::now();
        let failures = self.failures.lock().unwrap_or_else(|e| e.into_inner());
        failures.get(&key(ip, username)).is_some_and(|(count, until)| *until > now && *count >= MAX_FAILURES)
    }

    /// Ошибка входа: счётчик растёт, а срок отсчитывается заново, как cache.set(..., WINDOW).
    pub fn note_failure(&self, ip: &str, username: &str) {
        let now = Instant::now();
        let mut failures = self.failures.lock().unwrap_or_else(|e| e.into_inner());
        if failures.len() > 10_000 {
            failures.retain(|_, (_, until)| *until > now);
        }
        let entry = failures.entry(key(ip, username)).or_insert((0, now));
        let count = if entry.1 > now { entry.0 } else { 0 };
        *entry = (count + 1, now + WINDOW);
    }

    pub fn reset(&self, ip: &str, username: &str) {
        self.failures.lock().unwrap_or_else(|e| e.into_inner()).remove(&key(ip, username));
    }

    pub fn clear(&self) {
        self.failures.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ten_failures_block_until_reset() {
        let limits = Limits::default();
        for _ in 0..MAX_FAILURES - 1 {
            limits.note_failure("1.2.3.4", " Shop1 ");
        }
        assert!(!limits.is_blocked("1.2.3.4", "shop1"));
        limits.note_failure("1.2.3.4", "SHOP1");
        assert!(limits.is_blocked("1.2.3.4", "shop1"));
        assert!(!limits.is_blocked("1.2.3.5", "shop1"));
        limits.reset("1.2.3.4", "shop1");
        assert!(!limits.is_blocked("1.2.3.4", "shop1"));
    }
}
