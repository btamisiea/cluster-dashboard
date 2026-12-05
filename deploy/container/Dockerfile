# Multi-stage build: the Rust gateway plus the Leptos/WASM front-end in one
# small runtime image. The resulting image has no site-specific values; on
# first start it serves the /setup wizard until a config is saved.
#
#   docker build -f deploy/container/Dockerfile -t cluster-dashboard .
#   docker run -d -p 8088:8088 -v dashboard-data:/data cluster-dashboard

FROM rust:1-bookworm AS build
WORKDIR /src

# Trunk for the Leptos build. The wasm target is added AFTER the toolchain
# file is in place: rust-toolchain.toml pins "stable", and a target added to
# the image's default toolchain does not carry over to the pinned one.
RUN cargo install trunk --locked

COPY Cargo.toml Cargo.lock rust-toolchain.toml ./
RUN rustup target add wasm32-unknown-unknown
COPY src ./src
COPY ui ./ui

RUN cd ui && trunk build --release
RUN cargo build --release --bin pve-gateway

FROM debian:bookworm-slim
RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates curl \
 && rm -rf /var/lib/apt/lists/* \
 && useradd --system --uid 10001 --home-dir /data --shell /usr/sbin/nologin dashboard \
 && mkdir -p /data /app && chown dashboard: /data

COPY --from=build /src/target/release/pve-gateway /usr/local/bin/pve-gateway
COPY --from=build /src/ui/dist /app/dist
COPY deploy/container/entrypoint.sh /usr/local/bin/entrypoint.sh
RUN chmod 0755 /usr/local/bin/entrypoint.sh

ENV BIND=0.0.0.0:8088 \
    STATIC_DIR=/app/dist \
    DASHBOARD_CONFIG=/data/config.json \
    AUDIT_LOG=/data/audit.jsonl \
    SETUP_MODE=1

VOLUME ["/data"]
EXPOSE 8088
USER 10001
HEALTHCHECK --interval=30s --timeout=5s --start-period=15s \
  CMD curl -fsS http://127.0.0.1:8088/healthz || exit 1
ENTRYPOINT ["/usr/local/bin/entrypoint.sh"]
