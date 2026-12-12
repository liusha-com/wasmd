#!/usr/bin/env bash
# Run the packaged native Linux CLI with disposable state and a loopback listener.
set -euo pipefail
binary=$(realpath -- "${1:?pass the staged Linux wasmd binary}")
root=$(cd "$(dirname "$0")/.." && pwd)
work=$(mktemp -d)
export WASMD_CONFIG="$work/home"
manifest="$work/wasmd.yaml"

cleanup() {
  if [[ -f $manifest ]]; then
    timeout 20 "$binary" compose -f "$manifest" down >/dev/null || {
      echo "Could not stop test deployment. Retained $work for inspection." >&2
      exit 1
    }
  fi
  rm -rf -- "$work"
}
trap cleanup EXIT

# A dynamic build may run on its builder but fail on a minimal Linux host.
readelf -l -d "$binary" > "$work/elf"
if grep -Eq 'INTERP|NEEDED' "$work/elf"; then
  echo "Expected a statically linked Linux executable." >&2
  exit 1
fi
[[ $(timeout 20 "$binary" run "$root/examples/hello.wasm") == 'Hello, world from Rust on Wasmd!' ]]
cp "$root/examples/server.wasm" "$work/"
cat > "$manifest" <<'YAML'
name: release-check
services:
  api:
    source: ./server.wasm
    ports: ["127.0.0.1:0:8080"]
    volumes: ["data:/data"]
volumes:
  data: {}
YAML

compose() { timeout 45 "$binary" compose -f "$manifest" "$@"; }
for attempt in 1 2; do
  compose up -d
  compose ps --json > "$work/ps.json"
  address=$(python3 - "$work/ps.json" <<'PY'
import json, re, sys
with open(sys.argv[1]) as report:
    service, = json.load(report)["instances"]
if service["name"] != "api" or service["status"] != "running":
    raise SystemExit(f"Unexpected service state {service}")
match = re.fullmatch(r"(127\.0\.0\.1:[1-9][0-9]*)->8080/tcp", service["ports"])
if not match:
    raise SystemExit("Expected an ephemeral loopback binding")
print(match[1])
PY
  )
  [[ $(curl --noproxy '*' --max-time 10 -fsS "http://$address/health") == '{"status":"ok"}' ]]
  marker="$WASMD_CONFIG/volumes/release-check_data/_data/marker"
  if [[ $attempt == 1 ]]; then
    printf 'retained\n' > "$marker"
    compose down
  else
    grep -qx retained "$marker"
    timeout 20 "$binary" stop release-check/api
    timeout 20 "$binary" rm release-check/api
    remaining=$(compose ps -aq)
    [[ -z $remaining ]]
    grep -qx retained "$marker"
  fi
done
echo "Static Linux runtime, command execution, HTTP, Compose lifecycle and data retention passed."
