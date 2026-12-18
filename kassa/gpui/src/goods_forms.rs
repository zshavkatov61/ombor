//! Окна карточки товара: минимальный остаток здесь и удаление товара (askMinimum, askRemove в
//! app.js). Решает сервер: минимум меняет менеджер места или руководитель компании, товар удаляет
//! менеджер склада или руководитель. Вошёл не он — окно просит логин и пароль; пароль уходит с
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

/// Что делает окно.
#[derive(Clone, Copy, PartialEq)]
pub enum Act {
    Minimum,
    /// unused: с товаром ещё ничего не делали, его штрихкод освободится.
    Remove {
        unused: bool,
    },
}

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

pub struct CardForm {
    act: Act,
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

impl CardForm {
    pub fn open(act: Act, product: Product, manager: bool, goods: WeakEntity<GoodsView>, window: &mut Window, cx: &mut App) {
        let form = cx.new(|cx| {
            let shown = if product.minimum > 0 { num::qty(product.minimum) } else { String::new() };
            let amount = cx.new(|cx| InputState::new(window, cx).default_value(shown));
            let login = cx.new(|cx| InputState::new(window, cx));
            let password = cx.new(|cx| InputState::new(window, cx).masked(true));
            Self { act, product, manager, amount, login, password, problem: String::new(), busy: false, goods: goods.clone() }
        });
        let focus = {
            let form = form.read(cx);
            match (act, manager) {
                (Act::Minimum, _) => Some(form.amount.clone()),
                (Act::Remove { .. }, false) => Some(form.login.clone()),
                (Act::Remove { .. }, true) => None,
            }
        };
        if act == Act::Minimum {
            form.read(cx).amount.clone().update(cx, |f, cx| f.select_all(window, cx));
        }
        let focus = focus.map(|field| field.read(cx).focus_handle(cx));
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
        let mut required = Vec::new();
        if self.act == Act::Minimum {
            required.push(&self.amount);
        }
        if !self.manager {
            required.extend([&self.login, &self.password]);
        }
        if let Some(empty) = required.into_iter().find(|f| Self::value(f, cx).trim().is_empty()) {
            empty.update(cx, |f, cx| f.focus(window, cx));
            return;
        }
        self.problem.clear();
        let qty = Self::value(&self.amount, cx);
        if self.act == Act::Minimum
            && let Err(problem) = checked_minimum(&qty, self.product.whole)
        {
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
        let (act, id) = (self.act, self.product.id);
        self.busy = true;
        cx.notify();
        bridge::run(
            window,
            cx,
            move |kassa| match act {
                Act::Minimum => kassa.set_minimum(id, &qty, manager.as_ref()).map(|card| card.product.minimum),
                Act::Remove { .. } => kassa.remove_product(id, manager.as_ref()).map(|()| 0),
            },
            move |this, result, window, cx| {
                this.busy = false;
                this.password.update(cx, |f, cx| f.set_value("", window, cx));
                match result {
                    Ok(minimum) => this.done(minimum, window, cx),
                    Err(problem) => {
                        // Ответ называет место («… не менеджер «Магазин»») на любом языке — значит,
                        // не тот логин, иначе не тот пароль (он уже стёрт).
                        let store = Status::get(cx).store.clone();
                        let field = match (this.manager, this.act) {
                            (true, Act::Minimum) => Some(&this.amount),
                            (true, _) => None,
                            _ if !store.is_empty() && problem.contains(&store) => Some(&this.login),
                            _ => Some(&this.password),
                        };
                        if let Some(field) = field {
                            field.update(cx, |f, cx| f.focus(window, cx));
                        }
                        this.problem = problem;
                    }
                }
                cx.notify();
            },
        );
    }

    fn done(&self, minimum: i64, window: &mut Window, cx: &mut Context<Self>) {
        window.close_dialog(cx);
        let (act, id) = (self.act, self.product.id);
        let text = match act {
            Act::Remove { .. } => t!("Товар «{name}» удалён", name = self.product.name),
            Act::Minimum if minimum > 0 => t!("Минимум: {qty}", qty = num::with_unit(minimum, &self.product.unit)),
            Act::Minimum => t!("Минимум снят, за остатком не следим"),
        };
        toast::show(text, cx);
        self.goods
            .update(cx, |g, cx| match act {
                Act::Minimum => {
                    g.open(id, window, cx);
                    g.focus_scan(window, cx);
                }
                // Удалённый товар уходит из списка: пустой поиск, все товары, карточки нет.
                Act::Remove { .. } => g.shown(window, cx),
            })
            .ok();
        shell::refresh(window, cx);
    }
}

impl Render for CardForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = &self.product;
        let warehouse = Status::get(cx).warehouse();
        let border = cx.theme().border;
        let busy = self.busy;
        let remove = self.act != Act::Minimum;
        let submit = Button::new("card-submit").loading(busy).disabled(busy);
        let submit = if remove {
            submit.danger().label(t!("Удалить товар"))
        } else {
            submit.primary().label(t!("Сохранить"))
        };
        v_flex()
            .gap_3()
            .child(ui::title(if remove { t!("Удалить товар?") } else { t!("Минимум товара") }, cx))
            .child(div().child(p.name.clone()))
            .map(|el| match self.act {
                Act::Minimum => el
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
                    )),
                Act::Remove { unused: true } => el.child(div().child(t!(
                    "С этим товаром ещё ничего не делали. Он пропадёт из касс и складов, а его штрихкод освободится."
                ))),
                Act::Remove { unused: false } => el.child(div().child(t!(
                    "Товар пропадёт из касс и складов. Старые приходы, продажи и отчёты с ним останутся. Вернуть его можно в кабинете на сайте."
                ))),
            })
            .when(!self.manager, |el| {
                let hint = if remove {
                    t!("Товар удаляет менеджер или руководитель компании.")
                } else {
                    t!("Минимум меняет менеджер или руководитель компании.")
                };
                el.child(
                    v_flex()
                        .gap_2()
                        .p_3()
                        .rounded(px(14.))
                        .border_1()
                        .border_color(border)
                        .child(div().font_semibold().child(t!("Подтверждение менеджера")))
                        .child(ui::muted(hint, cx))
                        .child(ui::field(t!("Логин"), look::input(Input::new(&self.login), cx).id("card-login"), None, cx))
                        .child(ui::field(t!("Пароль"), look::input(Input::new(&self.password), cx).id("card-password"), None, cx)),
                )
            })
            .child(ui::problem(&self.problem, cx))
            .child(
                h_flex()
                    .gap_2()
                    .child(submit.on_click(cx.listener(|this, _, window, cx| this.submit(window, cx))))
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
