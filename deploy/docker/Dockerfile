FROM rust:1.95-bookworm AS builder
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
COPY apps/vant-desktop/src-tauri/Cargo.toml ./apps/vant-desktop/src-tauri/Cargo.toml
RUN mkdir -p apps/vant-desktop/src-tauri/src && echo "pub fn placeholder() {}" > apps/vant-desktop/src-tauri/src/lib.rs
RUN cargo build --release -p vant-daemon -p vant-cli

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates && rm -rf /var/lib/apt/lists/* \
    && useradd --system --create-home --home-dir /var/lib/vant --shell /usr/sbin/nologin vant
COPY --from=builder /src/target/release/vantd /usr/local/bin/vantd
COPY --from=builder /src/target/release/vant /usr/local/bin/vant
USER vant
ENV OLLAMA_NO_CLOUD=1
ENTRYPOINT ["/usr/local/bin/vantd"]
CMD ["--data-dir", "/var/lib/vant"]
