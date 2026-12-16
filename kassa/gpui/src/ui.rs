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

/// Выбор одного из списка, который приходит с сервера (склады): то же, что choice, но подписи свои.
pub fn pick<T: Copy + PartialEq + 'static>(
    id: &'static str,
    options: Vec<(T, SharedString)>,
    selected: Option<T>,
    on_select: impl Fn(T, &mut Window, &mut App) + 'static,
) -> Div {
    let on_select = Rc::new(on_select);
    h_flex().gap_1().flex_wrap().children(options.into_iter().enumerate().map(|(ix, (value, label))| {
        let on_select = on_select.clone();
        let chosen = selected == Some(value);
        Button::new((id, ix))
            .label(label)
            .when(chosen, |b| b.primary())
            .toggled(chosen)
            .on_click(move |_, window, cx| on_select(value, window, cx))
    }))
}

/// Большая основная кнопка (btn primary huge).
pub fn huge(id: &'static str, label: impl Into<SharedString>, busy: bool) -> Button {
    Button::new(id).primary().large().w_full().h(px(60.)).text_lg().label(label.into()).loading(busy).disabled(busy)
}

/// Светлая подложка метки (--tint-* в kassa/ui): статус поставки, «Возврат», «Не принят».
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tint {
    Plain,
    Warn,
    Accent,
    Good,
    Bad,
}

impl Tint {
    pub fn color(self) -> Hsla {
        match self {
            Tint::Plain => hsla(30. / 360., 0.12, 0.90, 1.),
            Tint::Warn => hsla(45. / 360., 0.80, 0.89, 1.),
            Tint::Accent => hsla(18. / 360., 0.85, 0.90, 1.),
            Tint::Good => hsla(140. / 360., 0.45, 0.92, 1.),
            Tint::Bad => hsla(5. / 360., 0.80, 0.93, 1.),
        }
    }

    /// Метка статуса поставки, как .tag.requested / .shipped / .received / .rejected в style.css.
    pub fn of_status(status: &str) -> Tint {
        match status {
            "requested" => Tint::Warn,
            "shipped" => Tint::Accent,
            "received" => Tint::Good,
            "rejected" => Tint::Bad,
            _ => Tint::Plain,
        }
    }
}

/// Метка (span.tag).
pub fn tag(text: impl Into<SharedString>, tint: Tint) -> Div {
    div().flex_none().px_2().rounded_full().bg(tint.color()).text_sm().whitespace_nowrap().child(text.into())
}

/// Пустой экран или пустая часть экрана с пояснением (div.blank).
pub fn blank(lines: Vec<SharedString>, cx: &App) -> Div {
    v_flex().p_6().gap_2().text_color(cx.theme().muted_foreground).children(lines.into_iter().map(|line| div().child(line)))
}

/// Подробности «название — значение» с выровненными значениями (dl.facts): значение может быть
/// не только текстом (метка, красная ошибка).
pub fn dl(rows: Vec<(SharedString, AnyElement)>, label_w: f32, cx: &App) -> Div {
    let muted = cx.theme().muted_foreground;
    v_flex().gap_1().children(rows.into_iter().map(move |(name, value)| {
        h_flex()
            .gap_4()
            .items_start()
            .child(div().w(px(label_w)).flex_none().text_color(muted).child(name))
            .child(div().flex_1().min_w_0().child(value))
    }))
}

/// Стеклянная панель экрана (список, подробности).
pub fn panel(el: Div, cx: &App) -> Div {
    look::glass(el, Glass::Thick, px(24.), cx)
}

/// Красный текст (span.minus) и оранжевый (span.more).
pub fn minus(cx: &App) -> Hsla {
    cx.theme().danger
}

pub fn more(cx: &App) -> Hsla {
    cx.theme().warning
}

/// Подложка выбранной строки списка (tr.on) и строки под мышью.
pub fn row_on(cx: &App) -> Hsla {
    if Look::get(cx).glass { hsla(0., 0., 1., 0.62) } else { cx.theme().table_active }
}

pub fn row_hover(cx: &App) -> Hsla {
    if Look::get(cx).glass { hsla(0., 0., 1., 0.4) } else { cx.theme().table_hover }
}

/// Шапка таблицы (th): приглушённый мелкий текст.
pub fn head(cx: &App) -> Div {
    h_flex().px_3().py_1().gap_3().items_center().text_sm().text_color(cx.theme().muted_foreground)
}

// ---------------------------------------------------------------------- окно-вопрос

/// Окно с вопросом и двумя кнопками («Отметить» / «Отмена»): текст, список, пояснение.
#[derive(Default)]
pub struct Confirm {
    pub title: String,
    pub text: Vec<String>,
    pub list: Vec<String>,
    pub muted: Vec<String>,
    pub ok: &'static str,
    pub cancel: Option<&'static str>,
}

type Act = Rc<dyn Fn(WeakEntity<ConfirmForm>, &mut Window, &mut App)>;
/// Окно закрыто без действия.
type Closed = Rc<dyn Fn(&mut Window, &mut App)>;

pub struct ConfirmForm {
    confirm: Confirm,
    pub busy: bool,
    ok_focus: FocusHandle,
    on_ok: Act,
    on_close: Closed,
}

impl ConfirmForm {
    /// Основная кнопка (щелчок или Enter): действие не внутри update формы, оно может само
    /// поменять форму (busy) или закрыть окно.
    fn press(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let (on_ok, me) = (self.on_ok.clone(), cx.entity().downgrade());
        window.defer(cx, move |window, cx| on_ok(me, window, cx));
    }

    pub fn set_busy(form: &WeakEntity<ConfirmForm>, busy: bool, cx: &mut App) {
        form.update(cx, |form, cx| {
            form.busy = busy;
            cx.notify();
        })
        .ok();
    }
}

impl Render for ConfirmForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = &self.confirm;
        let muted = cx.theme().muted_foreground;
        let on_close = self.on_close.clone();
        v_flex()
            .gap_3()
            .child(title(c.title.clone()))
            .children(c.text.iter().map(|text| div().child(text.clone())))
            .when(!c.list.is_empty(), |el| {
                el.child(
                    v_flex()
                        .id("confirm-list")
                        .max_h(px(320.))
                        .overflow_y_scroll()
                        .gap_1()
                        .children(c.list.iter().map(|text| h_flex().gap_2().items_start().child("•").child(text.clone()))),
                )
            })
            .children(c.muted.iter().map(|text| div().text_sm().text_color(muted).child(text.clone())))
            .child(
                h_flex()
                    .pt_1()
                    .gap_2()
                    .child(
                        Button::new("confirm-ok")
                            .primary()
                            .label(c.ok)
                            .loading(self.busy)
                            .disabled(self.busy)
                            .track_focus(&self.ok_focus)
                            .on_click(cx.listener(|this, _, window, cx| this.press(window, cx))),
                    )
                    .when_some(c.cancel, |el, cancel| {
                        el.child(Button::new("confirm-cancel").label(cancel).disabled(self.busy).on_click(
                            move |_, window, cx| {
                                window.close_dialog(cx);
                                on_close(window, cx);
                            },
                        ))
                    }),
            )
    }
}

/// Открывает окно-вопрос. Курсор на основной кнопке, Enter нажимает её. on_ok сам закрывает окно
/// (`window.close_dialog`) и решает, что дальше; on_close — окно закрыто без действия.
pub fn confirm(
    window: &mut Window,
    cx: &mut App,
    width: f32,
    confirm: Confirm,
    on_ok: impl Fn(WeakEntity<ConfirmForm>, &mut Window, &mut App) + 'static,
    on_close: impl Fn(&mut Window, &mut App) + 'static,
) {
    let on_close: Closed = Rc::new(on_close);
    let form = cx.new(|cx| ConfirmForm {
        confirm,
        busy: false,
        ok_focus: cx.focus_handle(),
        on_ok: Rc::new(on_ok),
        on_close: on_close.clone(),
    });
    let focus = form.read(cx).ok_focus.clone();
    let (locked, ok) = (form.downgrade(), form.downgrade());
    open(
        window,
        cx,
        form,
        Modal { width, focus: Some(focus) },
        move |cx| locked.upgrade().is_some_and(|f| f.read(cx).busy),
        move |window, cx| {
            ok.update(cx, |form, cx| form.press(window, cx)).ok();
            false
        },
        move |window, cx| on_close(window, cx),
    );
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
