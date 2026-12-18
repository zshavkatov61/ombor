//! Склад: проведённые приходы (drawDocs в app.js). Очередь на компьютере: «Проведён, №N» — сервер
//! принял, «Ждёт связи» — уйдёт при следующем обмене, «Не принят: …» — сервер отказал, и такой
//! приход можно вернуть в черновик («Исправить» = doc_reopen) и провести снова.

use crate::bridge;
use crate::shell::{self, Tab};
use crate::{num, toast, ui};
use gpui_kit::component::{ActiveTheme as _, button::Button, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use kassa::receive::Doc;
use kassa::t;

/// Надпись и цвет метки состояния, как status() и tag() в drawDocs.
pub fn state(doc: &Doc) -> (String, ui::Tint) {
    match doc.state.as_str() {
        "sent" => (doc.number.map_or_else(|| t!("Проведён"), |n| t!("Проведён, №{number}", number = n)), ui::Tint::Good),
        "queued" => (t!("Ждёт связи"), ui::Tint::Warn),
        _ => {
            let error = doc.error.clone().filter(|e| !e.is_empty()).unwrap_or_else(|| t!("ошибка"));
            (t!("Не принят: {error}", error = error), ui::Tint::Bad)
        }
    }
}

pub struct DocsView {
    docs: Vec<Doc>,
    loaded: bool,
    turn: u64,
    /// Идёт «Исправить»: второй щелчок не уходит.
    reopening: bool,
}

impl DocsView {
    pub fn new() -> Self {
        Self { docs: Vec::new(), loaded: false, turn: 0, reopening: false }
    }

    /// Вкладка открыта или очередь изменилась (обмен отправил приход, сервер отказал).
    pub fn load(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.turn += 1;
        let mine = self.turn;
        bridge::run(
            window,
            cx,
            |kassa| kassa.docs(),
            move |this, docs, _, cx| {
                if mine != this.turn {
                    return;
                }
                match docs {
                    Ok(docs) => {
                        this.docs = docs;
                        this.loaded = true;
                    }
                    Err(problem) => toast::fail(problem, cx),
                }
                cx.notify();
            },
        );
    }

    fn reopen(&mut self, uuid: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.reopening {
            return;
        }
        self.reopening = true;
        bridge::run(
            window,
            cx,
            move |kassa| kassa.doc_reopen(&uuid),
            |this, result, window, cx| {
                this.reopening = false;
                match result {
                    // Не изнутри update этого экрана: вкладку открывает окно кассы.
                    Ok(()) => window.defer(cx, |window, cx| shell::show_tab(Tab::Receive, window, cx)),
                    Err(problem) => toast::fail(problem, cx),
                }
            },
        );
    }
}

impl Render for DocsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.loaded {
            return div().into_any_element();
        }
        if self.docs.is_empty() {
            return div()
                .size_full()
                .p_4()
                .child(
                    ui::panel(v_flex().w(px(560.)), cx)
                        .child(ui::blank(vec![t!("Проведённые приходы появятся здесь.").into()], cx)),
                )
                .into_any_element();
        }
        let muted = cx.theme().muted_foreground;
        let hover = ui::row_hover(cx);
        let head = ui::head(cx)
            .child(div().w(px(110.)).child(t!("Время")))
            .child(div().flex_1().child(t!("Поставщик")))
            .child(div().w(px(70.)).text_right().child(t!("Строк")))
            .child(div().w(px(380.)).child(t!("Состояние")))
            .child(div().w(px(100.)));
        let rows = self.docs.iter().enumerate().map(|(ix, doc)| {
            let (text, tint) = state(doc);
            let uuid = doc.uuid.clone();
            h_flex()
                .id(("doc", ix))
                .role(Role::Row)
                .aria_label(text.clone())
                .px_3()
                .py_2()
                .gap_3()
                .items_center()
                .rounded(px(12.))
                .hover(|el| el.bg(hover))
                .child(
                    div()
                        .w(px(110.))
                        .flex_none()
                        .text_color(muted)
                        .child(doc.posted_at.as_deref().map(num::time).unwrap_or_default()),
                )
                .child(div().flex_1().min_w_0().truncate().map(|el| {
                    if doc.supplier.is_empty() {
                        el.text_color(muted).child(t!("не указан"))
                    } else {
                        el.child(doc.supplier.clone())
                    }
                }))
                .child(div().w(px(70.)).flex_none().text_right().child(doc.lines.to_string()))
                .child(
                    div().w(px(380.)).flex_none().min_w_0().child(h_flex().min_w_0().child(ui::tag(text, tint, cx).truncate())),
                )
                .child(div().w(px(100.)).flex_none().flex().justify_end().when(doc.state == "refused", |el| {
                    el.child(
                        Button::new(("doc-fix", ix))
                            .h(px(32.))
                            .px_2()
                            .text_sm()
                            .label(t!("Исправить"))
                            .on_click(cx.listener(move |this, _, window, cx| this.reopen(uuid.clone(), window, cx))),
                    )
                }))
        });
        div()
            .id("docs")
            .size_full()
            .p(px(12.))
            .child(
                ui::panel(v_flex().size_full().p_4().gap_1(), cx)
                    .child(ui::title(t!("Приходы"), cx).pb_2())
                    .child(head)
                    .child(div().id("docs-list").flex_1().min_h_0().overflow_y_scroll().child(v_flex().children(rows))),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::state;
    use crate::ui::Tint;
    use kassa::receive::Doc;

    fn doc(state: &str, number: Option<i64>, error: Option<&str>) -> Doc {
        Doc {
            uuid: "u".into(),
            state: state.into(),
            supplier: String::new(),
            posted_at: None,
            number,
            error: error.map(str::to_string),
            lines: 1,
        }
    }

    #[test]
    fn states_of_posted_receipts() {
        assert_eq!(state(&doc("sent", Some(7), None)), ("Проведён, №7".into(), Tint::Good));
        assert_eq!(state(&doc("sent", None, None)), ("Проведён".into(), Tint::Good));
        assert_eq!(state(&doc("queued", None, None)), ("Ждёт связи".into(), Tint::Warn));
        assert_eq!(state(&doc("refused", None, Some("Товар не найден"))), ("Не принят: Товар не найден".into(), Tint::Bad));
        assert_eq!(state(&doc("refused", None, None)), ("Не принят: ошибка".into(), Tint::Bad));
    }
}
