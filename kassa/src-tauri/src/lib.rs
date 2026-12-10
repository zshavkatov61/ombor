//! Команды, которые вызывает экран кассы.

pub mod api;
pub mod db;
pub mod fiscal;
pub mod num;
pub mod printer;
pub mod sync;
pub mod update;

use db::{Cart, Db, Found, Product, Receipt, RefundLine, Res, Shift};
use fiscal::{FiscalDriver, NoFiscal};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use sync::lock;
use std::path::Path;
use tauri::{AppHandle, Builder, Emitter, Manager, Runtime, State};

const SYNC_EVERY: Duration = Duration::from_secs(30);
/// Обмен узнаёт о новой версии сам; это запасная проверка на случай, если сервер её не сообщил.
const CHECK_EVERY: Duration = Duration::from_secs(30 * 60);

fn held<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// Найденное обновление и ход его установки.
struct Updates {
    found: Mutex<Option<tauri_plugin_updater::Update>>,
    /// Скачано байт и сколько всего, пока идёт установка.
    progress: Mutex<Option<(u64, Option<u64>)>>,
    error: Mutex<String>,
    wake: Mutex<Sender<()>>,
    /// Сообщает экрану, что пора перечитать состояние.
    notify: Box<dyn Fn() + Send + Sync>,
}

struct Kassa {
    db: Arc<Mutex<Db>>,
    online: Arc<AtomicBool>,
    wake: Mutex<Sender<()>>,
    fiscal: Box<dyn FiscalDriver>,
    updates: Arc<Updates>,
}

impl Kassa {
    /// Будит фоновый обмен, чтобы чек ушёл на сервер сразу.
    fn push(&self) {
        let _ = self.wake.lock().unwrap_or_else(|e| e.into_inner()).send(());
    }

    fn printer(&self) -> Res<printer::Settings> {
        Ok(serde_json::from_str(&lock(&self.db).text("printer")?).unwrap_or_default())
    }

    /// Продажа уже сохранена: сбой печати не отменяет чек, а показывается кассиру.
    fn print_receipt(&self, receipt: &Receipt) -> Option<String> {
        let print = || {
            let settings = self.printer()?;
            if !settings.auto || settings.kind == "none" {
                return Ok(());
            }
            let bytes = printer::receipt_bytes(&lock(&self.db), &settings, receipt)?;
            printer::send(&settings, &bytes)
        };
        print().err()
    }

    /// Запрос, для которого нужна связь прямо сейчас.
    fn ask(&self, request: impl FnOnce(&api::Api) -> Result<Value, api::Fail>) -> Res<Value> {
        let api = sync::api(&self.db)?.ok_or("Войдите в кассу")?;
        let answer = request(&api);
        self.online.store(!matches!(answer, Err(api::Fail::Offline(_))), Ordering::Relaxed);
        answer.map_err(api::Fail::text)
    }
}

type App<'a> = State<'a, Kassa>;

#[tauri::command(async)]
fn status(app: App) -> Res<Value> {
    let db = lock(&app.db);
    let (unsent, errors) = db.unsent()?;
    let update = match held(&app.updates.found).as_ref() {
        Some(found) => Some(update::offer(&db, &found.version, found.body.as_deref().unwrap_or(""), chrono::Local::now())?),
        None => None,
    };
    let updating = held(&app.updates.progress).map(|(done, total)| json!({"done": done, "total": total}));
    Ok(json!({
        "logged_in": !db.text("token")?.is_empty(), "denied": db.text("denied")?,
        "server": db.text("server")?,
        "store": db.text("store")?, "cashier": db.text("cashier")?, "device": db.text("device")?,
        "shift": db.current_shift()?, "unsent": unsent, "errors": errors, "last_sync": db.text("last_sync")?,
        "online": app.online.load(Ordering::Relaxed), "version": env!("CARGO_PKG_VERSION"),
        "update": update, "updating": updating, "update_error": held(&app.updates.error).clone(),
    }))
}

#[tauri::command(async)]
fn login(app: App, server: String, username: String, password: String, device: String) -> Res<()> {
    sync::login(&app.db, &server, &username, &password, &device)?;
    let result = sync::run(&app.db, false);
    app.online.store(result.is_ok(), Ordering::Relaxed);
    // Адрес сервера теперь известен: сразу проверяем обновления.
    let _ = held(&app.updates.wake).send(());
    Ok(())
}

#[tauri::command(async)]
fn update_later(app: App) -> Res<()> {
    let version = held(&app.updates.found).as_ref().map(|u| u.version.clone()).ok_or("Обновлений нет")?;
    update::postpone(&lock(&app.db), &version)
}

/// Скачивает и ставит обновление. На Windows установщик закрывает кассу и запускает новую версию;
/// база с чеками и открытой сменой лежит отдельно от программы и не меняется.
#[tauri::command(async)]
fn update_install(app: App) -> Res<()> {
    let update = held(&app.updates.found).clone().ok_or("Обновлений нет")?;
    {
        let mut progress = held(&app.updates.progress);
        if progress.is_some() {
            return Ok(());
        }
        *progress = Some((0, None));
    }
    held(&app.updates.error).clear();
    (app.updates.notify)();
    let updates = app.updates.clone();
    std::thread::spawn(move || {
        let mut percent = 0;
        let result = tauri::async_runtime::block_on(update.download_and_install(
            |chunk, total| {
                let mut progress = held(&updates.progress);
                let (done, _) = progress.unwrap_or((0, None));
                let done = done + chunk as u64;
                *progress = Some((done, total));
                drop(progress);
                let now = total.map_or(0, |t| done * 100 / t.max(1));
                if now != percent {
                    percent = now;
                    (updates.notify)();
                }
            },
            || {},
        ));
        if let Err(e) = result {
            *held(&updates.progress) = None;
            *held(&updates.error) = format!("Не удалось обновить кассу: {e}");
            (updates.notify)();
        }
    });
    Ok(())
}

#[tauri::command(async)]
fn logout(app: App) -> Res<()> {
    sync::logout(&app.db)
}

#[tauri::command(async)]
fn sync_now(app: App) -> Res<()> {
    let result = sync::run(&app.db, true);
    app.online.store(result.is_ok(), Ordering::Relaxed);
    result.map_err(api::Fail::text)
}

#[tauri::command(async)]
fn search(app: App, text: String) -> Res<Vec<Product>> {
    lock(&app.db).search(&text)
}

#[tauri::command(async)]
fn scan(app: App, code: String) -> Res<Option<Found>> {
    lock(&app.db).scan(&code)
}

#[tauri::command(async)]
fn open_shift(app: App, cash: String) -> Res<Shift> {
    let shift = lock(&app.db).open_shift(num::parse(&cash, num::MONEY)?)?;
    app.push();
    Ok(shift)
}

#[tauri::command(async)]
fn close_shift(app: App, cash: String) -> Res<Value> {
    let shift = lock(&app.db).close_shift(num::parse(&cash, num::MONEY)?)?;
    app.push();
    let settings = app.printer()?;
    let problem = if settings.kind == "none" {
        None
    } else {
        let bytes = printer::shift_bytes(&lock(&app.db), &settings, &shift)?;
        printer::send(&settings, &bytes).err()
    };
    Ok(json!({"shift": shift, "print_error": problem}))
}

#[tauri::command(async)]
fn sell(app: App, cart: Cart) -> Res<Value> {
    let receipt = lock(&app.db).sell(&cart, app.fiscal.as_ref())?;
    app.push();
    Ok(json!({"print_error": app.print_receipt(&receipt), "receipt": receipt}))
}

#[tauri::command(async)]
fn refund(app: App, origin: String, lines: Vec<RefundLine>, to_card: bool) -> Res<Value> {
    let receipt = lock(&app.db).refund(&origin, &lines, to_card, app.fiscal.as_ref())?;
    app.push();
    Ok(json!({"print_error": app.print_receipt(&receipt), "receipt": receipt}))
}

#[tauri::command(async)]
fn history(app: App, number: Option<i64>) -> Res<Vec<Receipt>> {
    lock(&app.db).history(number)
}

#[tauri::command(async)]
fn reprint(app: App, uuid: String) -> Res<()> {
    let settings = app.printer()?;
    let bytes = {
        let db = lock(&app.db);
        let receipt = db.receipt(&uuid)?;
        // Копия чека не должна открывать денежный ящик.
        let settings = printer::Settings { drawer: false, ..settings.clone() };
        printer::receipt_bytes(&db, &settings, &receipt)?
    };
    printer::send(&settings, &bytes)
}

#[tauri::command(async)]
fn warehouses(app: App) -> Res<Value> {
    lock(&app.db).warehouses()
}

#[tauri::command(async)]
fn warehouse_goods(app: App, warehouse: i64, text: String) -> Res<Value> {
    lock(&app.db).warehouse_goods(warehouse, &text)
}

#[tauri::command(async)]
fn order(app: App, uuid: String, warehouse: i64, items: HashMap<String, i64>, comment: String) -> Res<Value> {
    let items: Vec<Value> = items
        .iter()
        .map(|(id, qty)| json!({"product": id, "qty": num::plain(*qty, num::QTY)}))
        .collect();
    app.ask(|api| {
        api.post("transfers", &json!({"uuid": uuid, "warehouse": warehouse, "items": items, "comment": comment}))
    })
}

#[tauri::command(async)]
fn transfers(app: App) -> Res<Value> {
    app.ask(|api| api.get("transfers"))
}

#[tauri::command(async)]
fn receive(app: App, id: i64, quantities: HashMap<String, i64>) -> Res<Value> {
    let answer = app.ask(|api| {
        api.post(&format!("transfers/{id}/receive"), &json!({"quantities": db::quantities(&quantities)}))
    });
    app.push();
    answer
}

#[tauri::command(async)]
fn cancel_transfer(app: App, id: i64) -> Res<Value> {
    app.ask(|api| api.post(&format!("transfers/{id}/cancel"), &json!({})))
}

#[tauri::command(async)]
fn printer_settings(app: App) -> Res<Value> {
    Ok(json!({"settings": app.printer()?, "available": printer::available()}))
}

#[tauri::command(async)]
fn save_printer(app: App, settings: printer::Settings) -> Res<()> {
    lock(&app.db).set("printer", &serde_json::to_string(&settings).map_err(|e| e.to_string())?)
}

#[tauri::command(async)]
fn test_print(settings: printer::Settings) -> Res<()> {
    printer::send(&settings, &printer::test_bytes(&settings))
}

/// Спрашивает сервер о новой версии. Без связи оставляет то, что уже знает.
fn check_update<R: Runtime>(handle: &AppHandle<R>, db: &Mutex<Db>, updates: &Updates) {
    use tauri_plugin_updater::UpdaterExt;
    let server = lock(db).text("server").unwrap_or_default();
    if server.is_empty() {
        return;
    }
    let Ok(url) = update::endpoint(&server).parse() else { return };
    let found = handle
        .updater_builder()
        .endpoints(vec![url])
        .and_then(|builder| builder.timeout(Duration::from_secs(30)).build())
        .and_then(|updater| tauri::async_runtime::block_on(updater.check()));
    if let Ok(found) = found {
        let mut known = held(&updates.found);
        let changed = known.as_ref().map(|u| &u.version) != found.as_ref().map(|u| &u.version);
        *known = found;
        drop(known);
        if changed {
            (updates.notify)();
        }
    }
}

/// Открывает базу и запускает фоновый обмен. updates: проверять обновления
/// (выключено в браузерной версии для разработки, где нет плагина обновлений).
pub fn start<R: Runtime>(handle: &AppHandle<R>, dir: &Path, updates: bool) -> Result<(), Box<dyn std::error::Error>> {
    std::fs::create_dir_all(dir)?;
    let db = Arc::new(Mutex::new(Db::open(&dir.join("kassa.db"))?));
    let online = Arc::new(AtomicBool::new(false));
    let (wake, sleeping) = channel();
    let (update_wake, update_sleeping) = channel();
    let notifier = handle.clone();
    let checks = Arc::new(Updates {
        found: Mutex::new(None),
        progress: Mutex::new(None),
        error: Mutex::new(String::new()),
        wake: Mutex::new(update_wake),
        notify: Box::new(move || {
            let _ = notifier.emit("update", ());
        }),
    });
    handle.manage(Kassa {
        db: db.clone(),
        online: online.clone(),
        wake: Mutex::new(wake),
        fiscal: Box::new(NoFiscal),
        updates: checks.clone(),
    });
    if updates {
        let (handle, db, checks) = (handle.clone(), db.clone(), checks.clone());
        std::thread::spawn(move || {
            loop {
                check_update(&handle, &db, &checks);
                if let Err(std::sync::mpsc::RecvTimeoutError::Disconnected) = update_sleeping.recv_timeout(CHECK_EVERY) {
                    return;
                }
                while update_sleeping.try_recv().is_ok() {}
            }
        });
    }
    let handle = handle.clone();
    std::thread::spawn(move || {
        let mut latest = String::new();
        loop {
            let result = sync::run(&db, false);
            online.store(result.is_ok(), Ordering::Relaxed);
            let _ = handle.emit("synced", ());
            // Сервер сообщил новую версию: проверяем обновление, не дожидаясь CHECK_EVERY.
            let announced = lock(&db).text("latest_version").unwrap_or_default();
            if announced != latest {
                latest = announced;
                let _ = held(&checks.wake).send(());
            }
            if let Err(std::sync::mpsc::RecvTimeoutError::Disconnected) = sleeping.recv_timeout(SYNC_EVERY) {
                return;
            }
            while sleeping.try_recv().is_ok() {}
        }
    });
    Ok(())
}

pub fn commands<R: Runtime>(builder: Builder<R>) -> Builder<R> {
    builder.invoke_handler(tauri::generate_handler![
        status, login, logout, sync_now, search, scan, open_shift, close_shift, sell, refund, history, reprint,
        warehouses, warehouse_goods, order, transfers, receive, cancel_transfer, printer_settings, save_printer,
        test_print, update_later, update_install
    ])
}

pub fn run() {
    let builder = Builder::default().plugin(tauri_plugin_updater::Builder::new().build()).plugin(tauri_plugin_single_instance::init(|app, _, _| {
        // Вторая копия кассы не запускается, вместо неё показывается открытая.
        if let Some(window) = app.get_webview_window("main") {
            let _ = window.unminimize();
            let _ = window.set_focus();
        }
    }));
    commands(builder)
        .setup(|app| start(app.handle(), &app.path().app_local_data_dir()?, true))
        .run(tauri::generate_context!())
        .expect("не удалось запустить кассу");
}
