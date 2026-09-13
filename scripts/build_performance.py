"""Build a source checkout with the fixed candidate probe; retains the original lock."""
import argparse
import hashlib
import json
import os
import shutil
import subprocess
from pathlib import Path


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--source", required=True, type=Path)
    parser.add_argument("--harness", required=True, type=Path)
    parser.add_argument("--output", required=True, type=Path)
    args = parser.parse_args()
    source, output = args.source.resolve(), args.output.resolve()
    if source == output or source in output.parents:
        raise ValueError("output must be outside source checkout")
    output.mkdir(parents=True, exist_ok=False)
    # Use a disposable source copy, including local modifications when requested.
    checkout = output / "source"
    shutil.copytree(source, checkout, ignore=shutil.ignore_patterns(".git", "target", "__pycache__"))
    bench = checkout / "crates/wasmd-bench"
    shutil.copyfile(args.harness, bench / "src/governance_probe.rs")
    manifest = bench / "Cargo.toml"
    content = manifest.read_text(encoding="utf-8")
    if 'name = "wasmd-governance-probe"' not in content:
        content += '\n[[bin]]\nname = "wasmd-governance-probe"\npath = "src/governance_probe.rs"\n'
        manifest.write_text(content, encoding="utf-8")
    lock = (checkout / "Cargo.lock").read_bytes()
    env = dict(os.environ, CARGO_TARGET_DIR=str(output / "target"))
    command = ["cargo", "build", "--locked", "--release", "-j", "2", "-p", "wasmd-bench",
               "--bin", "wasmd-governance-probe", "-p", "wasmd-cli", "--bin", "wasmd"]
    with (output / "build.log").open("w") as log:
        subprocess.run(command, cwd=checkout, env=env, stdout=log, stderr=subprocess.STDOUT, check=True)
    if lock != (checkout / "Cargo.lock").read_bytes(): raise ValueError("build changed lock")
    (output / "build.json").write_text(json.dumps({
        "source": str(source), "command": command,
        "toolchain": subprocess.check_output(["rustc", "-vV"], cwd=checkout, env=env, text=True),
        "harness_sha256": hashlib.sha256(args.harness.read_bytes()).hexdigest(),
        "probe_sha256": hashlib.sha256((output / "target/release" / ("wasmd-governance-probe.exe" if os.name == "nt" else "wasmd-governance-probe")).read_bytes()).hexdigest(),
        "cli_sha256": hashlib.sha256((output / "target/release" / ("wasmd.exe" if os.name == "nt" else "wasmd")).read_bytes()).hexdigest(),
        "lock_sha256": hashlib.sha256(lock).hexdigest()}, indent=2) + "\n", encoding="utf-8")


if __name__ == "__main__": main()
