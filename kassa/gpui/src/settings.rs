//! Вкладка «Настройки»: Switch, Input, вид (стекло, анимации, размытие окна), тест тоста.

use crate::look::{self, Glass, Look};
use crate::toast::{self, Kind};
use gpui_kit::component::{
    Sizable as _, StyledExt as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Input, InputState},
    switch::Switch,
    v_flex,
};
use gpui_kit::*;

pub struct SettingsView {
    print_receipt: bool,
    sound: bool,
    printer: Entity<InputState>,
    server: Entity<InputState>,
}

impl SettingsView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self {
            print_receipt: true,
            sound: false,
            printer: cx.new(|cx| InputState::new(window, cx).default_value("XPrinter XP-80 (USB)")),
            server: cx.new(|cx| InputState::new(window, cx).default_value("https://ombor.uz")),
        }
    }
}

fn change_look(window: &mut Window, cx: &mut App, edit: impl FnOnce(&mut Look)) {
    let mut look = Look::get(cx);
    edit(&mut look);
    look.apply(Some(window), cx);
}

impl Render for SettingsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let current = Look::get(cx);
        let section = |title: &'static str, cx: &App| {
            look::glass(v_flex().gap_4().p_5().w(px(560.)), Glass::Thick, px(24.), cx)
                .child(div().text_lg().font_bold().child(title))
        };
        h_flex()
            .p_4()
            .gap_4()
            .items_start()
            .child(
                section("Касса", cx)
                    .child(
                        Switch::new("print")
                            .label("Печатать чек после оплаты")
                            .checked(self.print_receipt)
                            .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                this.print_receipt = *checked;
                                cx.notify();
                            })),
                    )
                    .child(
                        Switch::new("sound")
                            .label("Звук при сканировании")
                            .checked(self.sound)
                            .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                this.sound = *checked;
                                cx.notify();
                            })),
                    )
                    .child(v_flex().gap_1().child("Принтер чеков").child(Input::new(&self.printer)))
                    .child(v_flex().gap_1().child("Сервер").child(Input::new(&self.server)))
                    .child(
                        div()
                            .text_sm()
                            .opacity(0.7)
                            .child("Шрифт Onest (SIL OFL 1.1). Проверка: Ўў Ққ Ғғ Ҳҳ — узбекская кириллица."),
                    ),
            )
            .child(
                section("Вид", cx)
                    .child(
                        Switch::new("glass")
                            .label("Стекло (Liquid Glass)")
                            .checked(current.glass)
                            .on_click(|checked: &bool, window, cx| {
                                let glass = *checked;
                                change_look(window, cx, |look| look.glass = glass)
                            }),
                    )
                    .child(
                        Switch::new("motion")
                            .label("Анимации на пружинах")
                            .checked(current.motion)
                            .on_click(|checked: &bool, window, cx| {
                                let motion = *checked;
                                change_look(window, cx, |look| look.motion = motion)
                            }),
                    )
                    .child(
                        Switch::new("window-blur")
                            .label("Размытие окна (рабочий стол сквозь окно)")
                            .checked(current.window_blur)
                            .on_click(|checked: &bool, window, cx| {
                                let blur = *checked;
                                change_look(window, cx, |look| look.window_blur = blur)
                            }),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .child(Button::new("toast").label("Показать уведомление").on_click(|_, _, cx| {
                                toast::show(
                                    Kind::Info,
                                    Some("Обмен с сервером"),
                                    "Получено 5 000 товаров. Ёлки, ЁЖ, ЩУКА, ЪЭЮЯ — кириллица на месте.",
                                    cx,
                                )
                            }))
                            .child(
                                Button::new("stats")
                                    .ghost()
                                    .small()
                                    .label("Статистика кадров (F12)")
                                    .on_click(|_, window, _| crate::toggle_frame_stats(window)),
                            ),
                    ),
            )
    }
}
