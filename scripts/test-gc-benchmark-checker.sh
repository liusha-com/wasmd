#!/usr/bin/env bash
set -euo pipefail
source "$(dirname "$0")/benchmark-common.sh"
directory=target/m22-4-benchmark
bench_options 'directory' "$@"
cd "$bench_root"
python3 "$bench_scripts/benchmark_checker_tests.py" gc "$directory"
