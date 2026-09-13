#!/bin/sh
# Execution only: first verify the pinned source identities. No network or CI dispatch.
# Component root is the complete checkout, preserving the M28.1-7 corpus including upstream NYI files.
set -eu
core=${1:?Core test root}
component=${2:?Component Model root}
wasi=${3:?WASI Preview 1 suite root}
output=${4:?Fresh output directory}
mkdir "$output"
record() {
    name=$1
    shift
    printf '%s\n' "$@" > "$output/$name.command.txt"
    "$@" > "$output/$name.log" 2>&1
    printf '%s passed\n' "$name"
}
for backend in interpreter cranelift; do
    record "core-$backend" target/release/wasmd-spec-test "$core" "$output/core-$backend.md" "$backend"
    grep -q 'files=258 passed=65294 failed=0 skipped=0' "$output/core-$backend.log"
    for profile in sync async; do
        name="component-$profile-$backend"
        record "$name" target/release/wasmd-component-spec-test "$component" "$output/$name.md" "$backend" "$profile"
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
record wasi-preview1 target/debug/wasmd test-wasi "$wasi" --revision 9f80ca35444cfd9e63100725615140a346652e6c --report "$output/wasi-preview1.md" --json
python3 - "$output/wasi-preview1.log" <<'PY'
import json, sys
r = json.load(open(sys.argv[1]))
assert r['tests'] == 72 and r['passed'] + r['host_limited'] == 72, r
assert r['failed'] == r['unsupported'] == r['skipped'] == 0, r
PY
