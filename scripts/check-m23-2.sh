#!/usr/bin/env bash
set -euo pipefail
source "$(dirname "$0")/lib/acceptance.sh"
milestone_init '--core-spec-root --threads-spec-root --stress-rounds' "$@"
bash "$scripts/check-spec.sh" --spec-root "$core"
threads_baseline
workspace_gates
for ((round=1; round<=rounds; round++)); do
    stress_test parser -p wasmd-binary --lib locations::tests
    stress_test locations -p wasmd --all-features --test execution_locations
done
conformance
milestone_done
