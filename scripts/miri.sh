#!/usr/bin/env bash
set -euo pipefail
if [[ ${1:-} == --help || ${1:-} == -h ]]; then echo "Usage: $0"; exit 0; fi
(( $# == 0 )) || { echo "Usage: $0" >&2; exit 2; }
cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."
if ! rustup run nightly rustc --version >/dev/null 2>&1; then rustup toolchain install nightly --profile minimal; fi
rustup component add miri --toolchain nightly
cargo +nightly miri setup
MIRIFLAGS='-Zmiri-strict-provenance -Zmiri-symbolic-alignment-check' \
    cargo +nightly miri test --locked -p wasmd-types -p wasmd-binary -p wasmd-validation
