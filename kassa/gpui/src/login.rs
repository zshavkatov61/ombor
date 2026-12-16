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
                    look::input(Input::new(&self.server), cx).large().id("login-server"),
                    Some("Его выдают вместе с логином"),
                    cx,
                ))
            })
            .child(ui::field(
                "Логин магазина или склада",
                look::input(Input::new(&self.username), cx).large().id("login-username"),
                None,
                cx,
            ))
            .child(ui::field("Пароль", look::input(Input::new(&self.password), cx).large().id("login-password"), None, cx))
            .when(status.device.is_empty(), |form| {
                form.child(ui::field(
                    "Название этого компьютера",
                    look::input(Input::new(&self.device), cx).large().id("login-device"),
                    None,
                    cx,
                ))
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
                ui::huge("login-submit", "Войти", self.busy, false, cx)
                    .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx))),
            );

        // Как .center в app.js: заголовок над панелью, панель шириной 428.
        div().size_full().flex().items_center().justify_center().child(
            v_flex()
                .w(px(428.))
                .gap_6()
                .child(
                    title_lines(&title)
                        .into_iter()
                        .fold(v_flex().px_6().text_size(px(23.)).line_height(px(25.)).font_semibold(), |el, line| el.child(line)),
                )
                .child(look::glass(v_flex().p_6(), Glass::Thick, px(20.), cx).child(form)),
        )
    }
}

/// Заголовок входа в одну или две строки. В app.js у h1 text-wrap: balance: длинное «Касса магазина
/// «Магазин Чиланзар»» переносится перед названием, а не посреди него. В GPUI балансировки нет:
/// если заголовок не помещается в строку (~30 знаков при 23 px в 380 px), он делится перед «.
fn title_lines(title: &str) -> Vec<String> {
    match title.find(" «") {
        Some(at) if title.chars().count() > 30 => vec![title[..at].to_string(), title[at + 1..].to_string()],
        _ => vec![title.to_string()],
    }
}

#[cfg(test)]
mod tests {
    // Не `use super::*`: вместе с gpui_kit::* пришёл бы его макрос `test` вместо обычного #[test].
    use super::title_lines;

    #[test]
    fn long_titles_break_before_the_name() {
        assert_eq!(title_lines("Касса магазина «Магазин Чиланзар»"), ["Касса магазина", "«Магазин Чиланзар»"]);
        assert_eq!(title_lines("Склад «Главный склад»"), ["Склад «Главный склад»"]);
        assert_eq!(title_lines("Вход в Ombor"), ["Вход в Ombor"]);
    }
}
