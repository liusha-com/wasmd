#!/usr/bin/env bash
# Emit an SPDX 2.3 inventory from the locked Cargo graph.
set -euo pipefail
cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."
output=sbom/wasmd.spdx.json
target=
package=
while (($#)); do
  case "$1" in
    --output|-Output) output=${2:?missing output file}; shift 2 ;;
    --target|-Target) target=${2:?missing target triple}; shift 2 ;;
    --package|-Package) package=${2:?missing root package}; shift 2 ;;
    -h|--help) echo "Usage: bash scripts/generate-sbom.sh [--output FILE] [--target TRIPLE] [--package NAME]"; exit 0 ;;
    *) echo "Unknown argument: $1" >&2; exit 2 ;;
  esac
done

args=(metadata --format-version 1 --locked)
if [[ -n $target ]]; then args+=(--filter-platform "$target"); fi
mkdir -p -- "$(dirname -- "$output")"
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
cargo "${args[@]}" > "$work/metadata.json"
python3 - "$work/metadata.json" "$package" "$target" > "$work/sbom.json" <<'PY'
from datetime import datetime, timezone
import hashlib
import json
import os
import sys
import uuid

_, path, package, target = sys.argv
with open(path) as source:
    meta = json.load(source)
packages = {p["id"]: p for p in meta["packages"]}
version = next(p["version"] for p in packages.values() if p["name"] == "wasmd")
edges = {
    node["id"]: sorted({d["pkg"] for d in node["deps"]
                        if any(kind["kind"] != "dev" for kind in d["dep_kinds"])})
    for node in meta["resolve"]["nodes"]
}
if package:
    roots = [k for k, p in packages.items() if p["name"] == package]
    if len(roots) != 1:
        raise SystemExit(f"Expected exactly one root package named {package}")
    selected = set()
    pending = roots.copy()
    while pending:
        key = pending.pop()
        if key not in selected:
            selected.add(key)
            pending.extend(edges[key])
else:
    selected = set(packages)

ordered = sorted(selected, key=lambda k: (packages[k]["name"], packages[k]["version"], k))
ids = {k: "SPDXRef-Package-" + hashlib.sha256(k.encode()).hexdigest() for k in ordered}

def describe(p):
    name, version = p["name"], p["version"]
    url = "NOASSERTION"
    if (p["source"] or "").startswith("registry+") and "crates.io" in p["source"]:
        url = f"https://crates.io/api/v1/crates/{name}/{version}/download"
    license_id = p["license"] or "NOASSERTION"
    return {
        "SPDXID": ids[p["id"]], "name": name, "versionInfo": version,
        "downloadLocation": url, "filesAnalyzed": False,
        "licenseConcluded": license_id, "licenseDeclared": license_id,
        "copyrightText": "NOASSERTION",
    }

relationships = [
    {"spdxElementId": "SPDXRef-DOCUMENT", "relationshipType": "DESCRIBES",
     "relatedSpdxElement": ids[k]} for k in (roots if package else ordered)
]
if package:
    relationships.extend(
        {"spdxElementId": ids[k], "relationshipType": "DEPENDS_ON", "relatedSpdxElement": ids[d]}
        for k in ordered for d in edges[k]
    )

now = datetime.now(timezone.utc)
identity = uuid.uuid4()
if "SOURCE_DATE_EPOCH" in os.environ:
    now = datetime.fromtimestamp(int(os.environ["SOURCE_DATE_EPOCH"]), timezone.utc)
    identity = uuid.uuid5(uuid.NAMESPACE_URL, json.dumps([package, target, ids, relationships]))
json.dump({
    "spdxVersion": "SPDX-2.3", "dataLicense": "CC0-1.0", "SPDXID": "SPDXRef-DOCUMENT",
    "name": f"wasmd-workspace-{version}",
    "documentNamespace": f"https://wasmd.com/sbom/{version}/{identity}",
    "creationInfo": {"created": now.strftime("%Y-%m-%dT%H:%M:%SZ"),
                     "creators": ["Tool: wasmd-generate-sbom"], "licenseListVersion": "3.25"},
    "packages": [describe(packages[k]) for k in ordered],
    "comment": (f"Cargo.lock dependency inventory; root={package}; target={target}; includes build "
                "dependencies and resolved workspace feature unification; excludes dev-only edges "
                "when a root is supplied."),
    "relationships": relationships,
}, sys.stdout, indent=2)
print()
PY
cp -- "$work/sbom.json" "$output"
printf 'Generated SPDX SBOM: %s\n' "$output"
