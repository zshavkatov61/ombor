//! Окно кассы: вход или работа, верхняя строка (вкладки, место, кассир, обновление, связь),
//! вкладки, клавиши F2 и F9, события кассы (refresh и show в app.js), экран обновления поверх всего.

use crate::bridge::{self, Net, Status};
use crate::docs::DocsView;
use crate::goods::GoodsView;
use crate::history::HistoryView;
use crate::icons;
use crate::login::{LoggedIn, LoginView};
use crate::look::{self, Glass, Look, Spring1D};
use crate::order::OrderView;
use crate::profile;
use crate::receive::ReceiveView;
use crate::sale::SaleView;
use crate::settings::SettingsView;
use crate::supply::SupplyView;
use crate::toast::{self, Toasts};
use crate::update;
use gpui_kit::component::{ActiveTheme as _, Colorize as _, StyledExt as _, WindowExt as _, h_flex, tooltip::Tooltip, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use kassa::app::Event;
use kassa::i18n::{self, Locale};
use kassa::{msg, t};
use std::time::{Duration, Instant};

actions!(kassa, [Home, Pay, Quit, ToggleFrameStats, PrintFrameStats]);

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("f2", Home, Some("Kassa")),
        KeyBinding::new("f9", Pay, Some("Kassa")),
        KeyBinding::new("f12", ToggleFrameStats, None),
        KeyBinding::new("f11", PrintFrameStats, None),
        #[cfg(target_os = "macos")]
        KeyBinding::new("cmd-q", Quit, None),
    ]);
}

/// Оверлей GPUI со временем кадров (только со сборкой `--features profiler`).
fn toggle_frame_stats(window: &mut Window) {
    #[cfg(feature = "profiler")]
    window.cycle_debug_frame_overlay_mode();
    #[cfg(not(feature = "profiler"))]
    let _ = window;
}

/// Печатает в stdout гистограммы кадров (нужен `--features profiler`).
fn print_frame_stats(window: &mut Window) {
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
    }
    #[cfg(not(feature = "profiler"))]
    {
        let _ = window;
        println!("frame stats need --features profiler");
    }
}

/// Вкладки. Одна программа: что показать, решает вход (магазин работает кассой, склад принимает товар).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    Sale,
    Order,
    Supply,
    Goods,
    History,
    Settings,
    Receive,
    Docs,
}

/// Подписи вкладок — ключи перевода: на экране они на языке кассы (i18n::t).
const STORE: [(Tab, &str); 6] = [
    (Tab::Sale, msg!("Касса")),
    (Tab::Order, msg!("Заказ со склада")),
    (Tab::Supply, msg!("Поставки")),
    (Tab::Goods, msg!("Товары")),
    (Tab::History, msg!("Чеки")),
    (Tab::Settings, msg!("Настройки")),
];
const WAREHOUSE: [(Tab, &str); 4] = [
    (Tab::Receive, msg!("Приход")),
    (Tab::Goods, msg!("Остатки")),
    (Tab::Docs, msg!("Приходы")),
    (Tab::Settings, msg!("Настройки")),
];

fn tabs_of(warehouse: bool) -> &'static [(Tab, &'static str)] {
    if warehouse { &WAREHOUSE } else { &STORE }
}

/// Окно кассы целиком, общее для экранов: через него перечитывают состояние и переходят по вкладкам.
pub struct Shell(pub WeakEntity<KassaApp>);
impl Global for Shell {}

pub fn get(cx: &App) -> Option<Entity<KassaApp>> {
    cx.try_global::<Shell>().and_then(|shell| shell.0.upgrade())
}

/// Перечитать состояние кассы (refresh() в app.js).
pub fn refresh(window: &mut Window, cx: &mut App) {
    if let Some(app) = get(cx) {
        app.update(cx, |app, cx| app.refresh(window, cx));
    }
}

/// Перечитать состояние и потом сделать then (await refresh() в app.js).
pub fn refresh_then(
    window: &mut Window,
    cx: &mut App,
    then: impl FnOnce(&mut KassaApp, &mut Window, &mut Context<KassaApp>) + 'static,
) {
    if let Some(app) = get(cx) {
        app.update(cx, |app, cx| app.refresh_and(window, cx, Some(Box::new(then))));
    }
}

/// Курсор в сканер открытой вкладки после окна (`$("scan")?.focus()` в app.js). Нельзя звать
/// изнутри update экрана вкладки: экран обновляется ещё раз.
pub fn focus_scan(window: &mut Window, cx: &mut App) {
    if let Some(app) = get(cx) {
        app.update(cx, |app, cx| app.focus_current(window, cx));
    }
}

/// Открывает вкладку (show() в app.js).
pub fn show_tab(tab: Tab, window: &mut Window, cx: &mut App) {
    if let Some(app) = get(cx) {
        app.update(cx, |app, cx| app.show(tab, window, cx));
    }
}

/// Поставки с выбранной поставкой (show("supply", id) после заявки на склад).
pub fn show_supply(selected: i64, window: &mut Window, cx: &mut App) {
    if let Some(app) = get(cx) {
        app.update(cx, |app, cx| app.show_with(Tab::Supply, Some(selected), window, cx));
    }
}

/// Поставить найденное обновление («Обновить», «Обновить сейчас»): update_install и перечитать.
pub fn install_update(window: &mut Window, cx: &mut App) {
    if let Some(app) = get(cx) {
        app.update(cx, |app, cx| app.install_update(window, cx));
    }
}

/// Сервер сменён: чек и заявка на склад собирались из каталога прежнего сервера, вход рисуется заново.
pub fn server_changed(window: &mut Window, cx: &mut App) {
    if let Some(app) = get(cx) {
        app.update(cx, |app, cx| {
            app.sale.update(cx, |sale, cx| sale.clear(cx));
            app.order.update(cx, |order, cx| order.forget(cx));
            app.refresh_and(
                window,
                cx,
                Some(Box::new(|app: &mut KassaApp, window: &mut Window, cx: &mut Context<KassaApp>| {
                    if !Status::get(cx).logged_in {
                        app.draw_login(window, cx);
                    }
                })),
            );
        });
    }
}

/// Язык сменили (на входе или в настройках): касса уже говорит на новом, экраны рисуются заново
/// на месте. Чек, заявка на склад, проверка поставки, черновик прихода и набранное в полях живут в
/// экранах и не трогаются; вкладки меряются заново, списки настроек получают новые подписи.
pub fn language_changed(window: &mut Window, cx: &mut App) {
    if let Some(app) = get(cx) {
        app.update(cx, |app, cx| app.relabel(window, cx));
    }
}

type Then = Box<dyn FnOnce(&mut KassaApp, &mut Window, &mut Context<KassaApp>)>;

pub struct TabSelected(pub Tab);

/// Стеклянная полоса вкладок. Активная вкладка — «капля»: центр и ширина на разных пружинах
/// (SMOOTH и BOUNCY), а пока капля едет, она растягивается пропорционально скорости.
pub struct GlassTabs {
    warehouse: bool,
    selected: usize,
    /// Ширина каждой вкладки по её тексту (считается при отрисовке) и для какого языка и ширины
    /// окна (и шрифта оформления) она посчитана: другой язык, узкое окно или шрифт — ширины заново.
    widths: Vec<f32>,
    measured: Option<(Locale, bool, bool, look::Skin)>,
    center: Spring1D,
    width: Spring1D,
    placed: bool,
}

/// Полоса вкладок как .tabbar в glass.css: поля 4, между вкладками 2, вкладка 40 в высоту и
/// по 16 слева и справа от текста; в окне уже 1180 (и с длинными узбекскими подписями) — по 8,
/// как @media (max-width: 1180px) в style.css, чтобы верхняя строка помещалась и в 1000.
const TAB_PAD: f32 = 4.;
const TAB_GAP: f32 = 2.;
const TAB_H: f32 = 40.;
const TAB_SIDE: f32 = 16.;
const TAB_SIDE_NARROW: f32 = 8.;
const NARROW: f32 = 1180.;
/// «Ombor» в верхней строке есть у каждого оформления, пока окно не почти наименьшей ширины (1000):
/// там связь важнее названия, иначе её вытолкнет за край. Та же граница в style.css.
const BRAND_FROM: f32 = 1060.;
/// Значки вкладок Полночи: в окне уже их нет, в looks.css тоже.
const ICONS_FROM: f32 = 1200.;

impl EventEmitter<TabSelected> for GlassTabs {}

impl GlassTabs {
    fn new() -> Self {
        Self {
            warehouse: false,
            selected: 0,
            widths: Vec::new(),
            measured: None,
            center: Spring1D::new(look::SMOOTH, 0.),
            width: Spring1D::new(look::BOUNCY, 0.),
            placed: false,
        }
    }

    fn geometry(&self, ix: usize) -> Option<(f32, f32)> {
        let width = *self.widths.get(ix)?;
        let left: f32 = TAB_PAD + self.widths[..ix].iter().map(|w| w + TAB_GAP).sum::<f32>();
        Some((left + width / 2.0, width))
    }

    fn set_role(&mut self, warehouse: bool, cx: &mut Context<Self>) {
        if self.warehouse != warehouse {
            self.warehouse = warehouse;
            self.widths.clear();
            self.placed = false;
        }
        cx.notify();
    }

    fn select(&mut self, tab: Tab, cx: &mut Context<Self>) {
        let Some(ix) = tabs_of(self.warehouse).iter().position(|(t, _)| *t == tab) else {
            return;
        };
        if ix == self.selected && self.placed {
            return;
        }
        self.selected = ix;
        if let Some((c, w)) = self.geometry(ix) {
            let animate = Look::get(cx).moving() && self.placed;
            self.center.set_target(c, animate);
            self.width.set_target(w, animate);
        }
        cx.notify();
    }
}

/// Как выглядит меню оформления (looks.css): стеклянная полоса с каплей (обычное), вкладки с чертой
/// снизу (Риштан), плоские вкладки в белой шапке (Деловая), колонка слева со значками над подписями
/// (Графит, Лента) и тёмный «док» внизу (Витрина).
#[derive(Clone, Copy, PartialEq, Eq)]
enum TabsKind {
    Glass,
    Underline,
    Flat,
    Rail,
    Dock,
}

fn tabs_kind(skin: look::Skin) -> TabsKind {
    match skin {
        look::Skin::Rishtan => TabsKind::Underline,
        look::Skin::Business => TabsKind::Flat,
        look::Skin::Graphite | look::Skin::Tape => TabsKind::Rail,
        look::Skin::Showcase => TabsKind::Dock,
        _ => TabsKind::Glass,
    }
}

/// Значок вкладки в стеклянной полосе (Полночь, Ледяная витрина): ширина значка и промежуток до подписи.
fn inline_icon(skin: look::Skin) -> Option<(f32, f32)> {
    skin.tab_icons().then_some((20., if skin == look::Skin::Midnight { 6. } else { 8. }))
}

impl Render for GlassTabs {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *look::colors(cx);
        match tabs_kind(p.skin) {
            TabsKind::Glass => self.render_glass(window, cx).into_any_element(),
            kind => self.render_plain(kind, window, &p, cx).into_any_element(),
        }
    }
}

impl GlassTabs {
    /// Вкладки без капли: ширина по содержимому, выбранная — своим цветом (looks.css).
    fn render_plain(&self, kind: TabsKind, window: &Window, p: &look::Palette, cx: &mut Context<Self>) -> Div {
        let narrow = f32::from(window.viewport_size().width) < NARROW;
        let side = if narrow { TAB_SIDE_NARROW } else { TAB_SIDE };
        let (rail, dock) = (look::rail(p), look::dock(p));
        let items = tabs_of(self.warehouse).iter().enumerate().map(|(ix, (tab, label))| {
            let active = ix == self.selected;
            let tab = *tab;
            let label = i18n::t(label);
            let icon = move |size: f32, color: Hsla| svg().path(icons::tab(tab)).flex_none().size(px(size)).text_color(color);
            let el = div()
                .id(("tab", ix))
                .role(Role::Tab)
                .aria_label(label.clone())
                .aria_selected(active)
                .cursor_pointer()
                .on_click(cx.listener(move |_, _, _, cx| cx.emit(TabSelected(tab))));
            match kind {
                // Риштан: черта снизу цвета отметок, подпись тем же цветом.
                TabsKind::Underline => {
                    let color = if active { p.accent_2 } else { p.ink_2 };
                    el.h(px(TAB_H))
                        .px(px(2.))
                        .flex()
                        .items_center()
                        .whitespace_nowrap()
                        .border_b(px(3.))
                        .border_color(if active { p.accent_2 } else { hsla(0., 0., 0., 0.) })
                        .text_color(color)
                        .when(active, |el| el.font_bold())
                        .child(label)
                }
                // Деловая: выбранная на светло-серой плашке, полужирная.
                TabsKind::Flat => el
                    .h(px(TAB_H))
                    .px(px(side))
                    .flex()
                    .items_center()
                    .rounded(px(12.))
                    .whitespace_nowrap()
                    .text_color(if active { p.ink } else { p.ink_2 })
                    .when(active, |el| el.bg(p.paper_2).font_bold())
                    .when(!active, |el| el.hover(|el| el.bg(p.glass_hover)))
                    .child(label),
                // Колонка слева: значок 24 над подписью, подпись переносится.
                TabsKind::Rail => {
                    let color = if active { rail.on } else { rail.ink };
                    el.w_full()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(px(6.))
                        .py(px(10.))
                        .px(px(2.))
                        .rounded(px(14.))
                        .text_size(px(12.))
                        .line_height(px(15.))
                        .text_color(color)
                        .when(active, |el| el.bg(rail.on_bg).font_semibold())
                        .when(!active, |el| el.hover(|el| el.bg(rail.on_bg.opacity(rail.on_bg.a * 0.6))))
                        .child(icon(24., color))
                        .child(div().w_full().text_center().child(label))
                }
                // Док: значок и подпись в строку, выбранная — коралловая плашка.
                TabsKind::Dock | TabsKind::Glass => {
                    let color = if active { dock.on_ink } else { dock.ink };
                    el.h(px(46.))
                        .px(px(side))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .rounded(px(16.))
                        .whitespace_nowrap()
                        .text_color(color)
                        .when(active, |el| el.bg(dock.on).font_bold())
                        .when(!active, |el| el.hover(|el| el.bg(hsla(0., 0., 1., 0.08))))
                        .child(icon(20., color))
                        .child(label)
                }
            }
        });
        match kind {
            TabsKind::Underline => h_flex().flex_none().gap(px(24.)).children(items),
            TabsKind::Flat => h_flex().flex_none().gap(px(TAB_GAP)).children(items),
            TabsKind::Rail => v_flex().w_full().p(px(8.)).gap(px(4.)).children(items),
            TabsKind::Dock | TabsKind::Glass => h_flex()
                .flex_none()
                .p(px(6.))
                .gap(px(TAB_GAP))
                .rounded(px(22.))
                .bg(dock.bg)
                .shadow(vec![look::shadow(hsla(80. / 360., 0.15, 0.12, 0.25), 0., 10., 30., 0., false)])
                .children(items),
        }
    }

    /// Стеклянная полоса с каплей под выбранной вкладкой (обычное и большинство оформлений).
    fn render_glass(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let tabs = tabs_of(self.warehouse);
        let narrow = f32::from(window.viewport_size().width) < NARROW;
        let p = *look::colors(cx);
        let wide = f32::from(window.viewport_size().width) >= ICONS_FROM;
        let icon = inline_icon(p.skin).filter(|_| wide || p.skin != look::Skin::Midnight);
        // Полночь: поля 10 и значок; витрины: вкладки выше (46).
        let side = match p.skin {
            look::Skin::Midnight => 10.,
            _ if narrow => TAB_SIDE_NARROW,
            _ => TAB_SIDE,
        };
        let tab_h = if p.skin == look::Skin::IceShowcase { 46. } else { TAB_H };
        // Ширина зависит и от шрифта оформления.
        let measure = (i18n::locale(), narrow, icon.is_some(), p.skin);
        if self.widths.len() != tabs.len() || self.measured != Some(measure) {
            // Ширина вкладки = ширина её текста шрифтом окна + поля (+ значок). Язык сменили или окно
            // стало уже: капля встаёт под новую ширину сразу, без пружины.
            let style = window.text_style();
            let size = style.font_size.to_pixels(window.rem_size());
            let extra = icon.map_or(0., |(w, gap)| w + gap);
            self.widths = tabs
                .iter()
                .map(|(_, label)| {
                    let label = i18n::t(label);
                    let runs = [style.to_run(label.len())];
                    let line = window.text_system().shape_line(SharedString::from(label), size, &runs, None);
                    (f32::from(line.width) + 2. * side + extra).ceil()
                })
                .collect();
            self.measured = Some(measure);
            self.placed = false;
        }
        if !self.placed
            && let Some((c, w)) = self.geometry(self.selected)
        {
            self.center.set_target(c, false);
            self.width.set_target(w, false);
            self.placed = true;
        }
        let now = Instant::now();
        let (center, velocity) = self.center.tick(now);
        let (width, _) = self.width.tick(now);
        if self.center.moving() || self.width.moving() {
            // Кадры идут только пока пружины не успокоились, потом CPU снова ~0.
            window.request_animation_frame();
        }
        let stretch = (velocity.abs() * 0.045).min(width * 0.55);
        let pill_w = width + stretch;
        let pill_h = tab_h - (stretch * 0.05).min(6.);

        // Капля под выбранной вкладкой (.tab-knob): в покое плотная, с ободком и тенью. В простом
        // виде — тёмная плашка со светлым текстом (--plain-tab-on).
        let knob = if !p.glass {
            vec![]
        } else if p.dark {
            vec![
                look::shadow(hsla(0., 0., 1., 0.3), 0.6, 0.6, 0.4, 0., true),
                look::shadow(hsla(0., 0., 1., 0.08), 0., 0., 0.4, 0.6, true),
                look::shadow(hsla(0., 0., 0., 0.45), 0., 0., 0., 0.5, false),
                look::shadow(p.shadow_regular.opacity(0.35), 0., 2.5, 9., 0., false),
            ]
        } else {
            vec![
                look::shadow(hsla(0., 0., 1., 1.), 0.6, 0.6, 0.4, 0., true),
                look::shadow(hsla(0., 0., 1., 0.3), 0., 0., 0.4, 0.6, true),
                look::shadow(hsla(20. / 360., 0.6, 0.1, 0.12), 0., 0., 0., 0.5, false),
                look::shadow(p.shadow_regular.opacity(0.15), 0., 2.5, 9., 0., false),
            ]
        };
        let pill = div()
            .absolute()
            .left(px(center - pill_w / 2.))
            .top(px(TAB_PAD + (tab_h - pill_h) / 2.))
            .w(px(pill_w))
            .h(px(pill_h))
            .rounded_full()
            .map(|el| if p.glass { el.child(look::glass_layer(p.knob, knob, px(tab_h / 2.))) } else { el.bg(p.tab_on) });
        // Короб: выбранная вкладка в рамке цвета текста.
        let boxed = p.skin == look::Skin::Box;

        let items = tabs.iter().enumerate().map(|(ix, (tab, label))| {
            let active = ix == self.selected;
            let tab = *tab;
            let label = i18n::t(label);
            let color = if !active {
                p.ink_2
            } else if p.glass {
                p.ink
            } else {
                p.tab_on_ink
            };
            div()
                .id(("tab", ix))
                .role(Role::Tab)
                .aria_label(label.clone())
                .aria_selected(active)
                .w(px(self.widths.get(ix).copied().unwrap_or(96.)))
                .h(px(tab_h))
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .cursor_pointer()
                .whitespace_nowrap()
                .text_color(color)
                .when(!active, |el| el.hover(|el| el.bg(p.glass_hover)))
                .when(active && boxed, |el| el.shadow(vec![look::shadow(p.ink, 0., 0., 0., 2., true)]))
                .when_some(icon, |el, (size, gap)| {
                    el.gap(px(gap)).child(svg().path(icons::tab(tab)).flex_none().size(px(size)).text_color(color))
                })
                .child(label)
                .on_click(cx.listener(move |_, _, _, cx| cx.emit(TabSelected(tab))))
        });

        look::glass(h_flex().relative().flex_none().p(px(TAB_PAD)).gap(px(TAB_GAP)), Glass::Regular, px(24.), cx)
            .child(pill)
            .children(items)
    }
}

pub struct KassaApp {
    /// Последнее состояние кассы. None — ещё не прочитано.
    status: Option<Status>,
    login: Option<Entity<LoginView>>,
    tabs: Entity<GlassTabs>,
    tab: Tab,
    pub sale: Entity<SaleView>,
    order: Entity<OrderView>,
    supply: Entity<SupplyView>,
    goods: Entity<GoodsView>,
    history: Entity<HistoryView>,
    settings: Entity<SettingsView>,
    receive: Entity<ReceiveView>,
    docs: Entity<DocsView>,
    toasts: Entity<Toasts>,
    focus: FocusHandle,
    /// Кассир вверху: кнопка «Профиль», до неё доходят клавишей Tab.
    who_focus: FocusHandle,
    /// Мышь над кассиром и над связью: стекло светлеет, у связи проступает рамка.
    who_hovered: bool,
    net_hovered: bool,
    /// Окно «Вышла новая версия» уже показывали для этой версии (askedAbout в app.js).
    asked_about: String,
    /// Кнопка «Обновить» на экране обновления.
    update_focus: FocusHandle,
    /// Экран обновления закрывал окно при прошлой проверке (смена — перевести курсор).
    blocked: bool,
    /// Раз в секунду смотрит, не пора ли показать обновление (чек опустел, окно закрылось).
    watching: bool,
    /// «Обновить» нажата, ответ ещё не пришёл.
    installing: bool,
    syncing: bool,
    refreshing: bool,
    /// Пока шло чтение состояния, его попросили ещё раз (и что сделать после).
    again: Option<Vec<Then>>,
    _subs: Vec<Subscription>,
}

impl KassaApp {
    pub fn new(events: futures::channel::mpsc::UnboundedReceiver<Event>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.set_global(Shell(cx.entity().downgrade()));
        let toasts = cx.new(|_| Toasts::new());
        cx.set_global(toast::ToastHost(toasts.clone()));
        let tabs = cx.new(|_| GlassTabs::new());
        let sale = cx.new(|cx| SaleView::new(window, cx));
        let order = cx.new(|cx| OrderView::new(window, cx));
        let supply = cx.new(SupplyView::new);
        let goods = cx.new(|cx| GoodsView::new(window, cx));
        let history = cx.new(|cx| HistoryView::new(window, cx));
        let settings = cx.new(|cx| SettingsView::new(window, cx));
        let receive = cx.new(|cx| ReceiveView::new(window, cx));
        let docs = cx.new(|_| DocsView::new());
        let subs = vec![
            cx.subscribe_in(&tabs, window, |this, _, event: &TabSelected, window, cx| this.show(event.0, window, cx)),
            // Закрыли программу посреди проверки поставки или прихода: набранное не теряется.
            cx.on_app_quit(|this, cx| {
                this.save_on_quit(cx);
                async {}
            }),
            // Тема «как в системе» меняется вместе с системой, сразу.
            cx.observe_window_appearance(window, |_, window, cx| Look::follow_system(window, cx)),
        ];
        // События кассы: после каждого состояние перечитывается (listen(...) → refresh в app.js).
        cx.spawn_in(window, async move |this, cx| {
            use futures::StreamExt as _;
            let mut events = events;
            while let Some(event) = events.next().await {
                // Несколько событий подряд — одно перечитывание.
                let mut last = event;
                let mut transfers = event == Event::Transfers;
                while let Ok(more) = events.try_recv() {
                    transfers |= more == Event::Transfers;
                    last = more;
                }
                if std::env::var_os("KASSA_LOG_EVENTS").is_some() {
                    eprintln!("event: {last:?}{}", if transfers { " (поставки)" } else { "" });
                }
                let updated = this.update_in(cx, |this, window, cx| {
                    this.refresh(window, cx);
                    if transfers {
                        this.transfers_changed(window, cx);
                    }
                });
                if updated.is_err() {
                    break;
                }
            }
        })
        .detach();
        // Окно закрывают крестиком: то же сохранение, пока экраны ещё живы.
        let closing = cx.entity().downgrade();
        window.on_window_should_close(cx, move |_, cx| {
            if let Some(app) = closing.upgrade() {
                app.update(cx, |app, cx| app.save_on_quit(cx));
            }
            true
        });
        let mut app = Self {
            status: None,
            login: None,
            tabs,
            tab: Tab::Sale,
            sale,
            order,
            supply,
            goods,
            history,
            settings,
            receive,
            docs,
            toasts,
            focus: cx.focus_handle(),
            who_focus: cx.focus_handle().tab_stop(true),
            who_hovered: false,
            net_hovered: false,
            asked_about: String::new(),
            update_focus: cx.focus_handle(),
            blocked: false,
            watching: false,
            installing: false,
            syncing: false,
            refreshing: false,
            again: None,
            _subs: subs,
        };
        app.refresh(window, cx);
        app
    }

    pub fn refresh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.refresh_and(window, cx, None)
    }

    /// Последний шанс записать отложенное: ход проверки поставки, поставщик прихода.
    fn save_on_quit(&self, cx: &mut App) {
        self.supply.update(cx, |supply, cx| supply.save_on_quit(cx));
        self.receive.update(cx, |receive, cx| receive.save_on_quit(cx));
    }

    fn refresh_and(&mut self, window: &mut Window, cx: &mut Context<Self>, then: Option<Then>) {
        if self.refreshing {
            self.again.get_or_insert_with(Vec::new).extend(then);
            return;
        }
        self.refreshing = true;
        bridge::run(
            window,
            cx,
            |kassa| kassa.status().and_then(Status::read),
            move |this, status, window, cx| {
                this.refreshing = false;
                match status {
                    Ok(status) => this.apply(status, window, cx),
                    Err(problem) => toast::fail(problem, cx),
                }
                if let Some(then) = then {
                    then(this, window, cx);
                }
                if let Some(waiting) = this.again.take() {
                    let mut waiting = waiting.into_iter();
                    let first = waiting.next();
                    let rest: Vec<Then> = waiting.collect();
                    if !rest.is_empty() {
                        this.again = Some(rest);
                    }
                    this.refresh_and(window, cx, first);
                }
            },
        );
    }

    fn apply(&mut self, status: Status, window: &mut Window, cx: &mut Context<Self>) {
        let before = self.status.replace(status.clone());
        cx.set_global(status.clone());
        self.show_status(before.as_ref(), &status, window, cx);
        // После экранов: экран обновления забирает курсор у поля, которое они только что выбрали.
        self.draw_update(window, cx);
        // Установка сорвалась, а экрана обновления нет (обновление ещё не обязательное): тостом.
        if !status.update_error.is_empty()
            && before.as_ref().is_none_or(|b| b.update_error != status.update_error)
            && !self.blocking(window, cx)
        {
            toast::fail(status.update_error.clone(), cx);
        }
    }

    /// Вход, вкладки и экраны по новому состоянию (refresh() в app.js).
    fn show_status(&mut self, before: Option<&Status>, status: &Status, window: &mut Window, cx: &mut Context<Self>) {
        if !status.logged_in {
            // Вход рисуется заново, только если до этого его не было (иначе пропадёт набранное).
            if before.is_none_or(|b| b.logged_in) {
                self.draw_login(window, cx);
            }
            cx.notify();
            return;
        }
        self.login = None;
        let first = before.is_none_or(|b| !b.logged_in);
        if first || before.is_some_and(|b| b.role != status.role) {
            self.tabs.update(cx, |tabs, cx| tabs.set_role(status.warehouse(), cx));
            self.show_home(window, cx);
        } else if self.tab == Tab::Sale && before.is_some_and(|b| b.shift.is_some() != status.shift.is_some()) {
            // Смену открыли или закрыли: экран кассы меняется целиком.
            self.show(Tab::Sale, window, cx);
        } else if self.tab == Tab::Docs
            && before.is_some_and(|b| {
                (b.queued_docs, b.refused_docs, &b.last_sync) != (status.queued_docs, status.refused_docs, &status.last_sync)
            })
        {
            // Обмен отправил приход или сервер его не принял: список приходов видит это сразу.
            self.docs.update(cx, |docs, cx| docs.load(window, cx));
        }
        cx.notify();
    }

    // ------------------------------------------------------------------ обновление

    /// Чек пуст и окон нет: обновление может показаться (idle в drawUpdate).
    fn idle(&self, window: &mut Window, cx: &mut App) -> bool {
        self.sale.read(cx).is_empty() && !window.has_active_dialog(cx)
    }

    /// Экран обновления закрывает окно: идёт установка или обновление обязательное и чек пуст.
    fn blocking(&self, window: &mut Window, cx: &mut App) -> bool {
        let status = Status::get(cx);
        let Some(must) = status.update.as_ref().map(|offer| offer.stage == "must") else {
            return false;
        };
        status.updating.is_some() || (must && self.idle(window, cx))
    }

    /// drawUpdate: экран обновления, окно предложения (раз за запуск на версию), курсор.
    fn draw_update(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let blocked = self.blocking(window, cx);
        if blocked && !self.update_focus.is_focused(window) && !window.has_active_dialog(cx) {
            // Поля под экраном недоступны: курсор на «Обновить», Enter нажимает её.
            self.update_focus.focus(window, cx);
        }
        if blocked != self.blocked {
            self.blocked = blocked;
            if !blocked && self.status.as_ref().is_some_and(|s| s.logged_in) {
                self.focus_current(window, cx);
            }
            cx.notify();
        }
        let status = Status::get(cx).clone();
        if let Some(offer) = status.update.clone() {
            if offer.stage == "ask" && status.updating.is_none() && self.idle(window, cx) && self.asked_about != offer.version {
                self.asked_about = offer.version.clone();
                window.defer(cx, move |window, cx| update::ask(offer, window, cx));
            }
            self.watch_update(window, cx);
        }
    }

    /// Пока обновление известно: раз в секунду (без перерисовки) проверить, не опустел ли чек, не
    /// закрылось ли окно и не прошёл ли час отсрочки.
    fn watch_update(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.watching {
            return;
        }
        self.watching = true;
        cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let more = this.update_in(cx, |this, window, cx| {
                    let Some(offer) = Status::get(cx).update.clone() else {
                        this.watching = false;
                        return false;
                    };
                    if update::reminder_due(&offer, chrono::Local::now()) {
                        this.refresh(window, cx);
                    }
                    this.draw_update(window, cx);
                    true
                });
                if !matches!(more, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
    }

    fn install_update(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.installing {
            return;
        }
        self.installing = true;
        cx.notify();
        bridge::run(
            window,
            cx,
            |kassa| kassa.update_install(),
            |this, result, window, cx| {
                this.installing = false;
                if let Err(problem) = result {
                    toast::fail(problem, cx);
                }
                this.refresh(window, cx);
            },
        );
    }

    /// Все экраны заново на новом языке (language_changed).
    fn relabel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.tabs.update(cx, |tabs, cx| {
            tabs.measured = None;
            cx.notify();
        });
        if let Some(login) = &self.login {
            login.update(cx, |_, cx| cx.notify());
        }
        self.sale.update(cx, |_, cx| cx.notify());
        self.order.update(cx, |_, cx| cx.notify());
        self.supply.update(cx, |_, cx| cx.notify());
        self.goods.update(cx, |_, cx| cx.notify());
        self.history.update(cx, |_, cx| cx.notify());
        self.settings.update(cx, |_, cx| cx.notify());
        self.receive.update(cx, |_, cx| cx.notify());
        self.docs.update(cx, |_, cx| cx.notify());
        cx.notify();
        window.refresh();
    }

    pub fn draw_login(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let login = cx.new(|cx| LoginView::new(window, cx));
        cx.subscribe_in(&login, window, |this, _, _: &LoggedIn, window, cx| this.refresh(window, cx)).detach();
        login.update(cx, |login, cx| login.focus(window, cx));
        self.login = Some(login);
        cx.notify();
    }

    fn home(&self, cx: &App) -> Tab {
        tabs_of(Status::get(cx).warehouse())[0].0
    }

    pub fn show_home(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let home = self.home(cx);
        self.show(home, window, cx);
    }

    /// Открывает вкладку (show() в app.js).
    pub fn show(&mut self, tab: Tab, window: &mut Window, cx: &mut Context<Self>) {
        self.show_with(tab, None, window, cx)
    }

    /// Открывает вкладку; selected уходит экрану поставок (какую поставку выбрать).
    fn show_with(&mut self, tab: Tab, selected: Option<i64>, window: &mut Window, cx: &mut Context<Self>) {
        if self.tab == Tab::Supply {
            // Уходим из проверки поставки: отложенное сохранение пишется сразу.
            self.supply.update(cx, |supply, cx| supply.flush(window, cx));
        }
        if self.tab == Tab::Receive {
            // Уходим из прихода: набранные количество, поставщик и комментарий записываются.
            self.receive.update(cx, |receive, cx| receive.flush(window, cx));
        }
        self.tab = tab;
        self.tabs.update(cx, |tabs, cx| tabs.select(tab, cx));
        self.focus.focus(window, cx);
        match tab {
            Tab::Sale => self.sale.update(cx, |sale, cx| sale.shown(window, cx)),
            Tab::Order => self.order.update(cx, |order, cx| order.shown(window, cx)),
            Tab::Supply => self.supply.update(cx, |supply, cx| supply.draw(selected, true, window, cx)),
            Tab::Goods => self.goods.update(cx, |goods, cx| goods.shown(window, cx)),
            Tab::History => self.history.update(cx, |history, cx| history.shown(None, window, cx)),
            Tab::Settings => self.settings.update(cx, |settings, cx| settings.shown(window, cx)),
            Tab::Receive => self.receive.update(cx, |receive, cx| receive.shown(window, cx)),
            Tab::Docs => self.docs.update(cx, |docs, cx| docs.load(window, cx)),
        }
        cx.notify();
    }

    /// Идёт проверка поставки: F2 ведёт к её сканеру, F9 принимает товар.
    fn checking(&self, cx: &App) -> bool {
        self.tab == Tab::Supply && self.supply.read(cx).check().is_some()
    }

    /// Курсор в поле сканера открытой вкладки, а где его нет — в корень окна (клавиши F2/F9).
    pub fn focus_current(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.tab {
            Tab::Sale => self.sale.update(cx, |sale, cx| sale.focus_scan(window, cx)),
            Tab::Goods => self.goods.update(cx, |goods, cx| goods.focus_scan(window, cx)),
            Tab::Supply => self.supply.update(cx, |supply, cx| supply.focus_scan(window, cx)),
            Tab::Receive => self.receive.update(cx, |receive, cx| receive.focus_scan(window, cx)),
            _ => self.focus.focus(window, cx),
        }
    }

    /// Поставки поменялись на сервере: открытый список перерисовывается (не во время проверки).
    fn transfers_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.status.as_ref().is_some_and(|s| s.logged_in) && self.tab == Tab::Supply && !window.has_active_dialog(cx) {
            self.supply.update(cx, |supply, cx| supply.transfers_changed(window, cx));
        }
    }

    fn on_home(&mut self, _: &Home, window: &mut Window, cx: &mut Context<Self>) {
        if !Status::get(cx).logged_in || window.has_active_dialog(cx) || self.blocking(window, cx) {
            return;
        }
        let home = self.home(cx);
        if self.tab == home || self.checking(cx) {
            self.focus_current(window, cx);
        } else {
            self.show(home, window, cx);
        }
    }

    fn on_pay(&mut self, _: &Pay, window: &mut Window, cx: &mut Context<Self>) {
        let (logged_in, shift) = (Status::get(cx).logged_in, Status::get(cx).shift.is_some());
        if !logged_in || window.has_active_dialog(cx) || self.blocking(window, cx) {
            return;
        }
        if self.checking(cx) {
            return self.supply.update(cx, |supply, cx| supply.accept_key(window, cx));
        }
        if self.tab == Tab::Receive {
            return self.receive.update(cx, |receive, cx| receive.post(window, cx));
        }
        if shift && self.tab == Tab::Sale {
            self.sale.update(cx, |sale, cx| sale.ask_payment(window, cx));
        }
    }

    /// Сканер сработал, когда курсор не в поле: первый знак не должен потеряться.
    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let keys = &event.keystroke;
        let Some(text) = keys.key_char.as_ref() else {
            return;
        };
        let plain = !keys.modifiers.control && !keys.modifiers.alt && !keys.modifiers.platform && !keys.modifiers.function;
        if !plain || text.chars().count() != 1 || text.chars().any(char::is_control) {
            return;
        }
        if !Status::get(cx).logged_in || window.has_active_dialog(cx) || self.blocking(window, cx) {
            return;
        }
        let text = text.clone();
        let caught = match self.tab {
            Tab::Sale => self.sale.update(cx, |sale, cx| sale.catch_key(&text, window, cx)),
            Tab::Goods => self.goods.update(cx, |goods, cx| goods.catch_key(&text, window, cx)),
            Tab::Supply => self.supply.update(cx, |supply, cx| supply.catch_key(&text, window, cx)),
            Tab::Receive => self.receive.update(cx, |receive, cx| receive.catch_key(&text, window, cx)),
            _ => false,
        };
        if caught {
            cx.stop_propagation();
        }
    }

    /// Щелчок по связи: обмен сейчас.
    fn sync_now(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.syncing {
            return;
        }
        self.syncing = true;
        cx.notify();
        bridge::run(
            window,
            cx,
            |kassa| kassa.sync_now(),
            |this, result, window, cx| {
                this.syncing = false;
                match result {
                    Ok(()) => toast::show(t!("Данные обновлены"), cx),
                    Err(problem) => toast::fail(problem, cx),
                }
                this.refresh(window, cx);
            },
        );
    }

    /// Шапка и меню вокруг экрана вкладки, как в оформлении (looks.css, «Раскладка оформлений»):
    /// строка вверху, колонка слева (Графит, Лента) или док внизу (витрины).
    fn frame(&self, status: &Status, body: AnyElement, window: &Window, cx: &mut Context<Self>) -> Div {
        let p = *look::colors(cx);
        let body = div().flex_1().min_h_0().min_w_0().child(body);
        match p.skin.nav() {
            look::Nav::Top => v_flex().size_full().child(self.top_bar(status, window, cx)).child(body),
            look::Nav::Rail => {
                // Колонка: название сверху (высотой со строку справа), под ним вкладки значками.
                let rail = look::rail(&p);
                let column = v_flex()
                    .flex_none()
                    .w(px(92.))
                    .h_full()
                    .bg(rail.bg)
                    .child(
                        div()
                            .flex_none()
                            .h(px(60.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(16.8))
                            .font_bold()
                            .text_color(rail.brand)
                            .child("Ombor"),
                    )
                    .child(self.tabs.clone());
                let right = self.right_side(status, true, window, cx).px(px(16.)).py(px(12.)).gap(px(16.));
                h_flex()
                    .size_full()
                    .items_start()
                    .child(column)
                    .child(v_flex().flex_1().min_w_0().h_full().child(right).child(body))
            }
            look::Nav::Dock => {
                // Сверху название и место, кассир, связь; меню — док внизу по центру.
                let top = h_flex()
                    .flex_none()
                    .items_center()
                    .child(brand(&p).pl(px(20.)).pt(px(12.)))
                    .child(self.right_side(status, true, window, cx).flex_1().min_w_0().px(px(16.)).pt(px(12.)).gap(px(12.)));
                let dock = h_flex().flex_none().justify_center().px(px(16.)).pt(px(2.)).pb(px(14.)).child(self.tabs.clone());
                v_flex().size_full().child(top).child(body).child(dock)
            }
        }
    }

    /// Верхняя строка: [Ombor] вкладки … [значок] магазин / касса · [кружок] кассир · ● связь. Всё в
    /// одну строку: длинные названия сжимаются с многоточием (первым место, до одного значка, потом имя
    /// кассира), связь не сжимается никогда. У Льда всё по центру; у Деловой вся строка — белая капсула,
    /// места в ней нет (оно над чеком), кассир цвета оплаты.
    fn top_bar(&self, status: &Status, window: &Window, cx: &mut Context<Self>) -> Div {
        let p = *look::colors(cx);
        let look = Look::get(cx);
        // «Обновить до …», пока обновление не обязательное (обязательное закрывает экран само).
        let upd = status.update.as_ref().filter(|offer| offer.stage != "must").map(|offer| update::top_button(offer, cx));
        let mark = (f32::from(window.viewport_size().width) >= BRAND_FROM).then(|| brand(&p));
        if p.skin == look::Skin::Business {
            let capsule = h_flex()
                .pl(px(20.))
                .pr(px(6.))
                .py(px(6.))
                .gap(px(12.))
                .items_center()
                .rounded(px(28.))
                .bg(p.surface)
                .shadow(vec![
                    look::shadow(p.rule, 0., 0., 0., 1., false),
                    look::shadow(hsla(221. / 360., 0.39, 0.11, 0.05), 0., 6., 24., 0., false),
                ])
                .children(mark)
                .child(self.tabs.clone())
                .child(div().flex_1())
                .child(self.who(status, window, &p, true, cx))
                .children(upd)
                .child(self.net(status, &p, look, cx));
            return div().px(px(16.)).pt(px(12.)).child(capsule);
        }
        let centered = p.skin == look::Skin::Ice;
        h_flex()
            .px(px(12.))
            .pt(px(10.))
            .gap(px(12.))
            .items_center()
            // Лёд: название у левого края, остальное по центру — слева и справа поровну свободного.
            .children(mark.map(|mark| if centered { div().flex_1().child(mark) } else { mark }))
            .child(self.tabs.clone())
            .child(place(status, &p, !centered))
            .child(self.who(status, window, &p, false, cx))
            .children(upd)
            .child(self.net(status, &p, look, cx))
            .when(centered, |el| el.child(div().flex_1()))
    }

    /// Место, кассир, обновление и связь одним блоком (.top-right у оформлений с меню сбоку или внизу).
    fn right_side(&self, status: &Status, push: bool, window: &Window, cx: &mut Context<Self>) -> Div {
        let p = *look::colors(cx);
        let look = Look::get(cx);
        let upd = status.update.as_ref().filter(|offer| offer.stage != "must").map(|offer| update::top_button(offer, cx));
        h_flex()
            .items_center()
            .child(place(status, &p, push))
            .child(self.who(status, window, &p, false, cx))
            .children(upd)
            .child(self.net(status, &p, look, cx))
    }

    /// Кто вошёл: кружок с буквами имени и имя (.who). Щелчок, Enter или пробел открывают профиль.
    /// accent: кассир цвета оплаты (Деловая).
    fn who(&self, status: &Status, window: &Window, p: &look::Palette, accent: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let asking = cx.try_global::<profile::Asking>().is_some_and(|a| a.0);
        let name = status.cashier.clone();
        let label = if name.is_empty() { t!("Профиль") } else { t!("{name}: профиль", name = name) };
        // Рамка фокуса только с клавиатуры (:focus-visible), снаружи на 2 px.
        let mut shadows = look::glass_shadows(Glass::Regular, p);
        if self.who_focus.is_focused(window) && window.last_input_was_keyboard() {
            shadows.push(look::shadow(p.focus, 0., 0., 0., 2., false));
        }
        let fill = match (accent, self.who_hovered) {
            (true, false) => p.accent,
            (true, true) => p.accent.mix_oklab(p.accent_ink, 0.88),
            (false, true) => p.top_hover,
            (false, false) => p.regular,
        };
        h_flex()
            .id("who")
            .track_focus(&self.who_focus)
            .tab_stop(true)
            .role(Role::Button)
            .aria_label(label)
            .flex_shrink(1.)
            .min_w(px(36.))
            .max_w(px(240.))
            .h(px(36.))
            .pl(px(2.))
            .pr(px(16.))
            .gap_2()
            .rounded_full()
            .map(|el| if p.glass { el.child(look::glass_layer(fill, shadows, px(18.))) } else { el.bg(fill).shadow(shadows) })
            .cursor_pointer()
            .text_size(px(15.))
            .font_medium()
            .text_color(if accent { p.accent_ink } else { p.ink })
            .when(asking, |el| el.opacity(0.6))
            .child(crate::ui::avatar(&name, 30.))
            .child(div().min_w_0().truncate().child(name))
            .tooltip(|window, cx| Tooltip::new(t!("Профиль: пароль и выход")).build(window, cx))
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                this.who_hovered = *hovered;
                cx.notify();
            }))
            .on_click(|_, window, cx| profile::ask(window, cx))
            .on_key_down(|event: &KeyDownEvent, window, cx| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space") && !event.keystroke.modifiers.modified() {
                    cx.stop_propagation();
                    profile::ask(window, cx);
                }
            })
    }

    /// Связь (.link-state): точка цвета состояния с ореолом; пока всё хорошо — спокойная плашка,
    /// без связи и с ошибкой — подкрашенная. Пока чеки уходят на сервер, ореол точки пульсирует.
    /// Щелчок — обмен сейчас.
    fn net(&self, status: &Status, p: &look::Palette, look: Look, cx: &mut Context<Self>) -> impl IntoElement {
        let (net, text) = bridge::net(status);
        let sending = bridge::sending(status) && look.moving();
        let (dot, fill) = match net {
            Net::Good => (p.dot_ok, p.regular),
            Net::Off => (p.dot_warn, if p.glass { p.tint_warn.opacity(0.86) } else { p.tint_warn }),
            Net::Bad => (p.dot_bad, if p.glass { p.tint_error.opacity(0.9) } else { p.tint_error }),
        };
        let hint = bridge::net_hint(status);
        let mut shadows = look::glass_shadows(Glass::Regular, p);
        if self.net_hovered {
            shadows.push(look::shadow(p.rule_2, 0., 0., 0., 1., false));
        }
        // Ореол точки — круг под ней (box-shadow 0 0 0 3px у Tauri; тень GPUI с разлётом не
        // круглая, а со скруглением точки).
        let halo = move |spread: f32, alpha: f32, el: Div| {
            el.absolute().left(px(-spread)).top(px(-spread)).size(px(8. + 2. * spread)).rounded_full().bg(dot.opacity(alpha))
        };
        let ring = if sending {
            // @keyframes sending: ореол 3 → 5 px и обратно за 1,4 с, ease-in-out.
            div()
                .with_animation("net-sending", Animation::new(Duration::from_millis(1400)).repeat(), move |el, t| {
                    let half = if t < 0.5 { t * 2. } else { (1. - t) * 2. };
                    let e = gpui_kit::ease_in_out(half);
                    halo(3. + 2. * e, 0.24 - 0.14 * e, el)
                })
                .into_any_element()
        } else {
            halo(3., 0.24, div()).into_any_element()
        };
        let point = div()
            .flex_none()
            .relative()
            .size(px(8.))
            .child(ring)
            .child(div().absolute().top_0().left_0().size(px(8.)).rounded_full().bg(dot));
        h_flex()
            .id("net")
            .role(Role::Button)
            .aria_label(text.clone())
            .flex_none()
            .h(px(36.))
            .pl(px(12.))
            .pr(px(16.))
            .gap_2()
            .rounded_full()
            .map(|el| if p.glass { el.child(look::glass_layer(fill, shadows, px(18.))) } else { el.bg(fill).shadow(shadows) })
            .cursor_pointer()
            .whitespace_nowrap()
            .text_size(px(15.))
            .font_medium()
            .text_color(p.ink)
            .when(self.syncing, |el| el.opacity(0.6))
            .child(point)
            .child(text)
            .tooltip(move |window, cx| Tooltip::new(hint.clone()).build(window, cx))
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                this.net_hovered = *hovered;
                cx.notify();
            }))
            .on_click(cx.listener(|this, _, window, cx| this.sync_now(window, cx)))
    }
}

/// «Ombor» в шапке (.brand в looks.css): шрифт, размер, насыщенность и цвет оформления.
fn brand(p: &look::Palette) -> Div {
    let fonts = p.fonts;
    let el = div().flex_none().whitespace_nowrap().text_color(p.ink).font_bold().child("Ombor");
    match p.skin {
        look::Skin::Midnight | look::Skin::Box => el.font_family(fonts.display).text_size(px(19.2)),
        look::Skin::Rishtan => el.font_family(fonts.total).text_size(px(18.4)).text_color(p.accent_2),
        look::Skin::Business => el.text_size(px(22.4)).font_extrabold().text_color(p.accent).mr(px(8.)),
        look::Skin::Showcase | look::Skin::IceShowcase => el.text_size(px(21.6)).font_extrabold(),
        _ => el.text_size(px(19.2)),
    }
}

/// Значки места, линии 24×24, как PLACE_ICONS в app.js: магазин с навесом и склад с воротами.
pub const STORE_ICON: &str = "kassa/store.svg";
pub const WAREHOUSE_ICON: &str = "kassa/warehouse.svg";

/// Где работает касса (.place): значок магазина или склада, название и касса под ним. Сжимается
/// первым, до одного значка. push: прижать вправо (margin-inline-start: auto).
fn place(status: &Status, p: &look::Palette, push: bool) -> impl IntoElement {
    let warehouse = status.warehouse();
    let hint = [
        if warehouse {
            t!("Склад «{name}»", name = status.store)
        } else {
            t!("Магазин «{name}»", name = status.store)
        },
        status.device.clone(),
    ]
    .into_iter()
    .filter(|part| !part.is_empty())
    .collect::<Vec<_>>()
    .join(", ");
    let icon = div()
        .flex_none()
        .size(px(32.))
        .rounded(px(10.))
        .flex()
        .items_center()
        .justify_center()
        .bg(p.place_icon)
        .shadow(vec![look::shadow(p.hairline, 0., 0., 0., 0.6, true)])
        .child(svg().path(if warehouse { WAREHOUSE_ICON } else { STORE_ICON }).size(px(18.)).text_color(p.ink_2));
    let text = v_flex()
        .min_w_0()
        .overflow_hidden()
        .child(
            div()
                .truncate()
                .text_size(px(15.))
                .line_height(px(18.75))
                .font_semibold()
                .text_color(p.ink)
                .child(status.store.clone()),
        )
        .when(!status.device.is_empty(), |el| {
            el.child(div().truncate().text_size(px(12.)).line_height(px(15.)).text_color(p.muted).child(status.device.clone()))
        });
    h_flex()
        .id("place")
        .when(push, |el| el.ml_auto())
        .flex_shrink(4.)
        .min_w(px(32.))
        .max_w(px(300.))
        .gap_2()
        .items_center()
        .overflow_hidden()
        .child(icon)
        .child(text)
        .tooltip(move |window, cx| Tooltip::new(hint.clone()).build(window, cx))
}

impl Render for KassaApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let status = Status::get(cx).clone();
        let known = self.status.is_some();
        let body: AnyElement = if !known {
            div().into_any_element()
        } else if let Some(login) = &self.login {
            login.clone().into_any_element()
        } else {
            match self.tab {
                Tab::Sale => self.sale.clone().into_any_element(),
                Tab::Order => self.order.clone().into_any_element(),
                Tab::Supply => self.supply.clone().into_any_element(),
                Tab::Goods => self.goods.clone().into_any_element(),
                Tab::History => self.history.clone().into_any_element(),
                Tab::Settings => self.settings.clone().into_any_element(),
                Tab::Receive => self.receive.clone().into_any_element(),
                Tab::Docs => self.docs.clone().into_any_element(),
            }
        };
        let framed = known && status.logged_in;
        // Обязательное обновление или ход установки: поверх всего, кроме тостов (и на входе тоже).
        let blocked = known && self.blocking(window, cx);
        let update = blocked.then(|| update::screen(&status, &self.update_focus, self.installing, window, cx)).flatten();
        div()
            .id("kassa")
            .key_context("Kassa")
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::on_home))
            .on_action(cx.listener(Self::on_pay))
            .on_action(|_: &ToggleFrameStats, window, _| toggle_frame_stats(window))
            .on_action(|_: &PrintFrameStats, window, _| print_frame_stats(window))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| this.on_key(event, window, cx)))
            .relative()
            .size_full()
            .text_color(cx.theme().foreground)
            .map(|el| look::with_fallback(el, cx))
            .child(look::backdrop(window, cx))
            .child(if framed { self.frame(&status, body, window, cx) } else { v_flex().size_full().child(body) })
            .children(update)
            // Тосты рисуются поверх всего, включая окна.
            .child(deferred(self.toasts.clone()).with_priority(100))
    }
}
