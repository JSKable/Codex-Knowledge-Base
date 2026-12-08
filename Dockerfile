# syntax=docker/dockerfile:1
# Codex hosted server: one binary serving the web client, REST API and WebSockets.
FROM rust:1-bookworm AS build
RUN rustup target add wasm32-unknown-unknown \
 && curl -fsSL https://github.com/trunk-rs/trunk/releases/download/v0.21.14/trunk-x86_64-unknown-linux-gnu.tar.gz | tar -xz -C /usr/local/bin
WORKDIR /src
COPY . .
RUN cd crates/codex-web && trunk build --release
RUN cargo build --release -p codex-server --features embed-web

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates && rm -rf /var/lib/apt/lists/*
COPY --from=build /src/target/release/codex-server /usr/local/bin/codex-server
ENV CODEX_DATA_DIR=/data CODEX_BIND=0.0.0.0:8080
VOLUME /data
EXPOSE 8080
CMD ["codex-server"]
