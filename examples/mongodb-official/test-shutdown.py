"""Build the locked WASI guest and exercise the driver shutdown race on Wasmd."""
import argparse
import json
import os
from pathlib import Path
import subprocess
import tempfile


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("wasmd", help="path to the Wasmd executable")
    parser.add_argument("--target", choices=["wasm32-wasip2", "wasm32-wasip3"], default="wasm32-wasip3")
    args = parser.parse_args()
    example = Path(__file__).resolve().parent
    target = os.environ.get("CARGO_TARGET_DIR", example / "target/shutdown")
    env = os.environ.copy()
    if args.target == "wasm32-wasip3":
        env.setdefault("RUSTUP_TOOLCHAIN", "stable")
    output = subprocess.check_output([
        os.environ.get("CARGO", "cargo"), "test", "--locked", "--release",
        "--manifest-path", example / "Cargo.toml", "--target-dir", target,
        "--target", args.target, "--test", "shutdown", "--no-run",
        "--message-format=json-render-diagnostics",
    ], text=True, env=env)
    guest, = (
        message["executable"] for message in map(json.loads, output.splitlines())
        if message["reason"] == "compiler-artifact" and message["target"]["name"] == "shutdown"
        and message["profile"]["test"] and message["executable"]
    )
    with Path(guest).open("rb") as wasm:
        if wasm.read(8) != b"\0asm\x0d\0\x01\0":
            raise SystemExit(f"Expected {args.target} to emit a WebAssembly component")
    with tempfile.TemporaryDirectory(prefix="wasmd-mongo-shutdown-") as config:
        subprocess.run(
            [args.wasmd, "run", "--timeout-ms", "60000", guest, "--", "--test-threads=1"],
            env={**os.environ, "WASMD_CONFIG": config}, timeout=120, check=True,
        )


if __name__ == "__main__":
    main()
