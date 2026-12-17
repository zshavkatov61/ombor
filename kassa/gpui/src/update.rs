//! Предложение обновления (drawUpdate и askUpdate в app.js). Что найдено и в какой стадии, решает
//! core (kassa::update::offer): «ask» — окно «Вышла новая версия кассы» один раз за запуск, когда
//! чек пуст и окон нет; «later» — отложено на час, вверху кнопка «Обновить до …»; «must» — экран
//! «Обновите кассу» закрывает всё, как только чек пуст. Пока идёт установка, экран показывает ход.
//! Начатый чек обновление не прерывает: экран ждёт пустой корзины (shell::KassaApp::idle).

use crate::bridge::{self, Offer, Progress, Status};
use crate::look::{self, Glass, Look};
use crate::{shell, toast, ui};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, WindowExt as _,
    button::{Button, ButtonVariants as _},
    h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use kassa::t;

/// Текст хода установки (drawUpdate): размер неизвестен, качается, ставится.
pub fn progress_text(version: &str, progress: Progress) -> String {
    match progress.percent() {
        None => t!("Скачиваю версию {version}…", version = version),
        Some(percent) if percent < 100 => t!("Скачиваю версию {version}: {percent}%", version = version, percent = percent),
        Some(_) => t!("Устанавливаю. Касса закроется и откроется заново."),
    }
}

/// Отложенное обновление стало обязательным (remind_at прошло): пора перечитать состояние.
pub fn reminder_due(offer: &Offer, now: chrono::DateTime<chrono::Local>) -> bool {
    offer.stage == "later"
        && offer.remind_at.as_deref().and_then(|at| chrono::DateTime::parse_from_rfc3339(at).ok()).is_some_and(|at| at <= now)
}

/// Заметки к версии (p.notes: white-space: pre-line).
fn notes(text: &str, cx: &App) -> Option<Div> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    let fill = look::colors(cx).notes;
    Some(
        v_flex()
            .px_4()
            .py_3()
            .rounded(px(14.))
            .bg(fill)
            .children(text.lines().map(|line| div().min_h(px(8.)).child(line.to_string()))),
    )
}

// ---------------------------------------------------------------------- окно «Вышла новая версия»

pub struct AskForm {
    offer: Offer,
    busy: bool,
    now: FocusHandle,
}

impl AskForm {
    /// «Обновить сейчас»: окно закрывается, установка идёт на экране обновления.
    fn install_now(window: &mut Window, cx: &mut App) {
        window.close_dialog(cx);
        shell::install_update(window, cx);
    }

    /// «Напомнить через час» (update_later): один раз на версию, дальше core откажет.
    fn later(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.busy = true;
        cx.notify();
        bridge::run(
            window,
            cx,
            |kassa| kassa.update_later(),
            |this, result, window, cx| {
                this.busy = false;
                cx.notify();
                match result {
                    Ok(()) => {
                        window.close_dialog(cx);
                        toast::show(t!("Напомним через час"), cx);
                        shell::refresh(window, cx);
                        shell::focus_scan(window, cx);
                    }
                    Err(problem) => toast::fail(problem, cx),
                }
            },
        );
    }
}

impl Render for AskForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let busy = self.busy;
        v_flex()
            .gap_3()
            .child(ui::title(t!("Вышла новая версия кассы"), cx))
            .child(div().child(t!(
                "Версия {version}. Обновление займёт пару минут, чеки и смена сохранятся.",
                version = self.offer.version
            )))
            .children(notes(&self.offer.notes, cx))
            .child(ui::muted(
                t!("Отложить можно один раз, на час. Потом касса попросит обновиться и не откроется без этого."),
                cx,
            ))
            .child(
                h_flex()
                    .pt_1()
                    .gap_2()
                    .child(
                        Button::new("update-now")
                            .primary()
                            .label(t!("Обновить сейчас"))
                            .disabled(busy)
                            .track_focus(&self.now)
                            .on_click(|_, window, cx| Self::install_now(window, cx)),
                    )
                    .child(
                        Button::new("update-later")
                            .label(t!("Напомнить через час"))
                            .loading(busy)
                            .disabled(busy)
                            .on_click(cx.listener(|this, _, window, cx| this.later(window, cx))),
                    ),
            )
    }
}

/// Окно «Вышла новая версия кассы» (askUpdate). Enter — «Обновить сейчас».
pub fn ask(offer: Offer, window: &mut Window, cx: &mut App) {
    if window.has_active_dialog(cx) {
        return;
    }
    let form = cx.new(|cx| AskForm { offer, busy: false, now: cx.focus_handle() });
    let focus = form.read(cx).now.clone();
    let locked = form.downgrade();
    ui::open(
        window,
        cx,
        form,
        ui::Modal { width: 540., focus: Some(focus) },
        move |cx| locked.upgrade().is_some_and(|f| f.read(cx).busy),
        |window, cx| {
            // Enter: то же, что основная кнопка. Окно закрывается здесь, а не возвратом true:
            // установка начинается, когда окна уже нет.
            window.defer(cx, AskForm::install_now);
            false
        },
        shell::focus_scan,
    );
}

/// Кнопка вверху «Обновить до …» (видна, пока обновление не обязательное).
pub fn top_button(offer: &Offer, cx: &App) -> Button {
    let offer = offer.clone();
    // Мелкое стекло, как кассир и связь рядом (.top .btn в glass.css).
    let p = look::colors(cx);
    Button::new("upd")
        .label(t!("Обновить до {version}", version = offer.version))
        .flex_none()
        .h(px(36.))
        .text_size(px(15.))
        .rounded_full()
        .bg(p.regular)
        .border_color(hsla(0., 0., 0., 0.))
        .shadow(look::glass_shadows(Glass::Regular, p))
        .on_click(move |_, window, cx| {
            ask(offer.clone(), window, cx);
        })
}

// ---------------------------------------------------------------------- экран «Обновите кассу»

/// Полоса хода: заливка едет к новому значению на пружине SMOOTH.
fn bar(percent: Option<u64>, cx: &App) -> impl IntoElement {
    let theme = cx.theme();
    let target = percent.unwrap_or(0) as f32 / 100.;
    let track = if Look::get(cx).glass { look::colors(cx).choice_track } else { theme.secondary };
    let fill = look::colors(cx).accent;
    div()
        .id("update-bar")
        .role(Role::ProgressIndicator)
        .aria_label(t!("Скачано"))
        .w_full()
        .h(px(12.))
        .rounded_full()
        .bg(track)
        .overflow_hidden()
        .child(div().h_full().rounded_full().bg(fill).with_spring(
            "update-fill",
            look::spring_animation(look::SMOOTH).to(target).from(0.),
            |el, value| el.w(relative(value.clamp(0., 1.))),
        ))
}

/// Экран поверх всего окна: обязательное обновление или ход установки (div.update в app.js).
/// focus: на кнопке «Обновить» (Enter нажимает её); installing: кнопку уже нажали.
pub fn screen(status: &Status, focus: &FocusHandle, installing: bool, window: &Window, cx: &App) -> Option<AnyElement> {
    let offer = status.update.as_ref()?;
    let progress = status.updating;
    let muted = cx.theme().muted_foreground;
    let text = match progress {
        Some(progress) => progress_text(&offer.version, progress),
        None => t!(
            "Версия {version} обязательна, работать без неё нельзя. Чеки и открытая смена сохранятся, после обновления касса откроется сама.",
            version = offer.version
        ),
    };
    let card = look::glass(v_flex().w(px(560.)).gap_4().p_8(), Glass::Thick, look::colors(cx).radius_panel, cx)
        .child(look::display(div().text_size(px(28.)).line_height(px(34.)), cx).child(if progress.is_some() {
            t!("Обновление кассы")
        } else {
            t!("Обновите кассу")
        }))
        .child(div().text_color(if progress.is_some() { muted } else { cx.theme().foreground }).child(text))
        .map(|el| match progress {
            Some(progress) => el.child(bar(progress.percent(), cx)),
            None => el.children(notes(&offer.notes, cx)),
        })
        .when(!status.update_error.is_empty(), |el| el.child(ui::problem(&status.update_error, cx)))
        .when(progress.is_none(), |el| {
            el.child(
                ui::huge("update-install", t!("Обновить"), installing, false, cx)
                    .track_focus(focus)
                    .on_click(|_, window, cx| shell::install_update(window, cx)),
            )
        });
    Some(
        div()
            .id("update")
            .role(Role::AlertDialog)
            .aria_label(t!("Обновление кассы"))
            .absolute()
            .inset_0()
            // Работа под экраном недоступна: ни щелчков, ни прокрутки.
            .occlude()
            .child(look::backdrop(window, cx))
            .child(div().size_full().flex().items_center().justify_center().p_6().child(card))
            .into_any_element(),
    )
}

#[cfg(test)]
mod tests {
    use super::{progress_text, reminder_due};
    use crate::bridge::{Offer, Progress};

    #[test]
    fn install_progress_like_the_tauri_window() {
        assert_eq!(progress_text("0.0.5", Progress { done: 0, total: None }), "Скачиваю версию 0.0.5…");
        assert_eq!(progress_text("0.0.5", Progress { done: 3, total: Some(4) }), "Скачиваю версию 0.0.5: 75%");
        assert_eq!(
            progress_text("0.0.5", Progress { done: 4, total: Some(4) }),
            "Устанавливаю. Касса закроется и откроется заново."
        );
    }

    #[test]
    fn a_postponed_update_becomes_due() {
        let now = chrono::Local::now();
        let at = |delta: i64| Some((now + chrono::TimeDelta::seconds(delta)).to_rfc3339());
        let offer =
            |stage: &str, remind_at| Offer { version: "0.0.5".into(), notes: String::new(), stage: stage.into(), remind_at };
        assert!(reminder_due(&offer("later", at(-1)), now));
        assert!(!reminder_due(&offer("later", at(60)), now));
        assert!(!reminder_due(&offer("must", None), now));
        assert!(!reminder_due(&offer("later", Some("не время".into())), now));
    }
}
