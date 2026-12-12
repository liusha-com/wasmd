#!/usr/bin/env bash
# Shared reporting and pinned Component Model checks for the M26–M28 gates.
project_root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../.." && pwd)
component_revision=d98a0c4553fba25d707810777a589bf17a068db6
# Used by the Preview 1 and M28 matrix entry points.
# shellcheck disable=SC2034
wasi_preview1_revision=9f80ca35444cfd9e63100725615140a346652e6c

die() { printf '%s\n' "$*" >&2; exit 1; }

gate() {
    local name=$1 status
    shift
    if "$@" > "$output/$name.log" 2>&1; then
        printf '%s passed\n' "$name"
    else
        status=$?
        tail -n 35 -- "$output/$name.log" >&2
        printf '%s failed (exit %d); see %s/%s.log\n' "$name" "$status" "$output" "$name" >&2
        return "$status"
    fi
}

require_value() { [[ $# -ge 2 && -n $2 && $2 != -* ]] || die "Missing value for $1"; }

# Resolve file arguments before switching to the workspace directory.
m28_start() {
    local stage=$1
    shift
    python=python3 wasi_root='' component_root='' wasmtime='' wasm_tools='' toolchain=stable
    local usage="Usage: $0 --wasi-spec-root DIR --component-spec-root DIR [--python-executable PYTHON]"
    if (( stage >= 6 )); then usage+=" --wasmtime-executable FILE --wasm-tools-executable FILE [--fixture-toolchain TOOLCHAIN]"; fi
    while (( $# )); do
        case $1 in
            -h|--help) printf '%s\n' "$usage"; exit 0 ;;
            -PythonExecutable|--python-executable) require_value "$@"; python=$2 ;;
            -WasiSpecRoot|--wasi-spec-root) require_value "$@"; wasi_root=$2 ;;
            -ComponentSpecRoot|--component-spec-root) require_value "$@"; component_root=$2 ;;
            -WasmtimeExecutable|--wasmtime-executable) require_value "$@"; wasmtime=$2 ;;
            -WasmToolsExecutable|--wasm-tools-executable) require_value "$@"; wasm_tools=$2 ;;
            -FixtureToolchain|--fixture-toolchain) require_value "$@"; toolchain=$2 ;;
            *) die "$usage" ;;
        esac
        shift 2
    done
    [[ -d $wasi_root && -d $component_root ]] || die "$usage"
    wasi_root=$(realpath -e -- "$wasi_root")
    component_root=$(realpath -e -- "$component_root")
    python=$(command -v -- "$python") || die "Cannot find Python interpreter"
    python=$(realpath -e -- "$python")
    if (( stage >= 6 )); then
        [[ -n $wasmtime && -n $wasm_tools ]] || die "$usage"
        wasmtime=$(command -v -- "$wasmtime") || die "Cannot find Wasmtime"
        wasm_tools=$(command -v -- "$wasm_tools") || die "Cannot find wasm-tools"
        wasmtime=$(realpath -e -- "$wasmtime")
        wasm_tools=$(realpath -e -- "$wasm_tools")
    fi
    cd -- "$project_root" || return
    mkdir -p target
    output=$(mktemp -d "$project_root/target/m28-$stage-XXXXXXXX")
    printf 'Reports: %s\n' "$output"
    runner=${CARGO_TARGET_DIR:-target}/debug/wasmd
    gate checker-tests "$python" scripts/check-wasi-031-baseline.py --self-test
    gate source-identity "$python" scripts/check-wasi-031-baseline.py spec/wasi-031-upgrade.json "$wasi_root" "$component_root"
    gate rust rustc -Vv
}

m28_related_regression() {
    gate related-regression cargo test -p wasmd -p wasmd-runtime -p wasmd-cranelift \
        -p wasmd-component-binary -p wasmd-component-validation -p wasmd-wit \
        -p wasmd-canonical-abi -p wasmd-wasi-02 -p wasmd-wasi-03 -p wasmd-cli \
        -p wasmd-spec-test --all-features --locked -j 1
}

# Hashed by the M28.5–7 entry points.
# shellcheck disable=SC2034
versioned_host_sources=(
    Cargo.lock
    scripts/generate-wasi-031-contract.py
    spec/wasi-031-upgrade.json
    crates/wasmd/src/component_runtime.rs
    crates/wasmd/src/component_runtime/contracts.rs
    crates/wasmd/src/component_runtime/value_projections.rs
    crates/wasmd-component-validation/src/projections.rs
    crates/wasmd-component-validation/src/lib.rs
    crates/wasmd-component-types/src/lib.rs
    crates/wasmd-wit/src/lib.rs
    crates/wasmd-wasi-02/src/contract_031.rs
    crates/wasmd-wasi-02/src/lib.rs
    crates/wasmd-wasi-02/src/filesystem.rs
    crates/wasmd-wasi-02/src/filesystem/streams_03.rs
    crates/wasmd-wasi-02/src/http.rs
    crates/wasmd-wasi-02/src/stdio_03.rs
    crates/wasmd-wasi-02/src/sockets.rs
    crates/wasmd-wasi-03/src/lib.rs
    crates/wasmd-wasi-03/tests/versioned_031.rs
    crates/wasmd-cli/src/main.rs
    crates/wasmd-cli/src/server.rs
    crates/wasmd-cli/tests/wasi_031.rs
    examples/component/wasi031-command.wat
)

m28_versioned_hosts() {
    gate stable-wit-diff cargo test -p wasmd-wasi-02 --lib contract_031 --locked -j 1
    gate http-filesystem-031 cargo test -p wasmd-wasi-02 --lib wasi_031 --locked -j 1
    gate versioned-host cargo test -p wasmd-wasi-03 --test versioned_031 --locked -j 1
    gate cli-command-031 cargo test -p wasmd-cli --test wasi_031 --locked -j 1
    gate cli-serve-031 cargo test -p wasmd-cli --bin wasmd serve_routes_031 --locked -j 1
    m28_related_regression
    gate annotations-interpreter-only cargo test -p wasmd --no-default-features --test component_annotations --locked -j 1
    gate clippy cargo clippy -p wasmd -p wasmd-cli -p wasmd-wit -p wasmd-wasi-02 \
        -p wasmd-wasi-03 -p wasmd-component-validation --all-targets --all-features --locked -j 1 -- -D warnings
}

m28_build_cli() {
    gate format cargo fmt --all -- --check
    gate diff-check git diff --check
    gate build-cli cargo build -p wasmd-cli --locked -j 1
}

m28_interop() {
    gate fixture-format cargo "+$toolchain" fmt --manifest-path examples/interop/m28-6/Cargo.toml --all -- --check
    gate application-interop "$python" scripts/interop_031.py --wasmd "$runner" \
        --wasmtime "$wasmtime" --wasm-tools "$wasm_tools" --toolchain "$toolchain" --output "$output/interop"
}

m28_profiles() {
    local profile name
    for profile in sync async; do
        name=component-$profile
        local args=(test-component "$component_root" --revision "$component_revision" --report "$output/$name.md" --json)
        if [[ $profile == async ]]; then args+=(--async); fi
        gate "$name" "$runner" "${args[@]}"
        "$python" - "$output/$name.log" "$output/$name.md" "$profile" <<'PY'
import json
from pathlib import Path
import sys

summary, report, profile = sys.argv[1:]
expected = (29, 1118, 0) if profile == "sync" else (35, 259, 55)
result = json.loads(Path(summary).read_text())
if tuple(result[key] for key in ("files", "passed", "disputed")) != expected or any(
    result[key] for key in ("failed", "skipped")
) or "- Deferred directives: 0" not in Path(report).read_text().splitlines():
    raise SystemExit(f"Component {profile} baseline totals changed; review {report}")
PY
    done
}
