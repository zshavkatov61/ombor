#!/usr/bin/env bash
#
# Выкатка сервера Ombor на свой сервер без реестра образов: образ собирается на этом
# компьютере, переносится по ssh и запускается там через docker-compose.prod.yml.
#
#   ./scripts/deploy.sh            # на хост savdo (как в ~/.ssh/config), в /webapps/ombor
#   ./scripts/deploy.sh myserver   # на другой хост
#
# Переменные: DIR (папка на сервере, по умолчанию /webapps/ombor), PLATFORM (по умолчанию
# linux/amd64). На сервере в DIR уже должен лежать .env (первый запуск описан в README,
# раздел «Сервер savdo»). Предыдущий образ остаётся на сервере для отката.
set -euo pipefail
cd "$(dirname "$0")/.."

HOST="${1:-savdo}"
DIR="${DIR:-/webapps/ombor}"
PLATFORM="${PLATFORM:-linux/amd64}"
SUFFIX=""
git diff --quiet HEAD -- server Dockerfile || SUFFIX="-dirty"
TAG="ombor-server:$(git rev-parse --short HEAD)${SUFFIX}"

ssh "$HOST" "test -f '$DIR/.env'" || {
  echo "На $HOST нет $DIR/.env: сначала первый запуск по README (раздел «Сервер savdo»)." >&2
  exit 1
}

echo "→ образ $TAG для $PLATFORM"
docker build --platform "$PLATFORM" -t "$TAG" .

echo "→ перенос образа на $HOST"
docker save "$TAG" | gzip | ssh "$HOST" 'gunzip | docker load'

echo "→ файлы стека"
ssh "$HOST" "mkdir -p '$DIR/nginx'"
scp -q docker-compose.prod.yml "$HOST:$DIR/docker-compose.prod.yml"
scp -q nginx/nginx.conf "$HOST:$DIR/nginx/nginx.conf"

echo "→ запуск (миграции и суперпользователь при старте сервера)"
ssh "$HOST" "cd '$DIR' \
  && sed -i 's|^BACKEND_IMAGE=.*|BACKEND_IMAGE=$TAG|' .env \
  && docker compose -f docker-compose.prod.yml up -d --pull missing --wait --remove-orphans \
  && docker compose -f docker-compose.prod.yml ps"

echo "→ старые образы (последние два остаются для отката)"
ssh "$HOST" "docker image ls ombor-server --format '{{.CreatedAt}}|{{.Repository}}:{{.Tag}}' | sort -r | tail -n +3 | cut -d'|' -f2 | xargs -r docker rmi" || true

echo "✓ $TAG работает на $HOST"
