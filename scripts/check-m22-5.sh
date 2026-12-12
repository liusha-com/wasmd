#!/usr/bin/env bash
set -euo pipefail
source "$(dirname "$0")/lib/acceptance.sh"
milestone_init '--core-spec-root --threads-spec-root --stress-rounds' "$@"
threads_baseline prose
sha256sum --check <<'HASH'
89b1d1494b23f518efad157252677857ea3a5961848fba93a8fb17ea00436aa4  docs/benchmarks/m22-4-windows-x86_64-gc-release.zip
HASH
bash "$scripts/check-m22-1.sh" --checkpoint M22.5 --core-spec-root "$core" --threads-spec-root "$threads" --stress-rounds "$rounds"
bash "$scripts/benchmark-gc.sh" --output-directory "$out/benchmark"
bash "$scripts/test-gc-benchmark-checker.sh" --directory "$out/benchmark"
bash "$scripts/check-spec.sh" --spec-root "$core"
threads_baseline prose
milestone_done
