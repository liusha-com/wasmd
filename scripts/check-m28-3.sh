#!/usr/bin/env bash
set -euo pipefail
source "$(dirname -- "${BASH_SOURCE[0]}")/lib/milestones.sh"
m28_start 3 "$@"

gate map-abi-both-backends cargo test -p wasmd --features cranelift --test map_abi --locked -j 1
gate map-internal cargo test -p wasmd --features cranelift --lib component_runtime::map_tests --locked -j 1
m28_related_regression
gate map-interpreter-only cargo test -p wasmd --no-default-features --test map_abi --locked -j 1
gate clippy cargo clippy -p wasmd -p wasmd-cli --all-targets --all-features --locked -j 1 -- -D warnings
gate clippy-interpreter cargo clippy -p wasmd --all-targets --no-default-features --locked -j 1 -- -D warnings
m28_build_cli
m28_profiles
cp -- spec/wasi-031-upgrade.json "$output/"
sha256sum -- Cargo.lock scripts/check-m28-3.sh scripts/check-wasi-031-baseline.py \
    spec/wasi-031-upgrade.json crates/wasmd/src/component_runtime.rs \
    crates/wasmd/src/component_runtime/map_tests.rs crates/wasmd/tests/map_abi.rs \
    crates/wasmd/tests/fixtures/map-resource-future.wat scripts/lib/milestones.sh > "$output/source-hashes.log"
printf 'M28.3 local checks passed. Reports: %s\n' "$output"
