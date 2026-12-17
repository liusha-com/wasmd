"""Collect both builds in one process on one machine; never import a historic baseline."""
import argparse
import ctypes
import hashlib
import http.client
import json
import os
import platform
import queue
import re
import statistics
import subprocess
import threading
import time
import uuid
from pathlib import Path

from performance_gate import compare


def digest(path):
    return hashlib.sha256(Path(path).read_bytes()).hexdigest()


def validate_build(build, measurement):
    for field in ("toolchain", "harness_sha256", "probe_sha256", "cli_sha256", "lock_sha256"):
        if not build.get(field) or str(build[field]).strip() != str(measurement[field]).strip():
            raise ValueError(f"build identity mismatch: {field}")


def peak_rss(process):
    if sys_platform() == "Linux":
        status = Path(f"/proc/{process.pid}/status").read_text()
        return int(re.search(r"^VmHWM:\s+(\d+) kB$", status, re.M)[1]) * 1024
    if sys_platform() == "Windows":
        from ctypes import wintypes
        class Counters(ctypes.Structure):
            _fields_ = [("cb", wintypes.DWORD), ("faults", wintypes.DWORD)] + [
                (k, ctypes.c_size_t) for k in ("peak", "current", "paged_peak", "paged",
                                              "nonpaged_peak", "nonpaged", "pagefile", "pagefile_peak")]
        kernel = ctypes.WinDLL("kernel32", use_last_error=True)
        psapi = ctypes.WinDLL("psapi", use_last_error=True)
        kernel.OpenProcess.restype = wintypes.HANDLE
        kernel.OpenProcess.argtypes = [wintypes.DWORD, wintypes.BOOL, wintypes.DWORD]
        kernel.CloseHandle.argtypes = [wintypes.HANDLE]
        psapi.GetProcessMemoryInfo.argtypes = [wintypes.HANDLE, ctypes.POINTER(Counters), wintypes.DWORD]
        handle = kernel.OpenProcess(0x410, False, process.pid)
        if not handle: raise ctypes.WinError(ctypes.get_last_error())
        try:
            counters = Counters()
            counters.cb = ctypes.sizeof(counters)
            if not psapi.GetProcessMemoryInfo(handle, ctypes.byref(counters), counters.cb):
                raise ctypes.WinError(ctypes.get_last_error())
            return counters.peak
        finally:
            kernel.CloseHandle(handle)
    raise RuntimeError("RSS collection supports Linux and Windows; refusing missing RSS")


def sys_platform():
    return platform.system()


def line_queue(stream, transcript):
    lines = queue.Queue()
    def consume():
        with transcript.open("w", encoding="utf-8") as log:
            for line in stream:
                log.write(line)
                log.flush()
                lines.put(line)
        lines.put(None)
    thread = threading.Thread(target=consume, daemon=True)
    thread.start()
    return lines, thread


def popen(command, **kwargs):
    return subprocess.Popen([str(x) for x in command], text=True,
                            creationflags=subprocess.CREATE_NO_WINDOW if os.name == "nt" else 0, **kwargs)


def probe_sample(binary, out):
    with (out / "probe.stderr").open("w") as errors:
        process = popen([binary], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=errors)
        lines, reader = line_queue(process.stdout, out / "probe.stdout")
        try:
            line = lines.get(timeout=60)
            if line is None: raise RuntimeError("probe exited before producing metrics")
            result = json.loads(line)
            result["rss_bytes"] = peak_rss(process)
            process.stdin.write("done\n")
            process.stdin.flush()
            if process.wait(timeout=10) != 0: raise RuntimeError("probe failed")
            return result
        finally:
            if process.poll() is None: process.kill()
            process.wait()
            reader.join(timeout=5)
            process.stdin.close()
            process.stdout.close()


def http_sample(cli, fixture, out):
    data = out / "data"
    data.mkdir(exist_ok=True)
    process = popen([cli, "run", fixture, "-p", "127.0.0.1:0:8080", "-v", f"{data.resolve()}:/data",
                     "--lifecycle", "fresh", "--timeout-ms", "5000"],
                    stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
    lines, reader = line_queue(process.stderr, out / "http.stderr")
    connection = None
    try:
        deadline = time.monotonic() + 60
        while True:
            line = lines.get(timeout=max(0.01, deadline - time.monotonic()))
            if line is None: raise RuntimeError("HTTP server exited before readiness")
            match = re.search(r" on http://127\.0\.0\.1:(\d+) with WASI", line)
            if match: break
            if time.monotonic() >= deadline: raise TimeoutError("HTTP readiness")
        connection = http.client.HTTPConnection("127.0.0.1", int(match[1]), timeout=10)
        timings = []
        for index in range(40):
            start = time.perf_counter_ns()
            connection.request("POST", "/", body=b"m27")
            response = connection.getresponse()
            body = response.read()
            elapsed = time.perf_counter_ns() - start
            if response.status != 200 or body != b"m27":
                raise RuntimeError(f"HTTP contract mismatch: {response.status} {body!r}")
            if index >= 8: timings.append(elapsed)
        return {"http_ns": statistics.median(timings), "http_rss_bytes": peak_rss(process)}
    finally:
        if connection: connection.close()
        if process.poll() is None: process.kill()
        process.wait()
        reader.join(timeout=5)
        process.stderr.close()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for side in ("base", "head"):
        for field in ("probe", "cli", "lock"):
            parser.add_argument(f"--{side}-{field}", type=Path, required=True)
        parser.add_argument(f"--{side}-source", required=True)
        parser.add_argument(f"--{side}-build-info", type=Path, required=True)
    parser.add_argument("--harness", type=Path, required=True)
    parser.add_argument("--fixture", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--pairs", type=int, default=21, choices=range(15, 102))
    args = parser.parse_args()
    args.output.mkdir(parents=True, exist_ok=False)
    toolchain = subprocess.check_output(["rustc", "-vV"], text=True).strip()
    identity = {"session": str(uuid.uuid4()), "machine": platform.node(), "platform": platform.platform(),
                "cpu": platform.processor() or platform.machine(), "toolchain": toolchain,
                "harness_sha256": digest(args.harness), "workload_sha256": digest(args.fixture),
                "configuration": "release/default/interpreter;fresh-http;1-client;40-requests;8-warmups",
                "protocol": "m27-v2;paired-alternating;process-high-water-rss;instantiate-2000-warmup-20000-timed"}
    report = {"schema": 1, "pairs": [], "started_unix": time.time()}
    try:
        for side in ("base", "head"):
            report[side] = dict(identity, probe_sha256=digest(getattr(args, f"{side}_probe")),
                                cli_sha256=digest(getattr(args, f"{side}_cli")),
                                lock_sha256=digest(getattr(args, f"{side}_lock")),
                                source=getattr(args, f"{side}_source"))
            build_path = getattr(args, f"{side}_build_info")
            build = json.loads(build_path.read_text(encoding="utf-8"))
            validate_build(build, report[side])
            report[side]["build_info_sha256"] = digest(build_path)
        for index in range(args.pairs):
            pair = {"index": index, "order": ["base", "head"] if index % 2 == 0 else ["head", "base"]}
            for side in pair["order"]:
                out = args.output / f"{index:03}-{side}"
                out.mkdir()
                pair[side] = probe_sample(getattr(args, f"{side}_probe").resolve(), out)
                pair[side].update(http_sample(getattr(args, f"{side}_cli").resolve(), args.fixture.resolve(), out))
            report["pairs"].append(pair)
            (args.output / "samples.json").write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
            print(f"pair {index + 1}/{args.pairs} collected", flush=True)
        for side in ("base", "head"):
            for field in ("probe", "cli", "lock"):
                if digest(getattr(args, f"{side}_{field}")) != report[side][f"{field}_sha256"]:
                    raise RuntimeError(f"{side} {field} changed during measurement")
        if digest(args.harness) != identity["harness_sha256"] or digest(args.fixture) != identity["workload_sha256"]:
            raise RuntimeError("measurement workload changed")
        result = compare(report)
    except Exception as error:
        result = {"status": "invalid", "error": str(error)}
        (args.output / "samples.json").write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    (args.output / "comparison.json").write_text(json.dumps(result, indent=2) + "\n", encoding="utf-8")
    rows = ["| Metric | Base median | Head median | Paired ratio | Status |", "| --- | ---: | ---: | ---: | --- |"]
    for metric, value in result.get("metrics", {}).items():
        rows.append(f"| {metric} | {value['base_median']:.2f} | {value['head_median']:.2f} | {value['paired_median_ratio']:.3f} | {value['status']} |")
    (args.output / "summary.md").write_text(f"M27: **{result['status']}**\n\n" + "\n".join(rows) + "\n", encoding="utf-8")
    print(json.dumps(result, indent=2))
    return {"pass": 0, "regression": 1, "inconclusive": 2, "invalid": 3}[result["status"]]


if __name__ == "__main__": raise SystemExit(main())
