//! Настройки (drawSettings в app.js): чековый принтер и проверка печати, сведения о кассе,
//! выход и смена сервера, «Экран»: тема и переключатель «Стекло и анимации».

use crate::bridge::{self, Status};
use crate::look::{self, Glass, Look, ThemeChoice};
use crate::{server, shell, toast, ui};
use gpui_kit::component::{
    Disableable as _, IndexPath, StyledExt as _,
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
    h_flex,
    input::{Input, InputEvent, InputState},
    select::{Select, SelectEvent, SelectItem, SelectState},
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

/// Номер, под которым русская кодировка CP866 стоит в принтере (ESC t n), как CODEPAGES в app.js.
/// Чек всегда кодируется в CP866, меняется только номер. По руководствам производителей:
///   17 — Epson TM, Xprinter, HPRT, Sunmi (Star и Sewoo в режиме ESC/POS);
///    7 — Rongta (у них 17 — греческая WCP1253) и АТОЛ RP-326;
///   59 — китайские POS-58 и POS-80 (Netum и похожие): CP866 и под 17, и под 59.
const CODEPAGES: [(Option<u8>, &str); 4] = [
    (Some(17), "17 — Epson, Xprinter, HPRT, Sunmi"),
    (Some(7), "7 — Rongta, АТОЛ RP-326"),
    (Some(59), "59 — китайские POS-58 и POS-80"),
    (None, "Другой номер…"),
];
const CODEPAGE_PROBLEM: &str = "Номер кодовой страницы: целое число от 0 до 255";

/// Готовый номер из списка; None — «Другой номер…»: незнакомый номер открывается в поле рядом.
pub fn codepage_preset(codepage: u8) -> Option<u8> {
    CODEPAGES.iter().any(|(n, _)| *n == Some(codepage)).then_some(codepage)
}

/// Свой номер кодовой страницы: целое от 0 до 255.
pub fn parse_codepage(text: &str) -> Result<u8, &'static str> {
    text.trim().parse::<u8>().map_err(|_| CODEPAGE_PROBLEM)
}

/// Вариант в выпадающем списке: значение и подпись.
#[derive(Clone)]
pub struct Item<T> {
    value: T,
    title: SharedString,
}

impl<T: Clone + PartialEq + 'static> SelectItem for Item<T> {
    type Value = T;

    fn title(&self) -> SharedString {
        self.title.clone()
    }

    fn value(&self) -> &T {
        &self.value
    }
}

fn items<T: Copy>(options: &[(T, &'static str)]) -> Vec<Item<T>> {
    options.iter().map(|(value, title)| Item { value: *value, title: SharedString::from(*title) }).collect()
}

type Choice<T> = Entity<SelectState<Vec<Item<T>>>>;

/// Выпадающий список (select в app.js): поле темы высотой 40.
fn select<T: Clone + PartialEq + 'static>(
    state: &Choice<T>,
    id: &'static str,
    label: &'static str,
    p: &look::Palette,
) -> Select<Vec<Item<T>>> {
    Select::new(state).id(id).accessibility_label(label).h(px(40.)).bg(p.field).border_color(p.field_border)
}

pub struct SettingsView {
    /// Принтер ещё не прочитан из кассы.
    loaded: bool,
    settings: Settings,
    windows: Vec<String>,
    serial: Vec<String>,
    address: Entity<InputState>,
    kind: Choice<&'static str>,
    /// Принтер Windows или COM-порт (что именно — по виду подключения).
    target: Choice<String>,
    baud: Choice<u32>,
    width: Choice<usize>,
    codepage: Choice<Option<u8>>,
    /// Свой номер кодовой страницы («Другой номер…»).
    number: Entity<InputState>,
    number_bad: bool,
    saving: bool,
    testing: bool,
    leaving: bool,
    _subs: Vec<Subscription>,
}

impl SettingsView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let kind = cx.new(|cx| SelectState::new(items(&KINDS), Some(IndexPath::new(0)), window, cx));
        let target = cx.new(|cx| SelectState::new(Vec::<Item<String>>::new(), None, window, cx));
        let baud = cx.new(|cx| SelectState::new(items(&BAUDS), Some(IndexPath::new(0)), window, cx));
        let width = cx.new(|cx| SelectState::new(items(&WIDTHS), Some(IndexPath::new(0)), window, cx));
        let codepage = cx.new(|cx| SelectState::new(items(&CODEPAGES), Some(IndexPath::new(0)), window, cx));
        let number = cx.new(|cx| InputState::new(window, cx).validate(|text, _| text.chars().count() <= 3));
        let subs = vec![
            cx.subscribe_in(&kind, window, |this, _, event: &SelectEvent<Vec<Item<&'static str>>>, window, cx| {
                if let SelectEvent::Confirm(Some(kind)) = event {
                    this.set_kind(kind, window, cx);
                }
            }),
            cx.subscribe_in(&target, window, |this, _, event: &SelectEvent<Vec<Item<String>>>, _, cx| {
                if let SelectEvent::Confirm(Some(target)) = event {
                    this.settings.target = target.clone();
                    cx.notify();
                }
            }),
            cx.subscribe_in(&baud, window, |this, _, event: &SelectEvent<Vec<Item<u32>>>, _, cx| {
                if let SelectEvent::Confirm(Some(baud)) = event {
                    this.settings.baud = *baud;
                    cx.notify();
                }
            }),
            cx.subscribe_in(&width, window, |this, _, event: &SelectEvent<Vec<Item<usize>>>, _, cx| {
                if let SelectEvent::Confirm(Some(width)) = event {
                    this.settings.width = *width;
                    cx.notify();
                }
            }),
            cx.subscribe_in(&codepage, window, |this, _, event: &SelectEvent<Vec<Item<Option<u8>>>>, window, cx| {
                this.number_bad = false;
                if let SelectEvent::Confirm(Some(None)) = event {
                    // «Другой номер…»: поле рядом, курсор в нём (как number.focus() в app.js).
                    this.number.update(cx, |field, cx| field.focus(window, cx));
                }
                cx.notify();
            }),
            cx.subscribe_in(&number, window, |this, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) && this.number_bad {
                    this.number_bad = false;
                    cx.notify();
                }
            }),
        ];
        Self {
            loaded: false,
            settings: Settings::default(),
            windows: Vec::new(),
            serial: Vec::new(),
            address: cx.new(|cx| InputState::new(window, cx).placeholder("192.168.1.50")),
            kind,
            target,
            baud,
            width,
            codepage,
            number,
            number_bad: false,
            saving: false,
            testing: false,
            leaving: false,
            _subs: subs,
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
                this.number_bad = false;
                this.show_settings(window, cx);
                this.loaded = true;
                cx.notify();
            },
        );
    }

    /// Прочитанные настройки — в списки и поля.
    fn show_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let s = self.settings.clone();
        let kind = KINDS.iter().find(|(k, _)| *k == s.kind).map_or("none", |(k, _)| *k);
        self.kind.update(cx, |select, cx| select.set_selected_value(&kind, window, cx));
        self.fill_targets(window, cx);
        let address = if s.kind == "network" { s.target.clone() } else { String::new() };
        self.address.update(cx, |f, cx| f.set_value(address, window, cx));
        self.baud.update(cx, |select, cx| select.set_selected_value(&s.baud, window, cx));
        self.width.update(cx, |select, cx| select.set_selected_value(&s.width, window, cx));
        let preset = codepage_preset(s.codepage);
        self.codepage.update(cx, |select, cx| select.set_selected_value(&preset, window, cx));
        self.number.update(cx, |f, cx| f.set_value(s.codepage.to_string(), window, cx));
    }

    /// Принтеры Windows или COM-порты для выбранного вида подключения; сохранённый, если его сейчас
    /// не видно, остаётся в списке (names() в app.js).
    fn fill_targets(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let s = &self.settings;
        let mut names: Vec<String> = match s.kind.as_str() {
            "windows" => self.windows.clone(),
            "serial" => self.serial.clone(),
            _ => Vec::new(),
        };
        if !s.target.is_empty() && !names.contains(&s.target) && matches!(s.kind.as_str(), "windows" | "serial") {
            names.push(s.target.clone());
        }
        let target = s.target.clone();
        let list: Vec<Item<String>> = names.into_iter().map(|name| Item { title: name.clone().into(), value: name }).collect();
        self.target.update(cx, |select, cx| {
            select.set_items(list, window, cx);
            if target.is_empty() {
                select.set_selected_index(None, window, cx);
            } else {
                select.set_selected_value(&target, window, cx);
            }
        });
    }

    /// Сколько вариантов в списке принтеров или портов.
    fn targets(&self) -> usize {
        let s = &self.settings;
        let list = match s.kind.as_str() {
            "windows" => &self.windows,
            "serial" => &self.serial,
            _ => return 0,
        };
        list.len() + usize::from(!s.target.is_empty() && !list.contains(&s.target))
    }

    /// Что сейчас в форме (read() в app.js). None: свой номер кодовой страницы не от 0 до 255 —
    /// поле подсвечено, курсор в нём, причина тостом.
    fn read(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<Settings> {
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
        let preset = self.codepage.read(cx).selected_value().copied().flatten();
        settings.codepage = match preset {
            Some(number) => number,
            None => match parse_codepage(&self.number.read(cx).value()) {
                Ok(number) => number,
                Err(problem) => {
                    self.number_bad = true;
                    self.number.update(cx, |f, cx| f.focus(window, cx));
                    cx.notify();
                    toast::fail(problem, cx);
                    return None;
                }
            },
        };
        self.number_bad = false;
        Some(settings)
    }

    fn set_kind(&mut self, kind: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings.kind != kind {
            self.settings.kind = kind.into();
            // Как в app.js: новый вид подключения начинается с пустого адреса.
            self.settings.target.clear();
            self.address.update(cx, |f, cx| f.set_value("", window, cx));
            self.fill_targets(window, cx);
        }
        cx.notify();
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving {
            return;
        }
        let Some(settings) = self.read(window, cx) else { return };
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
        let Some(settings) = self.read(window, cx) else { return };
        self.testing = true;
        cx.notify();
        bridge::run(
            window,
            cx,
            move |kassa| kassa.test_print(&settings),
            |this, result, _, cx| {
                this.testing = false;
                match result {
                    Ok(()) => toast::show("Отправлено на принтер. Если буквы на листке ровные, номер подходит", cx),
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
        let p = *look::colors(cx);
        let s = &self.settings;
        let other = self.codepage.read(cx).selected_value().is_some_and(Option::is_none);
        let targets = self.targets();
        let target_select = |label: &'static str, cx: &App| -> AnyElement {
            if targets == 0 {
                ui::muted("Не найдено", cx).into_any_element()
            } else {
                select(&self.target, "printer-target", label, &p).placeholder("Выберите").into_any_element()
            }
        };
        let target: Option<AnyElement> = match s.kind.as_str() {
            "network" => Some(
                ui::field(
                    "Адрес принтера",
                    look::input(Input::new(&self.address), cx).h(px(40.)).id("printer-address"),
                    None,
                    cx,
                )
                .into_any_element(),
            ),
            "windows" => Some(ui::field("Принтер", target_select("Принтер", cx), None, cx).into_any_element()),
            "serial" => Some(
                v_flex()
                    .gap_4()
                    .child(ui::field("Порт", target_select("Порт", cx), None, cx))
                    .child(ui::field("Скорость", select(&self.baud, "printer-baud", "Скорость", &p), None, cx))
                    .into_any_element(),
            ),
            _ => None,
        };
        let number = look::input(Input::new(&self.number), cx)
            .id("printer-codepage-number")
            .aria_label("Номер кодовой страницы")
            .h(px(40.))
            .when(self.number_bad, |field| field.border_color(p.error).bg(p.tint_error));
        // Кодовая страница: готовые номера с названиями принтеров и «Другой номер…» с полем рядом.
        let codepage = v_flex()
            .gap_1()
            .child(div().font_medium().child("Кодовая страница"))
            .child(
                h_flex()
                    .gap_2()
                    .child(div().flex_1().min_w_0().child(select(&self.codepage, "printer-codepage", "Кодовая страница", &p)))
                    .when(other, |row| row.child(div().w(px(112.)).flex_none().child(number))),
            )
            .child(div().text_xs().text_color(p.muted).child(
                "Номер русской кодировки CP866 в принтере: если вместо букв печатаются знаки, выберите другой вариант и нажмите «Проверить печать».",
            ))
            .child(div().text_xs().text_color(p.muted).child("Ў печатается, а Қ, Ғ, Ҳ в CP866 нет: на чеке они будут К, Г, Х."));
        let (auto, drawer) = (this.clone(), this);
        look::glass(v_flex().w(px(468.)).gap_4().p_6(), Glass::Thick, px(20.), cx)
            .child(ui::title("Чековый принтер"))
            .child(ui::field("Подключение", select(&self.kind, "printer-kind", "Подключение", &p), None, cx))
            .children(target)
            .child(ui::field("Ширина ленты", select(&self.width, "printer-width", "Ширина ленты", &p), None, cx))
            .child(codepage)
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
                            .h(px(40.))
                            .px_4()
                            .primary()
                            .label("Сохранить")
                            .loading(self.saving)
                            .disabled(self.saving)
                            .on_click(cx.listener(|this, _, window, cx| this.save(window, cx))),
                    )
                    .child(
                        Button::new("printer-test")
                            .h(px(40.))
                            .px_4()
                            .label("Проверить печать")
                            .loading(self.testing)
                            .disabled(self.testing)
                            .on_click(cx.listener(|this, _, window, cx| this.test(window, cx))),
                    ),
            )
    }
}

/// «Тема»: светлая, тёмная или как в системе (themeField в app.js). Выбор хранится в screen.json.
fn theme_field(cx: &App) -> Div {
    let current = Look::get(cx).theme;
    ui::field(
        "Тема",
        ui::choice(
            "theme",
            &ThemeChoice::ALL,
            current,
            |choice, window, cx| {
                let look = Look { theme: choice, ..Look::get(cx) };
                look.apply(Some(window), cx);
                if let Err(problem) = look.save(&bridge::data_dir()) {
                    toast::fail(format!("Не удалось запомнить тему: {problem}"), cx);
                }
            },
            cx,
        ),
        Some("«Как в системе» — тема меняется вместе с Windows."),
        cx,
    )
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
        let kassa = look::glass(v_flex().w(px(468.)).gap_4().p_6(), Glass::Thick, px(20.), cx)
            .child(ui::title(if shop { "Касса" } else { "Программа склада" }))
            .child(ui::facts_column(facts, 105., cx))
            .when(shop, |el| el.child(ui::muted("Фискальная касса не подключена, поэтому чеки печатаются с пометкой «нефискальный».", cx)))
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("logout").h(px(40.)).px_4()
                            .label("Выйти")
                            .loading(self.leaving)
                            .disabled(self.leaving)
                            .on_click(cx.listener(|this, _, window, cx| this.log_out(window, cx))),
                    )
                    .child(Button::new("change-server").h(px(40.)).px_4().label("Сменить сервер").on_click(|_, window, cx| server::ask(String::new(), window, cx))),
            )
            // Хранится на этом компьютере. Выключенное стекло — простой вид, всё появляется сразу.
            .child(div().pt_2().child(ui::title("Экран")))
            .child(theme_field(cx))
            .child(Switch::new("look").label("Стекло и анимации").checked(on).on_click(|checked: &bool, window, cx| {
                let on = *checked;
                let look = Look { glass: on, motion: on, ..Look::get(cx) };
                look.apply(Some(window), cx);
                if let Err(problem) = look.save(&bridge::data_dir()) {
                    toast::fail(format!("Не удалось запомнить вид: {problem}"), cx);
                }
            }))
            .child(ui::muted(
                "Полупрозрачные панели и плавные движения. Если компьютер тормозит, выключите: панели станут непрозрачными, всё будет появляться сразу.",
                cx,
            ));
        div()
            .id("settings")
            .size_full()
            .overflow_y_scroll()
            .child(h_flex().p(px(12.)).gap(px(24.)).items_start().flex_wrap().children(printer).child(kassa))
    }
}

#[cfg(test)]
mod tests {
    // Не `use super::*`: вместе с gpui_kit::* пришёл бы его макрос `test` вместо обычного #[test].
    use super::{CODEPAGE_PROBLEM, codepage_preset, parse_codepage};

    #[test]
    fn known_codepages_open_as_presets_and_others_as_a_number() {
        assert_eq!(codepage_preset(17), Some(17));
        assert_eq!(codepage_preset(7), Some(7));
        assert_eq!(codepage_preset(59), Some(59));
        // Незнакомый номер открывается как «Другой номер…» с этим номером в поле.
        assert_eq!(codepage_preset(46), None);
        assert_eq!(codepage_preset(0), None);
    }

    #[test]
    fn own_codepage_is_a_whole_number_up_to_255() {
        assert_eq!(parse_codepage("46"), Ok(46));
        assert_eq!(parse_codepage(" 255 "), Ok(255));
        assert_eq!(parse_codepage("0"), Ok(0));
        for bad in ["", "  ", "256", "-1", "1,5", "1.5", "abc", "17a"] {
            assert_eq!(parse_codepage(bad), Err(CODEPAGE_PROBLEM), "{bad:?}");
        }
    }
}
