#!/usr/bin/env bash
# Check the shared host transport and its keep-alive scheduling regression.
set -euo pipefail
cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."
if (($#)); then
  echo "Usage: bash scripts/check-http-transport.sh" >&2
  [[ $1 == --help || $1 == -h ]] && exit 0
  exit 2
fi
cargo metadata --format-version 1 --no-deps --locked --offline | python3 -c '
import json
import sys
from pathlib import Path

cli, = [p for p in json.load(sys.stdin)["packages"] if p["name"] == "wasmd-cli"]
deps = {d["name"]: d for d in cli["dependencies"] if not d["kind"]}
for name, features in {"hyper": {"server", "http1"}, "hyper-util": {"tokio"}, "tokio": {"net", "rt"}}.items():
    if name not in deps or not features.issubset(deps[name]["features"]):
        raise SystemExit(f"Missing CLI transport dependency or features for {name}")
lock = Path("Cargo.lock").read_text(encoding="utf8").splitlines()
if any(f"name = \"{name}\"" in lock for name in ("tiny_http", "wasmd-tiny-http")):
    raise SystemExit("The legacy HTTP transport is still in the locked dependency graph")
'
cargo test --locked --offline -p wasmd-cli --test serve_lifecycle \
  keep_alive_burst_never_strands_an_accepted_connection -- --exact
echo "HTTP transport checks passed."
