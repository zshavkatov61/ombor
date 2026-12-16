//! Команды, которые вызывает экран кассы.

pub mod api;
pub mod db;
pub mod fiscal;
pub mod goods;
pub mod link;
pub mod num;
pub mod printer;
pub mod profile;
pub mod receive;
pub mod supply;
pub mod sync;
pub mod update;

use db::{Cart, Db, Found, Product, Receipt, RefundLine, Res, Shift};
use fiscal::{FiscalDriver, NoFiscal};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use sync::lock;
use tauri::{AppHandle, Builder, Emitter, Manager, Runtime, State};

const SYNC_EVERY: Duration = Duration::from_secs(30);
/// Пока открыт сокет, о переменах сообщает сервер; опрос остаётся страховкой.
const SYNC_EVERY_LINKED: Duration = Duration::from_secs(5 * 60);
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

    /// Запрос, для которого нужна связь прямо сейчас. Ошибка остаётся разобранной:
    /// вызывающий может объяснить отсутствие связи по-своему.
    fn call(&self, request: impl FnOnce(&api::Api) -> Result<Value, api::Fail>) -> Result<Value, api::Fail> {
        let api = sync::api(&self.db).map_err(api::Fail::Refused)?.ok_or_else(|| api::Fail::Refused("Войдите в кассу".into()))?;
        let answer = request(&api);
        self.online.store(!matches!(answer, Err(api::Fail::Offline(_))), Ordering::Relaxed);
        answer
    }

    fn ask(&self, request: impl FnOnce(&api::Api) -> Result<Value, api::Fail>) -> Res<Value> {
        self.call(request).map_err(api::Fail::text)
    }
}

type App<'a> = State<'a, Kassa>;

#[tauri::command(async)]
fn status(app: App) -> Res<Value> {
    let db = lock(&app.db);
    let (unsent, errors) = db.unsent()?;
    let (queued_docs, refused_docs) = db.docs_waiting()?;
    let update = match held(&app.updates.found).as_ref() {
        Some(found) => Some(update::offer(&db, &found.version, found.body.as_deref().unwrap_or(""), chrono::Local::now())?),
        None => None,
    };
    let updating = held(&app.updates.progress).map(|(done, total)| json!({"done": done, "total": total}));
    Ok(json!({
        "logged_in": !db.text("token")?.is_empty(), "denied": db.text("denied")?,
        "server": db.text("server")?,
        "store": db.text("store")?, "cashier": db.text("cashier")?, "device": db.text("device")?,
        // Только для показа: менеджер ли вошедший, сервер проверяет на каждый запрос сам.
        "manager": sync::is_manager(&db)?,
        "shift": db.current_shift()?, "last_cash": db.last_closing_cash()?, "unsent": unsent, "errors": errors, "last_sync": db.text("last_sync")?,
        "online": app.online.load(Ordering::Relaxed), "version": env!("CARGO_PKG_VERSION"),
        "channel": if link::link().connected() { "ws" } else { "http" },
        // Что показывать: кассу магазина или экраны склада. Старые входы без роли были кассами.
        "role": match db.text("role")?.as_str() { "warehouse" => "warehouse", _ => "store" },
        "queued_docs": queued_docs, "refused_docs": refused_docs,
        "update": update, "updating": updating, "update_error": held(&app.updates.error).clone(),
    }))
}

#[tauri::command(async)]
fn login(app: App, server: String, username: String, password: String, device: String) -> Res<()> {
    sync::login(&app.db, &server, &username, &password, &device)?;
    let result = sync::run(&app.db, false);
    app.online.store(result.is_ok(), Ordering::Relaxed);
    // Адрес сервера теперь известен: сразу проверяем обновления и открываем сокет.
    let _ = held(&app.updates.wake).send(());
    link::link().restart();
    Ok(())
}

/// Что пропадёт, если сменить сервер (показывается до подтверждения).
#[tauri::command(async)]
fn server_pending(app: App) -> Res<sync::Pending> {
    sync::pending(&lock(&app.db))
}

/// Смена сервера: касса выходит и забывает данные прежнего сервера, дальше вход на новом.
#[tauri::command(async)]
fn change_server(app: App, server: String, force: bool) -> Res<String> {
    let server = sync::change_server(&app.db, &server, force, api::probe)?;
    app.online.store(false, Ordering::Relaxed);
    // Обновление, найденное на прежнем сервере, к новому отношения не имеет.
    *held(&app.updates.found) = None;
    let _ = held(&app.updates.wake).send(());
    link::link().restart();
    Ok(server)
}

// --- Склад: приход со сканера ---

#[tauri::command(async)]
fn doc(app: App) -> Res<receive::Draft> {
    lock(&app.db).draft()
}

#[tauri::command(async)]
fn doc_add(app: App, product: i64, qty: String) -> Res<receive::Draft> {
    let amount = num::parse(&qty, num::QTY)?;
    lock(&app.db).draft_add(product, amount)
}

#[tauri::command(async)]
fn doc_set(app: App, product: i64, qty: String) -> Res<receive::Draft> {
    let amount = if qty.trim().is_empty() { 0 } else { num::parse(&qty, num::QTY)? };
    lock(&app.db).draft_set(product, amount)
}

#[tauri::command(async)]
fn doc_meta(app: App, supplier: String, comment: String) -> Res<()> {
    lock(&app.db).draft_meta(&supplier, &comment)
}

#[tauri::command(async)]
fn doc_post(app: App) -> Res<()> {
    lock(&app.db).draft_post()?;
    app.push();
    Ok(())
}

#[tauri::command(async)]
fn doc_clear(app: App) -> Res<()> {
    lock(&app.db).draft_clear()
}

#[tauri::command(async)]
fn docs(app: App) -> Res<Vec<receive::Doc>> {
    lock(&app.db).docs()
}

#[tauri::command(async)]
fn doc_reopen(app: App, uuid: String) -> Res<()> {
    lock(&app.db).doc_reopen(&uuid)
}

/// Поставщики для подсказки. Без связи список пуст, имя можно ввести вручную.
#[tauri::command(async)]
fn suppliers(app: App) -> Res<Value> {
    app.ask(|api| api.get("suppliers"))
}

/// Новый товар по штрихкоду, которого нет в каталоге. Нужна связь: номер товару даёт сервер.
#[tauri::command(async)]
fn new_product(app: App, name: String, unit: String, price: String, barcode: String) -> Res<Found> {
    let body = json!({"name": name, "unit": unit, "price": price, "barcode": barcode.trim()});
    match app.ask(|api| api.post("products", &body)) {
        Ok(created) => {
            let mut db = lock(&app.db);
            db.save_catalog(std::slice::from_ref(&created), "")?;
            let id = created["id"].as_i64().ok_or("Сервер ответил непонятно")?;
            Ok(Found { product: db.product_by_id(id)?, mark: String::new() })
        }
        Err(problem) => {
            // Штрихкод уже есть на сервере, просто каталог на компьютере не успел обновиться.
            if !barcode.trim().is_empty() {
                let _ = sync::run(&app.db, false);
                if let Some(found) = lock(&app.db).scan(barcode.trim())? {
                    return Ok(found);
                }
            }
            Err(problem)
        }
    }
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
    sync::logout(&app.db)?;
    link::link().restart();
    Ok(())
}

/// Кто вошёл: с сервера, а без связи то, что программа запомнила при входе.
#[tauri::command(async)]
fn profile(app: App) -> Res<Value> {
    let local = profile::Local::read(&lock(&app.db))?;
    // Связи нет: окно открывается сразу, а не после таймаута запроса.
    let answer = if app.online.load(Ordering::Relaxed) {
        app.call(|api| api.get("profile"))
    } else {
        Err(api::Fail::Offline(String::new()))
    };
    profile::shown(&local, answer)
}

/// Смена своего пароля. Нужна связь: проверяет и меняет пароль сервер, остальные сессии этого
/// входа он завершает, эта остаётся. Пароли уходят этим запросом и нигде не сохраняются.
#[tauri::command(async)]
fn change_password(app: App, old: String, new: String) -> Res<String> {
    let answer = app.call(|api| api.post("password", &profile::password_body(&old, &new))).map_err(profile::password_fail)?;
    Ok(profile::changed(&answer))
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
    let items: Vec<Value> = items.iter().map(|(id, qty)| json!({"product": id, "qty": num::plain(*qty, num::QTY)})).collect();
    app.ask(|api| api.post("transfers", &json!({"uuid": uuid, "warehouse": warehouse, "items": items, "comment": comment})))
}

#[tauri::command(async)]
fn transfers(app: App) -> Res<Value> {
    let mut answer = app.ask(|api| api.get("transfers"))?;
    let db = lock(&app.db);
    db.supply_checks_tidy(&answer)?;
    db.supply_units(&mut answer)?;
    Ok(answer)
}

/// Сохранённый ход проверки поставки (или null), чтобы продолжить с того же места.
#[tauri::command(async)]
fn supply_check(app: App, id: i64) -> Res<Value> {
    lock(&app.db).supply_check(id)
}

#[tauri::command(async)]
fn supply_check_save(app: App, id: i64, data: Value) -> Res<()> {
    lock(&app.db).supply_check_save(id, &data)
}

/// Приёмка поставки: сколько принято по строкам, отметки расхождений и комментарий к приёмке.
/// problems и note необязательны, как и на сервере.
#[tauri::command(async)]
fn receive(
    app: App, id: i64, quantities: HashMap<String, i64>, problems: Option<HashMap<String, supply::Problem>>, note: Option<String>,
) -> Res<Value> {
    let body = supply::receive_body(&quantities, &problems.unwrap_or_default(), note.as_deref().unwrap_or_default())?;
    let answer = app.ask(|api| api.post(&format!("transfers/{id}/receive"), &body));
    if answer.is_ok() {
        // Поставка принята, её проверка не нужна. Не удалилась — уберёт следующий список поставок.
        let _ = lock(&app.db).supply_check_clear(id);
    }
    app.push();
    answer
}

#[tauri::command(async)]
fn cancel_transfer(app: App, id: i64) -> Res<Value> {
    app.ask(|api| api.post(&format!("transfers/{id}/cancel"), &json!({})))
}

// --- Товары: карточка и изменение остатка ---

/// Штрихкоды и остатки товара здесь и на подключённых складах. Без связи тоже.
#[tauri::command(async)]
fn product_info(app: App, id: i64) -> Res<goods::Card> {
    lock(&app.db).card(id)
}

/// Менеджер ли вошедший, есть ли у места менеджер, последние изменения остатков.
#[tauri::command(async)]
fn adjust_info(app: App) -> Res<Value> {
    app.call(|api| api.get("adjustments")).map_err(goods::fail)
}

/// Оприходование (add) или списание (writeoff) одного товара. manager: логин и пароль
/// менеджера, если вошёл не менеджер; они уходят с запросом и нигде не сохраняются.
#[tauri::command(async)]
fn adjust(
    app: App, kind: String, product: i64, qty: String, reason: String, manager: Option<goods::Manager>, uuid: String,
) -> Res<Value> {
    let change = goods::change(&lock(&app.db), &kind, product, &qty, &reason, manager.as_ref(), &uuid)?;
    let answer = app.ask(|api| api.post("adjustments", &change.body))?;
    let (before, after) = lock(&app.db).adjusted(product, &answer, change.delta)?;
    app.push();
    Ok(json!({"adjustment": answer, "before": before, "after": after}))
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
    let Ok(url) = update::endpoint(&server).parse() else {
        return;
    };
    let found = handle
        .updater_builder()
        .endpoints(vec![url])
        .and_then(|builder| builder.timeout(Duration::from_secs(30)).build())
        .and_then(|updater| tauri::async_runtime::block_on(updater.check()));
    if let Ok(found) = found {
        // Пока шла проверка, сервер могли сменить: ответ прежнего сервера не нужен.
        if lock(db).text("server").unwrap_or_default() != server {
            return;
        }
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
    // События сервера по сокету: перемены будят обмен, новая версия проверку обновлений.
    let (sync_wake, check_wake, events) = (wake.clone(), held(&checks.wake).clone(), handle.clone());
    link::start(db.clone(), move |event| {
        match event {
            link::Event::Transfers => {
                let _ = events.emit("transfers", ());
            }
            link::Event::Update => {
                let _ = check_wake.send(());
            }
            // Denied: обмен получит отказ и вернёт кассу на экран входа с причиной.
            _ => {
                let _ = sync_wake.send(());
            }
        }
        let _ = events.emit("link", ());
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
            let every = if link::link().connected() { SYNC_EVERY_LINKED } else { SYNC_EVERY };
            if let Err(std::sync::mpsc::RecvTimeoutError::Disconnected) = sleeping.recv_timeout(every) {
                return;
            }
            while sleeping.try_recv().is_ok() {}
        }
    });
    Ok(())
}

pub fn commands<R: Runtime>(builder: Builder<R>) -> Builder<R> {
    builder.invoke_handler(tauri::generate_handler![
        status,
        login,
        logout,
        profile,
        change_password,
        sync_now,
        search,
        scan,
        open_shift,
        close_shift,
        sell,
        refund,
        history,
        reprint,
        warehouses,
        warehouse_goods,
        order,
        transfers,
        supply_check,
        supply_check_save,
        receive,
        cancel_transfer,
        product_info,
        adjust_info,
        adjust,
        printer_settings,
        save_printer,
        test_print,
        update_later,
        update_install,
        doc,
        doc_add,
        doc_set,
        doc_meta,
        doc_post,
        doc_clear,
        docs,
        doc_reopen,
        suppliers,
        new_product,
        server_pending,
        change_server
    ])
}

pub fn run() {
    let builder = Builder::default().plugin(tauri_plugin_updater::Builder::new().build()).plugin(
        tauri_plugin_single_instance::init(|app, _, _| {
            // Вторая копия кассы не запускается, вместо неё показывается открытая.
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.unminimize();
                let _ = window.set_focus();
            }
        }),
    );
    commands(builder)
        .setup(|app| start(app.handle(), &app.path().app_local_data_dir()?, true))
        .run(tauri::generate_context!())
        .expect("не удалось запустить кассу");
}
