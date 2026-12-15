# Ombor: сервер на Rust (server/), база Postgres, nginx.
#
#   make init               # ПЕРВЫЙ ЗАПУСК: .env с секретами, бакет MinIO, базы, миграции
#   make dev up             # базы для разработки и тестов в docker
#   make dev run            # сервер на этом компьютере (cargo) -> http://localhost:$APP_PORT
#   make up                 # локально «как в бою»: образ из исходников, всё в docker
#   make prod deploy        # СЕРВЕР: скачать образ с Docker Hub и (пере)запустить, без сборки
#   make test               # тесты сервера
#   make dev logs db        # логи сервиса
#
# Сервер сам применяет миграции и создаёт суперпользователя при запуске (ombor serve),
# поэтому каждый вариант запуска — одна команда.
#
# Приставка выбирает compose-файл:
#   dev  -> docker-compose.dev.yml   (только Postgres; сервер через cargo на этом компьютере)
#   prod -> docker-compose.prod.yml  (готовый образ с Docker Hub, никогда не собирает)
#   нет  -> docker-compose.yml       (локально, собирает образ из исходников)

-include .env

APP_PORT ?= 8010
DB_PORT ?= 5433
MINIO_PORT ?= 9000
# Переменные из .env видны make, но не командам рецептов: в рецептах только $(ИМЯ).
POSTGRES_USER ?= ombor
POSTGRES_DB ?= ombor

ifneq ($(filter dev,$(MAKECMDGOALS)),)
  COMPOSE := docker compose -f docker-compose.dev.yml
  DEV := 1
else ifneq ($(filter prod,$(MAKECMDGOALS)),)
  COMPOSE := docker compose -f docker-compose.prod.yml
else
  COMPOSE := docker compose
endif

DEV_COMPOSE := docker compose -f docker-compose.dev.yml
# Сервер из cargo на этом компьютере: база dev-стека на 127.0.0.1:DB_PORT, MinIO на localhost.
HOST_ENV := POSTGRES_HOST=127.0.0.1 POSTGRES_PORT=$(DB_PORT) BIND=0.0.0.0:$(APP_PORT) \
	DJANGO_MINIO_ENDPOINT=http://localhost:$(MINIO_PORT)
CARGO_RUN := cd server && $(HOST_ENV) cargo run --quiet --

# Команда программы: в dev через cargo, иначе внутри контейнера backend.
ifdef DEV
  OMBOR := $(CARGO_RUN)
else
  OMBOR := $(COMPOSE) exec backend ombor
endif

# Остаток аргументов: всё, кроме dev/prod и имени цели ($@).
ARGS = $(filter-out dev prod $@,$(MAKECMDGOALS))

KNOWN_TARGETS := help init up run down down-v build pull deploy logs dbshell migrate \
        createsuperuser seed clearsessions test lint format minio dump restore bash bash-db bash-nginx

.PHONY: dev prod $(KNOWN_TARGETS)

# Опечатка в цели не должна молча проходить через «%:» внизу.
PRIMARY_GOAL := $(firstword $(filter-out dev prod,$(MAKECMDGOALS)))
ifneq ($(PRIMARY_GOAL),)
  ifeq ($(filter $(PRIMARY_GOAL),$(KNOWN_TARGETS)),)
    $(error Неизвестная цель '$(PRIMARY_GOAL)': список в 'make help')
  endif
endif

help:
	@echo "Первый запуск:  make init"
	@echo "Разработка:     make dev up, потом make dev run     (http://localhost:$(APP_PORT))"
	@echo "Как в бою:      make up / make down / make logs [сервис]"
	@echo "Сервер:         make prod deploy                    (скачать образ и перезапустить)"
	@echo "Команды:        migrate createsuperuser seed clearsessions dbshell bash"
	@echo "                (с приставкой dev идут через cargo, иначе в контейнере backend)"
	@echo "Проверки:       test lint format"
	@echo "Данные:         minio dump [media] restore dumps/<время>"

dev:
	@:

prod:
	@:

# --- Первый запуск ---
# С нуля до рабочего dev-стека: .env с секретами (существующий не трогает), бакет MinIO,
# базы в docker, миграции. Можно запускать повторно.
init:
	./scripts/init_env.sh
	./scripts/ensure_minio.sh
	$(DEV_COMPOSE) up -d --wait --remove-orphans
	$(CARGO_RUN) migrate
	@echo ""
	@echo "Готово. Дальше:"
	@echo "  make dev createsuperuser    # вход в админку /admin/"
	@echo "  make dev seed               # демо-компания (по желанию)"
	@echo "  make dev run                # сервер -> http://localhost:$(APP_PORT)"

# --- Запуск ---
up:
ifdef DEV
	$(COMPOSE) up -d --wait --remove-orphans
else
	$(COMPOSE) up -d --build --remove-orphans
endif

# Сервер на этом компьютере: миграции, суперпользователь из .env, HTTP и WebSocket касс.
run:
	$(DEV_COMPOSE) up -d --wait db
	$(CARGO_RUN) serve

down:
	$(COMPOSE) down

down-v:
	$(COMPOSE) down -v

build:
	$(COMPOSE) build

pull:
	$(COMPOSE) pull

# Обновление на сервере: старые контейнеры (redis, celery от Django) удаляются --remove-orphans.
deploy:
	$(COMPOSE) pull
	$(COMPOSE) up -d --remove-orphans

logs:
	$(COMPOSE) logs -f $(ARGS)

dbshell:
	$(COMPOSE) exec db psql -U $(POSTGRES_USER) -d $(POSTGRES_DB)

# --- Команды сервера ---
migrate:
	$(OMBOR) migrate

createsuperuser:
	$(OMBOR) createsuperuser

seed:
	$(OMBOR) seed-demo

clearsessions:
	$(OMBOR) clearsessions

# --- Проверки ---
test:
	$(DEV_COMPOSE) up -d --wait test-db
	cd server && cargo test

lint:
	cd server && cargo clippy --all-targets -- -D warnings

format:
	cd server && cargo fmt

# --- Данные ---
minio:
	./scripts/ensure_minio.sh

dump:
	COMPOSE="$(COMPOSE)" ./scripts/dump_all.sh $(ARGS)

restore:
	COMPOSE="$(COMPOSE)" ./scripts/restore_all.sh $(ARGS)

bash:
	$(COMPOSE) exec -it backend bash

bash-db:
	$(COMPOSE) exec -it db bash

bash-nginx:
	$(COMPOSE) exec -it nginx sh

# Слова после цели (make logs backend, make restore dumps/<время>) это аргументы, а не цели.
%:
	@:
