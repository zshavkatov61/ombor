//! Сообщения кассиру, как toast() в app.js: обычное держится 3 с, ошибка 7 с.
//! Свои тосты с пружиной (въезд BOUNCY, уход SNAP), а не Notification из gpui-component: у того своя
//! анимация и поверхность. Цвет обратный теме, как #toast в glass.css: в светлой тёмный, в тёмной
//! светлый; ошибка красная с белым текстом.

use crate::look::{self, Glass};
use gpui_kit::*;
use std::time::Duration;

struct Toast {
    id: u64,
    bad: bool,
    text: SharedString,
    leaving: bool,
}

pub struct Toasts {
    items: Vec<Toast>,
    next_id: u64,
}

/// Глобальная ссылка на тосты окна.
pub struct ToastHost(pub Entity<Toasts>);
impl Global for ToastHost {}

/// Не шире 70 знаков, как max-width: 70ch у #toast.
const MAX_WIDTH: f32 = 620.;
/// Сколько тостов видно сразу: новый не ждёт, пока уйдёт старый.
const AT_ONCE: usize = 3;

impl Toasts {
    pub fn new() -> Self {
        Self { items: Vec::new(), next_id: 1 }
    }

    fn push(&mut self, text: SharedString, bad: bool, cx: &mut Context<Self>) {
        let id = self.next_id;
        self.next_id += 1;
        // Тот же текст ещё на экране (например, дважды «Не найдено»): заменяем, а не копим.
        self.items.retain(|t| t.text != text || t.bad != bad);
        self.items.push(Toast { id, bad, text, leaving: false });
        while self.items.len() > AT_ONCE {
            self.items.remove(0);
        }
        let show_for = Duration::from_millis(if bad { 7000 } else { 3000 });
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(show_for).await;
            this.update(cx, |this, cx| {
                if let Some(t) = this.items.iter_mut().find(|t| t.id == id) {
                    t.leaving = true;
                    cx.notify();
                }
            })
            .ok();
            cx.background_executor().timer(look::settle(look::SNAP) + Duration::from_millis(50)).await;
            this.update(cx, |this, cx| {
                this.items.retain(|t| t.id != id);
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }
}

fn push(text: SharedString, bad: bool, cx: &mut App) {
    if std::env::var_os("KASSA_LOG_TOASTS").is_some() {
        eprintln!("toast{}: {text}", if bad { " (ошибка)" } else { "" });
    }
    let Some(host) = cx.try_global::<ToastHost>().map(|h| h.0.clone()) else { return };
    host.update(cx, |toasts, cx| toasts.push(text, bad, cx));
}

/// Обычное сообщение.
pub fn show(text: impl Into<SharedString>, cx: &mut App) {
    push(text.into(), false, cx)
}

/// Ошибка или предупреждение (красное, дольше на экране).
pub fn fail(text: impl Into<SharedString>, cx: &mut App) {
    push(text.into(), true, cx)
}

impl Render for Toasts {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *look::colors(cx);
        let items = self.items.iter().map(|t| {
            let (fill, ink) = if t.bad {
                (if p.glass { p.toast_error_bg.opacity(0.95) } else { p.toast_error_bg }, white())
            } else {
                (p.toast, p.toast_ink)
            };
            let card = div()
                .max_w(px(MAX_WIDTH))
                .px_6()
                .py_3()
                .rounded(px(16.))
                .bg(fill)
                .text_color(ink)
                .shadow(look::glass_shadows(Glass::Regular, &p))
                .child(t.text.clone());
            // Въезд снизу на BOUNCY, уход на SNAP; позиция и скорость хранятся по id.
            let spec = if t.leaving { look::SNAP } else { look::BOUNCY };
            card.with_spring(("toast", t.id), look::spring_animation(spec).to(!t.leaving).from(false), |el, phase| {
                let p = phase.0;
                el.mt(px((1.0 - p) * 60.)).opacity(p.clamp(0., 1.))
            })
        });
        // Внизу по центру, как в окне на Tauri.
        div()
            .absolute()
            .left_0()
            .right_0()
            .bottom(px(24.))
            .flex()
            .justify_center()
            .child(gpui_kit::component::v_flex().gap_2().items_center().children(items))
    }
}
