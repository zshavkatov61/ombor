//! Сообщения кассиру, как toast() в app.js: обычное держится 3 с, ошибка 7 с.
//! Свои стеклянные тосты с пружиной (въезд BOUNCY, уход SNAP), а не Notification из
//! gpui-component: у того своя анимация и непрозрачная поверхность.

use crate::look::{self, Glass, Look};
use gpui_kit::component::{ActiveTheme as _, StyledExt as _, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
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

const WIDTH: f32 = 440.;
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
        let theme = cx.theme();
        let glassy = Look::get(cx).glass;
        let items = self.items.iter().map(|t| {
            let (icon, color) = if t.bad { ("!", theme.danger) } else { ("✓", theme.success) };
            let card = look::glass(h_flex().w(px(WIDTH)).gap_3().items_center().px_4().py_3(), Glass::Overlay, px(20.), cx)
                .when(!glassy, |el| el.bg(if t.bad { theme.danger } else { theme.foreground }).text_color(white()).shadow_md())
                .child(
                    div()
                        .size(px(26.))
                        .flex_none()
                        .rounded_full()
                        .bg(if glassy { color } else { white().opacity(0.25) })
                        .text_color(white())
                        .flex()
                        .items_center()
                        .justify_center()
                        .font_bold()
                        .child(icon),
                )
                .child(div().flex_1().child(t.text.clone()));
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
