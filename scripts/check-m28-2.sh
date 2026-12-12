#!/usr/bin/env bash
set -euo pipefail
source "$(dirname -- "${BASH_SOURCE[0]}")/lib/milestones.sh"
m28_start 2 "$@"

gate map-contracts cargo test -p wasmd-cli -p wasmd-wit -p wasmd-component-validation --test map_contract --locked -j 1
gate related-regression cargo test -p wasmd-component-binary -p wasmd-component-validation \
    -p wasmd-wit -p wasmd-canonical-abi -p wasmd-wasi-02 -p wasmd-wasi-03 \
    -p wasmd-cli -p wasmd-spec-test --locked -j 1
gate clippy cargo clippy -p wasmd-component-validation -p wasmd-wit -p wasmd-cli --all-targets --locked -j 1 -- -D warnings
m28_build_cli
m28_profiles
cp -- spec/wasi-031-upgrade.json "$output/"
sha256sum -- Cargo.lock scripts/check-m28-2.sh scripts/check-wasi-031-baseline.py \
    spec/wasi-031-upgrade.json crates/wasmd-component-validation/src/lib.rs \
    crates/wasmd-component-validation/src/features.rs crates/wasmd-component-validation/src/map_keys.rs \
    crates/wasmd-component-validation/tests/map_contract.rs crates/wasmd-wit/tests/map_contract.rs \
    crates/wasmd-cli/tests/map_contract.rs scripts/lib/milestones.sh > "$output/source-hashes.log"
printf 'M28.2 local checks passed. Reports: %s\n' "$output"
