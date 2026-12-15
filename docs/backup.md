# Backup & Restore

Database and media backup/restore for the stack. A backup is a **timestamped directory**
under `dumps/` (gitignored) created by `scripts/dump_all.sh` and consumed by
`scripts/restore_all.sh`. Both are driven through `make`.

Media (kassa installers, user photos) is in S3/MinIO, not on the container filesystem, so it
is copied with the MinIO client `mc` in docker (`scripts/s3_mirror.sh`, image `MINIO_MC_IMAGE`)
straight from and to the bucket configured by `DJANGO_MINIO_*`.

## Quick start

```bash
make dump                  # database + manifest only
make dump media            # database + manifest + all S3/MinIO media (slower)
make dev dump media        # same against the dev stack

make restore dumps/<ts>    # restore database + media + rewrite embedded URLs
make dev restore dumps/<ts>
```

`make dev …` runs the management commands inside the dev container (with
`--workdir /app/backend`); plain `make …` targets the production stack. Both read Postgres
credentials from `.env`.

## What a backup contains

A backup directory `dumps/<YYYY-MM-DD_HH-MM-SS>/` holds:

| File | Contents | Always? |
|------|----------|---------|
| `database.sql.gz` | `pg_dump --clean --if-exists --no-owner --no-privileges`, gzipped | yes |
| `manifest.json`   | bucket name and public media URL at dump time | yes |
| `media.tar.gz`    | every object of the bucket | only with `media` |

The server embeds its own static files, so the bucket holds only uploaded media.

## Copying media by hand

```bash
./scripts/s3_mirror.sh download some/folder   # bucket -> folder
./scripts/s3_mirror.sh upload some/folder     # folder -> bucket
```

## Restoring into a *different* S3/MinIO

The database stores only file **keys** (`kassa/…`, `users/…`); URLs are built from
`DJANGO_MINIO_CUSTOM_URL` and the bucket at request time. Loading the media into a new
bucket and pointing `DJANGO_MINIO_*` at it is enough; nothing in the database is rewritten.

## Automated database backups (optional)

The `make dump` flow above is **manual and on-demand**. For scheduled, retained,
optionally offsite DB backups in production, `docker-compose.prod.yml` ships an optional
`db-backup` service ([tiredofit/db-backup](https://github.com/tiredofit/docker-db-backup)),
**disabled by default** behind the `backup` compose profile.

**Scope: database only.** Media stays on the tooling above plus S3/MinIO bucket
versioning/replication — this service never touches it.

Enable it by activating the profile in `./.env`:

```bash
COMPOSE_PROFILES=backup      # then: make prod deploy
# or one-off: docker compose -f docker-compose.prod.yml --profile backup up -d
```

Configure via `.env` (full list in `.env.example`). It reuses the app's `POSTGRES_*`
credentials and connects to the `db` service:

| Variable | Purpose | Default |
|---|---|---|
| `DB_BACKUP_INTERVAL` | minutes between backups | `1440` (24h) |
| `DB_BACKUP_CLEANUP_TIME` | delete backups older than N minutes | `10080` (7d) |
| `DB_BACKUP_LOCATION` | `FILESYSTEM` or `S3` | `FILESYSTEM` |
| `DB_BACKUP_FS_PATH` | host path for filesystem dumps | `./db-backups` |
| `DB_BACKUP_S3_BUCKET` / `_PATH` / `_HOST` / `_REGION` / `_KEY_ID` / `_KEY_SECRET` | S3 target (own bucket/prefix, separate from media) | — |

**Restore** a produced dump (a compressed `pg_dump`) into the running database:

```bash
zstd -dc db-backups/<file>.sql.zst | \
  docker compose -f docker-compose.prod.yml exec -T db psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"
```

**When to skip it:** on **managed Postgres** (RDS / Cloud SQL / …) use the provider's
automated backups + PITR instead — this sidecar targets a self-hosted `db` container.

## Notes

- `dumps/` is gitignored; move backups off the host (object storage, another server) for
  real durability.
- The database restore is **in place** via the dump's `--clean --if-exists` statements
  (`psql -v ON_ERROR_STOP=1`) — it overwrites the current schema/data. There is no full
  `DROP DATABASE`. There is **no confirmation prompt**, so double-check the target stack.
- For very large buckets, mirroring bucket-to-bucket with `mc mirror` directly is faster than
  a tar through this machine.
- A DB-only `make dump` does not touch the storage. See `.env.example` for the `DJANGO_MINIO_*`
  variables.
