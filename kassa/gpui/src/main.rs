//! Ombor Kassa на GPUI: окно над той же кассой (kassa/core), что и окно на Tauri.
//! Часть 1: вход, верхняя строка, смена, продажа с оплатой и печатью, настройки.
//! Часть 2: профиль и пароль, чеки и возвраты, товары и изменение остатка, заказ со склада,
//! поставки и их проверка перед приёмкой.
//! Часть 3: обновления (подпись minisign, замена exe), экраны склада (приход, приходы), замок
//! папки данных от второй копии.
//! Часть 4: тема (светлая, тёмная, как в системе), верхняя строка справа как в окне на Tauri,
//! кодовая страница принтера выпадающим списком.
//! Часть 5: языки (ru, en, uz, uz-Cyrl, uz-new): выбор на входе и в настройках, все тексты через
//! kassa::t! и каталоги kassa/i18n, общие с окном на Tauri.
//!
//! Переменные окружения:
//!   KASSA_DATA_DIR=путь      папка с базой вместо «Ombor Kassa GPUI» в папке данных пользователя
//!   KASSA_GLASS=0 / KASSA_MOTION=0 / KASSA_WINDOW_BLUR=1  вид (сильнее сохранённого в настройках)
//!   KASSA_REDUCE_MOTION=1    как будто система просит меньше движения (проверка «Анимаций»)
//!   KASSA_THEME=light|dark|system  тема (сильнее сохранённой в настройках)
//!   KASSA_LOOK=ombor|paper|graphite|dusk|midnight|mint|rishtan|box|ice|business|tape|showcase|iceshowcase
//!                            оформление (так же)
//!   KASSA_TIMING=1           печатать время до первого кадра (мс от старта процесса)
//!   KASSA_EXIT_AFTER_FIRST_FRAME=1  выйти сразу после первого кадра (замер холодного старта)
//!   KASSA_LOG_TOASTS=1 / KASSA_LOG_EVENTS=1  печатать в stderr тосты и события кассы (проверки)
//!   KASSA_UPDATE_SIGNAL=путь  ставит само обновление: новая версия отвечает прежней (updater.rs)
//!   только debug: KASSA_UPDATE_SERVER, KASSA_UPDATE_PUBKEY, KASSA_UPDATE_ANY_OS=1 (updater.rs)

#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

extern crate gpui_kit as gpui;

mod bridge;
mod docs;
mod goods;
mod goods_forms;
mod history;
mod icons;
mod language;
mod lock;
mod login;
mod look;
mod num;
mod order;
mod profile;
mod receive;
mod sale;
mod server;
mod settings;
mod shell;
mod supply;
mod toast;
mod ui;
mod update;
mod updater;

use gpui_kit::component::{Theme, ThemeMode};
use gpui_kit::*;
use look::Look;
use std::{borrow::Cow, rc::Rc, time::Instant};

/// Шрифт Onest (SIL OFL 1.1), тот же, что в kassa/ui. Статические TTF из релиза 2.001. Шрифты
/// оформлений — в look.rs, грузятся, когда оформление выбрано.
const FONTS: [&[u8]; 4] = [
    include_bytes!("../assets/fonts/Onest-Regular.ttf"),
    include_bytes!("../assets/fonts/Onest-Medium.ttf"),
    include_bytes!("../assets/fonts/Onest-SemiBold.ttf"),
    include_bytes!("../assets/fonts/Onest-Bold.ttf"),
];

/// Значки места в верхней строке, линии 24×24 (PLACE_ICONS в app.js): магазин с навесом и склад с
/// воротами. Как значки Lucide: без заливки, линия цвета текста.
const STORE_SVG: &str = concat!(
    r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" "#,
    r#"stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M4.5 10.8V20h15v-9.2"/>"#,
    r#"<path d="M3 9.5 5 4.5h14l2 5"/><path d="M3 9.5a3 3 0 0 0 6 0a3 3 0 0 0 6 0a3 3 0 0 0 6 0"/>"#,
    r#"<path d="M10 20v-4.5h4V20"/></svg>"#
);
/// Шар с меридианом и экватором: выбор языка на входе (globe в PLACE_ICONS app.js).
const GLOBE_SVG: &str = concat!(
    r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" "#,
    r#"stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><path d="M12 3a9 9 0 1 0 0 18a9 9 0 1 0 0-18"/>"#,
    r#"<path d="M3.6 9h16.8"/><path d="M3.6 15h16.8"/><path d="M12 3c-2.6 2.6-3.6 5.6-3.6 9s1 6.4 3.6 9"/>"#,
    r#"<path d="M12 3c2.6 2.6 3.6 5.6 3.6 9s-1 6.4-3.6 9"/></svg>"#
);
const WAREHOUSE_SVG: &str = concat!(
    r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" "#,
    r#"stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M3 20V9.3L12 4l9 5.3V20"/>"#,
    r#"<path d="M7 20v-7.5h10V20"/><path d="M7 15.5h10"/><path d="M7 18h10"/></svg>"#
);

/// Значки Lucide из gpui-kit и свои: место вверху, язык на входе, вкладки и кнопки (icons.rs).
struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        match path {
            shell::STORE_ICON => Ok(Some(Cow::Borrowed(STORE_SVG.as_bytes()))),
            shell::WAREHOUSE_ICON => Ok(Some(Cow::Borrowed(WAREHOUSE_SVG.as_bytes()))),
            language::GLOBE_ICON => Ok(Some(Cow::Borrowed(GLOBE_SVG.as_bytes()))),
            _ => match icons::svg(path) {
                Some(svg) => Ok(Some(Cow::Owned(svg.into_bytes()))),
                None => gpui_kit::assets::Assets.load(path),
            },
        }
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        gpui_kit::assets::Assets.list(path)
    }
}

struct Timing {
    start: Instant,
    print: bool,
    exit_after_first_frame: bool,
}

impl Timing {
    fn ms(&self) -> f64 {
        self.start.elapsed().as_secs_f64() * 1000.0
    }
}

/// Корень окна: окно кассы и замер первого кадра.
struct Root {
    app: Entity<shell::KassaApp>,
    timing: Rc<Timing>,
    first: bool,
}

impl Render for Root {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        if self.first {
            self.first = false;
            let timing = self.timing.clone();
            if timing.print {
                println!("first_render_ms={:.1}", timing.ms());
            }
            window.on_next_frame(move |_, cx| {
                if timing.print {
                    println!("first_frame_ms={:.1}", timing.ms());
                }
                // Первый кадр нарисован: эта версия работает, прежняя после обновления (<exe>.old)
                // больше не нужна. Её процесс мог ещё не закрыться до конца.
                std::thread::spawn(|| {
                    if let Ok(exe) = std::env::current_exe()
                        && let Err(problem) = updater::confirm(&exe)
                    {
                        eprintln!("Прежняя версия кассы не удалена: {problem}");
                    }
                });
                if timing.exit_after_first_frame {
                    cx.quit();
                }
            });
        }
        div().size_full().child(self.app.clone())
    }
}

/// Шрифты, компоненты и тема: одинаково для кассы и окна «Касса уже открыта».
fn init_app(cx: &mut App) -> Look {
    cx.text_system().add_fonts(FONTS.iter().map(|f| Cow::Borrowed(*f)).collect()).expect("Onest fonts");
    gpui_kit::init(cx);
    Theme::change(ThemeMode::Light, None, cx);
    let look = Look::load(&bridge::data_dir());
    look.apply(None, cx);
    look
}

/// Вторая копия на той же папке данных: кроме этого окна ничего не открывается, база не трогается.
/// Язык кассы хранится в её базе, а базу держит первая копия: окно на языке системы (если касса
/// его знает, иначе по-русски).
struct AlreadyOpen {
    timing: Rc<Timing>,
    first: bool,
    locale: kassa::i18n::Locale,
}

impl Render for AlreadyOpen {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        use gpui_kit::component::{ActiveTheme as _, button::Button, button::ButtonVariants as _, h_flex, v_flex};
        if std::mem::take(&mut self.first) && self.timing.exit_after_first_frame {
            window.on_next_frame(|_, cx| cx.quit());
        }
        let muted = cx.theme().muted_foreground;
        let tr = |msgid: &str| kassa::i18n::translate(self.locale, msgid, None, &[]);
        let text = kassa::msg!("Она работает в другом окне на этом компьютере. Вторую копию открыть нельзя: у них одна база.");
        let root = look::with_fallback(div().size_full().relative().text_color(cx.theme().foreground), cx);
        root.child(look::backdrop(window, cx)).child(
            div().size_full().flex().items_center().justify_center().child(
                look::glass(v_flex().w(px(420.)).gap_3().p_6(), look::Glass::Thick, look::colors(cx).radius_panel, cx)
                    .child(ui::title(tr(kassa::msg!("Касса уже открыта")), cx))
                    .child(div().text_color(muted).child(tr(text)))
                    .child(
                        h_flex().child(
                            Button::new("close").primary().label(tr(kassa::msg!("Закрыть"))).on_click(|_, _, cx| cx.quit()),
                        ),
                    ),
            ),
        )
    }
}

fn show_already_open(timing: Rc<Timing>) {
    gpui_kit::application().with_assets(Assets).run(move |cx| {
        init_app(cx);
        cx.on_action(|_: &shell::Quit, cx| cx.quit());
        shell::bind_keys(cx);
        cx.on_window_closed(|cx, _| cx.quit()).detach();
        let bounds = Bounds::centered(None, size(px(520.), px(300.)), cx);
        let timing = timing.clone();
        gpui_kit::open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions { title: Some("Ombor Kassa (GPUI)".into()), ..Default::default() }),
                ..Default::default()
            },
            cx,
            move |_, cx| {
                let locale = kassa::i18n::system_locale().unwrap_or(kassa::i18n::Locale::Ru);
                cx.new(|_| AlreadyOpen { timing, first: true, locale })
            },
        )
        .detach_and_log_err(cx);
        cx.activate(true);
    });
}

fn main() {
    // Запущены обновлением: прежняя версия ждёт этого отклика, чтобы закрыться (updater.rs).
    let after_update = updater::signal_parent();
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn,gpui::text_system=error")).init();
    let timing = Rc::new(Timing {
        start: Instant::now(),
        print: std::env::var_os("KASSA_TIMING").is_some(),
        exit_after_first_frame: std::env::var_os("KASSA_EXIT_AFTER_FIRST_FRAME").is_some(),
    });
    let dir = bridge::data_dir();
    // Одна касса на папку данных. Новая версия ждёт, пока прежняя закроется и отпустит замок.
    let wait = if after_update { std::time::Duration::from_secs(60) } else { std::time::Duration::ZERO };
    let _lock = match lock::acquire(&dir, wait) {
        Ok(lock) => lock,
        Err(lock::Problem::Busy) => {
            eprintln!("Касса уже открыта: папку {} держит другая копия", dir.display());
            show_already_open(timing);
            return;
        }
        Err(lock::Problem::Failed(problem)) => {
            eprintln!("Не удалось открыть кассу: {problem}");
            std::process::exit(1);
        }
    };
    let _ = std::fs::remove_file(dir.join(updater::ROLLBACK_SIGNAL));
    if let Ok(exe) = std::env::current_exe() {
        if after_update {
            updater::mark_pending(&exe);
        } else {
            // Прошлый запуск после обновления не дошёл до первого кадра: вернуть прежнюю версию.
            let args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
            match updater::roll_back(&exe, &args, &dir.join(updater::ROLLBACK_SIGNAL)) {
                Ok(true) => {
                    eprintln!("Новая версия не запустилась, возвращена прежняя");
                    return;
                }
                Ok(false) => {}
                Err(problem) => eprintln!("{problem}"),
            }
        }
    }
    // Новая версия запущена: окно закрывается (замок папки отпускает выход из программы).
    let (restart, restarted) = futures::channel::mpsc::unbounded::<()>();
    let updates = match updater::SelfUpdate::new(dir.clone(), move || {
        let _ = restart.unbounded_send(());
    }) {
        Ok(updates) => Some(Box::new(updates) as Box<dyn kassa::app::Updater>),
        Err(problem) => {
            eprintln!("Обновления выключены: {problem}");
            None
        }
    };
    // Касса запускается до окна: база, связь и фоновый обмен работают в своих потоках.
    let (kassa, events) = match bridge::start(updates) {
        Ok(started) => started,
        Err(problem) => {
            eprintln!("Не удалось открыть кассу в {}: {problem}", dir.display());
            std::process::exit(1);
        }
    };
    let events = std::cell::Cell::new(Some(events));
    let restarted = std::cell::Cell::new(Some(restarted));

    gpui_kit::application().with_assets(Assets).run(move |cx| {
        let look = init_app(cx);
        cx.set_global(bridge::Core(kassa.clone()));
        cx.set_global(bridge::Status::default());
        shell::bind_keys(cx);
        cx.on_action(|_: &shell::Quit, cx| cx.quit());
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        if let Some(mut restarted) = restarted.take() {
            cx.spawn(async move |cx| {
                use futures::StreamExt as _;
                if restarted.next().await.is_some() {
                    cx.update(|cx| cx.quit());
                }
            })
            .detach();
        }

        let bounds = Bounds::centered(None, size(px(1280.), px(800.)), cx);
        let timing = timing.clone();
        let Some(events) = events.take() else { return };
        gpui_kit::open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions { title: Some("Ombor Kassa (GPUI)".into()), ..Default::default() }),
                window_background: if look.window_blur {
                    WindowBackgroundAppearance::Blurred
                } else {
                    WindowBackgroundAppearance::Opaque
                },
                window_min_size: Some(size(px(1000.), px(640.))),
                ..Default::default()
            },
            cx,
            move |window, cx| {
                let app = cx.new(|cx| shell::KassaApp::new(events, window, cx));
                cx.new(|_| Root { app, timing, first: true })
            },
        )
        .detach_and_log_err(cx);
        cx.activate(true);
    });
}
