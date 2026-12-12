#!/usr/bin/env bash
set -euo pipefail
source "$(dirname -- "${BASH_SOURCE[0]}")/lib/milestones.sh"
output=target/m26-local
while (( $# )); do
    case $1 in
        -Output|--output) require_value "$@"; output=$2; shift 2 ;;
        -h|--help) echo "Usage: $0 [--output DIR]"; exit 0 ;;
        *) die "Unknown argument: $1" ;;
    esac
done
mkdir -p -- "$output"
output=$(realpath -- "$output")
cd -- "$project_root"
gate toolchain rustc -vV
gate format cargo fmt --all -- --check
gate clippy cargo clippy --locked -p wasmd --test hardening -- -D warnings
gate properties cargo test --locked -p wasmd --test hardening
gate regressions cargo test --locked -p wasmd --test instance_pool --test shared_memory --test atomic_waits --test gc_policy
host=$(sed -n 's/^host: //p' "$output/toolchain.log")
[[ -n $host ]] || die "Rust toolchain did not report its host"
gate sbom bash scripts/generate-sbom.sh --output "$output/wasmd.spdx.json" --target "$host" --package wasmd-cli
python3 - "$output/wasmd.spdx.json" <<'PY'
import json
from pathlib import Path
import sys

sbom = json.loads(Path(sys.argv[1]).read_text())
packages = sbom["packages"]
ids = {p["SPDXID"] for p in packages}
names = {p["name"] for p in packages}
if len(ids) != len(packages):
    raise SystemExit("Duplicate SPDX identifiers")
for relationship in sbom["relationships"]:
    if relationship["relatedSpdxElement"] not in ids:
        raise SystemExit("Dangling SPDX relationship")
    if relationship["spdxElementId"] != "SPDXRef-DOCUMENT" and relationship["spdxElementId"] not in ids:
        raise SystemExit("Dangling SPDX source")
if sbom["spdxVersion"] != "SPDX-2.3" or "wasmd-cli" not in names or "wasmd-bench" in names:
    raise SystemExit("Unexpected release SBOM version or package inventory")
PY
echo "M26 local gates passed."
