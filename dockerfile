FROM rust:1.90 AS builder

RUN apt-get update && \
    apt-get install -y protobuf-compiler curl && \
    rm -rf /var/lib/apt/lists/*

WORKDIR /app

COPY Cargo.toml Cargo.lock ./
RUN mkdir src && echo "fn main() {}" > src/main.rs
RUN cargo fetch

COPY . .

RUN curl https://rustwasm.github.io/wasm-pack/installer/init.sh -sSf | sh

ENV SQLX_OFFLINE=true

RUN cargo build --release

WORKDIR /app/wasm/livedata
RUN wasm-pack build --target web --out-dir ../../pkg/livedata

FROM debian:bookworm-slim

WORKDIR /app

RUN apt-get update && apt-get install -y libssl3 && rm -rf /var/lib/apt/lists/*

COPY --from=builder /app/target/release/EnergiLabR .

COPY --from=builder /app/templates ./templates
COPY --from=builder /app/pkg ./pkg
COPY --from=builder /app/public ./public

EXPOSE 3000

CMD ["./EnergiLabR"]