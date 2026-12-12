#!/usr/bin/env bash
set -euo pipefail
source "$(dirname "$0")/benchmark-common.sh"
output=target/m11-benchmark.md
jsonoutput=target/m11-benchmark.json
startupiterations=20
compileiterations=50
instantiateiterations=2000
invokeiterations=200000
asyncdispatchiterations=20000
interpreteriterations=20000
bench_options 'output json-output startup-iterations compile-iterations instantiate-iterations invoke-iterations async-dispatch-iterations interpreter-iterations' "$@"
for key in startupiterations compileiterations instantiateiterations invokeiterations asyncdispatchiterations interpreteriterations; do
    bench_range "$key" 1 2147483647
done
cd "$bench_root"
cargo build --locked --release -p wasmd-bench -p wasmd-cli
python3 "$bench_scripts/benchmark_measure.py" core "$(bench_release_dir)" "$output" "$jsonoutput" \
    "$startupiterations" "$compileiterations" "$instantiateiterations" "$invokeiterations" "$asyncdispatchiterations" "$interpreteriterations"
