//! Окно кассы: вход или работа, верхняя строка (вкладки, место, кассир, обновление, связь),
//! вкладки, клавиши F2 и F9, события кассы (refresh и show в app.js), экран обновления поверх всего.

use crate::bridge::{self, Net, Status};
use crate::docs::DocsView;
use crate::goods::GoodsView;
use crate::history::HistoryView;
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
use gpui_kit::component::{ActiveTheme as _, StyledExt as _, WindowExt as _, h_flex, tooltip::Tooltip, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use kassa::app::Event;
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

const STORE: [(Tab, &str); 6] = [
    (Tab::Sale, "Касса"),
    (Tab::Order, "Заказ со склада"),
    (Tab::Supply, "Поставки"),
    (Tab::Goods, "Товары"),
    (Tab::History, "Чеки"),
    (Tab::Settings, "Настройки"),
];
const WAREHOUSE: [(Tab, &str); 4] =
    [(Tab::Receive, "Приход"), (Tab::Goods, "Остатки"), (Tab::Docs, "Приходы"), (Tab::Settings, "Настройки")];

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

type Then = Box<dyn FnOnce(&mut KassaApp, &mut Window, &mut Context<KassaApp>)>;

pub struct TabSelected(pub Tab);

/// Стеклянная полоса вкладок. Активная вкладка — «капля»: центр и ширина на разных пружинах
/// (SMOOTH и BOUNCY), а пока капля едет, она растягивается пропорционально скорости.
pub struct GlassTabs {
    warehouse: bool,
    selected: usize,
    /// Ширина каждой вкладки по её тексту (считается при отрисовке).
    widths: Vec<f32>,
    center: Spring1D,
    width: Spring1D,
    placed: bool,
}

const TAB_PAD: f32 = 5.;
const TAB_GAP: f32 = 4.;
const TAB_H: f32 = 40.;

impl EventEmitter<TabSelected> for GlassTabs {}

impl GlassTabs {
    fn new() -> Self {
        Self {
            warehouse: false,
            selected: 0,
            widths: Vec::new(),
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
        let Some(ix) = tabs_of(self.warehouse).iter().position(|(t, _)| *t == tab) else { return };
        if ix == self.selected && self.placed {
            return;
        }
        self.selected = ix;
        if let Some((c, w)) = self.geometry(ix) {
            let animate = Look::get(cx).motion && self.placed;
            self.center.set_target(c, animate);
            self.width.set_target(w, animate);
        }
        cx.notify();
    }
}

impl Render for GlassTabs {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tabs = tabs_of(self.warehouse);
        if self.widths.len() != tabs.len() {
            // Ширина вкладки = ширина её текста шрифтом окна + поля.
            let style = window.text_style();
            let size = style.font_size.to_pixels(window.rem_size());
            self.widths = tabs
                .iter()
                .map(|(_, label)| {
                    let runs = [style.to_run(label.len())];
                    let line = window.text_system().shape_line(SharedString::from(*label), size, &runs, None);
                    (f32::from(line.width) + 40.).max(96.)
                })
                .collect();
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

        let items = tabs.iter().enumerate().map(|(ix, (tab, label))| {
            let active = ix == self.selected;
            let tab = *tab;
            div()
                .id(("tab", ix))
                .role(Role::Tab)
                .aria_label(*label)
                .aria_selected(active)
                .w(px(self.widths.get(ix).copied().unwrap_or(96.)))
                .h(px(TAB_H))
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .cursor_pointer()
                .when(active && !glassy, |el| el.text_color(theme.primary_foreground))
                .child(div().when(active, |el| el.font_semibold()).child(*label))
                .on_click(cx.listener(move |_, _, _, cx| cx.emit(TabSelected(tab))))
        });

        look::glass(h_flex().relative().flex_none().p(px(TAB_PAD)).gap(px(TAB_GAP)), Glass::Regular, px(26.), cx)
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
        let Some(must) = status.update.as_ref().map(|offer| offer.stage == "must") else { return false };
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
        let Some(text) = keys.key_char.as_ref() else { return };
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
                    Ok(()) => toast::show("Данные обновлены", cx),
                    Err(problem) => toast::fail(problem, cx),
                }
                this.refresh(window, cx);
            },
        );
    }

    fn top_bar(&self, status: &Status, cx: &mut Context<Self>) -> impl IntoElement {
        let (net, text) = bridge::net(status);
        let theme = cx.theme();
        let glassy = Look::get(cx).glass;
        let tint = match net {
            Net::Good => theme.success,
            Net::Off => theme.warning,
            Net::Bad => theme.danger,
        };
        // Светлые подложки, как --tint-success / --tint-warn / --tint-error в kassa/ui.
        let pale = match net {
            Net::Good => hsla(140. / 360., 0.45, 0.92, 1.),
            Net::Off => hsla(45. / 360., 0.80, 0.89, 1.),
            Net::Bad => hsla(5. / 360., 0.80, 0.93, 1.),
        };
        let hint = bridge::net_hint(status);
        let muted = theme.muted_foreground;
        let indicator = div()
            .id("net")
            .role(Role::Button)
            .aria_label(text.clone())
            .flex_none()
            .h(px(36.))
            .px_4()
            .flex()
            .items_center()
            .gap_2()
            .rounded_full()
            .cursor_pointer()
            .map(|el| {
                if glassy {
                    el.bg(pale.opacity(0.88))
                        .border_1()
                        .border_color(hsla(0., 0., 1., 0.6))
                        .shadow(look::glass_shadows(Glass::Regular))
                } else {
                    el.bg(pale)
                }
            })
            .hover(|el| el.border_1().border_color(tint.opacity(0.6)))
            .when(self.syncing, |el| el.opacity(0.6))
            .child(div().size(px(9.)).rounded_full().bg(tint))
            .child(div().text_sm().child(text))
            .tooltip(move |window, cx| Tooltip::new(hint).build(window, cx))
            .on_click(cx.listener(|this, _, window, cx| this.sync_now(window, cx)));
        let asking = cx.try_global::<profile::Asking>().is_some_and(|a| a.0);
        let who = div()
            .id("who")
            .role(Role::Button)
            .aria_label("Профиль")
            .min_w_0()
            .truncate()
            .text_color(muted)
            .cursor_pointer()
            .hover(|el| el.underline())
            .when(asking, |el| el.opacity(0.6))
            .child(format!("{}, {}", status.device, status.cashier))
            .tooltip(|window, cx| Tooltip::new("Профиль: пароль и выход").build(window, cx))
            .on_click(|_, window, cx| profile::ask(window, cx));
        // «Обновить до …», пока обновление не обязательное (обязательное закрывает экран само).
        let upd = status.update.as_ref().filter(|offer| offer.stage != "must").map(update::top_button);
        h_flex()
            .px_4()
            .pt_3()
            .gap_4()
            .items_center()
            .child(self.tabs.clone())
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .justify_end()
                    .gap_2()
                    .overflow_hidden()
                    .child(div().flex_none().font_semibold().child(status.store.clone()))
                    .child(who),
            )
            .children(upd)
            .child(indicator)
    }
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
        let top = (known && status.logged_in).then(|| self.top_bar(&status, cx).into_any_element());
        // Обязательное обновление или ход установки: поверх всего, кроме тостов (и на входе тоже).
        let blocked = known && self.blocking(window, cx);
        let update = blocked.then(|| update::screen(&status, &self.update_focus, self.installing, cx)).flatten();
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
            .child(look::backdrop(cx))
            .child(v_flex().size_full().children(top).child(div().flex_1().min_h_0().child(body)))
            .children(update)
            // Тосты рисуются поверх всего, включая окна.
            .child(deferred(self.toasts.clone()).with_priority(100))
    }
}
