//! Настройки (drawSettings в app.js): чековый принтер и проверка печати, сведения о кассе,
//! выход и смена сервера, переключатель «Стекло и анимации».

use crate::bridge::{self, Status};
use crate::look::{self, Glass, Look};
use crate::{server, shell, toast, ui};
use gpui_kit::component::{
    Disableable as _,
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
    h_flex,
    input::{Input, InputState},
    switch::Switch,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use kassa::printer::Settings;

const KINDS: [(&str, &str); 4] =
    [("none", "Без принтера"), ("windows", "Принтер Windows (USB)"), ("network", "По сети"), ("serial", "COM-порт")];
const WIDTHS: [(usize, &str); 2] = [(48, "80 мм"), (32, "58 мм")];
const BAUDS: [(u32, &str); 4] = [(9600, "9600"), (19200, "19200"), (38400, "38400"), (115200, "115200")];

pub struct SettingsView {
    /// Принтер ещё не прочитан из кассы.
    loaded: bool,
    settings: Settings,
    windows: Vec<String>,
    serial: Vec<String>,
    address: Entity<InputState>,
    codepage: Entity<InputState>,
    saving: bool,
    testing: bool,
    leaving: bool,
}

impl SettingsView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self {
            loaded: false,
            settings: Settings::default(),
            windows: Vec::new(),
            serial: Vec::new(),
            address: cx.new(|cx| InputState::new(window, cx).placeholder("192.168.1.50")),
            codepage: cx.new(|cx| InputState::new(window, cx)),
            saving: false,
            testing: false,
            leaving: false,
        }
    }

    /// Вкладка открыта: настройки принтера читаются заново.
    pub fn shown(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if Status::get(cx).warehouse() {
            return;
        }
        bridge::run(
            window,
            cx,
            |kassa| kassa.printer_settings(),
            |this, answer, window, cx| {
                let answer = match answer {
                    Ok(answer) => answer,
                    Err(problem) => return toast::fail(problem, cx),
                };
                let names = |key: &str| -> Vec<String> {
                    answer["available"][key]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|v| v.as_str().map(str::to_string))
                        .collect()
                };
                this.windows = names("windows");
                this.serial = names("serial");
                this.settings = serde_json::from_value(answer["settings"].clone()).unwrap_or_default();
                let (target, codepage) = (this.settings.target.clone(), this.settings.codepage.to_string());
                this.address.update(cx, |f, cx| f.set_value(target, window, cx));
                this.codepage.update(cx, |f, cx| f.set_value(codepage, window, cx));
                this.loaded = true;
                cx.notify();
            },
        );
    }

    /// Что сейчас в форме (read() в app.js). Ошибка: кодовая страница не число 0…255.
    fn read(&self, cx: &App) -> Result<Settings, String> {
        let mut settings = self.settings.clone();
        // Список в app.js (select) всегда что-то выбирает: без выбора берётся первый.
        let first = |list: &[String]| list.first().cloned().unwrap_or_default();
        match settings.kind.as_str() {
            "network" => settings.target = self.address.read(cx).value().trim().to_string(),
            "windows" if settings.target.is_empty() => settings.target = first(&self.windows),
            "serial" if settings.target.is_empty() => settings.target = first(&self.serial),
            "windows" | "serial" => {}
            _ => settings.target.clear(),
        }
        if settings.kind != "serial" {
            settings.baud = 9600;
        }
        let codepage = self.codepage.read(cx).value().trim().to_string();
        settings.codepage = if codepage.is_empty() {
            0
        } else {
            codepage.parse().map_err(|_| "Кодовая страница: число от 0 до 255".to_string())?
        };
        Ok(settings)
    }

    fn set_kind(&mut self, kind: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings.kind != kind {
            self.settings.kind = kind.into();
            // Как в app.js: новый вид подключения начинается с пустого адреса.
            self.settings.target.clear();
            self.address.update(cx, |f, cx| f.set_value("", window, cx));
        }
        cx.notify();
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving {
            return;
        }
        let settings = match self.read(cx) {
            Ok(settings) => settings,
            Err(problem) => return toast::fail(problem, cx),
        };
        self.saving = true;
        cx.notify();
        bridge::run(
            window,
            cx,
            move |kassa| kassa.save_printer(&settings).map(|_| settings),
            |this, result, _, cx| {
                this.saving = false;
                match result {
                    Ok(settings) => {
                        this.settings = settings;
                        toast::show("Сохранено", cx);
                    }
                    Err(problem) => toast::fail(problem, cx),
                }
                cx.notify();
            },
        );
    }

    fn test(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.testing {
            return;
        }
        let settings = match self.read(cx) {
            Ok(settings) => settings,
            Err(problem) => return toast::fail(problem, cx),
        };
        self.testing = true;
        cx.notify();
        bridge::run(
            window,
            cx,
            move |kassa| kassa.test_print(&settings),
            |this, result, _, cx| {
                this.testing = false;
                match result {
                    Ok(()) => toast::show("Отправлено на принтер", cx),
                    Err(problem) => toast::fail(problem, cx),
                }
                cx.notify();
            },
        );
    }

    /// Выход. Касса не выпустит с открытой сменой или неотправленными чеками (logout в core).
    fn log_out(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.leaving {
            return;
        }
        self.leaving = true;
        cx.notify();
        bridge::run(
            window,
            cx,
            |kassa| kassa.logout(),
            |this, result, window, cx| {
                this.leaving = false;
                if let Err(problem) = result {
                    toast::fail(problem, cx);
                }
                shell::refresh(window, cx);
                cx.notify();
            },
        );
    }

    fn printer_form(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let this = cx.entity().downgrade();
        let s = &self.settings;
        let names = |list: &[String]| -> Vec<String> {
            let mut names: Vec<String> = list.to_vec();
            if !s.target.is_empty() && !names.contains(&s.target) {
                names.push(s.target.clone());
            }
            names
        };
        let pick_target = |list: Vec<String>, id: &'static str, cx: &mut Context<Self>| -> AnyElement {
            if list.is_empty() {
                return ui::muted("Не найдено", cx).into_any_element();
            }
            let this = cx.entity().downgrade();
            h_flex()
                .gap_1()
                .flex_wrap()
                .children(list.into_iter().enumerate().map(|(ix, name)| {
                    let this = this.clone();
                    let chosen = name == s.target;
                    Button::new((id, ix)).label(name.clone()).when(chosen, |b| b.primary()).toggled(chosen).on_click(
                        move |_, _, cx| {
                            this.update(cx, |view, cx| {
                                view.settings.target = name.clone();
                                cx.notify();
                            })
                            .ok();
                        },
                    )
                }))
                .into_any_element()
        };
        let target: Option<AnyElement> = match s.kind.as_str() {
            "network" => {
                Some(ui::field("Адрес принтера", Input::new(&self.address).id("printer-address"), None, cx).into_any_element())
            }
            "windows" => {
                Some(ui::field("Принтер", pick_target(names(&self.windows), "printer-windows", cx), None, cx).into_any_element())
            }
            "serial" => {
                let baud = this.clone();
                Some(
                    v_flex()
                        .gap_3()
                        .child(ui::field("Порт", pick_target(names(&self.serial), "printer-port", cx), None, cx))
                        .child(ui::field(
                            "Скорость",
                            ui::choice("printer-baud", &BAUDS, s.baud, move |value, _, cx| {
                                baud.update(cx, |view, cx| {
                                    view.settings.baud = value;
                                    cx.notify();
                                })
                                .ok();
                            }),
                            None,
                            cx,
                        ))
                        .into_any_element(),
                )
            }
            _ => None,
        };
        let kind = KINDS.iter().find(|(k, _)| *k == s.kind).map_or("none", |(k, _)| *k);
        let (pick_kind, pick_width, auto, drawer) = (this.clone(), this.clone(), this.clone(), this.clone());
        look::glass(v_flex().w(px(560.)).gap_4().p_6(), Glass::Thick, px(24.), cx)
            .child(ui::title("Чековый принтер"))
            .child(ui::field(
                "Подключение",
                ui::choice("printer-kind", &KINDS, kind, move |value, window, cx| {
                    pick_kind.update(cx, |view, cx| view.set_kind(value, window, cx)).ok();
                }),
                None,
                cx,
            ))
            .children(target)
            .child(ui::field(
                "Ширина ленты",
                ui::choice("printer-width", &WIDTHS, s.width, move |value, _, cx| {
                    pick_width
                        .update(cx, |view, cx| {
                            view.settings.width = value;
                            cx.notify();
                        })
                        .ok();
                }),
                None,
                cx,
            ))
            .child(ui::field(
                "Кодовая страница",
                div().w(px(120.)).child(Input::new(&self.codepage).id("printer-codepage")),
                Some("Если вместо букв печатаются знаки, посмотрите номер CP866 в инструкции принтера."),
                cx,
            ))
            .child(Checkbox::new("printer-auto").label("Печатать чек сразу после продажи").checked(s.auto).on_click(
                move |checked: &bool, _, cx| {
                    let checked = *checked;
                    auto.update(cx, |view, cx| {
                        view.settings.auto = checked;
                        cx.notify();
                    })
                    .ok();
                },
            ))
            .child(
                Checkbox::new("printer-drawer").label("Открывать денежный ящик при оплате наличными").checked(s.drawer).on_click(
                    move |checked: &bool, _, cx| {
                        let checked = *checked;
                        drawer
                            .update(cx, |view, cx| {
                                view.settings.drawer = checked;
                                cx.notify();
                            })
                            .ok();
                    },
                ),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("printer-save")
                            .primary()
                            .label("Сохранить")
                            .loading(self.saving)
                            .disabled(self.saving)
                            .on_click(cx.listener(|this, _, window, cx| this.save(window, cx))),
                    )
                    .child(
                        Button::new("printer-test")
                            .label("Проверить печать")
                            .loading(self.testing)
                            .disabled(self.testing)
                            .on_click(cx.listener(|this, _, window, cx| this.test(window, cx))),
                    ),
            )
    }
}

impl Render for SettingsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let status = Status::get(cx).clone();
        let shop = !status.warehouse();
        let look = Look::get(cx);
        let on = look.glass && look.motion;
        let printer = (shop && self.loaded).then(|| self.printer_form(cx).into_any_element());
        let facts = vec![
            (if shop { "Магазин" } else { "Склад" }, status.store.clone()),
            (if shop { "Касса" } else { "Компьютер" }, status.device.clone()),
            (if shop { "Кассир" } else { "Сотрудник" }, status.cashier.clone()),
            ("Менеджер", if status.manager { "да" } else { "нет" }.to_string()),
            ("Сервер", status.server.clone()),
            (
                "Обмен",
                if status.last_sync.is_empty() {
                    "ещё не было".to_string()
                } else {
                    crate::num::time(&status.last_sync)
                },
            ),
            ("Канал", if status.channel == "ws" { "WebSocket" } else { "HTTP, запасной" }.to_string()),
            // Версия этой программы (её сравнивает обновление) и ядра kassa/core.
            ("Версия", format!("{} (ядро {})", crate::updater::VERSION, status.version)),
        ];
        let kassa = look::glass(v_flex().w(px(520.)).gap_4().p_6(), Glass::Thick, px(24.), cx)
            .child(ui::title(if shop { "Касса" } else { "Программа склада" }))
            .child(ui::facts(facts, cx))
            .when(shop, |el| el.child(ui::muted("Фискальная касса не подключена, поэтому чеки печатаются с пометкой «нефискальный».", cx)))
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("logout")
                            .label("Выйти")
                            .loading(self.leaving)
                            .disabled(self.leaving)
                            .on_click(cx.listener(|this, _, window, cx| this.log_out(window, cx))),
                    )
                    .child(Button::new("change-server").label("Сменить сервер").on_click(|_, window, cx| server::ask(String::new(), window, cx))),
            )
            // Хранится на этом компьютере. Выключенное — плоский вид, всё появляется сразу.
            .child(div().pt_2().child(ui::title("Экран")))
            .child(Switch::new("look").label("Стекло и анимации").checked(on).on_click(|checked: &bool, window, cx| {
                let on = *checked;
                let look = Look { glass: on, motion: on, ..Look::get(cx) };
                look.apply(Some(window), cx);
                if let Err(problem) = look.save(&bridge::data_dir()) {
                    toast::fail(format!("Не удалось запомнить вид: {problem}"), cx);
                }
            }))
            .child(ui::muted(
                "Полупрозрачные панели и плавные движения. Если компьютер тормозит, выключите: панели станут белыми без прозрачности, всё будет появляться сразу.",
                cx,
            ));
        div()
            .id("settings")
            .size_full()
            .overflow_y_scroll()
            .child(h_flex().p_4().gap_4().items_start().flex_wrap().children(printer).child(kassa))
    }
}
