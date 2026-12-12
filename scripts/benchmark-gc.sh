#!/usr/bin/env bash
set -euo pipefail
source "$(dirname "$0")/benchmark-common.sh"
runs=3
outputdirectory=target/m22-4-benchmark
samples=30
objects=256
bench_options 'runs output-directory samples objects' "$@"
bench_range runs 1 20
bench_range samples 1 1000
bench_range objects 128 4096
((objects % 16 == 0)) || bench_fail 'Objects must be a multiple of 16'
bench_evidence_dir
for feature in cranelift interpreter; do
    flags=(--features cranelift)
    prefix=
    if [[ $feature == interpreter ]]; then flags=(--no-default-features); prefix=interpreter-; fi
    bench_logged "${prefix}contracts" cargo test -p wasmd-bench --bin wasmd-gc-bench "${flags[@]}" --locked -j 1
    if [[ $feature == cranelift ]]; then flags=(--all-features); fi
    bench_logged "${prefix}clippy" cargo clippy -p wasmd-bench --all-targets "${flags[@]}" --locked -j 1 -- -D warnings
done
bench_logged format cargo fmt --all -- --check
bench_logged diff-check git diff --check
bench_logged release-build cargo build --release -p wasmd-bench --bin wasmd-gc-bench --features cranelift --locked -j 1
runner=$(bench_release_dir)/wasmd-gc-bench
python3 "$bench_scripts/benchmark_measure.py" provenance gc "$outputdirectory" "$runs" "$runner" "$samples" "$objects"
for ((run=1; run<=runs; run++)); do
    backends=(interpreter cranelift)
    if ((run % 2 == 0)); then backends=(cranelift interpreter); fi
    for backend in "${backends[@]}"; do
        name="$backend-$run"
        bench_logged "$name" "$runner" "$outputdirectory/$name.json" "$samples" "$objects" "$backend"
    done
done
bash "$bench_scripts/check-gc-benchmark.sh" --directory "$outputdirectory" --runs "$runs" --samples "$samples" --objects "$objects"
python3 "$bench_scripts/benchmark_measure.py" verify-sources "$outputdirectory/provenance.json"
echo "gc measurements verified: $outputdirectory"
