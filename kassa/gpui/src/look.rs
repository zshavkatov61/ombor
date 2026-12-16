//! Вид кассы: тема (светлая, тёмная, как в системе), «Liquid Glass» в пределах того, что умеет
//! GPUI 0.3, простой вид и пружины. Цвета — те же, что у окна на Tauri (kassa/ui/tokens.css и
//! glass.css), переведённые из OKLCH в sRGB.
//!
//! В GPUI 0.3 нет backdrop-filter и нет пользовательских шейдеров: сцена состоит из
//! quad (заливка цветом или градиентом из 2 точек, скругления, рамка), shadow (внешние и
//! внутренние тени с гауссовым размытием), path, спрайтов текста и картинок.
//! Поэтому стекло здесь — полупрозрачная заливка поверх плавного градиентного фона,
//! светлый ободок сверху-слева (внутренние тени со смещением), тонкий тёмный край и мягкая
//! внешняя тень, как --rim и --shadow-* в glass.css. Размытия под стеклом нет, но фон за ним —
//! плавные градиенты и пятна, размытие их почти не меняет. Размытие окна целиком (рабочий стол за
//! окном) делает ОС: WindowBackgroundAppearance::Blurred / MicaBackdrop.

use gpui_kit::component::input::Input;
use gpui_kit::component::{Colorize as _, Theme, ThemeMode};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::time::{Duration, Instant};

// ---------------------------------------------------------------- выбор темы и вида

/// «Тема» в настройках: светлая, тёмная или как в системе (по умолчанию), как theme.js у Tauri.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ThemeChoice {
    Light,
    Dark,
    #[default]
    System,
}

impl ThemeChoice {
    /// Подписи — ключи перевода: на экране kassa::i18n::t(подпись).
    pub const ALL: [(ThemeChoice, &'static str); 3] = [
        (ThemeChoice::Light, kassa::msg!("Светлая")),
        (ThemeChoice::Dark, kassa::msg!("Тёмная")),
        (ThemeChoice::System, kassa::msg!("Как в системе")),
    ];

    /// Как в screen.json и в localStorage["ombor.theme"] у Tauri; незнакомое — «как в системе».
    pub fn parse(text: &str) -> Self {
        match text {
            "light" => ThemeChoice::Light,
            "dark" => ThemeChoice::Dark,
            _ => ThemeChoice::System,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            ThemeChoice::Light => "light",
            ThemeChoice::Dark => "dark",
            ThemeChoice::System => "system",
        }
    }

    /// Тёмная ли тема на экране при таком виде системы.
    pub fn is_dark(self, system: WindowAppearance) -> bool {
        match self {
            ThemeChoice::Light => false,
            ThemeChoice::Dark => true,
            ThemeChoice::System => matches!(system, WindowAppearance::Dark | WindowAppearance::VibrantDark),
        }
    }
}

/// Настройки внешнего вида. В «Настройках» «Тема» и один переключатель «Стекло и анимации», как в
/// окне на Tauri; они хранятся в папке программы (screen.json). Переменные окружения KASSA_GLASS=0,
/// KASSA_MOTION=0, KASSA_WINDOW_BLUR=1, KASSA_THEME=light|dark|system сильнее сохранённого.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Look {
    pub glass: bool,
    pub motion: bool,
    pub window_blur: bool,
    pub theme: ThemeChoice,
    /// Тема на экране сейчас (выбор + вид системы), считается в apply.
    pub dark: bool,
}

impl Global for Look {}

const FILE: &str = "screen.json";

fn flag(name: &str) -> Option<bool> {
    std::env::var(name).ok().map(|v| !matches!(v.as_str(), "0" | "false"))
}

impl Look {
    /// Сохранённый вид из папки программы, поверх него переменные окружения.
    pub fn load(dir: &std::path::Path) -> Self {
        let saved = std::fs::read_to_string(dir.join(FILE))
            .ok()
            .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
            .unwrap_or_default();
        let glass = saved["glass"].as_bool().unwrap_or(true);
        let theme = std::env::var("KASSA_THEME").ok().or_else(|| saved["theme"].as_str().map(str::to_string));
        Self {
            glass: flag("KASSA_GLASS").unwrap_or(glass),
            motion: flag("KASSA_MOTION").unwrap_or(glass),
            window_blur: flag("KASSA_WINDOW_BLUR").unwrap_or(false),
            theme: theme.as_deref().map(ThemeChoice::parse).unwrap_or_default(),
            dark: false,
        }
    }

    /// Запоминает «Тему» и переключатель «Стекло и анимации».
    pub fn save(self, dir: &std::path::Path) -> std::io::Result<()> {
        std::fs::create_dir_all(dir)?;
        let saved = serde_json::json!({"glass": self.glass && self.motion, "theme": self.theme.as_str()});
        std::fs::write(dir.join(FILE), saved.to_string())
    }

    pub fn get(cx: &App) -> Look {
        *cx.global::<Look>()
    }

    /// Применяет вид к теме gpui-component, анимациям и окну. Тема «как в системе» берёт вид окна
    /// (или системы, пока окна нет); окно кассы следит за ним и зовёт apply снова.
    pub fn apply(mut self, window: Option<&mut Window>, cx: &mut App) {
        let system = window.as_ref().map(|window| window.appearance()).unwrap_or_else(|| cx.window_appearance());
        self.dark = self.theme.is_dark(system);
        let palette = Palette::new(self.dark, self.glass);
        cx.set_global(self);
        cx.set_global(palette);
        // gpui сам останавливает with_animation / with_spring и анимации gpui-component.
        cx.set_reduce_motion(!self.motion);
        // Тёмная и светлая тема gpui-component (полосы прокрутки, списки, мелочи компонентов),
        // поверх неё свои цвета. Смена режима грузит тему заново, поэтому цвета — вторым шагом.
        let mode = if self.dark { ThemeMode::Dark } else { ThemeMode::Light };
        if Theme::global(cx).mode != mode {
            Theme::change(mode, None, cx);
        }
        let look = self;
        Theme::update(cx, |theme| palette.paint(theme, look));
        if let Some(window) = window {
            window.set_background_appearance(if self.window_blur {
                WindowBackgroundAppearance::Blurred
            } else {
                WindowBackgroundAppearance::Opaque
            });
            window.refresh();
        }
    }

    /// Окно сменило вид (система переключила тему): «как в системе» идёт следом.
    pub fn follow_system(window: &mut Window, cx: &mut App) {
        let look = Look::get(cx);
        if look.theme == ThemeChoice::System && look.theme.is_dark(window.appearance()) != look.dark {
            look.apply(Some(window), cx);
        }
    }
}

// ---------------------------------------------------------------- цвета

fn hex(value: u32) -> Hsla {
    rgb(value).into()
}

fn hexa(value: u32, alpha: f32) -> Hsla {
    hex(value).opacity(alpha)
}

fn white(alpha: f32) -> Hsla {
    hsla(0., 0., 1., alpha)
}

fn black(alpha: f32) -> Hsla {
    hsla(0., 0., 0., alpha)
}

/// Радиальное пятно фона: radial-gradient(rx ry at x y, color, transparent ..%). Всё в долях окна.
#[derive(Clone, Copy, Debug)]
pub struct Glow {
    pub color: Hsla,
    pub x: f32,
    pub y: f32,
    pub rx: f32,
    pub ry: f32,
}

/// Цвета экрана для темы и вида (стекло или простой вид), уже выбранные: экраны берут готовое.
/// Имена — как переменные kassa/ui (--color-*, --tint-*, --glass-*, --plain-*).
#[derive(Clone, Copy, Debug)]
pub struct Palette {
    pub dark: bool,
    pub glass: bool,
    // tokens.css
    pub paper: Hsla,
    pub paper_3: Hsla,
    pub surface: Hsla,
    pub ink: Hsla,
    pub ink_2: Hsla,
    pub muted: Hsla,
    pub rule: Hsla,
    pub rule_2: Hsla,
    pub accent: Hsla,
    pub accent_ink: Hsla,
    pub accent_2: Hsla,
    pub focus: Hsla,
    pub error: Hsla,
    pub success: Hsla,
    pub warn: Hsla,
    pub tint_accent: Hsla,
    pub tint_warn: Hsla,
    pub tint_error: Hsla,
    pub tint_success: Hsla,
    pub toast_bg: Hsla,
    pub toast_ink: Hsla,
    pub toast_error_bg: Hsla,
    pub switch_off: Hsla,
    pub switch_knob: Hsla,
    pub dot_ok: Hsla,
    pub dot_warn: Hsla,
    pub dot_bad: Hsla,
    // glass.css (в простом виде — непрозрачные --plain-*)
    /// Мелкое стекло (REGULAR): полоса вкладок, кассир, связь, тост.
    pub regular: Hsla,
    /// Толстое стекло (THICK): панели экрана.
    pub thick: Hsla,
    /// Окно поверх экрана: почти непрозрачное, размытия под ним нет (--dialog-solid).
    pub dialog: Hsla,
    pub top_hover: Hsla,
    /// Кнопка без заливки под мышью (вкладка, вариант в .choice): --glass-hover.
    pub glass_hover: Hsla,
    pub knob: Hsla,
    pub btn: Hsla,
    pub btn_hover: Hsla,
    pub btn_active: Hsla,
    pub field: Hsla,
    pub field_border: Hsla,
    pub finder: Hsla,
    pub choice_track: Hsla,
    pub choice_on: Hsla,
    pub hairline: Hsla,
    pub tag: Hsla,
    pub th: Hsla,
    pub row_rule: Hsla,
    pub row_hover: Hsla,
    pub row_on: Hsla,
    pub row_flash: Hsla,
    pub hits_on: Hsla,
    pub notes: Hsla,
    pub place_icon: Hsla,
    pub toast: Hsla,
    pub veil: Hsla,
    /// Ободок стекла: светлая линия сверху-слева, светлое кольцо внутри, свечение, тёмный край.
    pub rim_light: Hsla,
    pub rim_ring: Hsla,
    pub rim_glow: Hsla,
    pub rim_far: Hsla,
    pub rim_edge: Hsla,
    pub shadow_regular: Hsla,
    pub shadow_thick: Hsla,
    // простой вид
    pub plain_ring: Hsla,
    pub plain_shadow: Hsla,
    pub tab_on: Hsla,
    pub tab_on_ink: Hsla,
    // фон
    pub base: Hsla,
    pub glows: [Glow; 4],
    pub linear: [Hsla; 3],
}

impl Global for Palette {}

impl Palette {
    pub fn new(dark: bool, glass: bool) -> Self {
        let mut p = if dark { Self::dark() } else { Self::light() };
        p.glass = glass;
        if !glass {
            p.plain(dark);
        }
        p
    }

    pub fn get(cx: &App) -> &Palette {
        cx.global::<Palette>()
    }

    fn light() -> Self {
        let brown = |a: f32| hsla(20. / 360., 0.5, 0.16, a); // rgb(60 35 20 / a)
        let tint_accent = hex(0xffe4df);
        Self {
            dark: false,
            glass: true,
            paper: hex(0xf8f4f1),
            paper_3: hex(0xe8e1dd),
            surface: hex(0xfefcfa),
            ink: hex(0x1d1614),
            ink_2: hex(0x312927),
            muted: hex(0x615955),
            rule: hex(0xd9d3cf),
            rule_2: hex(0xc7bfba),
            accent: hex(0xef8b7b),
            accent_ink: hex(0x1d1614),
            accent_2: hex(0xbb3d31),
            focus: hex(0xbd3a2b),
            error: hex(0xbe2323),
            success: hex(0x21763c),
            warn: hex(0x8a5600),
            tint_accent,
            tint_warn: hex(0xfbebcb),
            tint_error: hex(0xffe6e3),
            tint_success: hex(0xe1f5e4),
            toast_bg: hex(0x1d1614),
            toast_ink: hex(0xf8f4f1),
            toast_error_bg: hex(0xbe2323),
            switch_off: hex(0x99908c),
            switch_knob: hex(0xfefcfa),
            dot_ok: hex(0x1fa04e),
            dot_warn: hex(0xdf911a),
            dot_bad: hex(0xd73431),
            regular: white(0.62),
            thick: white(0.68),
            dialog: white(0.96),
            top_hover: white(0.8),
            glass_hover: white(0.42),
            knob: white(0.94),
            btn: white(0.92),
            btn_hover: white(1.),
            btn_active: white(0.78),
            field: white(0.94),
            field_border: brown(0.2),
            finder: white(1.),
            choice_track: brown(0.08),
            choice_on: white(1.),
            hairline: brown(0.18),
            tag: brown(0.08),
            th: hex(0xfefbf9),
            row_rule: brown(0.11),
            row_hover: white(0.62),
            row_on: tint_accent.mix_oklab(white(1.), 0.78),
            row_flash: hex(0xffd9d0),
            hits_on: tint_accent.mix_oklab(white(1.), 0.7),
            notes: white(0.6),
            place_icon: white(0.55),
            toast: hexa(0x231b18, 0.94),
            veil: hexa(0x372b26, 0.16),
            rim_light: white(0.7),
            rim_ring: white(0.26),
            rim_glow: white(0.34),
            rim_far: white(0.16),
            rim_edge: hsla(20. / 360., 0.6, 0.1, 0.11),
            shadow_regular: hexa(0x36241e, 0.16),
            shadow_thick: hexa(0x36241e, 0.26),
            plain_ring: hex(0xdddde6),
            plain_shadow: hexa(0x2c2c3c, 0.08),
            tab_on: hex(0x1d1614),
            tab_on_ink: white(1.),
            base: hex(0xf9ece1),
            glows: [
                Glow { color: hexa(0xc6c8fe, 0.9), x: 0.04, y: 0., rx: 0.56, ry: 0.64 },
                Glow { color: hexa(0xffc39a, 0.95), x: 1., y: 1., rx: 0.48, ry: 0.6 },
                Glow { color: hexa(0xffd2cf, 0.85), x: 0.66, y: 0.14, rx: 0.36, ry: 0.46 },
                Glow { color: hexa(0xcbecf0, 0.6), x: 0.24, y: 0.96, rx: 0.4, ry: 0.52 },
            ],
            linear: [hex(0xeae8ff), hex(0xfbede3), hex(0xffe5d7)],
        }
    }

    /// Тёмная тема: холодный графит с оттенком индиго под ночным фоном, текст тёплый белый,
    /// коралловый акцент тот же («Оплата» видна сразу). Контраст AA, как в tokens.css.
    fn dark() -> Self {
        Self {
            dark: true,
            glass: true,
            paper: hex(0x121219),
            paper_3: hex(0x262530),
            surface: hex(0x201f29),
            ink: hex(0xf1eeea),
            ink_2: hex(0xd9d3cd),
            muted: hex(0xaea69e),
            rule: hex(0x35343e),
            rule_2: hex(0x4a4955),
            accent: hex(0xef8b7b),
            accent_ink: hex(0x1d1614),
            accent_2: hex(0xef806f),
            focus: hex(0xfd8c7b),
            error: hex(0xf97770),
            success: hex(0x6fc884),
            warn: hex(0xedbb64),
            tint_accent: hex(0x522721),
            tint_warn: hex(0x48340e),
            tint_error: hex(0x53211f),
            tint_success: hex(0x1f3a25),
            toast_bg: hex(0xebe7e2),
            toast_ink: hex(0x1b1412),
            toast_error_bg: hex(0xbe2323),
            switch_off: hex(0x52515c),
            switch_knob: hex(0xf7f4f2),
            dot_ok: hex(0x4fce74),
            dot_warn: hex(0xfcb442),
            dot_bad: hex(0xff645f),
            regular: hexa(0x1b1826, 0.54),
            thick: hexa(0x221f2f, 0.65),
            dialog: hexa(0x1f1d2a, 0.97),
            top_hover: hexa(0x3e3a50, 0.7),
            glass_hover: white(0.07),
            knob: white(0.15),
            btn: hexa(0x3a364a, 0.88),
            btn_hover: hexa(0x464258, 0.95),
            btn_active: hexa(0x2e2b3c, 0.9),
            field: hexa(0x0e0c16, 0.5),
            field_border: white(0.16),
            finder: hexa(0x0e0c16, 0.62),
            choice_track: black(0.25),
            choice_on: hexa(0x48445c, 0.95),
            hairline: white(0.14),
            tag: white(0.1),
            th: hex(0x21202d),
            row_rule: white(0.08),
            row_hover: white(0.06),
            row_on: hexa(0x723a40, 0.5),
            row_flash: hex(0x76382d),
            hits_on: hex(0x4e292c),
            notes: white(0.06),
            place_icon: white(0.08),
            toast: hexa(0xebe7e2, 0.97),
            veil: hexa(0x020105, 0.3),
            rim_light: white(0.2),
            rim_ring: white(0.07),
            rim_glow: white(0.09),
            rim_far: white(0.05),
            rim_edge: black(0.55),
            shadow_regular: hexa(0x000002, 0.4),
            shadow_thick: hexa(0x000002, 0.55),
            plain_ring: hex(0x32313e),
            plain_shadow: hexa(0x000002, 0.45),
            tab_on: hex(0xe5e0dc),
            tab_on_ink: hex(0x14131b),
            base: hex(0x130d21),
            glows: [
                Glow { color: hexa(0x373274, 0.9), x: 0.04, y: 0., rx: 0.56, ry: 0.64 },
                Glow { color: hexa(0x551c45, 0.9), x: 1., y: 1., rx: 0.48, ry: 0.6 },
                Glow { color: hexa(0x4f1e24, 0.65), x: 0.66, y: 0.14, rx: 0.36, ry: 0.46 },
                Glow { color: hexa(0x043247, 0.55), x: 0.24, y: 0.96, rx: 0.4, ry: 0.52 },
            ],
            linear: [hex(0x141431), hex(0x120b1e), hex(0x200a1e)],
        }
    }

    /// Простой вид (выключено «Стекло и анимации»): непрозрачные панели с тонкой рамкой и мягкой
    /// тенью — белые в светлой теме, графитовые в тёмной (.glass[data-glass="plain"] в glass.css).
    fn plain(&mut self, dark: bool) {
        if dark {
            let panel = hex(0x1f1e28);
            self.regular = panel;
            self.thick = panel;
            self.dialog = panel;
            self.btn = hex(0x2d2c37);
            self.btn_hover = hex(0x373643);
            self.btn_active = hex(0x2a2933);
            self.top_hover = self.btn_hover;
            self.glass_hover = self.btn_hover;
            self.field = hex(0x15141d);
            self.field_border = hex(0x4f4e5b);
            self.finder = self.field;
            self.choice_on = hex(0x3d3b48);
            self.th = panel;
            self.place_icon = hex(0x282733);
            self.veil = hexa(0x020105, 0.55);
        } else {
            let panel = white(1.);
            self.regular = panel;
            self.thick = panel;
            self.dialog = panel;
            self.btn = white(1.);
            self.btn_hover = self.paper_3.mix_oklab(white(1.), 0.4);
            self.btn_active = self.paper_3;
            self.top_hover = self.btn_hover;
            self.glass_hover = self.paper_3;
            self.field = white(1.);
            self.field_border = hex(0xbcbdc7);
            self.finder = self.field;
            self.veil = hexa(0x372b26, 0.28);
        }
        self.toast = self.toast_bg;
    }

    /// Цвета gpui-component (кнопки, поля, списки, переключатели, окна) из этой палитры.
    fn paint(&self, theme: &mut Theme, look: Look) {
        theme.font_family = "Onest".into();
        theme.font_size = px(16.);
        // Каретка мигает 10 с после последнего ввода, потом стоит: в простое кадров нет вообще.
        theme.cursor_blink = gpui_kit::component::input::CursorBlink::blinking(Duration::from_millis(500))
            .with_idle_timeout(Duration::from_secs(10));
        // Под фоном кассы (look::backdrop); виден только сквозь размытое окно.
        theme.background = if look.window_blur { white(0.) } else { self.paper };
        theme.foreground = self.ink;
        theme.caret = self.ink;
        theme.muted = self.paper_3;
        theme.muted_foreground = self.muted;
        theme.border = self.hairline;
        theme.input = self.field_border;
        theme.ring = self.focus;
        theme.selection = self.accent.opacity(if self.dark { 0.45 } else { 0.4 });
        // primary — цвет отметок (галочка, переключатель), как accent-color: --color-accent-2.
        theme.primary = self.accent_2;
        theme.primary_hover = self.accent_2.mix_oklab(self.ink, 0.88);
        theme.primary_active = self.accent_2.mix_oklab(self.ink, 0.78);
        theme.primary_foreground = if self.dark { self.accent_ink } else { white(1.) };
        // Кнопки: обычная — светлая (тёмная) заливка, основная — коралловый акцент, как .btn.primary.
        theme.button = self.btn;
        theme.button_hover = self.btn_hover;
        theme.button_active = self.btn_active;
        theme.button_foreground = self.ink;
        theme.button_primary = self.accent;
        theme.button_primary_hover = self.accent.mix_oklab(self.accent_ink, 0.88);
        theme.button_primary_active = self.accent.mix_oklab(self.accent_ink, 0.78);
        theme.button_primary_foreground = self.accent_ink;
        theme.secondary = self.paper_3;
        theme.secondary_hover = self.paper_3.mix_oklab(self.ink, 0.92);
        theme.secondary_active = self.paper_3.mix_oklab(self.ink, 0.85);
        theme.secondary_foreground = self.ink;
        theme.button_secondary = self.paper_3;
        theme.button_secondary_hover = theme.secondary_hover;
        theme.button_secondary_active = theme.secondary_active;
        theme.button_secondary_foreground = self.ink;
        theme.accent = self.hits_on;
        theme.accent_foreground = self.ink;
        theme.popover = self.surface;
        theme.popover_foreground = self.ink;
        theme.colors.list = white(0.);
        theme.list_hover = self.hits_on;
        theme.list_active = self.hits_on;
        theme.list_active_border = white(0.);
        theme.danger = self.error;
        theme.danger_foreground = white(1.);
        theme.success = self.success;
        theme.warning = self.warn;
        // Ссылки («← Все поставки», «сменить», «Начать заново») — цвет текста с подчёркиванием.
        theme.link = self.ink;
        theme.link_hover = self.ink_2;
        theme.link_active = self.ink_2;
        theme.switch = self.switch_off;
        theme.switch_thumb = self.switch_knob;
        theme.overlay = self.veil;
        theme.table = white(0.);
        theme.table_head = self.th;
        theme.table_row_border = self.row_rule;
        theme.table_hover = self.row_hover;
        theme.table_active = self.row_on;
        theme.radius = px(10.);
        theme.radius_lg = px(20.);
        if look.motion {
            theme.motion.easing_enter = spring_easing_stops(SMOOTH);
            theme.motion.duration_normal = settle(SMOOTH);
            theme.motion.distance_short = rems(1.5);
        }
    }
}

pub fn colors(cx: &App) -> &Palette {
    Palette::get(cx)
}

// ---------------------------------------------------------------- пружины

/// (response, dampingFraction), как в SwiftUI и rust-glass.
pub type SpringSpec = (f32, f32);
pub const SMOOTH: SpringSpec = (0.38, 0.86);
pub const PRESS: SpringSpec = (0.36, 0.62);
pub const BOUNCY: SpringSpec = (0.48, 0.68);
pub const SNAP: SpringSpec = (0.22, 1.0);

/// Перевод (response, damping) в физическую пружину с массой 1:
/// k = (2π/response)², c = 4π·damping/response.
pub fn spring((response, damping): SpringSpec) -> SpringConfig {
    let omega = std::f32::consts::TAU / response;
    SpringConfig::new(omega * omega, 2.0 * damping * omega, 1.0)
}

pub fn spring_animation(spec: SpringSpec) -> SpringAnimation {
    SpringAnimation::new(spring(spec)).with_epsilon(0.002)
}

/// Время, за которое пружина из 0 приходит в 1 с точностью 0.001.
pub fn settle(spec: SpringSpec) -> Duration {
    sampled_easing(spring(spec), 0.001).0
}

/// Точная затухающая пружина как easing для Animation (может выходить за 1).
pub fn spring_easing(spec: SpringSpec) -> (Duration, impl Fn(f32) -> f32) {
    sampled_easing(spring(spec), 0.001)
}

/// Та же пружина, сэмплированная в 48 точек, для тем gpui-component (Easing::linear_stops).
fn spring_easing_stops(spec: SpringSpec) -> gpui_kit::base::Easing {
    let (_, f) = spring_easing(spec);
    let stops = (0..=48).map(|i| {
        let t = i as f32 / 48.0;
        gpui_kit::base::LinearStop { output: f(t), input: Some(t) }
    });
    gpui_kit::base::Easing::linear_stops(stops).expect("spring stops")
}

/// Пружина с сохранением скорости при смене цели. Шаг аналитический (SpringConfig::step),
/// поэтому не зависит от частоты кадров.
pub struct Spring1D {
    config: SpringConfig,
    state: SpringState,
    target: f32,
    last: Option<Instant>,
}

impl Spring1D {
    pub fn new(spec: SpringSpec, value: f32) -> Self {
        Self { config: spring(spec), state: SpringState { position: value, velocity: 0.0 }, target: value, last: None }
    }

    pub fn set_target(&mut self, target: f32, animate: bool) {
        self.target = target;
        if animate {
            self.last = Some(Instant::now());
        } else {
            self.state = SpringState { position: target, velocity: 0.0 };
            self.last = None;
        }
    }

    /// Продвигает пружину до текущего момента. Возвращает (позиция, скорость).
    pub fn tick(&mut self, now: Instant) -> (f32, f32) {
        if let Some(last) = self.last {
            let dt = now.saturating_duration_since(last).as_secs_f32().min(0.05);
            self.state = self.config.step(self.state, self.target, dt);
            self.last = Some(now);
            if self.config.is_settled(self.state, self.target, 0.05) {
                self.state = SpringState { position: self.target, velocity: 0.0 };
                self.last = None;
            }
        }
        (self.state.position, self.state.velocity)
    }

    pub fn moving(&self) -> bool {
        self.last.is_some()
    }
}

// ---------------------------------------------------------------- стекло

#[derive(Clone, Copy, PartialEq)]
pub enum Glass {
    /// Полосы, кнопки вверху, тосты: заливка --glass-regular, тень 0.16 / 16 / y 6.
    Regular,
    /// Панели: заливка --glass-thick, тень 0.26 / 34 / y 14.
    Thick,
    /// Окна и списки поверх таблиц и текста: тени как у Thick, но заливка почти непрозрачная
    /// (--dialog-solid). Без размытия фона полупрозрачное стекло над текстом читается плохо.
    Overlay,
}

/// Тень как box-shadow в CSS: blur — радиус размытия CSS. У GPUI blur_radius — это сигма гауссова
/// размытия, а у CSS сигма — половина радиуса, поэтому радиус делится пополам.
pub fn shadow(color: Hsla, x: f32, y: f32, blur: f32, spread: f32, inset: bool) -> BoxShadow {
    BoxShadow { color, offset: point(px(x), px(y)), blur_radius: px(blur / 2.), spread_radius: px(spread), inset }
}

/// Ободок и тень стекла (--rim и --shadow-* в glass.css): светлая линия у края, к которому
/// падает свет (слева сверху), светлое кольцо по краю, мягкое свечение внутрь, слабый свет
/// снизу-справа, тонкий тёмный край снаружи и мягкая тень под стеклом. В простом виде — рамка
/// 1 px и одна мягкая тень.
pub fn glass_shadows(kind: Glass, p: &Palette) -> Vec<BoxShadow> {
    if !p.glass {
        let blur = if p.dark { 12. } else { 10. };
        return vec![shadow(p.plain_ring, 0., 0., 0., 1., false), shadow(p.plain_shadow, 0., 2., blur, 0., false)];
    }
    let drop = match kind {
        Glass::Regular => shadow(p.shadow_regular, 0., 6., 16., 0., false),
        Glass::Thick | Glass::Overlay => shadow(p.shadow_thick, 0., 14., 34., 0., false),
    };
    vec![
        drop,
        shadow(p.rim_edge, 0., 0., 0., 0.5, false),
        shadow(p.rim_light, 0.8, 0.8, 0.6, 0., true),
        shadow(p.rim_ring, 0., 0., 0.6, 0.8, true),
        shadow(p.rim_glow, 3., 3., 4., -2., true),
        shadow(p.rim_far, -8., -8., 16., -10., true),
    ]
}

/// Тень основной кнопки (--primary-shadow): светлая грань сверху, тёмная снизу, тонкий край и
/// мягкое коралловое свечение под кнопкой. Одна и та же со стеклом и без.
pub fn primary_shadow(p: &Palette) -> Vec<BoxShadow> {
    let edge = hex(0xbb3d31);
    let (top, bottom, ring, glow, blur) = if p.dark { (0.35, 0.3, 0.6, 0.32, 14.) } else { (0.45, 0.25, 0.45, 0.3, 12.) };
    vec![
        shadow(white(top), 0., 1., 0., 0., true),
        shadow(edge.opacity(bottom), 0., -1., 0., 0., true),
        shadow(edge.opacity(ring), 0., 0., 0., 0.6, false),
        shadow(hexa(0xc95a4d, glow), 0., 4., blur, 0., false),
    ]
}

pub fn glass_fill(kind: Glass, p: &Palette) -> Hsla {
    match kind {
        Glass::Regular => p.regular,
        Glass::Thick => p.thick,
        Glass::Overlay => p.dialog,
    }
}

/// Делает из элемента стеклянную панель (или, если стекло выключено, непрозрачную панель простого
/// вида с рамкой 1 px и мягкой тенью: рисуется так же дёшево, как плоская). Стекло рисует себя само
/// (glass_layer, первым ребёнком), дети элемента — поверх него.
pub fn glass<E: Styled + ParentElement>(el: E, kind: Glass, radius: Pixels, cx: &App) -> E {
    let p = colors(cx);
    if !p.glass {
        return el.bg(glass_fill(kind, p)).rounded(radius).shadow(glass_shadows(kind, p));
    }
    el.rounded(radius).child(glass_layer(glass_fill(kind, p), glass_shadows(kind, p), radius))
}

/// Полупрозрачное стекло с тенью. GPUI рисует внешнюю тень целым размытым прямоугольником и под
/// самим элементом, и сквозь полупрозрачную заливку она бы темнила стекло (в CSS box-shadow под
/// элементом не рисуется). Поэтому стекло рисуется само: внешние тени — только вокруг (по полосам
/// снаружи и ступенькам у скруглённых углов), потом заливка, потом ободок внутрь. Слой занимает
/// весь элемент и щелчков не ловит.
pub fn glass_layer(fill: Hsla, shadows: Vec<BoxShadow>, radius: Pixels) -> impl IntoElement {
    canvas(|_, _, _| {}, move |bounds, _, window, _| paint_glass(bounds, fill, &shadows, radius, window))
        .absolute()
        .top_0()
        .left_0()
        .size_full()
}

fn paint_glass(bounds: Bounds<Pixels>, fill: Hsla, shadows: &[BoxShadow], radius: Pixels, window: &mut Window) {
    let r = radius.min(bounds.size.width / 2.).min(bounds.size.height / 2.);
    let radii = Corners::all(r);
    let (drops, insets): (Vec<BoxShadow>, Vec<BoxShadow>) = shadows.iter().cloned().partition(|s| !s.inset);
    if !drops.is_empty() {
        let reach = drops
            .iter()
            .map(|s| s.blur_radius * 3. + s.spread_radius + s.offset.x.abs().max(s.offset.y.abs()))
            .fold(px(0.), |a, b| a.max(b))
            + px(1.);
        let outer = bounds.dilate(reach);
        // Края кусков — по пикселям экрана: иначе соседние куски дважды закрашивают общую строку
        // пикселей (тёмные полоски) или оставляют щель.
        let scale = window.scale_factor();
        let snap = |v: Pixels| px((f32::from(v) * scale).round() / scale);
        let (l, t, rt, b) = (snap(bounds.left()), snap(bounds.top()), snap(bounds.right()), snap(bounds.bottom()));
        let rect = |x0: Pixels, y0: Pixels, x1: Pixels, y1: Pixels| {
            Bounds::from_corners(point(snap(x0), snap(y0)), point(snap(x1), snap(y1)))
        };
        let mut pieces = vec![
            rect(outer.left(), outer.top(), outer.right(), t),
            rect(outer.left(), b, outer.right(), outer.bottom()),
            rect(outer.left(), t, l, b),
            rect(rt, t, outer.right(), b),
        ];
        // Скруглённые углы: то, что снаружи дуги, ступеньками в полтора пикселя (ширина ступеньки
        // — по середине её высоты: края ступенек прячет сглаженный край заливки).
        let steps = (f32::from(r) / 1.5).ceil().max(1.) as usize;
        let step = r / steps as f32;
        let rf = f32::from(r);
        for i in 0..steps {
            let dy = rf - f32::from(step) * (i as f32 + 0.5);
            let inset = px(rf - (rf * rf - dy * dy).max(0.).sqrt());
            if inset <= px(0.) {
                continue;
            }
            let (y_top, y_bottom) = (t + step * i as f32, b - step * (i + 1) as f32);
            pieces.push(rect(l, y_top, l + inset, y_top + step));
            pieces.push(rect(rt - inset, y_top, rt, y_top + step));
            pieces.push(rect(l, y_bottom, l + inset, y_bottom + step));
            pieces.push(rect(rt - inset, y_bottom, rt, y_bottom + step));
        }
        for piece in pieces {
            window.with_content_mask(Some(ContentMask { bounds: piece }), |window| {
                window.paint_drop_shadows(bounds, radii, &drops);
            });
        }
    }
    window.paint_quad(gpui_kit::fill(bounds, fill).corner_radii(radii));
    window.paint_inset_shadows(bounds, radii, &insets);
}

/// Обычное поле ввода на панели: заливка и рамка поля темы (--field-bg, --field-border, простой
/// вид — --plain-field). Фон полей gpui-component берёт из темы иначе (в тёмной — 30 % рамки),
/// поэтому цвет ставится полю сам.
pub fn input(input: Input, cx: &App) -> Input {
    let p = colors(cx);
    input.bg(p.field).border_color(p.field_border)
}

/// Большое поле ввода (сканер, поиск), .finder input: со стеклом — светлое (в тёмной теме тёмное)
/// поле с тонкой рамкой и мягкой тенью, текст не прилипает к краю. Без стекла — как обычное поле.
pub fn field(input: Input, cx: &App) -> Input {
    let p = colors(cx);
    let input = input.bg(p.finder).border_color(p.field_border).px(px(16.));
    if !p.glass {
        return input;
    }
    let inner = if p.dark { black(0.35) } else { hsla(20. / 360., 0.6, 0.1, 0.06) };
    input.rounded(px(14.)).shadow(vec![shadow(inner, 0., 1., 2., 0., true), shadow(inner, 0., 1., 4., 0., false)])
}

/// Фон окна за стеклом (--glass-bg): четыре радиальных пятна поверх диагонального градиента из
/// трёх цветов. Радиальных градиентов в GPUI нет: пятно — размытая тень эллипса, третий цвет
/// линейного градиента — второй слой. В простом виде то же без размытых пятен (дешевле).
pub fn backdrop(window: &Window, cx: &App) -> Div {
    let p = colors(cx);
    let look = Look::get(cx);
    let alpha = if look.window_blur { 0.72 } else { 1.0 };
    let [first, middle, last] = p.linear;
    // linear-gradient(160deg, first, middle 55%, last): два слоя по две точки.
    let layer = || div().absolute().inset_0();
    let base = div()
        .absolute()
        .inset_0()
        .overflow_hidden()
        .when(!look.window_blur, |el| el.bg(p.base))
        .child(layer().bg(linear_gradient(
            160.,
            linear_color_stop(first.opacity(alpha), 0.),
            linear_color_stop(middle.opacity(alpha), 0.55),
        )))
        .child(layer().bg(linear_gradient(
            160.,
            linear_color_stop(last.opacity(0.), 0.55),
            linear_color_stop(last.opacity(alpha), 1.),
        )));
    let size = window.viewport_size();
    let (w, h) = (f32::from(size.width), f32::from(size.height));
    if !p.glass {
        // Простой вид: углы подкрашены линейными градиентами вместо размытых пятен.
        let [top_left, bottom_right, ..] = p.glows;
        return base
            .child(layer().bg(linear_gradient(
                135.,
                linear_color_stop(top_left.color.opacity(top_left.color.a * 0.75 * alpha), 0.),
                linear_color_stop(top_left.color.opacity(0.), 0.45),
            )))
            .child(layer().bg(linear_gradient(
                135.,
                linear_color_stop(bottom_right.color.opacity(0.), 0.55),
                linear_color_stop(bottom_right.color.opacity(bottom_right.color.a * 0.75 * alpha), 1.),
            )));
    }
    base.children(p.glows.iter().map(|glow| {
        // radial-gradient(..., color, transparent 72%) сходит на нет линейно к 72 % радиуса. Эллипс
        // в 0,42 радиуса, размытый с сигмой 0,19 радиуса, даёт почти тот же спад: середина ~0,9
        // цвета, треть на половине радиуса, ~0,06 на 0,72.
        let (rx, ry) = (glow.rx * w, glow.ry * h);
        let sigma = 0.19 * (rx + ry) / 2.;
        div()
            .absolute()
            .left(px(glow.x * w - 0.42 * rx))
            .top(px(glow.y * h - 0.42 * ry))
            .w(px(0.84 * rx))
            .h(px(0.84 * ry))
            .rounded_full()
            .shadow(vec![BoxShadow {
                color: glow.color.opacity(glow.color.a * alpha),
                offset: point(px(0.), px(0.)),
                blur_radius: px(sigma),
                spread_radius: px(0.),
                inset: false,
            }])
    }))
}
