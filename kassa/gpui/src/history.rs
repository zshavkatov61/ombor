//! Чеки и возвраты (drawHistory в app.js): последние чеки кассы, поиск по номеру, чек целиком,
//! копия чека и возврат строк наличными или на карту. Сколько можно вернуть и хватит ли наличных,
//! решает kassa/core (refund); здесь только то, что видит кассир.

use crate::bridge::{self};
use crate::look;
use crate::sale::{self, Sold};
use crate::{num, shell, toast, ui};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Sizable as _, StyledExt as _,
    button::Button,
    h_flex,
    input::{Input, InputEvent, InputState},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use kassa::db::{Receipt, RefundLine};
use kassa::{msg, t};

/// Что можно вернуть по чеку: только продажу, где есть что возвращать.
fn can_return(r: &Receipt) -> bool {
    r.kind == "sale" && r.items.iter().any(|i| i.returnable > 0)
}

/// «наличные 10 000, карта 5 000» или «0».
fn paid(r: &Receipt) -> String {
    let mut parts: Vec<String> = Vec::new();
    if r.cash != 0 {
        parts.push(t!("наличные {sum}", sum = num::money(r.cash)));
    }
    if r.card != 0 {
        parts.push(t!("карта {sum}", sum = num::money(r.card)));
    }
    if parts.is_empty() { "0".into() } else { parts.join(", ") }
}

/// Строки возврата из полей «Вернуть»: пустое поле — ноль. Ошибка (ключ перевода): не число.
fn refund_lines(typed: &[(i64, String)]) -> Result<Vec<RefundLine>, &'static str> {
    let mut lines = Vec::new();
    for (pos, text) in typed {
        let value =
            num::parse(if text.is_empty() { "0" } else { text }, num::QTY).ok_or(msg!("Проверьте количество для возврата"))?;
        if value != 0 {
            lines.push(RefundLine { pos: *pos, qty: value });
        }
    }
    Ok(lines)
}

pub struct HistoryView {
    search: Entity<InputState>,
    receipts: Vec<Receipt>,
    loaded: bool,
    /// По какому номеру показан список (None — последние чеки).
    number: Option<i64>,
    open: Option<usize>,
    /// Поля «Вернуть» открытого чека: (pos строки, поле).
    fields: Vec<(i64, Entity<InputState>)>,
    refunding: Option<bool>,
    printing: bool,
    /// Номер последнего чтения списка: ответ устаревшего не показывается.
    turn: u64,
    list: FocusHandle,
    _subs: Vec<Subscription>,
}

impl HistoryView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx));
        let subs = vec![cx.subscribe_in(&search, window, |this, _, event: &InputEvent, window, cx| {
            if let InputEvent::Change = event {
                let number = num::receipt_number(&this.search.read(cx).value());
                this.load(number, None, window, cx);
            }
        })];
        Self {
            search,
            receipts: Vec::new(),
            loaded: false,
            number: None,
            open: None,
            fields: Vec::new(),
            refunding: None,
            printing: false,
            turn: 0,
            list: cx.focus_handle(),
            _subs: subs,
        }
    }

    /// Вкладка открыта: поиск пуст, последние чеки, первый открыт (drawHistory()).
    pub fn shown(&mut self, selected: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        self.search.update(cx, |s, cx| s.set_value("", window, cx));
        self.load(None, selected, window, cx);
        self.list.focus(window, cx);
    }

    fn load(&mut self, number: Option<i64>, selected: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        self.turn += 1;
        let mine = self.turn;
        bridge::run(
            window,
            cx,
            move |kassa| kassa.history(number),
            move |this, list, window, cx| {
                if mine != this.turn {
                    return;
                }
                match list {
                    Ok(list) => {
                        let ix = selected.and_then(|uuid| list.iter().position(|r| r.uuid == uuid)).unwrap_or(0);
                        this.receipts = list;
                        this.number = number;
                        this.loaded = true;
                        this.open = None;
                        if !this.receipts.is_empty() {
                            this.select(ix, window, cx);
                        }
                    }
                    Err(problem) => toast::fail(problem, cx),
                }
                cx.notify();
            },
        );
    }

    /// Открывает чек: поля «Вернуть» для строк, которые ещё можно вернуть.
    fn select(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(r) = self.receipts.get(ix) else { return };
        self.open = Some(ix);
        self.fields = if can_return(r) {
            r.items
                .iter()
                .map(|item| {
                    let disabled = item.returnable <= 0;
                    let field = cx.new(|cx| {
                        let mut field = InputState::new(window, cx).placeholder("0");
                        field.set_disabled(disabled, cx);
                        field
                    });
                    (item.pos, field)
                })
                .collect()
        } else {
            Vec::new()
        };
        cx.notify();
    }

    fn step(&mut self, down: bool, window: &mut Window, cx: &mut Context<Self>) {
        let n = self.receipts.len();
        if n == 0 {
            return;
        }
        let ix = match (self.open, down) {
            (None, _) => 0,
            (Some(ix), true) => (ix + 1).min(n - 1),
            (Some(ix), false) => ix.saturating_sub(1),
        };
        if Some(ix) != self.open {
            self.select(ix, window, cx);
        }
    }

    /// «Вернуть всё»: в каждое поле всё, что ещё можно вернуть.
    fn fill_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(r) = self.open.and_then(|ix| self.receipts.get(ix)) else { return };
        for item in r.items.iter().filter(|i| i.returnable > 0) {
            if let Some((_, field)) = self.fields.iter().find(|(pos, _)| *pos == item.pos) {
                let text = num::qty(item.returnable);
                field.update(cx, |f, cx| f.set_value(text, window, cx));
            }
        }
    }

    fn refund(&mut self, to_card: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.refunding.is_some() {
            return;
        }
        let Some(r) = self.open.and_then(|ix| self.receipts.get(ix)) else { return };
        let origin = r.uuid.clone();
        let typed: Vec<(i64, String)> =
            self.fields.iter().map(|(pos, f)| (*pos, f.read(cx).value().trim().to_string())).collect();
        let lines = match refund_lines(&typed) {
            Ok(lines) => lines,
            Err(problem) => return toast::fail(kassa::i18n::t(problem), cx),
        };
        self.refunding = Some(to_card);
        cx.notify();
        bridge::run(
            window,
            cx,
            move |kassa| kassa.refund(&origin, &lines, to_card).and_then(bridge::typed::<Sold>),
            |this, result, window, cx| {
                this.refunding = None;
                cx.notify();
                match result {
                    Ok(sold) => {
                        let uuid = sold.receipt.uuid.clone();
                        sale::show_done(sold, window, cx);
                        shell::refresh(window, cx);
                        // Возврат стал новым чеком: список заново, открыт он.
                        this.search.update(cx, |s, cx| s.set_value("", window, cx));
                        this.load(None, Some(uuid), window, cx);
                    }
                    Err(problem) => toast::fail(problem, cx),
                }
            },
        );
    }

    fn reprint(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(r) = self.open.and_then(|ix| self.receipts.get(ix)) else { return };
        if self.printing {
            return;
        }
        let uuid = r.uuid.clone();
        self.printing = true;
        cx.notify();
        bridge::run(
            window,
            cx,
            move |kassa| kassa.reprint(&uuid),
            |this, result, _, cx| {
                this.printing = false;
                match result {
                    Ok(()) => toast::show(t!("Копия напечатана"), cx),
                    Err(problem) => toast::fail(problem, cx),
                }
                cx.notify();
            },
        );
    }

    // ------------------------------------------------------------------ вид

    fn render_list(&self, cx: &mut Context<Self>) -> AnyElement {
        if self.loaded && self.receipts.is_empty() {
            let text = if self.number.is_some() {
                t!("Чека с таким номером нет на этой кассе")
            } else {
                t!("Чеков ещё не было")
            };
            return ui::blank(vec![text.into()], cx).into_any_element();
        }
        let muted = cx.theme().muted_foreground;
        let (on, hover) = (ui::row_on(cx), ui::row_hover(cx));
        v_flex()
            .children(self.receipts.iter().enumerate().map(|(ix, r)| {
                let ret = r.kind == "return";
                h_flex()
                    .id(("receipt", ix))
                    .role(Role::Row)
                    .aria_label(t!("№{number}", number = r.number))
                    .px_3()
                    .py_2()
                    .gap_3()
                    .items_center()
                    .rounded(px(12.))
                    .cursor_pointer()
                    .when(self.open == Some(ix), |el| el.bg(on))
                    .hover(|el| el.bg(hover))
                    .child(div().w(px(70.)).flex_none().font_medium().child(t!("№{number}", number = r.number)))
                    .child(div().w(px(100.)).flex_none().text_color(muted).child(num::time(&r.sold_at)))
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_1()
                            .when(ret, |el| el.child(ui::tag(t!("Возврат"), ui::Tint::Plain, cx)))
                            .when(r.error.is_some(), |el| el.child(ui::tag(t!("Не принят"), ui::Tint::Bad, cx))),
                    )
                    .child(div().flex_none().text_right().child(format!("{}{}", if ret { "−" } else { "" }, num::money(r.total))))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.list.focus(window, cx);
                        this.select(ix, window, cx);
                    }))
            }))
            .into_any_element()
    }

    fn render_details(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let r = self.open.and_then(|ix| self.receipts.get(ix))?;
        let theme = cx.theme();
        let (muted, danger) = (theme.muted_foreground, theme.danger);
        let refund = can_return(r);
        let server: AnyElement = if r.synced {
            t!("чек принят").into_any_element()
        } else if let Some(error) = &r.error {
            div().text_color(danger).child(t!("не принят: {error}", error = error)).into_any_element()
        } else {
            t!("ждёт отправки").into_any_element()
        };
        let facts = ui::dl(
            vec![
                (t!("Время").into(), num::time(&r.sold_at).into_any_element()),
                (t!("Кассир").into(), r.cashier.clone().into_any_element()),
                (t!("Оплата").into(), paid(r).into_any_element()),
                (t!("Сервер").into(), server),
            ],
            110.,
            cx,
        );
        let head = ui::head(cx)
            .child(div().flex_1().child(t!("Товар")))
            .child(div().w(px(120.)).text_right().child(t!("Количество")))
            .child(div().w(px(110.)).text_right().child(t!("Сумма")))
            .when(refund, |el| el.child(div().w(px(100.)).text_right().child(t!("Вернуть"))));
        let rows = r.items.iter().map(|item| {
            let field = self.fields.iter().find(|(pos, _)| *pos == item.pos).map(|(_, f)| f.clone());
            h_flex()
                .px_3()
                .py_1p5()
                .gap_3()
                .items_center()
                .border_t_1()
                .border_color(ui::row_rule(cx))
                .child(v_flex().flex_1().min_w_0().child(item.name.clone()).when(refund && item.returnable < item.qty, |el| {
                    el.child(
                        div().text_xs().text_color(muted).child(t!("Осталось вернуть {qty}", qty = num::qty(item.returnable))),
                    )
                }))
                .child(div().w(px(120.)).text_right().child(num::with_unit(item.qty, &item.unit)))
                .child(div().w(px(110.)).text_right().child(num::money(item.total)))
                .when_some(field.filter(|_| refund), |el, field| {
                    el.child(
                        div().w(px(100.)).child(
                            look::input(Input::new(&field), cx)
                                .id(("return", item.pos as u64))
                                .aria_label(t!("Вернуть: {name}", name = item.name))
                                .disabled(item.returnable <= 0),
                        ),
                    )
                })
        });
        let total = h_flex()
            .px_3()
            .py_1p5()
            .gap_3()
            .border_t_1()
            .border_color(ui::row_rule(cx))
            .font_semibold()
            .child(div().flex_1().child(t!("Итого")))
            .child(div().w(px(110.)).text_right().child(num::money(r.total)))
            .when(refund, |el| el.child(div().w(px(100.))));
        let busy = self.refunding;
        let buttons = h_flex()
            .pt_2()
            .gap_2()
            .flex_wrap()
            .when(refund, |el| {
                el.child(
                    Button::new("refund-all")
                        .label(t!("Вернуть всё"))
                        .disabled(busy.is_some())
                        .on_click(cx.listener(|this, _, window, cx| this.fill_all(window, cx))),
                )
                .child(
                    Button::new("refund-cash")
                        .label(t!("Вернуть наличными"))
                        .loading(busy == Some(false))
                        .disabled(busy.is_some())
                        .on_click(cx.listener(|this, _, window, cx| this.refund(false, window, cx))),
                )
                .child(
                    Button::new("refund-card")
                        .label(t!("Вернуть на карту"))
                        .loading(busy == Some(true))
                        .disabled(busy.is_some())
                        .on_click(cx.listener(|this, _, window, cx| this.refund(true, window, cx))),
                )
            })
            .child(
                Button::new("receipt-copy")
                    .label(t!("Напечатать копию"))
                    .loading(self.printing)
                    .disabled(self.printing)
                    .on_click(cx.listener(|this, _, window, cx| this.reprint(window, cx))),
            );
        Some(
            v_flex()
                .gap_3()
                .child(ui::title(
                    if r.kind == "sale" {
                        t!("Чек №{number}", number = r.number)
                    } else {
                        t!("Возврат №{number}", number = r.number)
                    },
                    cx,
                ))
                .child(facts)
                .child(v_flex().child(head).children(rows).child(total))
                .child(buttons)
                .into_any_element(),
        )
    }
}

impl Render for HistoryView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        ui::placeholder(&self.search, t!("Номер чека"), window, cx);
        let list = self.render_list(cx);
        let details = self.render_details(cx);
        h_flex()
            .id("history")
            .size_full()
            .p(px(12.))
            .gap(px(12.))
            .items_start()
            .child(
                ui::panel(v_flex().w(relative(0.42)).h_full().p_4().gap_3(), cx)
                    .child(look::field(Input::new(&self.search).large().id("receipt-number").aria_label(t!("Номер чека")), cx))
                    .child(
                        div()
                            .id("receipts")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .track_focus(&self.list)
                            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                                match event.keystroke.key.as_str() {
                                    "down" => this.step(true, window, cx),
                                    "up" => this.step(false, window, cx),
                                    _ => return,
                                }
                                cx.stop_propagation();
                            }))
                            .child(list),
                    ),
            )
            .child(
                ui::panel(v_flex().flex_1().min_w_0().h_full(), cx)
                    .child(div().id("receipt").size_full().overflow_y_scroll().p_5().children(details)),
            )
    }
}

#[cfg(test)]
mod tests {
    // Не `use super::*`: вместе с gpui_kit::* пришёл бы его макрос `test` вместо обычного #[test].
    use super::refund_lines;

    #[test]
    fn refund_lines_from_the_fields() {
        let typed = vec![(1, "2".to_string()), (2, String::new()), (3, "0,5".to_string()), (4, "0".to_string())];
        let lines = refund_lines(&typed).unwrap();
        let got: Vec<(i64, i64)> = lines.iter().map(|l| (l.pos, l.qty)).collect();
        assert_eq!(got, [(1, 2000), (3, 500)]);
        assert!(refund_lines(&[(1, String::new())]).unwrap().is_empty());
        assert_eq!(refund_lines(&[(1, "abc".to_string())]).err(), Some("Проверьте количество для возврата"));
    }
}
