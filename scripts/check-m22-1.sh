#!/usr/bin/env bash
set -euo pipefail
source "$(dirname "$0")/lib/acceptance.sh"
milestone_init '--core-spec-root --threads-spec-root --stress-rounds --checkpoint' "$@"
bash "$scripts/check-spec.sh" --spec-root "$core"
[[ -d "$threads/test/core/threads" ]] || die 'Pinned Threads checkout missing. Run check-m21-5.sh --fetch first.'
workspace_gates
gate example cargo run -p wasmd --no-default-features --example gc_telemetry --locked -j 1
if [[ $checkpoint == m22-[35] ]]; then
    gate step-example cargo run -p wasmd --no-default-features --example gc_steps --locked -j 1
fi
for ((round=1; round<=rounds; round++)); do
    stress_test gc-stress -p wasmd --all-features --test gc_policy
    if [[ $checkpoint != m22-1 ]]; then
        stress_test roots-stress -p wasmd --all-features --test gc_roots
        stress_test graph-stress -p wasmd-runtime gc::graph_tests
    fi
    if [[ $checkpoint == m22-[35] ]]; then
        stress_test steps-stress -p wasmd --all-features --test gc_steps
        stress_test step-graph-stress -p wasmd-runtime gc::step_tests
    fi
done
conformance
milestone_done
