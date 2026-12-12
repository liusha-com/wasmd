#!/usr/bin/env bash
set -euo pipefail
source "$(dirname -- "${BASH_SOURCE[0]}")/lib/milestones.sh"
python=python3
output=target/m27-local
while (( $# )); do
    case $1 in
        -Output|--output) require_value "$@"; output=$2 ;;
        -Python|--python) require_value "$@"; python=$2 ;;
        -h|--help) echo "Usage: $0 [--output DIR] [--python PYTHON]"; exit 0 ;;
        *) die "Unknown argument: $1" ;;
    esac
    shift 2
done
mkdir -p -- "$output"
output=$(realpath -- "$output")
python=$(command -v -- "$python")
python=$(realpath -e -- "$python")
cd -- "$project_root"
gate format cargo fmt --all -- --check
gate clippy cargo clippy --locked -p wasmd-bench --bin wasmd-governance-probe -- -D warnings
gate statistics "$python" -m unittest discover -s scripts -p test_performance_gate.py -v
gate calibration "$python" -m unittest discover -s scripts -p test_performance_calibrate.py -v
gate outcomes "$python" -m unittest discover -s scripts -p test_interop.py -v
echo "M27 policy checks passed."
