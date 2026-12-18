//! Касса без экрана: всё, что держит запущенная программа (база, связь, фоновый обмен, найденное
//! обновление), и по одному методу на каждую команду экрана. Методы возвращают то же, что команды
//! отдают экрану. О переменах касса сообщает экрану через Screen, обновление ставит Updater:
//! их даёт окно программы (src-tauri: emit и плагин updater).

use crate::db::{Cart, Db, Found, Product, Receipt, RefundLine, Res, Shift};
use crate::fiscal::{FiscalDriver, NoFiscal};
use crate::i18n::{self, Locale};
use crate::sync::lock;
use crate::{api, goods, link, num, printer, profile, receive, supply, sync, t, update};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

const SYNC_EVERY: Duration = Duration::from_secs(30);
/// Пока открыт сокет, о переменах сообщает сервер; опрос остаётся страховкой.
const SYNC_EVERY_LINKED: Duration = Duration::from_secs(5 * 60);
/// Обмен узнаёт о новой версии сам; это запасная проверка на случай, если сервер её не сообщил.
const CHECK_EVERY: Duration = Duration::from_secs(30 * 60);

fn held<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// О чём касса сообщает экрану. Экран в ответ перечитывает состояние (status).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Event {
    /// Прошёл фоновый обмен, удачно или нет.
    Synced,
    /// Связь с сервером: сокет подключился или отключился, сервер сообщил о перемене (остатки,
    /// каталог, поставки, новая версия, завершённая сессия).
    Link(link::Event),
    /// Поставки изменились на сервере: открытый список поставок пора перечитать. Приходит перед
    /// Link(Transfers).
    Transfers,
    /// Найдена новая версия, идёт или сорвалась её установка.
    Update,
}

/// Экран кассы. notify вызывается из фоновых потоков и задач tokio и не должен блокироваться надолго.
pub trait Screen: Send + Sync {
    fn notify(&self, event: Event);
}

impl<F: Fn(Event) + Send + Sync> Screen for F {
    fn notify(&self, event: Event) {
        self(event)
    }
}

/// Новая версия кассы, найденная на сервере.
#[derive(Debug, Clone, PartialEq)]
pub struct Update {
    pub version: String,
    pub notes: String,
}

/// Проверка и установка обновлений (src-tauri: плагин updater, он же проверяет подпись).
pub trait Updater: Send + Sync {
    /// Спрашивает сервер по адресу update::endpoint. Ok(None): новой версии нет. Ошибка: связи нет,
    /// касса оставляет то, что уже знает.
    fn check(&self, endpoint: &str) -> Result<Option<Update>, String>;
    /// Скачивает и ставит версию, найденную последней проверкой. progress: сколько байт пришло
    /// этой частью и сколько всего.
    fn install(&self, update: &Update, progress: &mut dyn FnMut(usize, Option<u64>)) -> Result<(), String>;
}

/// Найденное обновление и ход его установки.
struct Updates {
    found: Mutex<Option<Update>>,
    /// Скачано байт и сколько всего, пока идёт установка.
    progress: Mutex<Option<(u64, Option<u64>)>>,
    error: Mutex<String>,
    wake: Mutex<Sender<()>>,
    screen: Arc<dyn Screen>,
    updater: Option<Box<dyn Updater>>,
}

pub struct Kassa {
    db: Arc<Mutex<Db>>,
    online: Arc<AtomicBool>,
    wake: Mutex<Sender<()>>,
    fiscal: Box<dyn FiscalDriver>,
    updates: Arc<Updates>,
}

impl Kassa {
    /// Открывает базу в dir и запускает связь и фоновый обмен. updater: проверять и ставить
    /// обновления (None в браузерной версии для разработки, где нет плагина обновлений).
    pub fn start(
        dir: &Path, screen: impl Screen + 'static, updater: Option<Box<dyn Updater>>,
    ) -> Result<Kassa, Box<dyn std::error::Error>> {
        std::fs::create_dir_all(dir)?;
        let db = Arc::new(Mutex::new(Db::open(&dir.join("kassa.db"))?));
        i18n::set_locale(language(&lock(&db))?);
        let online = Arc::new(AtomicBool::new(false));
        let (wake, sleeping) = channel();
        let (update_wake, update_sleeping) = channel();
        let screen: Arc<dyn Screen> = Arc::new(screen);
        let checks = Arc::new(Updates {
            found: Mutex::new(None),
            progress: Mutex::new(None),
            error: Mutex::new(String::new()),
            wake: Mutex::new(update_wake),
            screen: screen.clone(),
            updater,
        });
        // События сервера по сокету: перемены будят обмен, новая версия проверку обновлений.
        let (sync_wake, check_wake, events) = (wake.clone(), held(&checks.wake).clone(), screen.clone());
        link::start(db.clone(), move |event| {
            match event {
                link::Event::Transfers => events.notify(Event::Transfers),
                link::Event::Update => {
                    let _ = check_wake.send(());
                }
                // Denied: обмен получит отказ и вернёт кассу на экран входа с причиной.
                _ => {
                    let _ = sync_wake.send(());
                }
            }
            events.notify(Event::Link(event));
        });
        let kassa = Kassa {
            db: db.clone(),
            online: online.clone(),
            wake: Mutex::new(wake),
            fiscal: Box::new(NoFiscal),
            updates: checks.clone(),
        };
        if checks.updater.is_some() {
            let (db, checks) = (db.clone(), checks.clone());
            std::thread::spawn(move || {
                loop {
                    check_update(&db, &checks);
                    if let Err(std::sync::mpsc::RecvTimeoutError::Disconnected) = update_sleeping.recv_timeout(CHECK_EVERY) {
                        return;
                    }
                    while update_sleeping.try_recv().is_ok() {}
                }
            });
        }
        std::thread::spawn(move || {
            let mut latest = String::new();
            loop {
                let result = sync::run(&db, false);
                online.store(result.is_ok(), Ordering::Relaxed);
                screen.notify(Event::Synced);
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
        Ok(kassa)
    }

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
        let api = sync::api(&self.db).map_err(api::Fail::Refused)?.ok_or_else(|| api::Fail::Refused(t!("Войдите в кассу")))?;
        let answer = request(&api);
        self.online.store(!matches!(answer, Err(api::Fail::Offline(_))), Ordering::Relaxed);
        answer
    }

    fn ask(&self, request: impl FnOnce(&api::Api) -> Result<Value, api::Fail>) -> Res<Value> {
        self.call(request).map_err(api::Fail::text)
    }

    pub fn status(&self) -> Res<Value> {
        let db = lock(&self.db);
        let (unsent, errors) = db.unsent()?;
        let (queued_docs, refused_docs) = db.docs_waiting()?;
        let update = match held(&self.updates.found).as_ref() {
            Some(found) => Some(update::offer(&db, &found.version, &found.notes, chrono::Local::now())?),
            None => None,
        };
        let updating = held(&self.updates.progress).map(|(done, total)| json!({"done": done, "total": total}));
        Ok(json!({
            "logged_in": !db.text("token")?.is_empty(), "denied": db.text("denied")?,
            "server": db.text("server")?,
            "store": db.text("store")?, "cashier": db.text("cashier")?, "device": db.text("device")?,
            // Номер компьютера: показывается на входе и в профиле, по нему компьютер ищут в админке.
            "device_uuid": db.text("device_uuid")?,
            // Только для показа: менеджер ли вошедший, сервер проверяет на каждый запрос сам.
            "manager": sync::is_manager(&db)?,
            "shift": db.current_shift()?, "last_cash": db.last_closing_cash()?, "unsent": unsent, "errors": errors, "last_sync": db.text("last_sync")?,
            "online": self.online.load(Ordering::Relaxed), "version": env!("CARGO_PKG_VERSION"),
            "channel": if link::link().connected() { "ws" } else { "http" },
            // Что показывать: кассу магазина или экраны склада. Старые входы без роли были кассами.
            "role": match db.text("role")?.as_str() { "warehouse" => "warehouse", _ => "store" },
            "queued_docs": queued_docs, "refused_docs": refused_docs,
            "update": update, "updating": updating, "update_error": held(&self.updates.error).clone(),
        }))
    }

    pub fn login(&self, server: &str, username: &str, password: &str, device: &str) -> Res<()> {
        sync::login(&self.db, server, username, password, device)?;
        let result = sync::run(&self.db, false);
        self.online.store(result.is_ok(), Ordering::Relaxed);
        // Адрес сервера теперь известен: сразу проверяем обновления и открываем сокет.
        let _ = held(&self.updates.wake).send(());
        link::link().restart();
        Ok(())
    }

    /// Что пропадёт, если сменить сервер (показывается до подтверждения).
    pub fn server_pending(&self) -> Res<sync::Pending> {
        sync::pending(&lock(&self.db))
    }

    /// Смена сервера: касса выходит и забывает данные прежнего сервера, дальше вход на новом.
    pub fn change_server(&self, server: &str, force: bool) -> Res<String> {
        let server = sync::change_server(&self.db, server, force, api::probe)?;
        self.online.store(false, Ordering::Relaxed);
        // Обновление, найденное на прежнем сервере, к новому отношения не имеет.
        *held(&self.updates.found) = None;
        let _ = held(&self.updates.wake).send(());
        link::link().restart();
        Ok(server)
    }

    // --- Склад: приход со сканера ---

    pub fn doc(&self) -> Res<receive::Draft> {
        lock(&self.db).draft()
    }

    pub fn doc_add(&self, product: i64, qty: &str) -> Res<receive::Draft> {
        let amount = num::parse(qty, num::QTY)?;
        lock(&self.db).draft_add(product, amount)
    }

    pub fn doc_set(&self, product: i64, qty: &str) -> Res<receive::Draft> {
        let amount = if qty.trim().is_empty() { 0 } else { num::parse(qty, num::QTY)? };
        lock(&self.db).draft_set(product, amount)
    }

    pub fn doc_meta(&self, supplier: &str, comment: &str) -> Res<()> {
        lock(&self.db).draft_meta(supplier, comment)
    }

    pub fn doc_post(&self) -> Res<()> {
        lock(&self.db).draft_post()?;
        self.push();
        Ok(())
    }

    pub fn doc_clear(&self) -> Res<()> {
        lock(&self.db).draft_clear()
    }

    pub fn docs(&self) -> Res<Vec<receive::Doc>> {
        lock(&self.db).docs()
    }

    pub fn doc_reopen(&self, uuid: &str) -> Res<()> {
        lock(&self.db).doc_reopen(uuid)
    }

    /// Поставщики для подсказки. Без связи список пуст, имя можно ввести вручную.
    pub fn suppliers(&self) -> Res<Value> {
        self.ask(|api| api.get("suppliers"))
    }

    /// Новый товар по штрихкоду, которого нет в каталоге. Нужна связь: номер товару даёт сервер.
    /// minimum: минимальный остаток здесь, пусто — не задан.
    pub fn new_product(&self, name: &str, unit: &str, price: &str, barcode: &str, minimum: &str) -> Res<Found> {
        let minimum = minimum.trim();
        let floor = if minimum.is_empty() { 0 } else { num::parse(minimum, num::QTY)? };
        let mut body = json!({"name": name, "unit": unit, "price": price, "barcode": barcode.trim()});
        if !minimum.is_empty() {
            body["minimum"] = json!(num::plain(floor, num::QTY));
        }
        match self.ask(|api| api.post("products", &body)) {
            Ok(created) => {
                let mut db = lock(&self.db);
                db.save_catalog(std::slice::from_ref(&created), "")?;
                let id = created["id"].as_i64().ok_or_else(|| t!("Сервер ответил непонятно"))?;
                db.save_minimum(id, floor)?;
                Ok(Found { product: db.product_by_id(id)?, mark: String::new() })
            }
            Err(problem) => {
                // Штрихкод уже есть на сервере, просто каталог на компьютере не успел обновиться.
                if !barcode.trim().is_empty() {
                    let _ = sync::run(&self.db, false);
                    if let Some(found) = lock(&self.db).scan(barcode.trim())? {
                        return Ok(found);
                    }
                }
                Err(problem)
            }
        }
    }

    pub fn update_later(&self) -> Res<()> {
        let version = held(&self.updates.found).as_ref().map(|u| u.version.clone()).ok_or_else(|| t!("Обновлений нет"))?;
        update::postpone(&lock(&self.db), &version)
    }

    /// Скачивает и ставит обновление. На Windows установщик закрывает кассу и запускает новую версию;
    /// база с чеками и открытой сменой лежит отдельно от программы и не меняется.
    pub fn update_install(&self) -> Res<()> {
        let update = held(&self.updates.found).clone().ok_or_else(|| t!("Обновлений нет"))?;
        {
            let mut progress = held(&self.updates.progress);
            if progress.is_some() {
                return Ok(());
            }
            *progress = Some((0, None));
        }
        held(&self.updates.error).clear();
        self.updates.screen.notify(Event::Update);
        let updates = self.updates.clone();
        std::thread::spawn(move || {
            let mut percent = 0;
            let mut on_chunk = |chunk: usize, total: Option<u64>| {
                let mut progress = held(&updates.progress);
                let (done, _) = progress.unwrap_or((0, None));
                let done = done + chunk as u64;
                *progress = Some((done, total));
                drop(progress);
                let now = total.map_or(0, |t| done * 100 / t.max(1));
                if now != percent {
                    percent = now;
                    updates.screen.notify(Event::Update);
                }
            };
            let result = match &updates.updater {
                Some(updater) => updater.install(&update, &mut on_chunk),
                None => Err(t!("обновления не ставятся")),
            };
            if let Err(e) = result {
                *held(&updates.progress) = None;
                *held(&updates.error) = t!("Не удалось обновить кассу: {error}", error = e);
                updates.screen.notify(Event::Update);
            }
        });
        Ok(())
    }

    pub fn logout(&self) -> Res<()> {
        sync::logout(&self.db)?;
        link::link().restart();
        Ok(())
    }

    /// Кто вошёл: с сервера, а без связи то, что программа запомнила при входе.
    pub fn profile(&self) -> Res<Value> {
        let local = profile::Local::read(&lock(&self.db))?;
        // Связи нет: окно открывается сразу, а не после таймаута запроса.
        let answer = if self.online.load(Ordering::Relaxed) {
            self.call(|api| api.get("profile"))
        } else {
            Err(api::Fail::Offline(String::new()))
        };
        profile::shown(&local, answer)
    }

    /// Смена своего пароля. Нужна связь: проверяет и меняет пароль сервер, остальные сессии этого
    /// входа он завершает, эта остаётся. Пароли уходят этим запросом и нигде не сохраняются.
    pub fn change_password(&self, old: &str, new: &str) -> Res<String> {
        let answer = self.call(|api| api.post("password", &profile::password_body(old, new))).map_err(profile::password_fail)?;
        Ok(profile::changed(&answer))
    }

    pub fn sync_now(&self) -> Res<()> {
        let result = sync::run(&self.db, true);
        self.online.store(result.is_ok(), Ordering::Relaxed);
        result.map_err(api::Fail::text)
    }

    pub fn search(&self, text: &str) -> Res<Vec<Product>> {
        lock(&self.db).search(text)
    }

    /// Категории витрины («Витрина», «Ледяная витрина»).
    pub fn categories(&self) -> Res<Vec<crate::db::Category>> {
        lock(&self.db).categories()
    }

    /// Плитки витрины: товары категории или все.
    pub fn shelf(&self, category: Option<i64>) -> Res<Vec<Product>> {
        lock(&self.db).shelf(category)
    }

    pub fn scan(&self, code: &str) -> Res<Option<Found>> {
        lock(&self.db).scan(code)
    }

    pub fn open_shift(&self, cash: &str) -> Res<Shift> {
        let shift = lock(&self.db).open_shift(num::parse(cash, num::MONEY)?)?;
        self.push();
        Ok(shift)
    }

    pub fn close_shift(&self, cash: &str) -> Res<Value> {
        let shift = lock(&self.db).close_shift(num::parse(cash, num::MONEY)?)?;
        self.push();
        let settings = self.printer()?;
        let problem = if settings.kind == "none" {
            None
        } else {
            let bytes = printer::shift_bytes(&lock(&self.db), &settings, &shift)?;
            printer::send(&settings, &bytes).err()
        };
        Ok(json!({"shift": shift, "print_error": problem}))
    }

    pub fn sell(&self, cart: &Cart) -> Res<Value> {
        let receipt = lock(&self.db).sell(cart, self.fiscal.as_ref())?;
        self.push();
        Ok(json!({"print_error": self.print_receipt(&receipt), "receipt": receipt}))
    }

    pub fn refund(&self, origin: &str, lines: &[RefundLine], to_card: bool) -> Res<Value> {
        let receipt = lock(&self.db).refund(origin, lines, to_card, self.fiscal.as_ref())?;
        self.push();
        Ok(json!({"print_error": self.print_receipt(&receipt), "receipt": receipt}))
    }

    pub fn history(&self, number: Option<i64>) -> Res<Vec<Receipt>> {
        lock(&self.db).history(number)
    }

    pub fn reprint(&self, uuid: &str) -> Res<()> {
        let settings = self.printer()?;
        let bytes = {
            let db = lock(&self.db);
            let receipt = db.receipt(uuid)?;
            // Копия чека не должна открывать денежный ящик.
            let settings = printer::Settings { drawer: false, ..settings.clone() };
            printer::receipt_bytes(&db, &settings, &receipt)?
        };
        printer::send(&settings, &bytes)
    }

    pub fn warehouses(&self) -> Res<Value> {
        lock(&self.db).warehouses()
    }

    pub fn warehouse_goods(&self, warehouse: i64, text: &str) -> Res<Value> {
        lock(&self.db).warehouse_goods(warehouse, text)
    }

    pub fn order(&self, uuid: &str, warehouse: i64, items: &HashMap<String, i64>, comment: &str) -> Res<Value> {
        let items: Vec<Value> = items.iter().map(|(id, qty)| json!({"product": id, "qty": num::plain(*qty, num::QTY)})).collect();
        self.ask(|api| api.post("transfers", &json!({"uuid": uuid, "warehouse": warehouse, "items": items, "comment": comment})))
    }

    pub fn transfers(&self) -> Res<Value> {
        let mut answer = self.ask(|api| api.get("transfers"))?;
        let db = lock(&self.db);
        db.supply_checks_tidy(&answer)?;
        db.supply_units(&mut answer)?;
        Ok(answer)
    }

    /// Сохранённый ход проверки поставки (или null), чтобы продолжить с того же места.
    pub fn supply_check(&self, id: i64) -> Res<Value> {
        lock(&self.db).supply_check(id)
    }

    pub fn supply_check_save(&self, id: i64, data: &Value) -> Res<()> {
        lock(&self.db).supply_check_save(id, data)
    }

    /// Приёмка поставки: сколько принято по строкам, отметки расхождений и комментарий к приёмке.
    pub fn receive(
        &self, id: i64, quantities: &HashMap<String, i64>, problems: &HashMap<String, supply::Problem>, note: &str,
    ) -> Res<Value> {
        let body = supply::receive_body(quantities, problems, note)?;
        let answer = self.ask(|api| api.post(&format!("transfers/{id}/receive"), &body));
        if answer.is_ok() {
            // Поставка принята, её проверка не нужна. Не удалилась — уберёт следующий список поставок.
            let _ = lock(&self.db).supply_check_clear(id);
        }
        self.push();
        answer
    }

    pub fn cancel_transfer(&self, id: i64) -> Res<Value> {
        self.ask(|api| api.post(&format!("transfers/{id}/cancel"), &json!({})))
    }

    // --- Товары: карточка и изменение остатка ---

    /// Штрихкоды и остатки товара здесь и на подключённых складах. Без связи тоже.
    pub fn product_info(&self, id: i64) -> Res<goods::Card> {
        lock(&self.db).card(id)
    }

    /// Менеджер ли вошедший, есть ли у места менеджер, последние изменения остатков.
    pub fn adjust_info(&self) -> Res<Value> {
        self.call(|api| api.get("adjustments")).map_err(goods::fail)
    }

    /// Оприходование (add) или списание (writeoff) одного товара. manager: логин и пароль
    /// менеджера, если вошёл не менеджер; они уходят с запросом и нигде не сохраняются.
    pub fn adjust(
        &self, kind: &str, product: i64, qty: &str, reason: &str, manager: Option<&goods::Manager>, uuid: &str,
    ) -> Res<Value> {
        let change = goods::change(&lock(&self.db), kind, product, qty, reason, manager, uuid)?;
        let answer = self.ask(|api| api.post("adjustments", &change.body))?;
        let (before, after) = lock(&self.db).adjusted(product, &answer, change.delta)?;
        self.push();
        Ok(json!({"adjustment": answer, "before": before, "after": after}))
    }

    /// Минимальный остаток товара здесь. Ноль — не следить. Возвращает карточку товара.
    pub fn set_minimum(&self, product: i64, qty: &str, manager: Option<&goods::Manager>) -> Res<goods::Card> {
        let amount = goods::minimum(&lock(&self.db).product_by_id(product)?, qty)?;
        let mut body = json!({"qty": num::plain(amount, num::QTY)});
        goods::confirmed(&mut body, manager)?;
        self.call(|api| api.post(&format!("products/{product}/minimum"), &body))
            .map_err(goods::offline_as(goods::OFFLINE_MINIMUM))?;
        let db = lock(&self.db);
        db.save_minimum(product, amount)?;
        db.card(product)
    }

    /// Можно ли удалить товар и что при этом будет: {"unused": ещё ничего не делали, "manager"}.
    /// Нельзя — ошибка с причиной от сервера.
    pub fn removal_info(&self, product: i64) -> Res<Value> {
        self.call(|api| api.get(&format!("products/{product}/remove"))).map_err(goods::offline_as(goods::OFFLINE_REMOVE))
    }

    /// Убирает товар из касс и складов (программа склада, менеджер и выше).
    pub fn remove_product(&self, product: i64, manager: Option<&goods::Manager>) -> Res<()> {
        let mut body = json!({});
        goods::confirmed(&mut body, manager)?;
        let gone = self
            .call(|api| api.post(&format!("products/{product}/remove"), &body))
            .map_err(goods::offline_as(goods::OFFLINE_REMOVE))?;
        lock(&self.db).save_catalog(std::slice::from_ref(&gone), "")?;
        self.push();
        Ok(())
    }

    /// Язык кассы и всё для переключателя: {"locale": "uz", "locales": [{"code", "name"}],
    /// "catalog": {"Русский текст": "перевод"}}. Каталог нужен экрану на Tauri (ui/i18n.js).
    pub fn language(&self) -> Res<Value> {
        let locale = i18n::locale();
        let catalog: Value = serde_json::from_str(locale.catalog_json()).map_err(|e| e.to_string())?;
        let locales: Vec<Value> = Locale::ALL.iter().map(|l| json!({"code": l.code(), "name": l.name()})).collect();
        Ok(json!({"locale": locale.code(), "locales": locales, "catalog": catalog}))
    }

    /// Смена языка: хранится в настройках этого компьютера. Тексты кассы, чеки и отчёты сразу на
    /// новом языке; сокет открывается заново, чтобы и сервер отвечал на нём (Accept-Language).
    pub fn set_language(&self, code: &str) -> Res<Value> {
        let locale = Locale::from_code(code).ok_or_else(|| t!("Неизвестный язык: {code}", code = code))?;
        lock(&self.db).set("language", locale.code())?;
        i18n::set_locale(locale);
        link::link().restart();
        self.language()
    }

    pub fn printer_settings(&self) -> Res<Value> {
        Ok(json!({"settings": self.printer()?, "available": printer::available()}))
    }

    pub fn save_printer(&self, settings: &printer::Settings) -> Res<()> {
        lock(&self.db).set("printer", &serde_json::to_string(settings).map_err(|e| e.to_string())?)
    }

    pub fn test_print(&self, settings: &printer::Settings) -> Res<()> {
        printer::send(settings, &printer::test_bytes(settings))
    }
}

/// Язык из настроек. При первом запуске — язык системы, если касса его знает, иначе русский;
/// выбор сразу запоминается.
pub fn language(db: &Db) -> Res<Locale> {
    if let Some(locale) = Locale::from_code(&db.text("language")?) {
        return Ok(locale);
    }
    let locale = i18n::system_locale().unwrap_or(Locale::Ru);
    db.set("language", locale.code())?;
    Ok(locale)
}

/// Спрашивает сервер о новой версии. Без связи оставляет то, что уже знает.
fn check_update(db: &Mutex<Db>, updates: &Updates) {
    let Some(updater) = &updates.updater else {
        return;
    };
    let server = lock(db).text("server").unwrap_or_default();
    if server.is_empty() {
        return;
    }
    if let Ok(found) = updater.check(&update::endpoint(&server)) {
        // Пока шла проверка, сервер могли сменить: ответ прежнего сервера не нужен.
        if lock(db).text("server").unwrap_or_default() != server {
            return;
        }
        let mut known = held(&updates.found);
        let changed = known.as_ref().map(|u| &u.version) != found.as_ref().map(|u| &u.version);
        *known = found;
        drop(known);
        if changed {
            updates.screen.notify(Event::Update);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::Receiver;
    use std::time::Instant;

    /// Касса в своей папке; события экрана приходят в канал.
    fn started(name: &str, updater: Option<Box<dyn Updater>>) -> (Kassa, Receiver<Event>, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("kassa-app-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        // Язык всей кассы общий для проверок в этом процессе: русский, как в их ожиданиях.
        std::fs::create_dir_all(&dir).unwrap();
        Db::open(&dir.join("kassa.db")).unwrap().set("language", "ru").unwrap();
        let (tell, told) = channel();
        let kassa = Kassa::start(&dir, move |event| tell.send(event).unwrap_or_default(), updater).unwrap();
        (kassa, told, dir)
    }

    fn wait_for(told: &Receiver<Event>, wanted: Event) {
        let started = Instant::now();
        while told.recv_timeout(Duration::from_secs(10)).ok() != Some(wanted) {
            assert!(started.elapsed() < Duration::from_secs(10), "не дождались {wanted:?}");
        }
    }

    #[test]
    fn without_login_the_kassa_works_and_tells_the_screen() {
        let (kassa, told, dir) = started("offline", None);
        wait_for(&told, Event::Synced);
        let status = kassa.status().unwrap();
        assert_eq!((&status["logged_in"], &status["role"], &status["update"]), (&json!(false), &json!("store"), &Value::Null));
        assert_eq!(status["version"], env!("CARGO_PKG_VERSION"));
        assert_eq!(kassa.update_install().unwrap_err(), "Обновлений нет");
        assert_eq!(kassa.suppliers().unwrap_err(), "Войдите в кассу");
        assert!(kassa.search("рис").unwrap().is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn language_is_chosen_once_and_then_kept() {
        let db = Db::memory().unwrap();
        let first = language(&db).unwrap();
        assert_eq!(first, i18n::system_locale().unwrap_or(Locale::Ru));
        assert_eq!(db.text("language").unwrap(), first.code());
        db.set("language", "uz-new").unwrap();
        assert_eq!(language(&db).unwrap(), Locale::UzNew);
    }

    struct Broken;

    impl Updater for Broken {
        fn check(&self, endpoint: &str) -> Result<Option<Update>, String> {
            assert!(endpoint.starts_with("http://127.0.0.1:9/api/v1/kassa/update?"), "{endpoint}");
            Ok(Some(Update { version: "9.9.9".into(), notes: "Быстрее".into() }))
        }

        fn install(&self, update: &Update, progress: &mut dyn FnMut(usize, Option<u64>)) -> Result<(), String> {
            assert_eq!(update.version, "9.9.9");
            progress(50, Some(100));
            Err("подпись не сошлась".into())
        }
    }

    #[test]
    fn found_update_is_offered_and_a_failed_install_is_shown() {
        let (kassa, told, dir) = started("update", Some(Box::new(Broken)));
        lock(&kassa.db).set("server", "http://127.0.0.1:9").unwrap();
        held(&kassa.updates.wake).send(()).unwrap();
        wait_for(&told, Event::Update);
        let offer = kassa.status().unwrap()["update"].clone();
        assert_eq!((&offer["version"], &offer["notes"], &offer["stage"]), (&json!("9.9.9"), &json!("Быстрее"), &json!("ask")));
        kassa.update_later().unwrap();
        assert_eq!(kassa.status().unwrap()["update"]["stage"], "later");
        kassa.update_install().unwrap();
        let started = Instant::now();
        while kassa.status().unwrap()["update_error"] == "" {
            assert!(started.elapsed() < Duration::from_secs(10), "установка не закончилась");
            std::thread::sleep(Duration::from_millis(20));
        }
        let status = kassa.status().unwrap();
        assert_eq!(
            (&status["update_error"], &status["updating"]),
            (&json!("Не удалось обновить кассу: подпись не сошлась"), &Value::Null)
        );
        let _ = std::fs::remove_dir_all(dir);
    }
}
