#!/usr/bin/env bash
# Run in an isolated Linux source snapshot. Builds are serial; campaigns are bounded.
set -euo pipefail
out=${1:?fresh absolute output directory}
seconds=${2:-60}
[[ $out == /* && $seconds =~ ^[0-9]+$ ]] || exit 2
(( seconds >= 1 && seconds <= 86400 )) || exit 2
mkdir "$out"
rustc -Vv > "$out/rust.log"
cargo fuzz --version > "$out/cargo-fuzz.log"
cp fuzz/Cargo.lock "$out/fuzz.Cargo.lock"
cp Cargo.lock "$out/runtime.Cargo.lock"
find crates fuzz/fuzz_targets scripts -type f \( -name '*.rs' -o -name '*.wat' -o -name '*.toml' -o -name '*.sh' \) -print0 |
  sort -z | xargs -0 sha256sum > "$out/sources.sha256"
cargo metadata --manifest-path fuzz/Cargo.toml --locked --format-version 1 > "$out/metadata.json"
for target in component_map component_annotations; do
  CARGO_BUILD_JOBS=1 cargo fuzz build "$target" --fuzz-dir fuzz --sanitizer address --codegen-units 16 > "$out/build-$target.log" 2>&1
  cmp fuzz/Cargo.lock "$out/fuzz.Cargo.lock"
  binary="fuzz/target/$(rustc -Vv | sed -n 's/^host: //p')/release/$target"
  sha256sum "$binary" > "$out/$target.sha256"
  for seed in 2871 2872 2873; do
    run="$out/$target-$seed"
    mkdir -p "$run/corpus" "$run/artifacts"
    # Independent initial corpus: empty input, a duplicate-key payload and byte extremes.
    printf '' > "$run/corpus/empty"
    printf '\001\001\001\001\001\001\001\001' > "$run/corpus/duplicates"
    printf '\000\377\000\377\000\377\000\377' > "$run/corpus/extremes"
    printf 'seed=%s\nseconds=%s\nmax_len=256\ntimeout=10\nrss_limit_mb=2048\n' "$seed" "$seconds" > "$run/parameters.txt"
    set +e
    "$binary" "$run/corpus" -seed="$seed" -max_len=256 -timeout=10 -rss_limit_mb=2048 \
      -max_total_time="$seconds" -print_final_stats=1 -artifact_prefix="$run/artifacts/" > "$run/run.log" 2>&1
    status=$?
    set -e
    printf '%s\n' "$status" > "$run/exit-code.txt"
    find "$run/corpus" "$run/artifacts" -type f -print0 | sort -z | xargs -0 -r sha256sum > "$run/corpus.sha256"
    if (( status != 0 )); then tail -50 "$run/run.log"; exit "$status"; fi
    echo "$target seed=$seed passed"
  done
done
cmp fuzz/Cargo.lock "$out/fuzz.Cargo.lock"
echo 'Bounded component ASan campaign passed; this is not long-duration evidence.'
