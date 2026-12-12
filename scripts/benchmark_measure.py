"""Measure child processes and HTTP requests, and record benchmark provenance."""
import concurrent.futures
import datetime
import hashlib
import http.client
import json
import math
import os
import platform
import re
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path
from urllib.parse import urlsplit


ROOT = Path(__file__).resolve().parent.parent


def digest(path):
    result = hashlib.sha256()
    with Path(path).open("rb") as source:
        for chunk in iter(lambda: source.read(1024 * 1024), b""):
            result.update(chunk)
    return result.hexdigest()


def save(path, data):
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(data, indent=2) + "\n", encoding="utf-8")


def core(release, output, json_output, startup, *counts):
    release = Path(release)
    startup = int(startup)
    samples = []
    for _ in range(startup):
        begin = time.perf_counter()
        subprocess.run([release / "wasmd", "--version"], stdout=subprocess.DEVNULL, check=True)
        samples.append((time.perf_counter() - begin) * 1000)
    raw = Path(json_output)
    raw.parent.mkdir(parents=True, exist_ok=True)
    log = ROOT / "target/m11-benchmark.stderr.log"
    log.parent.mkdir(parents=True, exist_ok=True)
    with raw.open("wb") as out, log.open("wb") as errors:
        child = subprocess.Popen([release / "wasmd-bench", *counts], stdout=out, stderr=errors)
        _, status, usage = os.wait4(child.pid, 0)
        child.returncode = os.waitstatus_to_exitcode(status)
        if child.returncode:
            raise RuntimeError(f"Benchmark exited with {child.returncode}. See {log}")
    rss = usage.ru_maxrss * (1 if sys.platform == "darwin" else 1024)
    data = json.loads(raw.read_text())
    prelink = data["preinstantiation"]
    lines = [
        "# Wasmd M11 performance baseline", "", "- Build: release, LTO=thin, codegen-units=1",
        f"- Host: {platform.platform()}, {platform.machine()}",
        f"- Startup median ({startup} processes): {sorted(samples)[startup // 2]:.3f} ms",
    ]
    for label, key, units in (
        ("WAT compile", "wat_compile_ns_per_op", "ns/op"),
        ("Wasm compile+validate", "wasm_compile_ns_per_op", "ns/op"),
        ("Portable cache load+validate", "cache_load_ns_per_op", "ns/op"),
        ("Instantiate", "instantiate_ns_per_op", "ns/op"), ("Invoke", "invoke_ns_per_op", "ns/op"),
        ("Invoke throughput", "invoke_per_second", "ops/s"),
        ("Async dispatch", "async_dispatch_ns_per_op", "ns/op"),
        ("Async dispatch throughput", "async_dispatch_per_second", "ops/s"),
        ("Compact interpreter", "interpreter_ns_per_instruction", "ns/instruction"),
        ("Compact interpreter throughput", "interpreter_instructions_per_second", "instructions/s"),
    ):
        lines.append(f"- {label}: {data[key]} {units}")
    lines += [
        f"- Benchmark peak RSS: {rss} bytes",
        f"- Prelink ({prelink['imports']} imports): {prelink['prelink_ns_per_op']} ns/op",
        f"- Ordinary instantiate (same imported module): {prelink['ordinary_instantiate_ns_per_op']} ns/op",
        f"- Prelinked instantiate (same imported module): {prelink['prelinked_instantiate_ns_per_op']} ns/op",
        "Iterations: " + ", ".join(f"{k}={v}" for k, v in zip(
            ("compile", "instantiate", "invoke", "async-dispatch", "interpreter"), counts)) + ".",
        f"Raw JSON: `{json_output}`.",
    ]
    report = "\n".join(lines) + "\n"
    path = Path(output)
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(report, encoding="utf-8")
    print(report, end="")


def server_url(process, log):
    deadline = time.monotonic() + 60
    while time.monotonic() < deadline:
        text = log.read_text(errors="replace")
        if process.poll() is not None:
            raise RuntimeError(f"Server exited: {text}")
        match = re.search(r" on (http://\S+) with WASI", text)
        if match:
            return match.group(1)
        time.sleep(.05)
    raise RuntimeError(f"Server readiness deadline exceeded: {log}")


def last_metrics(log, count):
    deadline = time.monotonic() + 5
    while time.monotonic() < deadline:
        lines = [s for s in log.read_text(errors="replace").splitlines() if s.startswith("{") and s.endswith("}")]
        if len(lines) >= count:
            return json.loads(lines[-1])
        time.sleep(.02)
    raise RuntimeError(f"Lifecycle log completion deadline exceeded: {log}")


def http_samples(url, count, iterations, expected):
    address = urlsplit(url)
    local = threading.local()
    clients = []

    def fetch():
        if not hasattr(local, "client"):
            local.client = http.client.HTTPConnection(address.hostname, address.port, timeout=190)
            clients.append(local.client)
        client = local.client
        start = time.perf_counter()
        client.request("GET", address.path + ("?" + address.query if address.query else ""))
        response = client.getresponse()
        body = response.read()
        elapsed = (time.perf_counter() - start) * 1000
        checksum = hashlib.sha256(body).hexdigest()
        if response.status != 200 or (expected is not None and checksum != expected):
            raise RuntimeError(f"HTTP status/body mismatch at {url}: {response.status}, {checksum}")
        return elapsed, len(body), checksum

    try:
        with concurrent.futures.ThreadPoolExecutor(max_workers=count) as pool:
            cold, size, expected = pool.submit(fetch).result()
            samples = []
            begin = time.perf_counter()
            for _ in range(iterations):
                batch = [pool.submit(fetch) for _ in range(count)]
                samples.extend(task.result()[0] for task in batch)
            elapsed = time.perf_counter() - begin
    finally:
        for client in clients:
            client.close()
    samples.sort()
    return dict(warm_requests=len(samples), cold_request_ms=cold, response_bytes=size,
                response_sha256=expected, requests_per_second=len(samples) / elapsed,
                **{f"p{p}_ms": samples[math.ceil(len(samples) * p / 100) - 1] for p in (50, 95, 99)})


def serve(module, wasmd, report, iterations, request_path, label, *workers):
    module, wasmd = Path(module).resolve(strict=True), Path(wasmd).resolve(strict=True)
    target = ROOT / "target"
    target.mkdir(exist_ok=True)
    logs = Path(tempfile.mkdtemp(prefix="m20-5-http-", dir=target))
    results = []
    expected = None
    for count in map(int, workers):
        for policy in ("fresh", "pool", "snapshot"):
            prefix = logs / f"{policy}-{count}"
            log = prefix.with_suffix(".stderr.log")
            data = Path(str(prefix) + "-data")
            data.mkdir(exist_ok=True)
            cmd = [wasmd, "run", module, "-p", "127.0.0.1:0:8080", "-v", f"{data}:/data",
                   "--lifecycle", policy, "--workers", str(count), "--queue-capacity", "1024",
                   "--lifecycle-metrics", "on", "--fuel", "2000000000", "--timeout-ms", "180000"]
            if policy != "fresh":
                cmd += ["--pool-max-bytes", str(count * 2**30)]
            with log.open("wb") as err, prefix.with_suffix(".stdout.log").open("wb") as out:
                proc = subprocess.Popen(cmd, stderr=err, stdout=out)
                try:
                    measurements = http_samples(server_url(proc, log) + request_path, count,
                                                int(iterations), expected)
                    expected = measurements["response_sha256"]
                    metrics = last_metrics(log, measurements["warm_requests"] + 1)
                    results.append(dict(policy=policy, workers=count, **measurements, last_observed_metrics=metrics))
                finally:
                    if proc.poll() is None:
                        proc.kill()
                    proc.wait()
    save(report, dict(schema_version=1, module=str(module), module_sha256=digest(module).upper(),
                      wasmd=str(wasmd), wasmd_sha256=digest(wasmd).upper(), request_path=request_path,
                      build_label=label, logs=str(logs), measurements=results,
                      notes="Loopback HTTP with isolated data per process. Compilation is excluded from "
                            "cold request timings. Warm requests use closed-loop batches. Logs and data "
                            "are retained under target. All requests must return the same body."))
    print(f"HTTP lifecycle report: {report}")


def cli_artifact(log):
    found = []
    for line in Path(log).read_text(encoding="utf-8").splitlines():
        if line.startswith("{"):
            record = json.loads(line)
            if (record.get("reason") == "compiler-artifact" and record["target"]["name"] == "wasmd"
                    and record["profile"]["test"] and record.get("executable")):
                found.append(record["executable"])
    if len(found) != 1:
        raise ValueError(f"Expected one exact CLI test executable from Cargo, got {len(found)}")
    print(found[0])


def provenance(kind, directory, runs, runner, *args):
    sources = [Path(name) for name in ("Cargo.toml", "Cargo.lock", "scripts/benchmark-common.sh",
               "scripts/benchmark_measure.py", "scripts/benchmark_reports.py",
               f"scripts/benchmark-{kind}.sh", f"scripts/check-{kind}-benchmark.sh")]
    for pattern in ("*.rs", "Cargo.toml"):
        sources.extend(Path("crates").rglob(pattern))
    cpu = platform.processor() or platform.machine()
    cpuinfo = Path("/proc/cpuinfo")
    if cpuinfo.exists():
        model = re.search(r"^model name\s*:\s*(.+)$", cpuinfo.read_text(), re.M)
        if model:
            cpu = model.group(1)
    data = dict(captured_utc=datetime.datetime.now(datetime.timezone.utc).isoformat(), cpu=cpu,
                runs=int(runs), sources=[dict(path=p.as_posix(), sha256=digest(p)) for p in sorted(sources)])
    if kind == "gc":
        data.update(samples=int(args[0]), objects=int(args[1]))
    else:
        data.update(rustc=subprocess.check_output(["rustc", "-vV"], text=True).strip(),
                    git_head=subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip(),
                    git_status=subprocess.check_output(["git", "status", "--porcelain"], text=True).rstrip())
    if kind == "diagnostics":
        fixture, cli, cli_test = args
        data.update(samples=30, iterations=100, fixture_sha256=digest(fixture), binaries=[
            dict(name=p.name, bytes=p.stat().st_size, sha256=digest(p)) for p in map(Path, (runner, cli, cli_test))])
    else:
        data["binary_sha256"] = digest(runner)
    save(Path(directory) / "provenance.json", data)


def verify_sources(path):
    for source in json.loads(Path(path).read_text())["sources"]:
        if digest(source["path"]) != source["sha256"]:
            raise ValueError(f"Source changed during measurement: {source['path']}")


if __name__ == "__main__":
    commands = {"core": core, "serve": serve, "provenance": provenance,
                "verify-sources": verify_sources, "cli-artifact": cli_artifact}
    try:
        commands[sys.argv[1]](*sys.argv[2:])
    except (OSError, ValueError, RuntimeError, subprocess.SubprocessError) as e:
        sys.exit(str(e))
