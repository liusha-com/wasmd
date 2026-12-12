#!/usr/bin/env bash
set -euo pipefail
source "$(dirname "$0")/benchmark-common.sh"
evidencedirectory=
bench_options 'evidence-directory' "$@"
[[ -n $evidencedirectory ]] || bench_fail 'An evidence directory is required (--evidence-directory)'
directory=$evidencedirectory
python3 "$bench_scripts/benchmark_checker_tests.py" observer "$directory"
