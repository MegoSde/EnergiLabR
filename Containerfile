ARG BUILDER_IMAGE=dhi.io/rust:1.100.1-debian13-dev@sha256:06be4341d4a9c1de48583af974a2860b63732a6a373292db8e0bf17c8b9e5d47
FROM ${BUILDER_IMAGE} AS builder

RUN apt-get update && \
    apt-get install -y ca-certificates cmake protobuf-compiler && \
    rm -rf /var/lib/apt/lists/*

WORKDIR /app

COPY Cargo.toml Cargo.lock build.rs ./
RUN mkdir src && echo "fn main() {}" > src/main.rs
RUN cargo fetch --locked

COPY . .

RUN cargo install wasm-pack --version 0.15.1 --locked --root /opt/wasm-pack

ENV SQLX_OFFLINE=true

RUN cargo build --release --locked

# The minimal Distroless base does not supply GCC's unwind library.
RUN set -eu; \
    mkdir -p /app/runtime-lib; \
    libgcc="$(ldd /app/target/release/EnergiLabR | awk '$1 == "libgcc_s.so.1" {print $3}')"; \
    if [ -n "$libgcc" ]; then cp -L "$libgcc" /app/runtime-lib/; fi

WORKDIR /app/wasm/livedata
# DHI ships a native Rust compiler without rustup or the browser WASM standard library.
RUN set -eu; \
    if ! command -v rustup >/dev/null 2>&1; then \
        host="$(rustc -vV | sed -n 's/^host: //p')"; \
        version="$(rustc -vV | sed -n 's/^release: //p')"; \
        url="https://static.rust-lang.org/rustup/archive/1.29.0/$host/rustup-init"; \
        apt-get update; \
        apt-get install -y --no-install-recommends curl; \
        rm -rf /var/lib/apt/lists/*; \
        install_dir="$(mktemp -d)"; \
        curl -fsSL "$url" -o "$install_dir/rustup-init"; \
        curl -fsSL "$url.sha256" -o "$install_dir/rustup-init.sha256"; \
        checksum="$(cut -d ' ' -f1 "$install_dir/rustup-init.sha256")"; \
        printf '%s  %s\n' "$checksum" "$install_dir/rustup-init" | sha256sum -c -; \
        chmod +x "$install_dir/rustup-init"; \
        export CARGO_HOME=/opt/wasm-cargo RUSTUP_HOME=/opt/wasm-rustup; \
        RUSTUP_INIT_SKIP_PATH_CHECK=yes "$install_dir/rustup-init" -y --no-modify-path \
            --profile minimal --default-host "$host" --default-toolchain "$version" \
            --target wasm32-unknown-unknown; \
        rm -rf "$install_dir"; \
        export PATH="$CARGO_HOME/bin:$PATH"; \
    fi; \
    /opt/wasm-pack/bin/wasm-pack build --target web --out-dir ../../pkg/livedata -- --locked

# Let the non-root runtime read assets regardless of the host checkout's umask.
RUN chmod -R a+rX /app/templates /app/pkg /app/public && \
    mkdir -p /app/ssh-key-volume/keys && chmod 0700 /app/ssh-key-volume/keys

FROM gcr.io/distroless/base-nossl-debian13:nonroot@sha256:38a6bba8619abdfe8e2c907c3aad46e711088a07773fa56288b1664b9555a3b7

WORKDIR /app

ENV LD_LIBRARY_PATH=/app/lib

COPY --from=builder /app/target/release/EnergiLabR .
COPY --from=builder /app/runtime-lib/ ./lib/

COPY --from=builder /app/templates ./templates
COPY --from=builder /app/pkg ./pkg
COPY --from=builder /app/public ./public
COPY --from=builder --chown=65532:65532 /app/ssh-key-volume/ /var/lib/energilabr/

EXPOSE 3000

CMD ["./EnergiLabR"]
