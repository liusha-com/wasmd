#!/usr/bin/env bash
# Acceptance gates shared by the M16–M25 release checks.
# Sourced by check-m*.sh with errexit and pipefail enabled.
# shellcheck disable=SC2034 # Option values are consumed by the entry point.
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
scripts=$root/scripts
checkpoint=$(basename "$0" .sh)
checkpoint=${checkpoint#check-}
threads_revision=cc535ada1aa21cfaa3cabf3ac73b89acef78a0a0

die() { printf '%s\n' "$*" >&2; exit 1; }

milestone_init() {
    local options=$1 option key
    shift
    cd "$root" || return
    core=${WASMD_SPEC_ROOT:-$root/../spec}
    threads=$root/target/threads-spec
    component=$root/target/component-model-d98a0c4
    rounds=20 python=python3 fetch=false skip_workspace=false skip_core=false skip_repro=false
    while (($#)); do
        option=$1; shift
        case "$option" in
            -h|--help)
                printf 'Usage: %s [options]\nOptions: %s\n' "$(basename "$0")" "$options"
                exit 0 ;;
            -CoreSpecRoot|--core-spec-root) key='core-spec-root' ;;
            -ThreadsSpecRoot|--threads-spec-root) key='threads-spec-root' ;;
            -ComponentModelRoot|--component-model-root) key='component-model-root' ;;
            -StressRounds|--stress-rounds) key=stress-rounds ;;
            -Fetch|--fetch) key=fetch ;;
            -SkipWorkspace|--skip-workspace) key=skip-workspace ;;
            -SkipCore|--skip-core) key=skip-core ;;
            -SkipReproducible|--skip-reproducible) key=skip-reproducible ;;
            -PythonExecutable|--python-executable) key='python-executable' ;;
            -Checkpoint|--checkpoint) key=checkpoint ;;
            *) die "Unknown option: $option" ;;
        esac
        [[ " $options " == *" --$key "* ]] || die "Unsupported option: $option"
        case "$key" in
            fetch) fetch=true; continue ;;
            skip-workspace) skip_workspace=true; continue ;;
            skip-core) skip_core=true; continue ;;
            skip-reproducible) skip_repro=true; continue ;;
        esac
        (($#)) && [[ -n $1 ]] || die "Missing value for $option"
        case "$key" in
            core-spec-root) core=$1 ;;
            threads-spec-root) threads=$1 ;;
            component-model-root) component=$1 ;;
            stress-rounds) rounds=$1 ;;
            python-executable) python=$1 ;;
            checkpoint)
                case "$1" in
                    M22.1|M22.2|M22.3|M22.5) checkpoint=m22-${1##*.} ;;
                    *) die "Expected M22.1, M22.2, M22.3 or M22.5" ;;
                esac ;;
        esac
        shift
    done
    if [[ ! $rounds =~ ^[0-9]{1,4}$ ]] || ((10#$rounds < 1 || 10#$rounds > 1000)); then
        die 'Stress rounds must be 1..1000'
    fi
    rounds=$((10#$rounds))
    build_dir=${CARGO_TARGET_DIR:-$root/target}
    [[ $build_dir = /* ]] || build_dir=$root/$build_dir
    out=$root/target/$checkpoint-acceptance
    if [[ $checkpoint == m16-7 ]]; then
        out=$root/target
        mkdir -p "$out"
    elif [[ $checkpoint == m25-4 ]]; then
        mkdir -p "$root/target"
        out=$(mktemp -d "$root/target/m25-4-XXXXXXXX")
    else
        mkdir -p "$out"
    fi
}

gate() {
    local name=$1 status
    shift
    if "$@" >"$out/$name.log" 2>&1; then
        printf '%s passed\n' "$name"
    else
        status=$?
        tail -n 40 "$out/$name.log" >&2
        printf '%s failed (exit %s): %s\n' "$name" "$status" "$out/$name.log" >&2
        exit "$status"
    fi
}

threads_baseline() {
    local rev changes
    rev=$(git -C "$threads" rev-parse HEAD)
    [[ $rev == "$threads_revision" ]] || die "Expected Threads revision $threads_revision, found $rev"
    case "${1:-revision}" in
        clean)
            changes=$(git -C "$threads" status --porcelain)
            [[ -z $changes ]] || die 'Threads specification worktree must be clean' ;;
        prose)
            changes=$(git -C "$threads" status --porcelain --untracked-files=all -- test/core/threads document/core/{exec,valid}/instructions.rst)
            [[ -z $changes ]] || die 'Pinned Threads source has local changes'
            (cd "$threads" && sha256sum -c <<'HASHES'
8b74695d86f6200fc201bf4dddfd527df111ca1ed3f7557bd71817defdadf5fa  document/core/exec/instructions.rst
2185c3e8b5fcb2694d17500b06f08e1663f94316f7e1be3cdafd337861af0fad  document/core/valid/instructions.rst
HASHES
            ) ;;
    esac
}

dwarf_fixture() {
    export WASMD_DWARF_FIXTURE=$out/dwarf-trap.wasm
    gate rust-dwarf rustc --edition 2021 --target wasm32-unknown-unknown --crate-type cdylib -C debuginfo=2 \
        -C opt-level=0 -C panic=abort crates/wasmd/tests/fixtures/dwarf_trap.rs -o "$WASMD_DWARF_FIXTURE"
}

workspace_gates() {
    local test_packages=(-p wasmd -p wasmd-runtime) lint_packages=(-p wasmd -p wasmd-runtime)
    case "$checkpoint" in
        m23-*) lint_packages=(-p wasmd) ;;
        m24-[45]) test_packages+=(-p wasmd-observability); lint_packages+=(-p wasmd-observability) ;;
        m25-*) test_packages+=(-p wasmd-observability -p wasmd-c-api); lint_packages=(-p wasmd-c-api) ;;
    esac
    gate workspace cargo test --workspace --all-features --locked -j 1
    gate interpreter-only cargo test "${test_packages[@]}" --no-default-features --locked -j 1
    gate clippy cargo clippy --workspace --all-targets --all-features --locked -j 1 -- -D warnings
    gate interpreter-clippy cargo clippy "${lint_packages[@]}" --all-targets --no-default-features --locked -j 1 -- -D warnings
    gate format cargo fmt --all -- --check
    if [[ $checkpoint == m23-* ]]; then gate fuzz-format cargo fmt --manifest-path fuzz/Cargo.toml -- --check; fi
    gate diff-check git diff --check
}

build_runner() {
    gate build-runner cargo build -p wasmd-spec-test --features cranelift --bin wasmd-spec-test --locked -j 1
    runner=$build_dir/debug/wasmd-spec-test
}

assert_report_count() {
    local report=$1 label=$2 value=$3
    # Existing Windows evidence may use CRLF.
    grep -Eq "^- $label: $value"$'\r''?$' "$report" || die "Unexpected $label in $report (expected $value)"
}

conformance() {
    local backend profile suite report category
    build_runner
    for backend in interpreter cranelift; do
        for profile in core threads; do
            if [[ $profile == core ]]; then suite=$core/test/core; else suite=$threads/test/core/threads; fi
            report=$out/$profile-$backend.md
            gate "$profile-$backend" "$runner" "$suite" "$report" "$backend" "$profile"
            if [[ $profile == core ]]; then
                "$python" "$scripts/check-core-report.py" "$report"
                continue
            fi
            assert_report_count "$report" 'Passed directives' 551
            for category in Failed Disputed Deferred Skipped; do assert_report_count "$report" "$category directives" 0; done
        done
    done
}

stress_test() {
    local name=$1
    shift
    gate "$name-$round" cargo test "$@" --locked -j 1
}

require_example() {
    local text
    for text in "$@"; do grep -Fq -- "$text" "$out/example.log" || die "Missing example output: $text"; done
}

milestone_done() { printf '%s acceptance passed. Reports: %s\n' "$checkpoint" "$out"; }

c_api_acceptance() {
    local native_check=$1 mode features round
    bash "$scripts/check-spec.sh" --spec-root "$core"
    threads_baseline clean
    dwarf_fixture
    workspace_gates
    if [[ $native_check == linkage ]]; then
        gate abi-check cargo run -p wasmd-c-api-tools --locked -j 1 -- check
    fi
    gate c-api-doc cargo doc -p wasmd-c-api --no-deps --all-features --locked -j 1
    for mode in interpreter all; do
        if [[ $mode == all ]]; then features=--all-features; else features=--no-default-features; fi
        for ((round=1; round<=rounds; round++)); do
            stress_test "c-api-$mode" -p wasmd-c-api "$features"
        done
        gate "build-$mode" cargo build -p wasmd-c-api "$features" --locked -j 1
        gate "native-$mode" bash "$scripts/check-c-api-$native_check.sh" --output-directory "$out/native-$mode"
    done
    conformance
    milestone_done
}
