//! Вид кассы: оформление (Ombor и двенадцать вариантов, у каждого своя раскладка), тема (светлая, тёмная, как в системе),
//! «Liquid Glass» в пределах того, что умеет GPUI 0.3, простой вид и пружины. Цвета — те же, что у
//! окна на Tauri (kassa/ui/tokens.css, glass.css и looks.css), переведённые из OKLCH в sRGB.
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
use kassa::t;
use std::borrow::Cow;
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

/// «Оформление» в настройках (looks.css и LOOKS в app.js у Tauri): обычное Ombor и двенадцать
/// вариантов. У каждого есть светлая и тёмная тема, «Тема» в настройках действует на любое оформление.
/// Оформление меняет не только цвета: у каждого своя раскладка (Skin::nav, Skin::sale и др.).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Skin {
    #[default]
    Ombor,
    Paper,
    Graphite,
    Dusk,
    Midnight,
    Mint,
    Rishtan,
    Box,
    Ice,
    Business,
    Tape,
    Showcase,
    IceShowcase,
}

impl Skin {
    /// Порядок — порядок в настройках.
    pub const ALL: [Skin; 13] = [
        Skin::Ombor,
        Skin::Paper,
        Skin::Graphite,
        Skin::Dusk,
        Skin::Midnight,
        Skin::Mint,
        Skin::Rishtan,
        Skin::Box,
        Skin::Ice,
        Skin::Business,
        Skin::Tape,
        Skin::Showcase,
        Skin::IceShowcase,
    ];

    /// Как в screen.json и в localStorage["ombor.look"] у Tauri; незнакомое — Ombor.
    pub fn parse(text: &str) -> Self {
        Self::ALL.into_iter().find(|skin| skin.as_str() == text).unwrap_or_default()
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Skin::Ombor => "ombor",
            Skin::Paper => "paper",
            Skin::Graphite => "graphite",
            Skin::Dusk => "dusk",
            Skin::Midnight => "midnight",
            Skin::Mint => "mint",
            Skin::Rishtan => "rishtan",
            Skin::Box => "box",
            Skin::Ice => "ice",
            Skin::Business => "business",
            Skin::Tape => "tape",
            Skin::Showcase => "showcase",
            Skin::IceShowcase => "iceshowcase",
        }
    }

    /// Название в настройках на языке кассы. Ombor — имя, не переводится.
    pub fn name(self) -> String {
        match self {
            Skin::Ombor => "Ombor".into(),
            Skin::Paper => t!("Бумага"),
            Skin::Graphite => t!("Графит"),
            Skin::Dusk => t!("Сумерки"),
            Skin::Midnight => t!("Полночь"),
            Skin::Mint => t!("Мята"),
            Skin::Rishtan => t!("Риштан"),
            Skin::Box => t!("Короб"),
            Skin::Ice => t!("Лёд"),
            Skin::Business => t!("Деловая"),
            Skin::Tape => t!("Лента"),
            Skin::Showcase => t!("Витрина"),
            Skin::IceShowcase => t!("Ледяная витрина"),
        }
    }

    /// Родная тема оформления — та, в которой его рисовали (блоки looks.css без [data-theme]): Графит,
    /// Сумерки и Полночь тёмные, остальные светлые. Вторая тема — поверх родной (Spec::second).
    /// У Ombor обе равноправны.
    pub fn native_dark(self) -> bool {
        matches!(self, Skin::Graphite | Skin::Dusk | Skin::Midnight)
    }

    /// Образец в настройках: фон, панель и цвет оплаты в родной теме (LOOKS в app.js).
    pub fn swatch(self) -> [Hsla; 3] {
        let [ground, panel, accent] = match self {
            Skin::Ombor => [0xEFE6F3, 0xFFFFFF, 0xEC8F7A],
            Skin::Paper => [0xF6F2EE, 0xFFFFFF, 0xEC8F7A],
            Skin::Graphite => [0x121316, 0x1B1D21, 0xF4B64C],
            Skin::Dusk => [0x1E1B3F, 0x2A2840, 0xF29483],
            Skin::Midnight => [0x020617, 0x1E293B, 0x10B981],
            Skin::Mint => [0xECFDF5, 0xFFFFFF, 0xD97706],
            Skin::Rishtan => [0xF4F7F7, 0x1B3F8F, 0x49C6C0],
            Skin::Box => [0xD3B88E, 0xFFFDF8, 0x2A211A],
            Skin::Ice => [0xDCE6F5, 0xFFFFFF, 0xFF9476],
            Skin::Business => [0xF8F9FB, 0xFFFFFF, 0x084ED9],
            Skin::Tape => [0xE8EDEB, 0x0D4D4A, 0xF5A524],
            Skin::Showcase => [0xF1F3ED, 0xF6E3C2, 0x3D5A1E],
            Skin::IceShowcase => [0xDCE6F5, 0xFFFFFF, 0xFF9476],
        };
        [hex(ground), hex(panel), hex(accent)]
    }

    /// Шрифты оформления (--font-body, --font-display, --font-total и --display-weight в looks.css).
    pub fn fonts(self) -> Fonts {
        match self {
            Skin::Midnight | Skin::Mint => Fonts { body: "Nunito Sans", display: "Rubik", total: "Rubik", ..ONEST },
            Skin::Rishtan => Fonts { body: "Commissioner", display: "Commissioner", total: "Unbounded", ..ONEST },
            Skin::Box => Fonts { body: "Golos Text", display: "Unbounded", total: "Unbounded", weight: FontWeight::BOLD },
            Skin::Showcase => Fonts { body: "Golos Text", display: "Golos Text", total: "Golos Text", ..ONEST },
            Skin::Business => Fonts { body: "Manrope", display: "Manrope", total: "Manrope", weight: FontWeight::EXTRA_BOLD },
            _ => ONEST,
        }
    }

    /// Лёд и Ледяная витрина: одни и те же цвета, поля и большие кнопки капсулами.
    pub fn icy(self) -> bool {
        matches!(self, Skin::Ice | Skin::IceShowcase)
    }

    /// Экран продажи (saleLayout в app.js): «Лента» — чек лентой, карточка товара и цифры; витрины —
    /// плитки по категориям и короткий чек; остальные — чек таблицей или списком.
    pub fn sale(self) -> SaleLayout {
        match self {
            Skin::Tape => SaleLayout::Tape,
            Skin::Showcase | Skin::IceShowcase => SaleLayout::Showcase,
            _ => SaleLayout::Standard,
        }
    }

    /// Где меню: строкой вверху, колонкой слева (Графит, Лента) или «доком» внизу по центру (витрины).
    pub fn nav(self) -> Nav {
        match self {
            Skin::Graphite | Skin::Tape => Nav::Rail,
            Skin::Showcase | Skin::IceShowcase => Nav::Dock,
            _ => Nav::Top,
        }
    }

    /// Название «Ombor» в шапке (.brand в looks.css): у всех, кроме Ombor, Сумерек, Мяты и Льда.
    pub fn brand(self) -> bool {
        !matches!(self, Skin::Ombor | Skin::Dusk | Skin::Mint | Skin::Ice)
    }

    /// Значки у вкладок: в колонке слева, у Полночи и в доке витрин.
    pub fn tab_icons(self) -> bool {
        matches!(self, Skin::Graphite | Skin::Tape | Skin::Midnight | Skin::Showcase | Skin::IceShowcase)
    }

    /// − и + у количества и «Убрать» значком ×: у всех, кроме Ombor.
    pub fn steppers(self) -> bool {
        self != Skin::Ombor
    }

    /// Строки чека списком (без шапки таблицы, цена за единицу под названием, сумма справа): у всех,
    /// кроме Ombor и Бумаги, у которых таблица.
    pub fn listed(self) -> bool {
        !matches!(self, Skin::Ombor | Skin::Paper)
    }

    /// Способ оплаты прямо на экране продажи (.choice.pay-way): Полночь и Мята.
    pub fn pay_way(self) -> bool {
        matches!(self, Skin::Midnight | Skin::Mint)
    }

    fn families(self) -> &'static [Family] {
        match self {
            Skin::Midnight | Skin::Mint => &[Family::NunitoSans, Family::Rubik],
            Skin::Rishtan => &[Family::Commissioner, Family::Unbounded],
            Skin::Box => &[Family::Golos, Family::Unbounded],
            Skin::Business => &[Family::Manrope],
            Skin::Showcase => &[Family::Golos],
            _ => &[],
        }
    }
}

/// Экран продажи оформления (Skin::sale).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SaleLayout {
    Standard,
    Tape,
    Showcase,
}

/// Меню оформления (Skin::nav).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Nav {
    Top,
    Rail,
    Dock,
}

/// Шрифты экрана: текст, заголовки (h1–h3) и крупная сумма к оплате (.due b), насыщенность заголовков.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Fonts {
    pub body: &'static str,
    pub display: &'static str,
    pub total: &'static str,
    pub weight: FontWeight,
}

/// Onest (main.rs): у Ombor и у оформлений без своих шрифтов.
pub const ONEST: Fonts = Fonts { body: "Onest", display: "Onest", total: "Onest", weight: FontWeight::SEMIBOLD };

/// Шрифты оформлений: Google Fonts, SIL Open Font License 1.1 (тексты в assets/fonts/licenses).
/// Статические TTF только тех начертаний, что на экране: текст 400/500/600 (у Nunito Sans нет 500,
/// берётся 400), заголовки и сумма 600, заголовки Короба 700 и Деловой 800.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Family {
    NunitoSans,
    Rubik,
    Commissioner,
    Unbounded,
    Golos,
    Manrope,
}

const NUNITO_SANS: [&[u8]; 2] =
    [include_bytes!("../assets/fonts/NunitoSans-Regular.ttf"), include_bytes!("../assets/fonts/NunitoSans-SemiBold.ttf")];
const RUBIK: [&[u8]; 1] = [include_bytes!("../assets/fonts/Rubik-SemiBold.ttf")];
const COMMISSIONER: [&[u8]; 3] = [
    include_bytes!("../assets/fonts/Commissioner-Regular.ttf"),
    include_bytes!("../assets/fonts/Commissioner-Medium.ttf"),
    include_bytes!("../assets/fonts/Commissioner-SemiBold.ttf"),
];
const UNBOUNDED: [&[u8]; 2] =
    [include_bytes!("../assets/fonts/Unbounded-SemiBold.ttf"), include_bytes!("../assets/fonts/Unbounded-Bold.ttf")];
const GOLOS: [&[u8]; 3] = [
    include_bytes!("../assets/fonts/GolosText-Regular.ttf"),
    include_bytes!("../assets/fonts/GolosText-Medium.ttf"),
    include_bytes!("../assets/fonts/GolosText-SemiBold.ttf"),
];
const MANROPE: [&[u8]; 4] = [
    include_bytes!("../assets/fonts/Manrope-Regular.ttf"),
    include_bytes!("../assets/fonts/Manrope-Medium.ttf"),
    include_bytes!("../assets/fonts/Manrope-SemiBold.ttf"),
    include_bytes!("../assets/fonts/Manrope-ExtraBold.ttf"),
];

impl Family {
    fn files(self) -> &'static [&'static [u8]] {
        match self {
            Family::NunitoSans => &NUNITO_SANS,
            Family::Rubik => &RUBIK,
            Family::Commissioner => &COMMISSIONER,
            Family::Unbounded => &UNBOUNDED,
            Family::Golos => &GOLOS,
            Family::Manrope => &MANROPE,
        }
    }
}

/// Какие семейства уже отданы GPUI: по биту на Family.
struct LoadedFonts(u8);

impl Global for LoadedFonts {}

/// Шрифты оформления грузятся, когда его выбрали впервые: у Ombor запуск такой же, как раньше.
fn load_fonts(skin: Skin, cx: &mut App) {
    let loaded = cx.try_global::<LoadedFonts>().map_or(0, |fonts| fonts.0);
    let missing: Vec<Family> = skin.families().iter().copied().filter(|family| loaded & (1 << *family as u8) == 0).collect();
    if missing.is_empty() {
        return;
    }
    let files = missing.iter().flat_map(|family| family.files().iter().map(|file| Cow::Borrowed(*file))).collect();
    if let Err(problem) = cx.text_system().add_fonts(files) {
        eprintln!("Шрифты оформления «{}» не загрузились: {problem}", skin.as_str());
        return;
    }
    if loaded == 0 {
        // Первые шрифты оформлений: запасной Onest нужен с этого момента.
        #[cfg(target_os = "macos")]
        register_onest_in_core_text();
    }
    let loaded = missing.iter().fold(loaded, |bits, family| bits | (1 << *family as u8));
    cx.set_global(LoadedFonts(loaded));
}

/// macOS: Onest ещё и в CoreText, на время работы программы. Запасной шрифт текста (Font::fallbacks)
/// CoreText ищет по имени семейства среди своих шрифтов, а шрифтов из памяти GPUI он не видит: без
/// этого буквы, которых нет в шрифте оформления, брались бы из Helvetica. На Windows так нельзя:
/// DirectWrite (gpui 0.3) ищет запасной шрифт только среди установленных в систему, там эти буквы —
/// из системного запасного (Segoe UI).
#[cfg(target_os = "macos")]
fn register_onest_in_core_text() {
    use std::ffi::c_void;
    use std::ptr::null_mut;
    type Release = unsafe extern "C" fn(*mut c_void, *const c_void, usize);
    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGDataProviderCreateWithData(
            info: *mut c_void,
            data: *const c_void,
            size: usize,
            release: Option<Release>,
        ) -> *mut c_void;
        fn CGDataProviderRelease(provider: *mut c_void);
        fn CGFontCreateWithDataProvider(provider: *mut c_void) -> *mut c_void;
        fn CGFontRelease(font: *mut c_void);
    }
    #[link(name = "CoreText", kind = "framework")]
    unsafe extern "C" {
        fn CTFontManagerRegisterGraphicsFont(font: *mut c_void, error: *mut *mut c_void) -> bool;
    }
    for bytes in crate::FONTS {
        // SAFETY: данные шрифта 'static, освобождать их не нужно (release = None); созданные провайдер
        // и шрифт отпускаются, CoreText держит свою ссылку. Ошибка регистрации (например, Onest уже
        // установлен в систему) не мешает: тогда CoreText и так его видит.
        unsafe {
            let provider = CGDataProviderCreateWithData(null_mut(), bytes.as_ptr().cast(), bytes.len(), None);
            if provider.is_null() {
                continue;
            }
            let font = CGFontCreateWithDataProvider(provider);
            CGDataProviderRelease(provider);
            if !font.is_null() {
                CTFontManagerRegisterGraphicsFont(font, null_mut());
                CGFontRelease(font);
            }
        }
    }
}

/// Запасной шрифт для букв, которых нет в шрифте оформления: у Manrope и Unbounded нет Қ Ғ Ҳ, у Rubik
/// нет Ҳ и ʻ, у Golos Text — ʻ. В looks.css Onest второй в каждом наборе шрифтов; здесь — запасной
/// шрифт текста (Font::fallbacks). У Ombor не ставится: там весь текст и так Onest.
pub fn with_fallback<E: Styled>(mut el: E, cx: &App) -> E {
    if colors(cx).fonts != ONEST {
        el.text_style().font_fallbacks = Some(FontFallbacks::from_fonts(vec!["Onest".into()]));
    }
    el
}

/// Шрифт заголовков оформления (h1–h3 у Tauri): --font-display и --display-weight.
pub fn display<E: Styled>(el: E, cx: &App) -> E {
    let fonts = colors(cx).fonts;
    el.font_family(fonts.display).font_weight(fonts.weight)
}

/// Настройки внешнего вида. В «Настройках» «Оформление», «Тема» и два переключателя, «Стекло» и
/// «Анимации», как в окне на Tauri; они хранятся в папке программы (screen.json). Переменные окружения
/// KASSA_GLASS=0, KASSA_MOTION=0, KASSA_WINDOW_BLUR=1, KASSA_THEME=light|dark|system и
/// KASSA_LOOK=ombor|paper|…|tape|showcase|iceshowcase сильнее сохранённого.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Look {
    pub glass: bool,
    /// «Анимации» в настройках. Двигается ли что-то на самом деле — Look::moving.
    pub motion: bool,
    /// Система просит меньше движения (calm() в glass.js): анимаций нет, что бы ни стояло в настройках.
    pub calm: bool,
    pub window_blur: bool,
    pub theme: ThemeChoice,
    pub skin: Skin,
    /// Тема на экране сейчас (выбор «Тема» и вид системы), считается в apply.
    pub dark: bool,
}

impl Global for Look {}

const FILE: &str = "screen.json";

fn flag(name: &str) -> Option<bool> {
    std::env::var(name).ok().map(|v| !matches!(v.as_str(), "0" | "false"))
}

/// Что сохранено в screen.json: стекло и анимации. В файлах до разделения переключателя было только
/// "glass" (стекло и анимации вместе) — анимации тогда такие же.
fn saved_switches(saved: &serde_json::Value) -> (bool, bool) {
    let glass = saved["glass"].as_bool().unwrap_or(true);
    (glass, saved["motion"].as_bool().unwrap_or(glass))
}

/// Система просит меньше движения: macOS — «Уменьшить движение» (NSWorkspace), Windows — выключенная
/// анимация окон (SPI_GETCLIENTAREAANIMATION). KASSA_REDUCE_MOTION=1 изображает это для проверок.
pub fn system_calm() -> bool {
    if let Some(calm) = flag("KASSA_REDUCE_MOTION") {
        return calm;
    }
    os_calm()
}

#[cfg(target_os = "macos")]
fn os_calm() -> bool {
    use std::ffi::{c_char, c_void};
    #[link(name = "objc")]
    unsafe extern "C" {
        fn objc_getClass(name: *const c_char) -> *mut c_void;
        fn sel_registerName(name: *const c_char) -> *mut c_void;
        fn objc_msgSend();
    }
    // SAFETY: NSWorkspace есть в AppKit (его грузит GPUI), оба сообщения без аргументов; objc_msgSend
    // вызывается с типом самого метода: id (id, SEL) и BOOL (id, SEL).
    unsafe {
        let class = objc_getClass(c"NSWorkspace".as_ptr());
        if class.is_null() {
            return false;
        }
        let send_id: unsafe extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void =
            std::mem::transmute(objc_msgSend as unsafe extern "C" fn());
        let send_bool: unsafe extern "C" fn(*mut c_void, *mut c_void) -> bool =
            std::mem::transmute(objc_msgSend as unsafe extern "C" fn());
        let workspace = send_id(class, sel_registerName(c"sharedWorkspace".as_ptr()));
        if workspace.is_null() {
            return false;
        }
        send_bool(workspace, sel_registerName(c"accessibilityDisplayShouldReduceMotion".as_ptr()))
    }
}

#[cfg(windows)]
fn os_calm() -> bool {
    const SPI_GETCLIENTAREAANIMATION: u32 = 0x1042;
    #[link(name = "user32")]
    unsafe extern "system" {
        fn SystemParametersInfoW(action: u32, param: u32, value: *mut std::ffi::c_void, ini: u32) -> i32;
    }
    let mut on: i32 = 1;
    // SAFETY: SPI_GETCLIENTAREAANIMATION пишет BOOL по переданному адресу.
    let ok = unsafe { SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, (&mut on as *mut i32).cast(), 0) };
    ok != 0 && on == 0
}

#[cfg(not(any(target_os = "macos", windows)))]
fn os_calm() -> bool {
    false
}

impl Look {
    /// Сохранённый вид из папки программы, поверх него переменные окружения. KASSA_GLASS решает
    /// только стекло: без KASSA_MOTION анимации — как сохранены.
    pub fn load(dir: &std::path::Path) -> Self {
        let saved = std::fs::read_to_string(dir.join(FILE))
            .ok()
            .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
            .unwrap_or_default();
        let (glass, motion) = saved_switches(&saved);
        let theme = std::env::var("KASSA_THEME").ok().or_else(|| saved["theme"].as_str().map(str::to_string));
        let skin = std::env::var("KASSA_LOOK").ok().or_else(|| saved["look"].as_str().map(str::to_string));
        Self {
            glass: flag("KASSA_GLASS").unwrap_or(glass),
            motion: flag("KASSA_MOTION").unwrap_or(motion),
            calm: system_calm(),
            window_blur: flag("KASSA_WINDOW_BLUR").unwrap_or(false),
            theme: theme.as_deref().map(ThemeChoice::parse).unwrap_or_default(),
            skin: skin.as_deref().map(Skin::parse).unwrap_or_default(),
            dark: false,
        }
    }

    /// Запоминает «Оформление», «Тему», «Стекло» и «Анимации».
    pub fn save(self, dir: &std::path::Path) -> std::io::Result<()> {
        std::fs::create_dir_all(dir)?;
        let saved = serde_json::json!({
            "glass": self.glass,
            "motion": self.motion,
            "theme": self.theme.as_str(),
            "look": self.skin.as_str(),
        });
        std::fs::write(dir.join(FILE), saved.to_string())
    }

    /// Анимации на самом деле: включены в настройках и система не просит меньше движения.
    pub fn moving(self) -> bool {
        self.motion && !self.calm
    }

    pub fn get(cx: &App) -> Look {
        *cx.global::<Look>()
    }

    /// Применяет вид к теме gpui-component, анимациям и окну. Тема — по выбору у любого оформления;
    /// «как в системе» берёт вид окна (или системы, пока окна нет), окно кассы следит за ним и зовёт
    /// apply снова.
    pub fn apply(mut self, window: Option<&mut Window>, cx: &mut App) {
        let system = window.as_ref().map(|window| window.appearance()).unwrap_or_else(|| cx.window_appearance());
        self.dark = self.theme.is_dark(system);
        load_fonts(self.skin, cx);
        let palette = Palette::new(self.skin, self.dark, self.glass);
        cx.set_global(self);
        cx.set_global(palette);
        // gpui сам останавливает with_animation / with_spring и анимации gpui-component.
        cx.set_reduce_motion(!self.moving());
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
#[derive(Clone, Copy, Debug, Default)]
pub struct Glow {
    pub color: Hsla,
    pub x: f32,
    pub y: f32,
    pub rx: f32,
    pub ry: f32,
}

fn glow(color: Hsla, x: f32, y: f32, rx: f32, ry: f32) -> Glow {
    Glow { color, x, y, rx, ry }
}

/// Одна тень, как в box-shadow: цвет, смещение, размытие (радиус CSS), разлёт, внутрь или наружу.
#[derive(Clone, Copy, Debug)]
pub struct Shade {
    color: Hsla,
    x: f32,
    y: f32,
    blur: f32,
    spread: f32,
    inset: bool,
}

impl Shade {
    fn shadow(self) -> BoxShadow {
        shadow(self.color, self.x, self.y, self.blur, self.spread, self.inset)
    }
}

/// Тень наружу: x y размытие разлёт цвет.
fn drop(color: Hsla, x: f32, y: f32, blur: f32, spread: f32) -> Option<Shade> {
    Some(Shade { color, x, y, blur, spread, inset: false })
}

/// Тень внутрь (inset): x y размытие цвет.
fn inner(color: Hsla, x: f32, y: f32, blur: f32) -> Option<Shade> {
    Some(Shade { color, x, y, blur, spread: 0., inset: true })
}

/// Цвета экрана для оформления, темы и вида (стекло или простой вид), уже выбранные: экраны берут
/// готовое. Имена — как переменные kassa/ui (--color-*, --tint-*, --glass-*, --plain-*).
#[derive(Clone, Copy, Debug)]
pub struct Palette {
    pub skin: Skin,
    pub dark: bool,
    pub glass: bool,
    /// --radius-panel (панели и окна) и --radius-input (поля и кнопки).
    pub radius_panel: Pixels,
    pub radius_input: Pixels,
    pub fonts: Fonts,
    // tokens.css
    pub paper: Hsla,
    pub paper_2: Hsla,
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
    /// Рамка обычной кнопки (в простом виде оформлений — --plain-btn-border).
    pub btn_border: Hsla,
    /// Тень основной кнопки (--primary-shadow).
    pub primary: [Option<Shade>; 4],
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
    /// Тень панели простого вида (--plain-shadow), поверх рамки plain_ring.
    pub plain_shadows: [Option<Shade>; 2],
    pub tab_on: Hsla,
    pub tab_on_ink: Hsla,
    // фон
    pub base: Hsla,
    /// Пятна фона; прозрачные не рисуются.
    pub glows: [Glow; 4],
    pub linear: [Hsla; 3],
    /// Полосы гофрокартона поверх фона (Короб): цвет полосы 2 px через каждые 10 px.
    pub stripes: Option<Hsla>,
}

impl Global for Palette {}

impl Palette {
    pub fn new(skin: Skin, dark: bool, glass: bool) -> Self {
        let mut p = if dark { Self::dark() } else { Self::light() };
        p.glass = glass;
        let spec = Spec::of(skin, dark);
        if let Some(spec) = &spec {
            p.dress(spec);
        }
        if !glass {
            p.plain(dark);
            if let Some(spec) = &spec {
                p.dress_plain(spec);
            }
        }
        p
    }

    pub fn get(cx: &App) -> &Palette {
        cx.global::<Palette>()
    }

    fn light() -> Self {
        let brown = |a: f32| hsla(20. / 360., 0.5, 0.16, a); // rgb(60 35 20 / a)
        let tint_accent = hex(0xffe4df);
        let edge = hex(0xbb3d31);
        Self {
            skin: Skin::Ombor,
            dark: false,
            glass: true,
            radius_panel: px(20.),
            radius_input: px(10.),
            fonts: ONEST,
            paper: hex(0xf8f4f1),
            paper_2: hex(0xf1ece8),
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
            btn_border: brown(0.2),
            // Светлая грань сверху, тёмная снизу, тонкий край и мягкое коралловое свечение под кнопкой.
            primary: [
                inner(white(0.45), 0., 1., 0.),
                inner(edge.opacity(0.25), 0., -1., 0.),
                drop(edge.opacity(0.45), 0., 0., 0., 0.6),
                drop(hexa(0xc95a4d, 0.3), 0., 4., 12., 0.),
            ],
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
            plain_shadows: [drop(hexa(0x2c2c3c, 0.08), 0., 2., 10., 0.), None],
            tab_on: hex(0x1d1614),
            tab_on_ink: white(1.),
            base: hex(0xf9ece1),
            glows: [
                glow(hexa(0xc6c8fe, 0.9), 0.04, 0., 0.56, 0.64),
                glow(hexa(0xffc39a, 0.95), 1., 1., 0.48, 0.6),
                glow(hexa(0xffd2cf, 0.85), 0.66, 0.14, 0.36, 0.46),
                glow(hexa(0xcbecf0, 0.6), 0.24, 0.96, 0.4, 0.52),
            ],
            linear: [hex(0xeae8ff), hex(0xfbede3), hex(0xffe5d7)],
            stripes: None,
        }
    }

    /// Тёмная тема: холодный графит с оттенком индиго под ночным фоном, текст тёплый белый,
    /// коралловый акцент тот же («Оплата» видна сразу). Контраст AA, как в tokens.css.
    fn dark() -> Self {
        let edge = hex(0xbb3d31);
        Self {
            skin: Skin::Ombor,
            dark: true,
            glass: true,
            radius_panel: px(20.),
            radius_input: px(10.),
            fonts: ONEST,
            paper: hex(0x121219),
            paper_2: hex(0x1b1a24),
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
            btn_border: white(0.16),
            primary: [
                inner(white(0.35), 0., 1., 0.),
                inner(edge.opacity(0.3), 0., -1., 0.),
                drop(edge.opacity(0.6), 0., 0., 0., 0.6),
                drop(hexa(0xc95a4d, 0.32), 0., 4., 14., 0.),
            ],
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
            plain_shadows: [drop(hexa(0x000002, 0.45), 0., 2., 12., 0.), None],
            tab_on: hex(0xe5e0dc),
            tab_on_ink: hex(0x14131b),
            base: hex(0x130d21),
            glows: [
                glow(hexa(0x373274, 0.9), 0.04, 0., 0.56, 0.64),
                glow(hexa(0x551c45, 0.9), 1., 1., 0.48, 0.6),
                glow(hexa(0x4f1e24, 0.65), 0.66, 0.14, 0.36, 0.46),
                glow(hexa(0x043247, 0.55), 0.24, 0.96, 0.4, 0.52),
            ],
            linear: [hex(0x141431), hex(0x120b1e), hex(0x200a1e)],
            stripes: None,
        }
    }

    /// Оформление поверх Ombor той же темы (looks.css): свои цвета, скругления, шрифты, фон и
    /// стекло. Чего у оформления нет, остаётся как у Ombor — как переменные, которые looks.css не
    /// переопределяет. Простой вид — dress_plain после plain().
    fn dress(&mut self, s: &Spec) {
        self.skin = s.skin;
        self.radius_panel = px(s.radius.0);
        self.radius_input = px(s.radius.1);
        self.fonts = s.skin.fonts();
        self.paper = s.paper;
        self.paper_2 = s.paper_2;
        self.paper_3 = s.paper_3;
        self.surface = s.surface;
        self.ink = s.ink;
        self.ink_2 = s.ink_2;
        self.muted = s.muted;
        self.rule = s.rule;
        self.rule_2 = s.rule_2;
        self.accent = s.accent;
        self.accent_ink = s.accent_ink;
        self.accent_2 = s.accent_2;
        self.focus = s.focus;
        self.tint_accent = s.tint_accent;
        let [success, warn, error] = s.tints;
        self.tint_success = success.unwrap_or(self.tint_success);
        self.tint_warn = warn.unwrap_or(self.tint_warn);
        self.tint_error = error.unwrap_or(self.tint_error);
        if !self.dark {
            // В светлой теме tokens.css берёт их из цветов: --toast-bg: var(--color-ink) и т. д.
            self.toast_bg = s.ink;
            self.toast_ink = s.paper;
            self.switch_knob = s.surface;
        }
        self.base = s.base;
        self.glows = [Glow::default(); 4];
        for (to, from) in self.glows.iter_mut().zip(&s.glows) {
            *to = *from;
        }
        self.linear = s.linear;
        self.stripes = s.stripes;
        let [row_on, row_flash, hits_on] = s.rows;
        self.row_on = row_on;
        self.row_flash = row_flash;
        self.hits_on = hits_on;
        self.primary = s.primary;
        // Стекло оформления в этой теме (у тёмных и у Льда): своё, иначе как у Ombor той же темы.
        let set = |to: &mut Hsla, from: Option<Hsla>| *to = from.unwrap_or(*to);
        set(&mut self.regular, s.regular);
        set(&mut self.thick, s.thick);
        set(&mut self.top_hover, s.top_hover);
        set(&mut self.field, s.field);
        set(&mut self.finder, s.finder);
        set(&mut self.choice_on, s.choice_on);
        set(&mut self.th, s.th);
        set(&mut self.dialog, s.dialog);
        set(&mut self.place_icon, s.place_icon);
        if let Some([btn, hover, active]) = s.btn {
            self.btn = btn;
            self.btn_hover = hover;
            self.btn_active = active;
        }
    }

    /// Простой вид оформления (--plain-* в looks.css). Свои --btn-hover, --th-bg и прочие цвета тёмной
    /// темы оформления сильнее простого вида тёмной темы из glass.css: looks.css подключён после него.
    fn dress_plain(&mut self, s: &Spec) {
        self.regular = s.plain_panel;
        self.thick = s.plain_panel;
        self.dialog = s.plain_panel;
        self.plain_ring = s.plain_ring;
        self.plain_shadows = s.plain_shadows;
        self.btn = s.plain_btn;
        self.btn_border = s.plain_btn_border;
        self.field = s.plain_field;
        self.finder = s.plain_field;
        self.field_border = s.plain_field_border;
        (self.tab_on, self.tab_on_ink) = s.plain_tab;
        if self.dark {
            // --th-bg: var(--plain-panel) у простого вида тёмной темы.
            self.th = s.th.unwrap_or(s.plain_panel);
            if let Some([_, hover, active]) = s.btn {
                self.btn_hover = hover;
                self.btn_active = active;
            }
            self.choice_on = s.choice_on.unwrap_or(self.choice_on);
            self.place_icon = s.place_icon.unwrap_or(self.place_icon);
            self.top_hover = self.btn_hover;
            self.glass_hover = self.btn_hover;
        }
        if s.skin == Skin::Midnight {
            // Полночь в простом виде плоская: у кнопок нет теней, и у основной тоже.
            self.primary = [None; 4];
        }
    }

    /// Простой вид (выключено «Стекло»): непрозрачные панели с тонкой рамкой и мягкой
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
        theme.font_family = self.fonts.body.into();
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
        // Рамка обычной кнопки; у полей и списков своя (look::input, look::field).
        theme.input = self.btn_border;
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
        // Ссылок на экранах кассы нет (каждое действие — кнопка); цвет — для ссылок gpui-component.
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
        // Кнопки, поля и списки — --radius-input. У Льда там капсулы (999), но то же скругление у
        // gpui-component и у выпадающего списка: 20 делает капсулой кнопку и поле в 40 px, а список
        // остаётся прямоугольником со скруглёнными углами. Поля и большие кнопки Льда — капсулы сами.
        theme.radius = if self.skin.icy() { px(20.) } else { self.radius_input };
        theme.radius_lg = self.radius_panel;
        if look.moving() {
            theme.motion.easing_enter = spring_easing_stops(SMOOTH);
            theme.motion.duration_normal = settle(SMOOTH);
            theme.motion.distance_short = rems(1.5);
        }
    }
}

pub fn colors(cx: &App) -> &Palette {
    Palette::get(cx)
}

// ---------------------------------------------------------------- оформления

/// Значения оформления из looks.css. None — переменную оформление не задаёт, она как у Ombor.
#[derive(Default)]
struct Spec {
    skin: Skin,
    // --color-*: бумага, панель, текст, черты, акцент (цвет оплаты и текст на нём), отметки и фокус.
    paper: Hsla,
    paper_2: Hsla,
    paper_3: Hsla,
    surface: Hsla,
    ink: Hsla,
    ink_2: Hsla,
    muted: Hsla,
    rule: Hsla,
    rule_2: Hsla,
    accent: Hsla,
    accent_ink: Hsla,
    accent_2: Hsla,
    focus: Hsla,
    tint_accent: Hsla,
    /// --tint-success, --tint-warn, --tint-error.
    tints: [Option<Hsla>; 3],
    /// --radius-panel, --radius-input.
    radius: (f32, f32),
    /// --glass-base и --glass-bg: пятна, линейный градиент, полосы.
    base: Hsla,
    glows: Vec<Glow>,
    linear: [Hsla; 3],
    stripes: Option<Hsla>,
    // Стекло (--glass-regular, --glass-thick, --glass-top-hover, --btn-bg/hover/active, --field-bg,
    // --finder-bg, --choice-on, --th-bg, --dialog-solid, --place-icon-bg).
    regular: Option<Hsla>,
    thick: Option<Hsla>,
    top_hover: Option<Hsla>,
    btn: Option<[Hsla; 3]>,
    field: Option<Hsla>,
    finder: Option<Hsla>,
    choice_on: Option<Hsla>,
    th: Option<Hsla>,
    dialog: Option<Hsla>,
    place_icon: Option<Hsla>,
    /// --row-on, --row-flash, --hits-on.
    rows: [Hsla; 3],
    primary: [Option<Shade>; 4],
    // Простой вид: --plain-panel, --plain-ring, --plain-shadow, --plain-btn, --plain-btn-border,
    // --plain-field, --plain-field-border, --plain-tab-on и --plain-tab-on-ink.
    plain_panel: Hsla,
    plain_ring: Hsla,
    plain_shadows: [Option<Shade>; 2],
    plain_btn: Hsla,
    plain_btn_border: Hsla,
    plain_field: Hsla,
    plain_field_border: Hsla,
    plain_tab: (Hsla, Hsla),
}

/// linear-gradient(160deg, from, to): середина фона — смесь на 55 %, как точка middle у Ombor.
fn two(from: Hsla, to: Hsla) -> [Hsla; 3] {
    [from, from.mix_oklab(to, 0.45), to]
}

impl Spec {
    /// Оформление в этой теме (у Ombor своего нет): родная тема или вторая поверх неё.
    fn of(skin: Skin, dark: bool) -> Option<Spec> {
        let native = Self::native(skin)?;
        Some(if dark == skin.native_dark() { native } else { native.second() })
    }

    /// Родная тема оформления по looks.css (блоки без [data-theme]).
    fn native(skin: Skin) -> Option<Spec> {
        let spec = match skin {
            Skin::Ombor => return None,
            // A · Бумага: тёплая бумага, коралловая оплата.
            Skin::Paper => Spec {
                paper: hex(0xF6F2EE),
                paper_2: hex(0xEFE9E3),
                paper_3: hex(0xE9E1DA),
                surface: hex(0xFFFFFF),
                ink: hex(0x221A16),
                ink_2: hex(0x3E332D),
                muted: hex(0x6E625B),
                rule: hex(0xE6DED7),
                rule_2: hex(0xD6CBC2),
                accent: hex(0xEC8F7A),
                accent_ink: hex(0x221A16),
                accent_2: hex(0xA8432A),
                focus: hex(0xA8432A),
                tint_accent: hex(0xFBE3DC),
                radius: (18., 12.),
                base: hex(0xF6F2EE),
                glows: vec![glow(hex(0xF7D9CC), 0., 0., 0.5, 0.6), glow(hex(0xEEDFCB), 1., 1., 0.5, 0.6)],
                linear: two(hex(0xF8F4F0), hex(0xF2ECE6)),
                rows: [hex(0xFBE6DF), hex(0xF8D3C6), hex(0xFBE6DF)],
                primary: [
                    inner(white(0.45), 0., 1., 0.),
                    drop(hex(0xD5735C), 0., 0., 0., 0.6),
                    drop(hexa(0xEC8F7A, 0.32), 0., 4., 12., 0.),
                    None,
                ],
                plain_panel: hex(0xFFFFFF),
                plain_ring: hex(0xE6DED7),
                plain_shadows: [drop(hexa(0x221A16, 0.04), 0., 1., 2., 0.), None],
                plain_btn: hex(0xFBF8F5),
                plain_btn_border: hex(0xE6DED7),
                plain_field: hex(0xFFFDFB),
                plain_field_border: hex(0xD6CBC2),
                plain_tab: (hex(0x221A16), hex(0xFFFFFF)),
                ..Spec::default()
            },
            // B · Графит: графит без оттенка, янтарная оплата.
            Skin::Graphite => Spec {
                paper: hex(0x121316),
                paper_2: hex(0x16181B),
                paper_3: hex(0x23262B),
                surface: hex(0x1B1D21),
                ink: hex(0xF1F0EC),
                ink_2: hex(0xD7D8D4),
                muted: hex(0xA3A7AE),
                rule: hex(0x2C3036),
                rule_2: hex(0x3A3F46),
                accent: hex(0xF4B64C),
                accent_ink: hex(0x1A1408),
                accent_2: hex(0xF4B64C),
                focus: hex(0xF4B64C),
                tint_accent: hex(0x3A3326),
                radius: (20., 12.),
                base: hex(0x121316),
                glows: vec![glow(hexa(0xF4B64C, 0.12), 1., 0., 0.5, 0.6), glow(hexa(0x5A6E8C, 0.2), 0., 1., 0.6, 0.7)],
                linear: two(hex(0x16181B), hex(0x101114)),
                regular: Some(hexa(0x1B1D21, 0.6)),
                thick: Some(hexa(0x1B1D21, 0.72)),
                top_hover: Some(hexa(0x32363C, 0.78)),
                btn: Some([hexa(0x2A2D33, 0.92), hexa(0x363A41, 0.96), hexa(0x23262B, 0.92)]),
                field: Some(hexa(0x0C0D0F, 0.55)),
                finder: Some(hexa(0x0C0D0F, 0.62)),
                choice_on: Some(hexa(0x3A3E46, 0.96)),
                th: Some(hex(0x1E2024)),
                dialog: Some(hexa(0x1E2024, 0.97)),
                place_icon: Some(white(0.07)),
                rows: [hexa(0xF4B64C, 0.14), hexa(0xF4B64C, 0.32), hex(0x2E2A22)],
                primary: [
                    inner(white(0.4), 0., 1., 0.),
                    drop(hex(0xC98F2E), 0., 0., 0., 0.6),
                    drop(hexa(0xF4B64C, 0.25), 0., 4., 14., 0.),
                    None,
                ],
                plain_panel: hex(0x1B1D21),
                plain_ring: hex(0x2C3036),
                plain_shadows: [drop(black(0.35), 0., 2., 10., 0.), None],
                plain_btn: hex(0x23262B),
                plain_btn_border: hex(0x3A3F46),
                plain_field: hex(0x141518),
                plain_field_border: hex(0x3A3F46),
                plain_tab: (hex(0xF1F0EC), hex(0x121316)),
                ..Spec::default()
            },
            // C · Сумерки: индиго и коралл, как стекло Ombor, но спокойнее.
            Skin::Dusk => Spec {
                paper: hex(0x0F0E1A),
                paper_2: hex(0x16152A),
                paper_3: hex(0x24223A),
                surface: hex(0x1B1A2A),
                ink: hex(0xF4F1FA),
                ink_2: hex(0xE3DEEE),
                muted: hex(0xB9B3C9),
                rule: hex(0x2B2940),
                rule_2: hex(0x3B3856),
                accent: hex(0xF29483),
                accent_ink: hex(0x1C1118),
                accent_2: hex(0xF6A595),
                focus: hex(0xF6A595),
                tint_accent: hex(0x3D2633),
                radius: (26., 16.),
                base: hex(0x0F0E1A),
                glows: vec![glow(hexa(0x3B3A8F, 0.75), 0., 0., 0.45, 0.55), glow(hexa(0xF29483, 0.32), 1., 1., 0.45, 0.55)],
                linear: [hex(0x13122A), hex(0x0F0E1A), hex(0x1A1222)],
                regular: Some(hexa(0x282640, 0.5)),
                thick: Some(hexa(0x24223A, 0.6)),
                rows: [hexa(0xF29483, 0.16), hexa(0xF29483, 0.32), hex(0x3A2A3C)],
                primary: [
                    inner(white(0.35), 0., 1., 0.),
                    drop(hex(0xD9705E), 0., 0., 0., 0.6),
                    drop(hexa(0xF29483, 0.3), 0., 4., 14., 0.),
                    None,
                ],
                plain_panel: hex(0x1B1A2A),
                plain_ring: hex(0x2B2940),
                plain_shadows: [drop(black(0.4), 0., 2., 12., 0.), None],
                plain_btn: hex(0x24223A),
                plain_btn_border: hex(0x3B3856),
                plain_field: hex(0x121122),
                plain_field_border: hex(0x3B3856),
                plain_tab: (hex(0xF4F1FA), hex(0x0F0E1A)),
                ..Spec::default()
            },
            // D · Полночь (Flat): тёмно-синее, плоское, зелёная оплата.
            Skin::Midnight => Spec {
                paper: hex(0x020617),
                paper_2: hex(0x0E1223),
                paper_3: hex(0x1E293B),
                surface: hex(0x0E1223),
                ink: hex(0xF8FAFC),
                ink_2: hex(0xCBD5E1),
                muted: hex(0x94A3B8),
                rule: hex(0x1E293B),
                rule_2: hex(0x334155),
                accent: hex(0x10B981),
                accent_ink: hex(0x000000),
                accent_2: hex(0x34D399),
                focus: hex(0xF8FAFC),
                tint_accent: hex(0x052E1F),
                tints: [Some(hex(0x052E1F)), Some(hex(0x2A2210)), Some(hex(0x2A1215))],
                radius: (14., 10.),
                base: hex(0x020617),
                glows: vec![glow(hexa(0x10B981, 0.14), 1., 0., 0.5, 0.6), glow(hexa(0x3B82F6, 0.16), 0., 1., 0.55, 0.65)],
                linear: [hex(0x020617); 3],
                regular: Some(hexa(0x0E1223, 0.6)),
                thick: Some(hexa(0x0E1223, 0.72)),
                top_hover: Some(hexa(0x1E293B, 0.8)),
                btn: Some([hexa(0x1E293B, 0.94), hex(0x273449), hex(0x1A2332)]),
                field: Some(hexa(0x1E293B, 0.7)),
                finder: Some(hexa(0x1E293B, 0.75)),
                choice_on: Some(hex(0x334155)),
                th: Some(hex(0x0E1223)),
                dialog: Some(hexa(0x0E1223, 0.97)),
                place_icon: Some(hex(0x1E293B)),
                rows: [hexa(0x10B981, 0.14), hexa(0x10B981, 0.32), hex(0x12302A)],
                primary: [drop(hex(0x0C8F63), 0., 0., 0., 0.6), None, None, None],
                // Плоско: без теней, панели отличаются только цветом.
                plain_panel: hex(0x0E1223),
                plain_ring: hex(0x141B2E),
                plain_btn: hex(0x1E293B),
                plain_btn_border: hex(0x1E293B),
                plain_field: hex(0x1E293B),
                plain_field_border: hex(0x334155),
                plain_tab: (hex(0x1E293B), hex(0xF8FAFC)),
                ..Spec::default()
            },
            // E · Мята (Soft UI): мятное, мягкие тени, янтарная оплата.
            Skin::Mint => Spec {
                paper: hex(0xECFDF5),
                paper_2: hex(0xF0F8F6),
                paper_3: hex(0xE1F2ED),
                surface: hex(0xFFFFFF),
                ink: hex(0x0F172A),
                ink_2: hex(0x334155),
                muted: hex(0x475569),
                rule: hex(0xE1F2ED),
                rule_2: hex(0xC9E7DE),
                accent: hex(0xD97706),
                accent_ink: hex(0x000000),
                accent_2: hex(0x047857),
                focus: hex(0x059669),
                tint_accent: hex(0xFEF3C7),
                tints: [Some(hex(0xD1FAE5)), None, None],
                radius: (24., 14.),
                base: hex(0xECFDF5),
                glows: vec![glow(hex(0xCFF7E3), 0., 0., 0.5, 0.6), glow(hex(0xFDE7C4), 1., 1., 0.45, 0.55)],
                linear: two(hex(0xF0FDF7), hex(0xE8FBF2)),
                rows: [hex(0xFEF3C7), hex(0xFDE7C4), hex(0xE6F7EF)],
                primary: [drop(hexa(0xD97706, 0.28), 0., 10., 24., 0.), None, None, None],
                plain_panel: hex(0xFFFFFF),
                plain_ring: hex(0xE6F4EF),
                plain_shadows: [drop(hexa(0x0F172A, 0.05), 0., 1., 2., 0.), drop(hexa(0x059669, 0.1), 0., 12., 32., 0.)],
                plain_btn: hex(0xF0F8F6),
                plain_btn_border: hex(0xF0F8F6),
                plain_field: hex(0xFFFFFF),
                plain_field_border: hex(0xC9E7DE),
                plain_tab: (hex(0xD1FAE5), hex(0x065F46)),
                ..Spec::default()
            },
            // F · Риштан: кобальт и бирюза риштанской глазури (итог продажи — look::totals).
            Skin::Rishtan => Spec {
                paper: hex(0xF4F7F7),
                paper_2: hex(0xEAF0F1),
                paper_3: hex(0xDDE6EA),
                surface: hex(0xFFFFFF),
                ink: hex(0x13233F),
                ink_2: hex(0x2C3B55),
                muted: hex(0x4A5B73),
                rule: hex(0xD5DEE5),
                rule_2: hex(0xB9C6D3),
                accent: hex(0x49C6C0),
                accent_ink: hex(0x0E2240),
                accent_2: hex(0x1B3F8F),
                focus: hex(0x1F9AA0),
                tint_accent: hex(0xDDF3F2),
                radius: (20., 14.),
                base: hex(0xF4F7F7),
                glows: vec![glow(hexa(0x49C6C0, 0.3), 1., 0., 0.45, 0.55), glow(hexa(0x1B3F8F, 0.18), 0., 1., 0.5, 0.6)],
                linear: two(hex(0xF6F9F9), hex(0xEEF3F4)),
                rows: [hex(0xE3F5F4), hex(0xC8EDEB), hex(0xE3F5F4)],
                primary: [
                    inner(white(0.45), 0., 1., 0.),
                    drop(hex(0x2FA49F), 0., 0., 0., 0.6),
                    drop(hexa(0x49C6C0, 0.3), 0., 4., 12., 0.),
                    None,
                ],
                plain_panel: hex(0xFFFFFF),
                plain_ring: hex(0xD5DEE5),
                plain_shadows: [drop(hexa(0x13233F, 0.05), 0., 1., 2., 0.), None],
                plain_btn: hex(0xFFFFFF),
                plain_btn_border: hex(0xB9C6D3),
                plain_field: hex(0xFFFFFF),
                plain_field_border: hex(0xB9C6D3),
                plain_tab: (hex(0x1B3F8F), hex(0xFFFFFF)),
                ..Spec::default()
            },
            // G · Короб: крафт-картон и белая наклейка в чёрной рамке.
            Skin::Box => Spec {
                paper: hex(0xFFFDF8),
                paper_2: hex(0xF6EEDC),
                paper_3: hex(0xEFE2C4),
                surface: hex(0xFFFDF8),
                ink: hex(0x2A211A),
                ink_2: hex(0x3F3328),
                muted: hex(0x5A4A3C),
                rule: hex(0xE4D6BF),
                rule_2: hex(0x2A211A),
                accent: hex(0x2A211A),
                accent_ink: hex(0xFFFDF8),
                accent_2: hex(0xA3271F),
                focus: hex(0x2A211A),
                tint_accent: hex(0xEFE2C4),
                radius: (10., 6.),
                base: hex(0xD3B88E),
                linear: [hex(0xD3B88E); 3],
                stripes: Some(hexa(0x3C2814, 0.05)),
                rows: [hex(0xF6EEDC), hex(0xEFE2C4), hex(0xF6EEDC)],
                primary: [drop(hex(0x2A211A), 0., 0., 0., 1.), None, None, None],
                plain_panel: hex(0xFFFDF8),
                plain_ring: hex(0x2A211A),
                plain_shadows: [drop(hex(0x2A211A), 0., 0., 0., 1.), drop(hexa(0x2A211A, 0.2), 4., 4., 0., 0.)],
                plain_btn: hex(0xFFFFFF),
                plain_btn_border: hex(0x2A211A),
                plain_field: hex(0xFFFFFF),
                plain_field_border: hex(0x2A211A),
                plain_tab: (hex(0x2A211A), hex(0xFFFDF8)),
                ..Spec::default()
            },
            // H · Лёд (Liquid Glass): светлое стекло над пастельным фоном, капсулы.
            Skin::Ice => Spec {
                paper: hex(0xEEF1F5),
                paper_2: hex(0xF3F5F8),
                paper_3: hex(0xE6EAF0),
                surface: hex(0xFFFFFF),
                ink: hex(0x1C2330),
                ink_2: hex(0x3A4354),
                muted: hex(0x4A5366),
                rule: hex(0xDDE2EA),
                rule_2: hex(0xC9D0DB),
                accent: hex(0xFF9476),
                accent_ink: hex(0x1C1210),
                accent_2: hex(0x2F6BFF),
                focus: hex(0x2F6BFF),
                tint_accent: hex(0xFFE4DA),
                radius: (32., 999.),
                base: hex(0xEEF1F5),
                glows: vec![
                    glow(hexa(0xFF9476, 0.45), 0.85, 0.25, 0.4, 0.45),
                    glow(hexa(0x9CC0FF, 0.5), 0.4, 1.05, 0.45, 0.4),
                    glow(hexa(0xB9EBD6, 0.65), 0., 0., 0.4, 0.4),
                ],
                linear: [hex(0xEEF1F5); 3],
                regular: Some(white(0.55)),
                thick: Some(white(0.5)),
                rows: [hex(0xFFE9E1), hex(0xFFD9CC), hex(0xFFEDE6)],
                primary: [inner(white(0.7), 0., 1., 0.), drop(hexa(0xFF785A, 0.35), 0., 12., 30., 0.), None, None],
                plain_panel: hex(0xFFFFFF),
                plain_ring: hex(0xE3E7EE),
                plain_shadows: [drop(hexa(0x1C2330, 0.08), 0., 8., 30., 0.), None],
                plain_btn: hex(0xFFFFFF),
                plain_btn_border: hex(0xDDE2EA),
                plain_field: hex(0xFFFFFF),
                plain_field_border: hex(0xC9D0DB),
                plain_tab: (hex(0x1C2330), hex(0xFFFFFF)),
                ..Spec::default()
            },
            // I · Деловая (по мотивам bito.uz): белые карточки, синий #084ED9 (сумма — look::totals).
            Skin::Business => Spec {
                paper: hex(0xF8F9FB),
                paper_2: hex(0xF3F4F6),
                paper_3: hex(0xE5E7EB),
                surface: hex(0xFFFFFF),
                ink: hex(0x111827),
                ink_2: hex(0x1F2937),
                muted: hex(0x4B5563),
                rule: hex(0xE5E7EB),
                rule_2: hex(0xD1D5DB),
                accent: hex(0x084ED9),
                accent_ink: hex(0xFFFFFF),
                accent_2: hex(0x084ED9),
                focus: hex(0x084ED9),
                tint_accent: hex(0xE5EEFF),
                radius: (20., 12.),
                base: hex(0xF8F9FB),
                glows: vec![glow(hexa(0x084ED9, 0.12), 1., 0., 0.5, 0.6), glow(hexa(0x5B2EE8, 0.08), 0., 1., 0.5, 0.6)],
                linear: [hex(0xF8F9FB); 3],
                rows: [hex(0xEEF4FF), hex(0xDCE7FF), hex(0xEEF4FF)],
                primary: [drop(hexa(0x084ED9, 0.28), 0., 10., 24., 0.), None, None, None],
                plain_panel: hex(0xFFFFFF),
                plain_ring: hex(0xE5E7EB),
                plain_shadows: [drop(hexa(0x111827, 0.05), 0., 6., 24., 0.), None],
                plain_btn: hex(0xFFFFFF),
                plain_btn_border: hex(0xE5E7EB),
                plain_field: hex(0xF8F9FB),
                plain_field_border: hex(0xD1D5DB),
                plain_tab: (hex(0xF3F4F6), hex(0x111827)),
                ..Spec::default()
            },
            // J · Лента: серо-зелёный фон, тёмная бирюза, шафран оплаты; лента чека — белая бумага (look::tape).
            Skin::Tape => Spec {
                paper: hex(0xE8EDEB),
                paper_2: hex(0xDFE6E3),
                paper_3: hex(0xD3DCD9),
                surface: hex(0xFFFFFF),
                ink: hex(0x10201F),
                ink_2: hex(0x24403D),
                muted: hex(0x4E5F5D),
                rule: hex(0xD6DFDC),
                rule_2: hex(0xB9C9C5),
                accent: hex(0xF5A524),
                accent_ink: hex(0x10201F),
                accent_2: hex(0x0D4D4A),
                focus: hex(0x0D4D4A),
                tint_accent: hex(0xFFF1D6),
                radius: (24., 14.),
                base: hex(0xE8EDEB),
                glows: vec![glow(hexa(0xF5A524, 0.14), 1., 0., 0.5, 0.6), glow(hexa(0x0D4D4A, 0.12), 0., 1., 0.55, 0.65)],
                linear: two(hex(0xEBF0EE), hex(0xE4EAE7)),
                rows: [hex(0xFFF1D6), hex(0xFDE3AE), hex(0xFFF1D6)],
                primary: [drop(hexa(0xF5A524, 0.3), 0., 10., 24., 0.), None, None, None],
                plain_panel: hex(0xFFFFFF),
                plain_ring: hex(0xD6DFDC),
                plain_shadows: [drop(hexa(0x10201F, 0.06), 0., 2., 10., 0.), None],
                plain_btn: hex(0xFFFFFF),
                plain_btn_border: hex(0xB9C9C5),
                plain_field: hex(0xFFFFFF),
                plain_field_border: hex(0xB9C9C5),
                plain_tab: (hex(0xFFFFFF), hex(0x0D4D4A)),
                ..Spec::default()
            },
            // K · Витрина: оливково-серый фон, пастельные плитки по категориям (look::tile), оливковая
            // оплата, тёмный док (look::dock).
            Skin::Showcase => Spec {
                paper: hex(0xF1F3ED),
                paper_2: hex(0xE8ECE2),
                paper_3: hex(0xDDE3D4),
                surface: hex(0xFFFFFF),
                ink: hex(0x1E2219),
                ink_2: hex(0x343A2D),
                muted: hex(0x555C50),
                rule: hex(0xE3E7DC),
                rule_2: hex(0xC9CFC0),
                accent: hex(0x3D5A1E),
                accent_ink: hex(0xFFFFFF),
                accent_2: hex(0x3D5A1E),
                focus: hex(0x3D5A1E),
                tint_accent: hex(0xE6EFD9),
                radius: (24., 14.),
                base: hex(0xF1F3ED),
                glows: vec![glow(hexa(0xF2774F, 0.1), 1., 0., 0.5, 0.6), glow(hexa(0x3D5A1E, 0.1), 0., 1., 0.55, 0.65)],
                linear: [hex(0xF1F3ED); 3],
                rows: [hex(0xFFF0E9), hex(0xFBD5C6), hex(0xE6EFD9)],
                primary: [drop(hexa(0x1E2219, 0.22), 0., 10., 24., 0.), None, None, None],
                plain_panel: hex(0xFFFFFF),
                plain_ring: hex(0xE3E7DC),
                plain_shadows: [drop(hexa(0x1E2219, 0.05), 0., 2., 10., 0.), None],
                plain_btn: hex(0xF1F3ED),
                plain_btn_border: hex(0xE3E7DC),
                plain_field: hex(0xFFFFFF),
                plain_field_border: hex(0xC9CFC0),
                plain_tab: (hex(0xF2774F), hex(0x1E2219)),
                ..Spec::default()
            },
            // L · Ледяная витрина: цвета Льда, плитки — стекло цвета категории (look::tile).
            Skin::IceShowcase => return Self::native(Skin::Ice).map(|ice| Spec { skin, ..ice }),
        };
        Some(Spec { skin, ..spec })
    }

    /// Вторая тема оформления («Вторая тема каждого оформления» в looks.css): тёмная у светлых,
    /// светлая у тёмных. Блок с [data-theme] переопределяет часть переменных родного блока, остальное
    /// (скругления, шрифты, чаще всего --primary-shadow) остаётся родным, а чего не задаёт ни один —
    /// как у Ombor этой темы: у тёмных ободок, тени и мелочи стекла из тёмной темы.
    fn second(self) -> Spec {
        match self.skin {
            Skin::Ombor => self,
            // A · Бумага, тёмная: тёплый коричневый сумрак, та же коралловая оплата.
            Skin::Paper => Spec {
                paper: hex(0x1A1614),
                paper_2: hex(0x211C19),
                paper_3: hex(0x2D2622),
                surface: hex(0x241F1C),
                ink: hex(0xF3ECE7),
                ink_2: hex(0xDCD2CB),
                muted: hex(0xB3A59C),
                rule: hex(0x352D28),
                rule_2: hex(0x4A3F38),
                accent: hex(0xEC8F7A),
                accent_ink: hex(0x221A16),
                accent_2: hex(0xF2A48F),
                focus: hex(0xF2A48F),
                tint_accent: hex(0x3E2A24),
                base: hex(0x1A1614),
                glows: vec![glow(hexa(0xEC8F7A, 0.16), 0., 0., 0.5, 0.6), glow(hexa(0xC8A06E, 0.12), 1., 1., 0.5, 0.6)],
                linear: two(hex(0x1D1816), hex(0x161210)),
                regular: Some(hexa(0x241F1C, 0.6)),
                thick: Some(hexa(0x241F1C, 0.72)),
                top_hover: Some(hexa(0x3C342F, 0.78)),
                btn: Some([hexa(0x322B27, 0.92), hexa(0x3E3631, 0.96), hexa(0x2A2420, 0.92)]),
                field: Some(hexa(0x120F0D, 0.55)),
                finder: Some(hexa(0x120F0D, 0.62)),
                choice_on: Some(hexa(0x423934, 0.96)),
                th: Some(hex(0x241F1C)),
                dialog: Some(hexa(0x241F1C, 0.97)),
                place_icon: Some(white(0.07)),
                rows: [hexa(0xEC8F7A, 0.16), hexa(0xEC8F7A, 0.32), hex(0x3A2A24)],
                plain_panel: hex(0x241F1C),
                plain_ring: hex(0x352D28),
                plain_shadows: [drop(black(0.35), 0., 2., 10., 0.), None],
                plain_btn: hex(0x2D2622),
                plain_btn_border: hex(0x4A3F38),
                plain_field: hex(0x1A1614),
                plain_field_border: hex(0x4A3F38),
                plain_tab: (hex(0xF3ECE7), hex(0x1A1614)),
                ..self
            },
            // B · Графит, светлая: нейтральный светло-серый без оттенка, янтарная оплата.
            Skin::Graphite => Spec {
                paper: hex(0xF4F4F2),
                paper_2: hex(0xECECE9),
                paper_3: hex(0xE2E2DE),
                surface: hex(0xFFFFFF),
                ink: hex(0x16181B),
                ink_2: hex(0x2C2F34),
                muted: hex(0x5F646B),
                rule: hex(0xE2E2DE),
                rule_2: hex(0xCFCFCA),
                accent: hex(0xF4B64C),
                accent_ink: hex(0x1A1408),
                accent_2: hex(0x8F6210),
                focus: hex(0x8F6210),
                tint_accent: hex(0xFBEBC8),
                base: hex(0xF4F4F2),
                glows: vec![glow(hexa(0xF4B64C, 0.2), 1., 0., 0.5, 0.6), glow(hexa(0x5A6E8C, 0.14), 0., 1., 0.6, 0.7)],
                linear: two(hex(0xF6F6F4), hex(0xEEEEEB)),
                th: Some(hex(0xFBFBFA)),
                rows: [hex(0xFBEBC8), hex(0xF8DDA0), hex(0xFBEFD5)],
                plain_panel: hex(0xFFFFFF),
                plain_ring: hex(0xE2E2DE),
                plain_shadows: [drop(black(0.06), 0., 2., 10., 0.), None],
                plain_btn: hex(0xFFFFFF),
                plain_btn_border: hex(0xCFCFCA),
                plain_field: hex(0xFFFFFF),
                plain_field_border: hex(0xCFCFCA),
                plain_tab: (hex(0x16181B), hex(0xFFFFFF)),
                ..self.light_glass()
            },
            // C · Сумерки, светлая: лавандовый день, индиго и коралл.
            Skin::Dusk => Spec {
                paper: hex(0xF4F2FA),
                paper_2: hex(0xECE9F5),
                paper_3: hex(0xE2DEEF),
                surface: hex(0xFFFFFF),
                ink: hex(0x1E1B33),
                ink_2: hex(0x36325A),
                muted: hex(0x5D587A),
                rule: hex(0xE2DEEF),
                rule_2: hex(0xCFC9E3),
                accent: hex(0xF29483),
                accent_ink: hex(0x1C1118),
                accent_2: hex(0x4B47B8),
                focus: hex(0x4B47B8),
                tint_accent: hex(0xFCE3DD),
                base: hex(0xF4F2FA),
                glows: vec![glow(hexa(0x6E6CDC, 0.28), 0., 0., 0.45, 0.55), glow(hexa(0xF29483, 0.26), 1., 1., 0.45, 0.55)],
                linear: two(hex(0xF6F4FB), hex(0xF0EDF8)),
                th: Some(hex(0xFBFAFD)),
                rows: [hex(0xFCE6E0), hex(0xF9D3CA), hex(0xFCEAE5)],
                plain_panel: hex(0xFFFFFF),
                plain_ring: hex(0xE2DEEF),
                plain_shadows: [drop(hexa(0x1E1B33, 0.06), 0., 2., 10., 0.), None],
                plain_btn: hex(0xFFFFFF),
                plain_btn_border: hex(0xCFC9E3),
                plain_field: hex(0xFFFFFF),
                plain_field_border: hex(0xCFC9E3),
                plain_tab: (hex(0x1E1B33), hex(0xFFFFFF)),
                ..self.light_glass()
            },
            // D · Полночь, светлая: та же плоская сетка, светлый сланец и зелёная оплата.
            Skin::Midnight => Spec {
                paper: hex(0xF8FAFC),
                paper_2: hex(0xF1F5F9),
                paper_3: hex(0xE2E8F0),
                surface: hex(0xFFFFFF),
                ink: hex(0x0F172A),
                ink_2: hex(0x334155),
                muted: hex(0x475569),
                rule: hex(0xE2E8F0),
                rule_2: hex(0xCBD5E1),
                accent: hex(0x10B981),
                accent_ink: hex(0x000000),
                accent_2: hex(0x047857),
                focus: hex(0x0F172A),
                tint_accent: hex(0xD1FAE5),
                tints: [Some(hex(0xD1FAE5)), Some(hex(0xFEF3C7)), Some(hex(0xFEE2E2))],
                base: hex(0xF8FAFC),
                glows: vec![glow(hexa(0x10B981, 0.12), 1., 0., 0.5, 0.6), glow(hexa(0x3B82F6, 0.12), 0., 1., 0.55, 0.65)],
                linear: [hex(0xF8FAFC); 3],
                place_icon: Some(hex(0xF1F5F9)),
                th: Some(hex(0xFFFFFF)),
                rows: [hex(0xD1FAE5), hex(0xA7F3D0), hex(0xECFDF5)],
                // Плоско и в светлой: у панелей простого вида только рамка.
                plain_panel: hex(0xFFFFFF),
                plain_ring: hex(0xE2E8F0),
                plain_shadows: [None, None],
                plain_btn: hex(0xF1F5F9),
                plain_btn_border: hex(0xF1F5F9),
                plain_field: hex(0xF1F5F9),
                plain_field_border: hex(0xCBD5E1),
                plain_tab: (hex(0x0F172A), hex(0xFFFFFF)),
                ..self.light_glass()
            },
            // E · Мята, тёмная: глубокая зелень, янтарная оплата.
            Skin::Mint => Spec {
                paper: hex(0x0B1A16),
                paper_2: hex(0x0F221D),
                paper_3: hex(0x183129),
                surface: hex(0x12271F),
                ink: hex(0xE8F5EF),
                ink_2: hex(0xC9E2D8),
                muted: hex(0x9DB9AE),
                rule: hex(0x1D3A31),
                rule_2: hex(0x2A5044),
                accent: hex(0xF59E0B),
                accent_ink: hex(0x000000),
                accent_2: hex(0x34D399),
                focus: hex(0x34D399),
                tint_accent: hex(0x3A2A0B),
                tints: [Some(hex(0x0F3B2A)), None, None],
                base: hex(0x0B1A16),
                glows: vec![glow(hexa(0x10B981, 0.2), 0., 0., 0.5, 0.6), glow(hexa(0xF59E0B, 0.12), 1., 1., 0.45, 0.55)],
                linear: two(hex(0x0D1F1A), hex(0x091512)),
                regular: Some(hexa(0x12271F, 0.6)),
                thick: Some(hexa(0x12271F, 0.72)),
                top_hover: Some(hexa(0x244438, 0.8)),
                btn: Some([hexa(0x1C372D, 0.92), hexa(0x244438, 0.96), hexa(0x162D25, 0.92)]),
                field: Some(hexa(0x050F0C, 0.55)),
                finder: Some(hexa(0x050F0C, 0.62)),
                choice_on: Some(hexa(0x284B3E, 0.96)),
                th: Some(hex(0x12271F)),
                dialog: Some(hexa(0x12271F, 0.97)),
                place_icon: Some(white(0.07)),
                rows: [hexa(0xF59E0B, 0.14), hexa(0xF59E0B, 0.3), hex(0x1E3A2F)],
                primary: [drop(hexa(0xF59E0B, 0.22), 0., 10., 24., 0.), None, None, None],
                plain_panel: hex(0x12271F),
                plain_ring: hex(0x1D3A31),
                plain_shadows: [drop(black(0.35), 0., 2., 12., 0.), None],
                plain_btn: hex(0x183129),
                plain_btn_border: hex(0x2A5044),
                plain_field: hex(0x0B1A16),
                plain_field_border: hex(0x2A5044),
                plain_tab: (hex(0xD1FAE5), hex(0x065F46)),
                ..self
            },
            // F · Риштан, тёмная: ночной кобальт, бирюза оплаты; панель итога остаётся кобальтовой (look::totals).
            Skin::Rishtan => Spec {
                paper: hex(0x0B1530),
                paper_2: hex(0x0F1C3D),
                paper_3: hex(0x1A2A52),
                surface: hex(0x12204A),
                ink: hex(0xEEF3FB),
                ink_2: hex(0xD3DCEE),
                muted: hex(0xA7B6D3),
                rule: hex(0x1F3060),
                rule_2: hex(0x2E4580),
                accent: hex(0x49C6C0),
                accent_ink: hex(0x0E2240),
                accent_2: hex(0x8FB0F5),
                focus: hex(0x49C6C0),
                tint_accent: hex(0x123B44),
                base: hex(0x0B1530),
                glows: vec![glow(hexa(0x49C6C0, 0.18), 1., 0., 0.45, 0.55), glow(hexa(0x1B3F8F, 0.5), 0., 1., 0.5, 0.6)],
                linear: two(hex(0x0D1936), hex(0x09122A)),
                regular: Some(hexa(0x12204A, 0.6)),
                thick: Some(hexa(0x12204A, 0.72)),
                top_hover: Some(hexa(0x24386E, 0.8)),
                btn: Some([hexa(0x1E2E5C, 0.92), hexa(0x283A6E, 0.96), hexa(0x18264E, 0.92)]),
                field: Some(hexa(0x060C1E, 0.55)),
                finder: Some(hexa(0x060C1E, 0.62)),
                choice_on: Some(hexa(0x2E4580, 0.96)),
                th: Some(hex(0x12204A)),
                dialog: Some(hexa(0x12204A, 0.97)),
                place_icon: Some(white(0.07)),
                rows: [hexa(0x49C6C0, 0.16), hexa(0x49C6C0, 0.32), hex(0x163A55)],
                plain_panel: hex(0x12204A),
                plain_ring: hex(0x1F3060),
                plain_shadows: [drop(black(0.35), 0., 2., 12., 0.), None],
                plain_btn: hex(0x1A2A52),
                plain_btn_border: hex(0x2E4580),
                plain_field: hex(0x0B1530),
                plain_field_border: hex(0x2E4580),
                plain_tab: (hex(0x49C6C0), hex(0x0E2240)),
                ..self
            },
            // G · Короб, тёмная: тёмный картон, наклейки тёмные в светлой рамке, оплата светлая.
            Skin::Box => Spec {
                paper: hex(0x1F1913),
                paper_2: hex(0x2A2219),
                paper_3: hex(0x3A2F23),
                surface: hex(0x1F1913),
                ink: hex(0xF4EAD9),
                ink_2: hex(0xE0D2BC),
                muted: hex(0xBFAE95),
                rule: hex(0x3A2F23),
                rule_2: hex(0xF4EAD9),
                accent: hex(0xF4EAD9),
                accent_ink: hex(0x1F1913),
                accent_2: hex(0xF28B6C),
                focus: hex(0xF4EAD9),
                tint_accent: hex(0x3A2F23),
                base: hex(0x2A2118),
                linear: [hex(0x2A2118); 3],
                stripes: Some(black(0.16)),
                regular: Some(hexa(0x1F1913, 0.62)),
                thick: Some(hexa(0x1F1913, 0.74)),
                top_hover: Some(hexa(0x3A2F23, 0.8)),
                btn: Some([hexa(0x2A2219, 0.92), hexa(0x3A2F23, 0.96), hexa(0x231C14, 0.92)]),
                field: Some(hexa(0x14100C, 0.6)),
                finder: Some(hexa(0x14100C, 0.66)),
                choice_on: Some(hexa(0x423628, 0.96)),
                th: Some(hex(0x1F1913)),
                dialog: Some(hexa(0x1F1913, 0.97)),
                place_icon: Some(white(0.07)),
                rows: [hexa(0xF4EAD9, 0.1), hexa(0xF4EAD9, 0.2), hex(0x3A2F23)],
                primary: [drop(hex(0xF4EAD9), 0., 0., 0., 1.), None, None, None],
                plain_panel: hex(0x1F1913),
                plain_ring: hex(0xF4EAD9),
                plain_shadows: [drop(hex(0xF4EAD9), 0., 0., 0., 1.), drop(black(0.35), 4., 4., 0., 0.)],
                plain_btn: hex(0x2A2219),
                plain_btn_border: hex(0xF4EAD9),
                plain_field: hex(0x2A2219),
                plain_field_border: hex(0xF4EAD9),
                plain_tab: (hex(0xF4EAD9), hex(0x1F1913)),
                ..self
            },
            // H · Лёд и L · Ледяная витрина, тёмная: ночное стекло над приглушёнными пятнами,
            // коралловая капсула оплаты.
            Skin::Ice | Skin::IceShowcase => Spec {
                paper: hex(0x0E1320),
                paper_2: hex(0x141A2A),
                paper_3: hex(0x1F2740),
                surface: hex(0x182033),
                ink: hex(0xEEF2F8),
                ink_2: hex(0xD2D9E6),
                muted: hex(0xA3AEC2),
                rule: hex(0x232C42),
                rule_2: hex(0x33405E),
                accent: hex(0xFF9476),
                accent_ink: hex(0x1C1210),
                accent_2: hex(0x7FA6FF),
                focus: hex(0x7FA6FF),
                tint_accent: hex(0x3B2622),
                base: hex(0x0E1320),
                glows: vec![
                    glow(hexa(0xFF9476, 0.22), 0.85, 0.25, 0.4, 0.45),
                    glow(hexa(0x5A82E6, 0.3), 0.4, 1.05, 0.45, 0.4),
                    glow(hexa(0x50B496, 0.2), 0., 0., 0.4, 0.4),
                ],
                linear: [hex(0x0E1320); 3],
                regular: Some(hexa(0x182033, 0.5)),
                thick: Some(hexa(0x182033, 0.46)),
                top_hover: Some(hexa(0x2D3854, 0.75)),
                btn: Some([hexa(0x28324B, 0.85), hexa(0x34405E, 0.92), hexa(0x20283E, 0.88)]),
                field: Some(hexa(0x0A0E18, 0.5)),
                finder: Some(hexa(0x0A0E18, 0.58)),
                choice_on: Some(hexa(0x3C4864, 0.92)),
                th: Some(hex(0x182033)),
                dialog: Some(hexa(0x182033, 0.97)),
                place_icon: Some(white(0.07)),
                rows: [hexa(0xFF9476, 0.16), hexa(0xFF9476, 0.32), hex(0x3A2A2C)],
                primary: [inner(white(0.5), 0., 1., 0.), drop(hexa(0xFF785A, 0.3), 0., 12., 30., 0.), None, None],
                plain_panel: hex(0x182033),
                plain_ring: hex(0x232C42),
                plain_shadows: [drop(black(0.35), 0., 8., 30., 0.), None],
                plain_btn: hex(0x1F2740),
                plain_btn_border: hex(0x33405E),
                plain_field: hex(0x0E1320),
                plain_field_border: hex(0x33405E),
                plain_tab: (hex(0xEEF2F8), hex(0x0E1320)),
                ..self
            },
            // I · Деловая, тёмная: ночной синий, белые цифры, синяя оплата (сумма — look::totals).
            Skin::Business => Spec {
                paper: hex(0x0B1220),
                paper_2: hex(0x0F172A),
                paper_3: hex(0x1E293B),
                surface: hex(0x111827),
                ink: hex(0xF3F4F6),
                ink_2: hex(0xE5E7EB),
                muted: hex(0x9CA3AF),
                rule: hex(0x1F2937),
                rule_2: hex(0x374151),
                accent: hex(0x2563EB),
                accent_ink: hex(0xFFFFFF),
                accent_2: hex(0x60A5FA),
                focus: hex(0x60A5FA),
                tint_accent: hex(0x172554),
                base: hex(0x0B1220),
                glows: vec![glow(hexa(0x2563EB, 0.22), 1., 0., 0.5, 0.6), glow(hexa(0x5B2EE8, 0.15), 0., 1., 0.5, 0.6)],
                linear: [hex(0x0B1220); 3],
                regular: Some(hexa(0x111827, 0.6)),
                thick: Some(hexa(0x111827, 0.72)),
                top_hover: Some(hexa(0x1F2937, 0.8)),
                btn: Some([hexa(0x1F2937, 0.92), hex(0x374151), hex(0x1F2937)]),
                field: Some(hexa(0x030712, 0.55)),
                finder: Some(hexa(0x030712, 0.62)),
                choice_on: Some(hex(0x374151)),
                th: Some(hex(0x111827)),
                dialog: Some(hexa(0x111827, 0.97)),
                place_icon: Some(white(0.07)),
                rows: [hexa(0x2563EB, 0.18), hexa(0x2563EB, 0.35), hex(0x1E2A4A)],
                primary: [drop(hexa(0x2563EB, 0.3), 0., 10., 24., 0.), None, None, None],
                plain_panel: hex(0x111827),
                plain_ring: hex(0x1F2937),
                plain_shadows: [drop(black(0.35), 0., 6., 24., 0.), None],
                plain_btn: hex(0x1F2937),
                plain_btn_border: hex(0x374151),
                plain_field: hex(0x0B1220),
                plain_field_border: hex(0x374151),
                plain_tab: (hex(0x1F2937), hex(0xF3F4F6)),
                ..self
            },
            // J · Лента, тёмная: ночная бирюза, лента чека остаётся светлой бумагой.
            Skin::Tape => Spec {
                paper: hex(0x0B1615),
                paper_2: hex(0x0F1E1C),
                paper_3: hex(0x183230),
                surface: hex(0x122624),
                ink: hex(0xE7F1EE),
                ink_2: hex(0xC9DDD8),
                muted: hex(0x9CB5B0),
                rule: hex(0x1E3A37),
                rule_2: hex(0x2C524E),
                accent: hex(0xF5A524),
                accent_ink: hex(0x10201F),
                accent_2: hex(0x14706B),
                focus: hex(0x5FC9BF),
                tint_accent: hex(0x3A2C0E),
                base: hex(0x0B1615),
                glows: vec![glow(hexa(0xF5A524, 0.1), 1., 0., 0.5, 0.6), glow(hexa(0x14706B, 0.25), 0., 1., 0.55, 0.65)],
                linear: two(hex(0x0D1A19), hex(0x091312)),
                regular: Some(hexa(0x122624, 0.6)),
                thick: Some(hexa(0x122624, 0.72)),
                top_hover: Some(hexa(0x1E3C39, 0.8)),
                btn: Some([hexa(0x1C3835, 0.92), hexa(0x244642, 0.96), hexa(0x162E2B, 0.92)]),
                field: Some(hexa(0x050C0B, 0.55)),
                finder: Some(hexa(0x050C0B, 0.62)),
                choice_on: Some(hexa(0x284E4A, 0.96)),
                th: Some(hex(0x122624)),
                dialog: Some(hexa(0x122624, 0.97)),
                place_icon: Some(white(0.07)),
                rows: [hexa(0xF5A524, 0.14), hexa(0xF5A524, 0.3), hex(0x1E3A37)],
                plain_panel: hex(0x122624),
                plain_ring: hex(0x1E3A37),
                plain_shadows: [drop(black(0.35), 0., 2., 12., 0.), None],
                plain_btn: hex(0x183230),
                plain_btn_border: hex(0x2C524E),
                plain_field: hex(0x0B1615),
                plain_field_border: hex(0x2C524E),
                plain_tab: (hex(0xE7F1EE), hex(0x0B1615)),
                ..self
            },
            // K · Витрина, тёмная: ночная олива, плитки темнее, светло-зелёная оплата.
            Skin::Showcase => Spec {
                paper: hex(0x14170F),
                paper_2: hex(0x1A1E14),
                paper_3: hex(0x262B1E),
                surface: hex(0x1F241A),
                ink: hex(0xEEF0EA),
                ink_2: hex(0xD6DBCC),
                muted: hex(0xA9B09F),
                rule: hex(0x2C3324),
                rule_2: hex(0x3D4632),
                accent: hex(0x9BC26A),
                accent_ink: hex(0x11140D),
                accent_2: hex(0x9BC26A),
                focus: hex(0x9BC26A),
                tint_accent: hex(0x2E3A1F),
                base: hex(0x14170F),
                glows: vec![glow(hexa(0xF2774F, 0.08), 1., 0., 0.5, 0.6), glow(hexa(0x9BC26A, 0.1), 0., 1., 0.55, 0.65)],
                linear: [hex(0x14170F); 3],
                regular: Some(hexa(0x1F241A, 0.6)),
                thick: Some(hexa(0x1F241A, 0.72)),
                top_hover: Some(hexa(0x323A2A, 0.8)),
                btn: Some([hexa(0x2C3324, 0.92), hexa(0x38402E, 0.96), hexa(0x242A1E, 0.92)]),
                field: Some(hexa(0x0A0C08, 0.55)),
                finder: Some(hexa(0x0A0C08, 0.62)),
                choice_on: Some(hexa(0x3D4632, 0.96)),
                th: Some(hex(0x1F241A)),
                dialog: Some(hexa(0x1F241A, 0.97)),
                place_icon: Some(white(0.07)),
                rows: [hexa(0xF2774F, 0.16), hexa(0xF2774F, 0.3), hex(0x2E3A1F)],
                plain_panel: hex(0x1F241A),
                plain_ring: hex(0x2C3324),
                plain_shadows: [drop(black(0.35), 0., 2., 12., 0.), None],
                plain_btn: hex(0x262B1E),
                plain_btn_border: hex(0x3D4632),
                plain_field: hex(0x14170F),
                plain_field_border: hex(0x3D4632),
                ..self
            },
        }
    }

    /// Стекло светлой темы, как у Ombor (.glass в glass.css): светлые варианты тёмных оформлений
    /// задают --glass-regular, --btn-bg, --field-bg и прочие теми же значениями, что и светлая тема.
    fn light_glass(self) -> Spec {
        Spec {
            regular: None,
            thick: None,
            top_hover: None,
            btn: None,
            field: None,
            finder: None,
            choice_on: None,
            dialog: None,
            place_icon: None,
            ..self
        }
    }
}

/// Панель итогов продажи (#totals в looks.css): цвета панели, кобальтовая ли она (Риштан, в обеих
/// темах: белый текст, кнопки с белой рамкой, полоса розеток сверху) и подложка суммы к оплате (Деловая).
pub struct Totals {
    pub palette: Palette,
    pub cobalt: bool,
    /// Подложка и цвет суммы к оплате.
    pub due: Option<(Hsla, Hsla)>,
}

pub fn totals(p: &Palette) -> Totals {
    match p.skin {
        Skin::Rishtan => {
            let mut t = *p;
            let cobalt = hex(0x1B3F8F);
            t.ink = white(1.);
            t.ink_2 = hex(0xE8EEFA);
            t.muted = hex(0xC9D6F2);
            t.rule = white(0.22);
            t.rule_2 = white(0.45);
            // --panel-fill со стеклом, --plain-panel и --plain-ring без него.
            t.thick = if p.glass { cobalt.opacity(0.9) } else { cobalt };
            t.plain_ring = cobalt;
            t.btn = white(0.1);
            t.btn_hover = white(0.18);
            t.btn_active = white(0.06);
            t.btn_border = white(0.45);
            Totals { palette: t, cobalt: true, due: None }
        }
        // В тёмной теме подложка тёмно-синяя, текст светло-голубой.
        Skin::Business => {
            let due = if p.dark { (hex(0x172554), hex(0xDBEAFE)) } else { (hex(0xE5EEFF), hex(0x0B2A6B)) };
            Totals { palette: *p, cobalt: false, due: Some(due) }
        }
        _ => Totals { palette: *p, cobalt: false, due: None },
    }
}

/// Меню колонкой слева (Графит, Лента): фон колонки, подписи, название сверху, выбранная вкладка
/// (--rail-* в looks.css; у Графита их нет — тогда подписи --color-ink-2, выбранная — акцент на
/// --color-paper-3, название — цвет текста).
pub struct Rail {
    pub bg: Hsla,
    pub ink: Hsla,
    pub brand: Hsla,
    pub on: Hsla,
    pub on_bg: Hsla,
}

pub fn rail(p: &Palette) -> Rail {
    match (p.skin, p.dark) {
        (Skin::Tape, false) => {
            Rail { bg: hex(0x0D4D4A), ink: hex(0xCFE3DF), brand: white(1.), on: white(1.), on_bg: white(0.14) }
        }
        (Skin::Tape, true) => Rail { bg: hex(0x061110), ink: hex(0x9CB5B0), brand: white(1.), on: white(1.), on_bg: white(0.1) },
        (_, dark) => {
            Rail { bg: hex(if dark { 0x0C0D0F } else { 0xE7E7E4 }), ink: p.ink_2, brand: p.ink, on: p.accent, on_bg: p.paper_3 }
        }
    }
}

/// Лента чека у «Ленты» (--tape-* в looks.css): белая бумага (в тёмной теме — тёплая), тёмный текст,
/// пунктир, выбранная строка.
pub struct Tape {
    pub bg: Hsla,
    pub ink: Hsla,
    pub muted: Hsla,
    pub rule: Hsla,
    pub on: Hsla,
}

pub fn tape(p: &Palette) -> Tape {
    let (bg, on) = if p.dark { (0xEDE9E0, 0xF7E2B3) } else { (0xFFFFFF, 0xFFF1D6) };
    Tape { bg: hex(bg), ink: hex(0x1B1F1E), muted: hex(0x4E5A57), rule: hex(0xBFCBC7), on: hex(on) }
}

/// Тёмный «док» меню у «Витрины» (--dock-* в looks.css).
pub struct Dock {
    pub bg: Hsla,
    pub ink: Hsla,
    pub on: Hsla,
    pub on_ink: Hsla,
}

pub fn dock(p: &Palette) -> Dock {
    let (bg, ink) = if p.dark { (0x0B0D08, 0xC9CFC0) } else { (0x1E2219, 0xE7EBE0) };
    Dock { bg: hex(bg), ink: hex(ink), on: hex(0xF2774F), on_ink: hex(0x1E2219) }
}

/// Цвет плитки товара и точки категории витрины (--tint-0…4, --dot-0…4): по месту категории в
/// списке, а не по номеру. В светлой теме плитки пастельные (у Ледяной витрины — полупрозрачное стекло
/// цвета категории); в тёмной пастель мутнеет, поэтому плитки нейтральные (--tile-base), а цвет
/// категории — полоска сверху (look::tile_shadows) и точка у категорий, ярче, чем в светлой.
pub fn tile(p: &Palette, place: usize) -> (Hsla, Hsla) {
    let ix = place % 5;
    if p.dark {
        let base = if p.skin.icy() { white(0.06) } else { hex(0x20251B) };
        return (base, hex([0xF2B84B, 0x5AB0E6, 0xE9825A, 0xA48BF0, 0x7CC25A][ix]));
    }
    let fill = if p.skin.icy() {
        [hexa(0xF6D296, 0.45), hexa(0xAAD7F0, 0.45), hexa(0xF0BEA5, 0.45), hexa(0xD7C8F5, 0.5), hexa(0xBEE4AA, 0.45)][ix]
    } else {
        hex([0xF6E3C2, 0xD3EAF4, 0xF3DCCF, 0xECE6F6, 0xDCEBD0][ix])
    };
    (fill, hex([0xD9A441, 0x4B9CC4, 0xB5643C, 0x8A73C9, 0x5E8F3A][ix]))
}

/// Плитка товара без категории: в светлой теме — панель, в тёмной — та же нейтральная заливка.
pub fn tile_plain(p: &Palette) -> Hsla {
    if p.dark { tile(p, 0).0 } else { p.surface }
}

/// Край плитки витрины. Тёмная тема: полоска цвета категории 3 px по верху (внутри скругления),
/// тонкое светлое кольцо и тень. Светлая у Ледяной витрины — стеклянный край; у Витрины края нет.
pub fn tile_shadows(p: &Palette, stripe: Option<Hsla>) -> Vec<BoxShadow> {
    if p.dark {
        return stripe
            .map(|dot| shadow(dot, 0., 3., 0., 0., true))
            .into_iter()
            .chain([shadow(white(0.07), 0., 0., 0., 1., true), shadow(black(0.18), 0., 8., 24., 0., false)])
            .collect();
    }
    if p.skin.icy() {
        return vec![
            shadow(white(0.5), 0., 1., 0., 0., true),
            shadow(white(0.35), 0., 0., 0., 1., false),
            shadow(hsla(219. / 360., 0.26, 0.15, 0.08), 0., 8., 24., 0., false),
        ];
    }
    Vec::new()
}

/// Плитка с первой буквой товара у Полночи: oklch(80% 0.12 оттенок), оттенок — как у кружка кассира.
pub fn letter_tile(hue: u32) -> Hsla {
    hex(match hue {
        30 => 0xFFA08F,
        65 => 0xF3AD66,
        145 => 0x8BD28D,
        185 => 0x4CD7C8,
        230 => 0x60CCFC,
        300 => 0xCAACFF,
        340 => 0xF19FD6,
        _ => 0x98BCFF,
    })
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
        let ring = shadow(p.plain_ring, 0., 0., 0., 1., false);
        return std::iter::once(ring).chain(p.plain_shadows.iter().flatten().map(|s| s.shadow())).collect();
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

/// Тень основной кнопки (--primary-shadow): у Ombor светлая грань сверху, тёмная снизу, тонкий
/// край и мягкое коралловое свечение под кнопкой, у оформлений своя. Одна и та же со стеклом и без
/// (кроме плоской Полночи).
pub fn primary_shadow(p: &Palette) -> Vec<BoxShadow> {
    p.primary.iter().flatten().map(|s| s.shadow()).collect()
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
    glass_in(el, kind, radius, colors(cx))
}

/// То же в своих цветах (панель итогов Риштана).
pub fn glass_in<E: Styled + ParentElement>(el: E, kind: Glass, radius: Pixels, p: &Palette) -> E {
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
/// поэтому цвет ставится полю сам. У Льда поля — капсулы (--radius-input: 999px).
pub fn input(input: Input, cx: &App) -> Input {
    let p = colors(cx);
    input.bg(p.field).border_color(p.field_border).when(p.skin.icy(), |input| input.rounded_full())
}

/// Большое поле ввода (сканер, поиск), .finder input: со стеклом — светлое (в тёмной теме тёмное)
/// поле с тонкой рамкой и мягкой тенью, текст не прилипает к краю. Без стекла — как обычное поле.
/// У Льда — капсула и со стеклом, и без.
pub fn field(input: Input, cx: &App) -> Input {
    let p = colors(cx);
    let input = input.bg(p.finder).border_color(p.field_border).px(px(16.));
    let input = if p.skin.icy() { input.rounded_full() } else { input };
    if !p.glass {
        return input;
    }
    let inner = if p.dark { black(0.35) } else { hsla(20. / 360., 0.6, 0.1, 0.06) };
    input
        .when(!p.skin.icy(), |input| input.rounded(px(14.)))
        .shadow(vec![shadow(inner, 0., 1., 2., 0., true), shadow(inner, 0., 1., 4., 0., false)])
}

/// Фон окна за стеклом (--glass-bg): радиальные пятна поверх диагонального градиента из трёх
/// цветов, у Короба ещё полосы гофрокартона. Радиальных градиентов в GPUI нет: пятно — размытая
/// тень эллипса, третий цвет линейного градиента — второй слой. В простом виде то же без размытых
/// пятен (дешевле).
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
        )))
        .when_some(p.stripes, |el, color| el.child(stripes(color.opacity(alpha))));
    let size = window.viewport_size();
    let (w, h) = (f32::from(size.width), f32::from(size.height));
    // У Ombor прозрачность пятен в квадрате (opacity умножает): так фон сверяли со снимками окна на
    // Tauri в части 4, он остаётся прежним. У оформлений — как в looks.css.
    let strength = |glow: &Glow| if p.skin == Skin::Ombor { glow.color.a * alpha } else { alpha };
    if !p.glass {
        // Простой вид: углы подкрашены линейными градиентами вместо размытых пятен.
        if p.skin == Skin::Ombor {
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
        // Каждое пятно — градиент от его места к середине окна (0° — вверх, 90° — вправо, как в CSS).
        return base.children(p.glows.iter().filter(|glow| glow.color.a > 0.).map(|glow| {
            let angle = (0.5 - glow.x).atan2(glow.y - 0.5).to_degrees().rem_euclid(360.);
            layer().bg(linear_gradient(
                angle,
                linear_color_stop(glow.color.opacity(0.75 * strength(glow)), 0.),
                linear_color_stop(glow.color.opacity(0.), 0.45),
            ))
        }));
    }
    base.children(p.glows.iter().filter(|glow| glow.color.a > 0.).map(|glow| {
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
                color: glow.color.opacity(strength(glow)),
                offset: point(px(0.), px(0.)),
                blur_radius: px(sigma),
                spread_radius: px(0.),
                inset: false,
            }])
    }))
}

/// Полосы гофрокартона (Короб): repeating-linear-gradient(90deg, цвет 0 2px, transparent 2px 10px).
fn stripes(color: Hsla) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let mut x = bounds.left();
            while x < bounds.right() {
                window.paint_quad(gpui_kit::fill(Bounds::new(point(x, bounds.top()), size(px(2.), bounds.size.height)), color));
                x += px(10.);
            }
        },
    )
    .absolute()
    .inset_0()
}

/// Полоса узора-розеток вдоль верха панели итогов Риштана (#totals в looks.css): через каждые 26 px
/// бирюзовая точка и четыре лепестка белой линией, как в SVG из looks.css.
pub fn rosettes() -> impl IntoElement {
    // Лепесток: начало, кривая к середине (две опорные точки), кривая обратно (две опорные точки).
    type Petal = [(f32, f32); 5];
    const PETALS: [Petal; 4] = [
        [(13., 3.), (15.5, 6.), (15.5, 10.), (10.5, 10.), (10.5, 6.)],
        [(13., 23.), (15.5, 20.), (15.5, 16.), (10.5, 16.), (10.5, 20.)],
        [(3., 13.), (6., 10.5), (10., 10.5), (10., 15.5), (6., 15.5)],
        [(23., 13.), (20., 10.5), (16., 10.5), (16., 15.5), (20., 15.5)],
    ];
    const TILE: f32 = 26.;
    canvas(
        |_, _, _| {},
        |bounds, _, window, _| {
            let dot = hex(0x49c6c0);
            let line = white(0.55);
            window.with_content_mask(Some(ContentMask { bounds }), |window| {
                let mut left = bounds.left();
                while left < bounds.right() {
                    let at = |(x, y): (f32, f32)| point(left + px(x), bounds.top() + px(y));
                    window
                        .paint_quad(gpui_kit::fill(Bounds::new(at((10., 10.)), size(px(6.), px(6.))), dot).corner_radii(px(3.)));
                    let mut path = PathBuilder::stroke(px(1.2));
                    for [start, a, b, c, d] in PETALS {
                        path.move_to(at(start));
                        path.cubic_bezier_to(at((13., 13.)), at(a), at(b));
                        path.cubic_bezier_to(at(start), at(c), at(d));
                        path.close();
                    }
                    if let Ok(path) = path.build() {
                        window.paint_path(path, line);
                    }
                    left += px(TILE);
                }
            });
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .w_full()
    .h(px(TILE))
}

#[cfg(test)]
mod tests {
    // Не `use super::*`: вместе с gpui_kit::* пришёл бы его макрос `test` вместо обычного #[test].
    use super::{Nav, ONEST, Palette, SaleLayout, Skin, Spec, black, hex, hexa, saved_switches, tile, totals, white};

    #[test]
    fn looks_are_saved_under_the_same_ids_as_in_tauri() {
        let ids = Skin::ALL.map(Skin::as_str);
        assert_eq!(
            ids,
            [
                "ombor",
                "paper",
                "graphite",
                "dusk",
                "midnight",
                "mint",
                "rishtan",
                "box",
                "ice",
                "business",
                "tape",
                "showcase",
                "iceshowcase"
            ]
        );
        for skin in Skin::ALL {
            assert_eq!(Skin::parse(skin.as_str()), skin);
        }
        // Незнакомое (или из будущей версии) — обычное Ombor.
        assert_eq!(Skin::parse("neon"), Skin::Ombor);
        assert_eq!(Skin::parse(""), Skin::Ombor);
        assert_eq!(Skin::Ombor.name(), "Ombor");
    }

    #[test]
    fn every_look_has_a_light_and_a_dark_theme() {
        // Родная тема — та, в которой оформление рисовали (образец в настройках); вторая — поверх неё.
        let native_dark: Vec<Skin> = Skin::ALL.into_iter().filter(|skin| skin.native_dark()).collect();
        assert_eq!(native_dark, [Skin::Graphite, Skin::Dusk, Skin::Midnight]);
        for skin in Skin::ALL {
            for glass in [true, false] {
                let (light, dark) = (Palette::new(skin, false, glass), Palette::new(skin, true, glass));
                assert!(light.paper.l > 0.85 && light.ink.l < 0.25, "{skin:?}: светлая тема не светлая");
                assert!(dark.paper.l < 0.2 && dark.ink.l > 0.85, "{skin:?}: тёмная тема не тёмная");
                // Скругления и шрифты у оформления одни в обеих темах.
                assert_eq!((light.skin, light.fonts, light.radius_panel), (dark.skin, dark.fonts, dark.radius_panel));
            }
        }
    }

    #[test]
    fn second_theme_takes_its_own_colours_over_the_native_one() {
        // Бумага тёмная: свои цвета и стекло, родная тень «Оплаты», ободок тёмной темы.
        let paper = Palette::new(Skin::Paper, true, true);
        assert_eq!((paper.paper, paper.thick, paper.btn_hover), (hex(0x1A1614), hexa(0x241F1C, 0.72), hexa(0x3E3631, 0.96)));
        assert_eq!(paper.rim_light, Palette::new(Skin::Ombor, true, true).rim_light);
        let primary = |p: &Palette| p.primary.map(|shade| shade.map(|shade| shade.color));
        assert_eq!(primary(&paper), primary(&Palette::new(Skin::Paper, false, true)));
        // Без стекла свои --th-bg и --btn-hover тёмной Бумаги сильнее простого вида тёмной темы.
        let plain = Palette::new(Skin::Paper, true, false);
        assert_eq!(
            (plain.thick, plain.btn, plain.th, plain.btn_hover),
            (hex(0x241F1C), hex(0x2D2622), hex(0x241F1C), hexa(0x3E3631, 0.96))
        );
        // Графит светлый: стекло светлой темы, тост — цвет текста оформления.
        let graphite = Palette::new(Skin::Graphite, false, true);
        assert_eq!((graphite.thick, graphite.btn, graphite.th), (white(0.68), white(0.92), hex(0xFBFBFA)));
        assert_eq!((graphite.toast_bg, graphite.accent_2), (hex(0x16181B), hex(0x8F6210)));
        // Короб тёмный: светлая оплата, светлые рамки и жёсткая тень простого вида, полосы картона.
        let boxy = Palette::new(Skin::Box, true, false);
        assert_eq!(
            (boxy.accent, boxy.plain_ring, boxy.btn_border, boxy.field_border),
            (hex(0xF4EAD9), hex(0xF4EAD9), hex(0xF4EAD9), hex(0xF4EAD9))
        );
        assert_eq!(boxy.stripes, Some(black(0.16)));
        // Полночь светлая без стекла плоская: без теней у панелей и у «Оплаты».
        let midnight = Palette::new(Skin::Midnight, false, false);
        assert!(midnight.plain_shadows.iter().all(Option::is_none) && midnight.primary.iter().all(Option::is_none));
        // Риштан: панель итога кобальтовая в обеих темах. Деловая: сумма на голубом, в тёмной — на тёмно-синем.
        for dark in [false, true] {
            let rishtan = totals(&Palette::new(Skin::Rishtan, dark, true));
            assert!(rishtan.cobalt && rishtan.palette.ink == white(1.));
        }
        assert_eq!(totals(&Palette::new(Skin::Business, false, true)).due, Some((hex(0xE5EEFF), hex(0x0B2A6B))));
        assert_eq!(totals(&Palette::new(Skin::Business, true, true)).due, Some((hex(0x172554), hex(0xDBEAFE))));
    }

    #[test]
    fn ombor_palette_is_unchanged_and_looks_take_their_colours() {
        let ombor = Palette::new(Skin::Ombor, false, true);
        assert_eq!((ombor.radius_panel, ombor.radius_input, ombor.fonts), (gpui_kit::px(20.), gpui_kit::px(10.), ONEST));
        assert_eq!(ombor.accent, hex(0xef8b7b));
        let rishtan = Palette::new(Skin::Rishtan, false, true);
        assert_eq!((rishtan.accent, rishtan.accent_2, rishtan.fonts.total), (hex(0x49C6C0), hex(0x1B3F8F), "Unbounded"));
        // Светлая тема берёт тост и ручку переключателя из цветов оформления (var(--color-ink) и т. д.).
        assert_eq!((rishtan.toast_bg, rishtan.toast_ink), (hex(0x13233F), hex(0xF4F7F7)));
        for skin in Skin::ALL {
            for dark in [false, true] {
                let spec = Spec::of(skin, dark);
                assert!(spec.is_none_or(|spec| spec.glows.len() <= 4), "{skin:?}: пятен фона больше четырёх");
            }
        }
    }

    #[test]
    fn each_look_has_its_own_layout_like_on_the_canvas() {
        let pick =
            |test: fn(Skin) -> bool| Skin::ALL.into_iter().filter(|skin| test(*skin)).map(Skin::as_str).collect::<Vec<_>>();
        assert_eq!(pick(|s| s.nav() == Nav::Rail), ["graphite", "tape"]);
        assert_eq!(pick(|s| s.nav() == Nav::Dock), ["showcase", "iceshowcase"]);
        assert_eq!(pick(|s| s.sale() == SaleLayout::Tape), ["tape"]);
        assert_eq!(pick(|s| s.sale() == SaleLayout::Showcase), ["showcase", "iceshowcase"]);
        assert_eq!(pick(|s| !s.listed()), ["ombor", "paper"]);
        assert_eq!(pick(|s| !s.steppers()), ["ombor"]);
        assert_eq!(pick(|s| s.pay_way()), ["midnight", "mint"]);
        assert_eq!(pick(|s| !s.brand()), ["ombor", "dusk", "mint", "ice"]);
        assert_eq!(pick(|s| s.tab_icons()), ["graphite", "midnight", "tape", "showcase", "iceshowcase"]);
    }

    #[test]
    fn new_looks_take_their_colours_and_ice_showcase_is_ice() {
        let tape = Palette::new(Skin::Tape, false, true);
        assert_eq!((tape.paper, tape.accent, tape.accent_2), (hex(0xE8EDEB), hex(0xF5A524), hex(0x0D4D4A)));
        assert_eq!(Palette::new(Skin::Tape, true, false).plain_ring, hex(0x1E3A37));
        let showcase = Palette::new(Skin::Showcase, false, true);
        assert_eq!((showcase.accent, showcase.accent_ink, showcase.fonts.body), (hex(0x3D5A1E), white(1.), "Golos Text"));
        assert_eq!(Palette::new(Skin::Showcase, true, true).accent, hex(0x9BC26A));
        for dark in [false, true] {
            let (ice, iceshowcase) = (Palette::new(Skin::Ice, dark, true), Palette::new(Skin::IceShowcase, dark, true));
            assert_eq!(
                (ice.paper, ice.thick, ice.radius_input),
                (iceshowcase.paper, iceshowcase.thick, iceshowcase.radius_input)
            );
            assert_eq!(iceshowcase.skin, Skin::IceShowcase);
        }
        // Плитки по месту категории в списке, по кругу из пяти цветов; у Ледяной витрины — стекло.
        assert_eq!(tile(&showcase, 0), tile(&showcase, 5));
        assert_eq!(tile(&showcase, 1).0, hex(0xD3EAF4));
        assert!(tile(&Palette::new(Skin::IceShowcase, false, true), 0).0.a < 0.5);
        // В тёмной теме плитки нейтральные, цвет категории — полоска сверху и точка, ярче светлой.
        for glass in [true, false] {
            let dark = Palette::new(Skin::Showcase, true, glass);
            assert_eq!(tile(&dark, 2), (hex(0x20251B), hex(0xE9825A)));
            assert_eq!(tile(&Palette::new(Skin::IceShowcase, true, glass), 4), (white(0.06), hex(0x7CC25A)));
        }
    }

    #[test]
    fn glass_and_motion_are_saved_apart_and_old_files_keep_both() {
        let read = |text: &str| saved_switches(&serde_json::from_str(text).unwrap());
        assert_eq!(read(r#"{"glass": true, "motion": false}"#), (true, false));
        assert_eq!(read(r#"{"glass": false, "motion": true}"#), (false, true));
        // Файл до разделения: один переключатель «Стекло и анимации».
        assert_eq!(read(r#"{"glass": false, "theme": "dark"}"#), (false, false));
        assert_eq!(read(r#"{"glass": true}"#), (true, true));
        assert_eq!(read("{}"), (true, true));
    }

    #[test]
    fn plain_view_uses_plain_panels_and_dark_looks_keep_their_own_buttons() {
        let paper = Palette::new(Skin::Paper, false, false);
        assert_eq!((paper.thick, paper.btn, paper.btn_border), (hex(0xFFFFFF), hex(0xFBF8F5), hex(0xE6DED7)));
        assert_eq!((paper.tab_on, paper.tab_on_ink), (hex(0x221A16), white(1.)));
        // У Графита свои --btn-hover и --th-bg сильнее простого вида тёмной темы, у Сумерек --th-bg — панель.
        let graphite = Palette::new(Skin::Graphite, true, false);
        assert_eq!((graphite.btn_hover, graphite.th), (hexa(0x363A41, 0.96), hex(0x1E2024)));
        assert_eq!(Palette::new(Skin::Dusk, true, false).th, hex(0x1B1A2A));
        // Полночь без стекла плоская: у основной кнопки тени нет, со стеклом — тонкий край.
        assert!(Palette::new(Skin::Midnight, true, false).primary.iter().all(Option::is_none));
        assert!(Palette::new(Skin::Midnight, true, true).primary[0].is_some());
    }
}
