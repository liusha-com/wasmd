#!/usr/bin/env bash
set -euo pipefail
source "$(dirname -- "${BASH_SOURCE[0]}")/lib/milestones.sh"
m28_start 1 "$@"

gate baseline-probes cargo test -p wasmd-wasi-03 --test upgrade_031 --locked -j 1
gate related-regression cargo test -p wasmd-wasi-03 -p wasmd-wasi-02 -p wasmd-wit -p wasmd-component-validation -p wasmd-canonical-abi --locked -j 1
gate clippy cargo clippy -p wasmd-wasi-03 --all-targets --locked -j 1 -- -D warnings
gate format cargo fmt --all -- --check
gate diff-check git diff --check
cp -- spec/wasi-031-upgrade.json "$output/"
printf 'M28.1 baseline checks passed. Reports: %s\n' "$output"
