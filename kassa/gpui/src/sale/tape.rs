//! «Лента» (drawTape в app.js, «Экран продажи «Лента»» в style.css): чек лентой кассового аппарата
//! слева, выбранная строка крупно с − и +, цифры для количества, внизу полоса «К оплате» и кнопки
//! способа оплаты. Чек тот же, что у обычного экрана.

use super::{Line, SaleView, per_unit};
use crate::look::{self, Palette};
use crate::num::{self, Way};
use crate::{icons, toast};
use gpui_kit::component::{
    Disableable as _, StyledExt as _,
    button::{Button, ButtonCustomVariant, ButtonVariants as _},
    h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use kassa::t;
use std::sync::OnceLock;

/// Клавиши цифр, по три в ряд (как .keys в app.js).
const KEYS: [&str; 12] = ["7", "8", "9", "4", "5", "6", "1", "2", "3", ",", "0", "⌫"];

/// Моноширинный шрифт ленты (--font-tape: ui-monospace, Menlo, Consolas…), если он есть в системе;
/// нет — шрифт текста оформления.
fn tape_font(cx: &App) -> Option<&'static str> {
    static FONT: OnceLock<Option<&'static str>> = OnceLock::new();
    *FONT.get_or_init(|| {
        let names = cx.text_system().all_font_names();
        ["SF Mono", "Menlo", "Consolas", "DejaVu Sans Mono", "Liberation Mono"]
            .into_iter()
            .find(|font| names.iter().any(|name| name == font))
    })
}

impl SaleView {
    pub(super) fn render_tape(&mut self, shift: i64, cx: &mut Context<Self>) -> AnyElement {
        let p = *look::colors(cx);
        // Крупно — выбранная строка, по умолчанию последняя.
        let focus = self.focus_line.and_then(|id| self.lines.iter().position(|l| l.id == id)).or(self.lines.len().checked_sub(1));
        v_flex()
            .id("sale")
            .size_full()
            .p(px(12.))
            .gap(px(12.))
            .child(self.finder(cx))
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .gap(px(16.))
                    .child(self.tape_column(shift, focus, &p, cx))
                    .child(self.focus_area(focus, &p, cx)),
            )
            .child(self.tape_bar(&p, cx))
            .into_any_element()
    }

    /// Лента чека: магазин, касса и смена сверху, строки «цена × количество» с суммой, внизу итог.
    fn tape_column(&self, shift: i64, focus: Option<usize>, p: &Palette, cx: &mut Context<Self>) -> Stateful<Div> {
        let tape = look::tape(p);
        let status = crate::bridge::Status::get(cx).clone();
        // Смена на ленте — шрифтом текста и цветами бумаги.
        let mut on_paper = *p;
        on_paper.muted = tape.muted;
        let head = v_flex()
            .flex_none()
            .w_full()
            .items_center()
            .gap(px(2.))
            .pb(px(10.))
            .border_b(px(1.5))
            .border_dashed()
            .border_color(tape.rule)
            .child(div().font_bold().child(status.store.clone()))
            .child(div().child(status.device.clone()))
            .child(self.shift_row(shift, &on_paper, false, cx).w_full().mt_2().font_family(p.fonts.body).text_size(px(14.)));
        let rows = self.lines.iter().enumerate().map(|(ix, line)| {
            let product = &line.product;
            let id = line.id;
            let on = Some(ix) == focus;
            div()
                .id(("tape-line", id))
                .flex_none()
                .w_full()
                .flex()
                .flex_col()
                .gap(px(2.))
                .p(px(8.))
                .rounded(px(6.))
                .cursor_pointer()
                .when(on, |el| el.bg(tape.on))
                .child(div().font_semibold().child(product.name.clone()))
                .child(
                    h_flex()
                        .justify_between()
                        .gap_3()
                        .child(div().min_w_0().truncate().text_color(tape.muted).child(format!(
                            "{} × {}",
                            num::money(product.price),
                            num::with_unit(line.qty, &product.unit)
                        )))
                        .child(div().flex_none().font_bold().child(num::money(num::line_total(product.price, line.qty)))),
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.focus_line = Some(id);
                    this.pad.clear();
                    this.focus_scan(window, cx);
                    cx.notify();
                }))
        });
        let empty = self
            .lines
            .is_empty()
            .then(|| div().flex_none().py_4().text_color(tape.muted).child(t!("Чек пуст. Отсканируйте первый товар.")));
        let total_row = |name: String, value: String| h_flex().justify_between().child(name).child(value);
        let discount = if self.discount > 0 { format!("−{}", num::money(self.discount)) } else { "0".into() };
        let foot = v_flex()
            .flex_none()
            .gap_1()
            .pt(px(10.))
            .border_t(px(1.5))
            .border_dashed()
            .border_color(tape.rule)
            .child(total_row(t!("Позиций"), self.lines.len().to_string()))
            .child(total_row(t!("Скидка"), discount))
            .child(total_row(t!("Итого"), num::money(self.total())).text_size(px(19.2)).font_bold());
        v_flex()
            .id("tape")
            .flex_none()
            .w(px(380.))
            .min_w(px(300.))
            .h_full()
            .overflow_y_scroll()
            .track_scroll(&self.tape_scroll)
            .px(px(20.))
            .py(px(16.))
            .gap(px(2.))
            .rounded(px(4.))
            .bg(tape.bg)
            .text_color(tape.ink)
            .text_size(px(14.))
            .font_family(tape_font(cx).unwrap_or(p.fonts.body))
            .shadow(vec![look::shadow(hsla(177. / 360., 0.33, 0.09, 0.14), 0., 6., 14., 0., false)])
            .child(head)
            .children(rows)
            .children(empty)
            .child(div().flex_1().min_h(px(8.)))
            .child(foot)
    }

    /// Карточка выбранной строки и цифры; пустой чек — подсказка на всё место.
    fn focus_area(&self, focus: Option<usize>, p: &Palette, cx: &mut Context<Self>) -> Div {
        let Some(line) = focus.and_then(|ix| self.lines.get(ix)) else {
            return v_flex()
                .flex_1()
                .h_full()
                .p_8()
                .gap_2()
                .text_color(p.muted)
                .child(div().text_lg().child(t!("Чек пуст. Отсканируйте первый товар.")))
                .child(t!("Чтобы пробить несколько штук, введите 3* и отсканируйте."));
        };
        h_flex().flex_1().min_w_0().h_full().gap(px(16.)).child(self.focus_card(line, p, cx)).child(self.keypad(line, p, cx))
    }

    fn focus_card(&self, line: &Line, p: &Palette, cx: &mut Context<Self>) -> Div {
        let product = &line.product;
        let id = line.id;
        let off = !line.mark.is_empty();
        let big = |key: &'static str, sign: i64, plus: bool, label: String| {
            div()
                .id((key, id))
                .role(Role::Button)
                .aria_label(label)
                .flex_none()
                .size(px(68.))
                .rounded(px(20.))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(32.))
                .bg(if plus { p.accent_2 } else { p.paper_2 })
                .text_color(if plus { p.surface } else { p.accent_2 })
                .child(if plus { "+" } else { "−" })
                .map(|el| {
                    if off {
                        el.opacity(0.4)
                    } else {
                        el.cursor_pointer().on_click(cx.listener(move |this, _, window, cx| {
                            this.step(id, sign, window, cx);
                            this.focus_scan(window, cx);
                        }))
                    }
                })
        };
        card(v_flex().flex_1().min_w_0().h_full().gap_3().p(px(24.)), p)
            .child(div().text_color(p.muted).child(t!("Последний товар")))
            .child(look::display(div().text_size(px(32.)).line_height(px(35.)), cx).child(product.name.clone()))
            .child(div().text_color(p.muted).child(per_unit(product)))
            .child(div().flex_1())
            .child(
                h_flex()
                    .gap_3()
                    .items_center()
                    .child(big("big-less", -1, false, t!("Меньше: {name}", name = product.name)))
                    .child(
                        v_flex()
                            .flex_1()
                            .items_center()
                            .child(div().text_size(px(40.)).line_height(px(44.)).font_bold().child(num::qty(line.qty)))
                            .child(div().text_size(px(13.)).text_color(p.muted).child(kassa::i18n::unit(&product.unit))),
                    )
                    .child(big("big-more", 1, true, t!("Больше: {name}", name = product.name))),
            )
            .child(
                h_flex()
                    .justify_between()
                    .items_center()
                    .gap_3()
                    .pt_3()
                    .border_t_1()
                    .border_color(p.rule)
                    .child(
                        h_flex()
                            .gap_1()
                            .child(t!("Сумма"))
                            .child(div().font_bold().child(num::money(num::line_total(product.price, line.qty)))),
                    )
                    .child(
                        Button::new("focus-remove")
                            .custom(
                                ButtonCustomVariant::new(cx).color(p.surface).foreground(p.error).hover(p.paper_3).active(p.rule),
                            )
                            .h(px(32.))
                            .px_2()
                            .border_1()
                            .border_color(p.rule_2)
                            .text_sm()
                            .label(t!("Убрать из чека"))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.remove(id, window, cx);
                            })),
                    ),
            )
    }

    /// Цифры: набранное сверху (пусто — количество строки), клавиши 3 × 4, «Поставить количество».
    fn keypad(&self, line: &Line, p: &Palette, cx: &mut Context<Self>) -> Div {
        let id = line.id;
        let whole = line.product.whole;
        let off = !line.mark.is_empty();
        let key = |ix: usize, key: &'static str| {
            let erase = key == "⌫";
            div()
                .id(("pad-key", ix))
                .role(Role::Button)
                .aria_label(if erase { t!("Стереть") } else { key.to_string() })
                .flex_1()
                .h_full()
                .min_h(px(48.))
                .rounded(px(14.))
                .flex()
                .items_center()
                .justify_center()
                .bg(p.paper_2)
                .hover(|el| el.bg(p.paper_3))
                .text_size(px(22.4))
                .font_semibold()
                .text_color(p.ink)
                .cursor_pointer()
                .map(|el| if erase { el.child(svg().path(icons::ERASE).size(px(24.)).text_color(p.ink)) } else { el.child(key) })
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.pad = num::pad_key(&this.pad, key, whole);
                    cx.notify();
                }))
        };
        let rows = KEYS
            .chunks(3)
            .enumerate()
            .map(|(row, keys)| h_flex().flex_1().gap_2().children(keys.iter().enumerate().map(|(i, k)| key(row * 3 + i, k))));
        let shown = if self.pad.is_empty() { num::qty(line.qty) } else { self.pad.clone() };
        card(v_flex().w(px(260.)).flex_none().h_full().gap_3().p_4(), p)
            .child(div().text_color(p.muted).child(t!("Количество")))
            .child(
                div().px(px(10.)).py_1().rounded(px(10.)).bg(p.paper_2).text_right().text_size(px(25.6)).font_bold().child(shown),
            )
            .child(v_flex().flex_1().gap_2().children(rows))
            .child(
                Button::new("pad-apply")
                    .primary()
                    .w_full()
                    .h(px(40.))
                    .label(t!("Поставить количество"))
                    // Недоступная — бледная кнопка цвета оплаты, как .btn:disabled.
                    .when(self.pad.is_empty() || off, |b| b.bg(p.accent.opacity(0.55)).text_color(p.accent_ink.opacity(0.55)))
                    .disabled(self.pad.is_empty() || off)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        let Some(amount) = num::checked_qty(&this.pad, whole) else {
                            return toast::fail(
                                if whole {
                                    t!("Нужно целое число больше нуля")
                                } else {
                                    t!("Нужно число больше нуля")
                                },
                                cx,
                            );
                        };
                        this.set_qty(id, amount, window, cx);
                        this.focus_scan(window, cx);
                    })),
            )
    }

    /// Полоса внизу (#totals.tape-bar): «К оплате, сум», кнопки «Скидка» и «Очистить чек», справа
    /// «Наличными F9» и «Картой», «Вместе» — окно оплаты сразу этим способом.
    fn tape_bar(&self, p: &Palette, cx: &mut Context<Self>) -> Div {
        let empty = self.lines.is_empty();
        let cash = self.pay_button(t!("Наличными"), Some(Way::Cash), cx).into_any_element();
        let white = |a: f32| hsla(0., 0., 1., a);
        // Кнопки на бирюзовой полосе: без заливки, белая рамка 1,5 px и белая подпись (как «Картой»).
        let outline = |el: Stateful<Div>, label: String| {
            el.role(Role::Button)
                .aria_label(label.clone())
                .flex()
                .items_center()
                .justify_center()
                .rounded(p.radius_input)
                .border(px(1.5))
                .border_color(white(0.55))
                .text_color(white(1.))
                .font_medium()
                .child(label)
                .when(empty, |el| el.opacity(0.5))
                .when(!empty, |el| el.cursor_pointer().hover(|el| el.bg(white(0.12))))
        };
        // «Скидка» и «Очистить чек» — кнопками поменьше, не ссылками.
        let small = |id: &'static str, label: String| outline(div().id(id).h(px(40.)).px_4().text_size(px(15.)), label);
        let way = |id: &'static str, label: String, way: Way| {
            outline(div().id(id).flex_1().h(px(48.)), label)
                .when(!empty, |el| el.on_click(cx.listener(move |this, _, window, cx| this.pay_with(way, window, cx))))
        };
        let total = self.total();
        let (card, mixed) = (way("tape-card", t!("Картой"), Way::Card), way("tape-mixed", t!("Вместе"), Way::Mixed));
        h_flex()
            .flex_none()
            .flex_wrap()
            .items_center()
            .gap(px(24.))
            .px(px(24.))
            .py(px(20.))
            .rounded(p.radius_panel)
            .bg(p.accent_2)
            .text_color(white(1.))
            .child(
                v_flex()
                    .flex_1()
                    .min_w(px(260.))
                    .child(div().text_color(white(0.85)).child(t!("К оплате, сум")))
                    .child(
                        div()
                            .text_size(px(56.))
                            .line_height(px(62.))
                            .font_family(p.fonts.total)
                            .font_semibold()
                            .child(num::money(total)),
                    )
                    .child(
                        h_flex()
                            .mt_2()
                            .gap_2()
                            .child(
                                small("tape-discount", t!("Скидка")).when(!empty, |el| {
                                    el.on_click(cx.listener(|this, _, window, cx| this.ask_discount(window, cx)))
                                }),
                            )
                            .child(
                                small("tape-clear", t!("Очистить чек")).when(!empty, |el| {
                                    el.on_click(cx.listener(|this, _, window, cx| this.clear_cart(window, cx)))
                                }),
                            ),
                    ),
            )
            .child(
                v_flex()
                    .w(px(340.))
                    .flex_shrink(1.)
                    .gap(px(10.))
                    .child(cash)
                    .child(h_flex().gap(px(10.)).child(card).child(mixed)),
            )
    }
}

/// Белая карточка на экране «Ленты» (.focus-card, .keypad): заливка панели и тонкая рамка.
fn card(el: Div, p: &Palette) -> Div {
    el.rounded(p.radius_panel).bg(p.surface).shadow(vec![look::shadow(p.rule, 0., 0., 0., 1., false)])
}
