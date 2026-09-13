"""Minimize the pinned Windows WAMR OOB difference, without WASI imports."""
import argparse
import hashlib
import json
import subprocess
from pathlib import Path


CASES = {
    "oob-drop": ("i32.const 65535 i32.load drop", "", True),
    "oob-return": ("i32.const 65535 i32.load", "(result i32)", True),
    "inbounds-drop": ("i32.const 65532 i32.load drop", "", False),
    "oob-store": ("i32.const 65535 i32.const 42 i32.store", "", True),
}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--encoder", type=Path, required=True)
    parser.add_argument("--wamr", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    args.output.mkdir(parents=True, exist_ok=False)
    report = {"wamr_sha256": hashlib.sha256(args.wamr.read_bytes()).hexdigest(), "cases": []}
    for name, (body, result_type, expected_trap) in CASES.items():
        wat = args.output / f"{name}.wat"
        wasm = wat.with_suffix(".wasm")
        wat.write_text(f'(module (memory 1 1) (func (export "run") {result_type} {body}))\n', encoding="utf-8")
        subprocess.run([str(args.encoder.resolve()), "encode", str(wat), str(wasm)], check=True)
        for mode in ("default", "interp", "llvm-jit"):
            command = [str(args.wamr.resolve())] + ([] if mode == "default" else [f"--{mode}"])
            command += ["-f", "run", str(wasm.resolve())]
            run = subprocess.run(command, capture_output=True, text=True, timeout=30, check=False)
            trapped = 0 < run.returncode <= 255 and "out of bounds memory access" in (run.stdout + run.stderr).lower()
            matches = trapped if expected_trap else run.returncode == 0
            report["cases"].append({"name": name, "mode": mode, "expected_trap": expected_trap,
                                    "command": command, "wasm_sha256": hashlib.sha256(wasm.read_bytes()).hexdigest(),
                                    "exit_code": run.returncode, "stdout": run.stdout, "stderr": run.stderr,
                                    "status": "match" if matches else "difference"})
    (args.output / "report.json").write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    for item in report["cases"]:
        print(f"{item['name']} {item['mode']}: {item['status']} (exit {item['exit_code']})")
    return int(any(item["status"] == "difference" for item in report["cases"]))


if __name__ == "__main__":
    raise SystemExit(main())
