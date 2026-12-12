#!/usr/bin/env bash
set -euo pipefail
source "$(dirname -- "${BASH_SOURCE[0]}")/lib/milestones.sh"
m28_start 7 "$@"

gate wit-snapshot-identity "$python" scripts/generate-wasi-031-contract.py "$wasi_root" --check
gate cost-checker "$python" -m unittest discover -s scripts -p test_component_cost_031.py -v
gate fuzz-checker "$python" -m unittest discover -s scripts -p test_check_component_fuzz_031.py -v
gate component-structured cargo test -p wasmd --test component_hardening --all-features --locked -j 1
gate map-lifecycle-cancel cargo test -p wasmd --test map_abi --all-features --locked -j 1
gate cost-probe-clippy cargo clippy -p wasmd-bench --bin wasmd-component-cost --all-features --locked -j 1 -- -D warnings
m28_versioned_hosts
gate clippy-interpreter cargo clippy -p wasmd --all-targets --no-default-features --locked -j 1 -- -D warnings
m28_build_cli
m28_interop
m28_profiles
cp -- spec/wasi-031-upgrade.json "$output/"
cp -- crates/wasmd-wasi-02/wit/sources.json "$output/"
sha256sum -- "${versioned_host_sources[@]}" scripts/check-m28-7.sh scripts/fuzz-component-031.sh \
    scripts/component_cost_031.py crates/wasmd/tests/support/component_hardening.rs \
    crates/wasmd/tests/component_hardening.rs crates/wasmd-bench/src/component_cost.rs \
    fuzz/fuzz_targets/component_map.rs fuzz/fuzz_targets/component_annotations.rs fuzz/Cargo.toml \
    fuzz/Cargo.lock scripts/interop_031.py examples/interop/m28-6/Cargo.lock \
    examples/interop/m28-6/toolchain.json scripts/lib/milestones.sh > "$output/source-hashes.log"
printf 'M28.7 local checks passed. Reports: %s\n' "$output"
