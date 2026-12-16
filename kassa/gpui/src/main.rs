//! Ombor Kassa на GPUI: окно над той же кассой (kassa/core), что и окно на Tauri.
//! Часть 1: вход, верхняя строка, смена, продажа с оплатой и печатью, настройки.
//! Часть 2: профиль и пароль, чеки и возвраты, товары и изменение остатка, заказ со склада,
//! поставки и их проверка перед приёмкой.
//!
//! Переменные окружения:
//!   KASSA_DATA_DIR=путь      папка с базой вместо «Ombor Kassa GPUI» в папке данных пользователя
//!   KASSA_GLASS=0 / KASSA_MOTION=0 / KASSA_WINDOW_BLUR=1  вид (сильнее сохранённого в настройках)
//!   KASSA_TIMING=1           печатать время до первого кадра (мс от старта процесса)
//!   KASSA_EXIT_AFTER_FIRST_FRAME=1  выйти сразу после первого кадра (замер холодного старта)
//!   KASSA_LOG_TOASTS=1 / KASSA_LOG_EVENTS=1  печатать в stderr тосты и события кассы (проверки)

#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

extern crate gpui_kit as gpui;

mod bridge;
mod goods;
mod history;
mod login;
mod look;
mod num;
mod order;
mod profile;
mod sale;
mod server;
mod settings;
mod shell;
mod supply;
mod toast;
mod ui;

use gpui_kit::component::{Theme, ThemeMode};
use gpui_kit::*;
use look::Look;
use std::{borrow::Cow, rc::Rc, time::Instant};

/// Шрифт Onest (SIL OFL 1.1), тот же, что в kassa/ui. Статические TTF из релиза 2.001.
const FONTS: [&[u8]; 4] = [
    include_bytes!("../assets/fonts/Onest-Regular.ttf"),
    include_bytes!("../assets/fonts/Onest-Medium.ttf"),
    include_bytes!("../assets/fonts/Onest-SemiBold.ttf"),
    include_bytes!("../assets/fonts/Onest-Bold.ttf"),
];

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
                if timing.exit_after_first_frame {
                    cx.quit();
                }
            });
        }
        div().size_full().child(self.app.clone())
    }
}

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn,gpui::text_system=error")).init();
    let timing = Rc::new(Timing {
        start: Instant::now(),
        print: std::env::var_os("KASSA_TIMING").is_some(),
        exit_after_first_frame: std::env::var_os("KASSA_EXIT_AFTER_FIRST_FRAME").is_some(),
    });
    // Касса запускается до окна: база, связь и фоновый обмен работают в своих потоках.
    let (kassa, events) = match bridge::start() {
        Ok(started) => started,
        Err(problem) => {
            eprintln!("Не удалось открыть кассу в {}: {problem}", bridge::data_dir().display());
            std::process::exit(1);
        }
    };
    let events = std::cell::Cell::new(Some(events));

    gpui_kit::application().with_assets(gpui_kit::assets::Assets).run(move |cx| {
        cx.text_system().add_fonts(FONTS.iter().map(|f| Cow::Borrowed(*f)).collect()).expect("Onest fonts");
        gpui_kit::init(cx);
        Theme::change(ThemeMode::Light, None, cx);
        let look = Look::load(&bridge::data_dir());
        look.apply(None, cx);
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
