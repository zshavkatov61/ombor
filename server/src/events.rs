//! События для касс и программ склада по WebSocket.
//!
//! Изменение публикуется через pg_notify внутри той же транзакции, что и само изменение:
//! Postgres доставляет NOTIFY только после фиксации (как transaction.on_commit в Django)
//! и всем копиям сервера сразу. Поток-слушатель получает событие и раздаёт его
//! соединениям нужной группы. Redis и channels-redis больше не нужны.
//!
//! Группы как в Django: kassas (все), place.<id>, company.<id>, token.<id>, device.<id>.
//! Что сообщается: stock, catalog, transfers, update (новая версия кассы), denied (сессию завершили).

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use diesel::connection::SimpleConnection;
use diesel::pg::PgConnection;
use diesel::prelude::*;
use diesel::sql_types::Text;
use serde::Deserialize;
use tokio::sync::mpsc;

use crate::models::Location;
use crate::schema::companies_location_warehouses as links;

pub const CHANNEL: &str = "ombor_events";

pub mod group {
    pub const ALL_KASSAS: &str = "kassas";

    pub fn place(location_id: i64) -> String {
        format!("place.{location_id}")
    }

    pub fn company(company_id: i64) -> String {
        format!("company.{company_id}")
    }

    pub fn token(token_id: i64) -> String {
        format!("token.{token_id}")
    }

    pub fn device(device_id: i64) -> String {
        format!("device.{device_id}")
    }
}

pub mod what {
    pub const STOCK: &str = "stock";
    pub const CATALOG: &str = "catalog";
    pub const TRANSFERS: &str = "transfers";
    pub const UPDATE: &str = "update";
    pub const DENIED: &str = "denied";
}

/// Сообщить группе после фиксации текущей транзакции (вне транзакции сразу).
pub fn notify(conn: &mut PgConnection, group: &str, what: &str) -> QueryResult<()> {
    let payload = serde_json::json!({"group": group, "what": what}).to_string();
    diesel::sql_query("SELECT pg_notify($1, $2)").bind::<Text, _>(CHANNEL).bind::<Text, _>(payload).execute(conn)?;
    Ok(())
}

/// Остаток поменялся: программам этого места, а остаток склада ещё и подключённым магазинам.
pub fn notify_stock(conn: &mut PgConnection, location: &Location) -> QueryResult<()> {
    notify(conn, &group::place(location.id), what::STOCK)?;
    if location.is_warehouse() {
        let stores: Vec<i64> = links::table
            .filter(links::to_location_id.eq(location.id))
            .select(links::from_location_id)
            .order(links::from_location_id)
            .load(conn)?;
        for store_id in stores {
            notify(conn, &group::place(store_id), what::STOCK)?;
        }
    }
    Ok(())
}

/// Изменился каталог компании (товар или штрихкод).
pub fn notify_catalog(conn: &mut PgConnection, company_id: i64) -> QueryResult<()> {
    notify(conn, &group::company(company_id), what::CATALOG)
}

/// Сохранили перемещение: сообщаем обоим местам.
pub fn notify_transfer(conn: &mut PgConnection, source_id: i64, target_id: i64) -> QueryResult<()> {
    notify(conn, &group::place(source_id), what::TRANSFERS)?;
    notify(conn, &group::place(target_id), what::TRANSFERS)
}

/// Сессию кассы удалили: её сокет получает denied и закрывается.
pub fn notify_session_ended(conn: &mut PgConnection, token_id: i64) -> QueryResult<()> {
    notify(conn, &group::token(token_id), what::DENIED)
}

/// Компьютер отключили в кабинете.
pub fn notify_device_off(conn: &mut PgConnection, device_id: i64) -> QueryResult<()> {
    notify(conn, &group::device(device_id), what::DENIED)
}

/// Выпустили новую версию кассы.
pub fn notify_release(conn: &mut PgConnection) -> QueryResult<()> {
    notify(conn, group::ALL_KASSAS, what::UPDATE)
}

/// Соединения по группам. Одна копия на процесс.
#[derive(Default)]
pub struct Hub {
    inner: Mutex<Inner>,
    /// LISTEN действует: события из базы доходят до соединений.
    listening: std::sync::atomic::AtomicBool,
}

#[derive(Default)]
struct Inner {
    next: u64,
    groups: HashMap<String, HashSet<u64>>,
    members: HashMap<u64, (Vec<String>, mpsc::UnboundedSender<String>)>,
}

/// Подписка соединения. При удалении соединение выходит из всех групп.
pub struct Membership {
    hub: Arc<Hub>,
    id: u64,
    pub events: mpsc::UnboundedReceiver<String>,
}

impl Drop for Membership {
    fn drop(&mut self) {
        self.hub.leave(self.id);
    }
}

impl Hub {
    pub fn join(self: &Arc<Self>, groups: Vec<String>) -> Membership {
        let (sender, events) = mpsc::unbounded_channel();
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.next += 1;
        let id = inner.next;
        for group in &groups {
            inner.groups.entry(group.clone()).or_default().insert(id);
        }
        inner.members.insert(id, (groups, sender));
        Membership { hub: self.clone(), id, events }
    }

    fn leave(&self, id: u64) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((groups, _)) = inner.members.remove(&id) {
            for group in groups {
                if let Some(set) = inner.groups.get_mut(&group) {
                    set.remove(&id);
                    if set.is_empty() {
                        inner.groups.remove(&group);
                    }
                }
            }
        }
    }

    /// Раздаёт событие соединениям группы.
    pub fn send(&self, group: &str, what: &str) {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(ids) = inner.groups.get(group) {
            for id in ids {
                if let Some((_, sender)) = inner.members.get(id) {
                    let _ = sender.send(what.to_string());
                }
            }
        }
    }

    pub fn is_listening(&self) -> bool {
        self.listening.load(std::sync::atomic::Ordering::Acquire)
    }

    fn set_listening(&self, value: bool) {
        self.listening.store(value, std::sync::atomic::Ordering::Release);
    }

    pub fn connections(&self) -> usize {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).members.len()
    }
}

#[derive(Deserialize)]
struct Payload {
    group: String,
    what: String,
}

/// Первая пауза перед переподключением; дальше вдвое длиннее, но не больше MAX_BACKOFF.
const FIRST_BACKOFF: Duration = Duration::from_millis(500);
const MAX_BACKOFF: Duration = Duration::from_secs(10);

/// Поток, который слушает NOTIFY и раздаёт события. Переподключается сам.
pub fn spawn_listener(database_url: String, hub: Arc<Hub>) {
    thread::Builder::new()
        .name("ombor-events".into())
        .spawn(move || {
            let mut backoff = FIRST_BACKOFF;
            let mut listened = false;
            loop {
                let lost = listen(&database_url, &hub, listened);
                hub.set_listening(false);
                // Связь была и оборвалась (перезапуск базы): пауза снова короткая, иначе после
                // нескольких перезапусков каждый следующий оставлял бы кассы без событий по 10 с.
                if lost.listened {
                    listened = true;
                    backoff = FIRST_BACKOFF;
                }
                tracing::warn!(error = %lost.error, "события: нет связи с базой, переподключение");
                thread::sleep(backoff);
                backoff = (backoff * 2).min(MAX_BACKOFF);
            }
        })
        .expect("поток событий");
}

/// Чем кончилось подключение слушателя: дошло ли до LISTEN и почему оборвалось.
struct Lost {
    listened: bool,
    error: String,
}

/// Слушает до обрыва связи. resync: это переподключение, и NOTIFY за время без LISTEN пропали.
fn listen(database_url: &str, hub: &Hub, resync: bool) -> Lost {
    let lost = |listened: bool, error: String| Lost { listened, error };
    let mut conn = match PgConnection::establish(database_url) {
        Ok(conn) => conn,
        Err(e) => return lost(false, e.to_string()),
    };
    if let Err(e) = conn.batch_execute(&format!("LISTEN {CHANNEL}")) {
        return lost(false, e.to_string());
    }
    hub.set_listening(true);
    tracing::info!("события: слушаю {CHANNEL}");
    if resync {
        // Пропущенное не вернуть: все соединения сверяются с сервером заново. Касса по stock и
        // catalog запускает обмен (там же узнаёт о завершённой сессии: 401), по transfers
        // обновляет перемещения.
        for what in [what::STOCK, what::CATALOG, what::TRANSFERS] {
            hub.send(group::ALL_KASSAS, what);
        }
    }
    let mut checked = Instant::now();
    loop {
        for notification in conn.notifications_iter() {
            let notification = match notification {
                Ok(notification) => notification,
                Err(e) => return lost(true, e.to_string()),
            };
            match serde_json::from_str::<Payload>(&notification.payload) {
                Ok(payload) => hub.send(&payload.group, &payload.what),
                Err(_) => tracing::warn!(payload = %notification.payload, "события: непонятное сообщение"),
            }
        }
        // Мёртвое соединение без трафика не всегда видно: раз в полминуты проверяем запросом.
        if checked.elapsed() > Duration::from_secs(30) {
            if let Err(e) = conn.batch_execute("SELECT 1") {
                return lost(true, e.to_string());
            }
            checked = Instant::now();
        }
        thread::sleep(Duration::from_millis(50));
    }
}
