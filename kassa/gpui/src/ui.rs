//! Общие части экранов: поле с подписью, выбор из нескольких кнопок, список «название — значение»,
//! крупная сумма, строка с ошибкой, большая кнопка и стеклянное окно (диалог).

use crate::look::{self, Glass, Look};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Sizable as _, StyledExt as _, WindowExt as _,
    button::{Button, ButtonVariants as _},
    dialog::DialogEntrance,
    h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::{cell::Cell, rc::Rc};

/// Заголовок формы или окна.
pub fn title(text: impl Into<SharedString>) -> Div {
    div().text_xl().font_semibold().child(text.into())
}

/// Поле с подписью сверху и подсказкой снизу (label.field в app.js).
pub fn field(label: impl Into<SharedString>, input: impl IntoElement, hint: Option<&'static str>, cx: &App) -> Div {
    let muted = cx.theme().muted_foreground;
    v_flex()
        .gap_1()
        .child(div().text_sm().font_medium().child(label.into()))
        .child(input)
        .when_some(hint, |el, hint| el.child(div().text_xs().text_color(muted).child(hint)))
}

/// Приглушённый текст (p.muted).
pub fn muted(text: impl Into<SharedString>, cx: &App) -> Div {
    div().text_sm().text_color(cx.theme().muted_foreground).child(text.into())
}

/// Строка с ошибкой под формой (p.problem): место под неё есть всегда, форма не прыгает.
pub fn problem(text: &str, cx: &App) -> Div {
    div().min_h(px(22.)).text_color(cx.theme().danger).child(SharedString::from(text.to_string()))
}

/// «К оплате, сум» и большая сумма (div.due).
pub fn due(label: impl Into<SharedString>, value: impl Into<SharedString>, cx: &App) -> Div {
    v_flex()
        .child(div().text_color(cx.theme().muted_foreground).child(label.into()))
        .child(div().text_size(px(44.)).line_height(px(50.)).font_semibold().child(value.into()))
}

/// Список «название — значение» (dl.facts и dl.sum).
pub fn facts(rows: Vec<(&'static str, String)>, cx: &App) -> Div {
    let muted = cx.theme().muted_foreground;
    v_flex().gap_1p5().children(rows.into_iter().map(move |(name, value)| {
        h_flex()
            .gap_4()
            .justify_between()
            .child(div().text_color(muted).child(name))
            .child(div().font_medium().text_right().child(value))
    }))
}

/// Выбор одного из нескольких (кнопки с aria-pressed в app.js).
pub fn choice<T: Copy + PartialEq + 'static>(
    id: &'static str,
    options: &[(T, &'static str)],
    selected: T,
    on_select: impl Fn(T, &mut Window, &mut App) + 'static,
) -> Div {
    let on_select = Rc::new(on_select);
    h_flex().gap_1().flex_wrap().children(options.iter().enumerate().map(|(ix, (value, label))| {
        let value = *value;
        let on_select = on_select.clone();
        Button::new((id, ix))
            .label(*label)
            .when(value == selected, |b| b.primary())
            .toggled(value == selected)
            .on_click(move |_, window, cx| on_select(value, window, cx))
    }))
}

/// Большая основная кнопка (btn primary huge).
pub fn huge(id: &'static str, label: impl Into<SharedString>, busy: bool) -> Button {
    Button::new(id).primary().large().w_full().h(px(60.)).text_lg().label(label.into()).loading(busy).disabled(busy)
}

/// Ширина окна и что получает курсор, когда окно открылось.
pub struct Modal {
    pub width: f32,
    pub focus: Option<FocusHandle>,
}

/// Стеклянное окно поверх кассы. form: тело окна со своими кнопками. on_ok вызывается по Enter
/// в поле (Enter в однострочном поле всплывает до окна как Confirm, см. NOTES.md) и должен
/// вернуть true, только если окно можно закрыть сразу. on_close: окно закрыто (Esc, «Отмена»,
/// закрытие после действия). locked: пока true, окно не закрывается (идёт действие).
pub fn open<F: Render>(
    window: &mut Window,
    cx: &mut App,
    form: Entity<F>,
    Modal { width, focus: first_focus }: Modal,
    locked: impl Fn(&App) -> bool + 'static,
    on_ok: impl Fn(&mut Window, &mut App) -> bool + 'static,
    on_close: impl Fn(&mut Window, &mut App) + 'static,
) {
    let first = Rc::new(Cell::new(true));
    let on_ok = Rc::new(on_ok);
    let on_close = Rc::new(on_close);
    window.open_dialog(cx, move |dialog, window, cx| {
        if first.replace(false)
            && let Some(focus) = &first_focus
        {
            focus.focus(window, cx);
        }
        let glassy = Look::get(cx).glass;
        let busy = locked(cx);
        let (on_ok, on_close) = (on_ok.clone(), on_close.clone());
        dialog
            .w(px(width))
            .entrance(DialogEntrance::FadeSlide)
            .keyboard(!busy)
            .overlay_closable(!busy)
            .close_button(!busy)
            .when(glassy, |dialog| {
                dialog
                    .bg(look::glass_fill(Glass::Overlay))
                    .border_color(hsla(0., 0., 1., 0.5))
                    .rounded(px(28.))
                    .shadow(look::glass_shadows(Glass::Overlay))
            })
            .child(div().p_2().child(form.clone()))
            .on_ok(move |_, window, cx| on_ok(window, cx))
            .on_close(move |_, window, cx| on_close(window, cx))
    });
}
