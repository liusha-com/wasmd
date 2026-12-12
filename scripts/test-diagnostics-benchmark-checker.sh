#!/usr/bin/env bash
set -euo pipefail
source "$(dirname "$0")/benchmark-common.sh"
directory=target/m23-6-performance
bench_options 'directory' "$@"
cd "$bench_root"
python3 "$bench_scripts/benchmark_checker_tests.py" diagnostics "$directory"
