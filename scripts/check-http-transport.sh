#!/usr/bin/env bash
# Verify the transport used by the CLI without publishing anything.
set -euo pipefail
cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."
if (($#)); then
  echo "Usage: bash scripts/check-http-transport.sh" >&2
  [[ $1 == --help || $1 == -h ]] && exit 0
  exit 2
fi
mkdir -p target
work=$(mktemp -d target/http-transport.XXXXXXXX)
trap 'rm -rf -- "$work"' EXIT
manifest=vendor/tiny_http/Cargo.toml
pool=vendor/tiny_http/src/util/task_pool.rs
cargo metadata --format-version 1 --no-deps --locked --offline > "$work/metadata.json"
cargo read-manifest --manifest-path "$manifest" > "$work/manifest.json"
cargo package --manifest-path "$manifest" --allow-dirty --list --offline > "$work/files"
python3 - "$work" "$pool" > "$work/report.json" <<'PY'
import hashlib
import json
from pathlib import Path
import sys

work = Path(sys.argv[1])
packages = json.loads((work / "metadata.json").read_text())["packages"]
cli, = [p for p in packages if p["name"] == "wasmd-cli"]
deps = cli["dependencies"]
aliases = [d for d in deps if d["rename"] == "tiny_http"]
name, version = "wasmd-tiny-http", "0.12.0-wasmd.1"
if len(aliases) != 1 or aliases[0]["name"] != name or aliases[0]["req"] != "=" + version:
    raise SystemExit(f"CLI must explicitly and exactly depend on {name} {version}")
if any(d["name"] == "tiny_http" for d in deps):
    raise SystemExit("Unpatched upstream transport must not be a CLI dependency")
manifest = json.loads((work / "manifest.json").read_text())
if (manifest["name"], manifest["version"], manifest["license"]) != (name, version, "MIT OR Apache-2.0"):
    raise SystemExit("Transport manifest does not match the public dependency contract")
files = (work / "files").read_text().replace("\\", "/").splitlines()
required = {"Cargo.toml", "LICENSE-MIT", "LICENSE-APACHE", "README.md", "WASMD_PATCH.md",
            "src/lib.rs", "src/util/task_pool.rs"}
if missing := required.difference(files):
    raise SystemExit(f"Transport package omits {sorted(missing)}")
json.dump({
    "schema_version": 1, "package": name, "version": version,
    "cli_alias": "tiny_http", "cli_requirement": aliases[0]["req"],
    "license": manifest["license"], "package_files": files,
    "task_pool_sha256": hashlib.sha256(Path(sys.argv[2]).read_bytes()).hexdigest().upper(),
    "regression": "passed", "publication_performed": False,
    "note": "Local dependency, package, license and scheduling checks only.",
}, sys.stdout, indent=2)
print()
PY
rustc --edition 2018 --test "$pool" -o "$work/task-pool-tests"
"$work/task-pool-tests"
mv -- "$work/report.json" target/m20-5-http-transport.json
echo "HTTP transport dependency and package contract passed."
