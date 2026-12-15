#!/usr/bin/env bash
#
# Create a timestamped backup under ./dumps/<ts>/:
#   database.sql.gz  — full pg_dump (gzipped, --clean --if-exists)
#   manifest.json    — bucket and public media URL at the time of the dump
#   media.tar.gz     — all S3/MinIO media objects (only with the "media" argument)
#
# Media lives in S3/MinIO (not on the container filesystem), so it is copied with the
# MinIO client (`mc`, image MINIO_MC_IMAGE) straight from the bucket.
#
# Usage:
#   make dump                 # database + manifest
#   make dump media           # + media dump from S3/MinIO (slower; downloads the bucket)
#   make dev dump media       # same, dev stack
#   ./scripts/dump_all.sh [media]
#
set -euo pipefail
cd "$(dirname "$0")/.."

COMPOSE="${COMPOSE:-docker compose}"

WITH_MEDIA=0
for arg in "$@"; do
  case "$arg" in
    media | --media) WITH_MEDIA=1 ;;
  esac
done

ENV_FILE="./.env"
if [ ! -f "$ENV_FILE" ]; then
  echo "Error: $ENV_FILE not found (needed for Postgres credentials)." >&2
  exit 1
fi
set -a
. "$ENV_FILE"
set +a
: "${POSTGRES_USER:?POSTGRES_USER is not set in .env}"
: "${POSTGRES_DB:?POSTGRES_DB is not set in .env}"

TS="$(date +%Y-%m-%d_%H-%M-%S)"
DIR="dumps/${TS}"
mkdir -p "$DIR"
echo "→ Backing up to ${DIR}"

echo "  • database…"
$COMPOSE exec -T db pg_dump -U "$POSTGRES_USER" -d "$POSTGRES_DB" \
  --clean --if-exists --no-owner --no-privileges \
  | gzip >"$DIR/database.sql.gz"

echo "  • manifest…"
printf '{"bucket": "%s", "media_base_url": "%s"}\n' "${DJANGO_MINIO_BUCKET_NAME:-}" "${DJANGO_MINIO_CUSTOM_URL:-}" >"$DIR/manifest.json"

if [ "$WITH_MEDIA" -eq 1 ]; then
  echo "  • media from S3/MinIO (this can take a while)…"
  ./scripts/s3_mirror.sh download "$DIR/media"
  tar -czf "$DIR/media.tar.gz" -C "$DIR" media
  rm -rf "$DIR/media"
fi

echo "✓ Backup complete:"
du -sh "$DIR"/* 2>/dev/null || true
