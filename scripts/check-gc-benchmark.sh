#!/usr/bin/env bash
set -euo pipefail
source "$(dirname "$0")/benchmark-common.sh"
directory=
runs=3
samples=30
objects=256
bench_options 'directory runs samples objects' "$@"
[[ -n $directory ]] || bench_fail 'An evidence directory is required (--directory)'
bench_range runs 1 20
bench_range samples 1 1000
bench_range objects 128 4096
python3 "$bench_scripts/benchmark_reports.py" gc "$directory" "$runs" "$samples" "$objects"
