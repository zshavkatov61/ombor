//! Товары и остатки (drawGoods, drawCard, askAdjust в app.js). Поиск и карточка работают без
//! связи, из базы на компьютере; «Добавить» и «Списать» проводит сервер, и только менеджер: если
//! вошёл не он, окно просит логин и пароль менеджера. Пароль уходит с этим запросом и стирается из
//! окна после каждой попытки. Проверки количества и причины — в kassa/core (goods::change).

use crate::bridge::{self, Status};
use crate::goods_forms::{Act, CardForm};
use crate::look;
use crate::receive::NewProductForm;
use crate::{num, shell, toast, ui};
use gpui_kit::base::input::{Escape, MoveDown, MoveUp};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Sizable as _, StyledExt as _, WindowExt as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Input, InputEvent, InputState},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use kassa::db::Product;
use kassa::goods::{Card, Manager};
use kassa::{msg, t};
use serde::Deserialize;
use std::time::Duration;

/// Подсказки причин в окнах «Добавить» и «Списать»; можно написать и свою. Ключи перевода: причина
/// уходит на сервер так, как её видит кассир, на языке кассы.
const ADD_REASONS: [&str; 3] = [msg!("Нашёлся при пересчёте"), msg!("Вернули без чека"), msg!("Ошибка в приходе")];
const WRITEOFF_REASONS: [&str; 4] = [msg!("Брак"), msg!("Порча"), msg!("Истёк срок"), msg!("Недостача при пересчёте")];

/// Сколько строк отдаёт поиск в core (LIMIT 60).
const SHOWN: usize = 60;

/// Причины на языке кассы.
pub fn reasons(kind: &str, warehouse: bool) -> Vec<String> {
    let mut list: Vec<&str> = if kind == "add" { ADD_REASONS.to_vec() } else { WRITEOFF_REASONS.to_vec() };
    if kind != "add" {
        list.push(if warehouse { msg!("Для нужд склада") } else { msg!("Для нужд магазина") });
    }
    list.into_iter().map(kassa::i18n::t).collect()
}

/// Подсказки к набранной причине (datalist): подходящие по началу слов и не равные набранному.
pub fn suggested(all: &[String], typed: &str) -> Vec<String> {
    let typed = typed.trim().to_lowercase();
    all.iter().filter(|r| typed.is_empty() || (r.to_lowercase().contains(&typed) && r.to_lowercase() != typed)).cloned().collect()
}

/// Что ввели в «Количество» (проверка до запроса, как в askAdjust). Ok — тысячные, ошибка — ключ
/// перевода (на экран через kassa::i18n::t).
pub fn checked_amount(text: &str, whole: bool) -> Result<i64, &'static str> {
    match num::parse(text, num::QTY) {
        Some(value) if value != 0 && !(whole && value % 1000 != 0) => {
            // Сканер мог прочитать штрихкод прямо в это поле.
            if value >= 1_000_000_000 {
                Err(msg!("Похоже на штрихкод. Введите количество"))
            } else {
                Ok(value)
            }
        }
        _ => Err(if whole {
            msg!("Нужно целое число больше нуля")
        } else {
            msg!("Нужно число больше нуля")
        }),
    }
}

/// Права на изменение остатка (Kassa::adjust_info).
#[derive(Clone, Copy, Debug, Default, Deserialize)]
#[serde(default)]
struct AdjustInfo {
    manager: bool,
    has_manager: bool,
}

/// Можно ли удалить товар (Kassa::removal_info).
#[derive(Clone, Copy, Debug, Default, Deserialize)]
#[serde(default)]
struct Removal {
    unused: bool,
    manager: bool,
}

#[derive(Clone, Copy, Debug, Default, Deserialize)]
#[serde(default)]
struct Adjusted {
    before: i64,
    after: i64,
}

pub struct GoodsView {
    search: Entity<InputState>,
    found: Vec<Product>,
    /// По какому тексту показан список: стрелка вниз не должна открыть строку прежнего поиска.
    listed: Option<String>,
    shown: Option<i64>,
    card: Option<Card>,
    turn: u64,
    typed: u64,
    /// Идёт подготовка окна карточки (add, writeoff, minimum, remove).
    asking: Option<&'static str>,
    /// Первый знак сканера пойман вне поля и уже в поле (catch_key).
    caught: bool,
    list: FocusHandle,
    _subs: Vec<Subscription>,
}

impl GoodsView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx));
        let subs = vec![cx.subscribe_in(&search, window, |this, search, event: &InputEvent, window, cx| match event {
            InputEvent::Change => this.on_typed(window, cx),
            InputEvent::PressEnter { .. } => this.on_enter(window, cx),
            // Фокус после пойманного первого знака сканера не выделяет его: следующий знак его бы заменил.
            InputEvent::Focus if std::mem::take(&mut this.caught) => {}
            InputEvent::Focus => search.update(cx, |s, cx| s.select_all(window, cx)),
            InputEvent::Blur => {}
        })];
        Self {
            search,
            found: Vec::new(),
            listed: None,
            shown: None,
            card: None,
            turn: 0,
            typed: 0,
            asking: None,
            caught: false,
            list: cx.focus_handle(),
            _subs: subs,
        }
    }

    /// Вкладка открыта: пустой поиск, все товары, карточки нет (drawGoods()).
    pub fn shown(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search.update(cx, |s, cx| s.set_value("", window, cx));
        self.shown = None;
        self.card = None;
        self.focus_scan(window, cx);
        self.load(false, window, cx);
    }

    /// Курсор в поиск, текст выделен (onfocus: select() в app.js): следующий скан заменяет прежний.
    /// Выделяем сами: событие фокуса приходит не всегда (NOTES.md, неактивное окно).
    pub fn focus_scan(&self, window: &mut Window, cx: &mut App) {
        self.search.update(cx, |s, cx| {
            s.focus(window, cx);
            s.select_all(window, cx);
        });
    }

    /// Курсор не в поле, а сканер уже печатает: поле получает курсор и знак (весь прежний текст
    /// выделен при фокусе, поэтому новый скан его заменяет, как в app.js).
    pub fn catch_key(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.search.read(cx).focus_handle(cx).is_focused(window) {
            return false;
        }
        let text = text.to_string();
        self.caught = true;
        self.search.update(cx, |s, cx| {
            s.set_value(text, window, cx);
            s.focus(window, cx);
        });
        self.on_typed(window, cx);
        true
    }

    fn text(&self, cx: &App) -> String {
        self.search.read(cx).value().to_string()
    }

    fn on_typed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.typed += 1;
        let typed = self.typed;
        cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(120)).await;
            this.update_in(cx, |this, window, cx| {
                if this.typed == typed {
                    this.load(false, window, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// Список по набранному (load() в app.js). first: потом открыть первую строку и встать в список.
    fn load(&mut self, first: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.turn += 1;
        let mine = self.turn;
        let text = self.text(cx);
        let query = text.clone();
        bridge::run(
            window,
            cx,
            move |kassa| kassa.search(&query),
            move |this, found, window, cx| {
                if mine != this.turn {
                    return;
                }
                match found {
                    Ok(found) => {
                        this.found = found;
                        this.listed = Some(text);
                        if first {
                            this.open_first(window, cx);
                        }
                    }
                    Err(problem) => toast::fail(problem, cx),
                }
                cx.notify();
            },
        );
    }

    fn open_first(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.found.first().map(|p| p.id) {
            self.list.focus(window, cx);
            self.open(id, window, cx);
        }
    }

    /// Стрелка вниз из поиска: первая строка списка (если список по другому тексту — сначала он).
    fn down(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.typed += 1;
        if self.listed.as_deref() != Some(self.text(cx).as_str()) {
            self.load(true, window, cx);
        } else {
            self.open_first(window, cx);
        }
    }

    /// Стрелки в списке: соседняя строка сразу открывается; вверх с первой — в поиск.
    fn step(&mut self, down: bool, window: &mut Window, cx: &mut Context<Self>) {
        let at = self.shown.and_then(|id| self.found.iter().position(|p| p.id == id));
        let next = match (at, down) {
            (None, _) => Some(0),
            (Some(ix), true) => Some((ix + 1).min(self.found.len().saturating_sub(1))),
            (Some(0), false) => None,
            (Some(ix), false) => Some(ix - 1),
        };
        match next.and_then(|ix| self.found.get(ix)).map(|p| p.id) {
            Some(id) => self.open(id, window, cx),
            None => self.focus_scan(window, cx),
        }
    }

    /// Enter: штрихкод или артикул открывает свой товар, название — первый из найденных.
    fn on_enter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.text(cx).trim().to_string();
        if text.is_empty() {
            return;
        }
        self.typed += 1;
        self.turn += 1;
        let mine = self.turn;
        let query = text.clone();
        bridge::run(
            window,
            cx,
            move |kassa| match kassa.scan(&num::fix_layout(&query))? {
                Some(found) => Ok(vec![found.product]),
                None => kassa.search(&query),
            },
            move |this, list, window, cx| {
                if mine != this.turn {
                    return;
                }
                match list {
                    Ok(list) => {
                        this.found = list;
                        this.listed = Some(this.text(cx));
                        match this.found.first().map(|p| p.id) {
                            None => toast::fail(t!("Не найдено: {text}", text = text), cx),
                            Some(id) => {
                                this.search.update(cx, |s, cx| s.select_all(window, cx));
                                this.open(id, window, cx);
                            }
                        }
                    }
                    Err(problem) => toast::fail(problem, cx),
                }
                cx.notify();
            },
        );
    }

    /// Карточка товара (open() в app.js). Остаток в строке списка тот же, что в карточке.
    pub fn open(&mut self, id: i64, window: &mut Window, cx: &mut Context<Self>) {
        self.shown = Some(id);
        cx.notify();
        bridge::run(
            window,
            cx,
            move |kassa| kassa.product_info(id),
            move |this, card, _, cx| {
                if this.shown != Some(id) {
                    return;
                }
                match card {
                    Ok(card) => {
                        if let Some(row) = this.found.iter_mut().find(|p| p.id == id) {
                            row.stock = card.product.stock;
                            row.minimum = card.product.minimum;
                        }
                        this.card = Some(card);
                    }
                    Err(problem) => toast::fail(problem, cx),
                }
                cx.notify();
            },
        );
    }

    /// «Новый товар» (askNewProduct с кассы и со склада): после заведения список показывает его по
    /// названию и открывает карточку.
    fn ask_new_product(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let typed = self.text(cx).trim().to_string();
        let code = if typed.len() >= 6 && typed.chars().all(|c| c.is_ascii_digit()) { typed } else { String::new() };
        let (goods, back) = (cx.entity().downgrade(), cx.entity().downgrade());
        let then = move |product: Product, window: &mut Window, cx: &mut App| {
            goods
                .update(cx, |goods, cx| {
                    goods.search.update(cx, |s, cx| s.set_value(product.name.clone(), window, cx));
                    goods.typed += 1;
                    goods.load(false, window, cx);
                    goods.open(product.id, window, cx);
                    goods.focus_scan(window, cx);
                })
                .ok();
        };
        let back = move |window: &mut Window, cx: &mut App| {
            back.update(cx, |goods, cx| goods.focus_scan(window, cx)).ok();
        };
        NewProductForm::open(code, true, then, back, window, cx);
    }

    // ------------------------------------------------------------------ добавить и списать

    fn ask_adjust(&mut self, kind: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.shown else { return };
        if self.asking.is_some() {
            return;
        }
        if !Status::get(cx).online {
            return toast::fail(kassa::i18n::t(kassa::goods::OFFLINE), cx);
        }
        self.asking = Some(kind);
        cx.notify();
        let goods = cx.entity().downgrade();
        bridge::run(
            window,
            cx,
            move |kassa| -> Result<(AdjustInfo, Card), String> {
                let info = bridge::typed::<AdjustInfo>(kassa.adjust_info()?)?;
                Ok((info, kassa.product_info(id)?))
            },
            move |this, answer, window, cx| {
                this.asking = None;
                cx.notify();
                let (info, card) = match answer {
                    Ok(answer) => answer,
                    Err(problem) => return toast::fail(problem, cx),
                };
                let title = if kind == "add" { t!("Добавить товар") } else { t!("Списать товар") };
                if !info.manager && !info.has_manager {
                    let text = if Status::get(cx).warehouse() {
                        t!(
                            "Добавлять и списывать товар может только менеджер. У этого склада менеджера нет: обратитесь к администраторам."
                        )
                    } else {
                        t!(
                            "Добавлять и списывать товар может только менеджер. У этого магазина менеджера нет: обратитесь к администраторам."
                        )
                    };
                    let confirm = ui::Confirm { title, text: vec![text], ok: t!("Понятно"), ..Default::default() };
                    let back = goods.clone();
                    let close = goods.clone();
                    return ui::confirm(
                        window,
                        cx,
                        480.,
                        confirm,
                        move |_, window, cx| {
                            window.close_dialog(cx);
                            back.update(cx, |g, cx| g.focus_scan(window, cx)).ok();
                        },
                        move |window, cx| {
                            close.update(cx, |g, cx| g.focus_scan(window, cx)).ok();
                        },
                    );
                }
                AdjustForm::open(kind, card, info.manager, goods.clone(), window, cx);
            },
        );
    }

    // ------------------------------------------------------------------ минимум и удаление

    /// «Изменить минимум» (askMinimum): вошёл менеджер — подтверждение не нужно.
    fn ask_minimum(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.shown else { return };
        if self.asking.is_some() {
            return;
        }
        if !Status::get(cx).online {
            return toast::fail(kassa::i18n::t(kassa::goods::OFFLINE_MINIMUM), cx);
        }
        self.asking = Some("minimum");
        cx.notify();
        let goods = cx.entity().downgrade();
        bridge::run(
            window,
            cx,
            move |kassa| -> Result<(AdjustInfo, Card), String> {
                let info = bridge::typed::<AdjustInfo>(kassa.adjust_info()?)?;
                Ok((info, kassa.product_info(id)?))
            },
            move |this, answer, window, cx| {
                this.asking = None;
                cx.notify();
                match answer {
                    Ok((info, card)) => CardForm::open(Act::Minimum, card.product, info.manager, goods, window, cx),
                    Err(problem) => toast::fail(problem, cx),
                }
            },
        );
    }

    /// «Удалить товар» (askRemove), только на складе. Сначала сервер говорит, можно ли: товар на
    /// остатке или в пути не удалить.
    fn ask_remove(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(product) = self.card.as_ref().map(|card| card.product.clone()) else {
            return;
        };
        if self.asking.is_some() {
            return;
        }
        if !Status::get(cx).online {
            return toast::fail(kassa::i18n::t(kassa::goods::OFFLINE_REMOVE), cx);
        }
        self.asking = Some("remove");
        cx.notify();
        let goods = cx.entity().downgrade();
        let id = product.id;
        bridge::run(
            window,
            cx,
            move |kassa| kassa.removal_info(id).and_then(bridge::typed::<Removal>),
            move |this, answer, window, cx| {
                this.asking = None;
                cx.notify();
                match answer {
                    Ok(info) => CardForm::open(Act::Remove { unused: info.unused }, product, info.manager, goods, window, cx),
                    Err(problem) => {
                        let confirm = ui::Confirm {
                            title: t!("Удалить нельзя"),
                            text: vec![problem],
                            ok: t!("Понятно"),
                            ..Default::default()
                        };
                        let close = goods.clone();
                        ui::confirm(
                            window,
                            cx,
                            480.,
                            confirm,
                            move |_, window, cx| {
                                window.close_dialog(cx);
                                goods.update(cx, |g, cx| g.focus_scan(window, cx)).ok();
                            },
                            move |window, cx| {
                                close.update(cx, |g, cx| g.focus_scan(window, cx)).ok();
                            },
                        );
                    }
                }
            },
        );
    }

    /// Остаток и минимум рядом, под ними полоска до минимума и что с этим делать (levelBlock).
    fn level(&self, p: &Product, cx: &mut Context<Self>) -> Div {
        let c = *look::colors(cx);
        let low = p.is_low();
        let (tint, state) = match (p.minimum > 0, low) {
            (false, _) => (c.muted, t!("Минимум не задан")),
            (true, false) => (c.success, t!("Хватает")),
            (true, true) if Status::get(cx).warehouse() => (c.error, t!("Мало: пора заказать у поставщика")),
            (true, true) => (c.error, t!("Мало: пора заказать со склада")),
        };
        let scale = p.stock.max(p.minimum).max(1) as f32 * 1.25;
        let number = |label: String, value: String, ink: Hsla| {
            v_flex()
                .flex_none()
                .child(div().text_sm().text_color(c.muted).child(label))
                .child(div().text_size(px(25.6)).line_height(px(31.)).font_bold().text_color(ink).child(value))
        };
        let minimum = if p.minimum > 0 { num::with_unit(p.minimum, &p.unit) } else { t!("не задан") };
        let button = Button::new("minimum")
            .label(if p.minimum > 0 { t!("Изменить минимум") } else { t!("Задать минимум") })
            .loading(self.asking == Some("minimum"))
            .disabled(self.asking.is_some())
            .on_click(cx.listener(|this, _, window, cx| this.ask_minimum(window, cx)));
        v_flex()
            .gap_2()
            .px_4()
            .py_3()
            .rounded(px(14.))
            .border_1()
            .border_color(c.rule)
            .bg(c.ink.opacity(0.04))
            .child(
                h_flex()
                    .gap_6()
                    .items_end()
                    .child(number(t!("Здесь"), num::with_unit(p.stock, &p.unit), if low { c.error } else { c.ink }))
                    .child(number(t!("Минимум здесь"), minimum, c.ink))
                    .child(div().flex_1())
                    .child(button),
            )
            .child(
                div()
                    .relative()
                    .h(px(10.))
                    .rounded(px(4.))
                    .bg(c.ink.opacity(0.12))
                    .child(div().h_full().rounded(px(4.)).bg(tint).w(relative(p.stock.max(0) as f32 / scale)))
                    .when(p.minimum > 0, |el| {
                        let at = relative(p.minimum as f32 / scale);
                        el.child(div().absolute().top(px(-3.)).left(at).w(px(2.)).h(px(16.)).bg(c.ink))
                    }),
            )
            .child(div().text_sm().text_color(tint).when(p.minimum > 0, |el| el.font_semibold()).child(state))
    }

    // ------------------------------------------------------------------ вид

    fn render_list(&self, cx: &mut Context<Self>) -> AnyElement {
        let shop = !Status::get(cx).warehouse();
        if self.listed.is_some() && self.found.is_empty() {
            return ui::blank(vec![t!("Ничего не нашлось").into()], cx).into_any_element();
        }
        let theme = cx.theme();
        let (muted, danger) = (theme.muted_foreground, theme.danger);
        let (on, hover) = (ui::row_on(cx), ui::row_hover(cx));
        v_flex()
            .children(self.found.iter().map(|p| {
                let id = p.id;
                h_flex()
                    .id(("product", id as u64))
                    .role(Role::Row)
                    .aria_label(p.name.clone())
                    .px_3()
                    .py_2()
                    .gap_3()
                    .items_center()
                    .rounded(px(12.))
                    .cursor_pointer()
                    .when(self.shown == Some(id), |el| el.bg(on))
                    .hover(|el| el.bg(hover))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(div().truncate().child(p.name.clone()))
                            .when(!p.sku.is_empty(), |el| el.child(div().text_xs().text_color(muted).child(p.sku.clone()))),
                    )
                    .when(shop, |el| el.child(div().w(px(84.)).flex_none().text_right().child(num::money(p.price))))
                    .child(div().w(px(90.)).flex_none().text_right().text_color(muted).child(if p.minimum > 0 {
                        num::with_unit(p.minimum, &p.unit)
                    } else {
                        "—".to_string()
                    }))
                    .child(
                        div()
                            .w(px(104.))
                            .flex_none()
                            .text_right()
                            .when(p.is_low(), |el| el.text_color(danger))
                            .child(num::with_unit(p.stock, &p.unit)),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.list.focus(window, cx);
                        this.open(id, window, cx);
                    }))
            }))
            .into_any_element()
    }

    fn render_card(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(card) = &self.card else {
            return ui::blank(vec![t!("Выберите товар в списке или отсканируйте его.").into()], cx).into_any_element();
        };
        let p = &card.product;
        let danger = cx.theme().danger;
        let red = |qty: i64, el: Div| if qty <= 0 { el.text_color(danger) } else { el };
        let mut facts: Vec<(SharedString, AnyElement)> = vec![
            (t!("Артикул").into(), if p.sku.is_empty() { "—".to_string() } else { p.sku.clone() }.into_any_element()),
            (t!("Единица").into(), kassa::i18n::unit(&p.unit).into_any_element()),
            (t!("Цена продажи").into(), t!("{sum} сум", sum = num::money(p.price)).into_any_element()),
            (
                t!("Штрихкоды").into(),
                if card.barcodes.is_empty() { t!("нет") } else { card.barcodes.join(", ") }.into_any_element(),
            ),
        ];
        if p.is_marked {
            facts.push((t!("Маркировка").into(), t!("код с каждой штуки").into_any_element()));
        }
        let stocks: Vec<(SharedString, AnyElement)> = card
            .warehouses
            .iter()
            .map(|w| (w.name.clone().into(), red(w.qty, div()).child(num::with_unit(w.qty, &p.unit)).into_any_element()))
            .collect();
        let (manager, warehouse) = (Status::get(cx).manager, Status::get(cx).warehouse());
        let act = |kind: &'static str, label: String, cx: &mut Context<Self>| {
            Button::new(kind)
                .label(label)
                .loading(self.asking == Some(kind))
                .disabled(self.asking.is_some())
                .on_click(cx.listener(move |this, _, window, cx| this.ask_adjust(kind, window, cx)))
        };
        v_flex()
            .gap_3()
            .child(ui::title(p.name.clone(), cx))
            .child(self.level(p, cx))
            .child(ui::dl(facts, 140., cx))
            .when(!stocks.is_empty(), |el| {
                el.child(div().pt_2().font_semibold().child(t!("На складах"))).child(ui::dl(stocks, 200., cx))
            })
            .child(
                h_flex()
                    .pt_2()
                    .gap_2()
                    .child(act("add", t!("Добавить"), cx))
                    .child(act("writeoff", t!("Списать"), cx))
                    // «Удалить товар» в стороне, чтобы не нажать по ошибке.
                    .when(warehouse, |el| {
                        el.child(div().flex_1()).child(
                            Button::new("remove")
                                .label(t!("Удалить товар"))
                                .text_color(danger)
                                .loading(self.asking == Some("remove"))
                                .disabled(self.asking.is_some())
                                .on_click(cx.listener(|this, _, window, cx| this.ask_remove(window, cx))),
                        )
                    }),
            )
            .when(!manager, |el| {
                el.child(ui::muted(
                    if warehouse {
                        t!(
                            "Добавить, списать, изменить минимум и удалить товар может менеджер: программа попросит его логин и пароль."
                        )
                    } else {
                        t!("Добавить, списать и изменить минимум может менеджер: программа попросит его логин и пароль.")
                    },
                    cx,
                ))
            })
            .into_any_element()
    }
}

impl Render for GoodsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        ui::placeholder(&self.search, t!("Название, артикул или штрихкод"), window, cx);
        let shop = !Status::get(cx).warehouse();
        let list = self.render_list(cx);
        let card = self.render_card(cx);
        let more = self.found.len() >= SHOWN;
        let finder = div()
            .capture_action(cx.listener(|this, _: &MoveDown, window, cx| {
                this.down(window, cx);
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|this, _: &Escape, window, cx| {
                if !this.text(cx).is_empty() {
                    this.search.update(cx, |s, cx| s.set_value("", window, cx));
                    this.load(false, window, cx);
                }
            }))
            .flex_1()
            .min_w_0()
            .child(look::field(Input::new(&self.search).large().id("goods-search").aria_label(t!("Поиск товара")), cx));
        // «Новый товар»: окно как на складе; цифры из поиска — готовый штрихкод.
        let create = Button::new("goods-new")
            .flex_none()
            .h(px(44.))
            .px_4()
            .label(t!("Новый товар"))
            .on_click(cx.listener(|this, _, window, cx| this.ask_new_product(window, cx)));
        let finder = h_flex().gap_2().child(finder).child(create);
        let head = ui::head(cx)
            .child(div().flex_1().child(t!("Товар")))
            .when(shop, |el| el.child(div().w(px(84.)).flex_none().text_right().child(t!("Цена"))))
            .child(div().w(px(90.)).flex_none().text_right().child(t!("Минимум")))
            .child(div().w(px(104.)).flex_none().text_right().child(t!("Здесь")));
        h_flex()
            .id("goods")
            .size_full()
            .p(px(12.))
            .gap(px(12.))
            .items_start()
            .child(
                ui::panel(v_flex().w(relative(0.46)).h_full().p_4().gap_2(), cx).child(finder).child(head).child(
                    div()
                        .id("products")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .track_focus(&self.list)
                        .capture_action(cx.listener(|this, _: &MoveUp, window, cx| {
                            this.step(false, window, cx);
                            cx.stop_propagation();
                        }))
                        .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                            match event.keystroke.key.as_str() {
                                "down" => this.step(true, window, cx),
                                "up" => this.step(false, window, cx),
                                _ => return,
                            }
                            cx.stop_propagation();
                        }))
                        .child(list)
                        .when(more, |el| el.child(ui::muted(t!("Показаны первые 60, уточните поиск"), cx).p_3())),
                ),
            )
            .child(
                ui::panel(v_flex().flex_1().min_w_0().h_full(), cx)
                    .child(div().id("card").size_full().overflow_y_scroll().p_5().child(card)),
            )
    }
}

// ---------------------------------------------------------------------- окно «Добавить» / «Списать»

pub struct AdjustForm {
    kind: &'static str,
    card: Card,
    /// Вошёл менеджер: подтверждение не нужно.
    manager: bool,
    /// Один номер на окно: повтор после обрыва связи не проведёт изменение дважды.
    uuid: String,
    reasons: Vec<String>,
    amount: Entity<InputState>,
    reason: Entity<InputState>,
    login: Entity<InputState>,
    password: Entity<InputState>,
    problem: String,
    busy: bool,
    goods: WeakEntity<GoodsView>,
    _subs: Vec<Subscription>,
}

impl AdjustForm {
    fn open(kind: &'static str, card: Card, manager: bool, goods: WeakEntity<GoodsView>, window: &mut Window, cx: &mut App) {
        let warehouse = Status::get(cx).warehouse();
        let form = cx.new(|cx| {
            let mut input = |cx: &mut Context<Self>| cx.new(|cx| InputState::new(window, cx));
            let (amount, reason, login) = (input(cx), input(cx), input(cx));
            let password = cx.new(|cx| InputState::new(window, cx).masked(true));
            // Подсказки причин зависят от набранного.
            let subs = vec![cx.subscribe(&reason, |_, _, event: &InputEvent, cx| {
                if let InputEvent::Change = event {
                    cx.notify();
                }
            })];
            Self {
                kind,
                card,
                manager,
                uuid: uuid::Uuid::new_v4().to_string(),
                reasons: reasons(kind, warehouse),
                amount,
                reason,
                login,
                password,
                problem: String::new(),
                busy: false,
                goods: goods.clone(),
                _subs: subs,
            }
        });
        let focus = form.read(cx).amount.read(cx).focus_handle(cx);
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
            move |window, cx| {
                goods.update(cx, |g, cx| g.focus_scan(window, cx)).ok();
            },
        );
    }

    fn value(field: &Entity<InputState>, cx: &App) -> String {
        field.read(cx).value().to_string()
    }

    fn select_amount(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.amount.update(cx, |f, cx| {
            f.focus(window, cx);
            f.select_all(window, cx);
        });
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        // Обязательные поля (required в форме app.js): пустое получает курсор, запроса нет.
        let mut required = vec![&self.amount, &self.reason];
        if !self.manager {
            required.extend([&self.login, &self.password]);
        }
        if let Some(empty) = required.into_iter().find(|f| Self::value(f, cx).trim().is_empty()) {
            empty.update(cx, |f, cx| f.focus(window, cx));
            return;
        }
        self.problem.clear();
        let qty = Self::value(&self.amount, cx);
        if let Err(problem) = checked_amount(&qty, self.card.product.whole) {
            self.problem = kassa::i18n::t(problem);
            self.select_amount(window, cx);
            cx.notify();
            return;
        }
        let manager = (!self.manager)
            .then(|| Manager { username: Self::value(&self.login, cx), password: Self::value(&self.password, cx) });
        let (kind, id, reason, uuid) = (self.kind, self.card.product.id, Self::value(&self.reason, cx), self.uuid.clone());
        self.busy = true;
        cx.notify();
        bridge::run(
            window,
            cx,
            move |kassa| kassa.adjust(kind, id, &qty, &reason, manager.as_ref(), &uuid).and_then(bridge::typed::<Adjusted>),
            |this, result, window, cx| {
                this.busy = false;
                this.password.update(cx, |f, cx| f.set_value("", window, cx));
                match result {
                    Ok(done) => {
                        let unit = &this.card.product.unit;
                        let (was, now) = (num::with_unit(done.before, unit), num::with_unit(done.after, unit));
                        let text = t!("Остаток обновлён: было {was}, стало {now}", was = was, now = now);
                        window.close_dialog(cx);
                        toast::show(text, cx);
                        let id = this.card.product.id;
                        this.goods
                            .update(cx, |g, cx| {
                                g.open(id, window, cx);
                                g.focus_scan(window, cx);
                            })
                            .ok();
                        shell::refresh(window, cx);
                    }
                    Err(problem) => {
                        // Пароль стёрт: менеджеру ввести его снова. Ответ называет место («… не менеджер
                        // «Магазин»») на любом языке — значит, вошёл не менеджер этого места, не тот логин.
                        let store = Status::get(cx).store.clone();
                        let field = if this.manager {
                            &this.amount
                        } else if !store.is_empty() && problem.contains(&store) {
                            &this.login
                        } else {
                            &this.password
                        };
                        field.update(cx, |f, cx| f.focus(window, cx));
                        this.problem = problem;
                    }
                }
                cx.notify();
            },
        );
    }
}

impl Render for AdjustForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = &self.card.product;
        let title = if self.kind == "add" { t!("Добавить товар") } else { t!("Списать товар") };
        let typed = Self::value(&self.reason, cx);
        let this = cx.entity().downgrade();
        let chips =
            h_flex().gap_1().flex_wrap().children(suggested(&self.reasons, &typed).into_iter().enumerate().map(|(ix, text)| {
                let this = this.clone();
                Button::new(("reason", ix)).small().outline().label(text.clone()).on_click(move |_, window, cx| {
                    this.update(cx, |form, cx| {
                        form.reason.update(cx, |f, cx| {
                            f.set_value(text.clone(), window, cx);
                            f.focus(window, cx);
                        });
                        cx.notify();
                    })
                    .ok();
                })
            }));
        let border = cx.theme().border;
        let busy = self.busy;
        v_flex()
            .gap_3()
            .child(ui::title(title, cx))
            .child(div().child(p.name.clone()))
            .child(ui::muted(t!("Сейчас: {qty}", qty = num::with_unit(p.stock, &p.unit)), cx))
            .child(ui::field(
                t!("Количество, {unit}", unit = kassa::i18n::unit(&p.unit)),
                look::input(Input::new(&self.amount), cx).large().id("adjust-qty"),
                None,
                cx,
            ))
            .child(ui::field(
                t!("Причина"),
                v_flex().gap_1p5().child(look::input(Input::new(&self.reason), cx).id("adjust-reason")).child(chips),
                None,
                cx,
            ))
            .when(!self.manager, |el| {
                el.child(
                    v_flex()
                        .gap_2()
                        .p_3()
                        .rounded(px(14.))
                        .border_1()
                        .border_color(border)
                        .child(div().font_semibold().child(t!("Подтверждение менеджера")))
                        .child(ui::muted(t!("Остатки меняет менеджер: попросите его ввести логин и пароль."), cx))
                        .child(ui::field(t!("Логин"), look::input(Input::new(&self.login), cx).id("adjust-login"), None, cx))
                        .child(ui::field(
                            t!("Пароль"),
                            look::input(Input::new(&self.password), cx).id("adjust-password"),
                            None,
                            cx,
                        )),
                )
            })
            .child(ui::problem(&self.problem, cx))
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("adjust-submit")
                            .primary()
                            .label(t!("Провести"))
                            .loading(busy)
                            .disabled(busy)
                            .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx))),
                    )
                    .child(Button::new("adjust-cancel").label(t!("Отмена")).disabled(busy).on_click(cx.listener(
                        |this, _, window, cx| {
                            window.close_dialog(cx);
                            this.goods.update(cx, |g, cx| g.focus_scan(window, cx)).ok();
                        },
                    ))),
            )
    }
}

#[cfg(test)]
mod tests {
    // Не `use super::*`: вместе с gpui_kit::* пришёл бы его макрос `test` вместо обычного #[test].
    use super::{checked_amount, reasons, suggested};

    #[test]
    fn reasons_and_suggestions() {
        assert_eq!(reasons("add", false), ["Нашёлся при пересчёте", "Вернули без чека", "Ошибка в приходе"]);
        assert_eq!(reasons("writeoff", false).last().map(String::as_str), Some("Для нужд магазина"));
        assert_eq!(reasons("writeoff", true).last().map(String::as_str), Some("Для нужд склада"));
        let all = reasons("writeoff", false);
        assert_eq!(suggested(&all, "").len(), 5);
        assert_eq!(suggested(&all, "пор"), ["Порча"]);
        // Набрано целиком: подсказывать нечего.
        assert!(suggested(&all, "брак").is_empty());
    }

    #[test]
    fn amount_is_checked_before_the_request() {
        assert_eq!(checked_amount("2", true), Ok(2000));
        assert_eq!(checked_amount("0,5", false), Ok(500));
        assert_eq!(checked_amount("1,5", true), Err("Нужно целое число больше нуля"));
        assert_eq!(checked_amount("0", false), Err("Нужно число больше нуля"));
        assert_eq!(checked_amount("abc", false), Err("Нужно число больше нуля"));
        assert_eq!(checked_amount("4780000000", true), Err("Похоже на штрихкод. Введите количество"));
        assert_eq!(checked_amount("4780000000017", true), Err("Нужно целое число больше нуля"));
    }
}
