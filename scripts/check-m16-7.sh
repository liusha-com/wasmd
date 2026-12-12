#!/usr/bin/env bash
set -euo pipefail
source "$(dirname "$0")/lib/acceptance.sh"
milestone_init '--component-model-root --skip-reproducible' "$@"
[[ -d $component ]] || die "Component Model checkout not found: $component"
python3 - <<'PY'
import json
with open("spec/wasi-02-inventory.json", encoding="utf-8") as stream:
    if json.load(stream)["schema"] != "wasmd.wasi-02-inventory/v1":
        raise SystemExit("unexpected WASI inventory schema")
PY
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
cargo test --workspace --all-features --locked
cargo run --locked -p wasmd-cli -- test-component "$component" \
    --revision d98a0c4553fba25d707810777a589bf17a068db6 --report "$root/target/m16-7-component-model.md" --json
cargo deny check
bash "$scripts/generate-sbom.sh"
if "$skip_repro"; then
    echo 'Reproducible-build check omitted by --skip-reproducible'
else
    bash "$scripts/reproducible-build.sh" --output target/m16-7-reproducible.md
fi
milestone_done
