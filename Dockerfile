# syntax=docker/dockerfile:1
FROM rust:1.100-bookworm AS build
WORKDIR /app

# 1. Build the dependencies against a stub main so this layer is cached until
#    Cargo.toml / Cargo.lock change, not on every source edit.
COPY Cargo.toml Cargo.lock rust-toolchain.toml build.rs ./
COPY migrations ./migrations
RUN mkdir -p src web && echo 'fn main() {}' > src/main.rs \
 && cargo build --release --locked \
 && rm -rf src target/release/uptimer target/release/deps/uptimer* target/release/.fingerprint/uptimer-*

# 2. Build the real thing. The touch matters: files copied from git can be older
#    than the stub build, and Cargo would then reuse the stub binary.
COPY src ./src
COPY web ./web
RUN touch src/main.rs && cargo build --release --locked

# Distroless: glibc, libgcc and CA certificates only. No shell, no package manager.
# It matches the bookworm build image's glibc. The :nonroot tag runs as UID/GID 65532, so the
# /data volume must be writable by that user (on a host bind mount: chown 65532:65532).
# For a shell while debugging, temporarily use the gcr.io/distroless/cc-debian12:debug-nonroot tag.
FROM gcr.io/distroless/cc-debian12:nonroot
COPY --from=build /app/target/release/uptimer /usr/local/bin/uptimer
# Config files (monitors.json, optional channels.json) are mounted at /config, not baked into the image.
ENV UPTIMER_BIND=0.0.0.0:8080 UPTIMER_DB=sqlite:///data/uptimer.db UPTIMER_CONFIG_DIR=/config
VOLUME /data
EXPOSE 8080
HEALTHCHECK --interval=30s --timeout=5s --start-period=20s --retries=3 CMD ["uptimer", "healthcheck"]
CMD ["uptimer"]
