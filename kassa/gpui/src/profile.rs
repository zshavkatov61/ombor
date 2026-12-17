//! Профиль по щелчку на «касса, кассир» вверху (askProfile, askPassword и logOut в app.js): кто
//! вошёл, смена пароля, выход. На связи данные с сервера, без связи то, что касса запомнила при
//! входе (kassa/core profile.rs решает и пишет пометку). Пароли уходят на сервер одним запросом
//! и стираются из окна после каждой попытки; нигде не хранятся.

use crate::bridge;
use crate::look;
use crate::{num, shell, toast, ui};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Sizable as _, WindowExt as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Input, InputState},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use kassa::t;
use serde::Deserialize;

/// Профиль, как его отдаёт касса (Kassa::profile).
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct Profile {
    pub online: bool,
    #[serde(deserialize_with = "bridge::text")]
    pub note: String,
    #[serde(deserialize_with = "bridge::text")]
    pub name: String,
    #[serde(deserialize_with = "bridge::text")]
    pub username: String,
    #[serde(deserialize_with = "bridge::text")]
    pub role_label: String,
    #[serde(deserialize_with = "bridge::text")]
    pub place: String,
    #[serde(deserialize_with = "bridge::text")]
    pub place_kind: String,
    #[serde(deserialize_with = "bridge::text")]
    pub company: String,
    #[serde(deserialize_with = "bridge::text")]
    pub device: String,
    #[serde(deserialize_with = "bridge::text")]
    pub device_uuid: String,
    pub logged_in_at: Option<String>,
    pub last_login: Option<String>,
    #[serde(deserialize_with = "bridge::text")]
    pub server: String,
}

impl Profile {
    /// Строки профиля: пустые не показываются (fact() в askProfile).
    pub fn facts(&self) -> Vec<(String, String)> {
        let shop = self.place_kind != "warehouse";
        let last_login = match (self.online, &self.last_login) {
            (false, _) => String::new(),
            (true, Some(at)) => num::time(at),
            (true, None) => t!("не было"),
        };
        let rows = [
            (t!("Имя"), if self.name.is_empty() { t!("не указано") } else { self.name.clone() }),
            (t!("Логин"), self.username.clone()),
            (t!("Роль"), self.role_label.clone()),
            (if shop { t!("Магазин") } else { t!("Склад") }, self.place.clone()),
            (t!("Компания"), self.company.clone()),
            (if shop { t!("Касса") } else { t!("Компьютер") }, self.device.clone()),
            (t!("Номер компьютера"), self.device_uuid.clone()),
            (t!("Вошли в программу"), self.logged_in_at.as_deref().map(num::time).unwrap_or_default()),
            (t!("Последний вход в кабинет"), last_login),
            (t!("Сервер"), self.server.clone()),
        ];
        rows.into_iter().filter(|(_, value)| !value.is_empty()).collect()
    }
}

/// Окно профиля открыто или открывается: второй щелчок по имени ничего не делает.
#[derive(Default)]
pub struct Asking(pub bool);
impl Global for Asking {}

/// Щелчок по «касса, кассир»: профиль из кассы, потом окно.
pub fn ask(window: &mut Window, cx: &mut App) {
    if cx.try_global::<Asking>().is_some_and(|a| a.0) || window.has_active_dialog(cx) {
        return;
    }
    let Some(shell) = shell::get(cx) else { return };
    cx.set_global(Asking(true));
    shell.update(cx, |_, cx| {
        cx.notify();
        bridge::run(
            window,
            cx,
            |kassa| kassa.profile().and_then(bridge::typed::<Profile>),
            |_, profile, window, cx| {
                cx.set_global(Asking(false));
                cx.notify();
                match profile {
                    Ok(profile) => open(profile, window, cx),
                    Err(problem) => toast::fail(problem, cx),
                }
            },
        );
    });
}

fn open(profile: Profile, window: &mut Window, cx: &mut App) {
    let form = cx.new(|cx| ProfileForm { profile, problem: String::new(), leaving: false, close: cx.focus_handle() });
    // Фокус на «Закрыть»: Enter от сканера, пока окно открыто, ничего не испортит.
    let focus = form.read(cx).close.clone();
    let locked = form.downgrade();
    ui::open(
        window,
        cx,
        form,
        ui::Modal { width: 480., focus: Some(focus) },
        move |cx| locked.upgrade().is_some_and(|f| f.read(cx).leaving),
        |_, _| true,
        shell::focus_scan,
    );
}

pub struct ProfileForm {
    profile: Profile,
    problem: String,
    leaving: bool,
    close: FocusHandle,
}

impl ProfileForm {
    /// Выход. Касса не выпустит с открытой сменой или неотправленными чеками: причина в окне.
    fn log_out(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.leaving {
            return;
        }
        self.leaving = true;
        self.problem.clear();
        cx.notify();
        bridge::run(
            window,
            cx,
            |kassa| kassa.logout(),
            |this, result, window, cx| {
                this.leaving = false;
                match result {
                    Ok(()) => {
                        window.close_dialog(cx);
                        shell::refresh(window, cx);
                    }
                    Err(problem) => this.problem = problem,
                }
                cx.notify();
            },
        );
    }
}

impl Render for ProfileForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = &self.profile;
        let online = p.online;
        let paper = look::colors(cx).notes;
        // Тот же кружок, что вверху, крупнее; рядом заголовок и логин (.who-head).
        let name = if p.name.is_empty() { bridge::Status::get(cx).cashier.clone() } else { p.name.clone() };
        let head = h_flex().gap_3().items_center().child(ui::avatar(&name, 44.)).child(
            v_flex().min_w_0().child(ui::title(t!("Профиль"), cx)).when(!p.username.is_empty(), |el| {
                el.child(div().text_sm().text_color(cx.theme().muted_foreground).truncate().child(p.username.clone()))
            }),
        );
        v_flex()
            .gap_4()
            .child(head)
            // Пометка core (profile::OFFLINE_NOTE и другие) — ключ перевода или уже переведённый текст.
            .when(!p.note.is_empty(), |el| el.child(div().px_4().py_2().rounded(px(8.)).bg(paper).child(kassa::i18n::t(&p.note))))
            .child(ui::facts_column(p.facts(), 212., cx))
            .when(!online, |el| el.child(ui::muted(t!("Пароль меняется только на связи с сервером."), cx)))
            .child(ui::problem(&self.problem, cx))
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("profile-password")
                            .h(px(40.))
                            .px_4()
                            .primary()
                            .label(t!("Сменить пароль"))
                            .disabled(!online || self.leaving)
                            .on_click(|_, window, cx| {
                                // Одно окно за раз, как в app.js: окно пароля сменяет профиль.
                                window.close_dialog(cx);
                                ask_password(window, cx);
                            }),
                    )
                    .child(
                        Button::new("profile-logout")
                            .h(px(40.))
                            .px_4()
                            .label(t!("Выйти"))
                            .loading(self.leaving)
                            .disabled(self.leaving)
                            .on_click(cx.listener(|this, _, window, cx| this.log_out(window, cx))),
                    )
                    .child(
                        Button::new("profile-close")
                            .h(px(40.))
                            .px_4()
                            .label(t!("Закрыть"))
                            .disabled(self.leaving)
                            .track_focus(&self.close)
                            .on_click(|_, window, cx| {
                                window.close_dialog(cx);
                                shell::focus_scan(window, cx);
                            }),
                    ),
            )
    }
}

// ---------------------------------------------------------------------- смена пароля

pub fn ask_password(window: &mut Window, cx: &mut App) {
    let form = cx.new(|cx| PasswordForm::new(window, cx));
    let focus = form.read(cx).old.read(cx).focus_handle(cx);
    let (locked, ok) = (form.downgrade(), form.downgrade());
    ui::open(
        window,
        cx,
        form,
        ui::Modal { width: 480., focus: Some(focus) },
        move |cx| locked.upgrade().is_some_and(|f| f.read(cx).busy),
        // Enter в поле всплывает до окна (NOTES.md): смена пароля живёт здесь.
        move |window, cx| {
            ok.update(cx, |form, cx| form.submit(window, cx)).ok();
            false
        },
        shell::focus_scan,
    );
}

pub struct PasswordForm {
    old: Entity<InputState>,
    fresh: Entity<InputState>,
    again: Entity<InputState>,
    problem: String,
    busy: bool,
}

impl PasswordForm {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut secret = |cx: &mut Context<Self>| cx.new(|cx| InputState::new(window, cx).masked(true));
        Self { old: secret(cx), fresh: secret(cx), again: secret(cx), problem: String::new(), busy: false }
    }

    /// Пароли стираются после каждой попытки, удачной или нет.
    fn clear(&self, window: &mut Window, cx: &mut Context<Self>) {
        for field in [&self.old, &self.fresh, &self.again] {
            field.update(cx, |f, cx| f.set_value("", window, cx));
        }
    }

    fn focus_old(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.old.update(cx, |f, cx| f.focus(window, cx));
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let value = |field: &Entity<InputState>, cx: &App| field.read(cx).value().to_string();
        // Обязательные поля (required в форме app.js): пустое получает курсор, запроса нет.
        if let Some(empty) = [&self.old, &self.fresh, &self.again].into_iter().find(|f| value(f, cx).is_empty()) {
            empty.update(cx, |f, cx| f.focus(window, cx));
            return;
        }
        self.problem.clear();
        let (old, new, again) = (value(&self.old, cx), value(&self.fresh, cx), value(&self.again, cx));
        if new != again {
            self.problem = t!("Введенные пароли не совпадают");
            self.clear(window, cx);
            self.focus_old(window, cx);
            cx.notify();
            return;
        }
        self.busy = true;
        cx.notify();
        bridge::run(
            window,
            cx,
            move |kassa| kassa.change_password(&old, &new),
            |this, result, window, cx| {
                this.busy = false;
                this.clear(window, cx);
                match result {
                    Ok(done) => {
                        window.close_dialog(cx);
                        toast::show(format!("{done} {}", t!("На других компьютерах и в кабинете войдите с новым паролем.")), cx);
                        shell::focus_scan(window, cx);
                    }
                    Err(problem) => {
                        this.problem = problem;
                        this.focus_old(window, cx);
                    }
                }
                cx.notify();
            },
        );
    }
}

impl Render for PasswordForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let busy = self.busy;
        v_flex()
            .gap_3()
            .child(ui::title(t!("Сменить пароль"), cx))
            .child(ui::field(
                t!("Старый пароль"),
                look::input(Input::new(&self.old), cx).large().id("password-old").aria_label(t!("Старый пароль")),
                None,
                cx,
            ))
            .child(ui::field(
                t!("Новый пароль"),
                look::input(Input::new(&self.fresh), cx).large().id("password-new").aria_label(t!("Новый пароль")),
                Some(t!("Не короче 8 символов, не только цифры")),
                cx,
            ))
            .child(ui::field(
                t!("Новый пароль ещё раз"),
                look::input(Input::new(&self.again), cx).large().id("password-again").aria_label(t!("Новый пароль ещё раз")),
                None,
                cx,
            ))
            .child(ui::muted(t!("Другие ваши сессии в программе и в кабинете завершатся, здесь вход останется."), cx))
            .child(ui::problem(&self.problem, cx))
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("password-submit")
                            .h(px(40.))
                            .px_4()
                            .primary()
                            .label(t!("Сменить пароль"))
                            .loading(busy)
                            .disabled(busy)
                            .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx))),
                    )
                    .child(Button::new("password-cancel").h(px(40.)).px_4().label(t!("Отмена")).disabled(busy).on_click(
                        |_, window, cx| {
                            window.close_dialog(cx);
                            shell::focus_scan(window, cx);
                        },
                    )),
            )
    }
}

#[cfg(test)]
mod tests {
    // Не `use super::*`: вместе с gpui_kit::* пришёл бы его макрос `test` вместо обычного #[test].
    use super::Profile;
    use serde_json::json;

    #[test]
    fn online_profile_shows_what_the_server_sent() {
        let profile: Profile = serde_json::from_value(json!({
            "online": true, "note": "", "name": "Анна", "username": "demo_shop1", "role": "store", "role_label": "Кассир",
            "manager": false, "place": "Магазин 1", "place_kind": "store", "company": "Демо", "device": "Касса 1",
            "logged_in_at": "2026-12-16T05:00:00+00:00", "last_login": null, "server": "http://127.0.0.1:8097"
        }))
        .unwrap();
        let names: Vec<String> = profile.facts().into_iter().map(|(name, _)| name).collect();
        assert_eq!(
            names,
            ["Имя", "Логин", "Роль", "Магазин", "Компания", "Касса", "Вошли в программу", "Последний вход в кабинет", "Сервер"]
        );
        assert_eq!(profile.facts()[7].1, "не было");
    }

    #[test]
    fn offline_profile_is_what_the_login_remembered() {
        // Так отдаёт kassa/core без связи: имени может не быть, времени входа нет.
        let profile: Profile = serde_json::from_value(json!({
            "online": false, "note": "Нет связи: данные с прошлого входа", "name": "", "username": "", "role": "warehouse",
            "role_label": "Сотрудник склада", "manager": false, "place": "Склад", "place_kind": "warehouse", "company": null,
            "device": "Склад 1", "server": "http://x", "logged_in_at": null, "last_login": null
        }))
        .unwrap();
        assert_eq!(
            profile.facts(),
            [
                ("Имя", "не указано"),
                ("Роль", "Сотрудник склада"),
                ("Склад", "Склад"),
                ("Компьютер", "Склад 1"),
                ("Сервер", "http://x")
            ]
            .map(|(name, value)| (name.to_string(), value.to_string()))
        );
    }
}
