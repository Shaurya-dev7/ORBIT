# Multi-stage local production Dockerfile for ORBIT (`orbitd` + `orbit`)
FROM rust:1.94-slim-bookworm AS builder

WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates

RUN cargo build --release --bin orbitd --bin orbit

FROM debian:bookworm-slim AS runtime

RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates curl \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --create-home --home-dir /home/orbit orbit \
    && mkdir -p /data \
    && chown -R orbit:orbit /data

COPY --from=builder /src/target/release/orbitd /usr/local/bin/orbitd
COPY --from=builder /src/target/release/orbit /usr/local/bin/orbit

USER orbit
WORKDIR /data

ENV ORBIT_BIND_ADDR=0.0.0.0:8080
ENV ORBIT_DATA_DIR=/data
ENV ORBIT_LOG_FORMAT=json

EXPOSE 8080

HEALTHCHECK --interval=15s --timeout=5s --start-period=10s --retries=3 \
  CMD curl -fsS http://127.0.0.1:8080/v1/health || exit 1

ENTRYPOINT ["/usr/local/bin/orbitd"]
