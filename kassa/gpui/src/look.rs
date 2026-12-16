//! «Liquid Glass» в пределах того, что умеет GPUI 0.3, и пружины.
//!
//! В GPUI 0.3 нет backdrop-filter и нет пользовательских шейдеров: сцена состоит из
//! quad (заливка цветом или градиентом из 2 точек, скругления, рамка), shadow (внешние и
//! внутренние тени с гауссовым размытием), path, спрайтов текста и картинок.
//! Поэтому стекло здесь — полупрозрачная заливка поверх плавного градиентного фона,
//! светлый блик-рамка сверху-слева (внутренняя тень со смещением), внутреннее свечение
//! у краёв вместо преломления, мягкая внешняя тень. Размытие окна целиком (рабочий стол
//! за окном) делает ОС: WindowBackgroundAppearance::Blurred / MicaBackdrop.

use gpui_kit::component::Theme;
use gpui_kit::*;
use std::time::{Duration, Instant};

/// Настройки внешнего вида. В «Настройках» один переключатель «Стекло и анимации», как в окне
/// на Tauri; он хранится в папке программы (screen.json). Переменные окружения KASSA_GLASS=0,
/// KASSA_MOTION=0, KASSA_WINDOW_BLUR=1 сильнее сохранённого.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Look {
    pub glass: bool,
    pub motion: bool,
    pub window_blur: bool,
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
            .and_then(|v| v["glass"].as_bool())
            .unwrap_or(true);
        Self {
            glass: flag("KASSA_GLASS").unwrap_or(saved),
            motion: flag("KASSA_MOTION").unwrap_or(saved),
            window_blur: flag("KASSA_WINDOW_BLUR").unwrap_or(false),
        }
    }

    /// Запоминает переключатель «Стекло и анимации».
    pub fn save(self, dir: &std::path::Path) -> std::io::Result<()> {
        std::fs::create_dir_all(dir)?;
        std::fs::write(dir.join(FILE), serde_json::json!({"glass": self.glass && self.motion}).to_string())
    }

    pub fn get(cx: &App) -> Look {
        *cx.global::<Look>()
    }

    /// Применяет настройки к теме, анимациям и окну.
    pub fn apply(self, window: Option<&mut Window>, cx: &mut App) {
        cx.set_global(self);
        // gpui сам останавливает with_animation / with_spring и анимации gpui-component.
        cx.set_reduce_motion(!self.motion);
        let glass = self.glass;
        Theme::update(cx, |theme| {
            theme.font_family = "Onest".into();
            theme.font_size = px(16.);
            // Каретка мигает 10 с после последнего ввода, потом стоит: в простое кадров нет вообще.
            theme.cursor_blink = gpui_kit::component::input::CursorBlink::blinking(Duration::from_millis(500))
                .with_idle_timeout(Duration::from_secs(10));
            if glass {
                let white = |a: f32| hsla(0., 0., 1., a);
                theme.background = white(0.0);
                theme.input = white(0.65);
                theme.border = white(0.55);
                theme.table = white(0.38);
                theme.table_even = white(0.22);
                theme.table_head = white(0.30);
                theme.table_row_border = white(0.45);
                theme.table_hover = white(0.55);
                theme.table_active = hsla(0.66, 0.7, 0.6, 0.22);
                theme.overlay = hsla(0.68, 0.35, 0.18, 0.28);
                theme.radius = px(12.);
                theme.radius_lg = px(22.);
                theme.motion.easing_enter = spring_easing_stops(SMOOTH);
                theme.motion.duration_normal = settle(SMOOTH);
                theme.motion.distance_short = rems(1.5);
            } else {
                // Простой вид для слабых компьютеров: без прозрачности и движения, но не голый —
                // белые панели на мягком фоне, у полей видимая рамка и без фокуса.
                let defaults = Theme::default();
                theme.background = hsla(0., 0., 1., 1.);
                theme.input = hsla(0.66, 0.08, 0.78, 1.);
                theme.border = hsla(0.66, 0.08, 0.86, 1.);
                theme.table = defaults.table;
                theme.table_even = defaults.table_even;
                theme.table_head = defaults.table_head;
                theme.table_row_border = defaults.table_row_border;
                theme.table_hover = defaults.table_hover;
                theme.table_active = defaults.table_active;
                theme.overlay = defaults.overlay;
                theme.radius = defaults.radius;
                theme.radius_lg = defaults.radius_lg;
            }
        });
        if let Some(window) = window {
            window.set_background_appearance(if self.window_blur {
                WindowBackgroundAppearance::Blurred
            } else {
                WindowBackgroundAppearance::Opaque
            });
            window.refresh();
        }
    }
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
    /// Полосы, кнопки, поля: blur 4.2, тень 0.16 / 16 / y 6.
    Regular,
    /// Панели: blur 11, тень 0.26 / 34 / y 14.
    Thick,
    /// Диалоги и тосты поверх таблиц и текста: тени как у Thick, но заливка почти
    /// непрозрачная. Без размытия фона полупрозрачное стекло над текстом читается плохо,
    /// поэтому «матовость» здесь даёт непрозрачность, а не blur.
    Overlay,
}

fn shadow(color: Hsla, x: f32, y: f32, blur: f32, spread: f32, inset: bool) -> BoxShadow {
    BoxShadow { color, offset: point(px(x), px(y)), blur_radius: px(blur), spread_radius: px(spread), inset }
}

/// Тени стекла: внешняя мягкая тень, блик 0.8 px сверху-слева, слабый блик снизу-справа,
/// внутреннее свечение ~17 px вместо преломления у края.
pub fn glass_shadows(kind: Glass) -> Vec<BoxShadow> {
    let black = |a: f32| hsla(0.68, 0.4, 0.12, a);
    let white = |a: f32| hsla(0., 0., 1., a);
    let (drop, glow) = match kind {
        Glass::Regular => (shadow(black(0.16), 0., 6., 16., 0., false), shadow(white(0.30), 0., 0., 17., 0., true)),
        Glass::Thick | Glass::Overlay => {
            (shadow(black(0.26), 0., 14., 34., 0., false), shadow(white(0.34), 0., 0., 22., 0., true))
        }
    };
    vec![
        drop,
        // Блик к источнику света сверху-слева: интенсивность 0.75, ширина 0.8 px.
        shadow(white(0.75), 0.8, 0.8, 0.6, 0., true),
        // Отражённый свет снизу-справа.
        shadow(white(0.28), -0.8, -0.8, 0.6, 0., true),
        glow,
    ]
}

/// Заливка стекла: полупрозрачный белый с лёгким бликом сверху-слева.
pub fn glass_fill(kind: Glass) -> Background {
    let (top, bottom) = match kind {
        Glass::Regular => (0.40, 0.18),
        Glass::Thick => (0.58, 0.36),
        Glass::Overlay => (0.985, 0.965),
    };
    linear_gradient(150., linear_color_stop(hsla(0., 0., 1., top), 0.), linear_color_stop(hsla(0.62, 0.3, 0.97, bottom), 1.))
}

/// Делает из div стеклянную (или, если стекло выключено, обычную плоскую) панель.
pub fn glass<E: Styled>(el: E, kind: Glass, radius: Pixels, cx: &App) -> E {
    if Look::get(cx).glass {
        el.bg(glass_fill(kind)).rounded(radius).border_1().border_color(hsla(0., 0., 1., 0.38)).shadow(glass_shadows(kind))
    } else {
        // Непрозрачная белая панель с тонкой рамкой и одной мягкой тенью: рисуется так же дёшево,
        // как плоская, но держит вид стеклянного режима.
        el.bg(hsla(0., 0., 1., 1.)).rounded(radius).border_1().border_color(hsla(0.66, 0.08, 0.88, 1.)).shadow(vec![shadow(
            hsla(0.66, 0.3, 0.25, 0.08),
            0.,
            2.,
            10.,
            0.,
            false,
        )])
    }
}

/// Большое поле ввода (сканер, поиск). Со стеклом — одно светлое поле с тонкой рамкой поверх фона:
/// без стеклянной обёртки и второй рамки, текст не прилипает к краю. Без стекла — как в теме.
pub fn field(input: gpui_kit::component::input::Input, cx: &App) -> gpui_kit::component::input::Input {
    if !Look::get(cx).glass {
        return input;
    }
    input.bg(hsla(0., 0., 1., 0.86)).border_color(hsla(0.66, 0.12, 0.74, 0.9)).rounded(px(14.)).px(px(16.)).shadow(vec![
        shadow(hsla(0.68, 0.35, 0.2, 0.10), 0., 2., 10., 0., false),
    ])
}

/// Спокойный градиент индиго → персик за стеклом, с двумя мягкими пятнами (размытые тени).
pub fn backdrop(cx: &App) -> Div {
    let look = Look::get(cx);
    if !look.glass {
        // Тот же градиент, только светлее и без пятен: один слой, без размытых теней.
        return div().absolute().inset_0().bg(linear_gradient(
            125.,
            linear_color_stop(hsla(0.665, 0.30, 0.90, 1.), 0.),
            linear_color_stop(hsla(0.065, 0.55, 0.92, 1.), 1.),
        ));
    }
    let alpha = if look.window_blur { 0.72 } else { 1.0 };
    let blob = |color: Hsla, x: f32, y: f32, size: f32| {
        div().absolute().left(relative(x)).top(relative(y)).size(px(size)).rounded_full().shadow(vec![shadow(
            color,
            0.,
            0.,
            size * 0.9,
            size * 0.35,
            false,
        )])
    };
    div()
        .absolute()
        .inset_0()
        .overflow_hidden()
        .bg(linear_gradient(
            125.,
            linear_color_stop(hsla(0.665, 0.42, 0.60, alpha), 0.),
            linear_color_stop(hsla(0.065, 0.78, 0.74, alpha), 1.),
        ))
        .child(blob(hsla(0.73, 0.55, 0.72, 0.55 * alpha), 0.62, -0.15, 420.))
        .child(blob(hsla(0.03, 0.85, 0.80, 0.50 * alpha), 0.05, 0.62, 380.))
        .child(blob(hsla(0.58, 0.55, 0.80, 0.35 * alpha), 0.35, 0.30, 300.))
}
