FROM rust:1.100-bookworm AS build
WORKDIR /app
COPY . .
RUN cargo build --release

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates && rm -rf /var/lib/apt/lists/*
COPY --from=build /app/target/release/uptimer /usr/local/bin/uptimer
# Config files (monitors.json, optional channels.json) are mounted at /config, not baked into the image.
ENV UPTIMER_BIND=0.0.0.0:8080 UPTIMER_DB=sqlite:///data/uptimer.db UPTIMER_CONFIG_DIR=/config
VOLUME /data
EXPOSE 8080
CMD ["uptimer"]
