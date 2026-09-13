#!/usr/bin/env bash
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
cd "$root"
libdir=${1:-target/debug}
out=${2:-target/c-api-linkage}
mkdir -p "$out"
libdir=$(cd "$libdir" && pwd)
out=$(cd "$out" && pwd)
case "$(uname -s)" in
  Linux) shared=libwasmd_c_api.so; system_libs=(-Wl,--strip-debug -ldl -lpthread -lm); ;;
  Darwin) shared=libwasmd_c_api.dylib; system_libs=(-lSystem -lresolv -liconv); ;;
  *) echo 'Unsupported platform' >&2; exit 1 ;;
esac
for linkage in dynamic static; do
  mkdir -p "$out/$linkage"
  if [[ $linkage == dynamic ]]; then
    cp "$libdir/$shared" "$out/$linkage/$shared"
    libs=("-L$out/$linkage" -lwasmd_c_api "-Wl,-rpath,$out/$linkage")
  else
    libs=("$libdir/libwasmd_c_api.a" "${system_libs[@]}")
  fi
  for example in hello embedding; do
    for language in c cpp; do
      if [[ $language == c ]]; then compiler=${CC:-cc}; mode=(-x c -std=c11); else compiler=${CXX:-c++}; mode=(-x c++ -std=c++17); fi
      exe="$out/$linkage/$example-$language"
      "$compiler" "${mode[@]}" -Wall -Wextra -Werror -I crates/wasmd-c-api/include \
        "crates/wasmd-c-api/examples/$example.c" -x none "${libs[@]}" -o "$exe" >"$exe-build.log" 2>&1 || { cat "$exe-build.log"; exit 1; }
      if [[ $(uname -s) == Darwin && $linkage == dynamic ]]; then
        DYLD_LIBRARY_PATH="$out/dynamic" "$exe" >"$exe-run.log"
      else "$exe" >"$exe-run.log"; fi
      if [[ $example == hello ]]; then expected='wasmd C ABI v1: answer=42'; else expected='wasmd C ABI v1.1: host=42 memory=ok'; fi
      grep -Fx "$expected" "$exe-run.log"
      if [[ $(uname -s) == Linux ]]; then readelf -d "$exe" >"$exe-dependencies.log"; else otool -L "$exe" >"$exe-dependencies.log"; fi
      if [[ $linkage == dynamic ]]; then grep -q 'libwasmd_c_api' "$exe-dependencies.log";
      elif grep -q 'libwasmd_c_api' "$exe-dependencies.log"; then echo 'Static example depends on shared wasmd' >&2; exit 1; fi
    done
  done
done
if [[ $(uname -s) == Linux ]]; then nm -D --defined-only "$libdir/$shared" >"$out/exports.log";
else nm -gU "$libdir/$shared" >"$out/exports.log"; fi
sed -nE 's/.* (_?wasmd_[a-z0-9_]+)$/\1/p' "$out/exports.log" | sed 's/^_//' | LC_ALL=C sort -u >"$out/actual-symbols.txt"
sed -nE 's/.*WASMD_CALL (wasmd_v1_[a-z_]+)\(.*/\1/p' crates/wasmd-c-api/abi/v1.1.txt | LC_ALL=C sort -u >"$out/expected-symbols.txt"
diff -u "$out/expected-symbols.txt" "$out/actual-symbols.txt"
echo 'Native dynamic/static C11/C++17 gate passed'
