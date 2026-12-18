#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
if ! command -v rustc >/dev/null; then source "$HOME/.cargo/env"; fi
mkdir -p .build
npm run build
# Rust panic locations can embed the builder's home directory in local archives.
if [ -z "${RUSTFLAGS:-}" ] && [ -z "${CARGO_ENCODED_RUSTFLAGS:-}" ]; then
  export CARGO_ENCODED_RUSTFLAGS="--remap-path-prefix=$HOME=/builder"
fi
cargo build --release --locked --manifest-path src-tauri/Cargo.toml --features custom-protocol
if [ "$(uname -s)" = Darwin ]; then
  npm run tauri -- bundle --bundles app
  bundle='target/release/bundle/macos/Omni Library.app'
  # Reject stale worker binaries left by a previous local build.
  if [ -e "$bundle/Contents/MacOS/omni-service" ]; then
    echo "Unexpected 0.1.x helper in bundle. Rebuild in a clean target directory." >&2
    exit 1
  fi
  codesign --force --deep --sign - "$bundle"
  codesign --verify --deep --strict "$bundle"
else
  npm run tauri -- bundle
fi
