# Касса на GPUI: итоги спайка

Крейт `ombor-kassa-gpui`, отдельный от `src-tauri`. Данные поддельные (5 000 товаров в памяти).
Запуск: `cargo run --release`. Проверка UI скриптом: `cargo run --features driver,profiler`
с `GPUI_KIT_DRIVER=stdin` (команды `type`, `key f9`, `click label:…`, `screenshot путь.png`).

## Версии

| Что | Версия | Почему |
|---|---|---|
| `gpui-kit` | `=1.0.0` (crates.io) | одна зависимость: тянет `gpui =0.3.0`, `gpui_platform =0.3.0`, `gpui-component =1.0.0`, `gpui-base =1.0.0`, иконки Lucide |
| `gpui` | 0.3.0 (zed-industries/gpui, 2026-12-09) | |
| `gpui_platform` | 0.3.0, фичи `font-kit`, `runtime_shaders` (включает gpui-kit) | `runtime_shaders`: шейдеры Metal собираются при запуске, иначе для сборки на Mac нужен полный Xcode (`xcrun metal`), а здесь только Command Line Tools |
| `gpui-component` | 1.0.0 | репозиторий переехал: longbridge/gpui-component → longbridge/gpui-kit. Зависит ровно от `gpui =0.3.0`, совместим, git-ревизия не нужна. Точные версии закреплены `=` и `Cargo.lock` |

Windows: `gpui_platform_windows` + `gpui_renderer_d3d11` (Direct3D 11). Linux не проверялся.

## Что проверено на живом приложении (Mac M4, macOS 27.2)

- Вкладки Касса / Товары / Настройки (F1–F3), своя стеклянная полоса вкладок.
- Сканер: поле с фокусом, код + Enter, «3*» отдельным сканом или «3*код» одной строкой,
  одинаковый товар складывается в строку, неизвестный код даёт тост.
  Настоящие события клавиатуры (CGEvent в процесс, раскладка системы): 60 сканов
  (880 клавиш) при 0,32 мс на клавишу и медленнее приняты все, без искажённых кодов;
  обработка скана 30–50 мкс. Только нереальный залп 0,09 мс/клавиша потерял 35 из 60
  сканов целиком: очередь событий ОС, а не GPUI.
- Корзина `DataTable` на 300 строк, виртуальная прокрутка; №, наименование, кол-во, цена, сумма.
- Итоги, кнопка «Оплата F9» (мышь и F9), диалог оплаты: наличные / карта, сдача
  считается на каждый ввод, Enter пробивает чек (если денег мало, диалог остаётся открытым), Esc
  закрывает, после закрытия фокус возвращается в сканер.
- Тосты, кириллица и узбекская кириллица (Ўў Ққ Ғғ Ҳҳ) шрифтом Onest.
- «Товары»: поиск по 5 000 товаров (регистр не важен, кириллица).
- Шрифт: в kassa/ui лежат woff2-срезы Onest по диапазонам Unicode. GPUI их не берёт (нужны
  TTF/OTF, а DirectWrite не грузит woff2), поэтому взяты статические TTF из релиза Onest 2.001
  (Regular/Medium/SemiBold/Bold, 590 КБ, встроены в exe). Лицензия SIL OFL 1.1 разрешает
  встраивать; `assets/fonts/OFL.txt` нужно поставлять вместе с программой.

## Замеры (release, Mac M4)

| | |
|---|---|
| Размер exe (strip, thin LTO, panic=abort) | macOS 16,5 МБ; Windows x64 19,1 МБ (static CRT) |
| Старт до первого кадра | 461 мс при первом запуске после сборки, затем 133–164 мс (первый render ~120 мс) |
| Память (RSS) в простое | 97 МБ пустая корзина, 100 МБ с 300 строками (footprint 117–119 МБ) |
| CPU в простое | 0 кадров и 0 % после того, как каретка перестала мигать (мигает 10 с после ввода, 2 кадра/с) |
| Прокрутка 300 строк, 1 200 кадров подряд | Window::draw p50 0,93 мс, p95 2,3 мс, p99 2,7–3,2 мс (бюджет 8,3 мс на 120 Гц). Со стеклом и без одинаково |
| Анимации | кадры каждые 8,3 мс (120 Гц), после остановки пружин кадров нет |

Повторить: `KASSA_TIMING=1 KASSA_EXIT_AFTER_FIRST_FRAME=1`, `KASSA_DEMO_ROWS=300`,
`KASSA_AUTOSCROLL=1` и `KASSA_STATS_EVERY=5` (последние два только с `--features profiler`).

## Windows

- `cargo xwin check --target x86_64-pc-windows-msvc` работает.
- `cargo xwin build` (debug) собирается, но шейдеры в нём пустые-заглушки: окно не нарисует.
- `cargo xwin build --release` падает в build.rs `gpui_renderer_d3d11`: fxc.exe есть только на Windows.
  Начиная с gpui 0.3 build.rs смотрит на целевую ОС и принимает `GPUI_SHADERS_DIR`: папку с 16 готовыми
  `.cso` (`quad_vs.cso`, `quad_ps.cso`, …). С этой переменной release собирается на Mac
  (проверено на файлах-заглушках: exe 19,1 МБ, GUI-подсистема, манифест внутри).
  Порядок: один раз прогнать `windows-build.yml`, скачать артефакт `gpui-d3d11-shaders`, положить
  в `kassa/gpui/shaders/d3d11/` (обновлять при смене версии gpui), дальше
  `GPUI_SHADERS_DIR=$PWD/shaders/d3d11 cargo xwin build --release --target x86_64-pc-windows-msvc`.
- `.cargo/config.toml` включает `+crt-static`: без него exe требует VCRUNTIME140.dll (VC++ Redistributable).
- Импорты exe: d3d11, dxgi, dcomp, dwrite, imm32, uiautomationcore, icuuc.dll (есть в Windows 10 1703+).
- `windows-build.yml`: сборка на windows-latest, артефакты exe и .cso, пробный запуск на WARP
  (у раннера нет GPU). Файл лежит здесь, в `.github/workflows` не перенесён.

## Как писать на GPUI (шаблоны из спайка)

- **View = Entity + Render.** `cx.new(|cx| View::new(window, cx))`, состояние в полях, после
  изменения `cx.notify()`. Дочерний view вставляется как `entity.clone()`. Окно: `gpui_kit::open_window`
  (оборачивает корень в `Root`, без Root диалоги и тосты gpui-component не работают).
- **Инициализация:** `cx.text_system().add_fonts(...)` → `gpui_kit::init(cx)` → `Theme::change` +
  `Theme::update(|t| t.font_family = "Onest")` → `cx.bind_keys(...)`.
- **Действия и клавиши:** `actions!(sale, [Pay])`, `KeyBinding::new("f9", Pay, Some("Sale"))`,
  у элемента `.key_context("Sale").on_action(cx.listener(Self::on_pay))`. Контекст срабатывает,
  когда фокус внутри элемента. Глобальные клавиши с контекстом `None`.
- **Фокус:** `input.update(cx, |i, cx| i.focus(window, cx))`. Возвращать фокус в сканер после
  каждого действия (оплата, удаление, закрытие диалога).
- **Поле ввода:** `InputState` (entity) + `Input::new(&state)` в render. События через
  `cx.subscribe_in(&state, window, |this, _, ev: &InputEvent, window, cx| …)`: `PressEnter`, `Change`.
  Значение `state.read(cx).value()`, очистка `set_value("", window, cx)`.
- **Таблица:** свой тип реализует `TableDelegate` (`columns_count`, `rows_count`, `column`,
  `render_td`, `cell_label` для экранного диктора), `TableState::new(delegate, window, cx)`,
  в render `DataTable::new(&state)`. Изменение: `state.update(cx, |t, cx| { t.delegate_mut()…; t.refresh(cx); })`.
- **Диалог:** `window.open_dialog(cx, |dialog, window, cx| dialog.title(..).child(form).footer(..).on_ok(..).on_close(..))`.
  Билдер вызывается заново при перерисовке: сущности (поля) создавать до вызова, начальный фокус
  ставить один раз (флаг `Cell`). Тело с живыми расчётами делать отдельным view.
  **Ловушка:** Enter в однострочном Input всплывает до диалога как `Confirm` и закрывает его
  раньше, чем дойдёт подписка на `PressEnter`. Поэтому оплата живёт в `on_ok` (вернуть `false`,
  чтобы диалог остался открытым), а не в подписке на поле.
- **Тосты:** `window.push_notification(Notification::success(..), cx)` из gpui-component работает;
  в спайке свои стеклянные (`toast.rs`) через `deferred(..).with_priority(100)`, чтобы быть над диалогом.
- **Асинхронщина и таймеры:** `cx.spawn(async move |this, cx| { cx.background_executor().timer(d).await; this.update(cx, …) })`.

## «Liquid Glass»: что умеет GPUI 0.3

1. **Размытия фона под элементом нет.** В GPUI 0.3 нет backdrop-filter, нет своих шейдеров и
   нет хуков в проход рендера. Сцена состоит только из фиксированных примитивов: quad (цвет или
   линейный градиент из двух точек, скругления, рамка), shadow (внешние и внутренние, гауссово
   размытие), path, спрайты текста и картинок, surface (видео на macOS), native view. В gpui-component
   тоже ничего такого нет. NativeView (NSVisualEffectView) рисуется отдельным слоем поверх
   содержимого GPUI и не размывает его. Настоящее стекло потребует форка рендеров Metal и D3D11
   (проход размытия по уже нарисованному кадру).
2. **Стекло окна целиком делает ОС:** `WindowBackgroundAppearance::{Opaque, Transparent, Blurred,
   MicaBackdrop, MicaAltBackdrop}`, во время работы `window.set_background_appearance(..)`.
   macOS: `Blurred` кладёт NSVisualEffectView под слой Metal, сквозь окно виден размытый рабочий
   стол (в спайке переключатель «Размытие окна», фон рисуется с альфой 0,72; снять экран из
   терминала не дали права на запись экрана). Windows: `Blurred` = акрил через
   SetWindowCompositionAttribute, начиная с Windows 10 1809 (сборка 17763), раньше просто ничего не
   делает; Mica и MicaAlt через DwmSetWindowAttribute только на Windows 11 22H2+ (22621), на Windows 10
   тихо игнорируются. Акрил на Windows 10 известен подтормаживанием при перетаскивании окна. Для
   кассы на весь экран смысла мало: за окном только обои.
3. **Приближение внутри окна (сделано, `look.rs`):** спокойный градиент индиго → персик плюс три
   мягких пятна (размытые тени); стекло = полупрозрачная белая заливка-градиент, блик 0,8 px
   сверху-слева (внутренняя тень со смещением, альфа 0,75), слабый отражённый блик снизу-справа,
   внутреннее свечение 17 px вместо преломления, внешняя тень 0,16/16/y6 (Regular) или 0,26/34/y14
   (Thick). Поверх плавного градиента это почти неотличимо от размытия. Над таблицей и текстом
   полупрозрачность без размытия читается плохо, поэтому диалог и тосты (`Glass::Overlay`)
   почти непрозрачные (0,93→0,86). «Насыщенность 1,45/1,6» без доступа к фону не повторить.
   Стекло есть на вкладках, поле сканера, корзине, панели итогов, кнопке оплаты, диалоге, тостах.
4. **Пружины есть в самом GPUI 0.3:** `SpringConfig` (точное аналитическое решение затухающего
   осциллятора, не зависит от частоты кадров), `.with_spring(id, SpringAnimation::new(cfg).to(target), |el, v| …)`
   (сохраняет скорость при смене цели), `sampled_easing(cfg, eps)` (пружина как easing для `Animation`),
   `cx.set_reduce_motion(true)` выключает все анимации. Пресеты из rust-glass переведены в
   k = (2π/response)², c = 4π·damping/response: SMOOTH 0,38/0,86, PRESS 0,36/0,62, BOUNCY 0,48/0,68, SNAP 0,22/1,0.
   - капля активной вкладки: центр на SMOOTH, ширина на BOUNCY, растяжение пропорционально скорости
     центра (`Spring1D` в `look.rs`, кадры через `window.request_animation_frame()` только пока движется);
   - диалог: въезд `DialogEntrance::FadeSlide`, easing темы заменён сэмплами пружины SMOOTH
     (gpui-component обрезает значение до 0..1, перелёта нет, у SMOOTH он и так 0,5 %);
   - кнопка оплаты: нажатие на PRESS (мышь и F9). Трансформаций (scale) у элементов GPUI нет,
     «сжатие» сделано отступами;
   - тосты: въезд на BOUNCY, уход на SNAP; новая строка корзины вспыхивает и гаснет по SMOOTH.
   - Настройки → «Вид»: стекло, анимации, размытие окна; или `KASSA_GLASS=0`, `KASSA_MOTION=0`, `KASSA_WINDOW_BLUR=1`.

## Риски

- **GPU на Windows.** Нужен Direct3D 11 уровня 11.0, либо 10.1 с поддержкой StructuredBuffer в
  шейдерах 4.x (у части старых карт 10.x её нет, GPUI такой адаптер пропускает). Без драйвера DXGI отдаёт
  программный адаптер WARP (Microsoft Basic Render Driver): всё работает, но рисует процессор,
  анимации дороже. В RDP-сессии то же самое: WARP или видеокарта, если политика RDP разрешает
  аппаратную графику. Работает, но анимации там лучше выключать. Если устройство D3D11 создать нельзя совсем,
  `gpui_platform` делает `expect(..)`, и release-exe молча закрывается. Перед боевой версией нужна
  проверка с понятным сообщением. Потерю устройства GPUI переживает (5 попыток пересоздать).
- **Ввод:** IME и раскладки идут через NSTextInputClient и IMM32. Цифры сканера от раскладки не
  зависят, буквы в Code128 зависят (как и в Tauri). Лечится чтением `Keystroke.key` вместо текста в поле сканера.
- **Доступность:** AccessKit встроен (UIA на Windows), ячейкам нужен `cell_label`. С NVDA и VoiceOver не проверялось.
- **Печать** живёт в core и UI не касается.
- **Зрелость:** gpui до 1.0, API меняется между минорными версиями (в 0.3 `open_window` стал
  асинхронным, рендереры вынесены в отдельные крейты). gpui-kit 1.0 вышел только что. Версии держать
  через `=`, обновлять отдельной задачей.
- **Размер:** exe 16–19 МБ против системного WebView у Tauri. Зато памяти примерно 100 МБ без WebView2.
