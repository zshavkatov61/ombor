//! Стеклянные тосты с пружиной. Свои, а не gpui-component Notification: у того своя
//! анимация и непрозрачная поверхность, а здесь нужен вид «Liquid Glass».

use crate::look::{self, Glass, Look};
use gpui_kit::component::{ActiveTheme as _, StyledExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::time::Duration;

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    Info,
    Success,
    Warning,
    Error,
}

struct Toast {
    id: u64,
    kind: Kind,
    title: Option<SharedString>,
    message: SharedString,
    leaving: bool,
}

pub struct Toasts {
    items: Vec<Toast>,
    next_id: u64,
}

/// Глобальная ссылка на список тостов окна.
pub struct ToastHost(pub Entity<Toasts>);
impl Global for ToastHost {}

const WIDTH: f32 = 380.;
const SHOW_FOR: Duration = Duration::from_millis(3500);

impl Toasts {
    pub fn new() -> Self {
        Self { items: Vec::new(), next_id: 1 }
    }

    pub fn push(&mut self, kind: Kind, title: Option<SharedString>, message: SharedString, cx: &mut Context<Self>) {
        let id = self.next_id;
        self.next_id += 1;
        self.items.push(Toast { id, kind, title, message, leaving: false });
        if self.items.len() > 4 {
            self.items.remove(0);
        }
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SHOW_FOR).await;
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

/// Показать тост из любого места, где есть `&mut App`.
pub fn show(kind: Kind, title: Option<&str>, message: impl Into<SharedString>, cx: &mut App) {
    let Some(host) = cx.try_global::<ToastHost>().map(|h| h.0.clone()) else { return };
    let title = title.map(|t| SharedString::from(t.to_string()));
    let message = message.into();
    host.update(cx, |toasts, cx| toasts.push(kind, title, message, cx));
}

impl Render for Toasts {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let glassy = Look::get(cx).glass;
        let items = self.items.iter().map(|t| {
            let (icon, color) = match t.kind {
                Kind::Info => ("i", theme.info),
                Kind::Success => ("✓", theme.success),
                Kind::Warning => ("!", theme.warning),
                Kind::Error => ("×", theme.danger),
            };
            let card = look::glass(
                h_flex()
                    .w(px(WIDTH))
                    .gap_3()
                    .items_start()
                    .px_4()
                    .py_3(),
                Glass::Overlay,
                px(20.),
                cx,
            )
            .when(!glassy, |el| el.bg(theme.popover).shadow_md())
            .child(
                div()
                    .size(px(26.))
                    .flex_none()
                    .rounded_full()
                    .bg(color)
                    .text_color(white())
                    .flex()
                    .items_center()
                    .justify_center()
                    .font_bold()
                    .child(icon),
            )
            .child(
                v_flex()
                    .flex_1()
                    .gap_0p5()
                    .when_some(t.title.clone(), |el, title| el.child(div().font_semibold().child(title)))
                    .child(div().text_sm().child(t.message.clone())),
            );
            // Въезд справа на BOUNCY, уход на SNAP; позиция и скорость хранятся по id.
            let spec = if t.leaving { look::SNAP } else { look::BOUNCY };
            card.with_spring(
                ("toast", t.id),
                look::spring_animation(spec).to(!t.leaving).from(false),
                |el, phase| {
                    let p = phase.0;
                    el.ml(px((1.0 - p) * (WIDTH + 40.))).opacity(p.clamp(0., 1.))
                },
            )
        });
        v_flex()
            .absolute()
            .top(px(72.))
            .right(px(20.))
            .gap_2()
            .items_end()
            .children(items)
    }
}
