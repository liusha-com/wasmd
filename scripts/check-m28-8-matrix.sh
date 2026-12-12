#!/usr/bin/env bash
# Execution only: first verify the pinned source identities. No network or CI dispatch.
# Component root is the complete checkout, preserving the M28.1-7 corpus including upstream NYI files.
set -euo pipefail
source "$(dirname -- "${BASH_SOURCE[0]}")/lib/milestones.sh"
core='' component='' wasi='' output=''
binary_root="${CARGO_TARGET_DIR:-$project_root/target}/release"
cli="${CARGO_TARGET_DIR:-$project_root/target}/debug/wasmd"
usage="Usage: $0 CORE COMPONENT WASI OUTPUT [--binary-root DIR] [--cli-path FILE]
   or: $0 --core-test-root DIR --component-spec-root DIR --wasi-suite-root DIR --output DIR"
if [[ $# -ge 4 && $1 != -* ]]; then
    core=$1 component=$2 wasi=$3 output=$4
    shift 4
fi
while (( $# )); do
    case $1 in
        -CoreTestRoot|--core-test-root) require_value "$@"; core=$2 ;;
        -ComponentSpecRoot|--component-spec-root) require_value "$@"; component=$2 ;;
        -WasiSuiteRoot|--wasi-suite-root) require_value "$@"; wasi=$2 ;;
        -Output|--output) require_value "$@"; output=$2 ;;
        -BinaryRoot|--binary-root) require_value "$@"; binary_root=$2 ;;
        -CliPath|--cli-path) require_value "$@"; cli=$2 ;;
        -h|--help) echo "$usage"; exit 0 ;;
        *) die "$usage" ;;
    esac
    shift 2
done
[[ -n $core && -n $component && -n $wasi && -n $output ]] || die "$usage"
mkdir -- "$output"
record() {
    local name=$1
    shift
    printf '%s\n' "$@" > "$output/$name.command.txt"
    python3 - "$@" > "$output/$name.command.json" <<'PY'
import json
import sys
print(json.dumps({"program": sys.argv[1], "arguments": sys.argv[2:]}, indent=2))
PY
    gate "$name" "$@"
}
for backend in interpreter cranelift; do
    record "core-$backend" "$binary_root/wasmd-spec-test" "$core" "$output/core-$backend.md" "$backend"
    python3 "$project_root/scripts/check-core-report.py" "$output/core-$backend.md"
    for profile in sync async; do
        name="component-$profile-$backend"
        record "$name" "$binary_root/wasmd-component-spec-test" "$component" "$output/$name.md" "$backend" "$profile"
        if [ "$profile" = sync ]; then
            totals='files=29 passed=1118 failed=0'
            disputes=0
        else
            totals='files=35 passed=259 failed=0'
            disputes=55
        fi
        grep -q "$totals" "$output/$name.log"
        grep -q "^- Disputed directives: $disputes$" "$output/$name.md"
        grep -q '^- Deferred directives: 0$' "$output/$name.md"
    done
done
record wasi-preview1 "$cli" test-wasi "$wasi" --revision "$wasi_preview1_revision" --report "$output/wasi-preview1.md" --json
python3 - "$output/wasi-preview1.log" <<'PY'
import json, sys
r = json.load(open(sys.argv[1]))
if r['tests'] != 72 or r['passed'] + r['host_limited'] != 72 or any(r[k] for k in ('failed', 'unsupported', 'skipped')):
    raise SystemExit(f'WASI Preview 1 baseline totals changed: {r}')
PY
