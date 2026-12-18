//! Вход (drawLogin в app.js): адрес сервера при первом входе, логин, пароль, название компьютера
//! при первом входе, ссылка «сменить» для сервера, ошибка под формой.

use crate::bridge::{self, Status};
use crate::language::{LanguagePick, Place};
use crate::look::{self, Glass};
use crate::{server, toast, ui};
use gpui_kit::component::{
    ActiveTheme as _, Sizable as _,
    button::Button,
    h_flex,
    input::{Input, InputEvent, InputState},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use kassa::t;

/// Вход прошёл: окно перечитывает состояние кассы.
pub struct LoggedIn;

pub struct LoginView {
    server: Entity<InputState>,
    username: Entity<InputState>,
    password: Entity<InputState>,
    device: Entity<InputState>,
    /// Язык в правом верхнем углу: выбрать его можно до входа.
    language: Entity<LanguagePick>,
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
        let device = cx.new(|cx| InputState::new(window, cx));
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
        let language = cx.new(|cx| LanguagePick::new(Place::Corner, window, cx));
        Self { server, username, password, device, language, problem, busy: false, _subs: subs }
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
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let status = Status::get(cx).clone();
        let title = if status.store.is_empty() {
            t!("Вход в Ombor")
        } else if status.warehouse() {
            t!("Склад «{name}»", name = status.store)
        } else {
            t!("Касса магазина «{name}»", name = status.store)
        };
        ui::placeholder(&self.device, t!("Например, Касса 1 или Склад 1"), window, cx);
        let muted = cx.theme().muted_foreground;
        let form = v_flex()
            .gap_4()
            // Адрес запоминается при первом входе; сменить его можно ссылкой «сменить» или в настройках.
            .when(status.server.is_empty(), |form| {
                form.child(ui::field(
                    t!("Адрес сервера"),
                    look::input(Input::new(&self.server), cx).large().id("login-server"),
                    Some(t!("Его выдают вместе с логином")),
                    cx,
                ))
            })
            .child(ui::field(
                t!("Логин магазина или склада"),
                look::input(Input::new(&self.username), cx).large().id("login-username"),
                None,
                cx,
            ))
            .child(ui::field(t!("Пароль"), look::input(Input::new(&self.password), cx).large().id("login-password"), None, cx))
            .when(status.device.is_empty(), |form| {
                form.child(ui::field(
                    t!("Название этого компьютера"),
                    look::input(Input::new(&self.device), cx).large().id("login-device"),
                    None,
                    cx,
                ))
            })
            .when(!status.server.is_empty(), |form| {
                let typed = String::new();
                form.child(
                    h_flex()
                        .gap_1()
                        .flex_wrap()
                        .text_sm()
                        .text_color(muted)
                        .child(t!("Сервер {server}", server = status.server))
                        .child(
                            Button::new("login-change-server")
                                .h(px(32.))
                                .px_2()
                                .label(t!("сменить"))
                                .on_click(move |_, window, cx| server::ask(typed.clone(), window, cx)),
                        ),
                )
            })
            // Номер компьютера: по нему компьютер находят в админке, например чтобы перенести в другое место.
            .when(!status.device_uuid.is_empty(), |form| {
                let number = status.device_uuid.clone();
                form.child(
                    v_flex().gap_0p5().text_sm().text_color(muted).child(t!("Номер компьютера")).child(
                        h_flex()
                            .gap_3()
                            .flex_wrap()
                            .child(div().text_color(cx.theme().foreground).child(status.device_uuid.clone()))
                            .child(
                                Button::new("login-copy-number").h(px(32.)).px_2().text_sm().label(t!("скопировать")).on_click(
                                    move |_, _, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(number.clone()));
                                        toast::show(t!("Номер скопирован"), cx);
                                    },
                                ),
                            ),
                    ),
                )
            })
            .child(ui::problem(&self.problem, cx))
            .child(
                ui::huge("login-submit", t!("Войти"), self.busy, false, cx)
                    .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx))),
            );

        // Как .center в app.js: заголовок над панелью, панель шириной 428; язык — в правом верхнем углу.
        let name = (!status.store.is_empty()).then_some(status.store.as_str());
        div()
            .size_full()
            .relative()
            .flex()
            .items_center()
            .justify_center()
            .child(
                v_flex()
                    .w(px(428.))
                    .gap_6()
                    .child(
                        title_lines(&title, name)
                            .into_iter()
                            .fold(look::display(v_flex().px_6().text_size(px(23.)).line_height(px(25.)), cx), |el, line| {
                                el.child(line)
                            }),
                    )
                    .child(look::glass(v_flex().p_6(), Glass::Thick, look::colors(cx).radius_panel, cx).child(form)),
            )
            .child(div().absolute().top(px(16.)).right(px(16.)).child(self.language.clone()))
    }
}

/// Заголовок входа в одну или две строки. В app.js у h1 text-wrap: balance: длинное «Касса магазина
/// «Магазин Чиланзар»» переносится перед названием, а не посреди него. В GPUI балансировки нет:
/// если заголовок не помещается в строку (~30 знаков при 23 px в 380 px), название в кавычках
/// (на любом языке: «…», “…”) уходит на свою строку: перед ним, а если перевод начинается с
/// названия («Магазин Чиланзар» doʻkoni kassasi) — после него.
fn title_lines(title: &str, name: Option<&str>) -> Vec<String> {
    let whole = vec![title.to_string()];
    let Some(name) = name.filter(|n| !n.is_empty()) else { return whole };
    let Some(at) = title.find(name) else { return whole };
    if title.chars().count() <= 30 {
        return whole;
    }
    // Название с кавычками и знаками вокруг: до пробела слева и справа.
    let start = title[..at].rfind(' ').map_or(0, |space| space + 1);
    let end = title[at + name.len()..].find(' ').map_or(title.len(), |space| at + name.len() + space);
    let (before, quoted, after) = (title[..start].trim(), &title[start..end], title[end..].trim());
    if !before.is_empty() {
        vec![before.to_string(), title[start..].trim().to_string()]
    } else if !after.is_empty() {
        vec![quoted.to_string(), after.to_string()]
    } else {
        whole
    }
}

#[cfg(test)]
mod tests {
    // Не `use super::*`: вместе с gpui_kit::* пришёл бы его макрос `test` вместо обычного #[test].
    use super::title_lines;

    #[test]
    fn long_titles_break_before_the_name() {
        let shop = Some("Магазин Чиланзар");
        assert_eq!(title_lines("Касса магазина «Магазин Чиланзар»", shop), ["Касса магазина", "«Магазин Чиланзар»"]);
        assert_eq!(title_lines("Склад «Главный склад»", Some("Главный склад")), ["Склад «Главный склад»"]);
        assert_eq!(title_lines("Вход в Ombor", None), ["Вход в Ombor"]);
        // Перевод: название в своих кавычках, в узбекском — в начале заголовка.
        assert_eq!(
            title_lines("Register of the store “Магазин Чиланзар”", shop),
            ["Register of the store", "“Магазин Чиланзар”"]
        );
        assert_eq!(title_lines("«Магазин Чиланзар» doʻkoni kassasi", shop), ["«Магазин Чиланзар»", "doʻkoni kassasi"]);
        assert_eq!(title_lines("«Магазин Чиланзар» дўкони кассаси", shop), ["«Магазин Чиланзар»", "дўкони кассаси"]);
    }
}
