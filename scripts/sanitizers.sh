#!/usr/bin/env bash
set -euo pipefail
if [[ ${1:-} == --help || ${1:-} == -h ]]; then echo "Usage: $0"; exit 0; fi
(( $# == 0 )) || { echo "Usage: $0" >&2; exit 2; }
cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."
if ! rustup run nightly rustc --version >/dev/null 2>&1; then rustup toolchain install nightly --profile minimal; fi
host=$(rustc +nightly -vV | sed -n 's/^host: //p')
RUSTFLAGS=-Zsanitizer=address RUSTDOCFLAGS=-Zsanitizer=address \
    cargo +nightly test --workspace --all-features --locked --target "$host"
