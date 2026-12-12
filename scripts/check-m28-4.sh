#!/usr/bin/env bash
set -euo pipefail
source "$(dirname -- "${BASH_SOURCE[0]}")/lib/milestones.sh"
m28_start 4 "$@"

gate annotations-both-backends cargo test -p wasmd --features cranelift --test component_annotations --locked -j 1
gate annotations-wit-cli cargo test -p wasmd-wit -p wasmd-cli --test annotations --locked -j 1
m28_related_regression
gate annotations-interpreter-only cargo test -p wasmd --no-default-features --test component_annotations --locked -j 1
gate clippy cargo clippy -p wasmd -p wasmd-cli -p wasmd-wit --all-targets --all-features --locked -j 1 -- -D warnings
gate clippy-interpreter cargo clippy -p wasmd --all-targets --no-default-features --locked -j 1 -- -D warnings
m28_build_cli
m28_profiles
cp -- spec/wasi-031-upgrade.json "$output/"
sha256sum -- Cargo.lock scripts/check-m28-4.sh scripts/check-wasi-031-baseline.py \
    spec/wasi-031-upgrade.json crates/wasmd/src/component_runtime.rs \
    crates/wasmd/src/component_runtime/annotations.rs crates/wasmd/tests/component_annotations.rs \
    crates/wasmd-wit/src/lib.rs crates/wasmd-wit/tests/annotations.rs crates/wasmd-cli/src/main.rs \
    crates/wasmd-cli/tests/annotations.rs scripts/lib/milestones.sh > "$output/source-hashes.log"
printf 'M28.4 local checks passed. Reports: %s\n' "$output"
