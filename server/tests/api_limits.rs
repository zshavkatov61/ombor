//! Пределы API, которых у Django не было, а у сервера в 256 МиБ и с пулом в 8 соединений без
//! них один чужой запрос кладёт всё: вход не держит соединение, пока считает пароль; тело
//! открытого адреса маленькое; тело, разбор которого не поместится в память, не разбирается;
//! сокет не копит сообщения без меры.

mod apikit;
mod common;

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use apikit::*;
use common::*;
use diesel::prelude::*;
use futures_util::{SinkExt, StreamExt};
use ombor::api::realtime::MAX_MESSAGE;
use ombor::api::{OPEN_BODY_LIMIT, budget, drf};
use ombor::models::User;
use ombor::schema::users_user;
use reqwest::Method;
use serde_json::{Value, json};
use tokio::sync::Mutex;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use uuid::Uuid;

/// Тесты файла идут по очереди: они меряют пул соединений и бюджет памяти всего сервера.
static ONE_AT_A_TIME: Mutex<()> = Mutex::const_new(());

/// Запрос с любым телом и Content-Type.
async fn raw(kassa: &Kassa, method: &str, path: &str, body: &[u8], content_type: Option<&str>) -> reqwest::Response {
    let mut request = kassa.request(Method::from_bytes(method.as_bytes()).unwrap(), path).body(body.to_vec());
    if let Some(content_type) = content_type {
        request = request.header("Content-Type", content_type);
    }
    request.send().await.unwrap()
}

/// Тело больше предела отвергнуто: 413 или, если сервер закрыл соединение, не дочитав тело
/// (ответ тогда может не дойти), обрыв во время отправки.
async fn refused(kassa: &Kassa, method: &str, path: &str, body: Vec<u8>) -> bool {
    let request = kassa.request(Method::from_bytes(method.as_bytes()).unwrap(), path);
    match request.header("Content-Type", "application/json").body(body).send().await {
        Ok(answer) => answer.status() == 413,
        Err(error) => error.is_request(),
    }
}

/// `[item,item,...]` из n элементов.
fn repeat(item: &str, n: usize) -> String {
    format!("[{}]", vec![item; n].join(","))
}

// --- Вход не занимает пул ------------------------------------------------------------

/// Число итераций PBKDF2, при котором проверка пароля на этой машине идёт около `target`.
fn slow_iterations(target: Duration) -> u32 {
    let probe = 100_000u32;
    let started = Instant::now();
    assert!(!ombor::auth::password::verify("x", &format!("pbkdf2_sha256${probe}$abcdefghijklmnopqrstuv$AAAA")));
    let took = started.elapsed().as_secs_f64().max(1e-4);
    (f64::from(probe) * target.as_secs_f64() / took).clamp(f64::from(probe), 50_000_000.0) as u32
}

/// Поток неверных входов (каждый со своего адреса, чтобы не сработал счётчик попыток)
/// считает пароли, а касса тем временем получает остатки: соединения пула на пароли не
/// уходят. Раньше каждый вход держал соединение всё время PBKDF2, и 16 входов занимали
/// весь пул тестового сервера (в бою — 8 из 8).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn login_flood_does_not_take_the_pool() {
    let _alone = ONE_AT_A_TIME.lock().await;
    let w = make_world();
    let kassa = Kassa::enter(&format!("{}_shop1", w.prefix), w.device.uuid).await;
    let slow =
        format!("pbkdf2_sha256${}$abcdefghijklmnopqrstuv${}=", slow_iterations(Duration::from_millis(400)), "A".repeat(43));
    diesel::update(users_user::table.find(w.shop2_user.id)).set(users_user::password.eq(&slow)).execute(&mut conn()).unwrap();
    let username = format!("{}_shop2", w.prefix);
    // Хотя бы три волны: паролей одновременно считается не больше, чем ядер.
    let cores = std::thread::available_parallelism().map_or(4, |n| n.get());
    let started = Instant::now();
    let logins: Vec<_> = (0..(3 * cores).max(24))
        .map(|i| {
            let body = json!({"username": username, "password": "не тот", "device_uuid": Uuid::new_v4()});
            tokio::spawn(async move {
                let request = Kassa::new().request(Method::POST, "login");
                let answer = request.header("X-Forwarded-For", format!("198.51.{}.{}", i / 250, i % 250 + 1)).json(&body);
                read(answer.send().await.unwrap()).await
            })
        })
        .collect();
    let done = Arc::new(AtomicBool::new(false));
    let sampler = {
        let done = done.clone();
        tokio::spawn(async move {
            // Сначала все входы разом ищут пользователя (короткий запрос), дальше только считают.
            tokio::time::sleep(Duration::from_millis(200)).await;
            let mut busiest = 0;
            while !done.load(Ordering::Relaxed) {
                let state = server().db.pool().state();
                busiest = busiest.max(state.connections - state.idle_connections);
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            busiest
        })
    };
    tokio::time::sleep(Duration::from_millis(150)).await;
    let asked = Instant::now();
    let (status, _) = kassa.get_json("stock").await;
    let (waited, answered_at) = (asked.elapsed(), started.elapsed());
    for login in logins {
        assert_eq!(login.await.unwrap(), (401, json!({"error": "Неверный логин или пароль."})));
    }
    let flood = started.elapsed();
    done.store(true, Ordering::Relaxed);
    let busiest = sampler.await.unwrap();
    assert_eq!(status, 200);
    assert!(answered_at < flood, "остатки пришли уже после входов ({answered_at:?} из {flood:?})");
    assert!(waited < Duration::from_secs(2), "остатки ждали {waited:?}");
    // Пока считаются пароли, занят разве что запрос остатков.
    assert!(busiest <= 2, "входы держат соединений: {busiest}");
}

/// Вход кабинета и админки считает пароль так же, без соединения из пула: иначе тот же поток
/// неверных входов пошёл бы через страницы и оставил кассы без базы.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn page_login_flood_does_not_take_the_pool() {
    let _alone = ONE_AT_A_TIME.lock().await;
    let w = make_world();
    let kassa = Kassa::enter(&format!("{}_shop1", w.prefix), w.device.uuid).await;
    let slow =
        format!("pbkdf2_sha256${}$abcdefghijklmnopqrstuv${}=", slow_iterations(Duration::from_millis(400)), "A".repeat(43));
    diesel::update(users_user::table.find(w.boss.id)).set(users_user::password.eq(&slow)).execute(&mut conn()).unwrap();
    let token = ombor::auth::random_key(32);
    let cores = std::thread::available_parallelism().map_or(4, |n| n.get());
    let started = Instant::now();
    let logins: Vec<_> = (0..(3 * cores).max(24))
        .map(|i| {
            // Через раз кабинет и админка, у каждой свой текст отказа.
            let (path, refusal) = if i % 2 == 0 {
                ("/login/", "введите правильные Имя пользователя и пароль")
            } else {
                ("/admin/login/", "введите корректные Имя пользователя и пароль")
            };
            let (token, username) = (token.clone(), w.boss.username.clone());
            tokio::spawn(async move {
                let client = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).build().unwrap();
                let answer = client
                    .post(url(path))
                    .header("Cookie", format!("csrftoken={token}"))
                    .header("X-Forwarded-For", format!("203.0.{}.{}", i / 250, i % 250 + 1))
                    .form(&[("csrfmiddlewaretoken", token.as_str()), ("username", username.as_str()), ("password", "не тот")])
                    .send()
                    .await
                    .unwrap();
                let status = answer.status().as_u16();
                (status, answer.text().await.unwrap().contains(refusal))
            })
        })
        .collect();
    let done = Arc::new(AtomicBool::new(false));
    let sampler = {
        let done = done.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(200)).await;
            let mut busiest = 0;
            while !done.load(Ordering::Relaxed) {
                let state = server().db.pool().state();
                busiest = busiest.max(state.connections - state.idle_connections);
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            busiest
        })
    };
    tokio::time::sleep(Duration::from_millis(150)).await;
    let asked = Instant::now();
    let (status, _) = kassa.get_json("stock").await;
    let (waited, answered_at) = (asked.elapsed(), started.elapsed());
    for login in logins {
        assert_eq!(login.await.unwrap(), (200, true));
    }
    let flood = started.elapsed();
    done.store(true, Ordering::Relaxed);
    let busiest = sampler.await.unwrap();
    assert_eq!(status, 200);
    assert!(answered_at < flood, "остатки пришли уже после входов ({answered_at:?} из {flood:?})");
    assert!(waited < Duration::from_secs(2), "остатки ждали {waited:?}");
    assert!(busiest <= 2, "входы держат соединений: {busiest}");
}

// --- Тела HTTP ------------------------------------------------------------------------

/// Тело входа ровно в `size` байт: неверный логин и строка-заполнитель.
fn padded_login(size: usize) -> Vec<u8> {
    let (head, tail) = (r#"{"username": "nobody", "password": "x", "pad": ""#, r#""}"#);
    let mut body = head.as_bytes().to_vec();
    body.resize(size - tail.len(), b'a');
    body.extend_from_slice(tail.as_bytes());
    body
}

/// Один анонимный вход с телом `[0,0,...]` в 10 МиБ разбирался в ~400 МБ при пределе
/// контейнера в 256 МиБ. Теперь открытые адреса берут не больше OPEN_BODY_LIMIT.
#[tokio::test]
async fn open_routes_take_only_small_bodies() {
    let _alone = ONE_AT_A_TIME.lock().await;
    let open = Kassa::new();
    let exact = padded_login(OPEN_BODY_LIMIT);
    assert_eq!(
        read(raw(&open, "POST", "login", &exact, Some("application/json")).await).await,
        (401, json!({"error": "Неверный логин или пароль."}))
    );
    let over = padded_login(OPEN_BODY_LIMIT + 1);
    assert!(refused(&open, "POST", "login", over.clone()).await);
    assert!(refused(&open, "GET", "kassa/update?version=0.1.0&target=windows&arch=x86_64", over).await);
    // Тело больше предела не читается вовсе: отказ сразу, сервер жив.
    let started = Instant::now();
    assert!(refused(&open, "POST", "login", repeat("0", 5 << 20).into_bytes()).await);
    assert!(started.elapsed() < Duration::from_secs(5));
    assert_eq!(open.get("kassa/update?version=0.1.0&target=linux&arch=x86_64").await.status(), 204);
}

/// Тело, разбор которого дороже всего бюджета памяти, получает 413 до разбора (и до
/// проверки токена: тело читается раньше). Длинное, но простое тело разбирается как обычно,
/// и место в бюджете после него возвращается.
#[tokio::test]
async fn costly_bodies_are_refused_before_parsing() {
    let _alone = ONE_AT_A_TIME.lock().await;
    let w = make_world();
    let kassa = Kassa::enter(&format!("{}_shop1", w.prefix), w.device.uuid).await;
    let costly = format!(r#"{{"shifts": {}}}"#, repeat("0", 768 * 1024));
    assert!(budget::cost(costly.as_bytes()) > budget::PARSE_BUDGET);
    for client in [&kassa, &Kassa::new()] {
        assert_eq!(raw(client, "POST", "sync", costly.as_bytes(), Some("application/json")).await.status(), 413);
    }
    // Не JSON бюджет не тратит: DRF его не разбирает, ответ как раньше.
    assert_eq!(
        read(raw(&kassa, "POST", "sync", costly.as_bytes(), Some("text/plain")).await).await,
        (415, json!({"detail": "Неподдерживаемый тип данных \"text/plain\" в запросе."}))
    );
    let cheap = json!({"shifts": [], "sales": [], "note": "x".repeat(4 << 20)}).to_string();
    let repeated = async {
        // Бюджета хватает на восемь таких одновременно: двенадцать подряд пройдут, только если место возвращается.
        for _ in 0..12 {
            let answer = read(raw(&kassa, "POST", "sync", cheap.as_bytes(), Some("application/json")).await).await;
            assert_eq!(answer, (200, json!({"shifts": {}, "sales": {}})));
        }
    };
    tokio::time::timeout(Duration::from_secs(60), repeated).await.expect("место в бюджете не вернулось");
    // Больше 10 МиБ не читается, как и раньше.
    assert!(refused(&kassa, "POST", "sync", json!({"note": "x".repeat(10 << 20)}).to_string().into_bytes()).await);
    assert_eq!(kassa.get("stock").await.status(), 200);
}

// --- Пароль менеджера при изменении остатка -------------------------------------------

/// Менеджер магазина 1, проверка пароля которого идёт около `took`.
fn slow_manager(w: &World, took: Duration) -> User {
    let manager = make_manager(w, &w.shop1, "store", "mgr");
    let slow = format!("pbkdf2_sha256${}$abcdefghijklmnopqrstuv${}=", slow_iterations(took), "A".repeat(43));
    diesel::update(users_user::table.find(manager.id)).set(users_user::password.eq(&slow)).execute(&mut conn()).unwrap();
    manager
}

/// Пароль менеджера при оприходовании считается, как при входе, без соединения из пула: поток
/// неверных паролей (каждый со своего адреса, чтобы не сработал счётчик) не мешает кассе.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn manager_passwords_do_not_take_the_pool() {
    let _alone = ONE_AT_A_TIME.lock().await;
    let w = make_world();
    let manager = slow_manager(&w, Duration::from_millis(400));
    let kassa = Arc::new(Kassa::enter(&format!("{}_shop1", w.prefix), w.device.uuid).await);
    let cores = std::thread::available_parallelism().map_or(4, |n| n.get());
    let started = Instant::now();
    let guesses: Vec<_> = (0..(3 * cores).max(24))
        .map(|i| {
            let kassa = kassa.clone();
            let body = with_manager(&adjustment("add", &w.tea, "1", "Нашёлся"), &manager.username, "не тот");
            tokio::spawn(async move {
                let request = kassa.request(Method::POST, "adjustments");
                let answer = request.header("X-Forwarded-For", format!("198.51.{}.{}", i / 250, i % 250 + 1)).json(&body);
                read(answer.send().await.unwrap()).await
            })
        })
        .collect();
    let done = Arc::new(AtomicBool::new(false));
    let sampler = {
        let done = done.clone();
        tokio::spawn(async move {
            // Сначала все запросы разом проверяют сессию и документ (короткие запросы), дальше только считают.
            tokio::time::sleep(Duration::from_millis(200)).await;
            let mut busiest = 0;
            while !done.load(Ordering::Relaxed) {
                let state = server().db.pool().state();
                busiest = busiest.max(state.connections - state.idle_connections);
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            busiest
        })
    };
    tokio::time::sleep(Duration::from_millis(150)).await;
    let asked = Instant::now();
    let (status, _) = kassa.get_json("stock").await;
    let (waited, answered_at) = (asked.elapsed(), started.elapsed());
    for guess in guesses {
        assert_eq!(guess.await.unwrap(), (403, json!({"error": "Неверный логин или пароль менеджера."})));
    }
    let flood = started.elapsed();
    done.store(true, Ordering::Relaxed);
    let busiest = sampler.await.unwrap();
    assert_eq!(status, 200);
    assert!(answered_at < flood, "остатки пришли уже после проверок ({answered_at:?} из {flood:?})");
    assert!(waited < Duration::from_secs(2), "остатки ждали {waited:?}");
    assert!(busiest <= 2, "проверки паролей держат соединений: {busiest}");
    assert_eq!(qty(&w.shop1, &w.tea), d("0"));
}

/// Пока считается пароль менеджера, тело запроса и его место в бюджете памяти уже отпущены:
/// весь бюджет разбора можно занять, хотя запрос ещё не ответил.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn manager_password_is_checked_without_the_body() {
    let _alone = ONE_AT_A_TIME.lock().await;
    let w = make_world();
    let manager = slow_manager(&w, Duration::from_secs(2));
    let kassa = Kassa::enter(&format!("{}_shop1", w.prefix), w.device.uuid).await;
    let mut body = with_manager(&adjustment("add", &w.tea, "1", "Нашёлся"), &manager.username, "не тот");
    // Поле, которого программа не шлёт: его разбор занимает заметную часть бюджета.
    body["pad"] = json!("x".repeat(8 << 20));
    let text = body.to_string();
    assert!(budget::cost(text.as_bytes()) > budget::PARSE_BUDGET / 8);
    let request = kassa.request(Method::POST, "adjustments").header("Content-Type", "application/json").body(text);
    let started = Instant::now();
    let answer = tokio::spawn(async move { read(request.send().await.unwrap()).await });
    // Тело дошло и разобрано, пароль считается.
    tokio::time::sleep(Duration::from_millis(400)).await;
    let whole = tokio::time::timeout(Duration::from_millis(500), budget::parse(budget::PARSE_BUDGET)).await;
    assert!(!answer.is_finished(), "запрос ответил раньше, чем его проверили ({:?})", started.elapsed());
    assert!(whole.is_ok(), "место тела в бюджете занято, пока считается пароль");
    drop(whole);
    assert_eq!(answer.await.unwrap(), (403, json!({"error": "Неверный логин или пароль менеджера."})));
    assert!(started.elapsed() > Duration::from_secs(1), "пароль проверился слишком быстро: {:?}", started.elapsed());
}

/// Тело оприходования в тех же пределах, что у остальных адресов со входом.
#[tokio::test]
async fn adjustment_bodies_have_the_usual_limits() {
    let _alone = ONE_AT_A_TIME.lock().await;
    let w = make_world();
    let kassa = Kassa::enter(&format!("{}_shop1", w.prefix), w.device.uuid).await;
    let costly = format!(r#"{{"uuid": "x", "items": {}}}"#, repeat("0", 768 * 1024));
    assert!(budget::cost(costly.as_bytes()) > budget::PARSE_BUDGET);
    for client in [&kassa, &Kassa::new()] {
        assert_eq!(raw(client, "POST", "adjustments", costly.as_bytes(), Some("application/json")).await.status(), 413);
    }
    assert!(refused(&kassa, "POST", "adjustments", json!({"pad": "x".repeat(10 << 20)}).to_string().into_bytes()).await);
    assert_eq!(kassa.get("adjustments").await.status(), 200);
}

// --- Сокет ----------------------------------------------------------------------------

/// Код закрытия, которым сервер закрыл сокет.
async fn closed_with(socket: &mut Socket) -> Option<CloseCode> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        match tokio::time::timeout_at(deadline, socket.next()).await.ok()?? {
            Ok(Message::Close(frame)) => return frame.map(|frame| frame.code),
            Ok(_) => continue,
            Err(_) => return None,
        }
    }
}

/// Сообщение, разбор которого не поместится в память, закрывает сокет с 1009, как слишком
/// большое у uvicorn; кадр больше MAX_MESSAGE отбрасывается по заголовку, без чтения.
#[tokio::test]
async fn socket_refuses_costly_and_oversized_messages() {
    let _alone = ONE_AT_A_TIME.lock().await;
    let w = make_world();
    let token = Kassa::enter(&format!("{}_shop1", w.prefix), w.device.uuid).await.token.unwrap();
    let mut socket = connect(Some(&token)).await.unwrap();
    let costly = format!(
        r#"{{"type": "request", "id": 1, "method": "POST", "path": "sync", "body": {{"shifts": {}}}}}"#,
        repeat("0", 768 * 1024)
    );
    socket.send(Message::Text(costly.into())).await.unwrap();
    assert_eq!(closed_with(&mut socket).await, Some(CloseCode::Size));

    let mut socket = connect(Some(&token)).await.unwrap();
    // Сервер может оборвать соединение, пока кадр ещё уходит.
    let _ = socket.send(Message::Text("x".repeat(MAX_MESSAGE + 1).into())).await;
    let next = tokio::time::timeout(Duration::from_secs(10), socket.next()).await.expect("сокет не закрылся");
    assert!(!matches!(next, Some(Ok(Message::Text(_)))), "{next:?}");

    // Обычное соединение работает; вход по сокету идёт тем же асинхронным путём, что и по HTTP.
    let mut socket = connect(Some(&token)).await.unwrap();
    assert_eq!(ask(&mut socket, 2, "GET", "stock", None).await["status"], 200);
    let body = json!({"username": format!("{}_shop2", w.prefix), "password": PASSWORD, "device_uuid": Uuid::new_v4()});
    let login = ask(&mut socket, 3, "POST", "login", Some(body)).await;
    assert_eq!((login["status"].clone(), login["body"]["role"].clone()), (json!(200), json!("store")), "{login}");
    let wrong = json!({"username": format!("{}_shop2", w.prefix), "password": "x", "device_uuid": Uuid::new_v4()});
    let refused = ask(&mut socket, 4, "POST", "login", Some(wrong)).await;
    assert_eq!(
        (refused["status"].clone(), refused["body"].clone()),
        (json!(401), json!({"error": "Неверный логин или пароль."}))
    );
    socket.close(None).await.unwrap();
}

/// Пока выполняется долгий запрос, касса шлёт сотню сообщений: сервер читает вперёд не
/// больше MAX_QUEUE и ждёт, но ни одно не теряется и ответы идут по порядку.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn socket_backpressure_keeps_every_message_in_order() {
    let _alone = ONE_AT_A_TIME.lock().await;
    let w = make_world();
    fill(&w);
    let token = Kassa::enter(&format!("{}_shop1", w.prefix), w.device.uuid).await.token.unwrap();
    let mut socket = connect(Some(&token)).await.unwrap();
    let shift = shift_data();
    let sales: Vec<Value> = (0..40).map(|_| sale_data(&shift, &w.tea, "1", "15000")).collect();
    send(
        &mut socket,
        &json!({"type": "request", "id": 0, "method": "POST", "path": "sync", "body": {"shifts": [shift], "sales": sales}}),
    )
    .await;
    for id in 1..=100 {
        let path = if id % 2 == 0 { "stock" } else { "nowhere" };
        send(&mut socket, &json!({"type": "request", "id": id, "method": "GET", "path": path})).await;
    }
    let mut answers = Vec::new();
    while answers.len() < 101 {
        let text = next_text(&mut socket, Duration::from_secs(30)).await.expect("ответы пропали");
        let message: Value = serde_json::from_str(&text).unwrap();
        if message["type"] == "response" {
            answers.push((message["id"].as_u64().unwrap(), message["status"].as_u64().unwrap()));
        }
    }
    let expected: Vec<(u64, u64)> = (0..=100).map(|id| (id, if id % 2 == 1 { 404 } else { 200 })).collect();
    assert_eq!(answers, expected);
    socket.close(None).await.unwrap();
}

// --- Оценка памяти разбора ---------------------------------------------------------------

/// Считает память, которую берёт текущий поток, пока включён счёт: как malloc, с округлением
/// до 16 байт и заголовком. Перевыделение — новый кусок, пока жив старый, как при копировании.
struct Counting;

thread_local! {
    static COUNTING: Cell<bool> = const { Cell::new(false) };
    static NOW: Cell<isize> = const { Cell::new(0) };
    static PEAK: Cell<isize> = const { Cell::new(0) };
}

fn charge(layout: &Layout) -> isize {
    (layout.size().max(1).div_ceil(16) * 16 + 16) as isize
}

fn note(delta: isize) {
    let _ = COUNTING.try_with(|on| {
        if on.get() {
            let now = NOW.with(|n| {
                n.set(n.get() + delta);
                n.get()
            });
            PEAK.with(|peak| peak.set(peak.get().max(now)));
        }
    });
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        note(charge(&layout));
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        note(-charge(&layout));
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// Наибольшая память, взятая потоком за время work (включая её результат).
fn peak_of<T>(work: impl FnOnce() -> T) -> usize {
    NOW.with(|now| now.set(0));
    PEAK.with(|peak| peak.set(0));
    COUNTING.with(|on| on.set(true));
    drop(work());
    COUNTING.with(|on| on.set(false));
    PEAK.with(Cell::get).max(0) as usize
}

/// budget::cost не меньше настоящей памяти разбора (drf::parse, с поиском ошибки как у
/// Python для не-JSON) на худших формах: векторы сразу после удвоения, вложенные таблицы,
/// короткие строки. Для настоящего JSON кассы оценка выше настоящей раза в три, не больше чем вчетверо.
#[test]
fn parse_cost_is_an_upper_bound() {
    let n = (1 << 16) + 1;
    let keys = |value: &str| format!("{{{}}}", (0..n).map(|i| format!("\"{i}\":{value}")).collect::<Vec<_>>().join(","));
    let item =
        r#"{"product":1234,"name":"Чай зелёный 100г","qty":"1.000","price":"15000.00","total":"15000.00","mark_code":null}"#;
    let sale =
        format!(r#"{{"uuid":"a1b2c3d4-e5f6-7890-abcd-ef1234567890","total":"150000.00","items":[{}]}}"#, [item; 10].join(","));
    let sync = format!(r#"{{"shifts":[],"sales":[{}]}}"#, vec![sale; 100].join(","));
    let shapes = [
        repeat("1", n),
        repeat("\"a\"", n),
        repeat("\"\\u0041\"", n),
        repeat("[1]", n),
        repeat("[1,2,3,4,5]", n),
        repeat("[[[[[1]]]]]", n),
        repeat("{\"a\":1}", n),
        repeat("{\"a\":{\"a\":{\"a\":1}}}", n),
        repeat("[]", n),
        repeat("{}", n),
        keys("1"),
        keys("[1]"),
        keys("{\"a\":\"b\"}"),
        format!("\"{}\"", "ж".repeat(1 << 19)),
        // Не JSON: ошибку ищет сканер, повторяющий Python.
        format!("\"{}", "a".repeat(1 << 20)),
        format!("[{}", vec!["1"; n].join(",")),
        format!("{{\"a\": [{}, NaN]}}", vec!["[1]"; n].join(",")),
        sync.clone(),
    ];
    for text in &shapes {
        let peak = peak_of(|| drf::parse(text.as_bytes()));
        let cost = budget::cost(text.as_bytes());
        let start: String = text.chars().take(40).collect();
        assert!(peak <= cost, "{start}…: разбор взял {peak}, оценка {cost}");
    }
    let peak = peak_of(|| drf::parse(sync.as_bytes()));
    assert!(budget::cost(sync.as_bytes()) <= 4 * peak, "оценка {} при настоящих {peak}", budget::cost(sync.as_bytes()));
}
