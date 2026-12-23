#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
if ! command -v cargo >/dev/null; then source "$HOME/.cargo/env"; fi
npm run build
node --test src/*.test.mjs
cargo fmt --all --check
cargo clippy --release --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked --release -- --nocapture
node tests/ui.mjs
node tests/film-packages.mjs
cargo build --release --locked -p omni-server -p omni-cli
node tests/cli.mjs
node tests/web.mjs
node tests/media.mjs
