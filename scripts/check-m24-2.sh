#!/usr/bin/env bash
set -euo pipefail
source "$(dirname "$0")/lib/acceptance.sh"
milestone_init '--core-spec-root --threads-spec-root --stress-rounds' "$@"
bash "$scripts/check-spec.sh" --spec-root "$core"
threads_baseline
dwarf_fixture
workspace_gates
for ((round=1; round<=rounds; round++)); do
    stress_test execution -p wasmd --all-features --test observers --test execution_observers --test backtraces
done
gate example cargo run -p wasmd --example execution_observer --locked -j 1
require_example 'result: [I32(42)]' 'call=1 host=1 trap=0 fuel=1'
conformance
milestone_done
