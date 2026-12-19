//! Окно «Минимум товара» (askMinimum в app.js): минимальный остаток здесь. Решает сервер: меняет его
//! менеджер места или руководитель компании. Вошёл не он — окно просит логин и пароль; пароль уходит с
//! этим запросом и стирается из окна после каждой попытки.

use crate::bridge::{self, Status};
use crate::goods::GoodsView;
use crate::{look, num, shell, toast, ui};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Sizable as _, StyledExt as _, WindowExt as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Input, InputState},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use kassa::db::Product;
use kassa::goods::Manager;
use kassa::{msg, t};

/// Минимум, который ввели: ноль или больше, у штучного товара целый. Ok — тысячные, ошибка — ключ
/// перевода.
pub fn checked_minimum(text: &str, whole: bool) -> Result<i64, &'static str> {
    match num::parse(text, num::QTY) {
        Some(value) if whole && value % 1000 != 0 => Err(msg!("Нужно целое число")),
        // Сканер мог прочитать штрихкод прямо в это поле.
        Some(value) if value >= 1_000_000_000 => Err(msg!("Похоже на штрихкод. Введите количество")),
        Some(value) if value >= 0 => Ok(value),
        _ => Err(msg!("Нужно число, ноль или больше")),
    }
}

pub struct MinimumForm {
    product: Product,
    /// Подтверждение не нужно: вошёл тот, кому это можно.
    manager: bool,
    amount: Entity<InputState>,
    login: Entity<InputState>,
    password: Entity<InputState>,
    problem: String,
    busy: bool,
    goods: WeakEntity<GoodsView>,
}

impl MinimumForm {
    pub fn open(product: Product, manager: bool, goods: WeakEntity<GoodsView>, window: &mut Window, cx: &mut App) {
        let form = cx.new(|cx| {
            let shown = if product.minimum > 0 { num::qty(product.minimum) } else { String::new() };
            let amount = cx.new(|cx| InputState::new(window, cx).default_value(shown));
            let login = cx.new(|cx| InputState::new(window, cx));
            let password = cx.new(|cx| InputState::new(window, cx).masked(true));
            Self { product, manager, amount, login, password, problem: String::new(), busy: false, goods: goods.clone() }
        });
        let amount = form.read(cx).amount.clone();
        amount.update(cx, |f, cx| f.select_all(window, cx));
        let focus = Some(amount.read(cx).focus_handle(cx));
        let (locked, ok) = (form.downgrade(), form.downgrade());
        ui::open(
            window,
            cx,
            form,
            ui::Modal { width: 520., focus },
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

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        // Обязательные поля (required в форме app.js): пустое получает курсор, запроса нет.
        let mut required = vec![&self.amount];
        if !self.manager {
            required.extend([&self.login, &self.password]);
        }
        if let Some(empty) = required.into_iter().find(|f| Self::value(f, cx).trim().is_empty()) {
            empty.update(cx, |f, cx| f.focus(window, cx));
            return;
        }
        self.problem.clear();
        let qty = Self::value(&self.amount, cx);
        if let Err(problem) = checked_minimum(&qty, self.product.whole) {
            self.problem = kassa::i18n::t(problem);
            self.amount.update(cx, |f, cx| {
                f.focus(window, cx);
                f.select_all(window, cx);
            });
            cx.notify();
            return;
        }
        let manager = (!self.manager)
            .then(|| Manager { username: Self::value(&self.login, cx), password: Self::value(&self.password, cx) });
        let id = self.product.id;
        self.busy = true;
        cx.notify();
        bridge::run(
            window,
            cx,
            move |kassa| kassa.set_minimum(id, &qty, manager.as_ref()).map(|card| card.product.minimum),
            move |this, result, window, cx| {
                this.busy = false;
                this.password.update(cx, |f, cx| f.set_value("", window, cx));
                match result {
                    Ok(minimum) => this.done(minimum, window, cx),
                    Err(problem) => {
                        // Ответ называет место («… не менеджер «Магазин»») на любом языке — значит,
                        // не тот логин, иначе не тот пароль (он уже стёрт).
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

    fn done(&self, minimum: i64, window: &mut Window, cx: &mut Context<Self>) {
        window.close_dialog(cx);
        let id = self.product.id;
        let text = if minimum > 0 {
            t!("Минимум: {qty}", qty = num::with_unit(minimum, &self.product.unit))
        } else {
            t!("Минимум снят, за остатком не следим")
        };
        toast::show(text, cx);
        self.goods
            .update(cx, |g, cx| {
                g.open(id, window, cx);
                g.focus_scan(window, cx);
            })
            .ok();
        shell::refresh(window, cx);
    }
}

impl Render for MinimumForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = &self.product;
        let warehouse = Status::get(cx).warehouse();
        let border = cx.theme().border;
        let busy = self.busy;
        v_flex()
            .gap_3()
            .child(ui::title(t!("Минимум товара"), cx))
            .child(div().child(p.name.clone()))
            .child(ui::field(
                t!("Минимум, {unit}", unit = kassa::i18n::unit(&p.unit)),
                look::input(Input::new(&self.amount), cx).large().id("card-minimum"),
                None,
                cx,
            ))
            .child(ui::muted(
                if warehouse {
                    t!(
                        "Останется столько или меньше — товара «мало». Число действует только на этом складе. Чтобы не следить, поставьте 0."
                    )
                } else {
                    t!(
                        "Останется столько или меньше — товара «мало». Число действует только в этом магазине. Чтобы не следить, поставьте 0."
                    )
                },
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
                        .child(ui::muted(t!("Минимум меняет менеджер или руководитель компании."), cx))
                        .child(ui::field(t!("Логин"), look::input(Input::new(&self.login), cx).id("card-login"), None, cx))
                        .child(ui::field(t!("Пароль"), look::input(Input::new(&self.password), cx).id("card-password"), None, cx)),
                )
            })
            .child(ui::problem(&self.problem, cx))
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("card-submit")
                            .primary()
                            .label(t!("Сохранить"))
                            .loading(busy)
                            .disabled(busy)
                            .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx))),
                    )
                    .child(Button::new("card-cancel").label(t!("Отмена")).disabled(busy).on_click(cx.listener(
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
    use super::checked_minimum;

    #[test]
    fn minimum_is_zero_or_more() {
        assert_eq!(checked_minimum("12", true), Ok(12_000));
        assert_eq!(checked_minimum("2,5", false), Ok(2_500));
        assert_eq!(checked_minimum("0", true), Ok(0));
        assert_eq!(checked_minimum("1,5", true), Err("Нужно целое число"));
        assert_eq!(checked_minimum("-1", true), Err("Нужно число, ноль или больше"));
        assert_eq!(checked_minimum("много", false), Err("Нужно число, ноль или больше"));
        assert_eq!(checked_minimum("4780000000", true), Err("Похоже на штрихкод. Введите количество"));
    }
}
