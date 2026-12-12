#!/usr/bin/env python3
"""Build pinned Rust components and compare Wasmd and Wasmtime on identical inputs."""
import argparse
import hashlib
import http.client
import json
import os
from pathlib import Path
import platform
import shutil
import socket
import subprocess
import time

ROOT = Path(__file__).resolve().parent.parent
APP = ROOT / "examples/interop/m28-6"


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def executable_path(value):
    resolved = shutil.which(value)
    if resolved is None:
        raise argparse.ArgumentTypeError(f"cannot find executable: {value}")
    return Path(resolved).resolve()


def platform_tools(pins):
    system = platform.system().lower()
    machine = platform.machine().lower()
    key = "windows" if os.name == "nt" and machine in ("x86_64", "amd64") else f"{system}-{machine}"
    if key not in pins:
        raise ValueError(f"no reviewed tool pins for {key}")
    return pins[key]


def save_json(path, value):
    path.write_bytes((json.dumps(value, indent=2, ensure_ascii=False) + "\n").encode())


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--wasmd", type=executable_path, required=True)
    parser.add_argument("--wasmtime", type=executable_path, required=True)
    parser.add_argument("--wasm-tools", type=executable_path, required=True)
    parser.add_argument("--toolchain", default="stable", help="must match the exact Rust pin")
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    flags = getattr(subprocess, "CREATE_NO_WINDOW", 0)
    out = args.output.resolve()
    out.mkdir(parents=True, exist_ok=False)
    pins = json.loads((APP / "toolchain.json").read_text())
    tools_for_host = platform_tools(pins)
    report = {"schema": 1, "status": "running", "pins": pins, "runs": [], "http": [], "artifacts": {}}
    binaries = {key: getattr(args, key) for key in ("wasmd", "wasmtime", "wasm_tools")}
    report["binaries"] = {k: {"path": str(v), "sha256": sha(v)} for k, v in binaries.items()}

    def run(name, command, success=True, timeout=180):
        command = list(map(str, command))
        result = subprocess.run(command, cwd=ROOT, capture_output=True, timeout=timeout,
                                creationflags=flags)
        (out / (name + ".stdout")).write_bytes(result.stdout)
        (out / (name + ".stderr")).write_bytes(result.stderr)
        report["runs"].append({"name": name, "command": command, "exit": result.returncode,
                               "expected_success": success})
        if (result.returncode == 0) != success:
            raise RuntimeError(f"{name}: unexpected exit {result.returncode}: {result.stderr.decode(errors='replace')}")
        if not success and b"unreachable" not in result.stderr:
            raise RuntimeError(f"{name}: expected guest assertion trap, not another failure")
        return result.stdout

    try:
        for name, pin in tools_for_host.items():
            if sha(binaries[name]) != pin["sha256"]:
                raise ValueError(f"{name}: binary hash mismatch")
            version = run(name + "-version", [binaries[name], "--version"]).decode().strip()
            if version != pin["version"]:
                raise ValueError(f"{name}: version mismatch")
        rust = run("rust", ["rustup", "run", args.toolchain, "rustc", "-Vv"]).decode()
        if f"release: {pins['rust_release']}\n" not in rust or pins["rust_commit"] not in rust:
            raise ValueError("Rust compiler identity mismatch")
        run("cargo-version", ["cargo", "+" + args.toolchain, "-V"])
        # Reuse the audited, original stable WIT snapshots rather than a registry resolution.
        for crate in ("command", "http", "composed"):
            for source in (ROOT / "crates/wasmd-wasi-02/wit/0.3.1").glob("*.wit"):
                dest = APP / crate / "wit/deps" / source.stem / "package.wit"
                dest.parent.mkdir(parents=True, exist_ok=True)
                dest.write_bytes(source.read_bytes())
        run("build", ["cargo", "+" + args.toolchain, "build", "--manifest-path", APP / "Cargo.toml",
                      "--target-dir", APP / "target", "--target", "wasm32-wasip2",
                      "--release", "--locked", "-j", "1"], timeout=600)
        target = APP / "target/wasm32-wasip2/release"
        for name in ("command", "http", "counter", "composed"):
            shutil.copyfile(target / f"m28_{name}.wasm", out / f"{name}.wasm")
        tools = binaries["wasm_tools"]
        run("compose", [tools, "compose", target / "m28_composed.wasm", "-c", APP / "compose.yml",
                        "-o", out / "multi-instance.wasm"])
        # Negative oracle: deliberately bind both imports to the same counter instance.
        bad_config = (APP / "compose.yml").read_text().replace(
            "target/wasm32-wasip2/release/m28_counter.wasm", (target / "m28_counter.wasm").as_posix()
        ).replace("instance: right", "instance: left")
        (out / "miswired.yml").write_bytes(bad_config.encode())
        run("compose-miswired", [tools, "compose", target / "m28_composed.wasm", "-c", out / "miswired.yml",
                                 "-o", out / "miswired.wasm"])
        for artifact in sorted(out.glob("*.wasm")):
            name = artifact.stem
            report["artifacts"][artifact.name] = {"sha256": sha(artifact), "bytes": artifact.stat().st_size}
            run(name + "-wit", [tools, "component", "wit", artifact])
            run(name + "-inspect", [binaries["wasmd"], "inspect", artifact, "--json"])
            run(name + "-validate", [tools, "validate", artifact, "--features", "all"])
        expected = {"command": b"M28.6 Rust command: arguments verified\n",
                    "multi-instance": b"M28.6 Rust composition: left=1,2,3 right=1,2\n"}
        for runtime in ("wasmtime", "wasmd"):
            def invocation(artifact, tail=()):
                if runtime == "wasmtime":
                    return [binaries[runtime], "run", "-Sp3", "-Wcomponent-model-async=y",
                            out / (artifact + ".wasm"), *tail]
                return [binaries[runtime], "run", out / (artifact + ".wasm"), "--timeout-ms", "10000",
                        "--", *tail]
            for artifact, output in expected.items():
                tail = ["m28-check"] if artifact == "command" else []
                actual = run(runtime + "-" + artifact, invocation(artifact, tail), timeout=30)
                if actual.replace(b"\r\n", b"\n") != output:
                    raise ValueError(f"{runtime}/{artifact}: stdout mismatch")
            run(runtime + "-missing-argument", invocation("command"), success=False, timeout=30)
            run(runtime + "-miswired", invocation("miswired"), success=False, timeout=30)
            with socket.socket() as sock:
                sock.bind(("127.0.0.1", 0))
                port = sock.getsockname()[1]
            address = f"127.0.0.1:{port}"
            (out / "data").mkdir(exist_ok=True)
            command = ([binaries[runtime], "serve", "-Sp3", "-Scli", "-Wcomponent-model-async=y",
                        "--addr", address, out / "http.wasm"] if runtime == "wasmtime" else
                       [binaries[runtime], "run", out / "http.wasm", "-p", f"{address}:8080",
                        "-v", f"{out / 'data'}:/data"])
            report["runs"].append({"name": runtime + "-serve", "command": list(map(str, command))})
            with (out / (runtime + "-serve.log")).open("wb") as log:
                proc = subprocess.Popen(list(map(str, command)), stdout=log, stderr=log, cwd=ROOT,
                                        creationflags=flags)
                try:
                    deadline = time.monotonic() + 30
                    while True:
                        if proc.poll() is not None:
                            raise RuntimeError(f"{runtime}: server exited {proc.returncode}")
                        try:
                            with socket.create_connection(("127.0.0.1", port), timeout=.2):
                                break
                        except OSError:
                            if time.monotonic() > deadline:
                                raise TimeoutError(f"{runtime}: server readiness")
                            time.sleep(.1)
                    for index, body in enumerate((b"M28.6 Rust HTTP echo\n", b"", bytes(range(256)) * 256)):
                        client = http.client.HTTPConnection("127.0.0.1", port, timeout=30)
                        try:
                            client.request("POST", "/m28?case=echo", body=body)
                            response = client.getresponse()
                            actual = response.read()
                            (out / f"{runtime}-http-{index}.body").write_bytes(actual)
                            report["http"].append({"runtime": runtime, "case": index, "status": response.status,
                                                   "headers": response.getheaders(), "request_bytes": len(body),
                                                   "response_bytes": len(actual),
                                                   "body_sha256": hashlib.sha256(actual).hexdigest()})
                            if response.status != 202 or response.getheader("X-M28-Rust") != "0.3.1" or actual != body:
                                raise ValueError(f"{runtime}: HTTP case {index} mismatch")
                        finally:
                            client.close()
                finally:
                    proc.terminate()
                    proc.wait(timeout=10)
        sources = [p for p in APP.rglob("*") if p.is_file() and "target" not in p.relative_to(APP).parts]
        for source in sources:
            dest = out / "source" / source.relative_to(APP)
            dest.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(source, dest)
        report["sources"] = {p.relative_to(APP).as_posix(): sha(p) for p in sources}
        shutil.copyfile(__file__, out / "interop_031.py")
        report["status"] = "passed"
    except Exception as error:
        report["status"] = "failed"
        report["error"] = str(error)
        raise
    finally:
        save_json(out / "report.json", report)
    print(f"M28.6 interop passed: {out}")


if __name__ == "__main__":
    main()
