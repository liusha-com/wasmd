#!/usr/bin/env bash
set -euo pipefail
source "$(dirname "$0")/benchmark-common.sh"
runs=3
outputdirectory=target/m23-6-performance
bench_options 'runs output-directory' "$@"
bench_range runs 1 20
bench_evidence_dir
export WASMD_DWARF_FIXTURE=$outputdirectory/dwarf-trap.wasm
bench_logged rust-fixture rustc --edition 2021 --target wasm32-unknown-unknown --crate-type cdylib \
    -C debuginfo=2 -C opt-level=0 -C panic=abort crates/wasmd/tests/fixtures/dwarf_trap.rs -o "$WASMD_DWARF_FIXTURE"
bench_logged release-bench cargo build --release -p wasmd-bench --bin wasmd-diagnostics-bench --features cranelift --locked -j 1
runner=$(bench_release_dir)/wasmd-diagnostics-bench
bench_logged release-cli cargo build --release -p wasmd-cli --locked -j 1
bench_logged release-cli-test cargo test --release -p wasmd-cli --bin wasmd --no-run --message-format=json --locked -j 1
cli=$(bench_release_dir)/wasmd
cli_test=$(python3 "$bench_scripts/benchmark_measure.py" cli-artifact "$outputdirectory/release-cli-test.log")
python3 "$bench_scripts/benchmark_measure.py" provenance diagnostics "$outputdirectory" "$runs" "$runner" "$WASMD_DWARF_FIXTURE" "$cli" "$cli_test"
for ((run=1; run<=runs; run++)); do
    backends=(interpreter cranelift)
    if ((run % 2 == 0)); then backends=(cranelift interpreter); fi
    for backend in "${backends[@]}"; do
        name="$backend-$run"
        bench_logged "$name" "$runner" "$outputdirectory/$name.json" "$WASMD_DWARF_FIXTURE" 30 100 "$backend"
    done
    export WASMD_DIAGNOSTICS_BENCH_OUTPUT=$outputdirectory/cli-$run.json
    bench_logged "cli-$run" "$cli_test" diagnostics::tests::diagnostic_encoding_cost_evidence --exact --ignored
done
bash "$bench_scripts/check-diagnostics-benchmark.sh" --directory "$outputdirectory" --runs "$runs"
python3 "$bench_scripts/benchmark_measure.py" verify-sources "$outputdirectory/provenance.json"
echo "diagnostics measurements verified: $outputdirectory"
