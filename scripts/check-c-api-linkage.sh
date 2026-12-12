#!/usr/bin/env bash
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
cd "$root"
libdir=${CARGO_TARGET_DIR:-target}/debug
out=target/c-api-linkage
modes=(dynamic static)
pos=0
while (($#)); do
  case "$1" in
    -h|--help) echo 'Usage: check-c-api-linkage.sh [LIBRARY_DIR OUTPUT_DIR] [--library-directory DIR] [--output-directory DIR]'; exit 0 ;;
    -LibraryDirectory|--library-directory) libdir=${2:?expected library directory}; shift 2 ;;
    -OutputDirectory|--output-directory) out=${2:?expected output directory}; shift 2 ;;
    --dynamic-only) modes=(dynamic); shift ;;
    -*) echo "Unknown option: $1" >&2; exit 2 ;;
    *) case "$pos" in 0) libdir=$1 ;; 1) out=$1 ;; *) echo 'Too many directories' >&2; exit 2 ;; esac
       pos=$((pos+1)); shift ;;
  esac
done
mkdir -p "$out"
libdir=$(cd "$libdir" && pwd)
out=$(cd "$out" && pwd)
host=$(uname -s)
case "$host" in
  Linux) shared=libwasmd_c_api.so; system_libs=('-Wl,--strip-debug' -lgcc_s -ldl -lpthread -lm); ;;
  Darwin) shared=libwasmd_c_api.dylib; system_libs=(-lSystem -lresolv -liconv); ;;
  MINGW*|MSYS*)
    shared=wasmd_c_api.dll
    source "$root/scripts/lib/c-api-msvc.sh"
    msvc_setup
    ;;
  *) echo 'Unsupported platform' >&2; exit 1 ;;
esac
for linkage in "${modes[@]}"; do
  mkdir -p "$out/$linkage"
  if [[ $linkage == dynamic ]]; then
    cp "$libdir/$shared" "$out/$linkage/$shared"
    if [[ $shared == *.dll ]]; then
      libs=("$(cygpath -aw "$libdir/wasmd_c_api.dll.lib")")
    else
      libs=("-L$out/$linkage" -lwasmd_c_api "-Wl,-rpath,$out/$linkage")
    fi
  elif [[ $shared == *.dll ]]; then
    msvc_static_libs
  else
    libs=("$libdir/libwasmd_c_api.a" "${system_libs[@]}")
  fi
  for example in hello embedding; do
    for language in c cpp; do
      if [[ $language == c ]]; then compiler=${CC:-cc}; mode=(-x c -std=c11); else compiler=${CXX:-c++}; mode=(-x c++ -std=c++17); fi
      exe="$out/$linkage/$example-$language"
      if [[ $shared == *.dll ]]; then
        exe=$exe.exe
        if [[ $language == c ]]; then mode=(/TC /std:c11); else mode=(/TP /std:c++17); fi
        MSYS2_ARG_CONV_EXCL='*' cl.exe /nologo /MD "${mode[@]}" /W4 /WX /Icrates/wasmd-c-api/include \
          "crates/wasmd-c-api/examples/$example.c" "/Fo$(cygpath -aw "${exe%.exe}.obj")" "/Fe$(cygpath -aw "$exe")" /link "${libs[@]}" \
          >"${exe%.exe}-build.log" 2>&1 || { cat "${exe%.exe}-build.log"; exit 1; }
      else
        "$compiler" "${mode[@]}" -Wall -Wextra -Werror -I crates/wasmd-c-api/include \
          "crates/wasmd-c-api/examples/$example.c" -x none "${libs[@]}" -o "$exe" >"$exe-build.log" 2>&1 || { cat "$exe-build.log"; exit 1; }
      fi
      logbase=${exe%.exe}
      if [[ $host == Darwin && $linkage == dynamic ]]; then
        DYLD_LIBRARY_PATH="$out/dynamic" "$exe" >"$logbase-run.log"
      else "$exe" >"$logbase-run.log"; fi
      if [[ $example == hello ]]; then expected='wasmd C ABI v1: answer=42'; else expected='wasmd C ABI v1.1: host=42 memory=ok'; fi
      tr -d '\r' <"$logbase-run.log" | grep -Fx "$expected"
      case "$host" in
        Linux) readelf -d "$exe" >"$logbase-dependencies.log" ;;
        Darwin) otool -L "$exe" >"$logbase-dependencies.log" ;;
        *) MSYS2_ARG_CONV_EXCL='*' dumpbin.exe /nologo /dependents "$(cygpath -aw "$exe")" >"$logbase-dependencies.log" ;;
      esac
      if [[ $linkage == dynamic ]]; then grep -Eiq '(libwasmd_c_api|wasmd_c_api\.dll)' "$logbase-dependencies.log";
      elif grep -Eiq '(libwasmd_c_api|wasmd_c_api\.dll)' "$logbase-dependencies.log"; then echo 'Static example depends on shared wasmd' >&2; exit 1; fi
    done
  done
done
case "$host" in
  Linux) nm -D --defined-only "$libdir/$shared" >"$out/exports.log" ;;
  Darwin) nm -gU "$libdir/$shared" >"$out/exports.log" ;;
  *) MSYS2_ARG_CONV_EXCL='*' dumpbin.exe /nologo /exports "$(cygpath -aw "$libdir/$shared")" >"$out/exports.log" ;;
esac
if [[ $shared == *.dll ]]; then
  tr -d '\r' <"$out/exports.log" | awk '$1 ~ /^[0-9]+$/ && $4 ~ /^wasmd_/ {print $4}' | LC_ALL=C sort -u >"$out/actual-symbols.txt"
else
  sed -nE 's/.* (_?wasmd_[a-z0-9_]+)$/\1/p' "$out/exports.log" | sed 's/^_//' | LC_ALL=C sort -u >"$out/actual-symbols.txt"
fi
sed -nE 's/.*WASMD_CALL (wasmd_v1_[a-z_]+)\(.*/\1/p' crates/wasmd-c-api/abi/v1.1.txt | LC_ALL=C sort -u >"$out/expected-symbols.txt"
diff -u "$out/expected-symbols.txt" "$out/actual-symbols.txt"
[[ $(wc -l <"$out/actual-symbols.txt") -eq 18 ]] || { echo 'Expected 18 ABI exports' >&2; exit 1; }
echo "Native ${modes[*]} C11/C++17 gate passed"
