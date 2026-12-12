#!/usr/bin/env bash
set -euo pipefail
runs=10000
targets=()
while (( $# )); do
    case $1 in
        --runs|-Runs) runs=${2:?missing run count}; shift 2 ;;
        --targets|-Targets)
            shift
            [[ $# -gt 0 && $1 != -* ]] || { echo "Missing fuzz targets" >&2; exit 2; }
            while (( $# )) && [[ $1 != -* ]]; do
                IFS=, read -ra list <<< "$1"
                targets+=("${list[@]}")
                shift
            done ;;
        -h|--help) echo "Usage: $0 [--runs COUNT] [--targets TARGET ...]"; exit 0 ;;
        *) echo "Unknown argument: $1" >&2; exit 2 ;;
    esac
done
[[ $runs =~ ^[1-9][0-9]*$ ]] || { echo "Runs must be positive" >&2; exit 2; }
if (( ${#targets[@]} == 0 )); then targets=(binary_decode validator wat wast runtime); fi
cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../fuzz"
if ! rustup run nightly rustc --version >/dev/null 2>&1; then rustup toolchain install nightly --profile minimal; fi
if ! cargo +nightly fuzz --version >/dev/null 2>&1; then cargo +nightly install cargo-fuzz --locked; fi
for target in "${targets[@]}"; do
    printf 'Fuzzing %s for %s runs\n' "$target" "$runs"
    cargo +nightly fuzz run "$target" -- "-runs=$runs"
done
