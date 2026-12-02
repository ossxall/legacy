FROM rust:1.100.0-bookworm@sha256:75d26c23c24cc6ea1cdabf0714a6bff8fd7bf3248716043fd7ae86dac7f41b94 AS builder

WORKDIR /app

COPY bin/legacy-feed/Cargo.toml bin/legacy-feed/Cargo.lock /app/bin/legacy-feed/
COPY bin/legacy-feed/src /app/bin/legacy-feed/src

RUN cargo build --release --locked --manifest-path /app/bin/legacy-feed/Cargo.toml

FROM debian:bookworm-slim@sha256:e67eeead736ff7bbe258ef088bff683635c561b1fcfefad0806c1df4ab49ce0e AS runtime

RUN apt-get update \
    && apt-get install --no-install-recommends -y ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd --system --gid 10001 feed \
    && useradd --system --uid 10001 --gid feed --no-create-home feed

WORKDIR /app
RUN mkdir -p /data && chown 10001:10001 /data

COPY --from=builder --chown=10001:10001 \
    /app/bin/legacy-feed/target/release/legacy-feed /app/legacy-feed

USER 10001:10001

ENTRYPOINT ["/app/legacy-feed"]
