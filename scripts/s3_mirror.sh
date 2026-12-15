#!/usr/bin/env bash
#
# Copy the whole S3/MinIO bucket of the app to a local folder or back, with the MinIO
# client in docker (no Python, no app container needed).
#
#   ./scripts/s3_mirror.sh download <folder>   # bucket -> folder
#   ./scripts/s3_mirror.sh upload <folder>     # folder -> bucket
#
# Endpoint and keys come from .env (DJANGO_MINIO_*), the same ones the server uses.
set -euo pipefail
cd "$(dirname "$0")/.."

MODE="${1:-}"
FOLDER="${2:-}"
if [ -z "$MODE" ] || [ -z "$FOLDER" ]; then
  echo "Usage: ./scripts/s3_mirror.sh download|upload <folder>" >&2
  exit 1
fi

set -a
. ./.env
set +a
: "${DJANGO_MINIO_ENDPOINT:?DJANGO_MINIO_ENDPOINT is not set in .env}"
: "${DJANGO_MINIO_BUCKET_NAME:?DJANGO_MINIO_BUCKET_NAME is not set in .env}"
: "${DJANGO_MINIO_ACCESS_KEY:?DJANGO_MINIO_ACCESS_KEY is not set in .env}"
: "${DJANGO_MINIO_SECRET_KEY:?DJANGO_MINIO_SECRET_KEY is not set in .env}"
MC_IMAGE="${MINIO_MC_IMAGE:-minio/mc:latest}"

scheme="${DJANGO_MINIO_ENDPOINT%%://*}"
host="${DJANGO_MINIO_ENDPOINT#*://}"
host="${host%%/*}"
export MC_HOST_app="${scheme}://${DJANGO_MINIO_ACCESS_KEY}:${DJANGO_MINIO_SECRET_KEY}@${host}"

mkdir -p "$FOLDER"
ABS="$(cd "$FOLDER" && pwd)"
case "$MODE" in
  download) FROM="app/${DJANGO_MINIO_BUCKET_NAME}"; TO="/data" ;;
  upload)   FROM="/data"; TO="app/${DJANGO_MINIO_BUCKET_NAME}" ;;
  *) echo "Unknown mode: $MODE (download|upload)" >&2; exit 1 ;;
esac

# mc runs as the calling user, not as the image's root: on Linux the downloaded files must be
# owned by the caller, otherwise `make dump media` cannot delete its own temporary copy.
# HOME/MC_CONFIG_DIR give mc a writable config folder under any uid.
docker run --rm --add-host host.docker.internal:host-gateway \
  --user "$(id -u):$(id -g)" -e HOME=/tmp -e MC_CONFIG_DIR=/tmp/.mc \
  -e MC_HOST_app -v "$ABS:/data" "$MC_IMAGE" mirror --quiet --overwrite "$FROM" "$TO"
