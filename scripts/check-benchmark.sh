#!/usr/bin/env bash
set -euo pipefail
source "$(dirname "$0")/benchmark-common.sh"
baseline=
candidate=target/m11-benchmark.json
maxregressionpercent=20
excludemetrics=
bench_options 'baseline candidate max-regression-percent exclude-metrics' "$@"
[[ -n $baseline ]] || bench_fail 'A baseline is required (--baseline)'
cd "$bench_root"
python3 "$bench_scripts/benchmark_reports.py" regression "$baseline" "$candidate" "$maxregressionpercent" "$excludemetrics"
