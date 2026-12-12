#!/usr/bin/env bash
set -euo pipefail
source "$(dirname -- "${BASH_SOURCE[0]}")/lib/milestones.sh"
output="$project_root/target/m11-differential.md"
while (( $# )); do
    case $1 in
        -Output|--output) require_value "$@"; output=$2; shift 2 ;;
        -h|--help) echo "Usage: $0 [--output REPORT]"; exit 0 ;;
        *) die "Unknown argument: $1" ;;
    esac
done
mkdir -p -- "$(dirname -- "$output")" "$project_root/target/tools"
output=$(realpath -m -- "$output")
cd -- "$project_root"
arch=$(uname -m)
[[ $(uname -s) == Linux ]] || die "Run this differential check on Linux or WSL"
case $arch in
    x86_64)
        wabt_arch=x64
        wabt_sha=83f8122e924745fcd70636e3594bc01c4c47f2d4c8f3c63b5d70d3f83a482677
        wasmtime_sha=9d92e6dc04630f617e0e5d532327a5a917ac4898587e07f4fb7a5fc7fffef760 ;;
    aarch64)
        wabt_arch=arm64
        wabt_sha=5e35416ee8725dc7cc0572e4392a8117cbf008b0e34c0db65c75506b0299cdbf
        wasmtime_sha=4a27083ba8d3c64526b2d469f50e6539cb4c1dd9d08336e0d8953bca616737e3 ;;
    *) die "No reviewed differential tool pins for $arch" ;;
esac
work=$(mktemp -d "$project_root/target/tools/m11-XXXXXXXX")
trap 'rm -rf -- "$work"' EXIT
# Cache verified downloads and extract fresh binaries for each run.
extract_release() {
    local url=$1 sha=$2 name=${1##*/} archive
    archive="$project_root/target/tools/$name"
    if [[ ! -f $archive ]]; then
        curl --fail --location --retry 2 --proto '=https' --proto-redir '=https' "$url" -o "$work/$name"
        printf '%s  %s\n' "$sha" "$work/$name" | sha256sum --check --status || die "Checksum mismatch: $name"
        mv -f -- "$work/$name" "$archive"
    fi
    printf '%s  %s\n' "$sha" "$archive" | sha256sum --check --status || die "Checksum mismatch: $archive"
    tar -xf "$archive" -C "$work"
}
wabt_archive="wabt-1.0.41-linux-$wabt_arch.tar.gz"
wasmtime_release="wasmtime-v45.0.0-$arch-linux"
extract_release "https://github.com/WebAssembly/wabt/releases/download/1.0.41/$wabt_archive" "$wabt_sha"
extract_release "https://github.com/bytecodealliance/wasmtime/releases/download/v45.0.0/$wasmtime_release.tar.xz" "$wasmtime_sha"
cargo build --locked --release -p wasmd-cli
wasmd="${CARGO_TARGET_DIR:-target}/release/wasmd"
wat=tests/differential/vectors.wat
wasm="$work/vectors.wasm"
"$work/wabt-1.0.41/bin/wat2wasm" "$wat" -o "$wasm"
"$work/wabt-1.0.41/bin/wasm-interp" "$wasm" --run-all-exports > "$work/reference.txt"
functions=(i32_add i32_sub i32_mul i32_div_s i64_mul select_value memory_roundtrip)
for name in "${functions[@]}"; do
    type=i32
    if [[ $name == i64_mul ]]; then type=i64; fi
    value=$("$wasmd" run "$wat" --invoke "$name" --json | python3 -c 'import json, sys; print(int(json.load(sys.stdin)["results"][0]["value"]))')
    mainstream=$("$work/$wasmtime_release/wasmtime" run --invoke "$name" "$wasm" | tail -n 1)
    reference=$(sed -n "s/^$name() => $type:\\([-0-9]*\\)$/\\1/p" "$work/reference.txt")
    [[ $value == 42 && $reference == 42 && $mainstream == 42 ]] || \
        die "Differential mismatch for $name: wasmd=$value reference=$reference wasmtime=$mainstream"
    printf '| %s | %s | %s | %s | %s |\n' "$name" "$type" "$value" "$reference" "$mainstream" >> "$work/rows"
done
{
    printf '# Wasmd M11 differential report\n\n'
    printf '%s\n' '- Wasmd: workspace release build' '- Reference stack interpreter: WABT wasm-interp 1.0.41' \
        '- Mainstream runtime: Wasmtime 45.0.0' "- Result: ${#functions[@]} vectors matched"
    printf '\n| Export | Type | Wasmd | wasm-interp | Wasmtime |\n|---|---|---:|---:|---:|\n'
    cat "$work/rows"
} | tee "$output"
