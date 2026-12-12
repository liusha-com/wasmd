#!/usr/bin/env bash
set -euo pipefail
source "$(dirname "$0")/benchmark-common.sh"
pythonexecutable=python3
bench_options 'python-executable' "$@"
cd "$bench_root"
mkdir -p target
outputdirectory=$(mktemp -d "$bench_root/target/m25-5-benchmark-XXXXXXXX")
rustc -Vv > "$outputdirectory/rust.log"
bench_logged build cargo build -p wasmd-c-api --release --all-features --locked -j 1
libdir=$(bench_release_dir)
binary=$outputdirectory/benchmark
case $(uname -s) in
    Linux)
        library=libwasmd_c_api.so
        inspect=(readelf -d "$binary")
        run=(env "LD_LIBRARY_PATH=$outputdirectory${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}" "$binary")
        ;;
    Darwin)
        library=libwasmd_c_api.dylib
        inspect=(otool -L "$binary")
        run=(env "DYLD_LIBRARY_PATH=$outputdirectory${DYLD_LIBRARY_PATH:+:$DYLD_LIBRARY_PATH}" "$binary")
        ;;
    MINGW*|MSYS*|CYGWIN*)
        # shellcheck source=lib/c-api-msvc.sh
        source "$bench_scripts/lib/c-api-msvc.sh"
        msvc_setup
        library=wasmd_c_api.dll
        binary+=.exe
        inspect=(env 'MSYS2_ARG_CONV_EXCL=*' dumpbin.exe /nologo /dependents "$(cygpath -aw "$binary")")
        run=("$binary")
        ;;
    *) bench_fail 'Unsupported C benchmark platform' ;;
esac
cp "$libdir/$library" "$outputdirectory/"
if [[ $library == wasmd_c_api.dll ]]; then
    bench_logged native-build env 'MSYS2_ARG_CONV_EXCL=*' cl.exe /nologo /O2 /MD /TC /std:c11 /W4 /WX \
        "/I$(cygpath -aw crates/wasmd-c-api/include)" "$(cygpath -aw crates/wasmd-c-api/examples/benchmark.c)" \
        "/Fo$(cygpath -aw "$outputdirectory/benchmark.obj")" "/Fe$(cygpath -aw "$binary")" \
        /link "$(cygpath -aw "$libdir/wasmd_c_api.dll.lib")"
else
    bench_logged native-build "${CC:-cc}" -O2 -std=c11 -Wall -Wextra -Werror -I crates/wasmd-c-api/include \
        crates/wasmd-c-api/examples/benchmark.c -L"$outputdirectory" -lwasmd_c_api "-Wl,-rpath,$outputdirectory" -o "$binary"
fi
bench_logged dependencies "${inspect[@]}"
grep -Fq "$library" "$outputdirectory/dependencies.log" || bench_fail "Expected dynamic linkage to $library"
bench_logged checker-tests "$pythonexecutable" scripts/check-c-api-benchmark.py --self-test
for backend in 0 1; do
    "${run[@]}" "$backend" > "$outputdirectory/backend-$backend.csv"
    "$pythonexecutable" scripts/check-c-api-benchmark.py "$outputdirectory/backend-$backend.csv" "$backend" "$outputdirectory/backend-$backend.json"
done
sha256sum "$outputdirectory/$library" "$binary" crates/wasmd-c-api/examples/benchmark.c scripts/check-c-api-benchmark.py > "$outputdirectory/hashes.log"
echo "C ABI release measurements passed: $outputdirectory"
