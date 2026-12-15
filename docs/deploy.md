# Deploy runbook

The full command list (in Russian) is in the README, section «Сервер savdo (ombor.mintora.uz)».
This page explains the model.

**The model:** the server image is built on a developer machine or in CI and pushed to Docker Hub
as `diamondman51/ombor_backend` (public, next to the Savdo images). The server only pulls it, it
never builds. The server holds a stack folder (`/webapps/ombor` on `savdo`) with three files:
`.env` (secrets, mode 600), `docker-compose.prod.yml` and `nginx/nginx.conf`. HTTPS is terminated
by the server's own nginx (`/etc/nginx/sites-available/ombor`, copy in `nginx/server-site.conf`),
which proxies to the stack's nginx on `127.0.0.1:8070`.

## Deploy a new version

```bash
./scripts/deploy.sh            # build linux/amd64, push <short-sha> + latest, copy compose/nginx, restart
```

The server applies migrations and creates the superuser on start (`ombor serve`). The two newest
image tags stay on the server for rollback. `IMAGE= ./scripts/deploy.sh` ships the image over ssh
instead of Docker Hub.

## First deploy on a new server

1. DNS A record for the domain → the server IP.
2. Stack folder with `docker-compose.prod.yml`, `nginx/nginx.conf` and a `.env` generated on the
   server (`ENVIRONMENT=prod`, `APP_HOST=127.0.0.1`, `APP_PORT=<free port>`, secrets from
   `openssl rand`). Template: README, «Как сервер настроен».
3. Server nginx site on port 80 → `certbot certonly --nginx --cert-name ombor -d <domain>` →
   full `nginx/server-site.conf` with HTTPS → `nginx -t && systemctl reload nginx`.
4. `./scripts/deploy.sh <ssh-host>`.

The edge proxy (here the server's nginx) must send `X-Forwarded-Proto: https`: in `prod` the server
redirects plain HTTP to HTTPS (Django's `SECURE_SSL_REDIRECT`), so a missing header loops. It must
also put the real client IP in `X-Forwarded-For` and drop a client-supplied one
(`proxy_set_header X-Forwarded-For $remote_addr;`): the login limits and session records use it.

If `backend` never becomes healthy, read `docker compose -f docker-compose.prod.yml logs backend`:
`ombor serve` stops with a message for a placeholder `DJANGO_SUPERUSER_PASSWORD`, a weak
`DJANGO_SECRET_KEY`, a database created by Django that misses its migrations, or a Postgres that does
not answer within a minute.

## CI (optional)

- `build-push.yml` (push to `master`, tags `v*`): runs the Rust tests (`docker-compose.test.yml`),
  then pushes `diamondman51/ombor_backend:<short-sha>` and `:latest`. Secrets: `DOCKERHUB_USERNAME`,
  `DOCKERHUB_TOKEN` (Docker Hub access token with write access).
- `deploy.yml`: over SSH sets `BACKEND_IMAGE` in the server's `.env` to the new tag and restarts the
  stack. Environment secrets: `SSH_HOST`, `SSH_PORT`, `SSH_USER`, `SSH_KEY`, `SSH_FINGERPRINT`,
  `DEPLOY_PATH` (`/webapps/ombor`); `DOCKERHUB_*` only if the image repo is made private. Runs after
  a successful build when the repository variable `AUTO_DEPLOY=true`, or by hand (Actions → Deploy →
  Run workflow → image tag). It changes only the image: after editing `docker-compose.prod.yml` or
  `nginx/nginx.conf`, run `./scripts/deploy.sh` once.

## Rollback

```bash
ssh savdo
cd /webapps/ombor
docker image ls diamondman51/ombor_backend                 # tags on the server
sed -i 's|^BACKEND_IMAGE=.*|BACKEND_IMAGE=diamondman51/ombor_backend:<tag>|' .env
docker compose -f docker-compose.prod.yml up -d
```

Every pushed tag also stays on Docker Hub. Only the image rolls back: a migration that has already
run does not. Make a dump before risky releases (see [backup.md](backup.md)).
