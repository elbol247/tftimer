# syntax=docker/dockerfile:1

# ---- build ----
FROM rust:1-bookworm AS build
WORKDIR /src

# Cache dependencies: build once with a stub main, then with the real sources.
COPY Cargo.toml Cargo.lock ./
RUN mkdir src && echo 'fn main() {}' > src/main.rs \
    && cargo build --release --locked \
    && rm -rf src target/release/deps/tftimer* target/release/tftimer* target/release/.fingerprint/tftimer-*

COPY src ./src
# Compiled into the binary (include_str!) and served at /changelog.
COPY CHANGELOG.md ./
RUN touch src/main.rs && cargo build --release --locked

# ---- runtime ----
FROM debian:bookworm-slim
# tzdata: the app stamps sessions/matches with *local* time (chrono::Local),
# so the container needs real zone info and a TZ.
# curl: healthcheck only.
RUN apt-get update \
    && apt-get install -y --no-install-recommends tzdata curl ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 --home-dir /app tftimer \
    && mkdir -p /app /data \
    && chown tftimer:tftimer /data

WORKDIR /app
COPY --from=build /src/target/release/tftimer /app/tftimer
COPY frontend /app/frontend

ENV TFTIMER_HOST=0.0.0.0 \
    TFTIMER_PORT=8080 \
    TFTIMER_DB=/data/tftimer.db \
    TFTIMER_FRONTEND_DIR=/app/frontend

USER tftimer
VOLUME ["/data"]
EXPOSE 8080

HEALTHCHECK --interval=30s --timeout=3s --start-period=10s --retries=3 \
    CMD curl -fsS http://127.0.0.1:8080/version || exit 1

CMD ["/app/tftimer"]
