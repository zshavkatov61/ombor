# Перенос бэкенда с Django на Rust: правила

Сервер `server/` заменяет `backend/` (Django). Цель: **то же поведение**, а не «примерно так же».
Касса (`kassa/`) не меняется вообще, поэтому API и WebSocket должны отвечать байт в байт как Django:
те же коды ответов, те же JSON-поля, те же тексты ошибок, тот же порядок строк.

Источник правды: код Django в `backend/apps/**` и тесты в `backend/tests/**`. Если сомневаешься,
как вёл себя Django, прочитай его код (и при необходимости код самого Django/DRF в контейнере
`ombor-dev-backend-1`, `docker exec ombor-dev-backend-1 python -c ...`), а не угадывай.

## Устройство

| Что | Где |
|---|---|
| Таблицы (сгенерировано из схемы Django) | `src/schema.rs` — не править руками |
| Строки таблиц | `src/models.rs` |
| База: пул, `Db::run` (spawn_blocking), `Db::tx` (транзакция), миграции | `src/db.rs` |
| Ошибки: `AppError::Op(текст)` = OperationError, ответы API | `src/error.rs` |
| Числа как Python Decimal: `parse_value`, `quantize`, `fmt`, `plain` | `src/num.rs` |
| Время как Django: `now`, `isoformat`, `parse_aware`, пояс Ташкента | `src/time.rs` |
| Пароли Django, токены касс, IP клиента, защита от перебора | `src/auth/` |
| События кассам через `pg_notify` (вместо Redis/Channels) | `src/events.rs` |
| Страницы: сессии, CSRF, сообщения, шаблоны, статика | `src/web/` |
| Учёт (stock/sales/access/reports сервисы) | `src/domain/` (feature `domain`) |
| API кассы и WebSocket | `src/api/` (feature `api`) |
| Кабинет | `src/cabinet/`, `templates/cabinet/` (feature `cabinet`) |
| Админка | `src/admin/`, `templates/admin/`, `static/admin/` (feature `admin`) |
| Тесты | `tests/*.rs`, общее в `tests/common/mod.rs` |

### Параллельная работа

Части переносятся одновременно разными исполнителями. Чтобы чужой недописанный код не ломал
твою сборку, каждая часть собирается своей feature и своей папкой target:

```sh
CARGO_TARGET_DIR=target/<часть> cargo test --no-default-features --features <часть>
```

Правь только свои файлы. Общие файлы (`models.rs`, `web/`, `events.rs`, `num.rs`, `time.rs`,
`error.rs`, `tests/common/mod.rs`, `Cargo.toml`) меняй только добавлением, точечными правками
через уникальный кусок текста, никогда не переписывай файл целиком. О каждой правке общего
файла напиши в отчёте.

## База

- Diesel синхронный. Код с базой выполняется в `state.db.run(|conn| ...)` или
  `state.db.tx(|conn| ...)` (это spawn_blocking). Никаких запросов к базе в async-коде напрямую.
- Запросы выбирают `Model::as_select()`; вставка через `.values((col.eq(..), ...))`.
- **У столбцов нет DEFAULT**: Django ставил значения по умолчанию в Python. При вставке задавай
  все NOT NULL столбцы, включая `created_at`, `updated_at`, `is_active`, `uid` и т.п.
- **auto_now** (`updated_at` у Product, Transfer, Stock, UserEmail) обновляй сам при каждом
  `save()`, как Django. `QuerySet.update()` в Django auto_now не трогает и сигналов не шлёт.
- **Внешние ключи без ON DELETE и DEFERRABLE INITIALLY DEFERRED**. Каскады Django (on_delete)
  делает приложение: CASCADE удаляй зависимые сам, SET_NULL обнуляй, PROTECT запрещай с понятной
  ошибкой. Проверка ключей в конце транзакции, поэтому порядок удаления внутри неё свободный.
- **Порядок строк**: у Django был `Meta.ordering`. Любой список, который отдаётся наружу,
  сортируй так же (Location по name; Product по name, id; Transfer, Receipt, Adjustment по -id;
  Sale по -sold_at, -id; Supplier по name; Barcode по id; TransferItem по id; Device по name;
  Movement по -id; Shift по -opened_at; KassaRelease по -created_at; Category по name).
  Сортировка в SQL, а не в Rust: так совпадает collation Postgres.
- Блокировки как `select_for_update`: `.for_update()` в Diesel. Блокируй строки одной таблицы
  отдельным запросом (аналог `of=("self",)`), остатки всегда в порядке `product_id`.
- Уникальность при гонке: `db::is_unique_violation(&e)`.
- Пароль (PBKDF2, около секунды на слабом сервере) не проверяй внутри `db.run`: соединение пула
  стоит всё это время. Вход: `auth::authenticate_pooled(&state.db, логин, пароль).await`
  (пользователь читается отдельным запросом, пароль считается без соединения).

## Числа и время

- Деньги `numeric(14,2)`, количества `numeric(14,3)`. Из базы `rust_decimal` приходит с тем же
  числом знаков, поэтому `num::plain(d)` даёт ту же строку, что `str(Decimal)` в Django ("100.000").
- Значение, которое Django отдавал из памяти, а не из базы, бывает с другим числом знаков.
  Смотри, что именно сериализовал Django, и повторяй (обычно `num::quantize(x, 2)`).
- `parse_value` = `Decimal(str(value).replace(...))`, `quantize` = банковское округление и
  дополнение нулями, `quantize_half_up` = ROUND_HALF_UP, `fmt` = `normalize():f`.
- Время наружу: `time::isoformat`. Приём: `time::parse_aware` (время без пояса = ошибка).

## Ошибки и тексты

- Тексты для пользователя копируй из Django дословно: кавычки «», точки, регистр.
- API: `AppError::Op(текст)` → 400 `{"error": текст}`; `Forbidden` → 403 `{"error"}`;
  `Unauthorized` → 401 `{"detail"}` + `WWW-Authenticate: Token`; `NotFound` → 404 `{"detail": "Не найдено."}`;
  `Reply(status, json)` для всего остального. 500: `{"error": "Ошибка на сервере."}`.

## События кассам (бывшие сигналы Django)

Вызывай внутри той же транзакции, где меняются данные (доставка только после commit):

| Django | Rust |
|---|---|
| `stock_moved` (каждый `move()`) | `events::notify_stock(conn, &location)` |
| post_save/post_delete Product, Barcode | `events::notify_catalog(conn, company_id)` |
| post_save Transfer (создание и каждое сохранение) | `events::notify_transfer(conn, source_id, target_id)` |
| post_delete DeviceToken (в т.ч. `QuerySet.delete()`, по каждой строке) | `events::notify_session_ended(conn, token_id)` |
| post_save Device с is_active=False | `events::notify_device_off(conn, device_id)` |
| post_save KassaRelease с is_published=True | `events::notify_release(conn)` |

`QuerySet.update()` сигналов не шлёт: там и события не нужны.

## Страницы

- Обработчик берёт `web: Web` (extractor): `web.user`, `web.param()`, `web.check_csrf(form_token)`
  на каждом POST, `web.login/logout`, `web.message(level, text)`, `web.render(шаблон, context!{..})`,
  `web.redirect(..)`, `web.redirect_to_login(login_url)`. Ответ всегда через `web.finish/render/redirect`,
  чтобы ушли cookie.
- Шаблоны MiniJinja в `templates/<часть>/`, вшиты при сборке. Синтаксис как Jinja2: фильтры
  с аргументами в скобках, `{% set %}` вместо `{% with %}`, `loop.index`, нет `{% url %}`
  (заведи функцию `url(имя, аргументы)` своей части), нет `{% csrf_token %}`
  (`<input type="hidden" name="csrfmiddlewaretoken" value="{{ csrf_token }}">`).
  Общие: `static(путь)`, фильтры `date`, `num`, `money`, `qty` (`src/web/templates.rs`).
  Свои фильтры и функции добавляй в `cabinet::templates` / `admin::templates`.
- Статика в `static/<часть>/`, адрес `/static/<часть>/<файл>`.

## Тесты

- Каждый тест Django своей части переносится в Rust (`tests/<часть>_*.rs`), плюс тесты на то,
  чего в Django не проверяли, но что легко сломать при переносе (формат JSON, порядок, тексты).
- Тестовый Postgres: контейнер `ombor-rust-pg` на 127.0.0.1:55432 (`TEST_DATABASE_URL`).
  `tests/common` сам создаёт базу файла, поднимает сервер и даёт `make_world()`, `qty`,
  `journal_matches_stock`, `shift_data`, `sale_data`, `line`, `browser()`, `url()`.
- Перед отчётом: `cargo test` своей feature зелёный, `cargo clippy` без предупреждений в твоих файлах.

## Стиль

- Комментарии и тексты по-русски, коротко, по делу, как в существующем коде. Комментарий
  объясняет «почему», а не пересказывает код.
- Никаких `unwrap()`/`expect()` на пути запроса. Ошибки базы — через `?` в `AppError`.
- Не добавляй зависимостей без нужды: каждая — это память и время сборки на слабом сервере.
