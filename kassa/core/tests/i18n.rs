//! Языки кассы: каталоги сходятся с кодом, подстановки на месте, кириллица и новая латиница
//! собраны из uz.json, язык уходит серверу в каждом запросе (HTTP и сокет) и хранится в настройках.
//! Отдельный процесс: здесь меняют язык всей кассы, другим проверкам это не мешает.

mod i18n {
    pub mod scan;
}

use futures_util::{SinkExt, StreamExt};
use i18n::scan;
use kassa::i18n::{Locale, translit};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

fn locale_of(code: &str) -> Locale {
    Locale::from_code(code).unwrap()
}

#[test]
fn catalogs_match_the_code() {
    let (found, problems) = scan::scan_all();
    assert!(problems.is_empty(), "{problems:#?}");
    let mut keys: BTreeMap<String, String> = BTreeMap::new();
    for f in &found {
        keys.entry(f.msgid.clone()).or_insert(format!("{}:{}", f.file, f.line));
    }
    assert!(keys.len() > 300, "нашлось только {} ключей: сканер сломался?", keys.len());
    let mut errors = vec![];
    for (key, place) in &keys {
        let forms = key.split('|').count();
        if forms != 1 && forms != 3 {
            errors.push(format!("{place}: у русского ключа {forms} форм, нужно 3: {key}"));
        }
    }
    for code in scan::LOCALES {
        let locale = locale_of(code);
        let catalog = scan::read_catalog(code);
        let mut seen = BTreeSet::new();
        for (key, value) in &catalog {
            if !seen.insert(key) {
                errors.push(format!("{code}.json: ключ дважды: {key}"));
            }
            if !keys.contains_key(key) {
                errors.push(format!("{code}.json: такого текста в коде больше нет: {key}"));
                continue;
            }
            if value.trim().is_empty() {
                errors.push(format!("{code}.json: пустой перевод: {key}"));
            }
            if scan::placeholders(key) != scan::placeholders(value) {
                errors.push(format!("{code}.json: подстановки не те: {key} → {value}"));
            }
            if key.contains('|') && value.split('|').count() != locale.plural_forms() {
                errors.push(format!("{code}.json: нужно {} форм: {key} → {value}", locale.plural_forms()));
            }
            if !key.contains('|') && value.contains('|') {
                errors.push(format!("{code}.json: «|» только в формах множественного числа: {value}"));
            }
        }
        // Недостающие переводы не пропускаются молча.
        for (key, place) in &keys {
            if !seen.contains(key) {
                errors.push(format!("{code}.json: нет перевода ({place}): {key}"));
            }
        }
    }
    assert!(errors.is_empty(), "{} ошибок:\n{}", errors.len(), errors.join("\n"));
}

#[test]
fn cyrillic_and_new_latin_are_built_from_uz() {
    let uz = scan::read_catalog("uz");
    let new_latin: fn(&str, &str) -> String = |_, v| translit::to_new_latin(v);
    for (code, convert) in [("uz-Cyrl", translit::cyrillic_entry as fn(&str, &str) -> String), ("uz-new", new_latin)] {
        let expected: Vec<(String, String)> = uz.iter().map(|(k, v)| (k.clone(), convert(k, v))).collect();
        assert!(
            scan::read_catalog(code) == expected,
            "{code}.json не совпадает с uz.json: cargo run -p kassa-core --example i18n"
        );
    }
}

#[test]
fn catalogs_load_into_the_kassa() {
    for locale in Locale::ALL {
        let parsed: Value = serde_json::from_str(locale.catalog_json()).unwrap();
        assert_eq!(parsed.as_object().unwrap().len(), locale.catalog().len(), "{}", locale.code());
    }
    let shift = |locale| kassa::i18n::with_locale(locale, || kassa::t!("Смена №{number}", number = 12));
    assert_eq!(shift(Locale::Ru), "Смена №12");
    assert_eq!(shift(Locale::En), "Shift No. 12");
    assert_eq!(shift(Locale::Uz), "12-smena");
    assert_eq!(shift(Locale::UzCyrl), "12-смена");
    assert_eq!(shift(Locale::UzNew), "12-smena");
    // Формы множественного числа: ключ экрана проверки поставки (ui/app.js).
    let key = "Отметить {n} непроверенную строку как «сходится»?|Отметить {n} непроверенные строки как «сходится»?|Отметить {n} непроверенных строк как «сходится»?";
    let lines = |locale, n| kassa::i18n::translate(locale, key, Some(n), &[]);
    assert_eq!(lines(Locale::Ru, 3), "Отметить 3 непроверенные строки как «сходится»?");
    assert_eq!(lines(Locale::Ru, 5), "Отметить 5 непроверенных строк как «сходится»?");
    assert_eq!(lines(Locale::En, 1), "Mark 1 unchecked line as “matches”?");
    assert_eq!(lines(Locale::En, 3), "Mark 3 unchecked lines as “matches”?");
    assert_eq!(lines(Locale::Uz, 3), "3 ta tekshirilmagan qator «mos» deb belgilansinmi?");
    assert_eq!(lines(Locale::UzNew, 3), "3 ta tekşirilmagan qator «mos» deb belgilansinmi?");
}

/// HTTP-сервер на один запрос: отвечает {"ok": true} и отдаёт заголовки запроса.
fn http_once() -> (String, std::thread::JoinHandle<Vec<String>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let handle = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut headers = vec![];
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap() < 3 {
                break;
            }
            headers.push(line.trim().to_string());
        }
        let body = r#"{"ok": true}"#;
        let head = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        stream.write_all(head.as_bytes()).and_then(|_| stream.write_all(body.as_bytes())).unwrap();
        headers
    });
    (address, handle)
}

#[test]
fn http_requests_carry_the_language() {
    for locale in [Locale::UzCyrl, Locale::En] {
        let (server, headers) = http_once();
        let answer = kassa::i18n::with_locale(locale, || kassa::api::Api::new(&server, "").get("stock"));
        assert_eq!(answer.unwrap(), json!({"ok": true}));
        let headers = headers.join().unwrap();
        let language: Vec<&String> = headers.iter().filter(|h| h.to_ascii_lowercase().starts_with("accept-language:")).collect();
        assert_eq!(language, [&format!("accept-language: {}", locale.code())], "{headers:?}");
    }
}

/// Сокет и язык всей кассы: рукопожатие несёт Accept-Language, а после смены языка касса
/// подключается заново, чтобы и ответы по сокету шли на новом языке.
#[test]
fn socket_reconnects_with_the_new_language() {
    use tokio_tungstenite::tungstenite::Message;
    use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};
    kassa::i18n::set_locale(Locale::UzNew);
    let runtime = kassa::runtime();
    let heard: Arc<Mutex<Vec<String>>> = Arc::default();
    let address = runtime.block_on(async {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let heard = heard.clone();
        runtime.spawn(async move {
            loop {
                let (stream, _) = listener.accept().await.unwrap();
                let heard = heard.clone();
                tokio::spawn(async move {
                    let record = |request: &Request, response: Response| {
                        let language = request.headers().get("accept-language").map(|v| v.to_str().unwrap().to_string());
                        heard.lock().unwrap().push(language.unwrap_or_default());
                        Ok(response)
                    };
                    let Ok(mut socket) = tokio_tungstenite::accept_hdr_async(stream, record).await else { return };
                    while let Some(Ok(message)) = socket.next().await {
                        if let Message::Text(text) = message {
                            let request: Value = serde_json::from_str(text.as_str()).unwrap();
                            let answer = json!({"type": "response", "id": request["id"], "status": 200, "body": {"ok": true}});
                            let _ = socket.send(Message::Text(answer.to_string().into())).await;
                        }
                    }
                });
            }
        });
        address
    });
    let server = format!("http://{address}");
    let db = Arc::new(Mutex::new(kassa::db::Db::memory().unwrap()));
    kassa::sync::lock(&db).set("server", &server).unwrap();
    kassa::sync::lock(&db).set("token", "test-token").unwrap();
    kassa::link::start(db, |_| {});
    let wait = |what: &str, done: &dyn Fn() -> bool| {
        let started = Instant::now();
        while !done() {
            assert!(started.elapsed() < Duration::from_secs(10), "не дождались: {what}");
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    wait("сокет", &|| kassa::link::link().connected());
    assert_eq!(heard.lock().unwrap().clone(), ["uz-new"]);
    let ask = || kassa::link::link().request(&server, "test-token", "GET", "stock", None, Duration::from_secs(5));
    assert_eq!(ask(), kassa::link::Sent::Answer(200, json!({"ok": true})));
    // Язык сменили: этот запрос идёт по HTTP, сокет открывается заново уже на английском.
    kassa::i18n::set_locale(Locale::En);
    assert_eq!(ask(), kassa::link::Sent::NotSent);
    wait("второе рукопожатие", &|| heard.lock().unwrap().len() == 2 && kassa::link::link().connected());
    assert_eq!(heard.lock().unwrap().clone(), ["uz-new", "en"]);
    wait("ответ по сокету", &|| ask() == kassa::link::Sent::Answer(200, json!({"ok": true})));
    kassa::i18n::set_locale(Locale::Ru);
}
