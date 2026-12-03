FROM rust:1.100.0-bookworm@sha256:75d26c23c24cc6ea1cdabf0714a6bff8fd7bf3248716043fd7ae86dac7f41b94 AS builder

WORKDIR /app

COPY bin/market/Cargo.toml bin/market/Cargo.lock /app/bin/market/
COPY bin/market/src /app/bin/market/src

RUN cargo build --release --locked --manifest-path /app/bin/market/Cargo.toml

FROM debian:bookworm-slim@sha256:e67eeead736ff7bbe258ef088bff683635c561b1fcfefad0806c1df4ab49ce0e AS runtime

RUN apt-get update \
    && apt-get install --no-install-recommends -y ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd --system --gid 10001 market \
    && useradd --system --uid 10001 --gid market --no-create-home market

WORKDIR /app
COPY --from=builder --chown=10001:10001 \
    /app/bin/market/target/release/market /app/market

USER 10001:10001

ENTRYPOINT ["/app/market"]
