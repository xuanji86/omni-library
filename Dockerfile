# syntax=docker/dockerfile:1
FROM --platform=$BUILDPLATFORM node:24-bookworm-slim AS ui
WORKDIR /app
COPY package*.json ./
RUN npm ci
COPY index.html tsconfig.json ./
COPY src src
COPY src-tauri/icons/128x128.png src-tauri/icons/128x128.png
RUN npm run build

FROM --platform=$BUILDPLATFORM rust:1.92-bookworm AS server
WORKDIR /app
ARG TARGETARCH
COPY Cargo.* ./
COPY crates crates
COPY src-tauri/Cargo.toml src-tauri/
RUN set -eu; mkdir src-tauri/src; touch src-tauri/src/main.rs src-tauri/src/lib.rs; \
    case "$TARGETARCH" in amd64) arch=x86_64;; arm64) arch=aarch64;; *) exit 1;; esac; \
    target="$arch-unknown-linux-gnu"; \
    if [ "$TARGETARCH" != "$(dpkg --print-architecture)" ]; then \
      dpkg --add-architecture "$TARGETARCH"; apt-get update; \
      apt-get install -y --no-install-recommends "gcc-$(echo "$arch" | tr _ -)-linux-gnu" "libc6-dev-$TARGETARCH-cross" "libssl-dev:$TARGETARCH"; \
      rustup target add "$target"; \
      export PKG_CONFIG_ALLOW_CROSS=1 PKG_CONFIG_LIBDIR="/usr/lib/$arch-linux-gnu/pkgconfig"; \
      export "CARGO_TARGET_$(echo "$target" | tr 'a-z-' 'A-Z_')_LINKER=$arch-linux-gnu-gcc"; \
    fi; \
    cargo build -p omni-server --locked --release --target "$target"; \
    cp "target/$target/release/omni-server" /omni-server

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates libssl3 && rm -rf /var/lib/apt/lists/* && install -d -o 10001 -g 10001 -m 700 /data
COPY --from=server /omni-server /usr/local/bin/
COPY --from=ui /app/dist /web
ENV OMNI_WEB=/web OMNI_DATA=/data OMNI_BIND=0.0.0.0:8787
USER 10001:10001
EXPOSE 8787
ENTRYPOINT ["/usr/local/bin/omni-server"]
