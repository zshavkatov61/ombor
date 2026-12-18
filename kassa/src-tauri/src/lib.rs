//! Окно кассы на Tauri. Команды экрана (kassa/ui) вызывают кассу из kassa/core (kassa::app::Kassa),
//! её события уходят экрану через emit, обновления скачивает и ставит плагин updater.

use kassa::app::{Event, Kassa, Update, Updater};
use kassa::db::{Cart, Found, Product, Receipt, RefundLine, Res, Shift};
use kassa::{goods, printer, receive, supply, sync};
use serde_json::Value;
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;
use tauri::{AppHandle, Builder, Emitter, Manager, Runtime, State};

type App<'a> = State<'a, Kassa>;

#[tauri::command(async)]
fn status(app: App) -> Res<Value> {
    app.status()
}

#[tauri::command(async)]
fn login(app: App, server: String, username: String, password: String, device: String) -> Res<()> {
    app.login(&server, &username, &password, &device)
}

/// Что пропадёт, если сменить сервер (показывается до подтверждения).
#[tauri::command(async)]
fn server_pending(app: App) -> Res<sync::Pending> {
    app.server_pending()
}

/// Смена сервера: касса выходит и забывает данные прежнего сервера, дальше вход на новом.
#[tauri::command(async)]
fn change_server(app: App, server: String, force: bool) -> Res<String> {
    app.change_server(&server, force)
}

// --- Склад: приход со сканера ---

#[tauri::command(async)]
fn doc(app: App) -> Res<receive::Draft> {
    app.doc()
}

#[tauri::command(async)]
fn doc_add(app: App, product: i64, qty: String) -> Res<receive::Draft> {
    app.doc_add(product, &qty)
}

#[tauri::command(async)]
fn doc_set(app: App, product: i64, qty: String) -> Res<receive::Draft> {
    app.doc_set(product, &qty)
}

#[tauri::command(async)]
fn doc_meta(app: App, supplier: String, comment: String) -> Res<()> {
    app.doc_meta(&supplier, &comment)
}

#[tauri::command(async)]
fn doc_post(app: App) -> Res<()> {
    app.doc_post()
}

#[tauri::command(async)]
fn doc_clear(app: App) -> Res<()> {
    app.doc_clear()
}

#[tauri::command(async)]
fn docs(app: App) -> Res<Vec<receive::Doc>> {
    app.docs()
}

#[tauri::command(async)]
fn doc_reopen(app: App, uuid: String) -> Res<()> {
    app.doc_reopen(&uuid)
}

/// Поставщики для подсказки. Без связи список пуст, имя можно ввести вручную.
#[tauri::command(async)]
fn suppliers(app: App) -> Res<Value> {
    app.suppliers()
}

/// Новый товар по штрихкоду, которого нет в каталоге. Нужна связь: номер товару даёт сервер.
#[tauri::command(async)]
fn new_product(app: App, name: String, unit: String, price: String, barcode: String, minimum: String) -> Res<Found> {
    app.new_product(&name, &unit, &price, &barcode, &minimum)
}

#[tauri::command(async)]
fn update_later(app: App) -> Res<()> {
    app.update_later()
}

/// Скачивает и ставит обновление (плагин updater, см. Plugin ниже).
#[tauri::command(async)]
fn update_install(app: App) -> Res<()> {
    app.update_install()
}

#[tauri::command(async)]
fn logout(app: App) -> Res<()> {
    app.logout()
}

/// Кто вошёл: с сервера, а без связи то, что программа запомнила при входе.
#[tauri::command(async)]
fn profile(app: App) -> Res<Value> {
    app.profile()
}

/// Смена своего пароля. Нужна связь, пароли нигде не сохраняются.
#[tauri::command(async)]
fn change_password(app: App, old: String, new: String) -> Res<String> {
    app.change_password(&old, &new)
}

#[tauri::command(async)]
fn sync_now(app: App) -> Res<()> {
    app.sync_now()
}

#[tauri::command(async)]
fn search(app: App, text: String) -> Res<Vec<Product>> {
    app.search(&text)
}

#[tauri::command(async)]
fn categories(app: App) -> Res<Vec<kassa::db::Category>> {
    app.categories()
}

#[tauri::command(async)]
fn shelf(app: App, category: Option<i64>) -> Res<Vec<Product>> {
    app.shelf(category)
}

#[tauri::command(async)]
fn scan(app: App, code: String) -> Res<Option<Found>> {
    app.scan(&code)
}

#[tauri::command(async)]
fn open_shift(app: App, cash: String) -> Res<Shift> {
    app.open_shift(&cash)
}

#[tauri::command(async)]
fn close_shift(app: App, cash: String) -> Res<Value> {
    app.close_shift(&cash)
}

#[tauri::command(async)]
fn sell(app: App, cart: Cart) -> Res<Value> {
    app.sell(&cart)
}

#[tauri::command(async)]
fn refund(app: App, origin: String, lines: Vec<RefundLine>, to_card: bool) -> Res<Value> {
    app.refund(&origin, &lines, to_card)
}

#[tauri::command(async)]
fn history(app: App, number: Option<i64>) -> Res<Vec<Receipt>> {
    app.history(number)
}

#[tauri::command(async)]
fn reprint(app: App, uuid: String) -> Res<()> {
    app.reprint(&uuid)
}

#[tauri::command(async)]
fn warehouses(app: App) -> Res<Value> {
    app.warehouses()
}

#[tauri::command(async)]
fn warehouse_goods(app: App, warehouse: i64, text: String) -> Res<Value> {
    app.warehouse_goods(warehouse, &text)
}

#[tauri::command(async)]
fn order(app: App, uuid: String, warehouse: i64, items: HashMap<String, i64>, comment: String) -> Res<Value> {
    app.order(&uuid, warehouse, &items, &comment)
}

#[tauri::command(async)]
fn transfers(app: App) -> Res<Value> {
    app.transfers()
}

/// Сохранённый ход проверки поставки (или null), чтобы продолжить с того же места.
#[tauri::command(async)]
fn supply_check(app: App, id: i64) -> Res<Value> {
    app.supply_check(id)
}

#[tauri::command(async)]
fn supply_check_save(app: App, id: i64, data: Value) -> Res<()> {
    app.supply_check_save(id, &data)
}

/// Приёмка поставки: сколько принято по строкам, отметки расхождений и комментарий к приёмке.
/// problems и note необязательны, как и на сервере.
#[tauri::command(async)]
fn receive(
    app: App, id: i64, quantities: HashMap<String, i64>, problems: Option<HashMap<String, supply::Problem>>, note: Option<String>,
) -> Res<Value> {
    app.receive(id, &quantities, &problems.unwrap_or_default(), note.as_deref().unwrap_or_default())
}

#[tauri::command(async)]
fn cancel_transfer(app: App, id: i64) -> Res<Value> {
    app.cancel_transfer(id)
}

// --- Товары: карточка и изменение остатка ---

/// Штрихкоды и остатки товара здесь и на подключённых складах. Без связи тоже.
#[tauri::command(async)]
fn product_info(app: App, id: i64) -> Res<goods::Card> {
    app.product_info(id)
}

/// Менеджер ли вошедший, есть ли у места менеджер, последние изменения остатков.
#[tauri::command(async)]
fn adjust_info(app: App) -> Res<Value> {
    app.adjust_info()
}

/// Оприходование (add) или списание (writeoff) одного товара, manager: логин и пароль менеджера.
#[tauri::command(async)]
fn adjust(
    app: App, kind: String, product: i64, qty: String, reason: String, manager: Option<goods::Manager>, uuid: String,
) -> Res<Value> {
    app.adjust(&kind, product, &qty, &reason, manager.as_ref(), &uuid)
}

/// Минимальный остаток товара здесь, manager: логин и пароль менеджера.
#[tauri::command(async)]
fn set_minimum(app: App, product: i64, qty: String, manager: Option<goods::Manager>) -> Res<goods::Card> {
    app.set_minimum(product, &qty, manager.as_ref())
}

/// Можно ли удалить товар и что при этом будет.
#[tauri::command(async)]
fn removal_info(app: App, product: i64) -> Res<Value> {
    app.removal_info(product)
}

/// Убирает товар из касс и складов, manager: логин и пароль менеджера.
#[tauri::command(async)]
fn remove_product(app: App, product: i64, manager: Option<goods::Manager>) -> Res<()> {
    app.remove_product(product, manager.as_ref())
}

/// Язык кассы, список языков и каталог переводов для экрана (ui/i18n.js).
#[tauri::command(async)]
fn language(app: App) -> Res<Value> {
    app.language()
}

/// Смена языка: хранится на компьютере, сервер дальше отвечает на нём же.
#[tauri::command(async)]
fn set_language(app: App, locale: String) -> Res<Value> {
    app.set_language(&locale)
}

#[tauri::command(async)]
fn printer_settings(app: App) -> Res<Value> {
    app.printer_settings()
}

#[tauri::command(async)]
fn save_printer(app: App, settings: printer::Settings) -> Res<()> {
    app.save_printer(&settings)
}

#[tauri::command(async)]
fn test_print(app: App, settings: printer::Settings) -> Res<()> {
    app.test_print(&settings)
}

fn held<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// Обновления через плагин updater: он спрашивает сервер, скачивает установщик и ставит его,
/// только если подпись сделана нашим ключом (pubkey в tauri.conf.json).
struct Plugin<R: Runtime> {
    handle: AppHandle<R>,
    /// Последнее найденное: его и ставит install.
    found: Mutex<Option<tauri_plugin_updater::Update>>,
}

impl<R: Runtime> Updater for Plugin<R> {
    fn check(&self, endpoint: &str) -> Result<Option<Update>, String> {
        use tauri_plugin_updater::UpdaterExt;
        let url = endpoint.parse().map_err(|_| kassa::t!("Неверный адрес обновлений"))?;
        let found = self
            .handle
            .updater_builder()
            .endpoints(vec![url])
            // Описание версии сервер пишет на языке кассы, как и всё остальное.
            .and_then(|builder| builder.header("Accept-Language", kassa::api::language()))
            .and_then(|builder| builder.timeout(Duration::from_secs(30)).build())
            .and_then(|updater| tauri::async_runtime::block_on(updater.check()))
            .map_err(|e| e.to_string())?;
        let update = found.as_ref().map(|u| Update { version: u.version.clone(), notes: u.body.clone().unwrap_or_default() });
        *held(&self.found) = found;
        Ok(update)
    }

    fn install(&self, update: &Update, progress: &mut dyn FnMut(usize, Option<u64>)) -> Result<(), String> {
        let found =
            held(&self.found).clone().filter(|u| u.version == update.version).ok_or_else(|| kassa::t!("Обновлений нет"))?;
        tauri::async_runtime::block_on(found.download_and_install(progress, || {})).map_err(|e| e.to_string())
    }
}

/// Имя события для экрана (listen в app.js).
fn event_name(event: Event) -> &'static str {
    match event {
        Event::Synced => "synced",
        Event::Link(_) => "link",
        Event::Transfers => "transfers",
        Event::Update => "update",
    }
}

/// Открывает базу и запускает фоновый обмен. updates: проверять обновления
/// (выключено в браузерной версии для разработки, где нет плагина обновлений).
pub fn start<R: Runtime>(handle: &AppHandle<R>, dir: &Path, updates: bool) -> Result<(), Box<dyn std::error::Error>> {
    let events = handle.clone();
    let screen = move |event| {
        let _ = events.emit(event_name(event), ());
    };
    let updater: Option<Box<dyn Updater>> =
        if updates { Some(Box::new(Plugin { handle: handle.clone(), found: Mutex::new(None) })) } else { None };
    handle.manage(Kassa::start(dir, screen, updater)?);
    Ok(())
}

/// Tauri выполняет команды в тех же потоках tokio, что и связь кассы. Вызывать до Builder.
pub fn share_runtime() {
    tauri::async_runtime::set(kassa::runtime().handle().clone());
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
        categories,
        shelf,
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
        set_minimum,
        removal_info,
        remove_product,
        language,
        set_language,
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
    share_runtime();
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
