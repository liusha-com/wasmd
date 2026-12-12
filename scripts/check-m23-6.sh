#!/usr/bin/env bash
set -euo pipefail
source "$(dirname "$0")/lib/acceptance.sh"
milestone_init '--core-spec-root --threads-spec-root --stress-rounds' "$@"
bash "$scripts/check-spec.sh" --spec-root "$core"
threads_baseline
dwarf_fixture
workspace_gates
gate cli-clippy cargo clippy -p wasmd-cli --all-targets --no-default-features --locked -j 1 -- -D warnings
gate interpreter-bench-contracts cargo test -p wasmd-bench --bin wasmd-diagnostics-bench --no-default-features --locked -j 1
gate interpreter-bench-clippy cargo clippy -p wasmd-bench --bin wasmd-diagnostics-bench --all-targets --no-default-features --locked -j 1 -- -D warnings
for ((round=1; round<=rounds; round++)); do
    stress_test cli-diagnostics -p wasmd-cli --all-features --test diagnostics
    stress_test embedding-diagnostics -p wasmd --all-features --test debug_metadata --test execution_locations --test backtraces --test source_maps
    stress_test decoder -p wasmd-binary --lib locations::tests
done
conformance
bash "$scripts/benchmark-diagnostics.sh"
bash "$scripts/test-diagnostics-benchmark-checker.sh"
milestone_done
