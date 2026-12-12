#!/usr/bin/env bash
set -euo pipefail
source "$(dirname "$0")/benchmark-common.sh"
directory=
runs=3
bench_options 'directory runs' "$@"
[[ -n $directory ]] || bench_fail 'An evidence directory is required (--directory)'
bench_range runs 1 20
python3 "$bench_scripts/benchmark_reports.py" diagnostics "$directory" "$runs"
