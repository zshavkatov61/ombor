#!/usr/bin/env bash
#
# Выкатка сервера Ombor: образ собирается на этом компьютере, уходит на Docker Hub
# (diamondman51/ombor_backend, как образы Savdo), сервер скачивает его и перезапускает стек.
#
#   ./scripts/deploy.sh            # на хост savdo (как в ~/.ssh/config), в /webapps/ombor
#   ./scripts/deploy.sh myserver   # на другой хост
#
# Переменные: IMAGE (по умолчанию diamondman51/ombor_backend), DIR (папка на сервере,
# по умолчанию /webapps/ombor), PLATFORM (по умолчанию linux/amd64).
# IMAGE= (пусто): без Docker Hub, образ переносится по ssh (docker save | docker load).
# Нужны: `docker login` на этом компьютере и на сервере (у публичного репозитория на
# сервере можно без входа) и .env в DIR на сервере (первый запуск: README, «Сервер savdo»).
set -euo pipefail
cd "$(dirname "$0")/.."

HOST="${1:-savdo}"
DIR="${DIR:-/webapps/ombor}"
PLATFORM="${PLATFORM:-linux/amd64}"
IMAGE="${IMAGE-diamondman51/ombor_backend}"
SUFFIX=""
git diff --quiet HEAD -- server Dockerfile || SUFFIX="-dirty"
VERSION="$(git rev-parse --short HEAD)${SUFFIX}"
TAG="${IMAGE:-ombor-server}:${VERSION}"

ssh "$HOST" "test -f '$DIR/.env'" || {
  echo "На $HOST нет $DIR/.env: сначала первый запуск по README (раздел «Сервер savdo»)." >&2
  exit 1
}

echo "→ образ $TAG для $PLATFORM"
docker build --platform "$PLATFORM" -t "$TAG" .

if [ -n "$IMAGE" ]; then
  echo "→ Docker Hub: $TAG и $IMAGE:latest"
  docker tag "$TAG" "$IMAGE:latest"
  docker push -q "$TAG"
  docker push -q "$IMAGE:latest"
else
  echo "→ перенос образа на $HOST по ssh"
  docker save "$TAG" | gzip | ssh "$HOST" 'gunzip | docker load'
fi

echo "→ файлы стека"
ssh "$HOST" "mkdir -p '$DIR/nginx'"
scp -q docker-compose.prod.yml "$HOST:$DIR/docker-compose.prod.yml"
scp -q nginx/nginx.conf "$HOST:$DIR/nginx/nginx.conf"

# Образ из Docker Hub скачивается (pull_policy: always), перенесённый по ssh уже на месте.
PULL="always"
[ -n "$IMAGE" ] || PULL="never"
echo "→ запуск (миграции и суперпользователь при старте сервера)"
ssh "$HOST" "cd '$DIR' \
  && sed -i 's|^BACKEND_IMAGE=.*|BACKEND_IMAGE=$TAG|' .env \
  && docker compose -f docker-compose.prod.yml up -d --pull $PULL --wait --remove-orphans \
  && docker compose -f docker-compose.prod.yml ps"

echo "→ старые образы на сервере (последние два остаются для отката)"
REPO="${IMAGE:-ombor-server}"
ssh "$HOST" "docker image ls '$REPO' --format '{{.CreatedAt}}|{{.Repository}}:{{.Tag}}' | grep -v ':latest$' | sort -r | tail -n +3 | cut -d'|' -f2 | xargs -r docker rmi" || true

echo "✓ $TAG работает на $HOST"
