#!/usr/bin/env bash
# Linux x86_64, isolated source snapshot; requires cargo-fuzz and a sanitizer nightly.
set -euo pipefail
seconds=${1:-3600}
out=${2:?provide a fresh absolute output directory}
[[ $(uname -s) == Linux && $(uname -m) == x86_64 && $out == /* ]] || exit 2
[[ $seconds =~ ^[0-9]+$ ]] && (( seconds >= 1 && seconds <= 86400 )) || exit 2
mkdir "$out"
mkdir "$out/corpus" "$out/artifacts"
cp fuzz/seeds/c_api/* "$out/corpus/"
rustc -Vv >"$out/toolchain.log"
cargo fuzz --version >>"$out/toolchain.log"
# Use the repository's separate fuzz workspace lock; preserve it as evidence.
cargo metadata --manifest-path fuzz/Cargo.toml --all-features --locked --format-version 1 >"$out/metadata.json"
cargo fetch --manifest-path fuzz/Cargo.toml --locked
cp fuzz/Cargo.lock "$out/Cargo.lock"
export CARGO_NET_OFFLINE=true
cargo fuzz build c_api --all-features --sanitizer address --codegen-units 16 \
  --target-dir "$out/target" 2>&1 | tee "$out/build.log"
cmp fuzz/Cargo.lock "$out/Cargo.lock"
binary="$out/target/x86_64-unknown-linux-gnu/release/c_api"
sha256sum "$binary" >"$out/binary.sha256"
"$binary" "$out/corpus" -seed=2505 -max_len=4096 -timeout=10 -rss_limit_mb=2048 \
  -max_total_time="$seconds" -print_final_stats=1 -artifact_prefix="$out/artifacts/" \
  2>&1 | tee "$out/run.log"
echo 'Bounded ASan fuzz campaign finished; duration is not a proof of completeness.'
