"""Feed valid and individually corrupted reports through the public Bash gates."""
import copy
import json
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

from benchmark_reports import load

SCRIPTS = Path(__file__).resolve().parent
COMMON = ("wrong-profile", "missing-cell", "duplicate-cell", "missing-sample")
CASES = {
    "gc": (*COMMON, "changed-work", "leaked-charge"),
    "diagnostics": (*COMMON, "changed-work", "wrong-percentile", "negative-time", "native-coverage",
                    "cli-oversize", "cli-duplicate"),
    "observer": ("wrong-profile", "duplicate-cell", "missing-sample", "negative-percentile",
                 "negative-time", "attempted", "unknown-mode", "iterations", "native-coverage",
                 "nonnumeric-percentile"),
}


def mutate(kind, case, report, cli):
    cells = report["measurements"]
    first = cells[0]
    if case == "wrong-profile":
        report["profile"] = "debug"
    elif case == "missing-cell":
        cells.pop()
    elif case == "duplicate-cell":
        cells[1] = first
    elif case == "missing-sample":
        first["samples" if kind == "gc" else "elapsed_ns"] = []
    elif case == "changed-work" and kind == "gc":
        first["samples"][0]["work"]["allocated"] += 1
    elif case == "changed-work":
        first["expected"] += 1
    elif case == "leaked-charge":
        first["samples"][0]["work"]["final_live_bytes"] = 1
    elif case == "wrong-percentile":
        first["p50_ns"] += 100
    elif case == "negative-time":
        first["elapsed_ns"][0] = -1
    elif case == "native-coverage":
        first["native_functions"] = 1
    elif case == "cli-oversize":
        cli["measurements"][0]["encoded_bytes"] = 65537
    elif case == "cli-duplicate":
        cli["measurements"][1] = cli["measurements"][0]
    elif case == "negative-percentile":
        first["p50_ns"] = -1
    elif case == "attempted":
        first["attempted"] += 1
    elif case == "unknown-mode":
        first["mode"] = "unknown"
    elif case == "iterations":
        first["iterations"] = 2
    elif case == "nonnumeric-percentile":
        first["p50_ns"] = "12"
    else:
        raise ValueError(f"Unknown mutation {case}")


def exercise(kind, directory, scratch):
    report = load(directory / "interpreter-1.json")
    cli = load(directory / "cli-1.json") if kind == "diagnostics" else None
    names = ["interpreter-1.json", "cranelift-1.json"]
    if cli is not None:
        names.append("cli-1.json")
    for name in names:
        shutil.copyfile(directory / name, scratch / name)
    check = ["bash", str(SCRIPTS / f"check-{kind}-benchmark.sh"), "--directory", str(scratch), "-Runs", "1"]
    if kind == "gc":
        check += ["-Samples", str(report["samples"]), "--objects", str(report["objects"])]
    subprocess.run(check, check=True)
    for case in CASES[kind]:
        bad, bad_cli = copy.deepcopy(report), copy.deepcopy(cli)
        mutate(kind, case, bad, bad_cli)
        (scratch / "interpreter-1.json").write_text(json.dumps(bad), encoding="utf-8")
        if bad_cli is not None:
            (scratch / "cli-1.json").write_text(json.dumps(bad_cli), encoding="utf-8")
        if subprocess.run(check, capture_output=True).returncode == 0:
            sys.exit(f"Checker accepted invalid report: {case}")
        print(f"{case} rejected as expected")
    print(f"{len(CASES[kind])} negative checks and valid evidence passed.")


if __name__ == "__main__":
    kind, directory = sys.argv[1:]
    if kind == "observer":
        with tempfile.TemporaryDirectory(prefix="wasmd-observer-checker-") as scratch:
            exercise(kind, Path(directory), Path(scratch))
    else:
        target = SCRIPTS.parent / "target"
        target.mkdir(exist_ok=True)
        scratch = Path(tempfile.mkdtemp(prefix=f"{kind}-checker-negative-", dir=target))
        exercise(kind, Path(directory), scratch)
        print(f"Isolated fixtures retained at {scratch}")
