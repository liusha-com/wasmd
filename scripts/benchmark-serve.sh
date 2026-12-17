#!/usr/bin/env bash
set -euo pipefail
source "$(dirname "$0")/benchmark-common.sh"
module=
wasmd=
report=$bench_root/target/m20-5-http.json
iterations=20
concurrency=1,4
requestpath=/
buildlabel='unspecified (see executable hash)'
bench_options 'module wasmd report iterations concurrency request-path build-label' "$@"
[[ -n $module ]] || bench_fail 'A module path is required (--module)'
bench_range iterations 1 10000
if [[ -z $wasmd ]]; then wasmd=$(cd "$bench_root"; bench_release_dir)/wasmd; fi
IFS=',' read -r -a counts <<< "$concurrency"
((${#counts[@]})) || bench_fail 'Concurrency cannot be empty'
for i in "${!counts[@]}"; do
    count=${counts[i]}
    bench_range count 1 256
    counts[i]=$count
done
python3 "$bench_scripts/benchmark_measure.py" serve "$module" "$wasmd" "$report" "$iterations" "$requestpath" "$buildlabel" "${counts[@]}"
