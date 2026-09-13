#!/usr/bin/env bash
# Run from an immutable checkout; one target/seed per evidence directory.
set -euo pipefail
target=${1:?target required}
seconds=${2:?seconds required}
seed=${3:?seed required}
out=${4:?fresh absolute evidence directory required}
case "$target" in binary_decode|validator|wat|wast|runtime|structured_runtime|component_map|component_annotations|c_api) ;; *) exit 2 ;; esac
[[ $seconds =~ ^[0-9]+$ && $seed =~ ^[0-9]+$ && $out == /* ]] || exit 2
(( seconds >= 1 && seconds <= 86400 && seed >= 1 && seed <= 2147483647 )) || exit 2
mkdir "$out"
trap 'printf "%s\n" "$?" > "$out/exit-code.txt"' EXIT
mkdir "$out/corpus" "$out/artifacts"
rustc -vV > "$out/toolchain.log"
cargo fuzz --version >> "$out/toolchain.log"
git rev-parse HEAD > "$out/revision.txt"
git status --porcelain > "$out/worktree.txt"
find crates fuzz/fuzz_targets -type f \( -name '*.rs' -o -name '*.wat' -o -name Cargo.toml \) -print0 | sort -z | xargs -0 sha256sum > "$out/sources.sha256"
sha256sum Cargo.lock fuzz/Cargo.lock scripts/fuzz-hardening.sh >> "$out/sources.sha256"
cp fuzz/Cargo.lock "$out/Cargo.lock"
printf 'target=%s\nseconds=%s\nseed=%s\nrss_limit_mb=2048\ntimeout=10\n' "$target" "$seconds" "$seed" > "$out/parameters.txt"
if [[ -d fuzz/seeds/$target ]]; then
  find "fuzz/seeds/$target" -type f ! -name '*.md' -exec cp {} "$out/corpus/" \;
fi
cargo metadata --manifest-path fuzz/Cargo.toml --locked --format-version 1 > "$out/metadata.json"
cargo fetch --manifest-path fuzz/Cargo.toml --locked
export CARGO_NET_OFFLINE=true
cargo fuzz build "$target" --sanitizer address --codegen-units 16 2>&1 | tee "$out/build.log"
cmp fuzz/Cargo.lock "$out/Cargo.lock"
binary="fuzz/target/$(rustc -vV | sed -n 's/^host: //p')/release/$target"
sha256sum "$binary" > "$out/binary.sha256"
set +e
"$binary" "$out/corpus" -seed="$seed" -max_len=4096 -timeout=10 -rss_limit_mb=2048 \
  -max_total_time="$seconds" -print_final_stats=1 -artifact_prefix="$out/artifacts/" 2>&1 | tee "$out/run.log"
status=${PIPESTATUS[0]}
set -e
printf '%s\n' "$status" > "$out/exit-code.txt"
find "$out/corpus" "$out/artifacts" -type f -print0 | sort -z | xargs -0 -r sha256sum > "$out/corpus.sha256"
exit "$status"
