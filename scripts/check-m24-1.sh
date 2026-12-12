#!/usr/bin/env bash
set -euo pipefail
source "$(dirname "$0")/lib/acceptance.sh"
milestone_init '--stress-rounds' "$@"
dwarf_fixture
workspace_gates
for ((round=1; round<=rounds; round++)); do
    stress_test observers -p wasmd --all-features --test observers
done
gate example cargo run -p wasmd --example observer --locked -j 1
require_example 'completed operations: 2' 'attempted: 2, suppressed: 0, panicked: false'
milestone_done
