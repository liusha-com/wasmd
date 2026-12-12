#!/usr/bin/env bash
set -euo pipefail
source "$(dirname "$0")/benchmark-common.sh"
runs=3
outputdirectory=target/m24-5-performance
bench_options 'runs output-directory' "$@"
bench_range runs 1 20
bench_evidence_dir
bench_logged release-bench cargo build --release -p wasmd-bench --bin wasmd-observer-bench --features cranelift --locked -j 1
runner=$(bench_release_dir)/wasmd-observer-bench
python3 "$bench_scripts/benchmark_measure.py" provenance observer "$outputdirectory" "$runs" "$runner"
for ((run=1; run<=runs; run++)); do
    backends=(interpreter cranelift)
    if ((run % 2 == 0)); then backends=(cranelift interpreter); fi
    for backend in "${backends[@]}"; do
        name="$backend-$run"
        bench_logged "$name" "$runner" "$outputdirectory/$name.json" "$backend" 30 100
    done
done
bash "$bench_scripts/check-observer-benchmark.sh" --directory "$outputdirectory" --runs "$runs"
python3 "$bench_scripts/benchmark_measure.py" verify-sources "$outputdirectory/provenance.json"
echo "observer measurements verified: $outputdirectory"
