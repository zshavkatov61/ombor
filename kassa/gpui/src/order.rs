//! Заказ со склада (drawOrder в app.js): склад, его товары с остатком там и у нас, заявка из
//! выбранных строк с количеством, комментарий, отправка. Номер заявки (uuid) один, пока её не
//! отправили: повтор после обрыва связи сервер второй раз не создаст.

use crate::bridge::{self};
use crate::look;
use crate::{num, shell, toast, ui};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Input, InputEvent, InputState},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use kassa::t;
use serde::Deserialize;
use std::collections::HashMap;

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
struct Warehouse {
    id: i64,
    #[serde(deserialize_with = "bridge::text")]
    name: String,
}

/// Товар склада (Kassa::warehouse_goods): остаток там и у нас.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
struct Good {
    id: i64,
    #[serde(deserialize_with = "bridge::text")]
    name: String,
    #[serde(deserialize_with = "bridge::text")]
    unit: String,
    whole: bool,
    there: i64,
    here: i64,
}

#[derive(Clone, Copy, Debug, Default, Deserialize)]
#[serde(default)]
struct Sent {
    id: i64,
    number: i64,
}

/// Строка заявки и её поле количества.
struct Item {
    good: Good,
    field: Entity<InputState>,
}

/// Количество строки заявки или None, если его надо проверить (пусто, ноль, дробное у штучного).
fn ordered(text: &str, whole: bool) -> Option<i64> {
    num::parse(text, num::QTY).filter(|qty| *qty != 0 && !(whole && qty % 1000 != 0))
}

pub struct OrderView {
    warehouses: Option<Vec<Warehouse>>,
    warehouse: Option<i64>,
    items: Vec<Item>,
    uuid: String,
    search: Entity<InputState>,
    goods: Vec<Good>,
    goods_loaded: bool,
    comment: Entity<InputState>,
    sending: bool,
    turn: u64,
    _subs: Vec<Subscription>,
}

impl OrderView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx));
        let comment = cx.new(|cx| InputState::new(window, cx));
        let subs = vec![cx.subscribe_in(&search, window, |this, _, event: &InputEvent, window, cx| {
            if let InputEvent::Change = event {
                this.load(window, cx);
            }
        })];
        Self {
            warehouses: None,
            warehouse: None,
            items: Vec::new(),
            uuid: uuid::Uuid::new_v4().to_string(),
            search,
            goods: Vec::new(),
            goods_loaded: false,
            comment,
            sending: false,
            turn: 0,
            _subs: subs,
        }
    }

    /// Сервер сменили: заявка собиралась из каталога прежнего сервера.
    pub fn forget(&mut self, cx: &mut Context<Self>) {
        self.warehouse = None;
        self.items.clear();
        self.uuid = uuid::Uuid::new_v4().to_string();
        cx.notify();
    }

    /// Вкладка открыта: склады заново, поиск пуст, заявка остаётся (drawOrder()).
    pub fn shown(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search.update(cx, |s, cx| s.set_value("", window, cx));
        self.comment.update(cx, |s, cx| s.set_value("", window, cx));
        bridge::run(
            window,
            cx,
            |kassa| kassa.warehouses().and_then(bridge::typed::<Vec<Warehouse>>),
            |this, list, window, cx| {
                let list = list.unwrap_or_else(|problem| {
                    toast::fail(problem, cx);
                    Vec::new()
                });
                if !list.iter().any(|w| Some(w.id) == this.warehouse) {
                    this.warehouse = list.first().map(|w| w.id);
                    this.items.clear();
                }
                let any = !list.is_empty();
                this.warehouses = Some(list);
                if any {
                    this.load(window, cx);
                }
                cx.notify();
            },
        );
    }

    fn choose(&mut self, warehouse: i64, window: &mut Window, cx: &mut Context<Self>) {
        if self.warehouse == Some(warehouse) {
            return;
        }
        self.warehouse = Some(warehouse);
        self.items.clear();
        self.comment.update(cx, |s, cx| s.set_value("", window, cx));
        self.load(window, cx);
        cx.notify();
    }

    fn load(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(warehouse) = self.warehouse else { return };
        self.turn += 1;
        let mine = self.turn;
        let text = self.search.read(cx).value().to_string();
        bridge::run(
            window,
            cx,
            move |kassa| kassa.warehouse_goods(warehouse, &text).and_then(bridge::typed::<Vec<Good>>),
            move |this, goods, _, cx| {
                if mine != this.turn {
                    return;
                }
                match goods {
                    Ok(goods) => {
                        this.goods = goods;
                        this.goods_loaded = true;
                    }
                    Err(problem) => toast::fail(problem, cx),
                }
                cx.notify();
            },
        );
    }

    /// Щелчок по товару склада: строка заявки (одна штука), курсор в её количество.
    fn add(&mut self, good: Good, window: &mut Window, cx: &mut Context<Self>) {
        let id = good.id;
        if !self.items.iter().any(|i| i.good.id == id) {
            let field = cx.new(|cx| InputState::new(window, cx).default_value(num::qty(1000)));
            self.items.push(Item { good, field });
        }
        if let Some(item) = self.items.iter().find(|i| i.good.id == id) {
            item.field.update(cx, |f, cx| {
                f.focus(window, cx);
                f.select_all(window, cx);
            });
        }
        cx.notify();
    }

    fn remove(&mut self, id: i64, cx: &mut Context<Self>) {
        self.items.retain(|i| i.good.id != id);
        cx.notify();
    }

    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(warehouse) = self.warehouse else { return };
        if self.sending {
            return;
        }
        let mut items = HashMap::new();
        for item in &self.items {
            match ordered(&item.field.read(cx).value(), item.good.whole) {
                Some(qty) => items.insert(item.good.id.to_string(), qty),
                None => return toast::fail(t!("«{name}»: проверьте количество", name = item.good.name), cx),
            };
        }
        let (uuid, comment) = (self.uuid.clone(), self.comment.read(cx).value().to_string());
        self.sending = true;
        cx.notify();
        bridge::run(
            window,
            cx,
            move |kassa| kassa.order(&uuid, warehouse, &items, &comment).and_then(bridge::typed::<Sent>),
            |this, sent, window, cx| {
                this.sending = false;
                cx.notify();
                match sent {
                    Ok(sent) => {
                        this.items.clear();
                        this.uuid = uuid::Uuid::new_v4().to_string();
                        this.comment.update(cx, |s, cx| s.set_value("", window, cx));
                        toast::show(t!("Заявка №{number} отправлена на склад", number = sent.number), cx);
                        // Не внутри update этого экрана: вкладка поставок открывается через окно кассы.
                        window.defer(cx, move |window, cx| shell::show_supply(sent.id, window, cx));
                    }
                    Err(problem) => toast::fail(problem, cx),
                }
            },
        );
    }

    fn render_goods(&self, cx: &mut Context<Self>) -> AnyElement {
        if self.goods_loaded && self.goods.is_empty() {
            return ui::blank(vec![t!("На складе такого нет").into()], cx).into_any_element();
        }
        let danger = cx.theme().danger;
        let hover = ui::row_hover(cx);
        v_flex()
            .children(self.goods.iter().map(|g| {
                let good = g.clone();
                h_flex()
                    .id(("good", g.id as u64))
                    .role(Role::Row)
                    .aria_label(g.name.clone())
                    .px_3()
                    .py_2()
                    .gap_3()
                    .items_center()
                    .rounded(px(12.))
                    .cursor_pointer()
                    .hover(|el| el.bg(hover))
                    .child(div().flex_1().min_w_0().child(g.name.clone()))
                    .child(div().w(px(120.)).flex_none().text_right().child(num::with_unit(g.there, &g.unit)))
                    .child(
                        div()
                            .w(px(90.))
                            .flex_none()
                            .text_right()
                            .when(g.here <= 0, |el| el.text_color(danger))
                            .child(num::qty(g.here)),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| this.add(good.clone(), window, cx)))
            }))
            .into_any_element()
    }

    fn render_draft(&self, cx: &mut Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        if self.items.is_empty() {
            return v_flex()
                .gap_3()
                .child(ui::title(t!("Заявка"), cx))
                .child(ui::muted(t!("Нажмите на товар слева, чтобы добавить его в заявку."), cx))
                .into_any_element();
        }
        let border = ui::row_rule(cx);
        v_flex()
            .gap_3()
            .child(ui::title(t!("Заявка"), cx))
            .child(v_flex().children(self.items.iter().map(|item| {
                let id = item.good.id;
                h_flex()
                    .px_1()
                    .py_1p5()
                    .gap_3()
                    .items_center()
                    .border_b_1()
                    .border_color(border)
                    .child(div().flex_1().min_w_0().child(item.good.name.clone()))
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                div().w(px(96.)).child(
                                    look::input(Input::new(&item.field), cx)
                                        .id(("order-qty", id as u64))
                                        .aria_label(t!("Заказать: {name}", name = item.good.name)),
                                ),
                            )
                            .child(div().w(px(48.)).text_color(muted).child(kassa::i18n::unit(&item.good.unit))),
                    )
                    .child(
                        Button::new(("order-remove", id as u64))
                            // Обычная кнопка, как .btn.small.remove: у outline тёмная тема заливает фон цветом рамки.
                            .small()
                            .label(t!("Убрать"))
                            .on_click(cx.listener(move |this, _, _, cx| this.remove(id, cx))),
                    )
            })))
            .child(look::input(Input::new(&self.comment), cx).id("order-comment").aria_label(t!("Комментарий для склада")))
            .child(
                h_flex().child(
                    Button::new("order-send")
                        .primary()
                        .label(t!("Отправить заявку"))
                        .loading(self.sending)
                        .disabled(self.sending)
                        .on_click(cx.listener(|this, _, window, cx| this.send(window, cx))),
                ),
            )
            .into_any_element()
    }
}

impl Render for OrderView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        ui::placeholder(&self.search, t!("Название или штрихкод"), window, cx);
        ui::placeholder(&self.comment, t!("Комментарий для склада"), window, cx);
        let Some(warehouses) = self.warehouses.clone() else {
            return div().into_any_element();
        };
        if warehouses.is_empty() {
            return div()
                .size_full()
                .p_4()
                .child(ui::panel(v_flex().w(px(560.)), cx).child(ui::blank(
                    vec![
                        t!("К магазину не подключён ни один склад. Это делает компания в веб-кабинете или администратор.").into(),
                    ],
                    cx,
                )))
                .into_any_element();
        }
        let this = cx.entity().downgrade();
        let pick = ui::pick(
            "warehouse",
            warehouses.iter().map(|w| (w.id, SharedString::from(w.name.clone()))).collect(),
            self.warehouse,
            move |id, window, cx| {
                this.update(cx, |view, cx| view.choose(id, window, cx)).ok();
            },
        );
        let head = ui::head(cx)
            .child(div().flex_1().child(t!("Товар")))
            .child(div().w(px(120.)).text_right().child(t!("На складе")))
            .child(div().w(px(90.)).text_right().child(t!("У нас")));
        let goods = self.render_goods(cx);
        let draft = self.render_draft(cx);
        h_flex()
            .id("order")
            .size_full()
            .p(px(12.))
            .gap(px(12.))
            .items_start()
            .child(
                ui::panel(v_flex().w(relative(0.5)).h_full().p_4().gap_2(), cx)
                    .child(pick)
                    .child(look::field(Input::new(&self.search).large().id("order-search").aria_label(t!("Поиск на складе")), cx))
                    .child(head)
                    .child(div().id("order-goods").flex_1().min_h_0().overflow_y_scroll().child(goods)),
            )
            .child(
                ui::panel(v_flex().flex_1().min_w_0().h_full(), cx)
                    .child(div().id("order-draft").size_full().overflow_y_scroll().p_5().child(draft)),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    // Не `use super::*`: вместе с gpui_kit::* пришёл бы его макрос `test` вместо обычного #[test].
    use super::ordered;

    #[test]
    fn order_quantities_are_checked_before_sending() {
        assert_eq!(ordered("3", true), Some(3000));
        assert_eq!(ordered("2,5", false), Some(2500));
        for (text, whole) in [("", false), ("0", false), ("2,5", true), ("abc", false)] {
            assert_eq!(ordered(text, whole), None, "{text}");
        }
    }
}
