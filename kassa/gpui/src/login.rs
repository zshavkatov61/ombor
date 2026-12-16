//! Вход (drawLogin в app.js): адрес сервера при первом входе, логин, пароль, название компьютера
//! при первом входе, ссылка «сменить» для сервера, ошибка под формой.

use crate::bridge::{self, Status};
use crate::look::{self, Glass};
use crate::{server, ui};
use gpui_kit::component::{
    ActiveTheme as _, Sizable as _, StyledExt as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Input, InputEvent, InputState},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

/// Вход прошёл: окно перечитывает состояние кассы.
pub struct LoggedIn;

pub struct LoginView {
    server: Entity<InputState>,
    username: Entity<InputState>,
    password: Entity<InputState>,
    device: Entity<InputState>,
    problem: String,
    busy: bool,
    _subs: Vec<Subscription>,
}

impl EventEmitter<LoggedIn> for LoginView {}

impl LoginView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let server = cx.new(|cx| InputState::new(window, cx).placeholder("https://…"));
        let username = cx.new(|cx| InputState::new(window, cx));
        let password = cx.new(|cx| InputState::new(window, cx).masked(true));
        let device = cx.new(|cx| InputState::new(window, cx).placeholder("Например, Касса 1 или Склад 1"));
        let subs = [&server, &username, &password, &device]
            .into_iter()
            .map(|input| {
                cx.subscribe_in(input, window, |this, _, event: &InputEvent, window, cx| {
                    if let InputEvent::PressEnter { .. } = event {
                        this.submit(window, cx);
                    }
                })
            })
            .collect();
        let problem = Status::get(cx).denied.clone();
        Self { server, username, password, device, problem, busy: false, _subs: subs }
    }

    /// Курсор в первое пустое поле (autofocus в app.js).
    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        let status = Status::get(cx);
        let first = if status.server.is_empty() { &self.server } else { &self.username };
        first.update(cx, |input, cx| input.focus(window, cx));
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let status = Status::get(cx).clone();
        let value = |input: &Entity<InputState>, cx: &App| input.read(cx).value().to_string();
        let server = if status.server.is_empty() { value(&self.server, cx) } else { status.server.clone() };
        let device = if status.device.is_empty() { value(&self.device, cx) } else { status.device.clone() };
        let (username, password) = (value(&self.username, cx), value(&self.password, cx));
        // Обязательные поля (required в форме app.js): пустое поле получает курсор, запроса нет.
        let empty = if status.server.is_empty() && server.trim().is_empty() {
            Some(&self.server)
        } else if username.trim().is_empty() {
            Some(&self.username)
        } else if password.is_empty() {
            Some(&self.password)
        } else {
            None
        };
        if let Some(input) = empty {
            input.update(cx, |input, cx| input.focus(window, cx));
            return;
        }
        self.problem.clear();
        self.busy = true;
        cx.notify();
        bridge::run(
            window,
            cx,
            move |kassa| kassa.login(&server, &username, &password, &device),
            |this, result, window, cx| {
                this.busy = false;
                match result {
                    Ok(()) => cx.emit(LoggedIn),
                    Err(problem) => {
                        this.problem = problem;
                        this.password.update(cx, |input, cx| input.focus(window, cx));
                    }
                }
                cx.notify();
            },
        );
    }
}

impl Render for LoginView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let status = Status::get(cx).clone();
        let title = if status.store.is_empty() {
            "Вход в Ombor".to_string()
        } else if status.warehouse() {
            format!("Склад «{}»", status.store)
        } else {
            format!("Касса магазина «{}»", status.store)
        };
        let muted = cx.theme().muted_foreground;
        let form = v_flex()
            .gap_4()
            // Адрес запоминается при первом входе; сменить его можно ссылкой «сменить» или в настройках.
            .when(status.server.is_empty(), |form| {
                form.child(ui::field(
                    "Адрес сервера",
                    Input::new(&self.server).large().id("login-server"),
                    Some("Его выдают вместе с логином"),
                    cx,
                ))
            })
            .child(ui::field("Логин магазина или склада", Input::new(&self.username).large().id("login-username"), None, cx))
            .child(ui::field("Пароль", Input::new(&self.password).large().id("login-password"), None, cx))
            .when(status.device.is_empty(), |form| {
                form.child(ui::field("Название этого компьютера", Input::new(&self.device).large().id("login-device"), None, cx))
            })
            .when(!status.server.is_empty(), |form| {
                let typed = String::new();
                form.child(
                    h_flex().gap_1().flex_wrap().text_sm().text_color(muted).child(format!("Сервер {}", status.server)).child(
                        Button::new("login-change-server")
                            .link()
                            .label("сменить")
                            .on_click(move |_, window, cx| server::ask(typed.clone(), window, cx)),
                    ),
                )
            })
            .child(ui::problem(&self.problem, cx))
            .child(
                ui::huge("login-submit", "Войти", self.busy).on_click(cx.listener(|this, _, window, cx| this.submit(window, cx))),
            );

        div().size_full().flex().items_center().justify_center().child(
            look::glass(v_flex().w(px(460.)).gap_5().p_8(), Glass::Thick, px(28.), cx)
                .child(div().text_size(px(28.)).line_height(px(34.)).font_semibold().child(title))
                .child(form),
        )
    }
}
