//! Экран продажи: строка сканера, корзина (DataTable), итоги, оплата (Dialog), тосты.

use crate::catalog::{Catalog, Product};
use crate::look::{self, Glass, Look};
use crate::num::{self, MONEY, QTY};
use crate::toast::{self, Kind};
use gpui_kit::component::{
    ActiveTheme as _, Sizable as _, StyledExt as _, WindowExt as _,
    button::{Button, ButtonVariants as _},
    dialog::DialogEntrance,
    h_flex,
    input::{Input, InputEvent, InputState},
    table::{Column, DataTable, TableDelegate, TableState},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::{
    cell::Cell,
    rc::Rc,
    time::{Duration, Instant},
};

actions!(sale, [Pay, RemoveLine, FocusScan]);

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("f9", Pay, Some("Sale")),
        KeyBinding::new("f8", RemoveLine, Some("Sale")),
        KeyBinding::new("f4", FocusScan, Some("Sale")),
    ]);
}

pub struct Line {
    pub product_id: u32,
    pub name: SharedString,
    pub unit: &'static str,
    /// Тысячные.
    pub qty: i64,
    /// Тийины.
    pub price: i64,
}

impl Line {
    fn sum(&self) -> i64 {
        num::line_total(self.price, self.qty)
    }
}

pub struct Cart {
    pub lines: Vec<Line>,
    /// Строка, которую только что добавили или увеличили: (строка, номер вспышки, когда).
    pulse: Option<(usize, u64, Instant)>,
    pulses: u64,
}

impl Cart {
    pub fn total(&self) -> i64 {
        self.lines.iter().map(Line::sum).sum()
    }

    fn add(&mut self, product: &Product, qty: i64) -> usize {
        let row = if let Some(ix) = self.lines.iter().position(|l| l.product_id == product.id) {
            self.lines[ix].qty += qty;
            ix
        } else {
            self.lines.push(Line {
                product_id: product.id,
                name: product.name.clone().into(),
                unit: product.unit,
                qty,
                price: product.price,
            });
            self.lines.len() - 1
        };
        self.pulses += 1;
        self.pulse = Some((row, self.pulses, Instant::now()));
        row
    }

    fn text(&self, row: usize, col: usize) -> SharedString {
        let Some(line) = self.lines.get(row) else {
            return SharedString::default();
        };
        match col {
            0 => (row + 1).to_string().into(),
            1 => line.name.clone(),
            2 => format!("{} {}", num::pretty(line.qty, QTY), line.unit).into(),
            3 => num::pretty(line.price, MONEY).into(),
            _ => num::pretty(line.sum(), MONEY).into(),
        }
    }
}

impl TableDelegate for Cart {
    fn columns_count(&self, _: &App) -> usize {
        5
    }

    fn rows_count(&self, _: &App) -> usize {
        self.lines.len()
    }

    fn column(&self, col: usize, _: &App) -> Column {
        // Отступы ячеек рисуем сами, чтобы вспышка новой строки закрашивала ячейку целиком.
        match col {
            0 => Column::new("n", "№").width(px(56.)).text_right().p_0(),
            1 => Column::new("name", "Наименование").width(px(380.)).p_0(),
            2 => Column::new("qty", "Кол-во").width(px(110.)).text_right().p_0(),
            3 => Column::new("price", "Цена").width(px(120.)).text_right().p_0(),
            _ => Column::new("sum", "Сумма").width(px(140.)).text_right().p_0(),
        }
    }

    fn render_td(
        &mut self,
        row: usize,
        col: usize,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let text = self.text(row, col);
        let cell = div()
            .size_full()
            .px_3()
            .flex()
            .items_center()
            .when(col != 1, |d| d.justify_end())
            .when(col == 4, |d| d.font_semibold())
            .child(text);
        match self.pulse {
            // Вспышка новой строки: заливка гаснет по пружине SMOOTH, потом кадров нет.
            Some((pulse_row, n, at)) if pulse_row == row && at.elapsed() < Duration::from_millis(1500) => {
                let color = cx.theme().primary;
                let (duration, ease) = look::spring_easing(look::SMOOTH);
                cell.with_animation(
                    ("pulse", n * 8 + col as u64),
                    Animation::new(duration * 2).with_easing(ease),
                    move |cell, t| cell.bg(color.opacity(0.28 * (1.0 - t).clamp(0., 1.))),
                )
                .into_any_element()
            }
            _ => cell.into_any_element(),
        }
    }

    fn cell_label(&self, row: usize, col: usize, _: &App) -> Option<SharedString> {
        Some(self.text(row, col))
    }

    fn render_empty(&mut self, _: &mut Window, cx: &mut Context<TableState<Self>>) -> impl IntoElement {
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap_2()
            .text_color(cx.theme().muted_foreground)
            .child(div().text_xl().child("Корзина пуста"))
            .child("Отсканируйте штрихкод или введите код и нажмите Enter. «3*код» добавит 3 штуки.")
    }
}

/// Открытая оплата: форма живёт, пока открыт диалог.
struct Payment {
    form: Entity<PaymentForm>,
}

pub struct SaleView {
    catalog: Rc<Catalog>,
    scan: Entity<InputState>,
    table: Entity<TableState<Cart>>,
    pending_qty: Option<i64>,
    receipt_no: u32,
    payment: Option<Payment>,
    /// Нажата ли большая кнопка оплаты (мышью или F9): цель пружины PRESS.
    pressed: bool,
    log_scans: bool,
    _subs: Vec<Subscription>,
}

impl SaleView {
    pub fn new(catalog: Rc<Catalog>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let scan = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Штрихкод, «3*» для количества, Enter")
                .clean_on_escape()
        });
        let mut cart = Cart { lines: Vec::new(), pulse: None, pulses: 0 };
        if let Some(rows) = std::env::var("KASSA_DEMO_ROWS").ok().and_then(|v| v.parse::<usize>().ok()) {
            for product in catalog.products.iter().take(rows) {
                cart.add(product, 1000 + (product.id as i64 % 5) * 1000);
            }
            cart.pulse = None;
        }
        let table = cx.new(|cx| TableState::new(cart, window, cx).row_selectable(true));
        let subs = vec![cx.subscribe_in(&scan, window, |this, _, event: &InputEvent, window, cx| {
            if let InputEvent::PressEnter { .. } = event {
                this.on_scan(window, cx);
            }
        })];
        if std::env::var_os("KASSA_AUTOSCROLL").is_some() {
            Self::autoscroll(window, cx);
        }
        Self {
            catalog,
            scan,
            table,
            pending_qty: None,
            receipt_no: 1,
            payment: None,
            pressed: false,
            log_scans: std::env::var_os("KASSA_LOG_SCANS").is_some(),
            _subs: subs,
        }
    }

    /// Замер: прокручивает корзину по строке за кадр (вниз и вверх дважды), печатает
    /// статистику кадров (нужна сборка с --features profiler) и выходит.
    fn autoscroll(window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(1500)).await;
            let rows = this.update(cx, |this, cx| this.table.read(cx).delegate().lines.len()).unwrap_or(0);
            let path: Vec<usize> = (0..rows).chain((0..rows).rev()).chain(0..rows).chain((0..rows).rev()).collect();
            let started = Instant::now();
            for row in path.iter().copied() {
                this.update(cx, |this, cx| {
                    this.table.update(cx, |table, cx| {
                        table.scroll_to_row(row, cx);
                        table.set_selected_row(row, cx);
                    })
                })
                .ok();
                cx.background_executor().timer(Duration::from_millis(8)).await;
            }
            let elapsed = started.elapsed();
            this.update_in(cx, |_, window, cx| {
                println!("autoscroll: {} steps in {:.2}s", path.len(), elapsed.as_secs_f32());
                crate::print_frame_stats(window);
                cx.quit();
            })
            .ok();
        })
        .detach();
    }

    pub fn focus_scan(&self, window: &mut Window, cx: &mut App) {
        self.scan.update(cx, |scan, cx| scan.focus(window, cx));
    }

    fn on_scan(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let started = Instant::now();
        let text = self.scan.read(cx).value().to_string();
        self.scan.update(cx, |scan, cx| scan.set_value("", window, cx));
        let text = text.trim();
        if text.is_empty() {
            return;
        }
        let Some((qty, code)) = num::parse_scan(text) else {
            toast::show(Kind::Error, None, format!("Не понял «{text}»"), cx);
            return;
        };
        if code.is_empty() {
            self.pending_qty = Some(qty);
            cx.notify();
            return;
        }
        let qty = self.pending_qty.take().map_or(qty, |pending| pending * qty / 1000);
        match self.catalog.find(&code) {
            Some(product) => {
                let product = product.clone();
                self.table.update(cx, |table, cx| {
                    let row = table.delegate_mut().add(&product, qty);
                    table.refresh(cx);
                    table.set_selected_row(row, cx);
                    table.scroll_to_row(row, cx);
                    cx.notify();
                });
            }
            None => toast::show(Kind::Warning, Some("Нет товара"), format!("Товар со штрихкодом {code} не найден"), cx),
        }
        if self.log_scans {
            eprintln!("scan {code:?} x{} handled in {:?}", num::pretty(qty, QTY), started.elapsed());
        }
        cx.notify();
    }

    fn remove_line(&mut self, _: &RemoveLine, window: &mut Window, cx: &mut Context<Self>) {
        self.table.update(cx, |table, cx| {
            let row = table.selected_row().unwrap_or(usize::MAX);
            let cart = table.delegate_mut();
            cart.pulse = None;
            if row < cart.lines.len() {
                cart.lines.remove(row);
            } else {
                cart.lines.pop();
            }
            let len = cart.lines.len();
            table.refresh(cx);
            if len > 0 {
                table.set_selected_row(row.min(len - 1), cx);
            } else {
                table.clear_selection(cx);
            }
            cx.notify();
        });
        self.focus_scan(window, cx);
        cx.notify();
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

    fn on_pay_key(&mut self, _: &Pay, window: &mut Window, cx: &mut Context<Self>) {
        self.press_pay_button(cx);
        self.open_payment(window, cx);
    }

    fn open_payment(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if window.has_active_dialog(cx) {
            return;
        }
        let total = self.table.read(cx).delegate().total();
        if total == 0 {
            toast::show(Kind::Info, None, "Корзина пуста, оплачивать нечего", cx);
            return;
        }
        let cash = cx.new(|cx| InputState::new(window, cx).default_value(num::plain(total, MONEY)));
        let card = cx.new(|cx| InputState::new(window, cx).placeholder("0"));
        let form = cx.new(|cx| PaymentForm::new(total, cash.clone(), card.clone(), cx));
        self.payment = Some(Payment { form: form.clone() });

        // Enter в однострочном Input всплывает до диалога как ui::Confirm, а Escape как ui::Cancel.
        // Поэтому оплату проводит on_ok диалога, а не подписка на InputEvent::PressEnter:
        // подписка сработала бы уже после закрытия диалога.
        let this = cx.entity().downgrade();
        let first = Rc::new(Cell::new(true));
        window.open_dialog(cx, move |dialog, window, cx| {
            if first.replace(false) {
                cash.update(cx, |cash, cx| {
                    cash.focus(window, cx);
                    cash.select_all(window, cx);
                });
            }
            let (on_ok, on_button, on_close) = (this.clone(), this.clone(), this.clone());
            let glassy = Look::get(cx).glass;
            dialog
                .title("Оплата")
                .w(px(520.))
                // Въезд сверху по пружине SMOOTH (тема: easing_enter = сэмплы пружины).
                .entrance(DialogEntrance::FadeSlide)
                .when(glassy, |dialog| {
                    dialog
                        .bg(look::glass_fill(Glass::Overlay))
                        .border_color(hsla(0., 0., 1., 0.5))
                        .rounded(px(28.))
                        .shadow(look::glass_shadows(Glass::Overlay))
                })
                .child(form.clone())
                .footer(
                    h_flex()
                        .w_full()
                        .justify_end()
                        .gap_2()
                        .child(
                            Button::new("pay-cancel")
                                .label("Отмена  Esc")
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(Button::new("pay-ok").primary().label("Пробить чек  Enter").on_click(
                            move |_, window, cx| {
                                let done = on_button.update(cx, |this, cx| this.finish_payment(window, cx));
                                if done.unwrap_or(false) {
                                    window.close_dialog(cx);
                                }
                            },
                        )),
                )
                .on_ok(move |_, window, cx| {
                    on_ok.update(cx, |this, cx| this.finish_payment(window, cx)).unwrap_or(true)
                })
                .on_close(move |_, window, cx| {
                    on_close
                        .update(cx, |this, cx| {
                            this.payment = None;
                            this.focus_scan(window, cx);
                        })
                        .ok();
                })
        });
    }

    /// Проводит оплату. `true`, если чек пробит и диалог можно закрыть.
    fn finish_payment(&mut self, _: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(payment) = &self.payment else { return true };
        let form = payment.form.read(cx);
        let total = form.total;
        let (cash, card) = form.amounts(cx);
        let (Some(cash), Some(card)) = (cash, card) else {
            toast::show(Kind::Error, None, "Сумма введена неверно", cx);
            return false;
        };
        if card > total {
            toast::show(Kind::Error, None, "По карте нельзя больше суммы чека", cx);
            return false;
        }
        if cash + card < total {
            let rest = num::pretty(total - cash - card, MONEY);
            toast::show(Kind::Warning, None, format!("Не хватает {rest} сум"), cx);
            return false;
        }
        let change = cash + card - total;
        let receipt = self.receipt_no;
        self.receipt_no += 1;
        self.payment = None;
        self.table.update(cx, |table, cx| {
            let cart = table.delegate_mut();
            cart.lines.clear();
            cart.pulse = None;
            table.clear_selection(cx);
            table.refresh(cx);
            cx.notify();
        });
        let mut message = format!("Чек №{receipt} на {} сум пробит", num::pretty(total, MONEY));
        if change > 0 {
            message.push_str(&format!(". Сдача {} сум", num::pretty(change, MONEY)));
        }
        if self.log_scans {
            eprintln!("paid: {message}");
        }
        toast::show(Kind::Success, Some("Оплата прошла"), message, cx);
        cx.notify();
        true
    }

    /// Большая кнопка «Оплата F9»: стеклянная «капля» акцентного цвета, нажатие на пружине PRESS.
    fn pay_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let glassy = Look::get(cx).glass;
        let theme = cx.theme();
        let face = div()
            .size_full()
            .rounded(px(if glassy { 24. } else { 8. }))
            .flex()
            .items_center()
            .justify_center()
            .gap_3()
            .text_color(white())
            .map(|el| {
                if glassy {
                    el.bg(linear_gradient(
                        160.,
                        linear_color_stop(hsla(0.68, 0.62, 0.52, 0.92), 0.),
                        linear_color_stop(hsla(0.74, 0.58, 0.42, 0.92), 1.),
                    ))
                    .border_1()
                    .border_color(hsla(0., 0., 1., 0.35))
                    .shadow(look::glass_shadows(Glass::Regular))
                } else {
                    el.bg(theme.primary)
                }
            })
            .child(div().text_size(px(28.)).font_bold().child("Оплата"))
            .child(div().text_size(px(18.)).opacity(0.7).child("F9"));

        div()
            .id("pay")
            .h(px(76.))
            .w_full()
            .cursor_pointer()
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
            .on_click(cx.listener(|this, _, window, cx| this.open_payment(window, cx)))
            .child(face.with_spring(
                "pay-press",
                look::spring_animation(look::PRESS).to(self.pressed),
                |face, phase| {
                    // Трансформаций у элементов GPUI нет, поэтому «сжатие» — отступами.
                    let p = phase.0;
                    face.mx(px(6. * p)).my(px(4. * p)).opacity(1.0 - 0.12 * p.clamp(0., 1.))
                },
            ))
    }
}

impl Render for SaleView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let cart = self.table.read(cx).delegate();
        let total = cart.total();
        let lines = cart.lines.len();
        let pay_button = self.pay_button(cx).into_any_element();
        let theme = cx.theme();
        let pending = self.pending_qty;

        h_flex()
            .id("sale")
            .key_context("Sale")
            .on_action(cx.listener(Self::on_pay_key))
            .on_action(cx.listener(Self::remove_line))
            .on_action(cx.listener(|this, _: &FocusScan, window, cx| this.focus_scan(window, cx)))
            .size_full()
            .p_4()
            .gap_4()
            .items_start()
            .child(
                v_flex()
                    .flex_1()
                    .h_full()
                    .min_w_0()
                    .gap_3()
                    .child(
                        look::glass(h_flex().gap_3().items_center().p(px(6.)), Glass::Regular, px(18.), cx)
                            .child(div().flex_1().child(Input::new(&self.scan).large().aria_label("Штрихкод")))
                            .when_some(pending, |row, qty| {
                                row.child(
                                    div()
                                        .px_3()
                                        .py_1()
                                        .rounded_full()
                                        .bg(theme.warning)
                                        .text_color(theme.warning_foreground)
                                        .font_semibold()
                                        .child(format!("× {}", num::pretty(qty, QTY)))
                                        .with_spring(
                                            "qty-badge",
                                            look::spring_animation(look::BOUNCY).to(true).from(false),
                                            |el, phase| el.opacity(phase.0.clamp(0., 1.)).mr(px(24. * (1. - phase.0))),
                                        ),
                                )
                            }),
                    )
                    .child(
                        look::glass(div().flex_1().min_h_0().p(px(4.)), Glass::Thick, px(22.), cx)
                            .child(div().size_full().rounded(px(18.)).overflow_hidden().child(DataTable::new(&self.table).stripe(true))),
                    )
                    .child(
                        div()
                            .text_sm()
                            .opacity(0.75)
                            .child("F4 к сканеру · F8 удалить строку · F9 оплата · F12 статистика кадров"),
                    ),
            )
            .child(
                look::glass(v_flex().w(px(340.)).h_full().gap_3().p_5(), Glass::Thick, px(28.), cx)
                    .child(row("Позиций", lines.to_string()))
                    .child(row("Скидка", "0".to_string()))
                    .child(div().h(px(1.)).bg(hsla(0., 0., 1., 0.6)))
                    .child(div().opacity(0.7).child("Итого к оплате"))
                    .child(
                        div()
                            .text_size(px(40.))
                            .font_bold()
                            .line_height(px(48.))
                            .child(format!("{} сум", num::pretty(total, MONEY))),
                    )
                    .child(div().flex_1())
                    .child(pay_button),
            )
    }
}

fn row(label: &'static str, value: String) -> impl IntoElement {
    h_flex().justify_between().child(label).child(div().font_semibold().child(value))
}

/// Тело диалога оплаты: отдельный view, чтобы «Сдача» пересчитывалась на каждый ввод.
pub struct PaymentForm {
    total: i64,
    cash: Entity<InputState>,
    card: Entity<InputState>,
    _subs: Vec<Subscription>,
}

impl PaymentForm {
    fn new(total: i64, cash: Entity<InputState>, card: Entity<InputState>, cx: &mut Context<Self>) -> Self {
        let changed = |_: &mut Self, _: Entity<InputState>, event: &InputEvent, cx: &mut Context<Self>| {
            if let InputEvent::Change = event {
                cx.notify();
            }
        };
        let subs = vec![cx.subscribe(&cash, changed), cx.subscribe(&card, changed)];
        Self { total, cash, card, _subs: subs }
    }

    fn amounts(&self, cx: &App) -> (Option<i64>, Option<i64>) {
        (
            num::parse(&self.cash.read(cx).value(), MONEY),
            num::parse(&self.card.read(cx).value(), MONEY),
        )
    }
}

impl Render for PaymentForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (cash, card) = self.amounts(cx);
        let change = match (cash, card) {
            (Some(cash), Some(card)) if cash + card >= self.total => {
                format!("{} сум", num::pretty(cash + card - self.total, MONEY))
            }
            (Some(cash), Some(card)) => format!("не хватает {} сум", num::pretty(self.total - cash - card, MONEY)),
            _ => "неверная сумма".to_string(),
        };
        let theme = cx.theme();
        v_flex()
            .gap_3()
            .child(
                h_flex()
                    .justify_between()
                    .items_baseline()
                    .child("К оплате")
                    .child(div().text_size(px(28.)).font_bold().child(format!("{} сум", num::pretty(self.total, MONEY)))),
            )
            .child(field("Наличные", Input::new(&self.cash).large()))
            .child(field("Карта (Uzcard / Humo)", Input::new(&self.card).large()))
            .child(
                h_flex()
                    .justify_between()
                    .child(div().text_color(theme.muted_foreground).child("Сдача"))
                    .child(div().text_xl().font_semibold().child(change)),
            )
    }
}

fn field(label: &'static str, input: Input) -> impl IntoElement {
    v_flex().gap_1().child(div().text_sm().child(label)).child(input)
}
