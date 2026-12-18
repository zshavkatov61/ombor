//! Общие части экранов: поле с подписью, выбор из нескольких (.choice), список «название — значение»,
//! крупная сумма, строка с ошибкой, большая кнопка, кружок с буквами имени и стеклянное окно (диалог).

use crate::look::{self, Glass};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Selectable as _, Sizable as _, StyledExt as _, WindowExt as _,
    button::{Button, ButtonCustomVariant, ButtonVariants as _},
    dialog::DialogEntrance,
    h_flex,
    input::InputState,
    switch::Switch,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::{cell::Cell, rc::Rc};

/// Заголовок формы или окна (h2): шрифт и насыщенность заголовков оформления.
pub fn title(text: impl Into<SharedString>, cx: &App) -> Div {
    look::display(div().text_xl(), cx).child(text.into())
}

/// Поле с подписью сверху и подсказкой снизу (label.field в app.js).
pub fn field(label: impl Into<SharedString>, input: impl IntoElement, hint: Option<String>, cx: &App) -> Div {
    let muted = cx.theme().muted_foreground;
    v_flex()
        .gap_1()
        .child(div().font_medium().child(label.into()))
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

/// Подсказка в пустом поле на языке кассы: ставится при отрисовке экрана, поэтому после смены языка
/// поле показывает её уже на новом (меняется, только если текст другой).
pub fn placeholder(input: &Entity<InputState>, text: impl Into<SharedString>, window: &mut Window, cx: &mut App) {
    let text = text.into();
    if input.read(cx).presentation().placeholder() != &text {
        input.update(cx, |input, cx| input.set_placeholder(text, window, cx));
    }
}

/// «К оплате, сум» и большая сумма (div.due): сумма шрифтом цифр оформления (--font-total).
pub fn due(label: impl Into<SharedString>, value: impl Into<SharedString>, cx: &App) -> Div {
    due_in(label, value, cx.theme().muted_foreground, cx)
}

/// То же с подписью своего цвета (панель итогов Риштана, подложка суммы Деловой).
pub fn due_in(label: impl Into<SharedString>, value: impl Into<SharedString>, muted: Hsla, cx: &App) -> Div {
    let total = look::colors(cx).fonts.total;
    v_flex()
        .child(div().text_color(muted).child(label.into()))
        .child(div().text_size(px(44.)).line_height(px(50.)).font_family(total).font_semibold().child(value.into()))
}

/// Список «название — значение» (dl.facts и dl.sum).
pub fn facts(rows: Vec<(String, String)>, cx: &App) -> Div {
    facts_in(rows, cx.theme().muted_foreground)
}

/// То же с названиями своего цвета (панель итогов Риштана).
pub fn facts_in(rows: Vec<(String, String)>, muted: Hsla) -> Div {
    v_flex().gap_1().children(rows.into_iter().map(move |(name, value)| {
        h_flex()
            .line_height(relative(1.4))
            .gap_4()
            .justify_between()
            .child(div().text_color(muted).child(name))
            .child(div().text_right().whitespace_nowrap().child(value))
    }))
}

/// Сведения столбиком (dl.facts): названия слева приглушённые, значения ровным столбцом справа от них.
pub fn facts_column(rows: Vec<(String, String)>, label_w: f32, cx: &App) -> Div {
    let muted = cx.theme().muted_foreground;
    v_flex().gap_1().children(rows.into_iter().map(move |(name, value)| {
        h_flex()
            .line_height(relative(1.4))
            .gap_6()
            .items_start()
            .child(div().w(px(label_w)).flex_none().text_color(muted).child(name))
            .child(div().flex_1().min_w_0().child(value))
    }))
}

/// Выбор одного из нескольких: дорожка с кнопками равной ширины, выбранная — светлая плашка с
/// тенью (.choice и кнопки с aria-pressed в app.js и glass.css).
pub fn choice<T: Copy + PartialEq + 'static>(
    id: &'static str,
    options: Vec<(T, String)>,
    selected: T,
    on_select: impl Fn(T, &mut Window, &mut App) + 'static,
    cx: &App,
) -> Div {
    segments(id, options, selected, on_select, true, cx)
}

/// То же, но ширина кнопок по подписи, остаток делится поровну (.choice.fit): в узкой колонке
/// длинный вариант («Как в системе», «Tizimdagidek») не обрезается.
pub fn choice_fit<T: Copy + PartialEq + 'static>(
    id: &'static str,
    options: Vec<(T, String)>,
    selected: T,
    on_select: impl Fn(T, &mut Window, &mut App) + 'static,
    cx: &App,
) -> Div {
    segments(id, options, selected, on_select, false, cx)
}

fn segments<T: Copy + PartialEq + 'static>(
    id: &'static str,
    options: Vec<(T, String)>,
    selected: T,
    on_select: impl Fn(T, &mut Window, &mut App) + 'static,
    even: bool,
    cx: &App,
) -> Div {
    let p = *look::colors(cx);
    let on_select = Rc::new(on_select);
    let edge = if p.dark { hsla(0., 0., 0., 0.5) } else { hsla(20. / 360., 0.6, 0.1, 0.14) };
    let on_shadow = if p.glass {
        vec![
            look::shadow(hsla(0., 0., 1., if p.dark { 0.18 } else { 1. }), 0.6, 0.6, 0.4, 0., true),
            look::shadow(edge, 0., 0., 0., 0.5, false),
            look::shadow(hsla(0., 0., 0., if p.dark { 0.3 } else { 0.08 }), 0., 2., 6., 0., false),
        ]
    } else {
        vec![look::shadow(if p.dark { p.rule_2 } else { p.rule }, 0., 0., 0., 1., false)]
    };
    h_flex().p(px(2.)).gap(px(2.)).rounded(px(12.)).bg(p.choice_track).children(options.into_iter().enumerate().map(
        move |(ix, (value, label))| {
            let chosen = value == selected;
            let on_select = on_select.clone();
            Button::new((id, ix))
                .custom(
                    ButtonCustomVariant::new(cx)
                        .color(hsla(0., 0., 0., 0.))
                        .foreground(p.ink_2)
                        .hover(p.glass_hover)
                        .active(p.glass_hover),
                )
                .label(label)
                .map(|b| if even { b.flex_1() } else { b.flex_auto().px_3() })
                .min_w_0()
                .h(px(38.))
                .rounded(px(9.))
                .selected(chosen)
                .toggled(chosen)
                .when(chosen, |b| b.bg(p.choice_on).text_color(p.ink).shadow(on_shadow.clone()))
                .on_click(move |_, window, cx| on_select(value, window, cx))
        },
    ))
}

/// Строка с переключателем (label.switch-row в app.js): подпись и пояснение слева, переключатель
/// справа. Щелчок по подписи переключает так же, как по самому переключателю.
pub fn switch_row(
    id: &'static str,
    label: String,
    hint: Option<String>,
    on: bool,
    toggle: impl Fn(bool, &mut Window, &mut App) + 'static,
    cx: &App,
) -> Div {
    switch_row_in(id, label, hint, on, false, toggle, cx)
}

/// То же, но переключатель может быть недоступен (disabled): тогда ни он, ни подпись не переключают.
pub fn switch_row_in(
    id: &'static str,
    label: String,
    hint: Option<String>,
    on: bool,
    disabled: bool,
    toggle: impl Fn(bool, &mut Window, &mut App) + 'static,
    cx: &App,
) -> Div {
    let muted = cx.theme().muted_foreground;
    let toggle = Rc::new(toggle);
    let by_text = toggle.clone();
    h_flex()
        .min_h(px(40.))
        .gap_4()
        .items_center()
        .justify_between()
        .child(
            v_flex()
                .id(SharedString::from(format!("{id}-text")))
                .flex_1()
                .min_w_0()
                .gap(px(2.))
                .when(!disabled, |el| el.cursor_pointer().on_click(move |_, window, cx| by_text(!on, window, cx)))
                .child(div().child(label.clone()))
                .when_some(hint, |el, hint| el.child(div().text_xs().text_color(muted).child(hint))),
        )
        .child(
            Switch::new(id)
                .large()
                .flex_none()
                .checked(on)
                .disabled(disabled)
                .accessibility_label(label)
                .on_click(move |checked: &bool, window, cx| toggle(*checked, window, cx)),
        )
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

/// Большая основная кнопка (btn primary huge): коралловая, с тенью основной кнопки. Неактивная
/// (идёт действие или off) — бледнее и без тени, как .btn:disabled.
pub fn huge(id: &'static str, label: impl Into<SharedString>, busy: bool, off: bool, cx: &App) -> Button {
    let p = look::colors(cx);
    let disabled = busy || off;
    Button::new(id)
        .primary()
        .large()
        .w_full()
        .h(px(64.))
        .text_size(px(19.2))
        .font_medium()
        .label(label.into())
        .loading(busy)
        .disabled(disabled)
        // У Льда большая кнопка — капсула (--radius-input), у остальных скругление как у полей.
        .rounded(p.radius_input)
        .when(!disabled, |b| b.shadow(look::primary_shadow(p)))
        .when(disabled, |b| b.bg(p.accent.opacity(0.55)).text_color(p.accent_ink.opacity(0.55)))
}

/// Подложка метки (--tint-* в kassa/ui): статус поставки, «Возврат», «Не принят».
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tint {
    Plain,
    Warn,
    Accent,
    Good,
    Bad,
}

impl Tint {
    pub fn color(self, cx: &App) -> Hsla {
        let p = look::colors(cx);
        match self {
            Tint::Plain => p.tag,
            Tint::Warn => p.tint_warn,
            Tint::Accent => p.tint_accent,
            Tint::Good => p.tint_success,
            Tint::Bad => p.tint_error,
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
pub fn tag(text: impl Into<SharedString>, tint: Tint, cx: &App) -> Div {
    div().flex_none().px_2().rounded_full().bg(tint.color(cx)).text_sm().whitespace_nowrap().child(text.into())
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

/// Стеклянная панель экрана (список, подробности): скругление панелей оформления.
pub fn panel(el: Div, cx: &App) -> Div {
    look::glass(el, Glass::Thick, look::colors(cx).radius_panel, cx)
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
    look::colors(cx).row_on
}

pub fn row_hover(cx: &App) -> Hsla {
    look::colors(cx).row_hover
}

/// Черта между строками таблицы (--row-rule).
pub fn row_rule(cx: &App) -> Hsla {
    look::colors(cx).row_rule
}

/// Шапка таблицы (th): приглушённый мелкий текст на плотной подложке, черта снизу.
pub fn head(cx: &App) -> Div {
    let p = look::colors(cx);
    h_flex()
        .px_3()
        .py_1p5()
        .gap_3()
        .items_center()
        .text_sm()
        .font_medium()
        .text_color(p.muted)
        .bg(p.th)
        .border_b_1()
        .border_color(p.row_rule)
}

// ---------------------------------------------------------------------- кружок с буквами имени

/// Оттенки кружка (OKLCH, L 52 %, C 0.13): белые буквы читаются на любом, контраст не ниже 4.5:1.
const HUES: [u32; 8] = [30, 65, 145, 185, 230, 265, 300, 340];
/// Те же оттенки в sRGB, по порядку: oklch(52% 0.13 hue).
const AVATAR_FILLS: [u32; 8] = [0xa74639, 0x9a5500, 0x2e7c35, 0x008073, 0x0074a5, 0x4365b3, 0x7555a8, 0x984780];

/// Буквы для кружка: первые буквы двух первых слов, которые начинаются с буквы («Ахмад Каримов» —
/// «АК», «Кассир» — «К»); таких слов нет — первый знак имени; пустое имя — «?» (initials в app.js).
pub fn initials(name: &str) -> String {
    let name = name.trim();
    let first_letters: String =
        name.split_whitespace().filter_map(|word| word.chars().next().filter(|c| c.is_alphabetic())).take(2).collect();
    if !first_letters.is_empty() {
        return first_letters.to_uppercase();
    }
    name.chars().next().map(|c| c.to_uppercase().collect()).unwrap_or_else(|| "?".into())
}

/// Номер оттенка кружка: постоянный для имени, h = h·31 + код знака (u32), как avatarHue в app.js.
fn avatar_index(name: &str) -> usize {
    let hash = name.trim().chars().fold(0u32, |h, c| h.wrapping_mul(31).wrapping_add(c as u32));
    (hash % HUES.len() as u32) as usize
}

/// Оттенок кружка в градусах OKLCH.
pub fn avatar_hue(name: &str) -> u32 {
    HUES[avatar_index(name)]
}

/// Заливка кружка: oklch(52% 0.13 оттенок) в sRGB.
fn avatar_fill(name: &str) -> Rgba {
    let hue = avatar_hue(name);
    rgb(AVATAR_FILLS[HUES.iter().position(|h| *h == hue).unwrap_or(0)])
}

/// Кружок с буквами имени (.avatar): size 30 вверху, 44 в профиле.
pub fn avatar(name: &str, size: f32) -> Div {
    div()
        .flex_none()
        .size(px(size))
        .rounded_full()
        .flex()
        .items_center()
        .justify_center()
        .bg(avatar_fill(name))
        .text_color(white())
        .text_size(px(if size > 36. { 16. } else { 12. }))
        .line_height(px(if size > 36. { 16. } else { 12. }))
        .font_semibold()
        .child(initials(name))
}

// ---------------------------------------------------------------------- окно-вопрос

/// Окно с вопросом и двумя кнопками («Отметить» / «Отмена»): текст, список, пояснение.
#[derive(Default)]
pub struct Confirm {
    pub title: String,
    pub text: Vec<String>,
    pub list: Vec<String>,
    pub muted: Vec<String>,
    pub ok: String,
    pub cancel: Option<String>,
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
            .child(title(c.title.clone(), cx))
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
                            .h(px(40.))
                            .px_4()
                            .primary()
                            .label(c.ok.clone())
                            .loading(self.busy)
                            .disabled(self.busy)
                            .track_focus(&self.ok_focus)
                            .on_click(cx.listener(|this, _, window, cx| this.press(window, cx))),
                    )
                    .when_some(c.cancel.clone(), |el, cancel| {
                        el.child(Button::new("confirm-cancel").h(px(40.)).px_4().label(cancel).disabled(self.busy).on_click(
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
        let p = look::colors(cx);
        let busy = locked(cx);
        let (on_ok, on_close) = (on_ok.clone(), on_close.clone());
        // Окно: почти непрозрачная панель темы с ободком стекла (или рамкой простого вида).
        // Окна рисует корень gpui-kit, не окно кассы: запасной шрифт ставится им самим.
        look::with_fallback(dialog, cx)
            .w(px(width))
            .entrance(DialogEntrance::FadeSlide)
            // Посередине окна, как <dialog> в окне на Tauri.
            .centered()
            .keyboard(!busy)
            .overlay_closable(!busy)
            .close_button(!busy)
            .bg(look::glass_fill(Glass::Overlay, p))
            .text_color(p.ink)
            .border_color(hsla(0., 0., 0., 0.))
            .rounded(p.radius_panel)
            .shadow(look::glass_shadows(Glass::Overlay, p))
            .child(div().p_2().child(form.clone()))
            .on_ok(move |_, window, cx| on_ok(window, cx))
            .on_close(move |_, window, cx| on_close(window, cx))
    });
}

#[cfg(test)]
mod tests {
    // Не `use super::*`: вместе с gpui_kit::* пришёл бы его макрос `test` вместо обычного #[test].
    use super::{avatar_hue, initials};

    #[test]
    fn avatar_letters_and_colour_like_the_tauri_window() {
        for (name, letters, hue) in [
            ("Кассир", "К", 300),
            ("Ахмад Каримов", "АК", 265),
            ("Абдурахмонова Гулчехра Шавкатовна", "АГ", 185),
            ("Менеджер Ахмад", "МА", 65),
            ("Анна", "А", 30),
        ] {
            assert_eq!(initials(name), letters, "{name}");
            assert_eq!(avatar_hue(name), hue, "{name}");
        }
    }

    #[test]
    fn avatar_letters_skip_words_without_a_letter() {
        assert_eq!(initials("  ахмад   каримов  "), "АК");
        assert_eq!(initials("2 смена Анна"), "СА");
        assert_eq!(initials("123"), "1");
        assert_eq!(initials("№5"), "№");
        assert_eq!(initials("   "), "?");
        assert_eq!(initials(""), "?");
        // Пробелы по краям не меняют цвет.
        assert_eq!(avatar_hue(" Кассир "), avatar_hue("Кассир"));
    }
}
