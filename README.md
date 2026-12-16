# Ombor

Учёт товаров компании: склады, магазины и кассы связаны между собой. Сервис для многих компаний.

- `server/` сервер на Rust: веб-кабинет, админка, API и WebSocket касс. Одна программа `ombor`,
  база PostgreSQL, файлы в MinIO (S3), nginx впереди. Подробности в разделе «Сервер».
- `kassa/` касса для Windows на Rust (Tauri 2). Работает без интернета, обновляется сама.
- `backend/` прежний сервер на Django. Не запускается ни одним compose-файлом и не собирается в CI;
  оставлен для отката (см. «Откат на Django») и как справка по поведению.

## Как всё связано

Компания создаёт сколько угодно складов и магазинов и подключает магазин к одному или нескольким складам.
У компании, каждого склада и каждого магазина свой вход.

| Вход | Видит | Делает |
|---|---|---|
| Компания | всё | создаёт склады, магазины и входы, проводит любые документы, смотрит прибыль, завершает любые сессии |
| Склад | свой остаток, остатки подключённых магазинов | приход, отгрузка по заявке и без неё, списание, пересчёт |
| Магазин | свой остаток, остатки подключённых складов, свои продажи | заявка на склад, приёмка, возврат на склад, списание, пересчёт, касса |

Путь товара: приход на склад → заявка магазина → отгрузка (товар в пути) → приёмка → продажа на кассе.
Остаток меняется только через `server/src/domain/stock.rs` вместе с записью в журнал движений.

## Быстрый старт

Нужны Docker с `docker compose`, `make`, `openssl` и Rust (rustup, стабильная версия).

```bash
make init                 # .env с секретами, бакет в MinIO, базы в docker, миграции
make dev seed             # демо-компания: входы demo_boss, demo_sklad, demo_sklad2, demo_shop1..3, пароль Demo-2026
make dev run              # кабинет на http://localhost:8010, админка на /admin/
make test                 # все тесты сервера
```

Администратор сервиса: `make dev createsuperuser`, вход на `/admin/`.

## Сессии

Страница «Сессии» (ссылка внизу меню) показывает, где открыт кабинет и где работают кассы: браузер, IP,
время входа и последней активности. Компания видит и завершает сессии всех своих аккаунтов и касс,
склад и магазин только свои. Смена пароля и отключение входа завершают все его сессии.
Завершённая касса просит войти заново, неотправленные чеки при этом не теряются.

## Связь кассы с сервером

Основной канал WebSocket `/ws/kassa/`, запасной HTTP `/api/v1/`.

- Касса держит одно соединение и шлёт по нему те же запросы, что и по HTTP. На сервере оба канала идут через
  одну функцию `dispatch` (`server/src/api/`), поэтому правила у них не расходятся.
- Сервер сам сообщает кассе о переменах: остатки её магазина и подключённых складов, каталог, поставки,
  новая версия кассы, завершённая сессия (тогда сокет закрывается и касса просит войти заново).
  Пока сокет открыт, опрос по таймеру идёт раз в 5 минут, без сокета раз в 30 секунд.
- Нет сокета (прокси его не пропускает, сервер перезапускается) — всё идёт по HTTP, а касса переподключается
  с паузой от 1 до 30 секунд. Запись, которая ушла в сокет без ответа, по HTTP не повторяется,
  чтобы не создать, например, вторую заявку. Чтение повторяется.
- Вход и проверка обновлений всегда по HTTP. В настройках кассы видно, какой канал сейчас работает.

События идут через Postgres: изменение публикуется `pg_notify` в той же транзакции и доставляется
только после её фиксации. Поток сервера слушает канал `ombor_events` и раздаёт событие соединениям нужной
группы (все кассы, место, компания, сессия, компьютер). Redis для этого не нужен.
nginx пропускает `/ws/` с заголовками Upgrade.

## Программа Ombor: касса и склад

Одна программа для Windows. Что она показывает, решает вход:
- **аккаунт магазина**: касса (продажи, смены, заказ со склада, приёмка поставок, товары, чеки);
- **аккаунт склада**: «Приход», «Остатки», «Приходы».

Приход со сканера: отсканировать товар, ввести количество, Enter; повторный скан прибавляет к строке,
`5*` перед кодом добавляет сразу 5. Неизвестный штрихкод сразу предлагает завести товар (нужна связь).
«Провести» (F9) создаёт на сервере документ прихода с ценой закупки из карточки товара. Черновик и очередь
хранятся на компьютере: без связи приход уйдёт позже, повторная отправка не создаст второй документ (uuid).
Компьютер привязывается к месту при первом входе; в кабинете он виден на странице склада или магазина и в «Сессиях».
Отгрузка по заявкам и пересчёт пока делаются в кабинете.

Приёмка поставки («Поставки»): поставку в пути кассир сначала проверяет. Каждый скан прибавляет 1 к строке
(`3*` перед кодом прибавляет 3), количество можно ввести и руками, «Сходится» ставит отгруженное. Если
принимается не столько, сколько отгружено, у строки выбирается отметка: «Недостача», «Брак», «Не тот товар»
(принято меньше) или «Лишнее» (больше); можно добавить комментарий к строке и ко всей приёмке. «Принять товар»
доступна, когда проверены все строки; ход проверки хранится на компьютере и переживает перезапуск. На остаток
магазина встаёт принятое количество. Лишнее списывается с остатка склада: товар физически ушёл оттуда.
Недостачу, брак и не тот товар склад видит в кабинете у перемещения («Есть расхождения») и решает по каждой
строке: «Вернуть на склад» (товар нашёлся или вернулся, остаток склада растёт) или «Списать как потерю».

Товары («Товары» у магазина, «Остатки» у склада): поиск по названию, артикулу или штрихкоду, карточка с ценой,
штрихкодами, остатком здесь и на подключённых складах; работает и без связи. Кнопки «Добавить» (оприходование)
и «Списать» в карточке меняют остаток только с подтверждения менеджера места, и только на связи. Менеджер —
пользователь склада или магазина с отметкой «Менеджер» (админка: пользователь → «Менеджер»; кабинет компании:
место → пользователи → «Сделать менеджером»). Вошёл менеджер — документ проводится сразу; вошёл кассир —
программа просит логин и пароль менеджера (пароль нигде не сохраняется, перебор ограничен, как при входе);
менеджера у места нет — программа просит обратиться к администраторам. В документе видно, кто его провёл и
какой менеджер подтвердил.

## Касса

```sh
cd kassa/src-tauri
cargo run                                   # окно кассы
cargo run --example browser -- /tmp/kassa   # та же касса в браузере, http://127.0.0.1:8031
cargo test
OMBOR_TEST_SERVER=http://localhost:8010 cargo test --test live   # касса против сервера с демо-данными
```

При открытии смены касса предлагает сумму, насчитанную при закрытии прошлой смены.
Адрес сервера кассир вводит при первом входе (`https://…`, для локальной сети можно `192.168.1.10:8010`),
после этого касса привязана к нему.

Связь с сервером видна в правом верхнем углу кассы: зелёное «На связи» (всё отправлено) или «Отправляю
чеков: N»; жёлтое «Нет связи, касса работает» или «…ждут отправки: N» (касса продаёт, чеки уйдут сами);
красное «Сервер не принял чеков: N» (причина у чека во вкладке «Чеки»). На складе вместо чеков приходы.
Подсказка индикатора называет канал (WebSocket или запасной HTTP), щелчок запускает обмен сейчас; в
«Настройках» видно время последнего обмена. Сам сервер: https://ombor.mintora.uz/healthcheck/ отвечает
`{"status":"ok"}`; для оповещений подключите внешний монитор (например, UptimeRobot) на этот адрес.

Сменить сервер: «Настройки» → «Сменить сервер» или ссылка «сменить» под адресом на экране входа. Касса
выходит и удаляет с компьютера всё, что относится к прежнему серверу: вход, каталог, остатки, историю чеков
и приходов (на самом сервере всё остаётся). Остаются номер компьютера и настройки принтера. Потом кассир
или сотрудник склада входит заново на новом сервере. Открытая смена мешает смене сервера; неотправленные
чеки, смены и приходы удаляются, только если отметить это в окне (например, когда прежнего сервера уже нет).

### Сборка установщика и обновление касс

На Mac: `brew install llvm lld makensis`, `cargo install cargo-xwin`, `rustup target add x86_64-pc-windows-msvc`.

1. Поднимите версию в `kassa/src-tauri/tauri.conf.json` и `kassa/src-tauri/Cargo.toml`.
2. `./kassa/build-windows.sh`. В `dist/` появятся `Ombor Kassa_<версия>_x64-setup.exe`, `.exe.sig` и
   `Ombor Kassa_<версия>_x64-portable.exe` (та же программа без установщика).
   Подпись делается ключом `~/.tauri/ombor-kassa.key`. Без него уже установленные кассы не примут ни одного
   обновления, поэтому держите копию ключа в надёжном месте и никогда не кладите его в репозиторий.
3. В админке «Обновления кассы» → «Версии кассы» → «Добавить»: версия, установщик и файл `.sig`.

Программа для Mac (одна сборка для Apple Silicon и Intel). В `tauri.conf.json` указан только установщик
Windows, поэтому для Mac виды пакета задаются ключом `--bundles`. `APPLE_SIGNING_IDENTITY=-` даёт подпись
без сертификата Apple: без неё macOS на Apple Silicon называет скачанную программу «повреждённой».

```bash
cd kassa
rustup target add aarch64-apple-darwin x86_64-apple-darwin
APPLE_SIGNING_IDENTITY=- TAURI_SIGNING_PRIVATE_KEY=$HOME/.tauri/ombor-kassa.key TAURI_SIGNING_PRIVATE_KEY_PASSWORD= \
  npx --yes @tauri-apps/cli@2 build --target universal-apple-darwin --bundles app,dmg
# результат: src-tauri/target/universal-apple-darwin/release/bundle/dmg/Ombor Kassa_<версия>_universal.dmg
#            и bundle/macos/Ombor Kassa.app (для zip: ditto -c -k --norsrc --keepParent "…/Ombor Kassa.app" app.zip)
```

Если сборка DMG падает с «Finder got an error: AppleEvent timed out», программа уже собрана, а DMG можно
сделать без оформления окна через Finder:

```bash
cd kassa/src-tauri/target/universal-apple-darwin/release/bundle
mkdir -p /tmp/dmgsrc && ditto "macos/Ombor Kassa.app" "/tmp/dmgsrc/Ombor Kassa.app"
sh dmg/bundle_dmg.sh --skip-jenkins --volname "Ombor Kassa" --volicon dmg/icon.icns --app-drop-link 480 170 \
  --icon "Ombor Kassa.app" 180 170 --window-size 660 400 "dmg/Ombor Kassa_<версия>_universal.dmg" /tmp/dmgsrc
```

Первый запуск. На Mac программа не заверена Apple: после первой попытки открыть её нажмите
«Системные настройки» → «Конфиденциальность и безопасность» → «Всё равно открыть». На Windows установщик
без подписи: в окне «Windows защитила ваш компьютер» нажмите «Подробнее» → «Выполнить в любом случае».

Кассы узнают о версии при ближайшем обмене (до 30 секунд), проверяют подпись и предлагают обновиться.
«Напомнить позже» можно один раз, на час. После этого касса не пускает в работу без обновления.
Начатый чек обновление не прерывает: окно появляется, когда корзина пуста.

## Фискальные чеки

Пока не выдаются: касса печатает «нефискальный чек». Чтобы чек проверялся на soliq.uz, касса должна подписывать
его фискальным модулем и отправлять в ОФД, как касса из [госреестра](https://ofd.uz/ru/virtual-kassa-reestri).
Место для подключения: `FiscalDriver` в `kassa/src-tauri/src/fiscal.rs`. ИКПУ, код упаковки, НДС и коды
маркировки в товарах и чеках уже есть.

## Сервер

Rust 2024, [Axum](https://github.com/tokio-rs/axum) 0.8 на Tokio, [Diesel](https://diesel.rs) 2.4 с пулом r2d2,
шаблоны [MiniJinja](https://github.com/mitsuhiko/minijinja). Шаблоны, статика и миграции вшиты в программу,
libpq собирается вместе с ней (без OpenSSL). Один процесс отвечает на HTTP и WebSocket, слушает события
Postgres и раз в час удаляет просроченные сессии: Gunicorn, Daphne, Celery, beat и Redis больше не нужны.

Замер в docker на образе из этого репозитория: без нагрузки сервер занимает около 12 МБ памяти, под нагрузкой
(7000 запросов, до 64 одновременно, плюс тест кассы `live.rs`) не больше 25 МБ. Процессы Django на сервере
занимали около 585 МБ.

```
server/
├── src/
│   ├── domain/      учёт: остатки, документы, продажи, отчёты, доступ (бывшие services.py)
│   ├── api/         API кассы /api/v1/ и WebSocket /ws/kassa/
│   ├── cabinet/     кабинет компании, склада и магазина
│   ├── admin/       админка /admin/
│   ├── web/         сессии браузера, CSRF, шаблоны, статика
│   ├── auth/        пароли в формате Django, проверка паролей, защита от перебора
│   ├── events.rs    события кассам через LISTEN/NOTIFY
│   ├── db.rs        пул соединений, миграции
│   └── cli.rs       команды программы
├── templates/       страницы кабинета и админки
├── static/          CSS, JS, шрифты
├── migrations/      схема базы (Diesel)
├── tests/           интеграционные тесты, у каждого файла своя база
└── PORTING.md       правила переноса с Django
```

### Команды программы

| Команда | Что делает |
|---|---|
| `ombor serve` (или просто `ombor`) | миграции, суперпользователь из `DJANGO_SUPERUSER_*`, запуск сервера |
| `ombor migrate` | только миграции |
| `ombor createsuperuser` | суперпользователь, пароль спросит в терминале |
| `ombor seed-demo` | демо-компания для разработки |
| `ombor clearsessions` | удалить просроченные сессии кабинета |
| `ombor healthcheck` | проверка для docker: отвечает ли сервер на `/healthcheck/` |

В разработке они идут через cargo (`make dev migrate`, `make dev seed`), в остальных вариантах внутри
контейнера (`make migrate`, `make prod createsuperuser`).

### Разработка

`make dev up` поднимает в docker две базы: рабочую на `127.0.0.1:5433` (`DB_PORT`) и тестовую в памяти на
`127.0.0.1:55432`. `make dev run` запускает сервер через `cargo run` на порту `APP_PORT` (8010); после правки
кода сервер нужно перезапустить. Сервер читает `.env` из корня репозитория, адрес базы и MinIO для запуска
на этом компьютере подставляет Makefile.

```bash
make dev up               # базы
make dev run              # сервер, http://localhost:8010
make test                 # cargo test: юнит-тесты и интеграционные против тестовой базы
make lint                 # cargo clippy, предупреждения считаются ошибками
make format               # cargo fmt
make dbshell              # psql в базу (с приставкой dev для dev-стека)
```

Касса против dev-сервера с демо-данными: `make dev seed`, затем в `kassa/src-tauri`
`OMBOR_TEST_SERVER=http://localhost:8010 cargo test --test live`.

### Бой

На сервере нужны `docker-compose.prod.yml`, `.env` и `nginx/nginx.conf`. Образ собирает CI
На сервере нужны `docker-compose.prod.yml`, `.env` и `nginx/nginx.conf`. Образ лежит на Docker Hub
(`diamondman51/ombor_backend`, рядом с образами Savdo): его кладут `scripts/deploy.sh` и CI
(`.github/workflows/build-push.yml`), сервер его только скачивает:

```bash
make prod deploy          # docker compose pull && up -d --remove-orphans
make prod logs backend
```

`--remove-orphans` удаляет контейнеры, которых больше нет в compose-файле (redis, celery и celery-beat
от Django). Автоматический деплой (`.github/workflows/deploy.yml`) делает то же самое.

Сервис `backend` ограничен 256 МБ памяти, база 1 ГБ, nginx 128 МБ. Резервные копии базы включаются
профилем `backup` (см. комментарий в `docker-compose.prod.yml`).

`make up` поднимает то же самое на этом компьютере, но собирает образ из исходников.

### Переменные окружения

Имена те же, что у Django-версии, поэтому прежний `.env` подходит без правок. Сервер читает:

| Переменная | Зачем |
|---|---|
| `ENVIRONMENT` | `dev`, `test`, `stage` или `prod` (если не задана, то `prod`, как у Django); в `stage`/`prod` защищённые cookie, HSTS, обязательный сильный секрет и переход 301 на `https://`, если внешний прокси не прислал `X-Forwarded-Proto: https` |
| `DJANGO_SECRET_KEY` | секрет подписи сессий, в `stage`/`prod` не короче 50 символов |
| `POSTGRES_DB`, `POSTGRES_USER`, `POSTGRES_PASSWORD`, `POSTGRES_HOST`, `POSTGRES_PORT` | база (или одна `DATABASE_URL`) |
| `DB_POOL_SIZE` | соединений с базой у сервера, по умолчанию 8 |
| `DJANGO_SUPERUSER_USERNAME`, `DJANGO_SUPERUSER_PASSWORD` | суперпользователь, которого `serve` создаёт, если его ещё нет |
| `DJANGO_MINIO_ENDPOINT`, `DJANGO_MINIO_CUSTOM_URL`, `DJANGO_MINIO_BUCKET_NAME`, `DJANGO_MINIO_ACCESS_KEY`, `DJANGO_MINIO_SECRET_KEY` | хранилище установщиков кассы и фото: адрес для сервера, публичный адрес, бакет, ключи |
| `DJANGO_CSRF_TRUSTED_ORIGINS` | другие адреса, с которых можно отправлять формы кабинета и админки |
| `DJANGO_LOG_LEVEL` или `RUST_LOG` | уровень логов; в `stage`/`prod` логи в JSON |
| `APP_PORT`, `DB_PORT` | порт nginx (или сервера в разработке) и порт dev-базы |

`DJANGO_ALLOWED_HOSTS`, `DJANGO_CORS_ALLOWED_ORIGINS` и `GUNICORN_*` больше не используются.

### База и миграции

Первая миграция (`server/migrations/2026-12-14-000000_django_baseline`) содержит ровно ту схему, которую
создали 27 миграций Django. На пустой базе она создаёт таблицы. На базе, где Django уже всё создал, сервер
проверяет, что применены все эти 27 миграций, и только отмечает первую миграцию выполненной; если каких-то
не хватает, сервер не стартует и называет их. Таблицы и столбцы остаются прежними.

Новые миграции: `diesel migration generate <имя> --migration-dir migrations` в `server/`, затем
`diesel print-schema > src/schema.rs` (нужен `diesel_cli` с возможностью `postgres-bundled`). Миграции после
первой только добавляют столбцы со значениями по умолчанию (`2026-12-16-000000_receive_checks_managers`:
менеджеры, расхождения приёмки, оприходование), их DDL можно выполнить повторно. Если поверх базы восстановили
старую копию без этих столбцов, сервер при старте снимает отметку такой миграции и выполняет её снова
(список в `SERVER_MIGRATIONS`, `src/db.rs`).

### Откат на Django

Таблицы Django не менялись, новые столбцы имеют значения по умолчанию, поэтому к Django можно вернуться в
любой момент (менеджеров, расхождений приёмки и оприходования Django не знает): задеплоить последний коммит с
Django вместе с его compose-файлами (образ Django собирается из того же коммита). Пользователям кабинета
придётся войти заново: сессии новый сервер хранит в своём формате. Кассы переподключатся сами.

### Что не перенесено

Swagger `/api/docs/`, Rosetta (перевод интерфейса через браузер), DRF Browsable API, debug toolbar,
push-уведомления Firebase и команды `media_*` (их заменил `scripts/s3_mirror.sh`).

## Сервер savdo (ombor.mintora.uz)

Ombor работает на сервере `savdo` (AWS, x86_64, 2 vCPU, 1,9 ГБ памяти, Ubuntu 26.04) рядом с Savdo и clicker.
Образ собирается на компьютере разработчика и уходит на Docker Hub (`diamondman51/ombor_backend`),
сервер скачивает его оттуда, как образы Savdo.

| Что | Где |
|---|---|
| Адрес | https://ombor.mintora.uz, запасной https://ombor.18.119.142.189.sslip.io |
| Образ | Docker Hub `diamondman51/ombor_backend` (публичный), теги: короткий sha коммита и `latest` |
| Файлы стека | `/webapps/ombor`: `.env` (секреты, права 600), `docker-compose.prod.yml`, `nginx/nginx.conf` |
| HTTPS | nginx сервера: сайт `/etc/nginx/sites-available/ombor` (копия в `nginx/server-site.conf`), сертификат `ombor` от certbot, продлевается сам |
| Контейнеры | `ombor-backend-1`, `ombor-db-1`, `ombor-nginx-1`; nginx стека слушает только `127.0.0.1:8070` |
| Память | около 52 МБ на весь стек: сервер 5 МБ, Postgres 34 МБ (`PG_SHARED_BUFFERS=32MB`), nginx 12 МБ |

### Выкатка новой версии

```bash
./scripts/deploy.sh          # с этого компьютера; другой хост: ./scripts/deploy.sh <ssh-хост>
```

Скрипт собирает образ для linux/amd64, отправляет его на Docker Hub с тегами коммита и `latest`
(нужен `docker login` под `diamondman51`), копирует на сервер `docker-compose.prod.yml` и `nginx/nginx.conf`,
ставит новый тег в `BACKEND_IMAGE` в `.env` на сервере и перезапускает стек: сервер скачивает образ сам.
Миграции сервер применяет при старте. Два последних образа остаются на сервере для отката.
`IMAGE= ./scripts/deploy.sh` переносит образ по ssh без Docker Hub.

### Команды на сервере

```bash
ssh savdo
cd /webapps/ombor
docker compose -f docker-compose.prod.yml ps                       # состояние
docker compose -f docker-compose.prod.yml logs -f backend          # логи сервера
docker compose -f docker-compose.prod.yml restart backend          # перезапуск сервера
docker compose -f docker-compose.prod.yml exec backend ombor createsuperuser
docker compose -f docker-compose.prod.yml exec db psql -U ombor_user -d ombor
grep DJANGO_SUPERUSER_PASSWORD .env                                # пароль admin для /admin/
docker stats --no-stream                                           # память всех проектов
```

Откат на предыдущий образ:

```bash
docker image ls diamondman51/ombor_backend                         # теги на сервере (все есть и на Docker Hub)
sed -i 's|^BACKEND_IMAGE=.*|BACKEND_IMAGE=diamondman51/ombor_backend:<тег>|' .env
docker compose -f docker-compose.prod.yml up -d
```

### Как сервер настроен (повторить на новом сервере)

1. DNS: в панели ahost.uz для `mintora.uz` → «DNS-хостинг» → «Добавить запись»: имя `ombor`, тип `A`,
   TTL `3600`, значение `18.119.142.189` → «Сохранить изменения». Проверка: `dig +short ombor.mintora.uz`.
2. Папка стека и `.env` с секретами (создаются на сервере, в чат и в git не попадают):

   ```bash
   ssh savdo 'mkdir -p /webapps/ombor/nginx'
   scp docker-compose.prod.yml savdo:/webapps/ombor/
   scp nginx/nginx.conf savdo:/webapps/ombor/nginx/
   ssh savdo 'cd /webapps/ombor && umask 077 && cat > .env <<EOF
   ENVIRONMENT=prod
   PROJECT_NAME=ombor
   APP_HOST=127.0.0.1
   APP_PORT=8070
   BACKEND_IMAGE=diamondman51/ombor_backend:latest
   DJANGO_APP_NAME=Ombor
   DJANGO_SECRET_KEY=$(openssl rand -hex 64)
   DJANGO_LOG_LEVEL=INFO
   DJANGO_SUPERUSER_USERNAME=admin
   DJANGO_SUPERUSER_PASSWORD=$(openssl rand -hex 16)
   DB_POOL_SIZE=8
   POSTGRES_DB=ombor
   POSTGRES_USER=ombor_user
   POSTGRES_PASSWORD=$(openssl rand -hex 24)
   POSTGRES_HOST=db
   POSTGRES_PORT=5432
   PG_SHARED_BUFFERS=32MB
   PG_MAX_CONNECTIONS=30
   EOF'
   ```

3. Сайт в nginx сервера. Сначала только порт 80 (certbot подтверждает домен через него), потом сертификат,
   потом весь `nginx/server-site.conf` с HTTPS:

   ```bash
   ssh savdo 'printf "server {\n listen 80;\n listen [::]:80;\n server_name ombor.mintora.uz ombor.18.119.142.189.sslip.io;\n location / { return 301 https://\$host\$request_uri; }\n}\n" | sudo tee /etc/nginx/sites-available/ombor >/dev/null'
   ssh savdo 'sudo ln -sf /etc/nginx/sites-available/ombor /etc/nginx/sites-enabled/ombor && sudo nginx -t && sudo systemctl reload nginx'
   ssh savdo 'sudo certbot certonly --nginx --cert-name ombor -d ombor.mintora.uz -d ombor.18.119.142.189.sslip.io'
   scp nginx/server-site.conf savdo:/tmp/ombor-site.conf
   ssh savdo 'sudo mv /tmp/ombor-site.conf /etc/nginx/sites-available/ombor && sudo nginx -t && sudo systemctl reload nginx'
   ```

   Если домен добавился позже, сертификат расширяется той же командой certbot с ключом `--expand`.

4. Запуск: `./scripts/deploy.sh`.

## Резервные копии

```bash
make dump                 # dumps/<время>/database.sql.gz + manifest.json
make dump media           # + все файлы из S3/MinIO (через клиент mc в docker)
make restore dumps/<время>
```

В базе хранятся только ключи файлов (`kassa/…`, `users/…`), поэтому при восстановлении в другое
хранилище ничего переписывать не нужно.

## CI

`build-push.yml` гоняет тесты (`docker-compose.test.yml`: стадия `test` из `Dockerfile` и Postgres в памяти),
затем собирает рабочий образ и кладёт его на Docker Hub (`diamondman51/ombor_backend`) с тегами `latest` и
коротким sha коммита. Нужны секреты репозитория `DOCKERHUB_USERNAME` и `DOCKERHUB_TOKEN` (токен Docker Hub
с правом записи). Подробности и секреты `deploy.yml`: [docs/deploy.md](docs/deploy.md).
`deploy.yml` по SSH скачивает образ на сервер и перезапускает сервисы.
