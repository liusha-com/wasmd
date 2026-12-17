#!/usr/bin/env bash
# Shared by the benchmark entry points. Resolve default paths from the repository.
bench_root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
# Used by the entry points that source this file.
# shellcheck disable=SC2034
bench_scripts=$bench_root/scripts

bench_fail() { echo "$*" >&2; exit 1; }

# Assign named options to variables declared by the caller. Only whitelisted keys
# are accepted; an option can use either -PascalCase or --kebab-case.
bench_options() {
    local allowed=$1 arg key value option
    local keys=" ${allowed//-/} "
    shift
    while (($#)); do
        arg=$1
        shift
        if [[ $arg == -h || $arg == --help ]]; then
            printf 'Usage: bash %s [options]\n\nSupported options:\n' "${0##*/}"
            for option in $allowed; do printf '  --%s VALUE\n' "$option"; done
            printf '  -h, --help\n\nOptions also accept -PascalCase spelling.\n'
            exit 0
        fi
        [[ $arg == -* ]] || bench_fail "Unexpected argument: $arg"
        key=${arg%%=*}
        key=${key//-/}
        key=${key,,}
        [[ $keys == *" $key "* ]] || bench_fail "Unknown option: $arg"
        if [[ $arg == *=* ]]; then value=${arg#*=}
        else
            (($#)) || bench_fail "Missing value for $arg"
            value=$1
            shift
        fi
        case $key in
            concurrency|excludemetrics)
                while (($#)) && [[ $1 != -* ]]; do value+=",$1"; shift; done
                ;;
        esac
        printf -v "$key" '%s' "$value"
    done
}

bench_range() {
    local name=$1 value=${!1}
    if [[ ! $value =~ ^[0-9]+$ || ${#value} -gt 10 ]] ||
        (( 10#$value < $2 || 10#$value > $3 )); then
        bench_fail "$name must be an integer in $2..$3"
    fi
    printf -v "$name" '%d' "$((10#$value))"
}

bench_logged() {
    local label=$1
    shift
    if "$@" >"$outputdirectory/$label.log" 2>&1; then
        echo "$label passed"
    else
        local code=$?
        tail -n 30 "$outputdirectory/$label.log" >&2
        bench_fail "$label failed (exit $code)"
    fi
}

bench_release_dir() {
    local target=${CARGO_TARGET_DIR:-target}
    realpath -m "$target/${CARGO_BUILD_TARGET:+$CARGO_BUILD_TARGET/}release"
}

bench_evidence_dir() {
    cd "$bench_root" || return
    mkdir -p "$outputdirectory"
    outputdirectory=$(cd "$outputdirectory" && pwd)
}
