#!/usr/bin/env bash
# Check the pinned Core test tree, including untracked .wast files.
set -euo pipefail
root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
spec=${WASMD_SPEC_ROOT:-"$root/../spec"}
while (($#)); do
  case "$1" in
    --spec-root|-SpecRoot) spec=${2:?missing specification checkout}; shift 2 ;;
    -h|--help) echo "Usage: bash scripts/check-spec.sh [--spec-root PATH]"; exit 0 ;;
    *) echo "Unknown argument: $1" >&2; exit 2 ;;
  esac
done

spec=$(cd -- "$spec" && pwd -P)
commit=$(git -C "$spec" rev-parse HEAD)
python3 - "$root/spec/baseline.json" "$spec/test/core" "$commit" <<'PY'
import hashlib
import json
from pathlib import Path
import sys

baseline = json.loads(Path(sys.argv[1]).read_text())
core = Path(sys.argv[2])

def verify(key, actual):
    if actual != baseline[key]:
        raise SystemExit(f"{key} mismatch: expected {baseline[key]}, found {actual}")

verify("commit", sys.argv[3])
if not core.is_dir():
    raise SystemExit(f"Missing Core test directory: {core}")

# Preserve the original manifest's punctuation order, independent of LC_COLLATE.
order = {ord(char): rank for rank, char in enumerate("_-./")}
paths = sorted((p.relative_to(core).as_posix() for p in core.rglob("*.wast") if p.is_file()),
               key=lambda name: name.translate(order))
verify("coreWastCount", len(paths))
names = hashlib.sha256()
contents = hashlib.sha256()
for path in paths:
    digest = hashlib.sha256((core / path).read_bytes()).hexdigest()
    names.update(f"{path}\n".encode())
    contents.update(f"{path}\t{digest}\n".encode())
verify("coreWastPathSha256", names.hexdigest())
verify("coreWastContentManifestSha256", contents.hexdigest())
print(f"WebAssembly Core {baseline['coreVersion']} baseline verified.")
print(f"commit={sys.argv[3]}\ncore_wast_count={len(paths)}")
print(f"core_wast_content_manifest_sha256={contents.hexdigest()}")
PY
