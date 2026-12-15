# Образ сервера Ombor (Rust). Один файл программы: HTTP, WebSocket касс, кабинет, админка,
# фоновые задачи. Сборка идёт в CI (build-push.yml), на сервере образ только скачивается.
#
#   docker build -t ombor .                 # рабочий образ (последняя стадия)
#   docker build --target test -t ombor-test .   # тесты для docker-compose.test.yml

FROM rust:1-slim-bookworm AS build
# Компилятор C для libpq, которую pq-sys собирает вместе с программой.
RUN apt-get update && apt-get install -y --no-install-recommends build-essential pkg-config \
    && rm -rf /var/lib/apt/lists/*
WORKDIR /src

# Сначала только зависимости: этот слой кэшируется, пока не меняется Cargo.lock.
COPY server/Cargo.toml server/Cargo.lock ./
# Заглушки удаляются вместе со всем, что cargo собрал для самого сервера (и вывод build.rs),
# иначе настоящий build.rs со старым временем файла не перезапустится.
RUN mkdir -p src templates static migrations \
    && echo 'fn main() {}' > src/main.rs && touch src/lib.rs && echo 'fn main() {}' > build.rs \
    && cargo build --release --locked \
    && cargo clean --release -p ombor-server \
    && rm -rf src build.rs

COPY server/ ./
RUN touch build.rs src/main.rs src/lib.rs \
    && cargo build --release --locked && cp target/release/ombor /usr/local/bin/ombor

# Тесты в CI: нужен Postgres (docker-compose.test.yml). Собираются при сборке образа,
# контейнер только запускает их.
FROM build AS test
ENV OMBOR_PASSWORD_ITERATIONS=1000
RUN cargo test --release --locked --no-run
CMD ["cargo", "test", "--release", "--locked"]

FROM debian:bookworm-slim AS runtime
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --create-home --uid 1000 app
COPY --from=build /usr/local/bin/ombor /usr/local/bin/ombor
USER app
# glibc иначе заводит по арене памяти на поток: на слабом сервере это лишние мегабайты.
ENV BIND=0.0.0.0:8000 \
    MALLOC_ARENA_MAX=2
EXPOSE 8000
HEALTHCHECK --interval=30s --timeout=3s --start-period=30s --retries=5 CMD ["ombor", "healthcheck"]
ENTRYPOINT ["ombor"]
CMD ["serve"]
