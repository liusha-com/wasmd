#!/usr/bin/env bash
# Compare two clean release builds and their fixed-metadata ZIP archives.
set -euo pipefail
cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."
output=target/m11-reproducible.md
while (($#)); do
  case "$1" in
    --output|-Output) output=${2:?missing report path}; shift 2 ;;
    -h|--help) echo "Usage: bash scripts/reproducible-build.sh [--output FILE]"; exit 0 ;;
    *) echo "Unknown argument: $1" >&2; exit 2 ;;
  esac
done
export SOURCE_DATE_EPOCH=${SOURCE_DATE_EPOCH:-1787616000}
export CARGO_INCREMENTAL=0
target=${CARGO_TARGET_DIR:-target}
mkdir -p -- "$target" "$(dirname -- "$output")"
work=$(mktemp -d "$target/repro.XXXXXXXX")
trap 'rm -rf -- "$work"' EXIT
bash scripts/generate-sbom.sh --output "$work/wasmd.spdx.json"

for run in a b; do
  dir="$work/$run"
  cargo build --locked --release -p wasmd-cli --target-dir "$dir"
  python3 - "$dir/release/wasmd" "$work/wasmd.spdx.json" "$work/$run.zip" <<'PY'
from pathlib import Path
import os, sys, time, zipfile

stamp = time.gmtime(max(315532800, int(os.environ["SOURCE_DATE_EPOCH"])))[:6]
with zipfile.ZipFile(sys.argv[3], "x") as archive:
    for name, source in [
        ("bin/wasmd", sys.argv[1]), ("LICENSE", "LICENSE"),
        ("spec/wasi-02-inventory.json", "spec/wasi-02-inventory.json"),
        ("sbom/wasmd.spdx.json", sys.argv[2]),
    ]:
        info = zipfile.ZipInfo(name, stamp)
        info.external_attr = (0o100755 if name == "bin/wasmd" else 0o100644) << 16
        archive.writestr(info, Path(source).read_bytes(), compress_type=zipfile.ZIP_DEFLATED)
PY
done

cmp "$work/a/release/wasmd" "$work/b/release/wasmd"
cmp "$work/a.zip" "$work/b.zip"
binary_hash=$(sha256sum < "$work/a/release/wasmd")
archive_hash=$(sha256sum < "$work/a.zip")
for run in a b; do
  mv -- "$work/$run.zip" "$target/wasmd-release-$run.zip"
done
{
  echo '# Wasmd reproducible build report'
  echo
  printf 'Two clean, locked builds used SOURCE_DATE_EPOCH=%s and CARGO_INCREMENTAL=0.\n\n' "$SOURCE_DATE_EPOCH"
  echo '| Artifact | SHA-256 | Result |'
  echo '|---|---|---|'
  echo "| wasmd | ${binary_hash%% *} | matched |"
  echo "| wasmd-release.zip | ${archive_hash%% *} | matched |"
} | tee "$output"
