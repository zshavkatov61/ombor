//! Связь окна с кассой из kassa/core: где лежит база, запуск кассы, события в окно,
//! вызовы кассы в фоне и состояние кассы (status) в удобном для экрана виде.

use gpui_kit::*;
use kassa::app::{Event, Kassa};
use kassa::t;
use serde::Deserialize;
use serde_json::Value;
use std::path::PathBuf;
use std::sync::Arc;

/// Папка программы. Тот же порядок, что у окна на Tauri (app_local_data_dir), но своё имя:
/// обе версии могут работать на одном компьютере, и у каждой своя база.
/// KASSA_DATA_DIR задаёт другую папку (проверки, вторая касса на одном компьютере).
pub fn data_dir() -> PathBuf {
    const NAME: &str = "Ombor Kassa GPUI";
    if let Some(dir) = std::env::var_os("KASSA_DATA_DIR").filter(|d| !d.is_empty()) {
        return dir.into();
    }
    let home = || std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    #[cfg(windows)]
    let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(|| home().join("AppData").join("Local"));
    #[cfg(target_os = "macos")]
    let base = home().join("Library").join("Application Support");
    #[cfg(not(any(windows, target_os = "macos")))]
    let base = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).unwrap_or_else(|| home().join(".local").join("share"));
    base.join(NAME)
}

/// Запущенная касса, общая для всех экранов окна.
pub struct Core(pub Arc<Kassa>);

impl Global for Core {}

/// Запускает кассу. События (обмен прошёл, связь, поставки, обновление) приходят в канал
/// из потоков кассы; окно читает его в своём цикле и перечитывает состояние. updater: проверка и
/// установка обновлений (updater::SelfUpdate), None — без обновлений.
pub fn start(
    updater: Option<Box<dyn kassa::app::Updater>>,
) -> Result<(Arc<Kassa>, futures::channel::mpsc::UnboundedReceiver<Event>), String> {
    let (tell, told) = futures::channel::mpsc::unbounded();
    let screen = move |event: Event| {
        let _ = tell.unbounded_send(event);
    };
    let kassa = Kassa::start(&data_dir(), screen, updater).map_err(|e| e.to_string())?;
    Ok((Arc::new(kassa), told))
}

pub fn kassa(cx: &App) -> Arc<Kassa> {
    cx.global::<Core>().0.clone()
}

/// Вызывает кассу в отдельном потоке (запросы к серверу ждут до 40 с, окно не должно
/// замирать) и продолжает в view на потоке окна. Если окно уже закрыто, ответ пропадает.
pub fn run<V: 'static, T: Send + 'static>(
    window: &mut Window,
    cx: &mut Context<V>,
    work: impl FnOnce(&Kassa) -> T + Send + 'static,
    then: impl FnOnce(&mut V, T, &mut Window, &mut Context<V>) + 'static,
) {
    let kassa = kassa(cx);
    let job = kassa::runtime().spawn_blocking(move || work(&kassa));
    cx.spawn_in(window, async move |this, cx| {
        let Ok(result) = job.await else { return };
        this.update_in(cx, |view, window, cx| then(view, result, window, cx)).ok();
    })
    .detach();
}

type Job = Box<dyn FnOnce(&Kassa) + Send>;

/// Вызовы кассы строго по очереди в своём потоке. Нужна там, где порядок важен: сохранения хода
/// проверки поставки не должны обогнать друг друга, а чтение и приёмка должны прийти после них
/// (в app.js это цепочка promise `saving`). run() из обычного bridge::run порядка не обещает.
#[derive(Clone)]
pub struct Queue(std::sync::mpsc::Sender<Job>);

impl Queue {
    pub fn new(name: &str, cx: &App) -> Queue {
        let (tell, jobs) = std::sync::mpsc::channel::<Job>();
        let kassa = kassa(cx);
        std::thread::Builder::new()
            .name(name.into())
            .spawn(move || {
                for job in jobs {
                    job(&kassa);
                }
            })
            .expect("поток кассы");
        Queue(tell)
    }

    /// Как bridge::run, но в очереди: задачи выполняются по одной в порядке вызова.
    pub fn run<V: 'static, T: Send + 'static>(
        &self,
        window: &mut Window,
        cx: &mut Context<V>,
        work: impl FnOnce(&Kassa) -> T + Send + 'static,
        then: impl FnOnce(&mut V, T, &mut Window, &mut Context<V>) + 'static,
    ) {
        let (answer, answered) = futures::channel::oneshot::channel();
        let job: Job = Box::new(move |kassa| {
            let _ = answer.send(work(kassa));
        });
        if self.0.send(job).is_err() {
            return;
        }
        cx.spawn_in(window, async move |this, cx| {
            let Ok(result) = answered.await else { return };
            this.update_in(cx, |view, window, cx| then(view, result, window, cx)).ok();
        })
        .detach();
    }
}

/// Строка из ответа сервера: null и отсутствие поля считаются пустой строкой.
pub fn text<'de, D: serde::Deserializer<'de>>(value: D) -> Result<String, D::Error> {
    Ok(Option::<String>::deserialize(value)?.unwrap_or_default())
}

/// Ответ кассы (JSON) в тип экрана.
pub fn typed<T: serde::de::DeserializeOwned>(value: Value) -> Result<T, String> {
    serde_json::from_value(value).map_err(|e| t!("Касса ответила непонятно: {error}", error = e))
}

/// Открытая смена, как её отдаёт касса (kassa::db::Shift).
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct Shift {
    pub uuid: String,
    pub number: i64,
    pub opened_at: String,
    pub opening_cash: i64,
    pub closing_cash: Option<i64>,
    pub sales: i64,
    pub returns: i64,
    pub cash_sales: i64,
    pub card_sales: i64,
    pub cash_returns: i64,
    pub card_returns: i64,
    pub expected_cash: i64,
}

/// Состояние кассы (Kassa::status). Хранится глобально: его читают все экраны.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct Status {
    pub logged_in: bool,
    pub denied: String,
    pub server: String,
    pub store: String,
    pub cashier: String,
    pub device: String,
    /// Номер компьютера: на входе и в профиле, по нему компьютер ищут в админке.
    pub device_uuid: String,
    pub manager: bool,
    pub shift: Option<Shift>,
    pub last_cash: i64,
    pub unsent: i64,
    pub errors: i64,
    pub last_sync: String,
    pub online: bool,
    pub version: String,
    pub channel: String,
    pub role: String,
    pub queued_docs: i64,
    pub refused_docs: i64,
    /// Найденная новая версия (kassa::update::Offer), ход её установки и ошибка установки.
    pub update: Option<Offer>,
    pub updating: Option<Progress>,
    pub update_error: String,
}

impl Global for Status {}

/// Новая версия: что предлагать (ask), отложено до remind_at (later) или обязательно (must).
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct Offer {
    #[serde(deserialize_with = "text")]
    pub version: String,
    #[serde(deserialize_with = "text")]
    pub notes: String,
    #[serde(deserialize_with = "text")]
    pub stage: String,
    pub remind_at: Option<String>,
}

/// Скачано байт и сколько всего (если сервер сказал).
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct Progress {
    pub done: u64,
    pub total: Option<u64>,
}

impl Progress {
    /// Процент скачанного или None, если размер неизвестен.
    pub fn percent(self) -> Option<u64> {
        self.total.filter(|t| *t > 0).map(|t| (self.done * 100 / t).min(100))
    }
}

impl Status {
    pub fn read(value: Value) -> Result<Status, String> {
        serde_json::from_value(value).map_err(|e| t!("Касса ответила непонятно: {error}", error = e))
    }

    pub fn warehouse(&self) -> bool {
        self.role == "warehouse"
    }

    pub fn get(cx: &App) -> &Status {
        cx.global::<Status>()
    }
}

/// Как выглядит кнопка связи вверху.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Net {
    Good,
    Off,
    Bad,
}

/// Надпись и цвет кнопки связи, как в refresh() app.js.
pub fn net(status: &Status) -> (Net, String) {
    let warehouse = status.warehouse();
    let (errors, unsent) = if warehouse { (status.refused_docs, status.queued_docs) } else { (status.errors, status.unsent) };
    if errors > 0 {
        let text = if warehouse {
            t!("Сервер не принял приходов: {count}", count = errors)
        } else {
            t!("Сервер не принял чеков: {count}", count = errors)
        };
        return (Net::Bad, text);
    }
    if status.online {
        let text = match (unsent > 0, warehouse) {
            (false, _) => t!("На связи"),
            (true, true) => t!("Отправляю приходов: {count}", count = unsent),
            (true, false) => t!("Отправляю чеков: {count}", count = unsent),
        };
        return (Net::Good, text);
    }
    let text = if unsent > 0 {
        t!("Нет связи, ждут отправки: {count}", count = unsent)
    } else if warehouse {
        t!("Нет связи, приход можно вести")
    } else {
        t!("Нет связи, касса работает")
    };
    (Net::Off, text)
}

/// Связь есть, сервер ничего не отклонил, а чеки (у склада — приходы) уходят на сервер: точка
/// связи пульсирует (.link-state.busy в app.js).
pub fn sending(status: &Status) -> bool {
    let (errors, unsent) =
        if status.warehouse() { (status.refused_docs, status.queued_docs) } else { (status.errors, status.unsent) };
    errors == 0 && status.online && unsent > 0
}

/// Подсказка к кнопке связи.
pub fn net_hint(status: &Status) -> String {
    if status.channel == "ws" {
        t!("Связь по WebSocket: сервер сам сообщает о переменах. Нажмите, чтобы обменяться сейчас")
    } else {
        t!("Связь по HTTP, запасной канал. Нажмите, чтобы обменяться сейчас")
    }
}

#[cfg(test)]
mod tests {
    // Не `use super::*`: вместе с gpui_kit::* пришёл бы его макрос `test` вместо обычного #[test].
    use super::{Net, Progress, Status, data_dir, net, sending};
    use serde_json::json;

    #[test]
    fn the_dot_pulses_only_while_receipts_are_going_out() {
        let status = |online, unsent, errors| Status { online, unsent, errors, ..Status::default() };
        assert!(sending(&status(true, 2, 0)));
        assert!(!sending(&status(true, 0, 0)));
        // Без связи точка жёлтая и спокойная, с ошибкой — красная.
        assert!(!sending(&status(false, 2, 0)));
        assert!(!sending(&status(true, 2, 1)));
        // У склада — приходы в очереди.
        let warehouse = Status { online: true, role: "warehouse".into(), queued_docs: 1, ..Status::default() };
        assert!(sending(&warehouse));
    }

    #[test]
    fn status_from_the_kassa() {
        let status = Status::read(json!({
            "logged_in": true, "denied": "", "server": "http://127.0.0.1:8097", "store": "Магазин 1",
            "cashier": "Анна", "device": "Касса 1", "manager": false,
            "shift": {"uuid": "u", "number": 3, "opened_at": "2026-12-16T10:00:00+05:00", "opening_cash": 100,
                      "closed_at": null, "closing_cash": null, "sales": 2, "returns": 0, "cash_sales": 500,
                      "card_sales": 0, "cash_returns": 0, "card_returns": 0, "expected_cash": 600},
            "last_cash": 0, "unsent": 1, "errors": 0, "last_sync": "", "online": true, "version": "0.4.0",
            "channel": "ws", "role": "store", "queued_docs": 0, "refused_docs": 0,
            "update": null, "updating": null, "update_error": ""
        }))
        .unwrap();
        assert_eq!(status.shift.as_ref().map(|s| (s.number, s.expected_cash)), Some((3, 600)));
        assert_eq!(net(&status), (Net::Good, "Отправляю чеков: 1".into()));
        let off = Status { online: false, unsent: 0, ..status.clone() };
        assert_eq!(net(&off), (Net::Off, "Нет связи, касса работает".into()));
        let bad = Status { errors: 2, ..status.clone() };
        assert_eq!(net(&bad), (Net::Bad, "Сервер не принял чеков: 2".into()));
        let store = Status { role: "warehouse".into(), online: false, ..Status::default() };
        assert_eq!(net(&store), (Net::Off, "Нет связи, приход можно вести".into()));
        assert_eq!(Status::read(json!({"logged_in": false, "shift": null})).unwrap().shift, None);
        // Надпись связи — на языке кассы (каталоги kassa/i18n).
        let english = kassa::i18n::with_locale(kassa::i18n::Locale::En, || net(&bad));
        assert_eq!(english, (Net::Bad, "Receipts rejected by the server: 2".into()));
    }

    #[test]
    fn update_state_from_the_kassa() {
        let status = Status::read(json!({
            "logged_in": true, "update": {"version": "0.0.5", "notes": "Быстрее", "stage": "later",
            "remind_at": "2026-12-16T12:00:00+05:00"}, "updating": {"done": 512, "total": 2048}, "update_error": ""
        }))
        .unwrap();
        let offer = status.update.unwrap();
        assert_eq!((offer.version.as_str(), offer.stage.as_str()), ("0.0.5", "later"));
        assert_eq!(status.updating.and_then(Progress::percent), Some(25));
        assert_eq!(Progress { done: 10, total: None }.percent(), None);
        assert_eq!(Status::read(json!({"update": null, "updating": null})).unwrap().update, None);
    }

    #[test]
    fn the_gpui_kassa_keeps_its_own_folder() {
        let dir = data_dir();
        if std::env::var_os("KASSA_DATA_DIR").is_none() {
            assert!(dir.ends_with("Ombor Kassa GPUI"), "{}", dir.display());
            assert!(!dir.to_string_lossy().contains("uz.ombor.kassa"));
        }
    }
}
