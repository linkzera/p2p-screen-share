# syntax=docker/dockerfile:1

FROM rust:1-slim-bookworm AS builder
WORKDIR /app

COPY rust ./rust
WORKDIR /app/rust
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/app/rust/target \
    cargo build --release --locked -p salinha-signaling \
    && cp /app/rust/target/release/salinha-signaling /tmp/salinha-signaling

FROM debian:bookworm-slim AS runner
WORKDIR /app

RUN apt-get update \
  && apt-get install -y --no-install-recommends ca-certificates curl \
  && rm -rf /var/lib/apt/lists/* \
  && useradd --system --no-create-home salinha

ENV PORT=8787
ENV HOST=0.0.0.0
ENV RUST_LOG=info

COPY --from=builder /tmp/salinha-signaling /usr/local/bin/salinha-signaling

USER salinha
EXPOSE 8787

HEALTHCHECK --interval=30s --timeout=3s --start-period=10s --retries=3 \
  CMD curl -fsS "http://127.0.0.1:${PORT:-8787}/healthz" >/dev/null || exit 1

CMD ["/usr/local/bin/salinha-signaling"]
