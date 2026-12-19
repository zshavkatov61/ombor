//! «Витрина» и «Ледяная витрина» (drawShelf, markShelf, pickTile, askSaleAmount и drawShowcaseCart в
//! app.js, «Экран продажи «Витрина»» в style.css): слева сканер, категории и плитки товаров, справа
//! короткий чек — название, под ним − количество + и сумма — и оплата. Чек тот же, что у обычного экрана.

use super::{Line, SaleView, per_unit};
use crate::look::{self, Glass, Palette, Skin};
use crate::{bridge, icons, num, toast, ui};
use gpui_kit::component::{
    Disableable as _, Sizable as _, StyledExt as _, WindowExt as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Input, InputState},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use kassa::db::Product;
use kassa::{t, tn};

/// Плитка не уже 170, между плитками 12 (grid-template-columns: repeat(auto-fill, minmax(170px, 1fr))).
const TILE_MIN: f32 = 170.;
const GAP: f32 = 12.;
/// Кнопки − и + короткого чека (.mini-line .stepper в style.css).
const MINI_STEP: f32 = 40.;
/// Панель чека справа.
const RIGHT_W: f32 = 360.;

impl SaleView {
    /// Категории и плитки (drawShelf): выбранная категория или все.
    pub(super) fn load_shelf(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.shelf_turn += 1;
        let mine = self.shelf_turn;
        let category = self.category;
        bridge::run(
            window,
            cx,
            move |kassa| kassa.categories().and_then(|categories| Ok((categories, kassa.shelf(category)?))),
            move |this, result, _, cx| {
                if mine != this.shelf_turn {
                    return;
                }
                match result {
                    Ok((categories, shelf)) => {
                        this.categories = categories;
                        this.shelf = shelf;
                    }
                    Err(problem) => toast::fail(problem, cx),
                }
                cx.notify();
            },
        );
    }

    /// Плитка: штучный товар сразу в чек, весовой — сначала спросить сколько, маркированный — сканером.
    fn pick_tile(&mut self, product: Product, window: &mut Window, cx: &mut Context<Self>) {
        if product.is_marked {
            return toast::fail(t!("«{name}»: отсканируйте квадратный код маркировки", name = product.name), cx);
        }
        if product.whole {
            self.add(product, String::new(), None, window, cx);
            return self.focus_scan(window, cx);
        }
        self.ask_amount(product, None, 1000, window, cx);
    }

    /// Окно «Количество, {unit}» (askSaleAmount): для новой плитки (line None) или для строки чека.
    fn ask_amount(&mut self, product: Product, line: Option<u64>, current: i64, window: &mut Window, cx: &mut Context<Self>) {
        let sale = cx.entity().downgrade();
        let form = cx.new(|cx| SaleAmount::new(product, line, current, sale.clone(), window, cx));
        let focus = form.read(cx).field.read(cx).focus_handle(cx);
        let ok = form.downgrade();
        ui::open(
            window,
            cx,
            form,
            ui::Modal { width: 420., focus: Some(focus) },
            |_| false,
            move |window, cx| ok.update(cx, |form, cx| form.submit(window, cx)).unwrap_or(true),
            move |window, cx| {
                sale.update(cx, |sale, cx| sale.focus_scan(window, cx)).ok();
            },
        );
    }

    pub(super) fn render_showcase(&mut self, shift: i64, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let p = *look::colors(cx);
        // Столько плиток в ряд, сколько помещается по 170 (auto-fill), остаток делится поровну.
        let left = f32::from(window.viewport_size().width) - 2. * GAP - GAP - RIGHT_W;
        let columns = (((left + GAP) / (TILE_MIN + GAP)).floor() as usize).max(1);
        h_flex()
            .id("sale")
            .size_full()
            .p(px(GAP))
            .gap(px(GAP))
            .items_start()
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .gap(px(GAP))
                    .child(self.finder(cx))
                    .child(self.chips(&p, cx))
                    .child(self.tiles(columns, &p, cx)),
            )
            .child(self.mini_cart(shift, &p, cx))
            .into_any_element()
    }

    /// Место категории в списке: по нему цвет плитки и точки (а не по номеру категории).
    fn tint_of(&self, category: i64) -> Option<usize> {
        self.categories.iter().position(|c| c.id == category)
    }

    /// Категории: «Все» и категории каталога, у каждой точка своего цвета.
    fn chips(&self, p: &Palette, cx: &mut Context<Self>) -> Div {
        let icy = p.skin == Skin::IceShowcase;
        let chip = |ix: usize, id: Option<i64>, label: String| {
            let chosen = self.category == id;
            let dot = id.and_then(|id| self.tint_of(id)).map_or(p.surface, |place| look::tile(p, place).1);
            div()
                .id(("category", ix))
                .role(Role::Button)
                .aria_label(label.clone())
                .aria_selected(chosen)
                .flex_none()
                .h(px(40.))
                .pl(px(12.))
                .pr(px(16.))
                .flex()
                .items_center()
                .gap_2()
                .rounded_full()
                .font_semibold()
                .whitespace_nowrap()
                .cursor_pointer()
                .map(|el| match (chosen, icy) {
                    (true, _) => el.bg(p.ink).text_color(p.paper),
                    (false, true) => el.bg(p.surface.opacity(0.6)).text_color(p.ink),
                    (false, false) => el.bg(p.surface).text_color(p.ink),
                })
                .shadow(if icy { glass_ring() } else { vec![look::shadow(p.rule, 0., 0., 0., 1., false)] })
                .child(div().flex_none().size(px(10.)).rounded(px(3.)).bg(dot).shadow(vec![look::shadow(
                    hsla(0., 0., 0., 0.1),
                    0.,
                    0.,
                    0.,
                    1.,
                    true,
                )]))
                .child(label)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.category = id;
                    this.load_shelf(window, cx);
                    this.focus_scan(window, cx);
                }))
        };
        h_flex()
            .flex_none()
            .flex_wrap()
            .gap_2()
            .child(chip(0, None, t!("Все")))
            .children(self.categories.iter().enumerate().map(|(ix, c)| chip(ix + 1, Some(c.id), c.name.clone())))
    }

    /// Плитки товаров: название, цена (у весового — за единицу), остаток, «×n», если товар уже в чеке.
    fn tiles(&self, columns: usize, p: &Palette, cx: &mut Context<Self>) -> Stateful<Div> {
        let tile = |product: &Product| {
            let tint = self.tint_of(product.category).map(|place| look::tile(p, place));
            let fill = tint.map_or(look::tile_plain(p), |(fill, _)| fill);
            let edge = look::tile_shadows(p, tint.map(|(_, dot)| dot));
            let in_cart: i64 = self.lines.iter().filter(|l| l.product.id == product.id).map(|l| l.qty).sum();
            let short = product.stock <= 0;
            let chosen = product.clone();
            div()
                .id(("tile", product.id as u64))
                .role(Role::Button)
                .aria_label(product.name.clone())
                .relative()
                .flex_1()
                .min_w_0()
                .min_h(px(116.))
                .flex()
                .flex_col()
                .justify_between()
                .gap(px(6.))
                .px(px(14.))
                .py(px(12.))
                .rounded(px(18.))
                .bg(fill)
                .text_color(p.ink)
                .cursor_pointer()
                .when(!edge.is_empty(), |el| el.shadow(edge))
                .child(div().pr(px(34.)).font_bold().line_height(relative(1.2)).child(product.name.clone()))
                .child(
                    v_flex()
                        .line_height(relative(1.25))
                        .child(div().font_bold().child(if product.whole { num::money(product.price) } else { per_unit(product) }))
                        .child(
                            div()
                                .text_size(px(13.))
                                .text_color(if short { p.error } else { p.muted })
                                .child(t!("Осталось {qty}", qty = num::with_unit(product.stock, &product.unit))),
                        ),
                )
                .when(in_cart > 0, |el| {
                    el.child(
                        div()
                            .absolute()
                            .top(px(10.))
                            .right(px(10.))
                            .min_w(px(30.))
                            .h(px(30.))
                            .px(px(7.))
                            .rounded_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .bg(p.ink)
                            .text_color(p.paper)
                            .text_size(px(14.))
                            .font_bold()
                            .whitespace_nowrap()
                            .child(format!("×{}", num::qty(in_cart))),
                    )
                })
                .on_click(cx.listener(move |this, _, window, cx| this.pick_tile(chosen.clone(), window, cx)))
        };
        let rows = self.shelf.chunks(columns).map(|row| {
            // Неполный ряд добивается пустыми местами: плитки той же ширины, что выше.
            let blanks = columns - row.len();
            h_flex()
                .items_stretch()
                .gap(px(GAP))
                .children(row.iter().map(&tile))
                .children((0..blanks).map(|_| div().flex_1().px(px(14.))))
        });
        let empty = self.shelf.is_empty().then(|| div().text_color(p.muted).child(t!("Ничего не нашлось")));
        div()
            .id("shelf")
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_y_scroll()
            .child(v_flex().gap(px(GAP)).children(rows).children(empty))
    }

    /// Короткий чек справа: смена, «Чек» и сколько позиций, «Скидка» и «Очистить чек», строки
    /// (количество, название, сумма, ×), «К оплате» и «Оплата F9».
    fn mini_cart(&self, shift: i64, p: &Palette, cx: &mut Context<Self>) -> Div {
        let empty = self.lines.is_empty();
        let last = self.lines.len().saturating_sub(1);
        let rows: Vec<AnyElement> =
            self.lines.iter().enumerate().map(|(ix, line)| self.mini_line(line, ix == last, p, cx)).collect();
        let list = if rows.is_empty() {
            vec![div().text_color(p.muted).child(t!("Чек пуст. Отсканируйте первый товар.")).into_any_element()]
        } else {
            rows
        };
        let small = |id: &'static str, label: String| Button::new(id).h(px(32.)).px_2().text_sm().label(label).disabled(empty);
        look::glass(v_flex().w(px(RIGHT_W)).flex_none().h_full().gap_4().p_6(), Glass::Thick, p.radius_panel, cx)
            .text_color(p.ink)
            .child(self.shift_row(shift, p, false, cx).pb_3().border_b_1().border_color(p.hairline))
            .child(
                h_flex()
                    .flex_wrap()
                    .justify_between()
                    .items_center()
                    .gap_x_3()
                    .gap_y(px(6.))
                    .child(h_flex().items_baseline().gap_1().child(div().text_size(px(19.2)).font_bold().child(t!("Чек"))).child(
                        div().text_color(p.muted).child(tn!(self.lines.len() as i64, "{n} позиция|{n} позиции|{n} позиций")),
                    ))
                    .child(
                        h_flex()
                            .gap_1p5()
                            .child(
                                small("discount", t!("Скидка"))
                                    .on_click(cx.listener(|this, _, window, cx| this.ask_discount(window, cx))),
                            )
                            .child(
                                small("clear", t!("Очистить чек"))
                                    .on_click(cx.listener(|this, _, window, cx| this.clear_cart(window, cx))),
                            ),
                    ),
            )
            .child(
                v_flex()
                    .id("mini-cart")
                    .flex_1()
                    .min_h_0()
                    .gap_1()
                    .overflow_y_scroll()
                    .track_scroll(&self.mini_scroll)
                    .children(list),
            )
            .child(ui::due(t!("К оплате, сум"), num::money(self.total()), cx))
            .child(self.pay_button(t!("Оплата"), None, cx))
    }

    fn mini_line(&self, line: &Line, last: bool, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let product = &line.product;
        let id = line.id;
        let marked = !line.mark.is_empty();
        let shown = if product.whole { num::qty(line.qty) } else { num::with_unit(line.qty, &product.unit) };
        let chosen = product.clone();
        let qty = div()
            .id(("mini-qty", id))
            .role(Role::Button)
            .aria_label(t!("Количество: {name}", name = product.name))
            .flex_none()
            .min_w(px(48.))
            .h(px(MINI_STEP))
            .px(px(8.))
            .rounded(px(10.))
            .flex()
            .items_center()
            .justify_center()
            .font_bold()
            .whitespace_nowrap()
            .child(shown)
            .map(|el| {
                if marked {
                    el.opacity(0.55)
                } else {
                    el.cursor_pointer().on_click(cx.listener(move |this, _, window, cx| {
                        let current = this.lines.iter().find(|l| l.id == id).map_or(1000, |l| l.qty);
                        this.ask_amount(chosen.clone(), Some(id), current, window, cx);
                    }))
                }
            });
        let remove = div()
            .id(("mini-remove", id))
            .role(Role::Button)
            .aria_label(t!("Убрать {name}", name = product.name))
            .flex_none()
            .w(px(36.))
            .h(px(32.))
            .rounded(px(8.))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .hover(|el| el.bg(p.ink.opacity(0.06)))
            .child(svg().path(icons::REMOVE).size(px(20.)).text_color(p.muted))
            .on_click(cx.listener(move |this, _, window, cx| this.remove(id, window, cx)));
        // Название и ×, под ними − количество + и сумма.
        let steps = h_flex()
            .flex_none()
            .gap_1()
            .child(self.step_button(id, -1, &product.name, marked, MINI_STEP, p, cx))
            .child(qty)
            .child(self.step_button(id, 1, &product.name, marked, MINI_STEP, p, cx));
        let sum = num::money(num::line_total(product.price, line.qty));
        let row = v_flex()
            .id(("mini-line", id))
            .flex_none()
            .w_full()
            .pl(px(10.))
            .pr(px(6.))
            .pt_1()
            .pb(px(6.))
            .gap(px(2.))
            .rounded(px(12.))
            .when(last, |el| el.bg(p.row_on))
            .child(
                h_flex()
                    .items_center()
                    .gap(px(10.))
                    .child(div().flex_1().min_w_0().truncate().font_medium().child(product.name.clone()))
                    .child(remove),
            )
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .child(steps)
                    .child(div().flex_none().pr(px(6.)).text_size(px(16.8)).font_bold().whitespace_nowrap().child(sum)),
            );
        self.flash(id, row, if last { Some(p.row_on) } else { None }, p)
    }
}

/// Стеклянный край плиток и категорий Ледяной витрины: светлая грань сверху, светлое кольцо, тень.
fn glass_ring() -> Vec<BoxShadow> {
    vec![
        look::shadow(hsla(0., 0., 1., 0.5), 0., 1., 0., 0., true),
        look::shadow(hsla(0., 0., 1., 0.35), 0., 0., 0., 1., false),
        look::shadow(hsla(219. / 360., 0.26, 0.15, 0.08), 0., 8., 24., 0., false),
    ]
}

// ---------------------------------------------------------------------- окно «Количество»

/// Сколько весового товара положить в чек (или сколько теперь в строке): askSaleAmount в app.js.
pub struct SaleAmount {
    product: Product,
    /// Строка чека, у которой меняют количество; None — плитку кладут в чек.
    line: Option<u64>,
    field: Entity<InputState>,
    problem: String,
    sale: WeakEntity<SaleView>,
}

impl SaleAmount {
    fn new(
        product: Product,
        line: Option<u64>,
        current: i64,
        sale: WeakEntity<SaleView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let field = cx.new(|cx| {
            let mut field = InputState::new(window, cx).default_value(num::qty(current));
            field.select_all(window, cx);
            field
        });
        Self { product, line, field, problem: String::new(), sale }
    }

    /// Проверка и в чек. true — окно можно закрывать.
    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let whole = self.product.whole;
        let Some(amount) = num::checked_qty(&self.field.read(cx).value(), whole) else {
            self.problem = if whole {
                t!("Нужно целое число больше нуля")
            } else {
                t!("Нужно число больше нуля")
            };
            self.field.update(cx, |f, cx| {
                f.focus(window, cx);
                f.select_all(window, cx);
            });
            cx.notify();
            return false;
        };
        let (product, line) = (self.product.clone(), self.line);
        self.sale
            .update(cx, |sale, cx| match line {
                Some(id) => sale.set_qty(id, amount, window, cx),
                None => sale.add(product, String::new(), Some(amount), window, cx),
            })
            .ok();
        true
    }
}

impl Render for SaleAmount {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let unit = kassa::i18n::unit(&self.product.unit);
        v_flex()
            .gap_3()
            .child(ui::title(self.product.name.clone(), cx))
            .child(ui::field(
                t!("Количество, {unit}", unit = unit),
                look::input(Input::new(&self.field), cx)
                    .large()
                    .id("sale-amount")
                    .aria_label(t!("Количество, {unit}", unit = unit)),
                None,
                cx,
            ))
            .child(ui::problem(&self.problem, cx))
            .child(
                h_flex()
                    .gap_2()
                    .child(Button::new("sale-amount-add").primary().label(t!("Добавить")).on_click(cx.listener(
                        |this, _, window, cx| {
                            if this.submit(window, cx) {
                                window.close_dialog(cx);
                                let sale = this.sale.clone();
                                sale.update(cx, |sale, cx| sale.focus_scan(window, cx)).ok();
                            }
                        },
                    )))
                    .child(Button::new("sale-amount-cancel").label(t!("Отмена")).on_click(cx.listener(|this, _, window, cx| {
                        window.close_dialog(cx);
                        let sale = this.sale.clone();
                        sale.update(cx, |sale, cx| sale.focus_scan(window, cx)).ok();
                    }))),
            )
    }
}
