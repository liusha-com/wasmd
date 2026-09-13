#!/usr/bin/env bash
# Local Unix binding gate using prebuilt ABI-checked libraries and an installed wheel.
set -euo pipefail
if [[ $# != 4 ]]; then
  echo 'usage: check-python-bindings.sh INTERPRETER_LIB CRANELIFT_LIB PYTHON_SITE OUTPUT_DIR' >&2
  exit 2
fi
root=$(cd "$(dirname "$0")/.." && pwd)
interpreter=$1
cranelift=$2
export PYTHONPATH=$3
out=$4
mkdir -p "$out"
out=$(cd "$out" && pwd)
cd "$root"
export PYTHONDONTWRITEBYTECODE=1
python=${PYTHON:-python3}
"$python" -c 'import sys,platform,wasmd; print(sys.version); print(platform.platform()); print(wasmd.__file__)' >"$out/python-identity.log"
for mode in interpreter cranelift; do
  export WASMD_TEST_LIBRARY_MODE=$mode
  if [[ $mode == interpreter ]]; then export WASMD_LIBRARY=$interpreter; backends=(interpreter);
  else export WASMD_LIBRARY=$cranelift; backends=(interpreter cranelift); fi
  for backend in "${backends[@]}"; do
    export WASMD_TEST_BACKEND=$backend
    for round in $(seq 1 20); do
      log="$out/python-$mode-$backend-$round.log"
      "$python" -m unittest discover -s bindings/python/tests -v >"$log" 2>&1 || { cat "$log"; exit 1; }
    done
    for example in hello embedding; do
      "$python" "bindings/python/examples/$example.py" "$WASMD_LIBRARY" --backend "$backend" >"$out/$example-$mode-$backend.log" 2>&1
    done
    "$python" bindings/python/tests/process_probe.py "$WASMD_LIBRARY" --backend "$backend" >"$out/process-$mode-$backend.log" 2>&1
    echo "Python $mode/$backend: 20 rounds, both examples and process probes passed"
  done
done
