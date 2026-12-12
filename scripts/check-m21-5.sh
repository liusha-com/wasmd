#!/usr/bin/env bash
set -euo pipefail
source "$(dirname "$0")/lib/acceptance.sh"
milestone_init '--threads-spec-root --core-spec-root --stress-rounds --fetch --skip-workspace --skip-core' "$@"
if [[ ! -d $threads ]]; then
    "$fetch" || die "Threads checkout missing at $threads. Pass --fetch to clone the pinned specification."
    gate fetch git -c core.autocrlf=false clone --no-checkout --filter=blob:none --sparse https://github.com/WebAssembly/threads.git "$threads"
    gate checkout-config git -C "$threads" config core.autocrlf false
    gate sparse git -C "$threads" sparse-checkout set test/core/threads document/core/exec document/core/valid
    gate checkout git -C "$threads" checkout --detach "$threads_revision"
fi
threads_baseline prose
if ! "$skip_workspace"; then
    gate workspace cargo test --workspace --all-features --locked -j 1
    gate interpreter-only cargo test -p wasmd -p wasmd-spec-test --no-default-features --locked -j 1
    gate clippy cargo clippy --workspace --all-targets --all-features --locked -j 1 -- -D warnings
    gate format cargo fmt --all -- --check
    gate diff-check git diff --check
fi
build_runner
for backend in interpreter cranelift; do
    for ((round=1; round<=rounds; round++)); do
        name="threads-$backend-$round"
        gate "$name" "$runner" "$threads/test/core/threads" "$out/$name.md" "$backend" threads
        assert_report_count "$out/$name.md" 'Passed directives' 551
        assert_report_count "$out/$name.md" Files 13
    done
    if ! "$skip_core"; then
        bash "$scripts/check-spec.sh" --spec-root "$core"
        gate "core-$backend" "$runner" "$core/test/core" "$out/core-$backend.md" "$backend" core
    fi
done
printf 'Threads rounds per backend: %s; workspace omitted: %s; Core omitted: %s\n' "$rounds" "$skip_workspace" "$skip_core"
milestone_done
