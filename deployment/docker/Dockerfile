# Multi-stage OCI container build for Bambo.Far (non-root, minimal runtime).
FROM rust:1.100-slim-bookworm AS builder
WORKDIR /src
COPY Cargo.toml rust-toolchain.toml ./
COPY crates ./crates
RUN cargo build --release --bin bambo

FROM debian:bookworm-slim AS runtime
RUN groupadd -r bambo && useradd -r -g bambo -d /home/container -m bambo
USER bambo
WORKDIR /home/container
COPY --from=builder /src/target/release/bambo /usr/local/bin/bambo

LABEL org.opencontainers.image.title="Bambo.Far" \
      org.opencontainers.image.description="Rust-first, region-parallel Minecraft server platform" \
      org.opencontainers.image.licenses="Apache-2.0"

ENV BAMBO_BIND="0.0.0.0" \
    BAMBO_PORT="25565" \
    BAMBO_PROFILE="balanced" \
    BAMBO_DATA_DIR="/home/container/data"

EXPOSE 25565/tcp
STOPSIGNAL SIGTERM
ENTRYPOINT ["/usr/local/bin/bambo"]
CMD ["start", "--non-interactive"]
