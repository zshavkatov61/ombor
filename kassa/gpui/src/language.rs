//! Выбор языка (languageSelect в app.js): в правом верхнем углу входа, чтобы выбрать его до входа, и
//! в настройках («Экран» → «Язык»). Языки и их названия на самих языках — из kassa/core (Locale::ALL).
//! Язык меняет только касса (Kassa::set_language): запоминает его в настройках компьютера, сразу
//! переводит свои тексты, чеки и отчёты и заново подключает сокет, чтобы и сервер отвечал на нём
//! (Accept-Language). Окно потом рисует всё заново на месте (shell::language_changed): чек, заявка,
//! проверка поставки, черновик прихода и набранное в полях остаются.

use crate::look;
use crate::settings::Item;
use crate::{shell, toast, ui};
use gpui_kit::component::{
    h_flex,
    select::{Select, SelectEvent, SelectState},
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use kassa::i18n::{self, Locale};
use kassa::t;

/// Значок языка на входе: шар с меридианом и экватором (globe в PLACE_ICONS app.js).
pub const GLOBE_ICON: &str = "kassa/globe.svg";

type Languages = Entity<SelectState<Vec<Item<&'static str>>>>;

/// Где стоит выбор: в углу входа (капля со значком) или полем в настройках.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Place {
    Corner,
    Field,
}

pub struct LanguagePick {
    place: Place,
    state: Languages,
    /// Язык, который сейчас выбран в списке: другой выбор (второй список, смена в другом месте) —
    /// список показывает язык кассы.
    shown: Locale,
    busy: bool,
    _sub: Subscription,
}

impl LanguagePick {
    pub fn new(place: Place, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let items: Vec<Item<&'static str>> = Locale::ALL.iter().map(|l| Item::new(l.code(), l.name())).collect();
        let shown = i18n::locale();
        let state = cx.new(|cx| {
            let mut state = SelectState::new(items, None, window, cx);
            state.set_selected_value(&shown.code(), window, cx);
            state
        });
        let sub = cx.subscribe_in(&state, window, |this, _, event: &SelectEvent<Vec<Item<&'static str>>>, window, cx| {
            if let SelectEvent::Confirm(Some(code)) = event {
                this.choose(code, window, cx);
            }
        });
        Self { place, state, shown, busy: false, _sub: sub }
    }

    /// Новый язык: касса запоминает его и переключается, окно рисует всё заново.
    fn choose(&mut self, code: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy || code == i18n::locale().code() {
            return;
        }
        self.busy = true;
        cx.notify();
        crate::bridge::run(
            window,
            cx,
            move |kassa| kassa.set_language(code),
            |this, result, window, cx| {
                this.busy = false;
                match result {
                    Ok(_) => shell::language_changed(window, cx),
                    Err(problem) => toast::fail(problem, cx),
                }
                cx.notify();
            },
        );
    }
}

impl Render for LanguagePick {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let current = i18n::locale();
        if self.shown != current {
            self.shown = current;
            self.state.update(cx, |state, cx| state.set_selected_value(&current.code(), window, cx));
        }
        let p = *look::colors(cx);
        let select = Select::new(&self.state).accessibility_label(t!("Язык")).disabled(self.busy);
        match self.place {
            Place::Field => {
                ui::field(t!("Язык"), select.id("language").h(px(40.)).bg(p.field).border_color(p.field_border), None, cx)
                    .child(div().text_xs().text_color(p.muted).child(t!("Экран, чеки и ответы сервера будут на этом языке.")))
                    .into_any_element()
            }
            // Капля в углу входа (.lang-pick): значок шара и список без своей рамки.
            Place::Corner => h_flex()
                .id("lang-pick")
                .w(px(232.))
                .h(px(38.))
                .pl(px(12.))
                .gap_1()
                .items_center()
                .rounded_full()
                .bg(p.surface)
                .border_1()
                .border_color(p.rule_2)
                .text_color(p.ink_2)
                .child(svg().path(GLOBE_ICON).flex_none().size(px(18.)).text_color(p.ink_2))
                .child(div().flex_1().min_w_0().child(select.id("language-corner").appearance(false).h(px(36.))))
                .when(self.busy, |el| el.opacity(0.6))
                .into_any_element(),
        }
    }
}
