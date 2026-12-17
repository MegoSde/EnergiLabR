ARG BUILDER_IMAGE=dhi.io/rust:1.100.1-debian13-dev@sha256:f8cf96c48018e084d51c62b88b3c341103a564fda3ffb4b84da4af970131d5dd
FROM ${BUILDER_IMAGE} AS builder

RUN apt-get update && \
    apt-get upgrade -y && \
    apt-get install -y ca-certificates cmake protobuf-compiler binaryen && \
    rm -rf /var/lib/apt/lists/*

WORKDIR /app

COPY . .

ENV SQLX_OFFLINE=true

RUN --mount=type=cache,id=energilabr-cargo,target=/var/cache/energilabr-cargo,sharing=locked \
    CARGO_HOME=/var/cache/energilabr-cargo cargo build --release --locked

# The minimal Distroless base does not supply GCC's unwind library.
RUN set -eu; \
    mkdir -p /app/runtime-lib; \
    libgcc="$(ldd /app/target/release/EnergiLabR | awk '$1 == "libgcc_s.so.1" {print $3}')"; \
    if [ -n "$libgcc" ]; then cp -L "$libgcc" /app/runtime-lib/; fi

WORKDIR /app/wasm/livedata
# DHI ships a native Rust compiler without rustup or the browser WASM standard library.
RUN --mount=type=cache,id=energilabr-cargo,target=/var/cache/energilabr-cargo,sharing=locked \
    set -eu; \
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
    else \
        rustup target add wasm32-unknown-unknown; \
    fi; \
    export CARGO_HOME=/var/cache/energilabr-cargo; \
    bindgen_version="$(sed -n '/^name = "wasm-bindgen"$/{n;s/^version = "\([^"]*\)"$/\1/p;}' Cargo.lock)"; \
    test -n "$bindgen_version"; \
    cargo install wasm-bindgen-cli --version "=$bindgen_version" --locked --bin wasm-bindgen --root /opt/wasm-bindgen; \
    cargo build --release --locked --target wasm32-unknown-unknown --target-dir /app/wasm-target; \
    out_dir=/app/pkg/livedata; \
    mkdir -p "$out_dir"; \
    /opt/wasm-bindgen/bin/wasm-bindgen --target web --out-dir "$out_dir" \
        /app/wasm-target/wasm32-unknown-unknown/release/wasm_livedata.wasm; \
    wasm-opt -O --all-features "$out_dir/wasm_livedata_bg.wasm" -o /tmp/wasm_livedata_bg.wasm; \
    mv /tmp/wasm_livedata_bg.wasm "$out_dir/wasm_livedata_bg.wasm"; \
    test -s "$out_dir/wasm_livedata.js"; \
    test -s "$out_dir/wasm_livedata_bg.wasm"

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
