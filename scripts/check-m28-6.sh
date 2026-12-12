#!/usr/bin/env bash
set -euo pipefail
source "$(dirname -- "${BASH_SOURCE[0]}")/lib/milestones.sh"
m28_start 6 "$@"

gate wit-snapshot-identity "$python" scripts/generate-wasi-031-contract.py "$wasi_root" --check
m28_versioned_hosts
gate clippy-interpreter cargo clippy -p wasmd --all-targets --no-default-features --locked -j 1 -- -D warnings
m28_build_cli
m28_interop
m28_profiles
cp -- spec/wasi-031-upgrade.json "$output/"
cp -- crates/wasmd-wasi-02/wit/sources.json "$output/"
sha256sum -- "${versioned_host_sources[@]}" scripts/check-m28-6.sh scripts/interop_031.py \
    examples/interop/m28-6/Cargo.lock examples/interop/m28-6/toolchain.json scripts/lib/milestones.sh > "$output/source-hashes.log"
printf 'M28.6 local checks passed. Reports: %s\n' "$output"
