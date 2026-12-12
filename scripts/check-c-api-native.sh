#!/usr/bin/env bash
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
cd "$root"
out=target/m25-1-acceptance
libdir=${CARGO_TARGET_DIR:-target}/debug
while (($#)); do
    case "$1" in
        -h|--help) echo 'Usage: check-c-api-native.sh [--output-directory DIR] [--library-directory DIR]'; exit 0 ;;
        -OutputDirectory|--output-directory) out=${2:?expected output directory}; shift 2 ;;
        -LibraryDirectory|--library-directory) libdir=${2:?expected library directory}; shift 2 ;;
        *) echo "Unknown option: $1" >&2; exit 2 ;;
    esac
done
bash scripts/check-c-api-linkage.sh --library-directory "$libdir" --output-directory "$out" --dynamic-only
for example in hello embedding; do
    for language in c cpp; do
        for phase in build run; do
            cp "$out/dynamic/$example-$language-$phase.log" "$out/native-$example-$language-$phase.log"
        done
    done
done
sed -nE 's/.*WASMD_CALL (wasmd_v1_[a-z_]+)\(.*/\1/p' crates/wasmd-c-api/include/wasmd.h | LC_ALL=C sort -u >"$out/declared-symbols.txt"
sed -nE 's/.*fn (wasmd_v1_[a-z_]+)\(.*/\1/p' crates/wasmd-c-api/src/ffi.rs | LC_ALL=C sort -u >"$out/implemented-symbols.txt"
diff -u "$out/declared-symbols.txt" "$out/actual-symbols.txt"
diff -u "$out/implemented-symbols.txt" "$out/actual-symbols.txt"
echo 'Header, Rust definitions and library exports match'
