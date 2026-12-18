//! Касса (drawSale, drawCart, askPayment, showDone, drawShiftOpen, askShiftClose в app.js):
//! открытие смены, строка сканера с подсказками, чек, скидка, оплата, итог продажи, закрытие смены.
//! Всё считает и хранит kassa/core; здесь только то, что видит кассир.

mod showcase;
mod tape;

use crate::bridge::{self, Status};
use crate::look::{self, Glass, Look, SaleLayout, Skin};
use crate::num::{self, Way};
use crate::{icons, shell, toast, ui};
use gpui_kit::base::input::{Escape, MoveDown, MoveUp};
use gpui_kit::component::{
    ActiveTheme as _, Colorize as _, Disableable as _, Sizable as _, StyledExt as _, WindowExt as _,
    button::{Button, ButtonCustomVariant, ButtonVariants as _},
    h_flex,
    input::{Input, InputEvent, InputState},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use kassa::db::{Cart, CartLine, Category, Found, Product};
use kassa::t;
use serde::Deserialize;
use std::ops::Range;
use std::time::{Duration, Instant};

/// Высота строки чека Ombor и Бумаги (таблица).
const ROW_H: f32 = 60.;
/// Колонка с кнопкой «Убрать»: «Olib tashlash» и «Олиб ташлаш» длиннее русского.
const REMOVE_W: f32 = 118.;
/// Строка чека списком (min-height 62 в looks.css).
const LIST_ROW_H: f32 = 62.;
/// Колонка «Количество» у Бумаги: − поле + и единица.
const PAPER_QTY_W: f32 = 184.;

/// Строка чека. id не меняется, пока строка в чеке: по нему находят её поле количества.
struct Line {
    id: u64,
    product: Product,
    qty: i64,
    mark: String,
    input: Entity<InputState>,
    _sub: Subscription,
}

/// Что нашёл сканер или поиск по нажатию Enter (scan, затем search, как в app.js).
enum Looked {
    Found(Found),
    Similar(Vec<Product>),
    Failed(String),
}

/// Ответ продажи (Kassa::sell): чек и ошибка печати.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Sold {
    pub receipt: Receipt,
    pub print_error: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Receipt {
    pub uuid: String,
    pub kind: String,
    pub number: i64,
    pub total: i64,
    pub cash: i64,
    pub card: i64,
    pub given: i64,
}

pub struct SaleView {
    scan: Entity<InputState>,
    hits: Vec<Product>,
    hits_shown: bool,
    active: usize,
    /// Номер последнего поиска: ответ устаревшего поиска не показывается.
    turn: u64,
    /// Ввод в поле сканера: поиск идёт через 120 мс после последней буквы.
    typed: u64,
    hits_scroll: ScrollHandle,
    lines: Vec<Line>,
    next_line: u64,
    discount: i64,
    list: UniformListScrollHandle,
    /// Строка, которую только что добавили или изменили: (id строки, номер вспышки, когда).
    pulse: Option<(u64, u64, Instant)>,
    pulses: u64,
    /// Нажата ли большая кнопка оплаты (мышью или F9): цель пружины PRESS.
    pressed: bool,
    opening: Entity<InputState>,
    opening_busy: bool,
    /// Сканы по Enter уходят в кассу по очереди и возвращаются в том же порядке.
    lookups: std::sync::mpsc::Sender<(String, Option<i64>)>,
    /// Способ оплаты, выбранный на экране (наличные; после чека снова они): окно оплаты открывается
    /// с ним (payWay в app.js).
    pay_way: Way,
    /// «Лента»: строка, показанная крупно (None — последняя), набранное на цифрах, прокрутка ленты.
    focus_line: Option<u64>,
    pad: String,
    tape_scroll: ScrollHandle,
    /// Витрины: категории, выбранная категория (None — все), плитки, номер последнего чтения.
    categories: Vec<Category>,
    category: Option<i64>,
    shelf: Vec<Product>,
    shelf_turn: u64,
    /// Как нарисован экран продажи: витрина при смене оформления перечитывает плитки.
    drawn: SaleLayout,
    _subs: Vec<Subscription>,
}

impl SaleView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let scan = cx.new(|cx| InputState::new(window, cx).clean_on_escape());
        let opening = cx.new(|cx| InputState::new(window, cx));
        let mut subs = vec![cx.subscribe_in(&scan, window, |this, _, event: &InputEvent, window, cx| match event {
            InputEvent::PressEnter { .. } => this.on_enter(window, cx),
            InputEvent::Change => this.on_typed(window, cx),
            InputEvent::Blur => {
                this.hits_shown = false;
                cx.notify();
            }
            InputEvent::Focus => {}
        })];
        subs.push(cx.subscribe_in(&opening, window, |this, _, event: &InputEvent, window, cx| {
            if let InputEvent::PressEnter { .. } = event {
                this.open_shift(window, cx);
            }
        }));
        // Новое оформление может менять раскладку экрана продажи: чек остаётся, витрина читает плитки.
        subs.push(cx.observe_global_in::<Look>(window, |this, window, cx| this.look_changed(window, cx)));
        let lookups = Self::start_lookups(window, cx);
        Self {
            scan,
            hits: Vec::new(),
            hits_shown: false,
            active: 0,
            turn: 0,
            typed: 0,
            hits_scroll: ScrollHandle::new(),
            lines: Vec::new(),
            next_line: 1,
            discount: 0,
            list: UniformListScrollHandle::new(),
            pulse: None,
            pulses: 0,
            pressed: false,
            opening,
            opening_busy: false,
            lookups,
            pay_way: Way::Cash,
            focus_line: None,
            pad: String::new(),
            tape_scroll: ScrollHandle::new(),
            categories: Vec::new(),
            category: None,
            shelf: Vec::new(),
            shelf_turn: 0,
            drawn: Look::get(cx).skin.sale(),
            _subs: subs,
        }
    }

    /// Оформление сменили (в настройках): витрине нужны категории и плитки.
    fn look_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let layout = Look::get(cx).skin.sale();
        if layout != self.drawn {
            self.drawn = layout;
            self.pad.clear();
            if layout == SaleLayout::Showcase {
                self.load_shelf(window, cx);
            }
            cx.notify();
        }
    }

    /// Поток, который ищет отсканированное по порядку: быстрый сканер может прочитать следующий
    /// товар раньше, чем пришёл ответ на предыдущий, а в чек они должны лечь в том же порядке.
    fn start_lookups(window: &mut Window, cx: &mut Context<Self>) -> std::sync::mpsc::Sender<(String, Option<i64>)> {
        let (ask, asked) = std::sync::mpsc::channel::<(String, Option<i64>)>();
        let (answer, mut answers) = futures::channel::mpsc::unbounded();
        let kassa = bridge::kassa(cx);
        std::thread::Builder::new()
            .name("scan".into())
            .spawn(move || {
                for (text, amount) in asked {
                    let looked = match kassa.scan(&num::fix_layout(&text)) {
                        Ok(Some(found)) => Looked::Found(found),
                        Ok(None) => match kassa.search(&text) {
                            Ok(similar) => Looked::Similar(similar),
                            Err(problem) => Looked::Failed(problem),
                        },
                        Err(problem) => Looked::Failed(problem),
                    };
                    if answer.unbounded_send((text, amount, looked)).is_err() {
                        return;
                    }
                }
            })
            .expect("поток сканера");
        cx.spawn_in(window, async move |this, cx| {
            use futures::StreamExt as _;
            while let Some((text, amount, looked)) = answers.next().await {
                if this.update_in(cx, |this, window, cx| this.looked(text, amount, looked, window, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        ask
    }

    // ------------------------------------------------------------------ экран показан

    /// Вкладка «Касса» открыта: курсор в сканер, а без смены — в сумму открытия.
    pub fn shown(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let status = Status::get(cx).clone();
        if status.shift.is_none() {
            let cash = num::field(status.last_cash);
            self.opening.update(cx, |input, cx| {
                input.set_value(cash, window, cx);
                input.focus(window, cx);
                input.select_all(window, cx);
            });
        } else {
            self.reset_scan(window, cx);
            self.focus_scan(window, cx);
            if Look::get(cx).skin.sale() == SaleLayout::Showcase {
                self.load_shelf(window, cx);
            }
        }
        cx.notify();
    }

    pub fn focus_scan(&self, window: &mut Window, cx: &mut App) {
        if Status::get(cx).shift.is_some() {
            self.scan.update(cx, |scan, cx| scan.focus(window, cx));
        } else {
            self.opening.update(cx, |input, cx| input.focus(window, cx));
        }
    }

    /// Курсор не в поле, а сканер уже печатает: первый знак не должен потеряться.
    pub fn catch_key(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if Status::get(cx).shift.is_none() {
            return false;
        }
        let scan = self.scan.read(cx).focus_handle(cx);
        let editing = scan.is_focused(window) || self.lines.iter().any(|l| l.input.read(cx).focus_handle(cx).is_focused(window));
        if editing {
            return false;
        }
        let value = format!("{}{text}", self.scan.read(cx).value());
        self.scan.update(cx, |scan, cx| {
            scan.set_value(value, window, cx);
            scan.focus(window, cx);
        });
        self.on_typed(window, cx);
        true
    }

    /// Чек пуст: обновление может закрыть экран (начатый чек оно не прерывает).
    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    /// Чек пуст (сервер сменили или вышли): с прежнего каталога в новый он не переходит.
    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.lines.clear();
        self.discount = 0;
        self.pulse = None;
        self.focus_line = None;
        self.pad.clear();
        cx.notify();
    }

    // ------------------------------------------------------------------ смена

    fn open_shift(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.opening_busy {
            return;
        }
        let typed = self.opening.read(cx).value().to_string();
        let cash = if typed.is_empty() { "0".to_string() } else { typed };
        self.opening_busy = true;
        cx.notify();
        bridge::run(
            window,
            cx,
            move |kassa| kassa.open_shift(&cash),
            |this, result, window, cx| {
                this.opening_busy = false;
                match result {
                    Ok(_) => shell::refresh_then(window, cx, |app, window, cx| app.show_home(window, cx)),
                    Err(problem) => toast::fail(problem, cx),
                }
                cx.notify();
            },
        );
    }

    fn ask_shift_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.lines.is_empty() {
            return toast::fail(t!("Сначала пробейте или очистите чек"), cx);
        }
        let sale = cx.entity().downgrade();
        bridge::run(
            window,
            cx,
            |kassa| kassa.status(),
            move |_, status, window, cx| {
                let status = match status.and_then(Status::read) {
                    Ok(status) => status,
                    Err(problem) => return toast::fail(problem, cx),
                };
                let Some(shift) = status.shift.clone() else {
                    // Смену уже закрыли: экран покажет открытие.
                    return shell::refresh(window, cx);
                };
                cx.set_global(status);
                let form = cx.new(|cx| ShiftClose::new(shift, window, cx));
                let focus = form.read(cx).field.read(cx).focus_handle(cx);
                let (locked, ok, closed) = (form.downgrade(), form.downgrade(), sale.clone());
                ui::open(
                    window,
                    cx,
                    form,
                    ui::Modal { width: 480., focus: Some(focus) },
                    move |cx| locked.upgrade().is_some_and(|f| f.read(cx).busy),
                    move |window, cx| {
                        ok.update(cx, |form, cx| form.submit(window, cx)).ok();
                        false
                    },
                    move |window, cx| {
                        closed.update(cx, |sale, cx| sale.focus_scan(window, cx)).ok();
                    },
                );
            },
        );
    }

    // ------------------------------------------------------------------ сканер и подсказки

    fn reset_scan(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.scan.update(cx, |scan, cx| scan.set_value("", window, cx));
        self.hits.clear();
        self.turn += 1;
        self.typed += 1;
        self.hits_shown = false;
    }

    fn on_typed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.typed += 1;
        let typed = self.typed;
        if self.scan.read(cx).value().trim().is_empty() {
            self.hits.clear();
            self.hits_shown = false;
            cx.notify();
            return;
        }
        cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(120)).await;
            this.update_in(cx, |this, window, cx| {
                if this.typed == typed {
                    this.load(window, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// Подсказки по тому, что набрано (load() в app.js).
    fn load(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.turn += 1;
        let mine = self.turn;
        let (_, text) = num::split_scan(&self.scan.read(cx).value());
        if text.is_empty() {
            self.hits.clear();
            self.hits_shown = false;
            cx.notify();
            return;
        }
        bridge::run(
            window,
            cx,
            move |kassa| kassa.search(&text),
            move |this, found, _, cx| {
                if mine != this.turn {
                    return;
                }
                match found {
                    Ok(found) => {
                        this.hits = found;
                        this.active = 0;
                        this.hits_shown = true;
                        this.hits_scroll.scroll_to_item(0);
                    }
                    Err(problem) => toast::fail(problem, cx),
                }
                cx.notify();
            },
        );
    }

    fn move_hit(&mut self, down: bool, cx: &mut Context<Self>) -> bool {
        if !self.hits_shown || self.hits.is_empty() {
            return false;
        }
        let n = self.hits.len();
        self.active = if down { (self.active + 1) % n } else { (self.active + n - 1) % n };
        self.hits_scroll.scroll_to_item(self.active);
        cx.notify();
        true
    }

    /// Выбор из подсказок: множитель «3*» из строки сохраняется.
    fn take(&mut self, product: Product, window: &mut Window, cx: &mut Context<Self>) {
        let (amount, _) = num::split_scan(&self.scan.read(cx).value());
        self.reset_scan(window, cx);
        self.add(product, String::new(), amount, window, cx);
        self.focus_scan(window, cx);
    }

    fn on_enter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.commit_all(window, cx);
        let (amount, text) = num::split_scan(&self.scan.read(cx).value());
        if text.is_empty() {
            return;
        }
        if self.hits_shown
            && self.active > 0
            && let Some(chosen) = self.hits.get(self.active).cloned()
        {
            return self.take(chosen, window, cx);
        }
        // Сканер может прочитать следующий товар раньше, чем придёт ответ, поэтому поле чистим сразу.
        self.reset_scan(window, cx);
        cx.notify();
        let _ = self.lookups.send((text, amount));
    }

    fn looked(&mut self, text: String, amount: Option<i64>, looked: Looked, window: &mut Window, cx: &mut Context<Self>) {
        match looked {
            Looked::Found(found) => self.add(found.product, found.mark, amount, window, cx),
            Looked::Similar(mut similar) if similar.len() == 1 => self.add(similar.remove(0), String::new(), amount, window, cx),
            Looked::Similar(similar) if similar.is_empty() => toast::fail(t!("Не найдено: {text}", text = text), cx),
            Looked::Similar(similar) => {
                if self.scan.read(cx).value().is_empty() {
                    self.scan.update(cx, |scan, cx| scan.set_value(text, window, cx));
                    // set_value не считается вводом: отложенный поиск не должен заменить этот список.
                    self.typed += 1;
                    self.turn += 1;
                    self.hits = similar;
                    self.active = 0;
                    self.hits_shown = true;
                    self.hits_scroll.scroll_to_item(0);
                }
            }
            Looked::Failed(problem) => toast::fail(problem, cx),
        }
        cx.notify();
    }

    // ------------------------------------------------------------------ чек

    fn gross(&self) -> i64 {
        self.lines.iter().map(|l| num::line_total(l.product.price, l.qty)).sum()
    }

    fn total(&self) -> i64 {
        (self.gross() - self.discount).max(0)
    }

    /// Скидка не больше суммы чека, пустой чек без скидки (drawCart в app.js).
    fn settle_discount(&mut self) {
        self.discount = if self.lines.is_empty() { 0 } else { self.discount.min(self.gross()) };
    }

    fn touched(&mut self, id: u64) {
        self.pulses += 1;
        self.pulse = Some((id, self.pulses, Instant::now()));
        // «Лента» показывает крупно последний тронутый товар.
        self.focus_line = Some(id);
        if let Some(ix) = self.lines.iter().position(|l| l.id == id) {
            self.list.scroll_to_item(ix, ScrollStrategy::Center);
            // Первый ребёнок ленты — шапка с магазином.
            self.tape_scroll.scroll_to_item(ix + 1);
        }
    }

    /// addToCart в app.js: товар с маркировкой — отдельной строкой на каждый код,
    /// остальные складываются в одну строку.
    fn add(&mut self, product: Product, mark: String, amount: Option<i64>, window: &mut Window, cx: &mut Context<Self>) {
        let amount = amount.unwrap_or(1000);
        if product.is_marked {
            if mark.is_empty() {
                return toast::fail(t!("«{name}»: отсканируйте квадратный код маркировки", name = product.name), cx);
            }
            if self.lines.iter().any(|l| l.mark == mark) {
                return toast::fail(t!("Этот код маркировки уже в чеке"), cx);
            }
            let id = self.push_line(product, 1000, mark, window, cx);
            self.touched(id);
        } else if let Some(line) = self.lines.iter_mut().find(|l| l.product.id == product.id) {
            line.qty += amount;
            let (id, text) = (line.id, num::qty(line.qty));
            line.input.update(cx, |input, cx| input.set_value(text, window, cx));
            self.touched(id);
        } else {
            let id = self.push_line(product, amount, String::new(), window, cx);
            self.touched(id);
        }
        self.settle_discount();
        cx.notify();
    }

    fn push_line(&mut self, product: Product, qty: i64, mark: String, window: &mut Window, cx: &mut Context<Self>) -> u64 {
        let id = self.next_line;
        self.next_line += 1;
        let marked = !mark.is_empty();
        let input = cx.new(|cx| {
            let mut input = InputState::new(window, cx).default_value(num::qty(qty));
            if marked {
                input.set_disabled(true, cx);
            }
            input
        });
        let sub = cx.subscribe_in(&input, window, move |this, input, event: &InputEvent, window, cx| match event {
            InputEvent::Focus => input.update(cx, |input, cx| input.select_all(window, cx)),
            InputEvent::Blur => this.commit_qty(id, window, cx),
            InputEvent::PressEnter { .. } => {
                this.commit_qty(id, window, cx);
                this.focus_scan(window, cx);
            }
            InputEvent::Change => {}
        });
        self.lines.push(Line { id, product, qty, mark, input, _sub: sub });
        id
    }

    /// Новое количество из поля строки (onchange в app.js): проверка и пересчёт.
    fn commit_qty(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(line) = self.lines.iter_mut().find(|l| l.id == id) else { return };
        let text = line.input.read(cx).value().to_string();
        if text == num::qty(line.qty) {
            return;
        }
        match num::checked_qty(&text, line.product.whole) {
            Some(value) => line.qty = value,
            None => toast::fail(
                if line.product.whole {
                    t!("Нужно целое число больше нуля")
                } else {
                    t!("Нужно число больше нуля")
                },
                cx,
            ),
        }
        let shown = num::qty(line.qty);
        line.input.update(cx, |input, cx| input.set_value(shown, window, cx));
        self.touched(id);
        self.settle_discount();
        cx.notify();
    }

    /// Количество, набранное в строке, принимается и без ухода из поля (Enter, Esc, оплата,
    /// следующий скан): события фокуса приходят не всегда (например, окно неактивно).
    fn commit_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ids: Vec<u64> = self.lines.iter().map(|l| l.id).collect();
        for id in ids {
            self.commit_qty(id, window, cx);
        }
    }

    /// − и + у строки: количество на шаг, набранное в поле принимается до этого. Маркированный товар
    /// не меняется (кнопки недоступны).
    fn step(&mut self, id: u64, sign: i64, window: &mut Window, cx: &mut Context<Self>) {
        self.commit_all(window, cx);
        let Some(line) = self.lines.iter().find(|l| l.id == id) else { return };
        if !line.mark.is_empty() {
            return;
        }
        let qty = num::step(line.qty, line.product.whole, sign);
        self.set_qty(id, qty, window, cx);
    }

    /// Новое количество строки (−/+, цифры «Ленты», окно «Количество» у витрины).
    fn set_qty(&mut self, id: u64, qty: i64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(line) = self.lines.iter_mut().find(|l| l.id == id) else { return };
        line.qty = qty;
        let text = num::qty(qty);
        line.input.update(cx, |input, cx| input.set_value(text, window, cx));
        self.pad.clear();
        self.touched(id);
        self.settle_discount();
        cx.notify();
    }

    fn remove(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        self.lines.retain(|l| l.id != id);
        if self.focus_line == Some(id) {
            self.focus_line = None;
        }
        self.settle_discount();
        self.focus_scan(window, cx);
        cx.notify();
    }

    fn clear_cart(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.clear(cx);
        self.focus_scan(window, cx);
    }

    fn cart(&self, way: num::Amounts, due: i64) -> Cart {
        Cart {
            lines: self.lines.iter().map(|l| CartLine { product: l.product.id, qty: l.qty, mark: l.mark.clone() }).collect(),
            discount: self.discount,
            card: way.card,
            given: way.given,
            expected_total: due,
        }
    }

    /// Цена могла обновиться, пока чек был открыт: показываем кассиру новые цены (updatePrices).
    fn update_prices(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let names: Vec<String> = self.lines.iter().map(|l| l.product.name.clone()).collect();
        bridge::run(
            window,
            cx,
            move |kassa| names.iter().filter_map(|name| kassa.search(name).ok()).flatten().collect::<Vec<Product>>(),
            |this, found, _, cx| {
                for line in &mut this.lines {
                    if let Some(product) = found.iter().find(|p| p.id == line.product.id) {
                        line.product = product.clone();
                    }
                }
                this.settle_discount();
                cx.notify();
            },
        );
    }

    // ------------------------------------------------------------------ скидка и оплата

    fn ask_discount(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.commit_all(window, cx);
        if !self.lines.is_empty() {
            self.open_discount(window, cx);
        }
    }

    pub fn ask_payment(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.lines.is_empty() || window.has_active_dialog(cx) {
            return;
        }
        self.commit_all(window, cx);
        self.press_pay_button(cx);
        let due = self.total();
        let sale = cx.entity().downgrade();
        let way = self.pay_way;
        let form = cx.new(|cx| PaymentForm::new(due, way, sale.clone(), window, cx));
        // Курсор как в app.js: наличные — в «Получено», вместе — в «Картой», карта — на «Пробить чек».
        let focus = match way {
            Way::Cash => form.read(cx).cash.read(cx).focus_handle(cx),
            Way::Mixed => form.read(cx).card.read(cx).focus_handle(cx),
            Way::Card => form.read(cx).submit_focus.clone(),
        };
        let (locked, ok, closed) = (form.downgrade(), form.downgrade(), sale);
        ui::open(
            window,
            cx,
            form,
            ui::Modal { width: 480., focus: Some(focus) },
            move |cx| locked.upgrade().is_some_and(|f| f.read(cx).busy),
            move |window, cx| {
                ok.update(cx, |form, cx| form.submit(window, cx)).ok();
                false
            },
            move |window, cx| {
                closed.update(cx, |sale, cx| sale.focus_scan(window, cx)).ok();
            },
        );
    }

    /// Продажа прошла: чек пуст, окно итога (showDone), состояние кассы перечитывается.
    fn sold(&mut self, sold: Sold, window: &mut Window, cx: &mut Context<Self>) {
        self.clear(cx);
        self.pay_way = Way::Cash;
        shell::refresh(window, cx);
        // Остатки на плитках витрины после продажи другие.
        if Look::get(cx).skin.sale() == SaleLayout::Showcase {
            self.load_shelf(window, cx);
        }
        show_done(sold, window, cx);
    }

    /// Открыть оплату сразу нужным способом (кнопки «Наличными», «Картой», «Вместе» у «Ленты»).
    fn pay_with(&mut self, way: Way, window: &mut Window, cx: &mut Context<Self>) {
        self.pay_way = way;
        self.ask_payment(window, cx);
    }

    /// F9 «нажимает» кнопку: пружина PRESS вниз и обратно.
    fn press_pay_button(&mut self, cx: &mut Context<Self>) {
        self.pressed = true;
        cx.notify();
        cx.spawn(async |this, cx| {
            cx.background_executor().timer(Duration::from_millis(110)).await;
            this.update(cx, |this, cx| {
                this.pressed = false;
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    // ------------------------------------------------------------------ вид

    /// Строки чека (uniform_list, drawCart в app.js): у Ombor таблица с полем количества и «Убрать», у
    /// Бумаги та же таблица с − и + и значком ×, у остальных оформлений строки списком (looks.css,
    /// «Раскладка оформлений»).
    fn render_rows(&mut self, range: Range<usize>, _: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let p = *look::colors(cx);
        let last = self.lines.len().saturating_sub(1);
        range
            .filter_map(|ix| self.lines.get(ix).map(|line| (ix, line)))
            .map(|(ix, line)| {
                if !p.skin.steppers() {
                    self.table_row(line, &p, cx)
                } else if !p.skin.listed() {
                    self.paper_row(line, &p, cx)
                } else {
                    self.list_row(line, ix == last, &p, cx)
                }
            })
            .collect()
    }

    /// Новая строка или новое количество вспыхивает и гаснет по пружине SMOOTH (поверх своей заливки).
    fn flash<E: Styled + IntoElement + 'static>(&self, id: u64, el: E, base: Option<Hsla>, p: &look::Palette) -> AnyElement {
        let flash = p.row_flash;
        match self.pulse {
            Some((pulse, n, at)) if pulse == id && at.elapsed() < Duration::from_millis(1500) => {
                let (duration, ease) = look::spring_easing(look::SMOOTH);
                el.with_animation(("pulse", n), Animation::new(duration * 2).with_easing(ease), move |el, t| {
                    let glow = flash.opacity((1.0 - t).clamp(0., 1.));
                    el.bg(base.map_or(glow, |base| base.blend(glow)))
                })
                .into_any_element()
            }
            _ => el.into_any_element(),
        }
    }

    /// Название и пометки под ним: «По учёту осталось …», «Маркировка отсканирована».
    fn line_notes(line: &Line, p: &look::Palette) -> impl Iterator<Item = Div> {
        let product = &line.product;
        let short = (product.stock < line.qty).then(|| {
            div()
                .text_xs()
                .text_color(p.error)
                .child(t!("По учёту осталось {qty}", qty = num::with_unit(product.stock, &product.unit)))
        });
        let marked = (!line.mark.is_empty()).then(|| div().text_xs().text_color(p.muted).child(t!("Маркировка отсканирована")));
        short.into_iter().chain(marked)
    }

    /// Поле количества строки. Esc принимает набранное и возвращает курсор в сканер.
    fn qty_field(&self, line: &Line, width: f32, cx: &mut Context<Self>) -> Div {
        let id = line.id;
        div().w(px(width)).flex_none().capture_action(cx.listener(move |this, _: &Escape, window, cx| {
            this.commit_qty(id, window, cx);
            this.focus_scan(window, cx);
            cx.stop_propagation();
        }))
    }

    /// Ombor: таблица — название, цена, поле количества и единица, сумма, «Убрать».
    fn table_row(&self, line: &Line, p: &look::Palette, cx: &mut Context<Self>) -> AnyElement {
        let product = &line.product;
        let id = line.id;
        let name =
            v_flex().flex_1().min_w_0().child(div().truncate().child(product.name.clone())).children(Self::line_notes(line, p));
        let row = h_flex()
            .id(("line", id))
            .w_full()
            .h(px(ROW_H))
            .px_3()
            .gap_3()
            .items_center()
            .border_b_1()
            .border_color(p.row_rule)
            .child(name)
            .child(div().w(px(110.)).text_right().child(num::money(product.price)))
            .child(
                h_flex()
                    .w(px(170.))
                    .gap_2()
                    .justify_end()
                    .child(
                        self.qty_field(line, 96., cx).child(
                            look::input(Input::new(&line.input), cx)
                                .id(("qty", id))
                                .aria_label(t!("Количество: {name}", name = product.name)),
                        ),
                    )
                    .child(div().w(px(48.)).text_color(p.muted).child(kassa::i18n::unit(&product.unit))),
            )
            .child(div().w(px(130.)).text_right().child(num::money(num::line_total(product.price, line.qty))))
            .child(
                div().w(px(REMOVE_W)).flex().justify_end().child(
                    Button::new(("remove", id))
                        // Обычная кнопка, как .btn.small.remove: у outline тёмная тема заливает фон цветом рамки.
                        .small()
                        .label(t!("Убрать"))
                        .on_click(cx.listener(move |this, _, window, cx| this.remove(id, window, cx))),
                ),
            );
        self.flash(id, row, None, p)
    }

    /// Бумага: та же таблица, но − и + у количества и «Убрать» значком.
    fn paper_row(&self, line: &Line, p: &look::Palette, cx: &mut Context<Self>) -> AnyElement {
        let product = &line.product;
        let id = line.id;
        let name =
            v_flex().flex_1().min_w_0().child(div().truncate().child(product.name.clone())).children(Self::line_notes(line, p));
        let row = h_flex()
            .id(("line", id))
            .w_full()
            .h(px(ROW_H))
            .px_3()
            .gap_3()
            .items_center()
            .border_b_1()
            .border_color(p.row_rule)
            .child(name)
            .child(div().w(px(110.)).text_right().child(num::money(product.price)))
            .child(
                h_flex()
                    .w(px(PAPER_QTY_W))
                    .gap_1()
                    .justify_center()
                    .child(self.stepper(line, p, cx))
                    .child(div().w(px(36.)).text_color(p.muted).child(kassa::i18n::unit(&product.unit))),
            )
            .child(div().w(px(130.)).text_right().child(num::money(num::line_total(product.price, line.qty))))
            .child(div().w(px(40.)).flex().justify_end().child(self.remove_icon(line, p, cx)));
        self.flash(id, row, None, p)
    }

    /// Строка списком (все оформления, кроме Ombor и Бумаги): [плитка] название и цена за единицу
    /// под ним, − количество +, сумма, ×. Графит и Мята — карточками, у Графита последняя строка
    /// подсвечена; Короб — пунктир снизу.
    fn list_row(&self, line: &Line, last: bool, p: &look::Palette, cx: &mut Context<Self>) -> AnyElement {
        let product = &line.product;
        let id = line.id;
        let name = v_flex()
            .flex_1()
            .min_w_0()
            .child(div().truncate().text_size(px(16.8)).line_height(px(21.)).font_medium().child(product.name.clone()))
            .child(div().truncate().text_size(px(13.)).text_color(p.muted).child(per_unit(product)))
            .children(Self::line_notes(line, p));
        let row = h_flex()
            .id(("line", id))
            .w_full()
            .h(px(LIST_ROW_H))
            .pl(px(14.))
            .pr(px(8.))
            .gap(px(12.))
            .items_center()
            .children(line_tile(&product.name, p))
            .child(name)
            .child(self.stepper(line, p, cx))
            .child(
                div()
                    .w(px(110.))
                    .flex_none()
                    .text_right()
                    .text_size(px(17.6))
                    .font_semibold()
                    .child(num::money(num::line_total(product.price, line.qty))),
            )
            .child(self.remove_icon(line, p, cx));
        match p.skin {
            Skin::Graphite => {
                let fill = if last { p.paper_3 } else { p.surface };
                let card = row.rounded(px(14.)).bg(fill);
                div().w_full().h(px(LIST_ROW_H + 8.)).pb(px(8.)).child(self.flash(id, card, Some(fill), p)).into_any_element()
            }
            Skin::Mint => {
                let card = row.rounded(px(18.)).bg(p.surface).shadow(vec![
                    look::shadow(hsla(222. / 360., 0.47, 0.11, 0.04), 0., 1., 2., 0., false),
                    look::shadow(hsla(161. / 360., 0.94, 0.30, 0.06), 0., 4., 14., 0., false),
                ]);
                div()
                    .w_full()
                    .h(px(LIST_ROW_H + 10.))
                    .pb(px(10.))
                    .child(self.flash(id, card, Some(p.surface), p))
                    .into_any_element()
            }
            Skin::Box => self.flash(id, row.border_b(px(1.5)).border_dashed().border_color(p.rule_2), None, p),
            _ => self.flash(id, row.border_b_1().border_color(p.row_rule), None, p),
        }
    }

    /// − количество + (.stepper): у каждого оформления свои кнопки — круглые, квадратные, в капсуле,
    /// одним брусом у Короба. У маркированного товара кнопки недоступны.
    fn stepper(&self, line: &Line, p: &look::Palette, cx: &mut Context<Self>) -> Div {
        let skin = p.skin;
        let id = line.id;
        let name = &line.product.name;
        // Поле количества: у Бумаги, Графита, Полночи и Риштана в рамке, у остальных — просто число.
        let framed = matches!(skin, Skin::Paper | Skin::Graphite | Skin::Midnight | Skin::Rishtan);
        let input = Input::new(&line.input).id(("qty", id)).aria_label(t!("Количество: {name}", name = name)).text_center();
        let input = if framed {
            look::input(input, cx).h(px(if skin == Skin::Paper { 36. } else { 40. }))
        } else {
            input.appearance(false).when(skin == Skin::Business, |input| input.font_extrabold())
        };
        let field = self.qty_field(line, 58., cx).child(input);
        // Короб: число между кнопками в чёрных стенках.
        let field =
            if skin == Skin::Box { field.h(px(36.)).flex().items_center().border_x_2().border_color(p.ink) } else { field };
        let track = h_flex().flex_none().items_center().gap(px(2.));
        let track = match skin {
            Skin::Dusk => track.p(px(3.)).rounded_full().bg(p.ink.opacity(0.07)).shadow(vec![look::shadow(
                p.ink.opacity(0.1),
                0.,
                0.,
                0.,
                1.,
                true,
            )]),
            Skin::Mint => track.p(px(4.)).rounded_full().bg(p.paper_2),
            Skin::Box => track.gap_0().border_2().border_color(p.ink).rounded(px(6.)).overflow_hidden(),
            Skin::Ice => track.p(px(3.)).rounded_full().bg(p.surface.opacity(0.6)).shadow(vec![
                look::shadow(hsla(0., 0., 1., 0.6), 0., 1., 0., 0., true),
                look::shadow(hsla(219. / 360., 0.26, 0.15, 0.08), 0., 4., 14., 0., false),
            ]),
            Skin::Business => track.p(px(3.)).border_1().border_color(p.rule).rounded(px(12.)).bg(p.surface),
            _ => track,
        };
        track.child(self.step_button(id, -1, name, !line.mark.is_empty(), p, cx)).child(field).child(self.step_button(
            id,
            1,
            name,
            !line.mark.is_empty(),
            p,
            cx,
        ))
    }

    fn step_button(&self, id: u64, sign: i64, name: &str, off: bool, p: &look::Palette, cx: &mut Context<Self>) -> Stateful<Div> {
        let (key, label, glyph) = if sign < 0 {
            ("less", t!("Меньше: {name}", name = name), "−")
        } else {
            ("more", t!("Больше: {name}", name = name), "+")
        };
        let hover = p.paper_3;
        let el = div()
            .id((key, id))
            .role(Role::Button)
            .aria_label(label)
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(18.4))
            .line_height(px(18.4))
            .text_color(p.ink)
            .child(glyph);
        let el = match p.skin {
            Skin::Graphite => el.size(px(40.)).rounded_full().bg(p.paper_3).text_size(px(20.)),
            Skin::Dusk => el.size(px(34.)).rounded_full().hover(|el| el.bg(p.ink.opacity(0.08))),
            Skin::Ice => el.size(px(36.)).rounded_full().hover(|el| el.bg(p.ink.opacity(0.06))),
            Skin::Midnight => el.size(px(44.)).rounded(px(10.)).bg(p.paper_3).font_bold(),
            Skin::Mint => el
                .size(px(38.))
                .rounded_full()
                .bg(p.surface)
                .text_color(p.accent_2)
                .font_bold()
                .shadow(vec![look::shadow(hsla(222. / 360., 0.47, 0.11, 0.1), 0., 1., 3., 0., false)]),
            Skin::Rishtan => el
                .size(px(40.))
                .rounded_full()
                .border(px(1.5))
                .border_color(p.rule_2)
                .bg(p.surface)
                .text_color(p.accent_2)
                .hover(|el| el.bg(hover)),
            Skin::Box => el.size(px(36.)).bg(p.surface).hover(|el| el.bg(hover)),
            Skin::Business => el.size(px(36.)).rounded(px(9.)).bg(p.paper_2).hover(|el| el.bg(hover)),
            _ => {
                el.size(px(36.)).rounded(p.radius_input).border_1().border_color(p.rule_2).bg(p.surface).hover(|el| el.bg(hover))
            }
        };
        if off {
            return el.opacity(0.4);
        }
        el.cursor_pointer().on_click(cx.listener(move |this, _, window, cx| {
            this.step(id, sign, window, cx);
            this.focus_scan(window, cx);
        }))
    }

    /// «Убрать» значком × (подпись — для экранного диктора: «Убрать {name}»).
    fn remove_icon(&self, line: &Line, p: &look::Palette, cx: &mut Context<Self>) -> Stateful<Div> {
        let id = line.id;
        let (size, radius, fill, color) = match p.skin {
            Skin::Midnight => (44., px(10.), Some(p.tint_error), p.error),
            Skin::Dusk => (40., px(20.), Some(p.ink.opacity(0.06)), p.muted),
            Skin::Mint | Skin::Business => (40., p.radius_input, None, p.error),
            Skin::Box => (40., p.radius_input, None, p.accent_2),
            _ => (40., p.radius_input, None, p.muted),
        };
        div()
            .id(("remove", id))
            .role(Role::Button)
            .aria_label(t!("Убрать {name}", name = line.product.name))
            .flex_none()
            .size(px(size))
            .rounded(radius)
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .when_some(fill, |el, fill| el.bg(fill))
            .when(fill.is_none(), |el| el.hover(|el| el.bg(p.ink.opacity(0.06))))
            .child(svg().path(icons::REMOVE).size(px(20.)).text_color(color))
            .on_click(cx.listener(move |this, _, window, cx| this.remove(id, window, cx)))
    }

    fn render_cart(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = *look::colors(cx);
        if self.lines.is_empty() {
            return v_flex()
                .size_full()
                .p_8()
                .gap_2()
                .text_color(p.muted)
                .child(div().text_lg().child(t!("Чек пуст. Отсканируйте первый товар.")))
                .child(t!("Чтобы пробить несколько штук, введите 3* и отсканируйте."))
                .into_any_element();
        }
        // Шапка таблицы только у Ombor и Бумаги; у остальных строки списком.
        let header = match p.skin {
            _ if p.skin.listed() => None,
            Skin::Ombor => Some(
                ui::head(cx)
                    .h(px(37.))
                    .child(div().flex_1().child(t!("Товар")))
                    .child(div().w(px(110.)).text_right().child(t!("Цена")))
                    .child(div().w(px(170.)).text_right().child(t!("Количество")))
                    .child(div().w(px(130.)).text_right().child(t!("Сумма")))
                    .child(div().w(px(REMOVE_W))),
            ),
            Skin::Paper => Some(
                ui::head(cx)
                    .h(px(37.))
                    .child(div().flex_1().child(t!("Товар")))
                    .child(div().w(px(110.)).text_right().child(t!("Цена")))
                    .child(div().w(px(PAPER_QTY_W)).text_center().child(t!("Количество")))
                    .child(div().w(px(130.)).text_right().child(t!("Сумма")))
                    .child(div().w(px(40.))),
            ),
            _ => None,
        };
        v_flex()
            .size_full()
            .children(header)
            .child(
                uniform_list("cart", self.lines.len(), cx.processor(Self::render_rows))
                    .track_scroll(&self.list)
                    .flex_1()
                    .min_h_0(),
            )
            .into_any_element()
    }

    fn render_hits(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (danger, muted, active_bg) = (theme.danger, theme.muted_foreground, look::colors(cx).hits_on);
        let radius = look::colors(cx).radius_input;
        let items: Vec<AnyElement> = if self.hits.is_empty() {
            vec![div().p_3().text_color(muted).child(t!("Такого товара нет")).into_any_element()]
        } else {
            self.hits
                .iter()
                .enumerate()
                .map(|(ix, p)| {
                    let product = p.clone();
                    h_flex()
                        .id(("hit", ix))
                        .gap_4()
                        .p_3()
                        .rounded(radius)
                        .cursor_pointer()
                        .when(ix == self.active, |el| el.bg(active_bg))
                        .hover(|el| el.bg(active_bg))
                        .child(div().flex_1().min_w_0().truncate().child(p.name.clone()))
                        .child(
                            div()
                                .w(px(110.))
                                .text_right()
                                .text_color(if p.stock <= 0 { danger } else { muted })
                                .child(num::with_unit(p.stock, &p.unit)),
                        )
                        .child(div().w(px(130.)).text_right().child(num::money(p.price)))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.take(product.clone(), window, cx);
                            }),
                        )
                        .into_any_element()
                })
                .collect()
        };
        // Список поверх чека: непрозрачный (--color-surface), иначе сквозь него читаются строки чека.
        let solid = look::colors(cx).surface;
        deferred(
            look::glass(div().absolute().top(px(58.)).left_0().right_0(), Glass::Overlay, px(14.), cx)
                .bg(solid)
                .p_1()
                .child(div().id("hits").max_h(px(420.)).overflow_y_scroll().track_scroll(&self.hits_scroll).children(items)),
        )
        .with_priority(1)
    }

    /// Большая кнопка «Оплата F9» (.btn.primary.huge): коралловый акцент с тёмным текстом в обеих
    /// темах, нажатие на пружине PRESS. way: сразу этим способом («Наличными F9» у «Ленты»).
    fn pay_button(&self, label: String, way: Option<Way>, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *look::colors(cx);
        let enabled = !self.lines.is_empty();
        let face = div()
            .size_full()
            .rounded(p.radius_input)
            .flex()
            .items_center()
            .justify_center()
            .gap_2()
            .bg(p.accent)
            .text_color(p.accent_ink)
            .when(enabled, |el| el.shadow(look::primary_shadow(&p)).hover(|el| el.bg(p.accent.mix_oklab(p.accent_ink, 0.88))))
            .when(!enabled, |el| el.opacity(0.55))
            .child(div().text_size(px(19.2)).font_medium().child(label))
            .child(div().text_size(px(19.2)).opacity(0.7).child("F9"));
        div()
            .id("pay")
            .h(px(64.))
            .w_full()
            .when(enabled, |el| {
                el.cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.pressed = true;
                            cx.notify();
                        }),
                    )
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.pressed = false;
                            cx.notify();
                        }),
                    )
                    .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                        if !hovered && this.pressed {
                            this.pressed = false;
                            cx.notify();
                        }
                    }))
                    .on_click(cx.listener(move |this, _, window, cx| match way {
                        Some(way) => this.pay_with(way, window, cx),
                        None => this.ask_payment(window, cx),
                    }))
            })
            .child(face.with_spring("pay-press", look::spring_animation(look::PRESS).to(self.pressed), |face, phase| {
                // Трансформаций у элементов GPUI нет, поэтому «сжатие» — отступами.
                let p = phase.0;
                face.mx(px(6. * p)).my(px(4. * p))
            }))
    }

    fn render_shift_open(&self, cx: &mut Context<Self>) -> AnyElement {
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .child(
                look::glass(v_flex().w(px(440.)).gap_5().p_8(), Glass::Thick, look::colors(cx).radius_panel, cx)
                    .child(look::display(div().text_size(px(28.)).line_height(px(34.)), cx).child(t!("Смена закрыта")))
                    .child(ui::field(
                        t!("Наличных в кассе сейчас, сум"),
                        look::input(Input::new(&self.opening), cx).large().id("shift-cash"),
                        None,
                        cx,
                    ))
                    .child(
                        ui::huge("shift-open", t!("Открыть смену"), self.opening_busy, false, cx)
                            .on_click(cx.listener(|this, _, window, cx| this.open_shift(window, cx))),
                    ),
            )
            .into_any_element()
    }
}

impl Render for SaleView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(shift) = Status::get(cx).shift.clone() else {
            return self.render_shift_open(cx);
        };
        ui::placeholder(&self.scan, t!("Сканируйте товар или введите название"), window, cx);
        // Экран продажи по оформлению: чек остаётся тем же, меняется только вид.
        match look::colors(cx).skin.sale() {
            SaleLayout::Standard => self.render_standard(shift.number, cx),
            SaleLayout::Tape => self.render_tape(shift.number, cx),
            SaleLayout::Showcase => self.render_showcase(shift.number, window, cx),
        }
    }
}

impl SaleView {
    /// Поле сканера с подсказками (.finder).
    fn finder(&self, cx: &mut Context<Self>) -> Div {
        let hits = self.hits_shown.then(|| self.render_hits(cx).into_any_element());
        div()
            .relative()
            .capture_action(cx.listener(|this, _: &MoveDown, _, cx| {
                if this.move_hit(true, cx) {
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, _: &MoveUp, _, cx| {
                if this.move_hit(false, cx) {
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, _: &Escape, _, cx| {
                this.hits_shown = false;
                cx.notify();
            }))
            .child(look::field(Input::new(&self.scan).large().id("scan").aria_label(t!("Товар")), cx))
            .children(hits)
    }

    /// Обычный экран (.till в app.js): слева панель со сканером и чеком, справа итоги и оплата. У
    /// Деловой над сканером магазин и касса (.cart-head).
    fn render_standard(&mut self, shift: i64, cx: &mut Context<Self>) -> AnyElement {
        let p = *look::colors(cx);
        let gross = self.gross();
        let total = self.total();
        let cart = self.render_cart(cx);
        let pay = self.pay_button(t!("Оплата"), None, cx).into_any_element();
        let head = (p.skin == Skin::Business).then(|| {
            let status = Status::get(cx);
            h_flex()
                .items_baseline()
                .justify_between()
                .gap_3()
                .px(px(6.))
                .pt(px(2.))
                .child(div().min_w_0().truncate().text_size(px(20.)).font_extrabold().child(status.store.clone()))
                .child(div().flex_none().text_color(p.muted).child(status.device.clone()))
        });
        h_flex()
            .id("sale")
            .size_full()
            .p(px(12.))
            .gap(px(12.))
            .items_start()
            .child(
                look::glass(v_flex().flex_1().h_full().min_w_0().p_4().gap_3(), Glass::Thick, p.radius_panel, cx)
                    .children(head)
                    .child(self.finder(cx))
                    .child(div().flex_1().min_h_0().child(cart)),
            )
            .child(self.render_totals(shift, gross, total, pay, cx))
            .into_any_element()
    }

    /// Смена и «Закрыть смену» (.shift-row): наверху, подальше от «Оплаты», промахнуться нельзя. У
    /// Короба слева штрихкод. Цвета — панели, где строка стоит (кобальт Риштана, лента «Ленты»).
    fn shift_row(&self, shift: i64, t: &look::Palette, cobalt: bool, cx: &mut Context<Self>) -> Div {
        h_flex()
            .gap_3()
            .items_center()
            .when(t.skin == Skin::Box, |el| el.child(barcode(t.ink)))
            .child(div().flex_1().min_w_0().truncate().text_color(t.muted).child(t!("Смена №{number}", number = shift)))
            .child(on_panel(
                Button::new("shift-close")
                    .flex_none()
                    .h(px(32.))
                    .px_2()
                    .label(t!("Закрыть смену"))
                    .on_click(cx.listener(|this, _, window, cx| this.ask_shift_close(window, cx))),
                cobalt,
                false,
                t,
                cx,
            ))
    }

    /// Итоги и оплата справа (#totals в app.js). Сверху смена и «Закрыть смену», под чертой суммы
    /// (у Деловой — тремя карточками), «Скидка» и «Очистить чек», у Полночи и Мяты способ оплаты,
    /// внизу «Оплата». У Риштана панель кобальтовая с полосой розеток сверху, у Деловой сумма к оплате
    /// на голубой подложке (look::totals).
    fn render_totals(&self, shift: i64, gross: i64, total: i64, pay: AnyElement, cx: &mut Context<Self>) -> Div {
        let empty = self.lines.is_empty();
        let look::Totals { palette: t, cobalt, due } = look::totals(look::colors(cx));
        let amount = ui::due_in(t!("К оплате, сум"), num::money(total), t.muted, cx);
        let amount = match due {
            Some((fill, ink)) => div().p_4().rounded(px(16.)).bg(fill).text_color(ink).child(amount),
            None => amount,
        };
        let discount = if self.discount > 0 { format!("−{}", num::money(self.discount)) } else { "0".into() };
        let sums =
            vec![(t!("Позиций"), self.lines.len().to_string()), (t!("Сумма"), num::money(gross)), (t!("Скидка"), discount)];
        let sums = if t.skin == Skin::Business {
            // Деловая: три карточки — число крупно, подпись под ним; сумма шире остальных.
            let card = |(name, value): (String, String), width: Option<f32>| {
                v_flex()
                    .map(|el| match width {
                        Some(width) => el.w(px(width)).flex_none(),
                        None => el.flex_1().min_w_0(),
                    })
                    .gap_1()
                    .p(px(10.))
                    .rounded(px(14.))
                    .bg(t.surface)
                    .shadow(vec![look::shadow(t.rule, 0., 0., 0., 1., false)])
                    .child(div().truncate().text_size(px(18.4)).font_extrabold().child(value))
                    .child(div().truncate().text_sm().text_color(t.muted).child(name))
            };
            let mut sums = sums.into_iter();
            h_flex()
                .gap_2()
                .children(sums.next().map(|s| card(s, Some(84.))))
                .children(sums.next().map(|s| card(s, None)))
                .children(sums.next().map(|s| card(s, Some(84.))))
        } else {
            ui::facts_in(sums, t.muted)
        };
        let sale = cx.entity().downgrade();
        let way = t.skin.pay_way().then(|| {
            // Способ оплаты прямо на экране: в окне оплаты он уже выбран.
            ui::choice(
                "pay-way-screen",
                vec![(Way::Cash, t!("Наличные")), (Way::Card, t!("Карта")), (Way::Mixed, t!("Вместе"))],
                self.pay_way,
                move |way, _, cx| {
                    sale.update(cx, |sale, cx| {
                        sale.pay_way = way;
                        cx.notify();
                    })
                    .ok();
                },
                cx,
            )
        });
        look::glass_in(v_flex().relative().w(px(360.)).h_full().gap_4().p_6(), Glass::Thick, t.radius_panel, &t)
            .text_color(t.ink)
            .when(cobalt, |el| el.pt(px(46.)).child(look::rosettes()))
            .child(self.shift_row(shift, &t, cobalt, cx).pb_3().border_b_1().border_color(t.hairline))
            .child(sums)
            .child(
                h_flex()
                    .gap_2()
                    .flex_wrap()
                    .child(on_panel(
                        Button::new("discount")
                            .h(px(40.))
                            .px_4()
                            .label(t!("Скидка"))
                            .disabled(empty)
                            .on_click(cx.listener(|this, _, window, cx| this.ask_discount(window, cx))),
                        cobalt,
                        empty,
                        &t,
                        cx,
                    ))
                    .child(on_panel(
                        Button::new("clear")
                            .h(px(40.))
                            .px_4()
                            .label(t!("Очистить чек"))
                            .disabled(empty)
                            .on_click(cx.listener(|this, _, window, cx| this.clear_cart(window, cx))),
                        cobalt,
                        empty,
                        &t,
                        cx,
                    )),
            )
            .child(div().flex_1())
            .children(way)
            .child(amount)
            .child(pay)
    }
}

/// Кнопка панели итогов: на кобальте Риштана — полупрозрачная белая с белой рамкой и белой подписью.
fn on_panel(button: Button, cobalt: bool, disabled: bool, t: &look::Palette, cx: &App) -> Button {
    if !cobalt {
        return button;
    }
    button
        .custom(ButtonCustomVariant::new(cx).color(t.btn_border).foreground(t.ink).hover(t.btn_hover).active(t.btn_active))
        .bg(t.btn)
        .border_1()
        .border_color(t.btn_border)
        .text_color(t.ink)
        .when(disabled, |b| b.opacity(0.55))
}

/// «{price} сум за {unit}» под названием товара.
fn per_unit(product: &Product) -> String {
    t!("{price} сум за {unit}", price = num::money(product.price), unit = kassa::i18n::unit(&product.unit))
}

/// Плитка у строки чека: у Полночи — первая буква товара на цветном квадрате (оттенок как у кружка
/// кассира), у Деловой — значок коробки в голубом кружке. У остальных её нет.
fn line_tile(name: &str, p: &look::Palette) -> Option<Div> {
    let tile = div().flex_none().size(px(44.)).flex().items_center().justify_center();
    match p.skin {
        Skin::Midnight => Some(
            tile.rounded(px(10.))
                .bg(look::letter_tile(ui::avatar_hue(name)))
                .text_color(rgb(0x020617))
                .font_family(p.fonts.display)
                .text_size(px(17.6))
                .font_bold()
                .child(name.trim().chars().next().map(|c| c.to_uppercase().collect::<String>()).unwrap_or_default()),
        ),
        Skin::Business => {
            Some(tile.rounded_full().bg(p.tint_accent).child(svg().path(icons::PACKAGE).size(px(20.)).text_color(p.accent)))
        }
        _ => None,
    }
}

/// Штрихкод у смены (Короб): полосы 2, 1 и 3 px через каждые 13 px, 80 × 32.
fn barcode(ink: Hsla) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let mut x = bounds.left();
            while x < bounds.right() {
                for (from, width) in [(0., 2.), (4., 1.), (8., 3.)] {
                    let left = x + px(from);
                    let width = px(width).min(bounds.right() - left);
                    if width > px(0.) {
                        window.paint_quad(gpui_kit::fill(
                            Bounds::new(point(left, bounds.top()), size(width, bounds.size.height)),
                            ink,
                        ));
                    }
                }
                x += px(13.);
            }
        },
    )
    .flex_none()
    .w(px(80.))
    .h(px(32.))
}

// ---------------------------------------------------------------------- скидка

pub struct DiscountForm {
    sale: WeakEntity<SaleView>,
    percent: bool,
    field: Entity<InputState>,
}

impl DiscountForm {
    fn new(sale: WeakEntity<SaleView>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let field = cx.new(|cx| InputState::new(window, cx));
        Self { sale, percent: true, field }
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let text = self.field.read(cx).value().to_string();
        let percent = self.percent;
        let Some(sale) = self.sale.upgrade() else { return true };
        let gross = sale.read(cx).gross();
        match num::discount(gross, &text, percent) {
            None => {
                toast::fail(t!("Скидка не может быть больше суммы чека"), cx);
                false
            }
            Some(amount) => {
                sale.update(cx, |sale, cx| {
                    sale.discount = amount;
                    sale.settle_discount();
                    cx.notify();
                });
                let _ = window;
                true
            }
        }
    }
}

impl Render for DiscountForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let this = cx.entity().downgrade();
        let pick = this.clone();
        v_flex()
            .gap_4()
            .child(ui::title(t!("Скидка на чек"), cx))
            .child(ui::choice(
                "discount-kind",
                vec![(true, t!("В процентах")), (false, t!("В сумах"))],
                self.percent,
                move |percent, window, cx| {
                    pick.update(cx, |form, cx| {
                        form.percent = percent;
                        form.field.update(cx, |field, cx| field.focus(window, cx));
                        cx.notify();
                    })
                    .ok();
                },
                cx,
            ))
            .child(look::input(Input::new(&self.field), cx).large().id("discount-value").aria_label(t!("Размер скидки")))
            .child(Button::new("discount-apply").primary().large().label(t!("Применить")).on_click(move |_, window, cx| {
                let done = this.update(cx, |form, cx| form.submit(window, cx)).unwrap_or(true);
                if done {
                    window.close_dialog(cx);
                    shell::focus_scan(window, cx);
                }
            }))
    }
}

impl SaleView {
    fn open_discount(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let sale = cx.entity().downgrade();
        let form = cx.new(|cx| DiscountForm::new(sale.clone(), window, cx));
        let focus = form.read(cx).field.read(cx).focus_handle(cx);
        let ok = form.downgrade();
        ui::open(
            window,
            cx,
            form,
            ui::Modal { width: 440., focus: Some(focus) },
            |_| false,
            move |window, cx| ok.update(cx, |form, cx| form.submit(window, cx)).unwrap_or(true),
            move |window, cx| {
                sale.update(cx, |sale, cx| sale.focus_scan(window, cx)).ok();
            },
        );
    }
}

// ---------------------------------------------------------------------- оплата

pub struct PaymentForm {
    due: i64,
    way: Way,
    cash: Entity<InputState>,
    card: Entity<InputState>,
    busy: bool,
    sale: WeakEntity<SaleView>,
    /// «Пробить чек»: на ней курсор при оплате картой и после быстрой суммы, Enter нажимает её.
    submit_focus: FocusHandle,
    _subs: Vec<Subscription>,
}

impl PaymentForm {
    fn new(due: i64, way: Way, sale: WeakEntity<SaleView>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let cash = cx.new(|cx| InputState::new(window, cx).placeholder(num::money(due)));
        let card = cx.new(|cx| InputState::new(window, cx));
        let changed = |_: &mut Self, _: Entity<InputState>, event: &InputEvent, cx: &mut Context<Self>| {
            if let InputEvent::Change = event {
                cx.notify();
            }
        };
        let subs = vec![cx.subscribe(&cash, changed), cx.subscribe(&card, changed)];
        Self { due, way, cash, card, busy: false, sale, submit_focus: cx.focus_handle(), _subs: subs }
    }

    fn amounts(&self, cx: &App) -> Option<num::Amounts> {
        num::amounts(self.way, self.due, &self.cash.read(cx).value(), &self.card.read(cx).value())
    }

    fn ready(&self, cx: &App) -> Option<num::Amounts> {
        self.amounts(cx).filter(|a| a.left() >= 0)
    }

    fn set_way(&mut self, way: Way, window: &mut Window, cx: &mut Context<Self>) {
        self.way = way;
        match way {
            Way::Cash => self.cash.update(cx, |f, cx| f.focus(window, cx)),
            Way::Mixed => self.card.update(cx, |f, cx| f.focus(window, cx)),
            // Как в app.js: курсор на «Пробить чек», Enter пробивает.
            Way::Card => self.submit_focus.focus(window, cx),
        }
        cx.notify();
    }

    /// Пробить чек: продажа через кассу (фискализация и печать там же).
    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let Some(amounts) = self.ready(cx) else { return };
        let Some(sale) = self.sale.upgrade() else { return };
        let cart = sale.read(cx).cart(amounts, self.due);
        self.busy = true;
        cx.notify();
        let form = cx.entity().downgrade();
        sale.update(cx, |_, cx| {
            bridge::run(
                window,
                cx,
                move |kassa| kassa.sell(&cart).and_then(|value| serde_json::from_value::<Sold>(value).map_err(|e| e.to_string())),
                move |sale, result, window, cx| {
                    form.update(cx, |form, cx| {
                        form.busy = false;
                        cx.notify();
                    })
                    .ok();
                    window.close_dialog(cx);
                    match result {
                        Ok(sold) => sale.sold(sold, window, cx),
                        Err(problem) => {
                            sale.update_prices(window, cx);
                            sale.focus_scan(window, cx);
                            toast::fail(problem, cx);
                        }
                    }
                },
            )
        });
    }
}

impl Render for PaymentForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let this = cx.entity().downgrade();
        let amounts = self.amounts(cx);
        let left = amounts.map(|a| a.left());
        let (label, value) = match left {
            None => (t!("Проверьте суммы"), "—".to_string()),
            Some(left) if left < 0 => (t!("Не хватает, сум"), num::money(-left)),
            Some(left) => (t!("Сдача, сум"), num::money(left)),
        };
        let ready = left.is_some_and(|l| l >= 0);
        let pick = this.clone();
        let quick = this.clone();
        let submit = this.clone();
        let muted = cx.theme().muted_foreground;
        v_flex()
            .gap_4()
            .child(ui::due(t!("К оплате, сум"), num::money(self.due), cx))
            .child(ui::choice(
                "pay-way",
                vec![(Way::Cash, t!("Наличные")), (Way::Card, t!("Карта")), (Way::Mixed, t!("Вместе"))],
                self.way,
                move |way, window, cx| {
                    pick.update(cx, |form, cx| form.set_way(way, window, cx)).ok();
                },
                cx,
            ))
            .when(self.way == Way::Mixed, |el| {
                el.child(ui::field(t!("Картой"), look::input(Input::new(&self.card), cx).large().id("pay-card"), None, cx))
            })
            .when(self.way != Way::Card, |el| {
                el.child(ui::field(
                    t!("Получено наличными"),
                    look::input(Input::new(&self.cash), cx).large().id("pay-cash"),
                    None,
                    cx,
                ))
            })
            .when(self.way == Way::Cash, |el| {
                el.child(h_flex().gap_2().flex_wrap().children(num::quick_amounts(self.due).into_iter().map(|value| {
                    let quick = quick.clone();
                    Button::new(("pay-quick", value as u64)).h(px(40.)).px_4().label(num::money(value)).on_click(
                        move |_, window, cx| {
                            quick
                                .update(cx, |form, cx| {
                                    form.cash.update(cx, |f, cx| f.set_value(num::money(value), window, cx));
                                    // Как в app.js: курсор на «Пробить чек», Enter пробивает.
                                    form.submit_focus.focus(window, cx);
                                    cx.notify();
                                })
                                .ok();
                        },
                    )
                })))
            })
            .map(|el| {
                if self.way == Way::Card {
                    el.child(div().text_color(muted).child(t!("Проведите оплату на терминале, затем пробейте чек.")))
                } else {
                    el.child(ui::due(label, value, cx))
                }
            })
            .child(ui::huge("pay-submit", t!("Пробить чек"), self.busy, !ready, cx).track_focus(&self.submit_focus).on_click(
                move |_, window, cx| {
                    submit.update(cx, |form, cx| form.submit(window, cx)).ok();
                },
            ))
    }
}

// ---------------------------------------------------------------------- итог продажи

/// Окно итога продажи или возврата (showDone в app.js): сдача или сколько вернуть, ошибка печати
/// и «Напечатать ещё раз». Закрылось — курсор в сканер открытой вкладки.
pub fn show_done(sold: Sold, window: &mut Window, cx: &mut App) {
    let form = cx.new(|cx| DoneForm { sold, busy: false, next: cx.focus_handle() });
    let focus = form.read(cx).next.clone();
    let modal = ui::Modal { width: 480., focus: Some(focus) };
    ui::open(window, cx, form, modal, |_| false, |_, _| true, shell::focus_scan);
}

pub struct DoneForm {
    sold: Sold,
    busy: bool,
    next: FocusHandle,
}

impl Render for DoneForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let r = &self.sold.receipt;
        let sale = r.kind == "sale";
        let title = if sale {
            t!("Чек №{number} пробит", number = r.number)
        } else {
            t!("Возврат №{number} оформлен", number = r.number)
        };
        let (label, value) = if sale {
            (t!("Сдача, сум"), r.given - r.cash)
        } else if r.card > 0 {
            (t!("Верните на карту, сум"), r.total)
        } else {
            (t!("Отдайте покупателю, сум"), r.total)
        };
        let uuid = r.uuid.clone();
        let print_error = self.sold.print_error.clone();
        v_flex()
            .gap_4()
            .child(ui::title(title, cx))
            .child(ui::due(label, num::money(value), cx))
            .when_some(print_error, |el, problem| {
                el.child(div().text_color(cx.theme().danger).child(t!("Чек сохранён, но не напечатан. {error}", error = problem)))
                    .child(
                        Button::new("reprint").label(t!("Напечатать ещё раз")).loading(self.busy).disabled(self.busy).on_click(
                            cx.listener(move |this, _, window, cx| {
                                if this.busy {
                                    return;
                                }
                                this.busy = true;
                                cx.notify();
                                let uuid = uuid.clone();
                                bridge::run(
                                    window,
                                    cx,
                                    move |kassa| kassa.reprint(&uuid),
                                    |this, result, _, cx| {
                                        this.busy = false;
                                        match result {
                                            Ok(()) => toast::show(t!("Напечатано"), cx),
                                            Err(problem) => toast::fail(problem, cx),
                                        }
                                        cx.notify();
                                    },
                                );
                            }),
                        ),
                    )
            })
            .child(
                ui::huge("done-next", if sale { t!("Следующий покупатель") } else { t!("Готово") }, false, false, cx)
                    .track_focus(&self.next)
                    .on_click(|_, window, cx| {
                        window.close_dialog(cx);
                        shell::focus_scan(window, cx);
                    }),
            )
    }
}

// ---------------------------------------------------------------------- закрытие смены

pub struct ShiftClose {
    shift: bridge::Shift,
    field: Entity<InputState>,
    busy: bool,
}

impl ShiftClose {
    fn new(shift: bridge::Shift, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self { shift, field: cx.new(|cx| InputState::new(window, cx)), busy: false }
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let cash = self.field.read(cx).value().to_string();
        if cash.is_empty() {
            self.field.update(cx, |f, cx| f.focus(window, cx));
            return;
        }
        self.busy = true;
        cx.notify();
        bridge::run(
            window,
            cx,
            move |kassa| kassa.close_shift(&cash),
            move |this, result, window, cx| {
                this.busy = false;
                cx.notify();
                let value = match result {
                    Ok(value) => value,
                    Err(problem) => return toast::fail(problem, cx),
                };
                let shift: bridge::Shift = serde_json::from_value(value["shift"].clone()).unwrap_or_default();
                let print_error = value["print_error"].as_str().map(str::to_string);
                let difference = shift.closing_cash.unwrap_or(0) - shift.expected_cash;
                window.close_dialog(cx);
                let result = match difference {
                    0 => t!("касса сошлась"),
                    d if d > 0 => t!("излишек {sum} сум", sum = num::money(d)),
                    d => t!("недостача {sum} сум", sum = num::money(-d)),
                };
                let printed = print_error
                    .as_ref()
                    .map(|p| format!(" {}", t!("Отчёт не напечатан: {error}", error = p)))
                    .unwrap_or_default();
                let text =
                    format!("{}{printed}", t!("Смена №{number} закрыта, {result}.", number = shift.number, result = result));
                if print_error.is_some() || difference < 0 {
                    toast::fail(text, cx)
                } else {
                    toast::show(text, cx)
                }
                shell::refresh_then(window, cx, |app, window, cx| app.show_home(window, cx));
            },
        );
    }
}

impl Render for ShiftClose {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let s = &self.shift;
        v_flex()
            .gap_4()
            .child(ui::title(t!("Смена №{number}", number = s.number), cx))
            .child(ui::facts(
                vec![
                    (t!("Чеков"), s.sales.to_string()),
                    (t!("Наличными"), num::money(s.cash_sales)),
                    (t!("Картой"), num::money(s.card_sales)),
                    (t!("Возвраты"), num::money(s.cash_returns + s.card_returns)),
                    (t!("Должно быть наличных"), num::money(s.expected_cash)),
                ],
                cx,
            ))
            .child(ui::field(
                t!("Пересчитайте наличные, сум"),
                look::input(Input::new(&self.field), cx).large().id("shift-counted"),
                None,
                cx,
            ))
            .child(
                ui::huge("shift-close-submit", t!("Закрыть смену"), self.busy, false, cx)
                    .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx))),
            )
    }
}
