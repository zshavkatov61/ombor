//! Настройки (drawSettings в app.js): три панели — «Экран» (язык, оформление, тема, стекло), «Чековый принтер»
//! (у кассы магазина) и «Касса» (кто и где работает, сведения для поддержки, смена сервера, выход).
//! В широком окне три колонки, уже 1180 — две: «Экран» и «Касса» одна под другой, принтер рядом.
//! У склада две колонки без принтера. Принтер сохраняется сам после каждого изменения, адрес и свой
//! номер кодовой страницы — когда из поля ушли или нажали Enter; кнопки «Сохранить» нет.

use crate::bridge::{self, Queue, Status};
use crate::language::{LanguagePick, Place};
use crate::look::{self, Glass, Look, Skin, ThemeChoice};
use crate::{server, shell, toast, ui};
use gpui_kit::component::{
    Disableable as _, IndexPath, Selectable as _, StyledExt as _,
    button::{Button, ButtonCustomVariant, ButtonVariants as _},
    h_flex,
    input::{Input, InputEvent, InputState},
    select::{Select, SelectEvent, SelectItem, SelectState},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use kassa::i18n::{self, Locale};
use kassa::printer::Settings;
use kassa::{msg, t};
use std::time::Duration;

// Подписи вариантов — ключи перевода: в списках они на языке кассы (i18n::t).
const KINDS: [(&str, &str); 4] = [
    ("none", msg!("Без принтера")),
    ("windows", msg!("Принтер Windows (USB)")),
    ("network", msg!("По сети")),
    ("serial", msg!("COM-порт")),
];
const WIDTHS: [(usize, &str); 2] = [(48, msg!("80 мм")), (32, msg!("58 мм"))];
const BAUDS: [(u32, &str); 4] = [(9600, "9600"), (19200, "19200"), (38400, "38400"), (115200, "115200")];

/// Номер, под которым русская кодировка CP866 стоит в принтере (ESC t n), как CODEPAGES в app.js.
/// Чек всегда кодируется в CP866, меняется только номер. По руководствам производителей:
///   17 — Epson TM, Xprinter, HPRT, Sunmi (Star и Sewoo в режиме ESC/POS);
///    7 — Rongta (у них 17 — греческая WCP1253) и АТОЛ RP-326;
///   59 — китайские POS-58 и POS-80 (Netum и похожие): CP866 и под 17, и под 59.
const CODEPAGES: [(Option<u8>, &str); 4] = [
    (Some(17), "17 — Epson, Xprinter, HPRT, Sunmi"),
    (Some(7), msg!("7 — Rongta, АТОЛ RP-326")),
    (Some(59), msg!("59 — китайские POS-58 и POS-80")),
    (None, msg!("Другой номер…")),
];
/// Ключ перевода: на экран — i18n::t(CODEPAGE_PROBLEM).
const CODEPAGE_PROBLEM: &str = msg!("Номер кодовой страницы: целое число от 0 до 255");

/// Окно уже этого — две колонки вместо трёх (как @media в style.css).
const NARROW: f32 = 1180.;
/// Сколько видно «Сохранено» после сохранения.
const SAVED_FOR: Duration = Duration::from_millis(2500);

/// Готовый номер из списка; None — «Другой номер…»: незнакомый номер открывается в поле под списком.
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

impl<T> Item<T> {
    pub fn new(value: T, title: impl Into<SharedString>) -> Self {
        Self { value, title: title.into() }
    }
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

/// Варианты на языке кассы (у 17 и скоростей подпись без слов — каталог её не знает, она та же).
fn items<T: Copy>(options: &[(T, &'static str)]) -> Vec<Item<T>> {
    options.iter().map(|(value, title)| Item::new(*value, i18n::t(title))).collect()
}

type Choice<T> = Entity<SelectState<Vec<Item<T>>>>;

/// Выпадающий список (select в app.js): поле темы высотой 40.
fn select<T: Clone + PartialEq + 'static>(
    state: &Choice<T>,
    id: &'static str,
    label: String,
    p: &look::Palette,
) -> Select<Vec<Item<T>>> {
    Select::new(state).id(id).accessibility_label(label).h(px(40.)).bg(p.field).border_color(p.field_border)
}

/// Настройки как строка: так проще сравнить, сохранены ли они уже (в core у Settings нет PartialEq).
fn same(a: &Settings, b: &Settings) -> bool {
    serde_json::to_value(a).ok() == serde_json::to_value(b).ok()
}

pub struct SettingsView {
    /// Принтер ещё не прочитан из кассы.
    loaded: bool,
    /// Что сейчас в форме (вид подключения, принтер или порт, скорость, ширина, галочки); адрес и
    /// кодовая страница — в своих полях, read() собирает всё вместе.
    settings: Settings,
    /// Что уже сохранено в кассе: то же самое второй раз не сохраняется (Enter и уход из поля).
    /// None — неизвестно (сохранение не удалось), следующее изменение сохранится.
    saved: Option<Settings>,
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
    /// Свой номер не от 0 до 255: ключ ошибки под полями, поле красное, ничего не сохраняется.
    number_problem: Option<&'static str>,
    /// Сохранения принтера строго по очереди.
    queue: Queue,
    /// «Сохранено» в заголовке принтера; номер сохранения гасит надпись только у последнего.
    saved_shown: bool,
    saves: u64,
    testing: bool,
    leaving: bool,
    /// «Язык» в панели «Экран».
    language: Entity<LanguagePick>,
    /// На каком языке подписи вариантов в списках: язык сменили — подписи заново.
    labels: Locale,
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
        let address = cx.new(|cx| InputState::new(window, cx).placeholder("192.168.1.50"));
        let subs = vec![
            cx.subscribe_in(&kind, window, |this, _, event: &SelectEvent<Vec<Item<&'static str>>>, window, cx| {
                if let SelectEvent::Confirm(Some(kind)) = event {
                    this.set_kind(kind, window, cx);
                }
            }),
            cx.subscribe_in(&target, window, |this, _, event: &SelectEvent<Vec<Item<String>>>, window, cx| {
                if let SelectEvent::Confirm(Some(target)) = event {
                    this.settings.target = target.clone();
                    this.commit(window, cx);
                }
            }),
            cx.subscribe_in(&baud, window, |this, _, event: &SelectEvent<Vec<Item<u32>>>, window, cx| {
                if let SelectEvent::Confirm(Some(baud)) = event {
                    this.settings.baud = *baud;
                    this.commit(window, cx);
                }
            }),
            cx.subscribe_in(&width, window, |this, _, event: &SelectEvent<Vec<Item<usize>>>, window, cx| {
                if let SelectEvent::Confirm(Some(width)) = event {
                    this.settings.width = *width;
                    this.commit(window, cx);
                }
            }),
            cx.subscribe_in(&codepage, window, |this, _, event: &SelectEvent<Vec<Item<Option<u8>>>>, window, cx| {
                match event {
                    // «Другой номер…»: поле под списком, курсор в нём; сохранится, когда номер введут.
                    SelectEvent::Confirm(Some(None)) => {
                        this.number_problem = None;
                        this.number.update(cx, |field, cx| field.focus(window, cx));
                        cx.notify();
                    }
                    SelectEvent::Confirm(Some(Some(_))) => this.commit(window, cx),
                    _ => {}
                }
            }),
            cx.subscribe_in(&number, window, |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change if this.number_problem.is_some() => {
                    this.number_problem = None;
                    cx.notify();
                }
                InputEvent::Blur | InputEvent::PressEnter { .. } => this.commit(window, cx),
                _ => {}
            }),
            cx.subscribe_in(&address, window, |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::Blur | InputEvent::PressEnter { .. }) {
                    this.commit(window, cx);
                }
            }),
        ];
        Self {
            loaded: false,
            settings: Settings::default(),
            saved: None,
            windows: Vec::new(),
            serial: Vec::new(),
            address,
            kind,
            target,
            baud,
            width,
            codepage,
            number,
            number_problem: None,
            queue: Queue::new("printer", cx),
            saved_shown: false,
            saves: 0,
            testing: false,
            leaving: false,
            language: cx.new(|cx| LanguagePick::new(Place::Field, window, cx)),
            labels: i18n::locale(),
            _subs: subs,
        }
    }

    /// Подписи вариантов в списках на новом языке; выбранное остаётся выбранным.
    fn relabel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.labels = i18n::locale();
        fn again<T: Copy + PartialEq + 'static>(
            state: &Choice<T>,
            options: &[(T, &'static str)],
            window: &mut Window,
            cx: &mut App,
        ) {
            state.update(cx, |select, cx| {
                let chosen = select.selected_value().copied();
                select.set_items(items(options), window, cx);
                if let Some(chosen) = chosen {
                    select.set_selected_value(&chosen, window, cx);
                }
            });
        }
        again(&self.kind, &KINDS, window, cx);
        again(&self.width, &WIDTHS, window, cx);
        again(&self.codepage, &CODEPAGES, window, cx);
    }

    /// Вкладка открыта: настройки принтера читаются заново (в той же очереди, что сохранения: адрес,
    /// сохранённый уходом с вкладки, уже записан).
    pub fn shown(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if Status::get(cx).warehouse() {
            return;
        }
        self.queue.clone().run(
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
                this.saved = Some(this.settings.clone());
                this.number_problem = None;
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
    /// не видно, остаётся в списке (names() в app.js). Список в app.js (select) всегда что-то
    /// выбирает, поэтому без выбранного берётся первый.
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
        if s.target.is_empty()
            && let Some(first) = names.first()
        {
            self.settings.target = first.clone();
        }
        let target = self.settings.target.clone();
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

    /// Что сейчас в форме (read() в app.js). Ошибка: свой номер кодовой страницы не от 0 до 255.
    fn read(&self, cx: &App) -> Result<Settings, &'static str> {
        let mut settings = self.settings.clone();
        match settings.kind.as_str() {
            "network" => settings.target = self.address.read(cx).value().trim().to_string(),
            "windows" | "serial" => {}
            _ => settings.target.clear(),
        }
        if settings.kind != "serial" {
            settings.baud = 9600;
        }
        settings.codepage = match self.codepage.read(cx).selected_value().copied().flatten() {
            Some(number) => number,
            None => parse_codepage(&self.number.read(cx).value())?,
        };
        Ok(settings)
    }

    fn set_kind(&mut self, kind: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings.kind != kind {
            self.settings.kind = kind.into();
            // Как в app.js: новый вид подключения начинается с пустого адреса.
            self.settings.target.clear();
            self.address.update(cx, |f, cx| f.set_value("", window, cx));
            self.fill_targets(window, cx);
        }
        self.commit(window, cx);
    }

    /// Сохраняет то, что в форме, если оно изменилось. Свой номер не от 0 до 255 не сохраняется:
    /// поле красное, причина под полями.
    fn commit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let settings = match self.read(cx) {
            Ok(settings) => settings,
            Err(problem) => {
                self.number_problem = Some(problem);
                self.saved_shown = false;
                return cx.notify();
            }
        };
        self.number_problem = None;
        cx.notify();
        if self.saved.as_ref().is_some_and(|saved| same(saved, &settings)) {
            return;
        }
        self.saved = Some(settings.clone());
        self.queue.run(
            window,
            cx,
            move |kassa| kassa.save_printer(&settings),
            move |this, result, window, cx| {
                match result {
                    Ok(()) => this.show_saved(window, cx),
                    Err(problem) => {
                        // Не сохранилось: следующее изменение сохранит всё заново.
                        this.saved = None;
                        toast::fail(problem, cx);
                    }
                }
                cx.notify();
            },
        );
    }

    /// «Сохранено» справа от заголовка принтера на 2,5 с.
    fn show_saved(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.saves += 1;
        self.saved_shown = true;
        let save = self.saves;
        cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(SAVED_FOR).await;
            this.update(cx, |this, cx| {
                if this.saves == save {
                    this.saved_shown = false;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn test(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.testing {
            return;
        }
        let settings = match self.read(cx) {
            Ok(settings) => settings,
            Err(problem) => {
                self.number_problem = Some(problem);
                self.number.update(cx, |f, cx| f.focus(window, cx));
                return cx.notify();
            }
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
                    Ok(()) => toast::show(t!("Отправлено на принтер. Если буквы на листке ровные, номер подходит"), cx),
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

    /// «Чековый принтер» (form.printer в app.js).
    fn printer_card(&self, layout: &Layout, cx: &mut Context<Self>) -> Div {
        let this = cx.entity().downgrade();
        let p = *look::colors(cx);
        let s = &self.settings;
        let other = self.codepage.read(cx).selected_value().is_some_and(Option::is_none);
        let targets = self.targets();
        let target_select = |label: String, cx: &App| -> AnyElement {
            if targets == 0 {
                ui::muted(t!("Не найдено"), cx).into_any_element()
            } else {
                select(&self.target, "printer-target", label, &p).placeholder(t!("Выберите")).into_any_element()
            }
        };
        let target: Option<AnyElement> = match s.kind.as_str() {
            "network" => Some(
                ui::field(
                    t!("Адрес принтера"),
                    look::input(Input::new(&self.address), cx).h(px(40.)).id("printer-address"),
                    None,
                    cx,
                )
                .into_any_element(),
            ),
            "windows" => Some(ui::field(t!("Принтер"), target_select(t!("Принтер"), cx), None, cx).into_any_element()),
            // Порт и скорость в одну строку: порт шире, скорость по подписи.
            "serial" => Some(
                h_flex()
                    .gap_3()
                    .items_start()
                    .child(ui::field(t!("Порт"), target_select(t!("Порт"), cx), None, cx).flex_1().min_w_0())
                    .child(
                        ui::field(t!("Скорость"), select(&self.baud, "printer-baud", t!("Скорость"), &p), None, cx)
                            .flex_none()
                            .min_w(px(120.)),
                    )
                    .into_any_element(),
            ),
            _ => None,
        };
        let bad = self.number_problem.is_some();
        let number = look::input(Input::new(&self.number), cx)
            .id("printer-codepage-number")
            .aria_label(t!("Номер кодовой страницы"))
            .h(px(40.))
            .when(bad, |field| field.border_color(p.error).bg(p.tint_error));
        // Ширина ленты и кодовая страница в одну строку: ширина по подписи, кодовая страница — остальное;
        // «Другой номер…» — поле под списком. Под строкой одна подсказка (или ошибка своего номера).
        let paper = v_flex()
            .gap_1()
            .child(
                h_flex()
                    .gap_3()
                    .items_start()
                    .child(
                        ui::field(t!("Ширина ленты"), select(&self.width, "printer-width", t!("Ширина ленты"), &p), None, cx)
                            .flex_none()
                            .min_w(px(104.)),
                    )
                    .child(
                        ui::field(
                            t!("Кодовая страница"),
                            select(&self.codepage, "printer-codepage", t!("Кодовая страница"), &p).menu_width(px(320.)),
                            None,
                            cx,
                        )
                        .flex_1()
                        .min_w_0()
                        .when(other, |el| el.child(number)),
                    ),
            )
            .child(match self.number_problem {
                Some(problem) => div().text_xs().text_color(p.error).child(i18n::t(problem)),
                None => div()
                    .text_xs()
                    .text_color(p.muted)
                    .child(t!("Если вместо букв печатаются знаки, выберите другой номер и нажмите «Проверить печать».")),
            })
            .child(div().text_xs().text_color(p.muted).child(t!("Қ, Ғ, Ҳ печатаются как К, Г, Х.")));
        let switch = |id: &'static str, label: String, on: bool, set: fn(&mut Settings, bool)| {
            let this = this.clone();
            ui::switch_row(
                id,
                label,
                None,
                on,
                move |on, window, cx| {
                    this.update(cx, |view, cx| {
                        set(&mut view.settings, on);
                        view.commit(window, cx);
                    })
                    .ok();
                },
                cx,
            )
        };
        look::glass(v_flex().gap_4().p_6(), Glass::Thick, look::colors(cx).radius_panel, cx)
            .child(
                h_flex()
                    .gap_3()
                    .items_center()
                    .justify_between()
                    .child(ui::title(t!("Чековый принтер"), cx))
                    .when(self.saved_shown, |el| {
                        el.child(div().flex_none().text_sm().text_color(p.success).child(t!("Сохранено")))
                    }),
            )
            .child(
                // Слева подключение, принтер и бумага, справа переключатели и «Проверить печать»;
                // в узком окне всё одной колонкой.
                div()
                    .flex()
                    .when(layout.narrow, |el| el.flex_col().gap_4())
                    .when(!layout.narrow, |el| el.flex_row().gap(px(CARD_GAP)).items_start())
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_4()
                            .child(ui::field(
                                t!("Подключение"),
                                select(&self.kind, "printer-kind", t!("Подключение"), &p),
                                None,
                                cx,
                            ))
                            .children(target)
                            .child(paper),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_4()
                            .child(
                                v_flex()
                                    .gap_1()
                                    .child(switch(
                                        "printer-auto",
                                        t!("Печатать чек сразу после продажи"),
                                        s.auto,
                                        |s, on| s.auto = on,
                                    ))
                                    .child(switch(
                                        "printer-drawer",
                                        t!("Открывать денежный ящик при оплате наличными"),
                                        s.drawer,
                                        |s, on| s.drawer = on,
                                    )),
                            )
                            .child(
                                h_flex().child(
                                    Button::new("printer-test")
                                        .h(px(40.))
                                        .px_4()
                                        .label(t!("Проверить печать"))
                                        .loading(self.testing)
                                        .disabled(self.testing)
                                        .on_click(cx.listener(|this, _, window, cx| this.test(window, cx))),
                                ),
                            ),
                    ),
            )
    }

    /// «Касса» (у склада «Программа склада»): крупно — кто и где работает, мелко под чертой —
    /// сведения для поддержки, справка о фискальной кассе, «Сменить сервер» и «Выйти».
    fn kassa_card(&self, status: &Status, shop: bool, cx: &mut Context<Self>) -> Div {
        let p = *look::colors(cx);
        let who = |label: String, value: String, chip: Option<Div>| {
            v_flex().child(div().text_sm().text_color(p.muted).child(label)).child(
                h_flex()
                    .flex_wrap()
                    .items_center()
                    .gap_x_2()
                    .gap_y_1()
                    .child(div().min_w_0().text_size(px(17.)).line_height(relative(1.35)).font_semibold().child(value))
                    .children(chip),
            )
        };
        let manager = status.manager.then(|| ui::tag(t!("Менеджер"), ui::Tint::Accent, cx).font_medium());
        let facts = vec![
            (t!("Сервер"), status.server.clone()),
            (
                t!("Последний обмен"),
                if status.last_sync.is_empty() { t!("ещё не было") } else { crate::num::time(&status.last_sync) },
            ),
            (t!("Связь"), if status.channel == "ws" { "WebSocket".to_string() } else { t!("HTTP, запасной") }),
            // Версия этой программы (её сравнивает обновление) и ядра kassa/core.
            (t!("Версия"), t!("{version} (ядро {core})", version = crate::updater::VERSION, core = status.version)),
        ];
        look::glass(v_flex().gap_4().p_6(), Glass::Thick, look::colors(cx).radius_panel, cx)
            .child(ui::title(if shop { t!("Касса") } else { t!("Программа склада") }, cx))
            .child(
                v_flex()
                    .gap_3()
                    .child(who(if shop { t!("Магазин") } else { t!("Склад") }, status.store.clone(), None))
                    .child(who(if shop { t!("Касса") } else { t!("Компьютер") }, status.device.clone(), None))
                    .child(who(if shop { t!("Кассир") } else { t!("Сотрудник") }, status.cashier.clone(), manager)),
            )
            .child(v_flex().pt_3().gap(px(2.)).border_t_1().border_color(p.hairline).text_sm().children(facts.into_iter().map(
                |(name, value)| {
                    h_flex()
                        .gap_4()
                        .items_start()
                        .line_height(relative(1.4))
                        .child(div().w(px(136.)).flex_none().text_color(p.muted).child(name))
                        .child(div().flex_1().min_w_0().text_color(p.ink_2).child(value))
                },
            )))
            .when(shop, |el| {
                el.child(
                    div()
                        .px_3()
                        .py_2()
                        .rounded(px(12.))
                        .bg(p.tag)
                        .text_sm()
                        .text_color(p.muted)
                        .child(t!("Фискальная касса не подключена, поэтому чеки печатаются с пометкой «нефискальный».")),
                )
            })
            .child(
                h_flex()
                    .flex_wrap()
                    .gap_2()
                    .justify_between()
                    .child(
                        Button::new("change-server")
                            .h(px(40.))
                            .px_4()
                            .label(t!("Сменить сервер"))
                            .on_click(|_, window, cx| server::ask(String::new(), window, cx)),
                    )
                    // «Выйти» — тихая кнопка с красной подписью.
                    .child(
                        Button::new("logout")
                            .h(px(40.))
                            .px_4()
                            .text_color(p.error)
                            .label(t!("Выйти"))
                            .loading(self.leaving)
                            .disabled(self.leaving)
                            .on_click(cx.listener(|this, _, window, cx| this.log_out(window, cx))),
                    ),
            )
    }

    /// «Экран»: язык, оформление, тема, стекло и анимации. Хранится на этом компьютере (screen.json,
    /// язык — в кассе) и меняется сразу. «Тема» действует на любое оформление: у каждого есть обе.
    fn screen_card(&self, layout: &Layout, cx: &mut Context<Self>) -> Div {
        let look = Look::get(cx);
        let remember = |look: Look, window: &mut Window, cx: &mut App| {
            look.apply(Some(window), cx);
            if let Err(problem) = look.save(&bridge::data_dir()) {
                toast::fail(t!("Не удалось запомнить вид: {error}", error = problem), cx);
            }
        };
        // Слева язык, тема, стекло и анимации; справа оформления.
        let (left, right) = layout.screen_columns();
        // Стекло и движение включаются отдельно: без стекла — плотные панели, без анимаций всё
        // появляется сразу. Система просит меньше движения — анимаций нет, переключатель недоступен.
        let switches = v_flex()
            .gap_1()
            .child(ui::switch_row(
                "glass",
                t!("Стекло"),
                Some(t!("Полупрозрачные панели. Если компьютер тормозит, выключите.")),
                look.glass,
                move |on, window, cx| remember(Look { glass: on, ..Look::get(cx) }, window, cx),
                cx,
            ))
            .child(ui::switch_row_in(
                "motion",
                t!("Анимации"),
                Some(if look.calm {
                    t!("Система просит меньше движения: анимаций не будет.")
                } else {
                    t!("Плавные переходы и движение кнопок.")
                }),
                look.motion,
                look.calm,
                move |on, window, cx| remember(Look { motion: on, ..Look::get(cx) }, window, cx),
                cx,
            ));
        look::glass(v_flex().gap_4().p(px(CARD_PAD)), Glass::Thick, look::colors(cx).radius_panel, cx)
            .child(ui::title(t!("Экран"), cx))
            .child(
                h_flex()
                    .gap(px(CARD_GAP))
                    .items_start()
                    .child(
                        v_flex()
                            .w(px(left))
                            .flex_none()
                            .gap_4()
                            .child(self.language.clone())
                            .child(theme_field(cx))
                            .child(switches),
                    )
                    .child(v_flex().w(px(right)).flex_none().child(skin_field(layout.looks_per_row(), cx))),
            )
    }
}

/// «Оформление»: Ombor и двенадцать вариантов (lookField в app.js), по три в ряд (в узкой панели — по два). Образец — фон
/// оформления в родной теме, на нём панель и пятно цвета оплаты; у выбранного рамка цвета отметок.
/// Выбор хранится в screen.json и меняет цвета и шрифт сразу, тема остаётся выбранной.
fn skin_field(per_row: usize, cx: &App) -> Div {
    let p = *look::colors(cx);
    let current = Look::get(cx).skin;
    let option = |ix: usize, skin: Skin| {
        let chosen = skin == current;
        let name = skin.name();
        let [ground, panel, accent] = skin.swatch();
        let swatch = div()
            .flex_none()
            .relative()
            .size(px(36.))
            .rounded(px(9.))
            .bg(ground)
            .shadow(vec![look::shadow(hsla(0., 0., 0., 0.12), 0., 0., 0., 1., true)])
            .child(div().absolute().left(px(9.)).top(px(9.)).size(px(22.)).rounded(px(4.)).bg(panel))
            .child(div().absolute().left(px(20.)).top(px(20.)).size(px(12.)).rounded_full().bg(accent));
        Button::new(("look", ix))
            .custom(ButtonCustomVariant::new(cx).color(p.rule_2).foreground(p.ink).hover(p.paper_3).active(p.rule))
            .accessibility_label(name.clone())
            .flex_1()
            .min_w_0()
            .h(px(48.))
            .pl(px(6.))
            .pr(px(8.))
            .rounded(px(12.))
            .bg(p.surface)
            .border_1()
            .border_color(if chosen { p.accent_2 } else { p.rule_2 })
            .selected(chosen)
            .toggled(chosen)
            .when(chosen, |b| b.shadow(vec![look::shadow(p.accent_2, 0., 0., 0., 1., true)]))
            .child(
                h_flex()
                    .w_full()
                    .min_w_0()
                    .gap_2()
                    .items_center()
                    .text_size(px(16.))
                    .when(chosen, |el| el.font_semibold())
                    .child(swatch)
                    // Длинное название («Ледяная витрина») переносится на вторую строку.
                    .child(div().min_w_0().whitespace_normal().line_height(relative(1.2)).child(name)),
            )
            .on_click(move |_, window, cx| {
                let look = Look { skin, ..Look::get(cx) };
                look.apply(Some(window), cx);
                if let Err(problem) = look.save(&bridge::data_dir()) {
                    toast::fail(t!("Не удалось запомнить вид: {error}", error = problem), cx);
                }
            })
    };
    let rows = Skin::ALL.chunks(per_row).enumerate().map(|(row, skins)| {
        // Неполный последний ряд — пустые места справа: кнопки той же ширины, что выше (сетка).
        let blanks = (0..per_row - skins.len()).map(|_| div().flex_1().min_w_0());
        h_flex().gap_1().children(skins.iter().enumerate().map(|(i, skin)| option(row * per_row + i, *skin))).children(blanks)
    });
    ui::field(
        t!("Оформление"),
        v_flex().gap_1().children(rows),
        Some(t!("Цвета и шрифт меняются сразу. У каждого оформления есть светлая и тёмная тема.")),
        cx,
    )
}

/// «Тема»: светлая, тёмная или как в системе (themeField в app.js). Выбор хранится в screen.json.
fn theme_field(cx: &App) -> Div {
    let current = Look::get(cx).theme;
    ui::field(
        t!("Тема"),
        ui::choice_fit(
            "theme",
            ThemeChoice::ALL.iter().map(|(choice, label)| (*choice, i18n::t(label))).collect(),
            current,
            |choice, window, cx| {
                let look = Look { theme: choice, ..Look::get(cx) };
                look.apply(Some(window), cx);
                if let Err(problem) = look.save(&bridge::data_dir()) {
                    toast::fail(t!("Не удалось запомнить тему: {error}", error = problem), cx);
                }
            },
            cx,
        ),
        Some(t!("«Как в системе» — как настроен компьютер.")),
        cx,
    )
}

/// Раскладка настроек (.settings в style.css): сетка в три равные колонки, слева широкие «Экран» и под
/// ним «Чековый принтер» (каждая в две колонки внутри), справа колонкой «Касса». В окне уже 1180 —
/// «Экран» на всю ширину, под ним принтер (в одну колонку) и «Касса» рядом.
pub struct Layout {
    pub narrow: bool,
    /// Ширина одной колонки сетки (в узком окне — половина).
    pub column: f32,
    /// Ширина панели «Экран» без полей (24 с каждой стороны).
    pub screen_inner: f32,
}

impl Layout {
    /// window — ширина окна (узкое ли оно, как @media), rail — колонка меню слева (Графит, Лента).
    pub fn of(window: f32, rail: f32) -> Self {
        let narrow = window < NARROW;
        let room = window - rail - 2. * GRID;
        if narrow {
            let column = (room - GRID) / 2.;
            Self { narrow, column, screen_inner: room - 2. * CARD_PAD }
        } else {
            let column = (room - 2. * GRID) / 3.;
            Self { narrow, column, screen_inner: 2. * column + GRID - 2. * CARD_PAD }
        }
    }

    /// Оформлений в ряд: по три, а если панель «Экран» узкая (меню колонкой слева) — по два
    /// (@container (max-width: 760px) в style.css).
    pub fn looks_per_row(&self) -> usize {
        if self.screen_inner > 760. { 3 } else { 2 }
    }

    /// Колонки внутри «Экрана»: minmax(310px, 2fr) и 3fr, между ними 24.
    pub fn screen_columns(&self) -> (f32, f32) {
        let room = self.screen_inner - CARD_GAP;
        let left = (room * 2. / 5.).max(310.).min(room);
        (left, room - left)
    }
}

/// Поля и промежутки сетки настроек и панелей: 12 вокруг и между панелями, 24 внутри панели и между
/// её колонками.
const GRID: f32 = 12.;
const CARD_PAD: f32 = 24.;
const CARD_GAP: f32 = 24.;

impl Render for SettingsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.labels != i18n::locale() {
            self.relabel(window, cx);
        }
        let status = Status::get(cx).clone();
        let shop = !status.warehouse();
        // Ширина места под экраном вкладки: окно без колонки меню слева (Графит, Лента).
        let rail = if look::colors(cx).skin.nav() == look::Nav::Rail { 92. } else { 0. };
        let layout = Layout::of(f32::from(window.viewport_size().width), rail);
        let screen = self.screen_card(&layout, cx);
        let kassa = self.kassa_card(&status, shop, cx);
        // Принтер читается из кассы при открытии вкладки; до ответа его места нет. У склада принтера нет.
        let printer = (shop && self.loaded).then(|| self.printer_card(&layout, cx));
        let body = if layout.narrow {
            v_flex().p(px(GRID)).gap(px(GRID)).child(screen).child(
                h_flex()
                    .gap(px(GRID))
                    .items_start()
                    .child(v_flex().w(px(layout.column)).flex_none().children(printer))
                    .child(v_flex().w(px(layout.column)).flex_none().child(kassa)),
            )
        } else {
            h_flex()
                .p(px(GRID))
                .gap(px(GRID))
                .items_start()
                .child(v_flex().w(px(2. * layout.column + GRID)).flex_none().gap(px(GRID)).child(screen).children(printer))
                .child(v_flex().w(px(layout.column)).flex_none().child(kassa))
        };
        // Строки плотнее, как body в style.css (1.4).
        div().id("settings").size_full().overflow_y_scroll().line_height(relative(1.4)).child(body)
    }
}

#[cfg(test)]
mod tests {
    // Не `use super::*`: вместе с gpui_kit::* пришёл бы его макрос `test` вместо обычного #[test].
    use super::{CODEPAGE_PROBLEM, Layout, codepage_preset, parse_codepage, same};
    use kassa::printer::Settings;

    #[test]
    fn settings_grid_like_the_tauri_window() {
        // 1280: три колонки, «Экран» на две, оформления по три в ряд.
        let wide = Layout::of(1280., 0.);
        assert!(!wide.narrow && wide.looks_per_row() == 3);
        assert_eq!(wide.column.round(), 411.);
        // Меню колонкой слева: панель «Экран» уже 760 — оформления по два.
        assert_eq!(Layout::of(1280., 92.).looks_per_row(), 2);
        // Окно уже 1180: «Экран» на всю ширину, принтер и «Касса» по половине.
        let narrow = Layout::of(1100., 0.);
        assert!(narrow.narrow && narrow.looks_per_row() == 3);
        let (left, right) = narrow.screen_columns();
        assert!(left >= 310. && right > left);
        assert_eq!(left + right + 24., narrow.screen_inner);
    }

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

    #[test]
    fn unchanged_printer_settings_are_not_saved_again() {
        let saved = Settings::default();
        assert!(same(&saved, &saved.clone()));
        assert!(!same(&saved, &Settings { drawer: true, ..saved.clone() }));
        assert!(!same(&saved, &Settings { codepage: 46, ..saved.clone() }));
    }
}
