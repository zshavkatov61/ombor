//! Поставки (drawSupply, drawTransfer, openCheck, drawCheck в app.js): заявки и поставки магазина,
//! подробности, отмена своей заявки и проверка приехавшей поставки перед приёмкой.
//!
//! Проверка: кассир считает товар сканером («3*» перед кодом — сразу три) или вводит количество
//! руками. «Принять» — сколько годного товара кладут на остаток; если не сходится с отгруженным,
//! выбирают почему (недостача, брак, не тот товар; больше — лишнее). Ход проверки сохраняется на
//! компьютере через kassa/core (supply_check_save) и восстанавливается при следующем открытии.
//! Сохранения, чтение и приёмка идут по очереди (bridge::Queue), как цепочка `saving` в app.js.

use crate::bridge::{self, Queue};
use crate::look;
use crate::{num, shell, toast, ui};
use gpui_kit::base::input::Escape;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Sizable as _, StyledExt as _, WindowExt as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Input, InputEvent, InputState},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use kassa::db::Found;
use kassa::supply::Problem;
use kassa::{msg, t, tn};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::time::{Duration, Instant};

// ---------------------------------------------------------------------- данные

/// Поставка или заявка, как её отдаёт сервер через kassa/core (transfers).
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct Transfer {
    pub id: i64,
    pub number: i64,
    #[serde(deserialize_with = "bridge::text")]
    pub status: String,
    #[serde(deserialize_with = "bridge::text")]
    pub status_label: String,
    pub incoming: bool,
    #[serde(deserialize_with = "bridge::text")]
    pub partner: String,
    #[serde(deserialize_with = "bridge::text")]
    pub comment: String,
    #[serde(deserialize_with = "bridge::text")]
    pub reject_reason: String,
    #[serde(deserialize_with = "bridge::text")]
    pub created_at: String,
    pub items: Vec<TransferItem>,
    #[serde(deserialize_with = "bridge::text")]
    pub receive_note: String,
    pub unsettled: i64,
}

impl Transfer {
    /// Приехала и ждёт приёмки: открывается проверкой.
    pub fn waits(&self) -> bool {
        self.incoming && self.status == "shipped"
    }
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct TransferItem {
    pub id: i64,
    pub product: i64,
    #[serde(deserialize_with = "bridge::text")]
    pub name: String,
    #[serde(deserialize_with = "bridge::text")]
    pub unit: String,
    pub requested: Option<String>,
    pub shipped: Option<String>,
    pub received: Option<String>,
    #[serde(deserialize_with = "bridge::text")]
    pub problem: String,
    #[serde(deserialize_with = "bridge::text")]
    pub problem_label: String,
    #[serde(deserialize_with = "bridge::text")]
    pub note: String,
    #[serde(deserialize_with = "bridge::text")]
    pub settled: String,
    #[serde(deserialize_with = "bridge::text")]
    pub settled_label: String,
    /// Считается только целыми (по каталогу на компьютере). Нет товара в каталоге — None.
    pub whole: Option<bool>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Transfers {
    transfers: Vec<Transfer>,
}

/// Колонка «Отгружено»: «Joʻnatilgan», «Жўнатилган» — одно слово, переносить его нельзя. Комментарий
/// строки проверки на столько же уже, ширина таблицы та же.
const SHIPPED_W: f32 = 96.;
const NOTE_W: f32 = 124.;
/// Название товара в проверке не уже этого.
const PRODUCT_MIN: f32 = 130.;
/// В узком окне (до 1180 px, самое узкое — 1000) отметки расхождения переносятся в две строки, а
/// комментарий сужается: так видны все кнопки строки. Правая панель там тоже уже.
const PROBLEM_MIN: f32 = 116.;
const NOTE_MIN: f32 = 48.;
const NARROW: f32 = 1180.;

/// Отметки расхождения, как на сервере. Меньше отгруженного: недостача, брак или не тот товар.
pub const LESS: [&str; 3] = ["short", "damaged", "wrong"];

/// Название отметки на языке кассы.
pub fn problem_name(kind: &str) -> String {
    let key = match kind {
        "short" => msg!("Недостача"),
        "damaged" => msg!("Брак"),
        "wrong" => msg!("Не тот товар"),
        "extra" => msg!("Лишнее"),
        _ => return String::new(),
    };
    kassa::i18n::t(key)
}

fn less_kind(kind: &str) -> &'static str {
    LESS.into_iter().find(|k| *k == kind).unwrap_or("short")
}

/// Строка проверки без экрана: сколько отгружено, сколько посчитали, какая отметка.
#[derive(Clone, Debug, PartialEq)]
pub struct Counted {
    pub shipped: i64,
    /// None — строку ещё не проверили.
    pub got: Option<i64>,
    /// Выбранная отметка «меньше отгруженного»; сначала недостача.
    pub less: &'static str,
    /// Отметка сейчас: less, extra или пусто (сходится).
    pub kind: &'static str,
    /// В поле не количество (или штрихкод): строка не считается проверенной.
    pub bad: bool,
}

impl Counted {
    pub fn new(shipped: i64) -> Self {
        Self { shipped, got: None, less: "short", kind: "", bad: false }
    }

    /// Меньше отгруженного — выбранная отметка, больше — лишнее (changed в app.js).
    pub fn changed(&mut self) {
        if let Some(got) = self.got {
            self.kind = match got.cmp(&self.shipped) {
                std::cmp::Ordering::Less => self.less,
                std::cmp::Ordering::Greater => "extra",
                std::cmp::Ordering::Equal => "",
            };
        }
    }

    pub fn take(&mut self, value: i64) {
        self.got = Some(value);
        self.bad = false;
        self.changed();
    }

    /// Количество руками (typed в app.js). Пустое поле — строку ещё не проверили; длинное
    /// число — штрихкод, который сканер напечатал в строку: количество не трогаем.
    pub fn typed(&mut self, text: &str, whole: Option<bool>) {
        let text = text.trim();
        let value = if text.is_empty() { None } else { num::parse(text, num::QTY) };
        let code = is_code(text);
        self.bad = code || (!text.is_empty() && value.is_none_or(|v| whole == Some(true) && v % 1000 != 0));
        if !code {
            self.got = if self.bad { None } else { value };
        }
        self.changed();
    }

    pub fn checked(&self) -> bool {
        self.got.is_some() && !self.bad
    }

    pub fn empty(&self) -> bool {
        self.got.is_none() && !self.bad
    }

    pub fn diff(&self) -> Option<i64> {
        self.got.map(|got| got - self.shipped)
    }
}

/// Длинное число в поле количества — штрихкод.
fn is_code(text: &str) -> bool {
    text.len() >= 8 && text.bytes().all(|b| b.is_ascii_digit())
}

/// «Проверено X из Y · расхождений: Z» и можно ли принять.
pub fn progress(lines: &[Counted]) -> (String, bool) {
    let done: Vec<&Counted> = lines.iter().filter(|l| l.checked()).collect();
    let off = done.iter().filter(|l| l.got != Some(l.shipped)).count();
    let text = t!("Проверено {done} из {total} · расхождений: {off}", done = done.len(), total = lines.len(), off = off);
    (text, done.len() == lines.len())
}

/// Сохранённый ход проверки (supply_check) в строки, комментарии, общий комментарий и коды
/// маркировки. Что не прочитать, начинается заново.
pub fn restore(items: &[TransferItem], saved: &Value) -> (Vec<(Counted, String)>, String, Vec<String>) {
    let lines = items
        .iter()
        .map(|item| {
            let was = &saved["lines"][item.id.to_string()];
            let mut line = Counted::new(num::milli(item.shipped.as_deref()));
            line.got = was["qty"].as_i64().filter(|q| *q >= 0);
            line.less = less_kind(was["kind"].as_str().unwrap_or(""));
            if let Some(got) = line.got {
                line.kind = match got.cmp(&line.shipped) {
                    std::cmp::Ordering::Less => line.less,
                    std::cmp::Ordering::Greater => "extra",
                    std::cmp::Ordering::Equal => "",
                };
            }
            (line, was["note"].as_str().unwrap_or("").to_string())
        })
        .collect();
    let note = saved["note"].as_str().unwrap_or("").to_string();
    let marks = saved["marks"].as_array().into_iter().flatten().filter_map(|m| m.as_str().map(str::to_string)).collect();
    (lines, note, marks)
}

/// Ход проверки для сохранения (data() в app.js).
pub fn snapshot(items: &[TransferItem], lines: &[(Counted, String)], note: &str, marks: &[String]) -> Value {
    let rows: serde_json::Map<String, Value> = items
        .iter()
        .zip(lines)
        .map(|(item, (line, comment))| (item.id.to_string(), json!({"qty": line.got, "kind": line.kind, "note": comment})))
        .collect();
    json!({"lines": rows, "note": note, "marks": marks})
}

/// Что уходит в приёмку: сколько принято по строкам и отметки (строка без отметки и
/// комментария не отправляется). Вторая часть: были ли отметки расхождений.
pub fn received(items: &[TransferItem], lines: &[(Counted, String)]) -> (HashMap<String, i64>, HashMap<String, Problem>, bool) {
    let mut quantities = HashMap::new();
    let mut problems = HashMap::new();
    for (item, (line, comment)) in items.iter().zip(lines) {
        quantities.insert(item.id.to_string(), line.got.unwrap_or(0));
        let kind = if line.got == Some(line.shipped) { "" } else { line.kind };
        let memo = comment.trim();
        if !kind.is_empty() || !memo.is_empty() {
            problems.insert(item.id.to_string(), Problem { kind: kind.into(), note: memo.into() });
        }
    }
    let marked = problems.values().any(|p| !p.kind.is_empty());
    (quantities, problems, marked)
}

/// Строка поставки для отсканированного товара: сначала та, где посчитано меньше отгруженного.
pub fn line_for(products: &[i64], lines: &[Counted], product: i64) -> Option<usize> {
    let same: Vec<usize> = products.iter().enumerate().filter(|(_, p)| **p == product).map(|(ix, _)| ix).collect();
    same.iter().copied().find(|ix| lines[*ix].got.is_none_or(|got| got < lines[*ix].shipped)).or(same.first().copied())
}

/// Товар без штрихкода по названию среди строк поставки (все слова в названии).
pub fn by_name(names: &[String], text: &str) -> Result<usize, String> {
    let words: Vec<String> = text.to_lowercase().split_whitespace().map(str::to_string).collect();
    let like: Vec<usize> = names
        .iter()
        .enumerate()
        .filter(|(_, name)| {
            let name = name.to_lowercase();
            words.iter().all(|w| name.contains(w.as_str()))
        })
        .map(|(ix, _)| ix)
        .collect();
    match like.as_slice() {
        [one] => Ok(*one),
        [] => Err(t!("Не найдено: {text}", text = text)),
        _ => Err(t!("«{text}»: подходит несколько товаров, уточните", text = text)),
    }
}

// ---------------------------------------------------------------------- список поставок

enum Screen {
    Loading,
    Failed(String),
    Empty,
    List,
    Check(Entity<CheckView>),
}

pub struct SupplyView {
    queue: Queue,
    screen: Screen,
    transfers: Vec<Transfer>,
    selected: Option<i64>,
    /// Вернулись из проверки: справа «ждёт проверки», а не сама проверка.
    waiting: bool,
    /// Что повторить по «Попробовать ещё раз».
    last: (Option<i64>, bool),
    turn: u64,
    cancelling: bool,
    list: FocusHandle,
    /// Строка под курсором клавиатуры (стрелки переходят, Enter открывает).
    cursor: usize,
}

impl SupplyView {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            queue: Queue::new("supply", cx),
            screen: Screen::Loading,
            transfers: Vec::new(),
            selected: None,
            waiting: false,
            last: (None, true),
            turn: 0,
            cancelling: false,
            list: cx.focus_handle(),
            cursor: 0,
        }
    }

    pub fn check(&self) -> Option<&Entity<CheckView>> {
        match &self.screen {
            Screen::Check(check) => Some(check),
            _ => None,
        }
    }

    /// Дописать отложенное сохранение идущей проверки (supply.flush в app.js).
    pub fn flush(&self, window: &mut Window, cx: &mut App) {
        if let Some(check) = self.check() {
            check.update(cx, |check, cx| check.save_now(window, cx));
        }
    }

    /// Программа закрывается: несохранённый ход проверки пишется сразу, без очереди и окна.
    pub fn save_on_quit(&self, cx: &mut App) {
        let Some(check) = self.check() else { return };
        let pending = check.update(cx, |check, cx| check.take_unsaved(cx));
        if let Some((id, data)) = pending
            && let Err(problem) = bridge::kassa(cx).supply_check_save(id, &data)
        {
            eprintln!("Не удалось сохранить проверку поставки №{id}: {problem}");
        }
    }

    pub fn focus_scan(&self, window: &mut Window, cx: &mut App) {
        match self.check() {
            Some(check) => check.update(cx, |check, cx| check.focus_scan(window, cx)),
            None => self.list.focus(window, cx),
        }
    }

    pub fn catch_key(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        match self.check() {
            Some(check) => check.update(cx, |check, cx| check.catch_key(text, window, cx)),
            None => false,
        }
    }

    /// F9 в проверке: принять товар или объяснить, почему нельзя.
    pub fn accept_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(check) = self.check() {
            check.update(cx, |check, cx| check.accept(window, cx));
        }
    }

    /// Заявки и поставки (drawSupply). selected: какую выбрать; auto: сразу открыть поставку,
    /// которая ждёт приёмки (при входе во вкладку).
    pub fn draw(&mut self, selected: Option<i64>, auto: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.flush(window, cx);
        self.screen = Screen::Loading;
        self.last = (selected, auto);
        self.turn += 1;
        let mine = self.turn;
        cx.notify();
        bridge::run(
            window,
            cx,
            |kassa| kassa.transfers().and_then(bridge::typed::<Transfers>),
            move |this, answer, window, cx| {
                shell::refresh(window, cx);
                if mine != this.turn {
                    return;
                }
                match answer {
                    Err(problem) => this.screen = Screen::Failed(problem),
                    Ok(answer) if answer.transfers.is_empty() => this.screen = Screen::Empty,
                    Ok(answer) => {
                        this.transfers = answer.transfers;
                        this.screen = Screen::List;
                        let ix = match selected {
                            Some(id) => this.transfers.iter().position(|t| t.id == id),
                            None => this.transfers.iter().position(Transfer::waits),
                        }
                        .unwrap_or(0);
                        this.cursor = ix;
                        this.list.focus(window, cx);
                        if !auto && this.transfers[ix].waits() {
                            // Вернулись из проверки: открыть её снова значило бы не выпустить из неё.
                            this.selected = Some(this.transfers[ix].id);
                            this.waiting = true;
                        } else {
                            this.click(ix, window, cx);
                        }
                    }
                }
                cx.notify();
            },
        );
    }

    /// Щелчок по поставке: приехавшая открывается проверкой, остальные — подробностями.
    fn click(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(t) = self.transfers.get(ix).cloned() else { return };
        self.selected = Some(t.id);
        self.cursor = ix;
        self.waiting = false;
        if t.waits() {
            self.open_check(t, window, cx);
        }
        cx.notify();
    }

    /// Приехавшая поставка: проверка с того места, где остановились (openCheck).
    fn open_check(&mut self, t: Transfer, window: &mut Window, cx: &mut Context<Self>) {
        // Ушли из проверки и сразу вернулись: сначала дописывается то, что ещё не сохранилось
        // (очередь: чтение придёт после записи).
        self.flush(window, cx);
        let id = t.id;
        let turn = self.turn;
        self.queue.run(
            window,
            cx,
            move |kassa| kassa.supply_check(id).unwrap_or(Value::Null),
            move |this, saved, window, cx| {
                if this.turn != turn || this.selected != Some(id) || !matches!(this.screen, Screen::List) {
                    return;
                }
                let supply = cx.entity().downgrade();
                let queue = this.queue.clone();
                let check = cx.new(|cx| CheckView::new(t, &saved, queue, supply, window, cx));
                check.update(cx, |check, cx| check.focus_scan(window, cx));
                this.screen = Screen::Check(check);
                cx.notify();
            },
        );
    }

    fn cancel(&mut self, id: i64, window: &mut Window, cx: &mut Context<Self>) {
        if self.cancelling {
            return;
        }
        self.cancelling = true;
        cx.notify();
        bridge::run(
            window,
            cx,
            move |kassa| kassa.cancel_transfer(id),
            |this, done, window, cx| {
                this.cancelling = false;
                match done {
                    Ok(done) => {
                        toast::show(t!("Заявка отменена"), cx);
                        this.draw(done["id"].as_i64(), true, window, cx);
                    }
                    Err(problem) => toast::fail(problem, cx),
                }
                cx.notify();
            },
        );
    }

    /// Поставки поменялись на сервере: открытый список перерисовывается, выбранная остаётся.
    /// Идёт проверка — экран не трогаем, кассир считает товар.
    pub fn transfers_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.check().is_none() {
            self.draw(self.selected, false, window, cx);
        }
    }

    fn on_list_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let n = self.transfers.len();
        if n == 0 || !matches!(self.screen, Screen::List) {
            return;
        }
        match event.keystroke.key.as_str() {
            "down" => self.cursor = (self.cursor + 1).min(n - 1),
            "up" => self.cursor = self.cursor.saturating_sub(1),
            "enter" => self.click(self.cursor, window, cx),
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    // ------------------------------------------------------------------ вид

    fn render_rows(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let (on, hover) = (ui::row_on(cx), ui::row_hover(cx));
        let ring = cx.theme().ring;
        let focused = self.list.is_focused(window);
        v_flex()
            .children(self.transfers.iter().enumerate().map(|(ix, t)| {
                h_flex()
                    .id(("transfer", ix))
                    .role(Role::Row)
                    .aria_label(format!("№{}", t.number))
                    .px_3()
                    .py_2()
                    .gap_3()
                    .items_start()
                    .rounded(px(12.))
                    .border_1()
                    .border_color(transparent_black())
                    .cursor_pointer()
                    .when(self.selected == Some(t.id), |el| el.bg(on))
                    .when(focused && self.cursor == ix, |el| el.border_color(ring.opacity(0.6)))
                    .hover(|el| el.bg(hover))
                    .child(
                        v_flex()
                            .w(px(96.))
                            .flex_none()
                            .child(div().font_medium().child(t!("№{number}", number = t.number)))
                            .child(div().text_xs().text_color(muted).child(num::time(&t.created_at))),
                    )
                    .child(
                        v_flex().flex_1().min_w_0().gap_1().child(div().child(t.partner.clone())).child(
                            h_flex()
                                .gap_1()
                                .flex_wrap()
                                .child(ui::tag(t.status_label.clone(), ui::Tint::of_status(&t.status), cx))
                                .when(t.unsettled > 0, |el| el.child(ui::tag(t!("Есть расхождения"), ui::Tint::Bad, cx))),
                        ),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.list.focus(window, cx);
                        this.click(ix, window, cx);
                    }))
            }))
            .into_any_element()
    }

    /// Поставка, которую уже не проверяют: заявка, принятая (с расхождениями), отменённая.
    fn render_transfer(&self, t: &Transfer, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (muted, border) = (theme.muted_foreground, ui::row_rule(cx));
        let (minus, more) = (ui::minus(cx), ui::more(cx));
        let done = t.status == "received";
        let mut facts: Vec<(SharedString, AnyElement)> = vec![
            ((if t.incoming { t!("Откуда") } else { t!("Куда") }).into(), t.partner.clone().into_any_element()),
            (t!("Создано").into(), num::time(&t.created_at).into_any_element()),
        ];
        for (name, value) in [
            (t!("Комментарий"), &t.comment),
            (t!("Причина отказа"), &t.reject_reason),
            (t!("Комментарий к приёмке"), &t.receive_note),
        ] {
            if !value.is_empty() {
                facts.push((name.into(), value.clone().into_any_element()));
            }
        }
        let cell = |w: f32| div().w(px(w)).flex_none();
        let head = if done {
            ui::head(cx)
                .child(div().flex_1().child(t!("Товар")))
                .child(cell(SHIPPED_W).text_right().child(t!("Отгружено")))
                .child(cell(SHIPPED_W).text_right().child(t!("Принято")))
                .child(cell(112.).child(t!("Расхождение")))
                .child(cell(112.).child(t!("Комментарий")))
                .child(cell(150.).child(if t.incoming { t!("Решение склада") } else { t!("Решение") }))
        } else {
            ui::head(cx)
                .child(div().flex_1().child(t!("Товар")))
                .child(cell(100.).text_right().child(t!("Заказано")))
                .child(cell(100.).text_right().child(t!("Отгружено")))
                .child(cell(100.).text_right().child(t!("Принято")))
        };
        let rows = t.items.iter().map(|i| {
            let name = v_flex()
                .flex_1()
                .min_w_0()
                .child(i.name.clone())
                .child(div().text_xs().text_color(muted).child(kassa::i18n::unit(&i.unit)));
            let row = h_flex().px_3().py_1p5().gap_3().items_center().border_t_1().border_color(border).child(name);
            if !done {
                return row
                    .child(cell(100.).text_right().child(num::server_qty(i.requested.as_deref())))
                    .child(cell(100.).text_right().child(num::server_qty(i.shipped.as_deref())))
                    .child(cell(100.).text_right().child(num::server_qty(i.received.as_deref())));
            }
            let diff = num::milli(i.received.as_deref()) - num::milli(i.shipped.as_deref());
            // Недостачу решает отправитель: склад или, если отправлял магазин, компания в кабинете.
            let decision: AnyElement = if !i.settled_label.is_empty() {
                i.settled_label.clone().into_any_element()
            } else if LESS.contains(&i.problem.as_str()) && i.settled.is_empty() {
                // Метка в узкой колонке переносится по словам, а не вылезает за край.
                div()
                    .px_2()
                    .rounded(px(10.))
                    .bg(ui::Tint::Warn.color(cx))
                    .text_sm()
                    .child(if t.incoming {
                        t!("ждёт решения склада")
                    } else {
                        t!("ждёт решения в кабинете")
                    })
                    .into_any_element()
            } else {
                div().into_any_element()
            };
            row.child(cell(SHIPPED_W).text_right().child(num::server_qty(i.shipped.as_deref())))
                .child(cell(SHIPPED_W).text_right().child(num::server_qty(i.received.as_deref())))
                .child(cell(112.).child(i.problem_label.clone()).when(diff != 0, |el| {
                    el.child(div().text_xs().text_color(if diff < 0 { minus } else { more }).child(num::signed(diff, &i.unit)))
                }))
                .child(cell(112.).child(i.note.clone()))
                .child(cell(150.).child(decision))
        });
        let id = t.id;
        v_flex()
            .gap_3()
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .flex_wrap()
                    .child(ui::title(t!("№{number}", number = t.number), cx))
                    .child(ui::tag(t.status_label.clone(), ui::Tint::of_status(&t.status), cx))
                    .when(t.unsettled > 0, |el| el.child(ui::tag(t!("Есть расхождения"), ui::Tint::Bad, cx))),
            )
            .child(ui::dl(facts, 190., cx))
            .child(v_flex().child(head).children(rows))
            .when(t.incoming && t.unsettled > 0, |el| {
                el.child(ui::muted(
                    t!("Склад решит, что делать с недостачей: вернуть товар себе на остаток или списать как потерю."),
                    cx,
                ))
            })
            .when(t.incoming && t.status == "requested", |el| {
                el.child(
                    h_flex().child(
                        Button::new("transfer-cancel")
                            .label(t!("Отменить заявку"))
                            .loading(self.cancelling)
                            .disabled(self.cancelling)
                            .on_click(cx.listener(move |this, _, window, cx| this.cancel(id, window, cx))),
                    ),
                )
            })
            .into_any_element()
    }
}

impl Render for SupplyView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let page = |body: AnyElement, cx: &App| {
            div().size_full().p(px(12.)).child(ui::panel(v_flex().w(px(620.)), cx).child(body)).into_any_element()
        };
        match &self.screen {
            Screen::Check(check) => return check.clone().into_any_element(),
            Screen::Loading => return page(ui::blank(vec![t!("Загружаю…").into()], cx).into_any_element(), cx),
            Screen::Failed(problem) => {
                let text = t!("{error}. Поставки можно принять, когда появится интернет.", error = problem);
                let body = ui::blank(vec![text.into()], cx)
                    .child(h_flex().child(Button::new("supply-retry").label(t!("Попробовать ещё раз")).on_click(cx.listener(
                        |this, _, window, cx| {
                            let (selected, auto) = this.last;
                            this.draw(selected, auto, window, cx);
                        },
                    ))))
                    .into_any_element();
                return page(body, cx);
            }
            Screen::Empty => {
                let body = ui::blank(vec![t!("Заявок и поставок ещё не было.").into()], cx)
                    .child(
                        h_flex().child(
                            Button::new("supply-order")
                                .label(t!("Заказать со склада"))
                                .on_click(|_, window, cx| shell::show_tab(shell::Tab::Order, window, cx)),
                        ),
                    )
                    .into_any_element();
                return page(body, cx);
            }
            Screen::List => {}
        }
        let rows = self.render_rows(window, cx);
        let selected = self.selected.and_then(|id| self.transfers.iter().find(|t| t.id == id)).cloned();
        let details: AnyElement = match selected {
            _ if self.waiting => ui::blank(
                vec![
                    t!("Поставка ждёт проверки. Нажмите на неё, чтобы начать или продолжить: посчитанное хранится на этом компьютере.")
                        .into(),
                ],
                cx,
            )
            .into_any_element(),
            // Приехавшая открывается проверкой: пока она читается, справа пусто.
            Some(t) if t.waits() => div().into_any_element(),
            Some(t) => self.render_transfer(&t, cx),
            None => div().into_any_element(),
        };
        h_flex()
            .id("supply")
            .size_full()
            .p(px(12.))
            .gap(px(12.))
            .items_start()
            .child(
                ui::panel(v_flex().w(relative(0.36)).h_full().p_3(), cx).child(
                    div()
                        .id("transfers")
                        .size_full()
                        .overflow_y_scroll()
                        .track_focus(&self.list)
                        .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| this.on_list_key(event, window, cx)))
                        .child(rows),
                ),
            )
            .child(
                ui::panel(v_flex().flex_1().min_w_0().h_full(), cx)
                    .child(div().id("transfer").size_full().overflow_y_scroll().p_5().child(details)),
            )
            .into_any_element()
    }
}

// ---------------------------------------------------------------------- проверка поставки

struct Line {
    item: TransferItem,
    count: Counted,
    field: Entity<InputState>,
    comment: Entity<InputState>,
    /// «Сходится»: Enter на ней переходит к следующей строке, всю поставку можно пройти с клавиатуры.
    same: FocusHandle,
}

pub struct CheckView {
    transfer: Transfer,
    lines: Vec<Line>,
    marks: Vec<String>,
    scan: Entity<InputState>,
    note: Entity<InputState>,
    accept_focus: FocusHandle,
    queue: Queue,
    supply: WeakEntity<SupplyView>,
    /// Есть несохранённые перемены; после приёмки (closed) проверку больше не пишем.
    dirty: bool,
    closed: bool,
    /// Номер отложенного сохранения: новое изменение откладывает его ещё на 500 мс.
    pending: u64,
    sending: bool,
    scroll: ScrollHandle,
    /// Строка, которую только что посчитали сканером: (номер строки, номер вспышки, когда).
    pulse: Option<(usize, u64, Instant)>,
    pulses: u64,
    _subs: Vec<Subscription>,
}

impl CheckView {
    fn new(
        transfer: Transfer,
        saved: &Value,
        queue: Queue,
        supply: WeakEntity<SupplyView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let (restored, note_text, marks) = restore(&transfer.items, saved);
        let scan = cx.new(|cx| InputState::new(window, cx).clean_on_escape());
        let note = cx.new(|cx| InputState::new(window, cx).default_value(note_text));
        let mut subs = vec![
            cx.subscribe_in(&scan, window, |this, _, event: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    this.on_scan_enter(window, cx);
                }
            }),
            cx.subscribe_in(&note, window, |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => this.save(window, cx),
                InputEvent::Blur => this.save_now(window, cx),
                _ => {}
            }),
        ];
        let mut lines = Vec::new();
        for (ix, (item, (count, comment_text))) in transfer.items.iter().cloned().zip(restored).enumerate() {
            let shown = count.got.map(num::qty).unwrap_or_default();
            let field = cx.new(|cx| InputState::new(window, cx).placeholder("—").default_value(shown));
            let comment = cx.new(|cx| InputState::new(window, cx).default_value(comment_text));
            subs.push(cx.subscribe_in(&field, window, move |this, field, event: &InputEvent, window, cx| match event {
                InputEvent::Change => this.typed(ix, window, cx),
                InputEvent::PressEnter { .. } => this.field_enter(ix, window, cx),
                InputEvent::Focus => field.update(cx, |f, cx| f.select_all(window, cx)),
                InputEvent::Blur => this.save_now(window, cx),
            }));
            subs.push(cx.subscribe_in(&comment, window, move |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => this.save(window, cx),
                InputEvent::PressEnter { .. } => {
                    this.save_now(window, cx);
                    this.focus_next_field(ix, window, cx);
                }
                InputEvent::Blur => this.save_now(window, cx),
                InputEvent::Focus => {}
            }));
            lines.push(Line { item, count, field, comment, same: cx.focus_handle() });
        }
        Self {
            transfer,
            lines,
            marks,
            scan,
            note,
            accept_focus: cx.focus_handle(),
            queue,
            supply,
            dirty: false,
            closed: false,
            pending: 0,
            sending: false,
            scroll: ScrollHandle::new(),
            pulse: None,
            pulses: 0,
            _subs: subs,
        }
    }

    pub fn focus_scan(&self, window: &mut Window, cx: &mut App) {
        self.scan.update(cx, |s, cx| s.focus(window, cx));
    }

    /// Курсор не в поле, а сканер уже печатает: первый знак уходит в поле сканера.
    pub fn catch_key(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let focused = |input: &Entity<InputState>, cx: &App| input.read(cx).focus_handle(cx).is_focused(window);
        let editing = focused(&self.scan, cx)
            || focused(&self.note, cx)
            || self.lines.iter().any(|l| focused(&l.field, cx) || focused(&l.comment, cx));
        if editing {
            return false;
        }
        let value = format!("{}{text}", self.scan.read(cx).value());
        self.scan.update(cx, |s, cx| {
            s.set_value(value, window, cx);
            s.focus(window, cx);
        });
        true
    }

    fn counts(&self) -> Vec<Counted> {
        self.lines.iter().map(|l| l.count.clone()).collect()
    }

    fn pairs(&self, cx: &App) -> Vec<(Counted, String)> {
        self.lines.iter().map(|l| (l.count.clone(), l.comment.read(cx).value().to_string())).collect()
    }

    // ------------------------------------------------------------------ сохранение

    /// Перемена: сохранить через 500 мс после последней.
    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.dirty = true;
        self.pending += 1;
        let pending = self.pending;
        cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(500)).await;
            this.update_in(cx, |this, window, cx| {
                if this.pending == pending {
                    this.save_now(window, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// Несохранённое (номер поставки и ход проверки), если есть; дальше считается сохранённым.
    fn take_unsaved(&mut self, cx: &mut Context<Self>) -> Option<(i64, Value)> {
        self.pending += 1;
        if self.closed || !self.dirty {
            return None;
        }
        self.dirty = false;
        Some((self.transfer.id, snapshot(&self.transfer.items, &self.pairs(cx), &self.note.read(cx).value(), &self.marks)))
    }

    /// Сохраняет сразу, если есть что. Записи идут по очереди: старая не перезапишет новую.
    pub fn save_now(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((id, data)) = self.take_unsaved(cx) else { return };
        self.queue.run(
            window,
            cx,
            move |kassa| kassa.supply_check_save(id, &data),
            |_, saved, _, cx| {
                if let Err(problem) = saved {
                    toast::fail(problem, cx);
                }
            },
        );
    }

    // ------------------------------------------------------------------ строки

    fn changed(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(line) = self.lines.get_mut(ix) {
            line.count.changed();
        }
        self.save(window, cx);
        cx.notify();
    }

    fn take(&mut self, ix: usize, value: i64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(line) = self.lines.get_mut(ix) else { return };
        line.count.take(value);
        line.field.update(cx, |f, cx| f.set_value(num::qty(value), window, cx));
        self.changed(ix, window, cx);
    }

    fn typed(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(line) = self.lines.get_mut(ix) else { return };
        let text = line.field.read(cx).value().to_string();
        line.count.typed(&text, line.item.whole);
        self.changed(ix, window, cx);
    }

    fn focus_next_field(&self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        match self.lines.get(ix + 1) {
            Some(next) => next.field.update(cx, |f, cx| f.focus(window, cx)),
            None => self.focus_scan(window, cx),
        }
    }

    /// Enter в количестве: следующая строка. Сканер напечатал штрихкод прямо в строку — это скан.
    fn field_enter(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(line) = self.lines.get(ix) else { return };
        let text = line.field.read(cx).value().trim().to_string();
        if is_code(&text) {
            let shown = line.count.got.map(num::qty).unwrap_or_default();
            line.field.update(cx, |f, cx| f.set_value(shown, window, cx));
            self.typed(ix, window, cx);
            self.focus_scan(window, cx);
            return self.scanned(text, 0, window, cx);
        }
        self.save_now(window, cx);
        self.focus_next_field(ix, window, cx);
    }

    /// «Сходится»: столько, сколько отгрузил склад; курсор на «Сходится» следующей строки.
    fn same(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(shipped) = self.lines.get(ix).map(|l| l.count.shipped) else { return };
        self.take(ix, shipped, window, cx);
        match self.lines.get(ix + 1) {
            Some(next) => next.same.focus(window, cx),
            None if progress(&self.counts()).1 => self.accept_focus.focus(window, cx),
            None => self.focus_scan(window, cx),
        }
    }

    fn set_less(&mut self, ix: usize, kind: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(line) = self.lines.get_mut(ix) else { return };
        line.count.less = kind;
        line.count.kind = kind;
        self.changed(ix, window, cx);
        self.save_now(window, cx);
    }

    // ------------------------------------------------------------------ сканер

    fn on_scan_enter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let typed = self.scan.read(cx).value().to_string();
        let (amount, text) = num::split_scan(&typed);
        let text = text.trim().to_string();
        // Сканер может прочитать следующий товар раньше ответа, поэтому поле чистим сразу.
        self.scan.update(cx, |s, cx| s.set_value("", window, cx));
        if !text.is_empty() {
            self.scanned(text, amount.unwrap_or(0), window, cx);
        }
    }

    /// Скан или название товара: строка поставки получает ещё amount (без него — одну штуку).
    fn scanned(&mut self, text: String, amount: i64, window: &mut Window, cx: &mut Context<Self>) {
        let code = num::fix_layout(&text);
        self.queue.run(
            window,
            cx,
            move |kassa| kassa.scan(&code),
            move |this, found, window, cx| match found {
                Ok(found) => this.looked(found, &text, amount, window, cx),
                Err(problem) => toast::fail(problem, cx),
            },
        );
    }

    fn looked(&mut self, found: Option<Found>, text: &str, mut amount: i64, window: &mut Window, cx: &mut Context<Self>) {
        if self.closed {
            return;
        }
        let (ix, whole) = match found {
            Some(found) => {
                let products: Vec<i64> = self.lines.iter().map(|l| l.item.product).collect();
                let Some(ix) = line_for(&products, &self.counts(), found.product.id) else {
                    return toast::fail(t!("{name}: этого товара нет в поставке", name = found.product.name), cx);
                };
                if !found.mark.is_empty() {
                    // Код маркировки один на штуку: тот же код второй раз не считается.
                    if self.marks.contains(&found.mark) {
                        return toast::fail(t!("Этот код маркировки уже посчитан"), cx);
                    }
                    self.marks.push(found.mark);
                    amount = 1000;
                }
                (ix, found.product.whole)
            }
            None => {
                // Товар без штрихкода находят по названию среди строк поставки.
                let names: Vec<String> = self.lines.iter().map(|l| l.item.name.clone()).collect();
                match by_name(&names, text) {
                    Ok(ix) => (ix, self.lines[ix].item.whole != Some(false)),
                    Err(problem) => return toast::fail(problem, cx),
                }
            }
        };
        self.scroll.scroll_to_item(ix);
        let line = &self.lines[ix];
        // Весовой товар взвешивают: курсор встаёт в его строку.
        if amount == 0 && !whole {
            line.field.update(cx, |f, cx| f.focus(window, cx));
            cx.notify();
            return;
        }
        let add = if amount == 0 { 1000 } else { amount };
        if whole && add % 1000 != 0 {
            return toast::fail(
                t!("«{name}» считается целыми: {unit}", name = line.item.name, unit = kassa::i18n::unit(&line.item.unit)),
                cx,
            );
        }
        let (before, shipped, name) = (line.count.got.unwrap_or(0), line.count.shipped, line.item.name.clone());
        self.take(ix, before + add, window, cx);
        self.pulses += 1;
        self.pulse = Some((ix, self.pulses, Instant::now()));
        if before <= shipped && before + add > shipped {
            toast::fail(t!("{name}: уже больше, чем отгружено", name = name), cx);
        }
    }

    // ------------------------------------------------------------------ кнопки справа

    /// «Остальное сходится» с вопросом.
    fn ask_rest(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let n = self.lines.iter().filter(|l| l.count.empty()).count();
        if n == 0 {
            return;
        }
        let confirm = ui::Confirm {
            title: tn!(
                n,
                "Отметить {n} непроверенную строку как «сходится»?|Отметить {n} непроверенные строки как «сходится»?|Отметить {n} непроверенных строк как «сходится»?"
            ),
            muted: vec![t!("В них встанет столько, сколько отгрузил склад.")],
            ok: t!("Отметить"),
            cancel: Some(t!("Отмена")),
            ..Default::default()
        };
        let (me, back) = (cx.entity().downgrade(), cx.entity().downgrade());
        ui::confirm(
            window,
            cx,
            480.,
            confirm,
            move |_, window, cx| {
                window.close_dialog(cx);
                me.update(cx, |this, cx| {
                    let empty: Vec<usize> = (0..this.lines.len()).filter(|ix| this.lines[*ix].count.empty()).collect();
                    for ix in empty {
                        let shipped = this.lines[ix].count.shipped;
                        this.take(ix, shipped, window, cx);
                    }
                    this.save_now(window, cx);
                    this.focus_scan(window, cx);
                })
                .ok();
            },
            move |window, cx| {
                back.update(cx, |this, cx| this.focus_scan(window, cx)).ok();
            },
        );
    }

    fn ask_restart(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let confirm = ui::Confirm {
            title: t!("Начать проверку заново?"),
            text: vec![t!("Всё, что посчитали и отметили в этой поставке, сотрётся.")],
            ok: t!("Начать заново"),
            cancel: Some(t!("Отмена")),
            ..Default::default()
        };
        let (me, back) = (cx.entity().downgrade(), cx.entity().downgrade());
        ui::confirm(
            window,
            cx,
            480.,
            confirm,
            move |_, window, cx| {
                window.close_dialog(cx);
                me.update(cx, |this, cx| {
                    this.marks.clear();
                    this.note.update(cx, |f, cx| f.set_value("", window, cx));
                    for line in &mut this.lines {
                        line.count = Counted::new(line.count.shipped);
                        line.field.update(cx, |f, cx| f.set_value("", window, cx));
                        line.comment.update(cx, |f, cx| f.set_value("", window, cx));
                    }
                    this.save(window, cx);
                    this.save_now(window, cx);
                    this.focus_scan(window, cx);
                    cx.notify();
                })
                .ok();
            },
            move |window, cx| {
                back.update(cx, |this, cx| this.focus_scan(window, cx)).ok();
            },
        );
    }

    /// «Принять товар» (и F9): всё проверено — приёмка, есть расхождения — сначала вопрос.
    pub fn accept(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.sending {
            return;
        }
        if self.lines.iter().any(|l| !l.count.checked()) {
            return toast::fail(t!("Сначала проверьте все строки"), cx);
        }
        let off: Vec<String> = self
            .lines
            .iter()
            .filter(|l| l.count.got != Some(l.count.shipped))
            .map(|l| {
                let diff = l.count.diff().unwrap_or(0).abs();
                format!("{}: {} — {}", problem_name(l.count.kind), l.item.name, num::with_unit(diff, &l.item.unit))
            })
            .collect();
        if off.is_empty() {
            return self.send(None, window, cx);
        }
        let confirm = ui::Confirm {
            title: t!("Принять с расхождениями?"),
            list: off,
            muted: vec![t!("Склад увидит расхождения и решит, что с ними делать.")],
            ok: t!("Принять с расхождениями"),
            cancel: Some(t!("Вернуться к проверке")),
            ..Default::default()
        };
        let (me, back) = (cx.entity().downgrade(), cx.entity().downgrade());
        ui::confirm(
            window,
            cx,
            560.,
            confirm,
            move |form, window, cx| {
                ui::ConfirmForm::set_busy(&form, true, cx);
                me.update(cx, |this, cx| this.send(Some(form), window, cx)).ok();
            },
            move |window, cx| {
                back.update(cx, |this, cx| this.focus_scan(window, cx)).ok();
            },
        );
    }

    /// Приёмка: сколько принято, отметки и комментарии. Отложенное сохранение не должно прийти
    /// после того, как приёмка сотрёт проверку: она встаёт в ту же очередь после записей.
    fn send(&mut self, form: Option<WeakEntity<ui::ConfirmForm>>, window: &mut Window, cx: &mut Context<Self>) {
        let (quantities, problems, marked) = received(&self.transfer.items, &self.pairs(cx));
        let note = self.note.read(cx).value().to_string();
        let id = self.transfer.id;
        self.save_now(window, cx);
        self.closed = true;
        self.sending = true;
        cx.notify();
        self.queue.run(
            window,
            cx,
            move |kassa| kassa.receive(id, &quantities, &problems, &note),
            move |this, done, window, cx| {
                this.sending = false;
                cx.notify();
                if form.is_some() {
                    window.close_dialog(cx);
                }
                match done {
                    Ok(done) => {
                        toast::show(
                            if marked {
                                t!("Товар принят, расхождения ушли складу")
                            } else {
                                t!("Товар принят на остаток")
                            },
                            cx,
                        );
                        let supply = this.supply.clone();
                        let next = done["id"].as_i64().or(Some(id));
                        // Не внутри update проверки: список поставок заменяет её целиком.
                        window.defer(cx, move |window, cx| {
                            supply.update(cx, |s, cx| s.draw(next, true, window, cx)).ok();
                        });
                    }
                    Err(problem) => {
                        this.closed = false;
                        this.save_now(window, cx);
                        toast::fail(problem, cx);
                        this.focus_scan(window, cx);
                    }
                }
            },
        );
    }

    fn back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.save_now(window, cx);
        let (supply, id) = (self.supply.clone(), self.transfer.id);
        window.defer(cx, move |window, cx| {
            supply.update(cx, |s, cx| s.draw(Some(id), false, window, cx)).ok();
        });
    }

    // ------------------------------------------------------------------ вид

    fn render_problem(&self, ix: usize, line: &Line, cx: &mut Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let (minus, more) = (ui::minus(cx), ui::more(cx));
        let Some(diff) = line.count.diff() else { return div().into_any_element() };
        if diff == 0 {
            return div().text_color(muted).child(t!("сходится")).into_any_element();
        }
        let shown = num::signed(diff, &line.item.unit);
        if diff > 0 {
            return h_flex().gap_2().child(problem_name("extra")).child(div().text_color(more).child(shown)).into_any_element();
        }
        v_flex()
            .gap_0p5()
            .child(h_flex().gap_0p5().flex_wrap().children(LESS.into_iter().map(|kind| {
                let chosen = line.count.kind == kind;
                Button::new(SharedString::from(format!("less-{ix}-{kind}")))
                    .xsmall()
                    .label(problem_name(kind))
                    .when(chosen, |b| b.primary())
                    .when(!chosen, |b| b.ghost())
                    .toggled(chosen)
                    .on_click(cx.listener(move |this, _, window, cx| this.set_less(ix, kind, window, cx)))
            })))
            .child(div().text_sm().text_color(minus).child(shown))
            .into_any_element()
    }

    fn render_lines(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let theme = cx.theme();
        let (muted, danger, border, primary) =
            (theme.muted_foreground, theme.danger, ui::row_rule(cx), look::colors(cx).row_flash);
        let tint_bad = ui::Tint::Bad.color(cx);
        let mut rows = Vec::new();
        for (ix, line) in self.lines.iter().enumerate() {
            let problem = self.render_problem(ix, line, cx);
            let item = &line.item;
            let field = look::input(Input::new(&line.field), cx)
                .id(("take", ix))
                .aria_label(t!("Принять: {name}", name = item.name))
                .when(line.count.bad, |el| el.border_color(danger).bg(tint_bad));
            let row = h_flex()
                .id(("check-line", ix))
                .w_full()
                .px_3()
                .py_1p5()
                .gap_3()
                .items_center()
                .border_t_1()
                .border_color(border)
                .child(
                    v_flex()
                        .flex_1()
                        .min_w(px(PRODUCT_MIN))
                        .child(item.name.clone())
                        .child(div().text_xs().text_color(muted).child(kassa::i18n::unit(&item.unit))),
                )
                .child(div().w(px(SHIPPED_W)).flex_none().text_right().child(num::qty(line.count.shipped)))
                .child(
                    h_flex()
                        .w(px(186.))
                        .flex_none()
                        .gap_1()
                        .child(
                            div()
                                .w(px(86.))
                                .capture_action(cx.listener(|this, _: &Escape, window, cx| {
                                    this.focus_scan(window, cx);
                                    cx.stop_propagation();
                                }))
                                .child(field),
                        )
                        .child(
                            Button::new(("same", ix))
                                .small()
                                .label(t!("Сходится"))
                                .track_focus(&line.same)
                                .on_click(cx.listener(move |this, _, window, cx| this.same(ix, window, cx))),
                        ),
                )
                .child(div().w(px(224.)).flex_shrink(1.).min_w(px(PROBLEM_MIN)).child(problem))
                .child(
                    div()
                        .w(px(NOTE_W))
                        .flex_shrink(1.)
                        .min_w(px(NOTE_MIN))
                        .capture_action(cx.listener(|this, _: &Escape, window, cx| {
                            this.focus_scan(window, cx);
                            cx.stop_propagation();
                        }))
                        .child(
                            look::input(Input::new(&line.comment), cx)
                                .id(("memo", ix))
                                .aria_label(t!("Комментарий: {name}", name = item.name)),
                        ),
                );
            let row = match self.pulse {
                // Посчитанная строка вспыхивает и гаснет (tr.hit в style.css).
                Some((pulse, n, at)) if pulse == ix && at.elapsed() < Duration::from_millis(1500) => {
                    let (duration, ease) = look::spring_easing(look::SMOOTH);
                    row.with_animation(("hit", n), Animation::new(duration * 2).with_easing(ease), move |row, t| {
                        row.bg(primary.opacity((1.0 - t).clamp(0., 1.)))
                    })
                    .into_any_element()
                }
                _ => row.into_any_element(),
            };
            rows.push(row);
        }
        rows
    }
}

impl Render for CheckView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        ui::placeholder(&self.scan, t!("Сканируйте товар из поставки, чтобы посчитать"), window, cx);
        let t = &self.transfer;
        let (text, ready) = progress(&self.counts());
        let rest = self.lines.iter().any(|l| l.count.empty());
        let rows = self.render_lines(cx);
        let mut facts: Vec<(SharedString, AnyElement)> = vec![
            (t!("Откуда").into(), t.partner.clone().into_any_element()),
            (t!("Создано").into(), num::time(&t.created_at).into_any_element()),
        ];
        if !t.comment.is_empty() {
            facts.push((t!("Комментарий").into(), t.comment.clone().into_any_element()));
        }
        let head = ui::head(cx)
            .child(div().flex_1().min_w(px(PRODUCT_MIN)).child(t!("Товар")))
            .child(div().w(px(SHIPPED_W)).flex_none().text_right().child(t!("Отгружено")))
            .child(div().w(px(186.)).flex_none().child(t!("Принять")))
            .child(div().w(px(224.)).flex_shrink(1.).min_w(px(PROBLEM_MIN)).child(t!("Расхождение")))
            .child(div().w(px(NOTE_W)).flex_shrink(1.).min_w(px(NOTE_MIN)).truncate().child(t!("Комментарий")));
        // Как в app.js: заголовок, сканер, пояснение и строки — на одной панели.
        let left = ui::panel(v_flex().flex_1().min_w_0().h_full().p_4().gap_3(), cx)
            .child(
                h_flex()
                    .gap_3()
                    .items_center()
                    .child(
                        Button::new("check-back")
                            .h(px(32.))
                            .px_2()
                            .text_sm()
                            .label(t!("← Все поставки"))
                            .on_click(cx.listener(|this, _, window, cx| this.back(window, cx))),
                    )
                    .child(ui::title(t!("Проверка поставки №{number}", number = t.number), cx)),
            )
            .child(
                div().child(look::field(
                    Input::new(&self.scan).large().id("check-scan").aria_label(t!("Товар из поставки")),
                    cx,
                )),
            )
            .child(ui::muted(
                t!(
                    "«Принять» — сколько годного товара кладёте на остаток. Брак и чужой товар не считайте: если не сходится, выберите почему."
                ),
                cx,
            ))
            .child(
                // Узкое окно (1000 px): название не сжимается в столбик букв, правый край таблицы
                // (комментарий) обрезается, как у таблицы в окне на Tauri.
                v_flex()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .child(head)
                    .child(div().id("check-lines").flex_1().min_h_0().overflow_y_scroll().track_scroll(&self.scroll).children(rows)),
            );
        let accept = ui::huge("check-accept", t!("Принять товар"), self.sending, !ready, cx)
            .track_focus(&self.accept_focus)
            .on_click(cx.listener(|this, _, window, cx| this.accept(window, cx)));
        let narrow = f32::from(window.viewport_size().width) < NARROW;
        let side = if narrow { 280. } else { 300. };
        let right = ui::panel(v_flex().w(px(side)).flex_none().h_full().p_6().gap_4(), cx)
            .child(ui::dl(facts, if narrow { 100. } else { 120. }, cx))
            .child(div().font_medium().child(text))
            .child(
                Button::new("check-rest")
                    .h(px(40.))
                    .label(t!("Остальное сходится"))
                    .w_full()
                    .disabled(!rest || self.sending)
                    .on_click(cx.listener(|this, _, window, cx| this.ask_rest(window, cx))),
            )
            .child(ui::field(t!("Комментарий к приёмке"), look::input(Input::new(&self.note), cx).id("check-note"), None, cx))
            .child(ui::muted(t!("Посчитанное сохраняется на этом компьютере: можно прерваться и вернуться позже."), cx))
            .child(div().flex_1())
            .child(accept)
            .child(ui::muted(t!("F9: принять, F2: к сканеру"), cx))
            .child(
                h_flex().child(
                    Button::new("check-restart")
                        .h(px(32.))
                        .px_2()
                        .text_sm()
                        .label(t!("Начать заново"))
                        .disabled(self.sending)
                        .on_click(cx.listener(|this, _, window, cx| this.ask_restart(window, cx))),
                ),
            );
        h_flex().id("check").size_full().p(px(12.)).gap(px(12.)).items_start().child(left).child(right)
    }
}

#[cfg(test)]
mod tests {
    // Не `use super::*`: вместе с gpui_kit::* пришёл бы его макрос `test` вместо обычного #[test].
    use super::{Counted, Transfer, TransferItem, by_name, line_for, progress, received, restore, snapshot};
    use serde_json::json;

    fn items() -> Vec<TransferItem> {
        let list = json!([
            {"id": 31, "product": 1, "name": "Чай зелёный", "unit": "шт", "requested": "10.000", "shipped": "10.000",
             "received": null, "problem": "", "problem_label": "", "note": "", "settled": "", "settled_label": "", "whole": true},
            {"id": 32, "product": 2, "name": "Сахар", "unit": "кг", "requested": "5.000", "shipped": "4.500",
             "received": null, "problem": "", "problem_label": "", "note": null, "settled": "", "settled_label": "", "whole": false},
            {"id": 33, "product": 3, "name": "Чай чёрный", "unit": "шт", "shipped": "2.000"},
        ]);
        serde_json::from_value(list).unwrap()
    }

    #[test]
    fn transfers_from_the_server() {
        let t: Transfer = serde_json::from_value(json!({
            "id": 7, "number": 12, "status": "shipped", "status_label": "Отгружена", "incoming": true, "partner": "Склад",
            "comment": "", "reject_reason": null, "created_at": "2026-12-16T05:00:00+00:00", "items": [], "receive_note": "",
            "problems": 0, "unsettled": 0
        }))
        .unwrap();
        assert!(t.waits());
        assert_eq!(t.reject_reason, "");
        assert!(!Transfer { status: "requested".into(), ..t.clone() }.waits());
        assert!(!Transfer { incoming: false, ..t }.waits());
        assert_eq!(items()[1].note, "");
    }

    #[test]
    fn counting_marks_the_difference_by_direction() {
        let mut line = Counted::new(10_000);
        line.take(8_000);
        assert_eq!(line.kind, "short");
        line.less = "damaged";
        line.changed();
        assert_eq!(line.kind, "damaged");
        line.take(12_000);
        assert_eq!(line.kind, "extra");
        line.take(10_000);
        assert_eq!(line.kind, "");
        // Руками: пусто — не проверено, дробное у штучного — ошибка, длинное число — штрихкод.
        line.typed("", Some(true));
        assert_eq!((line.got, line.bad), (None, false));
        line.typed("2,5", Some(true));
        assert_eq!((line.got, line.bad), (None, true));
        line.typed("7", Some(true));
        assert_eq!((line.got, line.bad, line.kind), (Some(7_000), false, "damaged"));
        line.typed("4780000000017", Some(true));
        assert_eq!((line.got, line.bad), (Some(7_000), true));
        // Весовой: дробное можно.
        let mut sugar = Counted::new(4_500);
        sugar.typed("4,5", Some(false));
        assert_eq!((sugar.got, sugar.kind), (Some(4_500), ""));
    }

    #[test]
    fn progress_counts_checked_lines_and_differences() {
        let mut lines = vec![Counted::new(10_000), Counted::new(4_500), Counted::new(2_000)];
        assert_eq!(progress(&lines), ("Проверено 0 из 3 · расхождений: 0".into(), false));
        lines[0].take(10_000);
        lines[1].take(4_000);
        lines[2].typed("abc", Some(true));
        assert_eq!(progress(&lines), ("Проверено 2 из 3 · расхождений: 1".into(), false));
        lines[2].take(3_000);
        assert_eq!(progress(&lines), ("Проверено 3 из 3 · расхождений: 2".into(), true));
    }

    #[test]
    fn progress_is_saved_and_restored() {
        let items = items();
        let mut lines: Vec<(Counted, String)> =
            items.iter().map(|i| (Counted::new(super::num::milli(i.shipped.as_deref())), String::new())).collect();
        lines[0].0.take(8_000);
        lines[0].0.less = "wrong";
        lines[0].0.changed();
        lines[0].1 = "Не тот вкус".into();
        lines[1].0.take(4_500);
        let data = snapshot(&items, &lines, "Привезли вечером", &["0104600000000000215AB".into()]);
        assert_eq!(data["lines"]["31"], json!({"qty": 8000, "kind": "wrong", "note": "Не тот вкус"}));
        assert_eq!(data["lines"]["33"], json!({"qty": null, "kind": "", "note": ""}));
        let (back, note, marks) = restore(&items, &data);
        assert_eq!(back, lines);
        assert_eq!((note.as_str(), marks), ("Привезли вечером", vec!["0104600000000000215AB".to_string()]));
        // Нет сохранённого или оно испорчено: всё заново.
        let (fresh, note, marks) = restore(&items, &json!(null));
        assert!(fresh.iter().all(|(l, c)| l.got.is_none() && l.less == "short" && c.is_empty()));
        assert_eq!((note.as_str(), marks.len()), ("", 0));
        let (odd, _, _) = restore(&items, &json!({"lines": {"31": {"qty": -5, "kind": "lost"}}}));
        assert_eq!((odd[0].0.got, odd[0].0.less), (None, "short"));
    }

    #[test]
    fn receive_sends_quantities_and_real_marks() {
        let items = items();
        let mut lines: Vec<(Counted, String)> =
            items.iter().map(|i| (Counted::new(super::num::milli(i.shipped.as_deref())), String::new())).collect();
        lines[0].0.take(9_000);
        lines[0].0.less = "damaged";
        lines[0].0.changed();
        lines[1].0.take(4_500);
        lines[1].1 = " Пересчитали ".into();
        lines[2].0.take(2_000);
        let (quantities, problems, marked) = received(&items, &lines);
        assert_eq!(quantities["31"], 9_000);
        assert_eq!(quantities["32"], 4_500);
        assert_eq!((problems["31"].kind.as_str(), problems["31"].note.as_str()), ("damaged", ""));
        assert_eq!((problems["32"].kind.as_str(), problems["32"].note.as_str()), ("", "Пересчитали"));
        assert!(!problems.contains_key("33"));
        assert!(marked);
    }

    #[test]
    fn scans_find_their_line() {
        let products = [1, 2, 1];
        let mut lines = vec![Counted::new(2_000), Counted::new(1_000), Counted::new(3_000)];
        assert_eq!(line_for(&products, &lines, 1), Some(0));
        lines[0].take(2_000);
        // Первая строка уже набрана: счёт идёт во вторую строку того же товара.
        assert_eq!(line_for(&products, &lines, 1), Some(2));
        lines[2].take(3_000);
        assert_eq!(line_for(&products, &lines, 1), Some(0));
        assert_eq!(line_for(&products, &lines, 9), None);
        let names: Vec<String> = ["Чай зелёный", "Сахар", "Чай чёрный"].iter().map(|s| s.to_string()).collect();
        assert_eq!(by_name(&names, "сахар"), Ok(1));
        assert_eq!(by_name(&names, "чай чёр"), Ok(2));
        assert_eq!(by_name(&names, "чай"), Err("«чай»: подходит несколько товаров, уточните".into()));
        assert_eq!(by_name(&names, "кофе"), Err("Не найдено: кофе".into()));
    }
}
