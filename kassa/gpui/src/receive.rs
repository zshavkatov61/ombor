//! Склад: приход со сканера (drawReceive, askAmount, askNewProduct в app.js). Черновик прихода
//! лежит в базе на компьютере (kassa/core receive.rs): повторный скан прибавляет к строке и
//! поднимает её наверх, «5*» перед кодом добавляет сразу 5, без множителя спрашивается, сколько
//! пришло. Незнакомый штрихкод предлагает завести товар (нужна связь: номер даёт сервер).
//! «Провести» (F9) ставит приход в очередь, обмен отправит его с uuid: повтор после обрыва
//! связи второй приход не создаст. Все вызовы кассы — через bridge::Queue, по порядку.

use crate::bridge::{self, Status};
use crate::look::{self, Glass};
use crate::shell::{self, Tab};
use crate::{goods, num, toast, ui};
use gpui_kit::base::input::{Escape, MoveDown, MoveUp};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Sizable as _, WindowExt as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Input, InputEvent, InputState},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use kassa::db::Product;
use kassa::receive::Draft;
use kassa::{msg, t};
use std::ops::Range;
use std::rc::Rc;
use std::time::{Duration, Instant};

const ROW_H: f32 = 56.;
/// Колонка с кнопкой «Убрать»: «Olib tashlash» и «Олиб ташлаш» длиннее русского.
const REMOVE_W: f32 = 118.;

/// Единицы нового товара (UNITS в app.js): код для сервера и подпись.
pub const UNITS: [(&str, &str); 7] =
    [("pcs", "шт"), ("kg", "кг"), ("l", "л"), ("m", "м"), ("m2", "м²"), ("pack", "упак"), ("set", "компл")];

/// Сколько подсказок поставщика видно под полем (datalist в app.js).
const SUPPLIERS_SHOWN: usize = 5;

/// «5*код» и «0,5*код»: количество как его ввели и сам код (/^(\d+(?:[.,]\d+)?)\*(.*)$/ в app.js).
pub fn split(input: &str) -> (Option<String>, String) {
    let text = input.trim();
    if let Some((number, rest)) = text.split_once('*') {
        let (whole, fraction) = match number.split_once(['.', ',']) {
            Some((whole, fraction)) => (whole, Some(fraction)),
            None => (number, None),
        };
        let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
        if digits(whole) && fraction.is_none_or(digits) {
            return (Some(number.replace(',', ".")), rest.trim().to_string());
        }
    }
    (None, text.to_string())
}

/// Похоже на штрихкод (6 и больше цифр): по названию не ищем, в новый товар — штрихкодом.
pub fn is_code(text: &str) -> bool {
    text.len() >= 6 && text.bytes().all(|b| b.is_ascii_digit())
}

/// «Пришло» в окне после скана (askAmount): тысячные или текст ошибки.
pub fn checked_amount(text: &str, whole: bool) -> Result<i64, &'static str> {
    goods::checked_amount(text, whole).map_err(|problem| {
        if problem.starts_with("Похоже на штрихкод") {
            msg!("Похоже на штрихкод. Сначала введите количество")
        } else {
            problem
        }
    })
}

/// Подсказки поставщика к набранному: подходящие по вхождению, кроме набранного целиком.
pub fn suggested(all: &[String], typed: &str) -> Vec<String> {
    let typed = typed.trim().to_lowercase();
    all.iter()
        .filter(|name| typed.is_empty() || (name.to_lowercase().contains(&typed) && name.to_lowercase() != typed))
        .take(SUPPLIERS_SHOWN)
        .cloned()
        .collect()
}

/// Что нашёл сканер по Enter (scan, затем search, как в app.js).
enum Looked {
    Found(Product),
    Similar(Vec<Product>),
    Failed(String),
}

/// Строка прихода и её поле «Пришло».
struct Row {
    product: i64,
    name: String,
    unit: String,
    qty: i64,
    /// Сколько уже на складе, без этого прихода.
    stock: i64,
    input: Entity<InputState>,
    /// Набранное количество ушло в кассу, ответа ещё нет.
    sent: Option<String>,
    _sub: Subscription,
}

pub struct ReceiveView {
    scan: Entity<InputState>,
    hits: Vec<Product>,
    hits_shown: bool,
    /// Множитель из строки, по которой показаны подсказки.
    hits_amount: Option<String>,
    /// Подсказка, выбранная стрелками (Enter берёт её).
    active: Option<usize>,
    hits_scroll: ScrollHandle,
    rows: Vec<Row>,
    loaded: bool,
    supplier: Entity<InputState>,
    comment: Entity<InputState>,
    /// Поставщик и комментарий, записанные в черновик: пишутся снова, только если изменились.
    saved: (String, String),
    suppliers: Vec<String>,
    posting: bool,
    /// Первый знак сканера пойман вне поля (catch_key).
    caught: bool,
    list: UniformListScrollHandle,
    /// Строка, которую только что добавили: (товар, номер вспышки, когда).
    pulse: Option<(i64, u64, Instant)>,
    pulses: u64,
    queue: bridge::Queue,
    _subs: Vec<Subscription>,
}

impl ReceiveView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let scan = cx.new(|cx| InputState::new(window, cx).clean_on_escape());
        let supplier = cx.new(|cx| InputState::new(window, cx).validate(|text, _| text.chars().count() <= 200));
        let comment = cx.new(|cx| InputState::new(window, cx).validate(|text, _| text.chars().count() <= 300));
        let mut subs = vec![cx.subscribe_in(&scan, window, |this, _, event: &InputEvent, window, cx| match event {
            InputEvent::PressEnter { .. } => this.on_enter(window, cx),
            InputEvent::Blur => {
                this.hits_shown = false;
                cx.notify();
            }
            InputEvent::Focus => this.caught = false,
            InputEvent::Change => {}
        })];
        for field in [&supplier, &comment] {
            subs.push(cx.subscribe_in(field, window, |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter { .. } => {
                    this.save_meta(window, cx);
                    this.focus_scan(window, cx);
                }
                InputEvent::Blur => this.save_meta(window, cx),
                InputEvent::Change => cx.notify(),
                InputEvent::Focus => {}
            }));
        }
        Self {
            scan,
            hits: Vec::new(),
            hits_shown: false,
            hits_amount: None,
            active: None,
            hits_scroll: ScrollHandle::new(),
            rows: Vec::new(),
            loaded: false,
            supplier,
            comment,
            saved: (String::new(), String::new()),
            suppliers: Vec::new(),
            posting: false,
            caught: false,
            list: UniformListScrollHandle::new(),
            pulse: None,
            pulses: 0,
            queue: bridge::Queue::new("receive", cx),
            _subs: subs,
        }
    }

    // ------------------------------------------------------------------ экран показан

    /// Вкладка открыта (drawReceive): черновик из базы, поставщики с сервера, курсор в сканер.
    pub fn shown(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.reset_scan(window, cx);
        self.queue.run(
            window,
            cx,
            |kassa| kassa.doc(),
            |this, draft, window, cx| match draft {
                Ok(draft) => {
                    this.saved = (draft.supplier.clone(), draft.comment.clone());
                    this.supplier.update(cx, |f, cx| f.set_value(draft.supplier.clone(), window, cx));
                    this.comment.update(cx, |f, cx| f.set_value(draft.comment.clone(), window, cx));
                    this.apply(draft, window, cx);
                    this.loaded = true;
                }
                Err(problem) => toast::fail(problem, cx),
            },
        );
        // Без связи список пуст, поставщика можно ввести вручную.
        bridge::run(
            window,
            cx,
            |kassa| kassa.suppliers(),
            |this, answer, _, cx| {
                if let Ok(answer) = answer {
                    this.suppliers = answer["suppliers"]
                        .as_array()
                        .map(|list| list.iter().filter_map(|n| n.as_str().map(str::to_string)).collect())
                        .unwrap_or_default();
                    cx.notify();
                }
            },
        );
        self.focus_scan(window, cx);
        cx.notify();
    }

    pub fn focus_scan(&self, window: &mut Window, cx: &mut App) {
        self.scan.update(cx, |scan, cx| scan.focus(window, cx));
    }

    fn editing(&self, window: &Window, cx: &App) -> bool {
        [&self.scan, &self.supplier, &self.comment]
            .into_iter()
            .chain(self.rows.iter().map(|r| &r.input))
            .any(|field| field.read(cx).focus_handle(cx).is_focused(window))
    }

    /// Курсор не в поле, а сканер уже печатает: первый знак уходит в сканер.
    pub fn catch_key(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.editing(window, cx) {
            return false;
        }
        let value = format!("{}{text}", self.scan.read(cx).value());
        self.caught = true;
        self.scan.update(cx, |scan, cx| {
            scan.set_value(value, window, cx);
            scan.focus(window, cx);
        });
        true
    }

    /// Уходят с вкладки или закрывают программу: набранные поставщик и комментарий записываются.
    pub fn flush(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.commit_all(window, cx);
        self.save_meta(window, cx);
    }

    /// Закрытие программы: поставщик и комментарий пишутся сразу, без очереди окна.
    pub fn save_on_quit(&self, cx: &mut App) {
        let meta = self.meta(cx);
        if meta != self.saved
            && let Err(problem) = bridge::kassa(cx).doc_meta(&meta.0, &meta.1)
        {
            eprintln!("Не удалось сохранить поставщика прихода: {problem}");
        }
    }

    // ------------------------------------------------------------------ черновик

    fn meta(&self, cx: &App) -> (String, String) {
        (self.supplier.read(cx).value().trim().to_string(), self.comment.read(cx).value().trim().to_string())
    }

    /// Строки из черновика: поле строки остаётся тем же, значение меняется, только если изменилось
    /// количество (набранное в другой строке не стирается).
    fn apply(&mut self, draft: Draft, window: &mut Window, cx: &mut Context<Self>) {
        let mut old: Vec<Row> = std::mem::take(&mut self.rows);
        for line in draft.lines {
            let row = match old.iter().position(|r| r.product == line.product) {
                Some(ix) => {
                    let mut row = old.swap_remove(ix);
                    if row.qty != line.qty {
                        let shown = num::qty(line.qty);
                        row.input.update(cx, |input, cx| input.set_value(shown, window, cx));
                    }
                    row.qty = line.qty;
                    row.stock = line.stock;
                    row.name = line.name;
                    row.unit = line.unit;
                    row
                }
                None => self.new_row(line.product, line.name, line.unit, line.qty, line.stock, window, cx),
            };
            self.rows.push(row);
        }
        cx.notify();
    }

    #[allow(clippy::too_many_arguments)]
    fn new_row(
        &mut self,
        product: i64,
        name: String,
        unit: String,
        qty: i64,
        stock: i64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Row {
        let input = cx.new(|cx| InputState::new(window, cx).default_value(num::qty(qty)));
        let sub = cx.subscribe_in(&input, window, move |this, input, event: &InputEvent, window, cx| match event {
            InputEvent::Focus => input.update(cx, |input, cx| input.select_all(window, cx)),
            InputEvent::Blur => this.commit_qty(product, window, cx),
            InputEvent::PressEnter { .. } => {
                this.commit_qty(product, window, cx);
                this.focus_scan(window, cx);
            }
            InputEvent::Change => {}
        });
        Row { product, name, unit, qty, stock, input, sent: None, _sub: sub }
    }

    /// Новое количество из поля строки (onchange в app.js). Пусто или 0 убирает строку; не число
    /// и дробное у штучного — ошибка core, в поле прежнее количество.
    fn commit_qty(&mut self, product: i64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.rows.iter_mut().find(|r| r.product == product) else {
            return;
        };
        let text = row.input.read(cx).value().trim().to_string();
        // Тот же текст уже ушёл и ждёт ответа: второй раз не отправляем.
        if text == num::qty(row.qty) || row.sent.as_deref() == Some(text.as_str()) {
            return;
        }
        row.sent = Some(text.clone());
        self.queue.run(
            window,
            cx,
            move |kassa| kassa.doc_set(product, &text),
            move |this, draft, window, cx| {
                let result = draft.map(|draft| this.apply(draft, window, cx));
                if let Some(row) = this.rows.iter_mut().find(|r| r.product == product) {
                    row.sent = None;
                    // Принятое показывается в своём виде («2,50» → «2,5»), отклонённое — прежнее.
                    let shown = num::qty(row.qty);
                    row.input.update(cx, |input, cx| input.set_value(shown, window, cx));
                }
                if let Err(problem) = result {
                    toast::fail(problem, cx);
                }
            },
        );
    }

    /// Количество, набранное в строке, принимается и без ухода из поля (Enter, скан, «Провести»).
    fn commit_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ids: Vec<i64> = self.rows.iter().map(|r| r.product).collect();
        for id in ids {
            self.commit_qty(id, window, cx);
        }
    }

    fn remove(&mut self, product: i64, window: &mut Window, cx: &mut Context<Self>) {
        self.queue.run(
            window,
            cx,
            move |kassa| kassa.doc_set(product, ""),
            |this, draft, window, cx| {
                match draft {
                    Ok(draft) => this.apply(draft, window, cx),
                    Err(problem) => toast::fail(problem, cx),
                }
                this.focus_scan(window, cx);
            },
        );
    }

    fn save_meta(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let meta = self.meta(cx);
        if meta == self.saved {
            return;
        }
        self.saved = meta.clone();
        self.queue.run(
            window,
            cx,
            move |kassa| kassa.doc_meta(&meta.0, &meta.1),
            |this, result, _, cx| {
                if let Err(problem) = result {
                    // Не записалось: в следующий раз попробуем снова.
                    this.saved = (String::new(), String::from("\u{0}"));
                    toast::fail(problem, cx);
                }
            },
        );
    }

    /// Товар с количеством в приход (doc_add): строка наверху, вспыхивает, курсор в сканер.
    pub fn add(&mut self, product: i64, qty: String, window: &mut Window, cx: &mut Context<Self>) {
        self.queue.run(
            window,
            cx,
            move |kassa| kassa.doc_add(product, &qty),
            move |this, draft, window, cx| {
                match draft {
                    Ok(draft) => {
                        this.apply(draft, window, cx);
                        this.pulses += 1;
                        this.pulse = Some((product, this.pulses, Instant::now()));
                        if let Some(ix) = this.rows.iter().position(|r| r.product == product) {
                            this.list.scroll_to_item(ix, ScrollStrategy::Center);
                        }
                    }
                    Err(problem) => toast::fail(problem, cx),
                }
                if !window.has_active_dialog(cx) {
                    this.focus_scan(window, cx);
                }
                cx.notify();
            },
        );
    }

    /// Выбранный товар: с «N*» сразу в приход, без — окно «Пришло» (pick в app.js).
    pub fn pick(&mut self, product: Product, amount: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        match amount {
            Some(amount) => self.add(product.id, amount, window, cx),
            None => AmountForm::open(product, cx.entity().downgrade(), window, cx),
        }
    }

    // ------------------------------------------------------------------ сканер

    fn reset_scan(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.scan.update(cx, |scan, cx| scan.set_value("", window, cx));
        self.hits.clear();
        self.hits_shown = false;
        self.active = None;
    }

    fn move_hit(&mut self, down: bool, cx: &mut Context<Self>) -> bool {
        if !self.hits_shown || self.hits.is_empty() {
            return false;
        }
        let n = self.hits.len();
        self.active = Some(match self.active {
            None if down => 0,
            None => n - 1,
            Some(ix) if down => (ix + 1) % n,
            Some(ix) => (ix + n - 1) % n,
        });
        if let Some(ix) = self.active {
            self.hits_scroll.scroll_to_item(ix);
        }
        cx.notify();
        true
    }

    fn take(&mut self, product: Product, window: &mut Window, cx: &mut Context<Self>) {
        let amount = self.hits_amount.take();
        self.reset_scan(window, cx);
        cx.notify();
        self.pick(product, amount, window, cx);
    }

    fn on_enter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.commit_all(window, cx);
        if self.hits_shown
            && let Some(chosen) = self.active.and_then(|ix| self.hits.get(ix)).cloned()
        {
            return self.take(chosen, window, cx);
        }
        let (amount, text) = split(&self.scan.read(cx).value());
        // Сканер может прочитать следующий товар раньше, чем придёт ответ: поле чистится сразу.
        self.reset_scan(window, cx);
        cx.notify();
        if text.is_empty() {
            return;
        }
        let query = text.clone();
        self.queue.run(
            window,
            cx,
            move |kassa| match kassa.scan(&num::fix_layout(&query)) {
                Ok(Some(found)) => Looked::Found(found.product),
                Ok(None) if is_code(&query) => Looked::Similar(Vec::new()),
                Ok(None) => match kassa.search(&query) {
                    Ok(similar) => Looked::Similar(similar),
                    Err(problem) => Looked::Failed(problem),
                },
                Err(problem) => Looked::Failed(problem),
            },
            move |this, looked, window, cx| this.looked(text, amount, looked, window, cx),
        );
    }

    fn looked(&mut self, text: String, amount: Option<String>, looked: Looked, window: &mut Window, cx: &mut Context<Self>) {
        match looked {
            Looked::Found(product) => self.pick(product, amount, window, cx),
            Looked::Similar(mut similar) if similar.len() == 1 => self.pick(similar.remove(0), amount, window, cx),
            Looked::Similar(similar) if similar.is_empty() => {
                let code = if is_code(&text) { text } else { String::new() };
                let (receive, back) = (cx.entity().downgrade(), cx.entity().downgrade());
                // Заведённый товар сразу уходит в приход с количеством из «N*».
                let then = move |product: Product, window: &mut Window, cx: &mut App| {
                    receive.update(cx, |r, cx| r.pick(product, amount.clone(), window, cx)).ok();
                };
                let back = move |window: &mut Window, cx: &mut App| {
                    back.update(cx, |r, cx| r.focus_scan(window, cx)).ok();
                };
                NewProductForm::open(code, false, then, back, window, cx);
            }
            Looked::Similar(similar) => {
                if self.scan.read(cx).value().is_empty() {
                    self.scan.update(cx, |scan, cx| scan.set_value(text, window, cx));
                    self.hits = similar;
                    self.hits_amount = amount;
                    self.active = None;
                    self.hits_shown = true;
                    self.hits_scroll.scroll_to_item(0);
                }
            }
            Looked::Failed(problem) => toast::fail(problem, cx),
        }
        cx.notify();
    }

    // ------------------------------------------------------------------ провести и очистить

    /// «Провести приход» и F9: поставщик и комментарий, затем приход в очередь обмена.
    pub fn post(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.posting || self.rows.is_empty() || window.has_active_dialog(cx) {
            return;
        }
        self.commit_all(window, cx);
        let meta = self.meta(cx);
        self.saved = meta.clone();
        let online = Status::get(cx).online;
        self.posting = true;
        cx.notify();
        self.queue.run(
            window,
            cx,
            move |kassa| {
                kassa.doc_meta(&meta.0, &meta.1)?;
                kassa.doc_post()
            },
            move |this, result, window, cx| {
                this.posting = false;
                cx.notify();
                match result {
                    Ok(()) => {
                        toast::show(
                            if online {
                                t!("Приход проведён")
                            } else {
                                t!("Приход сохранён и уйдёт на сервер, когда появится связь")
                            },
                            cx,
                        );
                        shell::refresh_then(window, cx, |app, window, cx| app.show(Tab::Receive, window, cx));
                    }
                    Err(problem) => toast::fail(problem, cx),
                }
            },
        );
    }

    fn ask_clear(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let receive = cx.entity().downgrade();
        let closed = receive.clone();
        ui::confirm(
            window,
            cx,
            440.,
            ui::Confirm {
                title: t!("Очистить приход?"),
                text: vec![t!("Все отсканированные строки удалятся.")],
                ok: t!("Очистить"),
                cancel: Some(t!("Отмена")),
                ..Default::default()
            },
            move |form, window, cx| {
                ui::ConfirmForm::set_busy(&form, true, cx);
                receive
                    .update(cx, |receive, cx| {
                        receive.queue.run(
                            window,
                            cx,
                            |kassa| kassa.doc_clear(),
                            |this, result, window, cx| {
                                window.close_dialog(cx);
                                if let Err(problem) = result {
                                    toast::fail(problem, cx);
                                }
                                this.shown(window, cx);
                            },
                        );
                    })
                    .ok();
            },
            move |window, cx| {
                closed.update(cx, |r, cx| r.focus_scan(window, cx)).ok();
            },
        );
    }

    // ------------------------------------------------------------------ вид

    fn render_rows(&mut self, range: Range<usize>, _: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let theme = cx.theme();
        let (muted, danger) = (theme.muted_foreground, theme.danger);
        let (rule, flash) = (look::colors(cx).row_rule, look::colors(cx).row_flash);
        // Короб: черты между строками пунктиром, как в чеке (.till tbody td в looks.css).
        let dashed = look::colors(cx).skin == look::Skin::Box;
        range
            .filter_map(|ix| self.rows.get(ix).map(|row| (ix, row)))
            .map(|(_, row)| {
                let product = row.product;
                let line = h_flex()
                    .id(("receive-line", product as u64))
                    .w_full()
                    .h(px(ROW_H))
                    .px_3()
                    .gap_3()
                    .items_center()
                    .border_b_1()
                    .border_color(rule)
                    .when(dashed, |line| line.border_dashed())
                    .child(div().flex_1().min_w_0().truncate().child(row.name.clone()))
                    .child(
                        div()
                            .w(px(130.))
                            .text_right()
                            .text_color(if row.stock < 0 { danger } else { muted })
                            .child(num::with_unit(row.stock, &row.unit)),
                    )
                    .child(
                        h_flex()
                            .w(px(170.))
                            .gap_2()
                            .justify_end()
                            .child(
                                div()
                                    .w(px(110.))
                                    .capture_action(cx.listener(move |this, _: &Escape, window, cx| {
                                        this.commit_qty(product, window, cx);
                                        this.focus_scan(window, cx);
                                        cx.stop_propagation();
                                    }))
                                    .child(
                                        look::input(Input::new(&row.input), cx)
                                            .id(("receive-qty", product as u64))
                                            .aria_label(t!("Пришло: {name}", name = row.name)),
                                    ),
                            )
                            .child(div().w(px(48.)).text_color(muted).child(kassa::i18n::unit(&row.unit))),
                    )
                    .child(
                        div().w(px(REMOVE_W)).flex().justify_end().child(
                            Button::new(("receive-remove", product as u64))
                                // Обычная кнопка, как .btn.small.remove: у outline тёмная тема заливает фон цветом рамки.
                                .small()
                                .label(t!("Убрать"))
                                .on_click(cx.listener(move |this, _, window, cx| this.remove(product, window, cx))),
                        ),
                    );
                match self.pulse {
                    // Добавленная строка вспыхивает и гаснет по пружине SMOOTH, как в чеке.
                    Some((pulse, n, at)) if pulse == product && at.elapsed() < Duration::from_millis(1500) => {
                        let (duration, ease) = look::spring_easing(look::SMOOTH);
                        line.with_animation(
                            ("receive-pulse", n),
                            Animation::new(duration * 2).with_easing(ease),
                            move |line, t| line.bg(flash.opacity((1.0 - t).clamp(0., 1.))),
                        )
                        .into_any_element()
                    }
                    _ => line.into_any_element(),
                }
            })
            .collect()
    }

    fn render_lines(&self, cx: &mut Context<Self>) -> AnyElement {
        if self.rows.is_empty() {
            return v_flex()
                .size_full()
                .p_8()
                .gap_2()
                .text_color(cx.theme().muted_foreground)
                .child(div().text_lg().child(t!("Отсканируйте товар и введите, сколько пришло.")))
                .child(t!("Повторный скан прибавляет к строке. «5*» перед кодом добавляет сразу 5."))
                .into_any_element();
        }
        let head = ui::head(cx)
            .h(px(37.))
            .child(div().flex_1().child(t!("Товар")))
            .child(div().w(px(130.)).text_right().child(t!("Было")))
            .child(div().w(px(170.)).text_right().child(t!("Пришло")))
            .child(div().w(px(REMOVE_W)));
        v_flex()
            .size_full()
            .child(head)
            .child(
                uniform_list("receive-lines", self.rows.len(), cx.processor(Self::render_rows))
                    .track_scroll(&self.list)
                    .flex_1()
                    .min_h_0(),
            )
            .into_any_element()
    }

    fn render_hits(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (danger, muted, active_bg) = (theme.danger, theme.muted_foreground, look::colors(cx).hits_on);
        let items = self.hits.iter().enumerate().map(|(ix, p)| {
            let product = p.clone();
            h_flex()
                .id(("receive-hit", ix))
                .gap_4()
                .p_3()
                .rounded(px(10.))
                .cursor_pointer()
                .when(self.active == Some(ix), |el| el.bg(active_bg))
                .hover(|el| el.bg(active_bg))
                .child(div().flex_1().min_w_0().truncate().child(p.name.clone()))
                .child(
                    div()
                        .w(px(130.))
                        .text_right()
                        .text_color(if p.stock < 0 { danger } else { muted })
                        .child(num::with_unit(p.stock, &p.unit)),
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.take(product.clone(), window, cx);
                    }),
                )
        });
        // Поверх строк прихода: почти непрозрачно, иначе сквозь список читаются строки.
        let solid = look::colors(cx).surface;
        deferred(
            look::glass(div().absolute().top(px(58.)).left_0().right_0(), Glass::Overlay, px(14.), cx).bg(solid).p_1().child(
                div().id("receive-hits").max_h(px(420.)).overflow_y_scroll().track_scroll(&self.hits_scroll).children(items),
            ),
        )
        .with_priority(1)
    }

    fn render_side(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let empty = self.rows.is_empty();
        let typed = self.supplier.read(cx).value().to_string();
        let this = cx.entity().downgrade();
        let chips = h_flex().gap_1().flex_wrap().children(suggested(&self.suppliers, &typed).into_iter().enumerate().map(
            |(ix, name)| {
                let this = this.clone();
                Button::new(("supplier", ix)).small().outline().label(name.clone()).on_click(move |_, window, cx| {
                    let name = name.clone();
                    this.update(cx, |receive, cx| {
                        receive.supplier.update(cx, |f, cx| f.set_value(name, window, cx));
                        receive.save_meta(window, cx);
                        cx.notify();
                    })
                    .ok();
                })
            },
        ));
        look::glass(v_flex().w(px(380.)).h_full().gap_4().p_6(), Glass::Thick, look::colors(cx).radius_panel, cx)
            .child(ui::facts(vec![(t!("Строк в приходе"), self.rows.len().to_string())], cx))
            .child(ui::field(
                t!("Поставщик"),
                v_flex()
                    .gap_1p5()
                    .child(look::input(Input::new(&self.supplier), cx).id("receive-supplier").aria_label(t!("Поставщик")))
                    .child(chips),
                None,
                cx,
            ))
            .child(ui::field(
                t!("Комментарий"),
                look::input(Input::new(&self.comment), cx).id("receive-comment").aria_label(t!("Комментарий")),
                None,
                cx,
            ))
            .child(div().flex_1())
            .child(
                ui::huge("receive-post", t!("Провести приход"), self.posting, empty, cx)
                    .on_click(cx.listener(|this, _, window, cx| this.post(window, cx))),
            )
            .child(ui::muted(t!("F9: провести, F2: к сканеру"), cx))
            .when(!empty, |el| {
                el.child(
                    h_flex().child(
                        Button::new("receive-clear")
                            .h(px(32.))
                            .px_2()
                            .text_sm()
                            .label(t!("Очистить"))
                            .on_click(cx.listener(|this, _, window, cx| this.ask_clear(window, cx))),
                    ),
                )
            })
    }
}

impl Render for ReceiveView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.loaded {
            return div().into_any_element();
        }
        ui::placeholder(&self.scan, t!("Сканируйте товар или введите название"), window, cx);
        let lines = self.render_lines(cx);
        let hits = (self.hits_shown && !self.hits.is_empty()).then(|| self.render_hits(cx).into_any_element());
        let finder = div()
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
            .child(look::field(Input::new(&self.scan).large().id("receive-scan").aria_label(t!("Товар")), cx))
            .children(hits);
        let side = self.render_side(cx).into_any_element();
        h_flex()
            .id("receive")
            .size_full()
            .p(px(12.))
            .gap(px(12.))
            .items_start()
            .child(
                look::glass(v_flex().flex_1().h_full().min_w_0().p_4().gap_3(), Glass::Thick, look::colors(cx).radius_panel, cx)
                    .child(finder)
                    .child(div().flex_1().min_h_0().child(lines)),
            )
            .child(side)
            .into_any_element()
    }
}

// ---------------------------------------------------------------------- сколько пришло

/// Окно после скана без «N*» (askAmount): «Пришло, кг», Enter добавляет и возвращает к сканеру.
pub struct AmountForm {
    product: Product,
    field: Entity<InputState>,
    problem: String,
    receive: WeakEntity<ReceiveView>,
}

impl AmountForm {
    fn open(product: Product, receive: WeakEntity<ReceiveView>, window: &mut Window, cx: &mut App) {
        let form = cx.new(|cx| AmountForm {
            product,
            field: cx.new(|cx| InputState::new(window, cx).default_value("1")),
            problem: String::new(),
            receive: receive.clone(),
        });
        let field = form.read(cx).field.clone();
        let focus = field.read(cx).focus_handle(cx);
        // Поле выделено: сканер или цифра заменяют «1».
        field.update(cx, |f, cx| f.select_all(window, cx));
        let ok = form.downgrade();
        ui::open(
            window,
            cx,
            form,
            ui::Modal { width: 460., focus: Some(focus) },
            |_| false,
            move |window, cx| ok.update(cx, |form, cx| form.submit(window, cx)).unwrap_or(true),
            move |window, cx| {
                receive.update(cx, |r, cx| r.focus_scan(window, cx)).ok();
            },
        );
    }

    /// true — количество верное и ушло в приход, окно можно закрыть.
    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let text = self.field.read(cx).value().to_string();
        match checked_amount(&text, self.product.whole) {
            Ok(amount) => {
                let (id, qty) = (self.product.id, kassa::num::plain(amount, num::QTY));
                self.receive.update(cx, |r, cx| r.add(id, qty, window, cx)).ok();
                true
            }
            Err(problem) => {
                self.problem = kassa::i18n::t(problem);
                self.field.update(cx, |f, cx| {
                    f.focus(window, cx);
                    f.select_all(window, cx);
                });
                cx.notify();
                false
            }
        }
    }
}

impl Render for AmountForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = &self.product;
        v_flex()
            .gap_3()
            .child(ui::title(p.name.clone(), cx))
            .child(ui::muted(t!("Сейчас на складе: {qty}", qty = num::with_unit(p.stock, &p.unit)), cx))
            .child(ui::field(
                t!("Пришло, {unit}", unit = kassa::i18n::unit(&p.unit)),
                look::input(Input::new(&self.field), cx)
                    .large()
                    .id("amount-qty")
                    .aria_label(t!("Количество, {unit}", unit = kassa::i18n::unit(&p.unit))),
                None,
                cx,
            ))
            .child(ui::problem(&self.problem, cx))
            .child(
                h_flex()
                    .gap_2()
                    .child(Button::new("amount-add").primary().label(t!("Добавить")).on_click(cx.listener(
                        |this, _, window, cx| {
                            if this.submit(window, cx) {
                                window.close_dialog(cx);
                            }
                        },
                    )))
                    .child(Button::new("amount-cancel").label(t!("Отмена")).on_click(cx.listener(|this, _, window, cx| {
                        window.close_dialog(cx);
                        this.receive.update(cx, |r, cx| r.focus_scan(window, cx)).ok();
                    }))),
            )
    }
}

// ---------------------------------------------------------------------- новый товар

/// Что сделать с заведённым товаром (окно уже закрыто).
type Created = Rc<dyn Fn(Product, &mut Window, &mut App)>;
/// Окно закрыли без товара.
type Back = Rc<dyn Fn(&mut Window, &mut App)>;

/// Новый товар прямо с кассы или склада (askNewProduct): штрихкода нет в каталоге или нажата кнопка
/// «Новый товар» в «Товарах». Нужна связь с сервером.
pub struct NewProductForm {
    name: Entity<InputState>,
    unit: &'static str,
    price: Entity<InputState>,
    barcode: Entity<InputState>,
    /// Минимальный остаток здесь, можно не указывать.
    minimum: Entity<InputState>,
    /// Открыто кнопкой «Новый товар», а не после неузнанного штрихкода: заголовок другой.
    fresh: bool,
    problem: String,
    busy: bool,
    then: Created,
    /// Курсор обратно в поле экрана.
    back: Back,
}

impl NewProductForm {
    pub fn open(
        code: String,
        fresh: bool,
        then: impl Fn(Product, &mut Window, &mut App) + 'static,
        back: impl Fn(&mut Window, &mut App) + 'static,
        window: &mut Window,
        cx: &mut App,
    ) {
        let back: Back = Rc::new(back);
        let form = cx.new(|cx| NewProductForm {
            name: cx.new(|cx| InputState::new(window, cx).validate(|text, _| text.chars().count() <= 250)),
            unit: UNITS[0].0,
            price: cx.new(|cx| InputState::new(window, cx).placeholder(t!("можно позже"))),
            barcode: cx.new(|cx| InputState::new(window, cx).default_value(code).validate(|text, _| text.chars().count() <= 64)),
            minimum: cx.new(|cx| InputState::new(window, cx).placeholder(t!("можно позже"))),
            fresh,
            problem: String::new(),
            busy: false,
            then: Rc::new(then),
            back: back.clone(),
        });
        let focus = form.read(cx).name.read(cx).focus_handle(cx);
        let (locked, ok) = (form.downgrade(), form.downgrade());
        ui::open(
            window,
            cx,
            form,
            ui::Modal { width: 520., focus: Some(focus) },
            move |cx| locked.upgrade().is_some_and(|f| f.read(cx).busy),
            move |window, cx| {
                ok.update(cx, |form, cx| form.submit(window, cx)).ok();
                false
            },
            move |window, cx| back(window, cx),
        );
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let name = self.name.read(cx).value().trim().to_string();
        if name.is_empty() {
            // required в форме app.js: пустое название получает курсор, запроса нет.
            self.name.update(cx, |f, cx| f.focus(window, cx));
            return;
        }
        let price = self.price.read(cx).value().trim().to_string();
        let price = if price.is_empty() { "0".to_string() } else { price };
        let barcode = self.barcode.read(cx).value().trim().to_string();
        let minimum = self.minimum.read(cx).value().trim().to_string();
        let unit = self.unit;
        self.busy = true;
        self.problem.clear();
        cx.notify();
        bridge::run(
            window,
            cx,
            move |kassa| kassa.new_product(&name, unit, &price, &barcode, &minimum),
            |this, found, window, cx| {
                this.busy = false;
                match found {
                    Ok(found) => {
                        window.close_dialog(cx);
                        toast::show(t!("Товар «{name}» заведён", name = found.product.name), cx);
                        // Следующее окно («Пришло») открывается после того, как это закрылось.
                        let then = this.then.clone();
                        window.defer(cx, move |window, cx| then(found.product, window, cx));
                    }
                    Err(problem) => this.problem = problem,
                }
                cx.notify();
            },
        );
    }
}

impl Render for NewProductForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let this = cx.entity().downgrade();
        let busy = self.busy;
        v_flex()
            .gap_3()
            .child(ui::title(if self.fresh { t!("Новый товар") } else { t!("Такого товара ещё нет") }, cx))
            .child(ui::muted(t!("Заведите его, остальное можно дополнить в кабинете. Нужна связь с сервером."), cx))
            .child(ui::field(t!("Название"), look::input(Input::new(&self.name), cx).id("new-name"), None, cx))
            .child(ui::field(
                t!("Единица"),
                ui::choice(
                    "new-unit",
                    UNITS.iter().map(|(code, label)| (*code, kassa::i18n::unit(label))).collect(),
                    self.unit,
                    move |unit, _, cx| {
                        this.update(cx, |form, cx| {
                            form.unit = unit;
                            cx.notify();
                        })
                        .ok();
                    },
                    cx,
                ),
                None,
                cx,
            ))
            .child(ui::field(t!("Цена продажи, сум"), look::input(Input::new(&self.price), cx).id("new-price"), None, cx))
            .child(ui::field(t!("Штрихкод"), look::input(Input::new(&self.barcode), cx).id("new-barcode"), None, cx))
            .child(ui::field(t!("Минимум здесь"), look::input(Input::new(&self.minimum), cx).id("new-minimum"), None, cx))
            .child(ui::problem(&self.problem, cx))
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("new-submit")
                            .primary()
                            .label(t!("Завести товар"))
                            .loading(busy)
                            .disabled(busy)
                            .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx))),
                    )
                    .child(Button::new("new-cancel").label(t!("Отмена")).disabled(busy).on_click(cx.listener(
                        |this, _, window, cx| {
                            window.close_dialog(cx);
                            (this.back)(window, cx);
                        },
                    ))),
            )
    }
}

#[cfg(test)]
mod tests {
    // Не `use super::*`: вместе с gpui_kit::* пришёл бы его макрос `test` вместо обычного #[test].
    use super::{checked_amount, is_code, split, suggested};

    #[test]
    fn a_multiplier_before_the_code() {
        assert_eq!(split("5*4780000000017"), (Some("5".into()), "4780000000017".into()));
        assert_eq!(split(" 0,5*рис "), (Some("0.5".into()), "рис".into()));
        assert_eq!(split("2.25*"), (Some("2.25".into()), String::new()));
        assert_eq!(split("4780000000017"), (None, "4780000000017".into()));
        // Не число перед звёздочкой — это часть названия.
        assert_eq!(split("a*b"), (None, "a*b".into()));
        assert_eq!(split(",5*x"), (None, ",5*x".into()));
        assert!(is_code("478000") && !is_code("47800") && !is_code("4780a00"));
    }

    #[test]
    fn the_amount_that_came() {
        assert_eq!(checked_amount("1", true), Ok(1000));
        assert_eq!(checked_amount("2,5", false), Ok(2500));
        assert_eq!(checked_amount("2,5", true), Err("Нужно целое число больше нуля"));
        assert_eq!(checked_amount("", false), Err("Нужно число больше нуля"));
        assert_eq!(checked_amount("4780000000", true), Err("Похоже на штрихкод. Сначала введите количество"));
    }

    #[test]
    fn supplier_suggestions() {
        let all: Vec<String> = ["ООО Альфа", "ИП Бекзод", "Альфа-Трейд", "Гамма", "Дельта", "Эпсилон"].map(String::from).to_vec();
        assert_eq!(suggested(&all, "").len(), 5);
        assert_eq!(suggested(&all, "альфа"), ["ООО Альфа", "Альфа-Трейд"]);
        assert!(suggested(&all, "гамма").is_empty());
    }
}
