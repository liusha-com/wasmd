"""Run identical self-checking Wasm bytes on four engines; no speed ranking."""
import argparse
import hashlib
import json
import os
import re
import subprocess
from pathlib import Path

TEMPLATE = r'''(module
 (import "wasi_snapshot_preview1" "fd_write" (func $write (param i32 i32 i32 i32) (result i32)))
 (memory (export "memory") 1 1)
 (data (i32.const 128) "OK\0a")
 (func $assert (param i32) local.get 0 i32.eqz if unreachable end)
 {extra}
 (func (export "_start") {body}
  i32.const 0 i32.const 128 i32.store
  i32.const 4 i32.const 3 i32.store
  i32.const 1 i32.const 0 i32.const 1 i32.const 8 call $write i32.eqz call $assert))'''


def matches(case, code, stdout, stderr):
    if case["expect"] == "ok":
        return code == 0 and stdout.replace(b"\r\n", b"\n") == b"OK\n"
    # Process errors, timeout, unsupported proposal or CLI usage are not guest traps.
    diagnostics = (stdout + stderr).decode("utf-8", errors="replace").lower()
    # Popen executes directly: Unix signals are negative, not shell's 128+signal.
    # Wasmtime intentionally exits 134 for guest traps on Unix. Windows native
    # exception statuses exceed the portable 8-bit exit-code range.
    return (0 < code <= 255 and stdout.replace(b"\r\n", b"\n") != b"OK\n"
            and re.search(case["pattern"], diagnostics) is not None)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--vectors", required=True, type=Path)
    parser.add_argument("--encoder", required=True, type=Path)
    parser.add_argument("--output", required=True, type=Path)
    parser.add_argument("--tools", type=Path)
    parser.add_argument("--wamr-mode", choices=("default", "interp", "llvm-jit"), default="default")
    for engine in ("wasmd", "wasmtime", "wamr", "wasmer"):
        parser.add_argument(f"--{engine}", required=engine == "wasmd", type=Path)
    args = parser.parse_args()
    if args.tools:
        for engine, path in json.loads(args.tools.read_text(encoding="utf-8")).items():
            if engine not in ("wasmtime", "wamr", "wasmer"): raise ValueError("unknown engine")
            setattr(args, engine, Path(path))
    if not all(getattr(args, e) for e in ("wasmtime", "wamr", "wasmer")):
        parser.error("all three reference engines are required")
    args.output.mkdir(parents=True, exist_ok=False)
    vectors = json.loads(args.vectors.read_text(encoding="utf-8"))
    if vectors["schema"] != 1 or not vectors["cases"]: raise ValueError("invalid vectors")
    if len({case["id"] for case in vectors["cases"]}) != len(vectors["cases"]):
        raise ValueError("duplicate vector id")
    report = {"schema": 1, "vectors_sha256": hashlib.sha256(args.vectors.read_bytes()).hexdigest(),
              "engines": {}, "results": []}
    flags = {"wasmd": ["run"], "wasmtime": ["run"], "wamr": [], "wasmer": ["run"]}
    if args.wamr_mode != "default": flags["wamr"] = ["--" + args.wamr_mode]
    report["wamr_mode"] = args.wamr_mode
    for engine in flags:
        path = getattr(args, engine).resolve(strict=True)
        version = subprocess.run([str(path), "--version"], capture_output=True, timeout=15)
        report["engines"][engine] = {"path": str(path), "sha256": hashlib.sha256(path.read_bytes()).hexdigest(),
                                     "version": (version.stdout + version.stderr).decode(errors="replace").strip()}
    for case in vectors["cases"]:
        if not re.fullmatch(r"[a-z0-9-]+", case["id"]): raise ValueError("invalid vector name")
        wat = args.output / (case["id"] + ".wat")
        wasm = args.output / (case["id"] + ".wasm")
        wat.write_text(TEMPLATE.format(extra=case.get("extra", ""), body=case["body"]), encoding="utf-8")
        subprocess.run([str(args.encoder.resolve()), "encode", str(wat), str(wasm)], check=True, timeout=30)
        for engine, prefix in flags.items():
            command = [str(getattr(args, engine).resolve()), *prefix, str(wasm.resolve())]
            try:
                result = subprocess.run(command, capture_output=True, timeout=15,
                                        creationflags=subprocess.CREATE_NO_WINDOW if os.name == "nt" else 0)
                passed = matches(case, result.returncode, result.stdout, result.stderr)
                row = {"case": case["id"], "engine": engine, "command": command, "exit": result.returncode,
                       "stdout": result.stdout.decode(errors="replace"), "stderr": result.stderr.decode(errors="replace"),
                       "status": "match" if passed else "difference"}
            except subprocess.TimeoutExpired:
                row = {"case": case["id"], "engine": engine, "status": "timeout"}
            row["wasm_sha256"] = hashlib.sha256(wasm.read_bytes()).hexdigest()
            report["results"].append(row)
            print(f"{engine}/{case['id']}: {row['status']}", flush=True)
            (args.output / "report.json").write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    report["status"] = "match" if all(x["status"] == "match" for x in report["results"]) else "difference"
    (args.output / "report.json").write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    return 0 if report["status"] == "match" else 1


if __name__ == "__main__": raise SystemExit(main())
