//! Связь с сервером по WebSocket: основной канал. HTTP (api.rs) остаётся запасным.
//!
//! Касса держит одно соединение /ws/kassa/ и шлёт по нему те же запросы, что и по HTTP.
//! Сервер сам сообщает об изменениях (остатки, каталог, поставки, новая версия кассы,
//! завершённая сессия), поэтому касса узнаёт о них сразу, а не при следующем опросе.
//! Пока сокета нет, всё идёт по HTTP, и касса раз в несколько секунд пробует подключиться снова.

use crate::db::Db;
use crate::sync::lock;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, mpsc};
use std::time::{Duration, Instant};
use tokio::sync::{Notify, mpsc as queue};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

/// Сколько ждать ответа на запрос: столько же, сколько HTTP-клиент.
pub const WAIT: Duration = Duration::from_secs(40);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const PING_EVERY: Duration = Duration::from_secs(20);
/// Столько тишины (ни сообщений, ни pong) значит, что соединение умерло, хотя TCP этого не заметил.
const SILENCE: Duration = Duration::from_secs(60);
const MAX_BACKOFF: Duration = Duration::from_secs(30);

/// О чём сообщает сервер и сама связь.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Event {
    Connected,
    Disconnected,
    Stock,
    Catalog,
    Transfers,
    Update,
    Denied,
}

/// Чем кончился запрос по сокету.
#[derive(Debug, PartialEq)]
pub enum Sent {
    /// Сокета нет: запрос никуда не ушёл, можно отправить по HTTP.
    NotSent,
    /// Ушёл, но ответа нет: сервер мог его выполнить.
    Lost,
    Answer(u16, Value),
}

struct Open {
    base: String,
    token: String,
    /// Язык из рукопожатия (Accept-Language): по нему сервер отвечает на все запросы сокета.
    language: &'static str,
    out: queue::UnboundedSender<String>,
}

pub struct Link {
    open: Mutex<Option<Open>>,
    pending: Mutex<HashMap<u64, mpsc::Sender<(u16, Value)>>>,
    next: AtomicU64,
    restart: Notify,
}

fn held<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn link() -> &'static Link {
    static LINK: OnceLock<Link> = OnceLock::new();
    LINK.get_or_init(|| Link {
        open: Mutex::new(None),
        pending: Mutex::new(HashMap::new()),
        next: AtomicU64::new(1),
        restart: Notify::new(),
    })
}

impl Link {
    pub fn connected(&self) -> bool {
        held(&self.open).is_some()
    }

    /// Вход, выход или смена сессии: переподключиться с новым токеном.
    pub fn restart(&self) {
        self.restart.notify_one();
    }

    /// Запрос по сокету, если он открыт для этого сервера, этой сессии и этого языка. Язык сменили:
    /// запрос идёт по HTTP, а сокет открывается заново с новым Accept-Language.
    pub fn request(&self, base: &str, token: &str, method: &str, path: &str, body: Option<&Value>, wait: Duration) -> Sent {
        // Команды экрана выполняются в потоке tokio. Запрос будит задачу сокета, и tokio кладёт её
        // в очередь этого же потока; если поток просто ждёт ответа, задача стоит до таймаута.
        // block_in_place отдаёт очередь другим потокам на время ожидания.
        let inside_runtime = tokio::runtime::Handle::try_current()
            .is_ok_and(|runtime| runtime.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread);
        if inside_runtime {
            tokio::task::block_in_place(|| self.request_now(base, token, method, path, body, wait))
        } else {
            self.request_now(base, token, method, path, body, wait)
        }
    }

    fn request_now(&self, base: &str, token: &str, method: &str, path: &str, body: Option<&Value>, wait: Duration) -> Sent {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (answer, waiting) = mpsc::channel();
        {
            let open = held(&self.open);
            let Some(open) = open.as_ref().filter(|o| o.base == base && o.token == token && !token.is_empty()) else {
                return Sent::NotSent;
            };
            if open.language != crate::api::language() {
                self.restart();
                return Sent::NotSent;
            }
            held(&self.pending).insert(id, answer);
            let text = json!({"type": "request", "id": id, "method": method, "path": path, "body": body}).to_string();
            if open.out.send(text).is_err() {
                held(&self.pending).remove(&id);
                return Sent::NotSent;
            }
        }
        match waiting.recv_timeout(wait) {
            Ok((status, body)) => Sent::Answer(status, body),
            Err(_) => {
                held(&self.pending).remove(&id);
                Sent::Lost
            }
        }
    }

    /// Разбирает сообщение сервера. Ответ отдаёт ждущему запросу, событие возвращает.
    fn receive(&self, text: &str) -> Option<Event> {
        let message: Value = serde_json::from_str(text).ok()?;
        match message["type"].as_str()? {
            "response" => {
                let id = message["id"].as_u64()?;
                let status = message["status"].as_u64().unwrap_or(500) as u16;
                if let Some(waiter) = held(&self.pending).remove(&id) {
                    let _ = waiter.send((status, message["body"].clone()));
                }
                None
            }
            "event" => match message["what"].as_str()? {
                "stock" => Some(Event::Stock),
                "catalog" => Some(Event::Catalog),
                "transfers" => Some(Event::Transfers),
                "update" => Some(Event::Update),
                "denied" => Some(Event::Denied),
                _ => None,
            },
            _ => None,
        }
    }

    /// Соединение закрыто: ждущие запросы сразу узнают, что ответа не будет.
    fn close(&self) {
        *held(&self.open) = None;
        held(&self.pending).clear();
    }
}

/// http://host:8010 → ws://host:8010/ws/kassa/, https → wss.
pub fn socket_url(server: &str) -> Option<String> {
    let server = server.trim_end_matches('/');
    if let Some(rest) = server.strip_prefix("https://") {
        Some(format!("wss://{rest}/ws/kassa/"))
    } else {
        server.strip_prefix("http://").map(|rest| format!("ws://{rest}/ws/kassa/"))
    }
}

/// Запускает фоновую связь. on_event вызывается из задачи tokio и не должен блокироваться надолго.
pub fn start(db: Arc<Mutex<Db>>, on_event: impl Fn(Event) + Send + Sync + 'static) {
    crate::runtime().spawn(async move {
        let mut backoff = Duration::from_secs(1);
        loop {
            let (server, token) = {
                let db = lock(&db);
                (db.text("server").unwrap_or_default(), db.text("token").unwrap_or_default())
            };
            let pause = if server.is_empty() || token.is_empty() {
                Duration::from_secs(5)
            } else {
                let started = Instant::now();
                let result = session(&server, &token, &on_event).await;
                let was_open = link().connected();
                link().close();
                if was_open {
                    on_event(Event::Disconnected);
                }
                // Долго проработавшее соединение переподключаем сразу, отказы растягиваем.
                if result.is_ok() || started.elapsed() > SILENCE {
                    backoff = Duration::from_secs(1);
                } else {
                    backoff = (backoff * 2).min(MAX_BACKOFF);
                }
                backoff
            };
            tokio::select! {
                _ = tokio::time::sleep(pause) => {}
                _ = link().restart.notified() => {}
            }
        }
    });
}

async fn session(server: &str, token: &str, on_event: &impl Fn(Event)) -> Result<(), String> {
    let url = socket_url(server).ok_or("неизвестная схема адреса")?;
    let mut request = url.into_client_request().map_err(|e| e.to_string())?;
    let headers = request.headers_mut();
    headers.insert("Authorization", format!("Token {token}").parse().map_err(|_| "токен")?);
    headers.insert("X-Kassa-Version", env!("CARGO_PKG_VERSION").parse().map_err(|_| "версия")?);
    // Сервер берёт заголовки рукопожатия для всех запросов по сокету.
    let language = crate::api::language();
    headers.insert("Accept-Language", language.parse().map_err(|_| "язык")?);
    let (socket, _) = tokio::time::timeout(CONNECT_TIMEOUT, tokio_tungstenite::connect_async(request))
        .await
        .map_err(|_| "сервер не ответил")?
        .map_err(|e| e.to_string())?;
    let (mut write, mut read) = socket.split();
    let (out, mut outgoing) = queue::unbounded_channel::<String>();
    *held(&link().open) = Some(Open { base: server.into(), token: token.into(), language, out });
    on_event(Event::Connected);
    let mut ping = tokio::time::interval(PING_EVERY);
    let mut heard = Instant::now();
    loop {
        tokio::select! {
            message = read.next() => match message {
                Some(Ok(Message::Text(text))) => {
                    heard = Instant::now();
                    if let Some(event) = link().receive(text.as_str()) {
                        on_event(event);
                    }
                }
                Some(Ok(Message::Close(_))) | None => return Ok(()),
                Some(Ok(_)) => heard = Instant::now(),
                Some(Err(e)) => return Err(e.to_string()),
            },
            Some(text) = outgoing.recv() => {
                write.send(Message::Text(text.into())).await.map_err(|e| e.to_string())?;
            }
            _ = ping.tick() => {
                if heard.elapsed() > SILENCE {
                    return Err("сервер молчит".into());
                }
                write.send(Message::Ping(Vec::new().into())).await.map_err(|e| e.to_string())?;
            }
            _ = link().restart.notified() => {
                let _ = write.send(Message::Close(None)).await;
                return Ok(());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn socket_address_follows_server_scheme() {
        assert_eq!(socket_url("https://ombor.uz").as_deref(), Some("wss://ombor.uz/ws/kassa/"));
        assert_eq!(socket_url("http://192.168.1.5:8010/").as_deref(), Some("ws://192.168.1.5:8010/ws/kassa/"));
        assert_eq!(socket_url("ftp://x"), None);
    }

    #[test]
    fn without_socket_requests_go_over_http() {
        assert_eq!(link().request("http://x", "t", "GET", "stock", None, WAIT), Sent::NotSent);
        assert_eq!(link().request("http://x", "", "GET", "stock", None, WAIT), Sent::NotSent);
    }

    #[test]
    fn answers_find_their_request_and_events_are_recognised() {
        let (answer, waiting) = mpsc::channel();
        held(&link().pending).insert(77, answer);
        assert_eq!(link().receive(r#"{"type":"response","id":77,"status":200,"body":{"ok":true}}"#), None);
        assert_eq!(waiting.recv().unwrap(), (200, json!({"ok": true})));
        assert_eq!(link().receive(r#"{"type":"event","what":"stock"}"#), Some(Event::Stock));
        assert_eq!(link().receive(r#"{"type":"event","what":"denied"}"#), Some(Event::Denied));
        assert_eq!(link().receive("не json"), None);
    }

    /// Запрос из команды (поток tokio) будит задачу сокета на том же потоке. Если поток при этом
    /// просто ждёт ответа, задача не выполняется до таймаута. Ответ должен прийти сразу.
    #[test]
    fn request_from_a_tokio_worker_is_answered_at_once() {
        let runtime = crate::runtime();
        let address = runtime.block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            runtime.spawn(async move {
                let (stream, _) = listener.accept().await.unwrap();
                let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
                while let Some(Ok(message)) = socket.next().await {
                    if let Message::Text(text) = message {
                        let request: Value = serde_json::from_str(text.as_str()).unwrap();
                        let answer = json!({"type": "response", "id": request["id"], "status": 200, "body": {"ok": true}});
                        socket.send(Message::Text(answer.to_string().into())).await.unwrap();
                    }
                }
            });
            address
        });
        let server = format!("http://{address}");
        let db = Arc::new(Mutex::new(Db::memory().unwrap()));
        lock(&db).set("server", &server).unwrap();
        lock(&db).set("token", "test-token").unwrap();
        start(db, |_| {});
        let started = Instant::now();
        while !link().connected() {
            assert!(started.elapsed() < Duration::from_secs(10), "сокет не подключился");
            std::thread::sleep(Duration::from_millis(20));
        }
        let (server, took) = (server.clone(), Instant::now());
        let request =
            runtime.spawn(async move { link().request(&server, "test-token", "GET", "stock", None, Duration::from_secs(5)) });
        let answer = runtime.block_on(request).unwrap();
        assert_eq!(answer, Sent::Answer(200, json!({"ok": true})));
        assert!(took.elapsed() < Duration::from_secs(2), "ответ ждали {:?}", took.elapsed());
    }
}
