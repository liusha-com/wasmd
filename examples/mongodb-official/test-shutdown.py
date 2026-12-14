"""Build the locked WASI guest and exercise the driver shutdown race on Wasmd."""
import argparse
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("wasmd", help="path to the Wasmd executable")
    args = parser.parse_args()
    example = Path(__file__).resolve().parent
    prepare = example.parents[1] / "bindings/rust/wasmd-mongodb/prepare.py"
    subprocess.run([sys.executable, prepare], check=True)
    target = os.environ.get("CARGO_TARGET_DIR", example / "target/shutdown")
    output = subprocess.check_output([
        os.environ.get("CARGO", "cargo"), "test", "--locked", "--release",
        "--manifest-path", example / "Cargo.toml", "--target-dir", target,
        "--target", "wasm32-wasip1", "--test", "shutdown", "--no-run",
        "--message-format=json-render-diagnostics",
    ], text=True)
    guest, = (
        message["executable"] for message in map(json.loads, output.splitlines())
        if message["reason"] == "compiler-artifact" and message["target"]["name"] == "shutdown"
        and message["profile"]["test"] and message["executable"]
    )
    with tempfile.TemporaryDirectory(prefix="wasmd-mongo-shutdown-") as config:
        subprocess.run(
            [args.wasmd, "run", "--timeout-ms", "60000", guest, "--", "--test-threads=1"],
            env={**os.environ, "WASMD_CONFIG": config}, timeout=120, check=True,
        )


if __name__ == "__main__":
    main()
