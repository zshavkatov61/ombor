//! Ombor Kassa на GPUI: спайк. Касса / Товары / Настройки на поддельных данных.
//!
//! Переменные окружения для замеров:
//!   KASSA_DEMO_ROWS=300     сразу положить в корзину 300 строк
//!   KASSA_TIMING=1          печатать в stdout время до первого кадра (мс от старта процесса)
//!   KASSA_EXIT_AFTER_FIRST_FRAME=1  выйти сразу после первого кадра (замер холодного старта)
//!   KASSA_GLASS=0 / KASSA_MOTION=0 / KASSA_WINDOW_BLUR=1  вид (то же есть в «Настройках»)
//!   KASSA_LOG_SCANS=1       печатать в stderr каждый скан и время его обработки
//!   KASSA_AUTOSCROLL=1      прокрутить корзину 1200 шагов, напечатать статистику кадров и выйти
//!   KASSA_STATS_EVERY=N     печатать статистику кадров каждые N секунд (простой)

#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

extern crate gpui_kit as gpui;

mod catalog;
mod goods;
mod look;
mod num;
mod sale;
mod settings;
mod toast;

use gpui_kit::component::{ActiveTheme as _, StyledExt as _, Theme, ThemeMode, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use look::{Glass, Look, Spring1D};
use std::{borrow::Cow, rc::Rc, time::Instant};

actions!(kassa, [Quit, ShowSale, ShowGoods, ShowSettings, ToggleFrameStats, PrintFrameStats]);

/// Оверлей GPUI со временем кадров (только со сборкой `--features profiler`).
pub fn toggle_frame_stats(window: &mut Window) {
    #[cfg(feature = "profiler")]
    window.cycle_debug_frame_overlay_mode();
    #[cfg(not(feature = "profiler"))]
    let _ = window;
}

/// Печатает в stdout гистограммы кадров: время `Window::draw` и интервалы между кадрами.
pub fn print_frame_stats(window: &mut Window) {
    #[cfg(feature = "profiler")]
    {
        let snap = window.frame_duration_snapshot();
        let ms = |ns: u64| ns as f64 / 1e6;
        let h = &snap.draw_duration_histogram;
        println!(
            "draw: frames={} p50={:.2}ms p95={:.2}ms p99={:.2}ms max={:.2}ms",
            h.len(),
            ms(h.value_at_quantile(0.5)),
            ms(h.value_at_quantile(0.95)),
            ms(h.value_at_quantile(0.99)),
            ms(h.max())
        );
        let p = &snap.present_interval_histogram;
        println!(
            "present interval (animating): frames={} p50={:.2}ms p95={:.2}ms p99={:.2}ms max={:.2}ms",
            p.len(),
            ms(p.value_at_quantile(0.5)),
            ms(p.value_at_quantile(0.95)),
            ms(p.value_at_quantile(0.99)),
            ms(p.max())
        );
    }
    #[cfg(not(feature = "profiler"))]
    {
        let _ = window;
        println!("frame stats need --features profiler");
    }
}

/// Шрифт Onest (SIL OFL 1.1), тот же, что в kassa/ui. Статические TTF из релиза 2.001.
const FONTS: [&[u8]; 4] = [
    include_bytes!("../assets/fonts/Onest-Regular.ttf"),
    include_bytes!("../assets/fonts/Onest-Medium.ttf"),
    include_bytes!("../assets/fonts/Onest-SemiBold.ttf"),
    include_bytes!("../assets/fonts/Onest-Bold.ttf"),
];

pub struct Timing {
    pub start: Instant,
    pub print: bool,
    pub exit_after_first_frame: bool,
}

impl Timing {
    pub fn ms(&self) -> f64 {
        self.start.elapsed().as_secs_f64() * 1000.0
    }
}

/// Вкладки: (название, клавиша, ширина).
const TABS: [(&str, &str, f32); 3] = [("Касса", "F1", 128.), ("Товары", "F2", 142.), ("Настройки", "F3", 176.)];
const TAB_PAD: f32 = 5.;
const TAB_GAP: f32 = 4.;
const TAB_H: f32 = 40.;

fn tab_geometry(ix: usize) -> (f32, f32) {
    let left: f32 = TAB_PAD + TABS[..ix].iter().map(|t| t.2 + TAB_GAP).sum::<f32>();
    (left + TABS[ix].2 / 2.0, TABS[ix].2)
}

pub struct TabSelected(pub usize);

/// Стеклянная полоса вкладок. Активная вкладка — «капля»: центр и ширина на разных пружинах
/// (SMOOTH и BOUNCY), а пока капля едет, она растягивается пропорционально скорости.
struct GlassTabs {
    selected: usize,
    center: Spring1D,
    width: Spring1D,
}

impl EventEmitter<TabSelected> for GlassTabs {}

impl GlassTabs {
    fn new() -> Self {
        let (c, w) = tab_geometry(0);
        Self { selected: 0, center: Spring1D::new(look::SMOOTH, c), width: Spring1D::new(look::BOUNCY, w) }
    }

    fn select(&mut self, ix: usize, cx: &mut Context<Self>) {
        if ix == self.selected {
            return;
        }
        self.selected = ix;
        let animate = Look::get(cx).motion;
        let (c, w) = tab_geometry(ix);
        self.center.set_target(c, animate);
        self.width.set_target(w, animate);
        cx.notify();
    }
}

impl Render for GlassTabs {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now = Instant::now();
        let (center, velocity) = self.center.tick(now);
        let (width, _) = self.width.tick(now);
        if self.center.moving() || self.width.moving() {
            // Кадры идут только пока пружины не успокоились, потом CPU снова ~0.
            window.request_animation_frame();
        }
        let stretch = (velocity.abs() * 0.045).min(width * 0.55);
        let pill_w = width + stretch;
        let pill_h = TAB_H - (stretch * 0.05).min(6.);
        let glassy = Look::get(cx).glass;
        let theme = cx.theme();

        let pill = div()
            .absolute()
            .left(px(center - pill_w / 2.))
            .top(px(TAB_PAD + (TAB_H - pill_h) / 2.))
            .w(px(pill_w))
            .h(px(pill_h))
            .rounded_full()
            .map(|el| {
                if glassy {
                    el.bg(linear_gradient(
                        160.,
                        linear_color_stop(hsla(0., 0., 1., 0.92), 0.),
                        linear_color_stop(hsla(0.62, 0.4, 0.96, 0.70), 1.),
                    ))
                    .shadow(look::glass_shadows(Glass::Regular))
                } else {
                    el.bg(theme.primary)
                }
            });

        let tabs = TABS.iter().enumerate().map(|(ix, (label, key, w))| {
            let active = ix == self.selected;
            div()
                .id(("tab", ix))
                .w(px(*w))
                .h(px(TAB_H))
                .flex()
                .items_center()
                .justify_center()
                .gap_2()
                .rounded_full()
                .cursor_pointer()
                .when(active && !glassy, |el| el.text_color(theme.primary_foreground))
                .child(div().when(active, |el| el.font_semibold()).child(*label))
                .child(div().text_xs().opacity(0.55).child(*key))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.select(ix, cx);
                    cx.emit(TabSelected(ix));
                }))
        });

        look::glass(h_flex().relative().p(px(TAB_PAD)).gap(px(TAB_GAP)), Glass::Regular, px(26.), cx)
            .child(pill)
            .children(tabs)
    }
}

struct KassaApp {
    tab: usize,
    tabs: Entity<GlassTabs>,
    sale: Entity<sale::SaleView>,
    goods: Entity<goods::GoodsView>,
    settings: Entity<settings::SettingsView>,
    toasts: Entity<toast::Toasts>,
    timing: Rc<Timing>,
    first_render: bool,
    _subs: Vec<Subscription>,
}

impl KassaApp {
    fn new(timing: Rc<Timing>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let catalog = Rc::new(catalog::Catalog::fake(5_000));
        let toasts = cx.new(|_| toast::Toasts::new());
        cx.set_global(toast::ToastHost(toasts.clone()));
        let tabs = cx.new(|_| GlassTabs::new());
        let sale = cx.new(|cx| sale::SaleView::new(catalog.clone(), window, cx));
        let goods = cx.new(|cx| goods::GoodsView::new(catalog.clone(), window, cx));
        let settings = cx.new(|cx| settings::SettingsView::new(window, cx));
        sale.update(cx, |sale, cx| sale.focus_scan(window, cx));
        let subs = vec![cx.subscribe_in(&tabs, window, |this, _, event: &TabSelected, window, cx| {
            this.select_tab(event.0, window, cx)
        })];
        if let Some(every) = std::env::var("KASSA_STATS_EVERY").ok().and_then(|v| v.parse::<u64>().ok()) {
            // Замер простоя: сколько кадров нарисовано за каждые N секунд (нужен --features profiler).
            cx.spawn_in(window, async move |_, cx| loop {
                cx.background_executor().timer(std::time::Duration::from_secs(every)).await;
                if cx.update(|window, _| print_frame_stats(window)).is_err() {
                    break;
                }
            })
            .detach();
        }
        Self { tab: 0, tabs, sale, goods, settings, toasts, timing, first_render: true, _subs: subs }
    }

    fn select_tab(&mut self, tab: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.tab = tab;
        self.tabs.update(cx, |tabs, cx| tabs.select(tab, cx));
        match tab {
            0 => self.sale.update(cx, |sale, cx| sale.focus_scan(window, cx)),
            1 => self.goods.update(cx, |goods, cx| goods.focus_search(window, cx)),
            _ => {}
        }
        cx.notify();
    }
}

impl Render for KassaApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.first_render {
            self.first_render = false;
            let timing = self.timing.clone();
            if timing.print {
                println!("first_render_ms={:.1}", timing.ms());
            }
            // Следующий кадр наступает после того, как первый уже показан на экране.
            window.on_next_frame(move |_, cx| {
                if timing.print {
                    println!("first_frame_ms={:.1}", timing.ms());
                }
                if timing.exit_after_first_frame {
                    cx.quit();
                }
            });
        }

        let content: AnyElement = match self.tab {
            0 => self.sale.clone().into_any_element(),
            1 => self.goods.clone().into_any_element(),
            _ => self.settings.clone().into_any_element(),
        };

        div()
            .id("kassa")
            .key_context("Kassa")
            .on_action(cx.listener(|this, _: &ShowSale, window, cx| this.select_tab(0, window, cx)))
            .on_action(cx.listener(|this, _: &ShowGoods, window, cx| this.select_tab(1, window, cx)))
            .on_action(cx.listener(|this, _: &ShowSettings, window, cx| this.select_tab(2, window, cx)))
            .on_action(|_: &ToggleFrameStats, window, _| toggle_frame_stats(window))
            .on_action(|_: &PrintFrameStats, window, _| print_frame_stats(window))
            .relative()
            .size_full()
            .text_color(cx.theme().foreground)
            .child(look::backdrop(cx))
            .child(
                v_flex()
                    .size_full()
                    .child(
                        h_flex()
                            .px_4()
                            .pt_3()
                            .gap_4()
                            .items_center()
                            .child(self.tabs.clone())
                            .child(div().flex_1())
                            .child(div().text_sm().opacity(0.7).font_semibold().child("Ombor · Касса №1")),
                    )
                    .child(div().flex_1().min_h_0().child(content)),
            )
            // Тосты рисуются поверх всего, включая диалоги.
            .child(deferred(self.toasts.clone()).with_priority(100))
    }
}

fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("f1", ShowSale, None),
        KeyBinding::new("f2", ShowGoods, None),
        KeyBinding::new("f3", ShowSettings, None),
        KeyBinding::new("f12", ToggleFrameStats, None),
        KeyBinding::new("f11", PrintFrameStats, None),
        #[cfg(target_os = "macos")]
        KeyBinding::new("cmd-q", Quit, None),
    ]);
    sale::bind_keys(cx);
}

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn,gpui::text_system=error")).init();
    let timing = Rc::new(Timing {
        start: Instant::now(),
        print: std::env::var_os("KASSA_TIMING").is_some(),
        exit_after_first_frame: std::env::var_os("KASSA_EXIT_AFTER_FIRST_FRAME").is_some(),
    });

    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(move |cx| {
            cx.text_system()
                .add_fonts(FONTS.iter().map(|f| Cow::Borrowed(*f)).collect())
                .expect("Onest fonts");
            gpui_kit::init(cx);
            Theme::change(ThemeMode::Light, None, cx);
            let look = Look::from_env();
            look.apply(None, cx);
            bind_keys(cx);
            cx.on_action(|_: &Quit, cx| cx.quit());
            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();

            let bounds = Bounds::centered(None, size(px(1280.), px(800.)), cx);
            let timing = timing.clone();
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    titlebar: Some(TitlebarOptions {
                        title: Some("Ombor Kassa (GPUI)".into()),
                        ..Default::default()
                    }),
                    window_background: if look.window_blur {
                        WindowBackgroundAppearance::Blurred
                    } else {
                        WindowBackgroundAppearance::Opaque
                    },
                    window_min_size: Some(size(px(960.), px(600.))),
                    ..Default::default()
                },
                cx,
                move |window, cx| cx.new(|cx| KassaApp::new(timing, window, cx)),
            )
            .detach_and_log_err(cx);
            cx.activate(true);
        });
}
