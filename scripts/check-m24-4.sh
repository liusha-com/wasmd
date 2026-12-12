#!/usr/bin/env bash
set -euo pipefail
source "$(dirname "$0")/lib/acceptance.sh"
milestone_init '--core-spec-root --threads-spec-root --stress-rounds' "$@"
bash "$scripts/check-spec.sh" --spec-root "$core"
threads_baseline
dwarf_fixture
workspace_gates
for feature in tracing opentelemetry; do
    gate "adapter-$feature" cargo test -p wasmd-observability --no-default-features --features "$feature" --locked -j 1
    gate "adapter-$feature-clippy" cargo clippy -p wasmd-observability --all-targets --no-default-features --features "$feature" --locked -j 1 -- -D warnings
done
gate adapter-default-tree cargo tree -p wasmd-observability --no-default-features -e normal --locked
if grep -Eq 'tracing|opentelemetry' "$out/adapter-default-tree.log"; then die 'Optional export dependency in default graph'; fi
gate adapter-doc cargo doc -p wasmd-observability --no-deps --all-features --locked -j 1
for ((round=1; round<=rounds; round++)); do
    stress_test execution -p wasmd --all-features --test observers --test execution_observers --test backtraces --test resource_observers --test gc_steps --test gc_policy --test instance_pool
    stress_test gc-locks -p wasmd-runtime observer_tests
    stress_test adapter-stress -p wasmd-observability --all-features
done
gate example cargo run -p wasmd-observability --all-features --example metrics --locked -j 1
require_example 'calls=1 samples=1 suppressed=0 dropped=0'
conformance
milestone_done
