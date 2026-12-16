//! Связь с сервером Ombor.

use crate::db::Res;
use crate::link::{Sent, WAIT, link};
use crate::t;
use serde_json::Value;
use std::time::Duration;
use ureq::Agent;

#[derive(Debug)]
pub enum Fail {
    /// Нет интернета или сервер не отвечает: касса продолжает работать.
    Offline(String),
    /// Токен больше не действует: нужно войти заново.
    Denied(String),
    /// Сервер ответил отказом.
    Refused(String),
}

impl Fail {
    pub fn text(self) -> String {
        match self {
            Fail::Offline(m) | Fail::Denied(m) | Fail::Refused(m) => m,
        }
    }
}

/// Версию касса сообщает в каждом запросе: после обновления она не входит заново.
const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Язык кассы для сервера: ошибки и подписи он присылает на нём. Ровно один из кодов
/// ru, en, uz, uz-Cyrl, uz-new (kassa::i18n).
pub fn language() -> &'static str {
    crate::i18n::locale().code()
}

pub struct Api {
    agent: Agent,
    base: String,
    token: String,
}

/// Пароль и выручка не должны идти по открытому каналу через интернет.
/// Без HTTPS разрешён только этот компьютер и локальная сеть магазина.
/// Адрес без схемы дополняется: https:// для интернета, http:// для локальной сети.
pub fn check_server(address: &str) -> Res<String> {
    let address = address.trim();
    if address.chars().any(char::is_whitespace) {
        return Err(t!("В адресе сервера не должно быть пробелов"));
    }
    let (scheme, rest) = match address.split_once("://") {
        Some((scheme, rest)) => (Some(scheme.to_ascii_lowercase()), rest),
        None => (None, address),
    };
    let rest = rest.trim_end_matches('/');
    let host = rest.split(['/', ':', '?', '#']).next().unwrap_or_default();
    if host.is_empty() {
        return Err(t!("Укажите адрес сервера"));
    }
    let local = host.eq_ignore_ascii_case("localhost")
        || host.parse::<std::net::Ipv4Addr>().is_ok_and(|ip| ip.is_loopback() || ip.is_private());
    match scheme.as_deref() {
        Some("https") => Ok(format!("https://{rest}")),
        Some("http") if local => Ok(format!("http://{rest}")),
        Some("http") => Err(t!("Для этого адреса нужен https://")),
        Some(_) => Err(t!("Адрес сервера начинается с https://")),
        None if local => Ok(format!("http://{rest}")),
        None => Ok(format!("https://{rest}")),
    }
}

fn agent(global: Duration) -> Agent {
    let tls = ureq::tls::TlsConfig::builder()
        .provider(ureq::tls::TlsProvider::NativeTls)
        .root_certs(ureq::tls::RootCerts::PlatformVerifier)
        .build();
    Agent::config_builder()
        .tls_config(tls)
        .timeout_connect(Some(Duration::from_secs(7)))
        .timeout_global(Some(global))
        .http_status_as_error(false)
        .build()
        .new_agent()
}

/// Отвечает ли по адресу сервер Ombor. Проверяется до смены сервера: опечатка в адресе
/// не должна разлогинить кассу и стереть её данные.
pub fn probe(base: &str) -> bool {
    match agent(Duration::from_secs(10)).get(format!("{base}/healthcheck/")).call() {
        Ok(mut response) => {
            response.status().as_u16() == 200 && response.body_mut().read_to_string().is_ok_and(|text| text.contains("\"ok\""))
        }
        Err(_) => false,
    }
}

impl Api {
    pub fn new(base: &str, token: &str) -> Api {
        Api { agent: agent(Duration::from_secs(40)), base: base.into(), token: token.into() }
    }

    /// Сессия, от имени которой идут запросы. Обмен сверяет её с базой перед записью:
    /// если за время запроса сменили сервер или вышли, ответ прежней сессии не записывается.
    pub fn token(&self) -> &str {
        &self.token
    }

    /// Сначала сокет (link.rs), без него HTTP. Чтение безопасно повторить, поэтому
    /// потерянный в сокете GET повторяется по HTTP.
    pub fn get(&self, path: &str) -> Result<Value, Fail> {
        if let Sent::Answer(status, body) = link().request(&self.base, &self.token, "GET", path, None, WAIT) {
            return answer(status, Ok(body));
        }
        let mut request = self
            .agent
            .get(format!("{}/api/v1/{path}", self.base))
            .header("X-Kassa-Version", VERSION)
            .header("Accept-Language", language());
        if !self.token.is_empty() {
            request = request.header("Authorization", format!("Token {}", self.token));
        }
        self.read(request.call())
    }

    /// Запись по HTTP повторяется, только если в сокет она не ушла: иначе сервер мог
    /// её уже выполнить, и повтор, например, создал бы вторую заявку.
    pub fn post(&self, path: &str, body: &Value) -> Result<Value, Fail> {
        match link().request(&self.base, &self.token, "POST", path, Some(body), WAIT) {
            Sent::Answer(status, body) => return answer(status, Ok(body)),
            Sent::Lost => return Err(Fail::Offline(t!("Связь прервалась, сервер мог не получить запрос"))),
            Sent::NotSent => {}
        }
        let mut request = self
            .agent
            .post(format!("{}/api/v1/{path}", self.base))
            .header("X-Kassa-Version", VERSION)
            .header("Accept-Language", language());
        if !self.token.is_empty() {
            request = request.header("Authorization", format!("Token {}", self.token));
        }
        self.read(request.send_json(body))
    }

    fn read(&self, sent: Result<ureq::http::Response<ureq::Body>, ureq::Error>) -> Result<Value, Fail> {
        let mut response = sent.map_err(|e| Fail::Offline(t!("Нет связи с сервером ({error})", error = e)))?;
        let status = response.status().as_u16();
        let body = response.body_mut().with_config().limit(64 << 20).read_json::<Value>().map_err(|e| e.to_string());
        answer(status, body)
    }
}

/// Ответ сервера одинаково для сокета и HTTP.
fn answer(status: u16, body: Result<Value, String>) -> Result<Value, Fail> {
    match (status, body) {
        (200..=299, Ok(body)) => Ok(body),
        (200..=299, Err(e)) => Err(Fail::Offline(t!("Связь прервалась ({error})", error = e))),
        (500.., _) => Err(Fail::Offline(t!("Сервер временно не работает ({status})", status = status))),
        (_, body) => {
            let body = body.unwrap_or_default();
            let text = match body["error"].as_str().or(body["detail"].as_str()) {
                Some(text) => text.to_string(),
                None => t!("Сервер отклонил запрос"),
            };
            let text = text.trim_end_matches('.').to_string();
            Err(if status == 401 { Fail::Denied(text) } else { Fail::Refused(text) })
        }
    }
}

/// Значение для строки запроса.
pub fn encode(text: &str) -> String {
    text.bytes()
        .map(|b| match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_http_only_at_home() {
        for (typed, saved) in [
            ("https://ombor.uz/", "https://ombor.uz"),
            (" HTTPS://ombor.uz ", "https://ombor.uz"),
            ("ombor.uz", "https://ombor.uz"),
            ("http://localhost:8030", "http://localhost:8030"),
            ("192.168.1.5:8000", "http://192.168.1.5:8000"),
            ("http://127.0.0.1", "http://127.0.0.1"),
        ] {
            assert_eq!(check_server(typed).as_deref(), Ok(saved), "{typed}");
        }
        for bad in
            ["http://ombor.uz", "", "https://", "ftp://ombor.uz", "ombor .uz", "http://8.8.8.8", "http://localhost.evil.uz"]
        {
            assert!(check_server(bad).is_err(), "{bad}");
        }
    }
}
