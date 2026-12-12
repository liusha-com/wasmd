#!/usr/bin/env bash
set -euo pipefail
cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."
output=target/m11-supply-chain.md
while (($#)); do
  case "$1" in
    --output|-Output) output=${2:?missing report path}; shift 2 ;;
    -h|--help) echo "Usage: bash scripts/supply-chain.sh [--output FILE]"; exit 0 ;;
    *) echo "Unknown argument: $1" >&2; exit 2 ;;
  esac
done

for tool in cargo-audit cargo-deny; do
  if ! command -v "$tool" >/dev/null; then
    cargo +nightly install "$tool" --locked
  fi
done
cargo audit --deny warnings
cargo deny check advisories licenses bans sources
bash scripts/generate-sbom.sh

mkdir -p -- "$(dirname -- "$output")"
tee "$output" <<'REPORT'
# Wasmd M11 supply-chain report

| Gate | Result |
|---|---|
| RustSec `cargo audit --deny warnings` | passed |
| cargo-deny advisories/licenses/bans/sources | passed |
| SPDX 2.3 SBOM generation | passed |
REPORT
