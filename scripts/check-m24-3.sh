#!/usr/bin/env bash
set -euo pipefail
source "$(dirname "$0")/lib/acceptance.sh"
milestone_init '--core-spec-root --threads-spec-root --stress-rounds' "$@"
bash "$scripts/check-spec.sh" --spec-root "$core"
threads_baseline
dwarf_fixture
workspace_gates
for ((round=1; round<=rounds; round++)); do
    stress_test execution -p wasmd --all-features --test observers --test execution_observers --test backtraces --test resource_observers --test gc_steps --test gc_policy --test instance_pool
    stress_test gc-locks -p wasmd-runtime observer_tests
done
gate example cargo run -p wasmd --example resource_observer --locked -j 1
require_example 'gc=1 admission=1 snapshot=1 released=1'
conformance
milestone_done
