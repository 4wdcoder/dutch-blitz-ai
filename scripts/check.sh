#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")/.."

cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
# Release builds compile out debug-only helpers; ensure no binary depends on them.
cargo check --release -p dutch-blitz-bot --all-targets
