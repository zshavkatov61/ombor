//! WebSocket кассы /ws/kassa/ (api/realtime.py): основной канал связи, HTTP остаётся запасным.
//!
//! Касса держит одно соединение и шлёт по нему те же запросы, что и по HTTP:
//! {"type": "request", "id": 7, "method": "POST", "path": "sync", "body": {...}}.
//! Ответ приходит с тем же id: {"type": "response", "id": 7, "status": 200, "body": {...}}.
//! Запрос выполняет тот же [`dispatch`], что и HTTP, с заголовками рукопожатия.
//!
//! Сервер сам сообщает об изменениях: {"type": "event", "what": "stock"}; после denied
//! соединение закрывается с кодом 4401. Сообщения пишутся как json.dumps у Channels.
//!
//! Память, как у uvicorn с ws_max_size и ws_max_queue: сообщение не больше [`MAX_MESSAGE`],
//! вперёд читается не больше [`MAX_QUEUE`] сообщений, а разбирается сообщение только с местом
//! в общем бюджете (budget); не хватит всего бюджета — закрытие с 1009.

use std::collections::VecDeque;
use std::net::SocketAddr;
use std::time::Duration;

use axum::extract::ws::{CloseFrame, Message, Utf8Bytes, WebSocket, WebSocketUpgrade};
use axum::extract::{ConnectInfo, FromRequestParts, Request, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde_json::{Map, Value, json};
use tokio::task::JoinHandle;
use tokio::time::{Instant, MissedTickBehavior};

use super::auth::{self, Session};
use super::budget::{self, Ticket};
use super::{Body, Call, Reply, dispatch, drf, resolve};
use crate::app::{AppState, BODY_LIMIT};
use crate::domain::py;
use crate::events::{Membership, group, what};

/// Код закрытия, когда сессию завершили: касса просит войти заново.
pub const DENIED_CODE: u16 = 4401;
/// Сообщение слишком большое (у uvicorn — больше ws_max_size) или его разбор не поместится в память.
pub const TOO_BIG_CODE: u16 = 1009;

/// Запрос по сокету — то же тело, что и по HTTP, плюс конверт: предел тот же. uvicorn
/// пускал 16 МиБ, но тело больше DATA_UPLOAD_MAX_MEMORY_SIZE Django всё равно не принимал.
pub const MAX_MESSAGE: usize = BODY_LIMIT + 64 * 1024;
/// ws_max_queue у uvicorn: пока столько сообщений ждут своей очереди, сокет не читается.
pub const MAX_QUEUE: usize = 32;
/// И пока ждёт столько текста: касса упирается в TCP, а не раздувает память сервера.
const QUEUE_BYTES: usize = 1024 * 1024;

/// Рукопожатие: без действующей сессии соединение не открывается. Channels закрывал его
/// до accept, а uvicorn отвечал на такое рукопожатие 403.
pub async fn socket(State(state): State<AppState>, request: Request) -> Response {
    let (mut parts, _) = request.into_parts();
    let peer = parts.extensions.get::<ConnectInfo<SocketAddr>>().map(|info| info.0);
    let upgrade = match WebSocketUpgrade::from_request_parts(&mut parts, &state).await {
        Ok(upgrade) => upgrade,
        Err(rejection) => return rejection.into_response(),
    };
    // Первый заголовок Authorization, как _header() в realtime.py.
    let authorization = parts.headers.get(header::AUTHORIZATION).map(|value| value.as_bytes().to_vec()).unwrap_or_default();
    let checked = state.db.run(move |conn| auth::check_token(conn, &authorization)).await;
    let session = match checked {
        Ok(Ok(session)) => session,
        Ok(Err(_)) => return StatusCode::FORBIDDEN.into_response(),
        Err(error) => {
            error.log();
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    };
    let membership = state.hub.join(groups(&session));
    let headers = handshake_headers(&parts.headers);
    // Как ws_max_size у uvicorn: большее сообщение закрывает соединение. Кадр проверяется по
    // заголовку, до чтения: иначе он сначала целиком лёг бы в память.
    upgrade
        .max_frame_size(MAX_MESSAGE)
        .max_message_size(MAX_MESSAGE)
        .on_upgrade(move |socket| Connection { state, headers, peer, membership }.serve(socket))
}

/// Группы соединения: все кассы, место, компания, сессия, компьютер.
fn groups(session: &Session) -> Vec<String> {
    vec![
        group::ALL_KASSAS.to_string(),
        group::place(session.device.location_id),
        group::company(session.location.company_id),
        group::token(session.token.id),
        group::device(session.device.id),
    ]
}

/// Заголовки рукопожатия для запросов. Django клал их в environ по одному: из повторов
/// оставался последний. Content-Type и Content-Length не переносятся.
fn handshake_headers(original: &HeaderMap) -> HeaderMap {
    let mut headers = HeaderMap::new();
    for (name, value) in original {
        if name != header::CONTENT_TYPE && name != header::CONTENT_LENGTH {
            headers.insert(name.clone(), value.clone());
        }
    }
    headers
}

/// Чем кончилось сообщение кассы.
enum Outcome {
    /// Не запрос: Channels такие пропускал.
    Skip,
    Answer(Value, Reply),
    /// Разбор не поместится в память: соединение закрывается, как от слишком большого сообщения.
    TooBig,
}

/// Как ws_ping_interval и ws_ping_timeout у uvicorn: сервер сам проверяет, жива ли касса,
/// и не держит мёртвые соединения в группах.
const PING_EVERY: Duration = Duration::from_secs(20);
const PING_TIMEOUT: Duration = Duration::from_secs(20);

struct Connection {
    state: AppState,
    headers: HeaderMap,
    peer: Option<SocketAddr>,
    /// Членство в группах. Пропадает вместе с соединением.
    membership: Membership,
}

impl Connection {
    /// Сообщения одной кассы выполняются по очереди, разных касс — параллельно. Каждое
    /// сообщение — своя задача, даже готовый ответ (неверный запрос, нет такого адреса):
    /// Channels отвечал строго в порядке сообщений. Пока задача работает, сокет читается
    /// дальше (ping получает pong), но в очереди копится только текст и не больше
    /// MAX_QUEUE сообщений или QUEUE_BYTES; разбирается сообщение, когда до него дошла
    /// очередь. События ждут ответа: у Channels они тоже шли после текущего запроса.
    async fn serve(mut self, mut socket: WebSocket) {
        let mut queue: VecDeque<Utf8Bytes> = VecDeque::new();
        let mut queued = 0usize;
        let mut running: Option<JoinHandle<Outcome>> = None;
        let mut heard = Instant::now();
        let mut ping = tokio::time::interval_at(Instant::now() + PING_EVERY, PING_EVERY);
        ping.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            if running.is_none()
                && let Some(text) = queue.pop_front()
            {
                queued -= text.len();
                running = Some(tokio::spawn(answer(self.state.clone(), self.headers.clone(), self.peer, text)));
            }
            let reading = queue.len() < MAX_QUEUE && queued < QUEUE_BYTES;
            if !reading {
                // Пока сокет не читается, молчание кассы не считается: её pong ждёт в TCP.
                heard = Instant::now();
            }
            let idle = running.is_none();
            tokio::select! {
                frame = socket.recv(), if reading => {
                    heard = Instant::now();
                    match frame {
                        Some(Ok(Message::Text(text))) => {
                            queued += text.len();
                            queue.push_back(text);
                        }
                        Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                        // Ping получает pong сам; двоичные сообщения Channels не принимал.
                        Some(Ok(_)) => {}
                    }
                }
                outcome = finished(&mut running) => {
                    running = None;
                    match outcome {
                        Outcome::Skip => {}
                        Outcome::Answer(id, reply) => {
                            if socket.send(response(id, reply)).await.is_err() {
                                break;
                            }
                        }
                        Outcome::TooBig => {
                            close(socket, TOO_BIG_CODE).await;
                            return;
                        }
                    }
                }
                event = self.membership.events.recv(), if idle => {
                    let Some(event) = event else { break };
                    if socket.send(Message::Text(drf::dumps(&json!({"type": "event", "what": event})).into())).await.is_err() {
                        break;
                    }
                    if event == what::DENIED {
                        close(socket, DENIED_CODE).await;
                        return;
                    }
                }
                _ = ping.tick() => {
                    if heard.elapsed() > PING_EVERY + PING_TIMEOUT
                        || socket.send(Message::Ping(Default::default())).await.is_err()
                    {
                        break;
                    }
                }
            }
        }
    }
}

/// Сообщение кассы целиком: место в бюджете памяти, разбор, запрос. Ждёт места своя задача,
/// а не цикл сокета, и ничего другого при этом не держит.
async fn answer(state: AppState, headers: HeaderMap, peer: Option<SocketAddr>, text: Utf8Bytes) -> Outcome {
    let Some(ticket) = budget::parse(budget::cost(text.as_bytes())).await else {
        return Outcome::TooBig;
    };
    let parsed = serde_json::from_str::<Value>(text.as_str());
    drop(text);
    let Ok(Value::Object(mut message)) = parsed else {
        return Outcome::Skip;
    };
    if message.get("type") != Some(&Value::String("request".into())) {
        return Outcome::Skip;
    }
    // id и тело забираются из сообщения, а не копируются: в теле бывают мегабайты чеков.
    let id = message.remove("id").unwrap_or(Value::Null);
    // Ответы до dispatch переводятся здесь, остальные — в dispatch, по тем же заголовкам.
    let locale = crate::i18n::from_api(&headers);
    let mut call = match call_of(message, &headers, peer) {
        Ok(call) => call,
        Err(reply) => return Outcome::Answer(id, reply.localize(locale, false)),
    };
    call.budget = ticket;
    // Своя задача: паника в обработчике не теряет id ответа.
    match tokio::spawn(async move { dispatch(&state, call).await }).await {
        Ok(reply) => Outcome::Answer(id, reply),
        // Как исключение в dispatch() Django.
        Err(_) => {
            Outcome::Answer(id, Reply::error(StatusCode::INTERNAL_SERVER_ERROR, "Ошибка на сервере.").localize(locale, false))
        }
    }
}

/// dispatch() из realtime.py до вызова view: метод, путь, строка запроса, тело.
fn call_of(mut message: Map<String, Value>, headers: &HeaderMap, peer: Option<SocketAddr>) -> Result<Call, Reply> {
    let text = |key: &str| {
        let value = py::get(&message, key);
        if py::truthy(value) { Some(py::str_of(value)) } else { None }
    };
    let method = text("method").unwrap_or_else(|| "GET".into()).to_uppercase();
    let path = text("path").unwrap_or_default();
    if (method != "GET" && method != "POST") || path.starts_with('/') || path.contains("..") {
        return Err(Reply::error(StatusCode::BAD_REQUEST, "Неверный запрос."));
    }
    let (path, query) = path.split_once('?').unwrap_or((path.as_str(), ""));
    let Some(route) = resolve(path) else {
        return Err(Reply::error(StatusCode::NOT_FOUND, "Нет такого адреса."));
    };
    // json.dumps(message.get("body") or {}) для POST; у GET тело пустое, DRF видит {}.
    let body = match message.remove("body") {
        Some(value) if method == "POST" && py::truthy(&value) => value,
        _ => json!({}),
    };
    Ok(Call {
        method,
        route,
        query: query.to_string(),
        headers: headers.clone(),
        peer,
        body: Body::Socket(body),
        budget: Ticket::default(),
    })
}

/// Итог текущего сообщения; без него ждёт вечно (ветка select не срабатывает).
async fn finished(running: &mut Option<JoinHandle<Outcome>>) -> Outcome {
    match running {
        // Задача сама ловит панику обработчика; упасть могла бы только она сама.
        Some(task) => task.await.unwrap_or(Outcome::Skip),
        None => std::future::pending().await,
    }
}

/// {"type": "response", "id": ..., "status": ..., "body": ...}; пустой ответ — body null.
fn response(id: Value, reply: Reply) -> Message {
    let frame = json!({
        "type": "response",
        "id": id,
        "status": reply.status.as_u16(),
        "body": reply.body.unwrap_or(Value::Null),
    });
    Message::Text(drf::dumps(&frame).into())
}

/// Закрытие с кодом (4401, 1009). Ответный Close кассы ждём недолго, потом соединение просто бросаем.
async fn close(mut socket: WebSocket, code: u16) {
    let frame = CloseFrame { code, reason: "".into() };
    if socket.send(Message::Close(Some(frame))).await.is_err() {
        return;
    }
    let _ = tokio::time::timeout(Duration::from_secs(2), async {
        while let Some(Ok(message)) = socket.recv().await {
            if matches!(message, Message::Close(_)) {
                break;
            }
        }
    })
    .await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::{Action, Route};

    fn call(message: Value) -> Result<Call, Reply> {
        let Value::Object(message) = message else { unreachable!() };
        call_of(message, &HeaderMap::new(), None)
    }

    #[test]
    fn requests_are_checked_like_realtime_dispatch() {
        let bad = Reply::error(StatusCode::BAD_REQUEST, "Неверный запрос.");
        let missing = Reply::error(StatusCode::NOT_FOUND, "Нет такого адреса.");
        assert_eq!(call(json!({"method": "PUT", "path": "stock"})).err(), Some(bad.clone()));
        assert_eq!(call(json!({"method": "GET", "path": "/api/v1/stock"})).err(), Some(bad.clone()));
        assert_eq!(call(json!({"method": "GET", "path": "../admin/"})).err(), Some(bad));
        assert_eq!(call(json!({"method": "GET", "path": "nowhere"})).err(), Some(missing.clone()));
        assert_eq!(call(json!({"method": "GET", "path": "stock/"})).err(), Some(missing.clone()));
        assert_eq!(call(json!({"method": "GET", "path": ""})).err(), Some(missing.clone()));
        // Путь не раскодируется: %2F не слэш.
        assert_eq!(call(json!({"path": "transfers%2F1%2Freceive"})).err(), Some(missing));

        let get = call(json!({"method": null, "path": "catalog?cursor=a%7C1", "body": {"x": 1}})).unwrap();
        assert_eq!((get.method.as_str(), &get.route, get.query.as_str()), ("GET", &Route::Catalog, "cursor=a%7C1"));
        assert!(matches!(get.body, Body::Socket(ref body) if *body == json!({})));
        let post = call(json!({"method": "post", "path": "transfers/5/receive"})).unwrap();
        assert_eq!((post.method.as_str(), &post.route), ("POST", &Route::TransferAction("5".into(), Action::Receive)));
        assert!(matches!(post.body, Body::Socket(ref body) if *body == json!({})));
        let list = call(json!({"method": "POST", "path": "sync", "body": [1]})).unwrap();
        assert!(matches!(list.body, Body::Socket(ref body) if *body == json!([1])));
        // Изменение остатка: тот же dispatch, что и по HTTP (там пароль менеджера считается без соединения).
        let adjust = call(json!({"method": "POST", "path": "adjustments", "body": {"uuid": "x"}})).unwrap();
        assert_eq!((adjust.method.as_str(), &adjust.route), ("POST", &Route::Adjustments));
        assert!(matches!(adjust.body, Body::Socket(ref body) if *body == json!({"uuid": "x"})));
    }

    #[test]
    fn frames_are_python_json() {
        let Message::Text(text) = response(json!(7), Reply::ok(json!({"name": "Чай"}))) else { unreachable!() };
        assert_eq!(text.as_str(), r#"{"type": "response", "id": 7, "status": 200, "body": {"name": "\u0427\u0430\u0439"}}"#);
        let Message::Text(text) = response(Value::Null, Reply::empty(StatusCode::NO_CONTENT)) else { unreachable!() };
        assert_eq!(text.as_str(), r#"{"type": "response", "id": null, "status": 204, "body": null}"#);
    }

    #[test]
    fn handshake_headers_keep_the_last_value() {
        let mut original = HeaderMap::new();
        original.append("x-kassa-version", "0.1.0".parse().unwrap());
        original.append("x-kassa-version", "0.2.0".parse().unwrap());
        original.insert(header::CONTENT_TYPE, "text/plain".parse().unwrap());
        let headers = handshake_headers(&original);
        assert_eq!(headers.get_all("x-kassa-version").iter().collect::<Vec<_>>(), vec!["0.2.0"]);
        assert!(headers.get(header::CONTENT_TYPE).is_none());
    }
}
