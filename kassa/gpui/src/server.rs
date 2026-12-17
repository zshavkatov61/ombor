//! Смена сервера (askServer в app.js). Программа выходит и забывает всё, что относится к прежнему
//! серверу; что пропадёт, касса говорит до подтверждения (server_pending), а удаление
//! неотправленного нужно отметить. Правила проверяет kassa/core (change_server).

use crate::bridge::{self, Status};
use crate::look;
use crate::{shell, toast, ui};
use gpui_kit::component::{
    Disableable as _, Sizable as _, WindowExt as _,
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
    h_flex,
    input::{Input, InputState},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use kassa::sync::Pending;
use kassa::t;

/// Открывает окно смены сервера. typed: адрес, уже введённый в прошлый раз.
pub fn ask(typed: String, window: &mut Window, cx: &mut App) {
    let Some(shell) = shell::get(cx) else { return };
    shell.update(cx, |_, cx| {
        bridge::run(
            window,
            cx,
            |kassa| kassa.server_pending(),
            move |_, pending, window, cx| match pending {
                Ok(pending) => open(typed, pending, window, cx),
                Err(problem) => toast::fail(problem, cx),
            },
        )
    });
}

fn lost(pending: &Pending) -> Vec<String> {
    [
        pending.shift.then(|| t!("открытая смена")),
        (pending.sales > 0).then(|| t!("чеков: {count}", count = pending.sales)),
        (pending.shifts > 0).then(|| t!("смен: {count}", count = pending.shifts)),
        (pending.docs > 0).then(|| t!("приходов: {count}", count = pending.docs)),
    ]
    .into_iter()
    .flatten()
    .collect()
}

fn open(typed: String, pending: Pending, window: &mut Window, cx: &mut App) {
    let form = cx.new(|cx| ServerForm::new(typed, pending, window, cx));
    let focus = form.read(cx).field.read(cx).focus_handle(cx);
    let (locked, ok) = (form.downgrade(), form.downgrade());
    ui::open(
        window,
        cx,
        form,
        ui::Modal { width: 520., focus: Some(focus) },
        move |cx| locked.upgrade().is_some_and(|form| form.read(cx).busy),
        move |window, cx| {
            ok.update(cx, |form, cx| form.submit(window, cx)).ok();
            false
        },
        |_, _| {},
    );
}

pub struct ServerForm {
    field: Entity<InputState>,
    force: bool,
    lost: Vec<String>,
    pending: Pending,
    problem: String,
    busy: bool,
}

impl ServerForm {
    fn new(typed: String, pending: Pending, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let field = cx.new(|cx| InputState::new(window, cx).placeholder("https://…").default_value(typed));
        Self { field, force: false, lost: lost(&pending), pending, problem: String::new(), busy: false }
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let server = self.field.read(cx).value().to_string();
        if server.trim().is_empty() {
            self.field.update(cx, |field, cx| field.focus(window, cx));
            return;
        }
        self.problem.clear();
        self.busy = true;
        cx.notify();
        let (force, had_lost) = (self.force, !self.lost.is_empty());
        // Пока окно было открыто, что-то могло уйти на сервер или появиться: проверяем заново.
        bridge::run(
            window,
            cx,
            move |kassa| {
                let now = kassa.server_pending()?;
                if now.lost() > 0 && !force {
                    return Ok(Err(now));
                }
                kassa.change_server(&server, force).map(Ok)
            },
            move |this, result, window, cx| {
                this.busy = false;
                match result {
                    Ok(Ok(_)) => {
                        window.close_dialog(cx);
                        shell::server_changed(window, cx);
                        toast::show(t!("Сервер сменён. Войдите заново"), cx);
                    }
                    Ok(Err(now)) if !had_lost => {
                        // Неотправленное появилось, пока окно было открыто: показываем его заново.
                        let typed = this.field.read(cx).value().to_string();
                        window.close_dialog(cx);
                        open(typed, now, window, cx);
                    }
                    Ok(Err(_)) => this.problem = t!("Отметьте, что неотправленное можно удалить, или дождитесь связи с сервером"),
                    Err(problem) => this.problem = problem,
                }
                cx.notify();
            },
        );
    }
}

impl Render for ServerForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let current = Status::get(cx).server.clone();
        let busy = self.busy;
        v_flex()
            .gap_3()
            .child(ui::title(t!("Сменить сервер"), cx))
            .child(ui::muted(
                t!(
                    "Программа выйдет и удалит с компьютера каталог, остатки и историю этого сервера. На сервере останется только то, что уже отправлено. Копия данных сохранится в папке программы."
                ),
                cx,
            ))
            .child(t!("Сейчас: {server}", server = if current.is_empty() { t!("не задан") } else { current }))
            .child(ui::field(
                t!("Новый адрес сервера"),
                look::input(Input::new(&self.field), cx).large().id("server-address"),
                Some(t!("Например, https://ombor.mintora.uz")),
                cx,
            ))
            .when(!self.lost.is_empty(), |form| {
                form.child(
                    Checkbox::new("server-force")
                        .label(t!("Удалить и всё равно сменить сервер: {what}", what = lost(&self.pending).join(", ")))
                        .checked(self.force)
                        .on_click(cx.listener(|this, checked: &bool, _, cx| {
                            this.force = *checked;
                            cx.notify();
                        })),
                )
            })
            .when(self.pending.shift, |form| {
                form.child(ui::muted(t!("Лучше сначала закрыть смену: тогда она уйдёт на прежний сервер."), cx))
            })
            .when(self.pending.draft > 0, |form| {
                form.child(ui::muted(t!("Черновик прихода тоже удалится (строк: {count}).", count = self.pending.draft), cx))
            })
            .child(ui::problem(&self.problem, cx))
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("server-submit")
                            .primary()
                            .label(t!("Сменить и выйти"))
                            .loading(busy)
                            .disabled(busy)
                            .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx))),
                    )
                    .child(
                        Button::new("server-cancel")
                            .label(t!("Отмена"))
                            .disabled(busy)
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    ),
            )
    }
}
