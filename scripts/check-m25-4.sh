#!/usr/bin/env bash
set -euo pipefail
source "$(dirname "$0")/lib/acceptance.sh"
milestone_init '--python-executable --stress-rounds' "$@"
export PYTHONDONTWRITEBYTECODE=1
gate python-identity "$python" -c 'import sys, platform; print(sys.version); print(platform.platform())'
gate rust-identity rustc -Vv
gate abi-check cargo run -p wasmd-c-api-tools --locked -j 1 -- check
gate abi-tools-tests cargo test -p wasmd-c-api-tools --locked -j 1
gate format cargo fmt --all -- --check
gate wheel "$python" -m pip wheel --no-index --no-deps --no-build-isolation --wheel-dir "$out/wheels" bindings/python
shopt -s nullglob
wheels=("$out"/wheels/*.whl)
(("${#wheels[@]}" == 1)) || die "Expected one Python wheel in $out/wheels"
gate install "$python" -m pip install --no-index --no-deps --target "$out/site" "${wheels[0]}"
export PYTHONPATH=$out/site
gate installed-import "$python" -c 'import pathlib,sys,wasmd; p=pathlib.Path(wasmd.__file__).resolve(); print(p); assert p.is_relative_to(pathlib.Path(sys.argv[1]).resolve())' "$out/site"
case "$(uname -s)" in
    Linux) library=libwasmd_c_api.so ;;
    Darwin) library=libwasmd_c_api.dylib ;;
    MINGW*|MSYS*) library=wasmd_c_api.dll ;;
    *) die 'Unsupported C ABI host platform' ;;
esac
export WASMD_LIBRARY=$build_dir/debug/$library
for mode in interpreter cranelift; do
    features=--no-default-features
    backends=(interpreter)
    if [[ $mode == cranelift ]]; then features=--all-features; backends+=(cranelift); fi
    gate "rust-$mode" cargo test -p wasmd-c-api "$features" --locked -j 1
    gate "build-$mode" cargo build -p wasmd-c-api "$features" --locked -j 1
    sha256sum "$WASMD_LIBRARY" >"$out/library-$mode.log"
    export WASMD_TEST_LIBRARY_MODE=$mode
    for backend in "${backends[@]}"; do
        export WASMD_TEST_BACKEND=$backend
        for ((round=1; round<=rounds; round++)); do
            gate "python-$mode-$backend-$round" "$python" -m unittest discover -s bindings/python/tests -v
        done
        for example in hello embedding; do
            gate "$example-$mode-$backend" "$python" "bindings/python/examples/$example.py" "$WASMD_LIBRARY" --backend "$backend"
        done
        gate "process-$mode-$backend" "$python" bindings/python/tests/process_probe.py "$WASMD_LIBRARY" --backend "$backend"
    done
done
gate diff-check git diff --check
milestone_done
