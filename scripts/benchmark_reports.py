"""Validation and tabular output for the Bash benchmark gates."""
import csv
import json
import math
import sys
from pathlib import Path


BACKENDS = ("interpreter", "cranelift")
PERCENTILES = (50, 95, 99)


def require(condition, message):
    if not condition:
        raise ValueError(message)


def load(path):
    with Path(path).open(encoding="utf-8-sig") as source:
        return json.load(source)


def number(value, maximum=math.inf):
    require(type(value) in (int, float) and math.isfinite(value) and 0 <= value <= maximum,
            f"Invalid measurement: {value!r}")
    return value


def quantiles(cell, iterations, tolerance=None, maximum=math.inf):
    raw = cell["elapsed_ns"]
    require(len(raw) == 30 and cell["iterations"] == iterations, "Invalid sample count or iterations")
    times = sorted(number(value, maximum) for value in raw)
    require(all(t == int(t) for t in times), "Fractional raw nanoseconds")
    result = {}
    for p in PERCENTILES:
        key = f"p{p}_ns"
        result[key] = times[math.ceil(len(times) * p / 100) - 1] / iterations
        if tolerance is not None:
            require(abs(number(cell[key], maximum) - result[key]) <= tolerance,
                    f"Percentile mismatch: {cell['phase']}/{key}")
    return result


def metadata(report, count, **fields):
    for name, value in fields.items():
        require(type(report[name]) is type(value) and report[name] == value,
                f"Invalid report metadata: {name}")
    cells = report["measurements"]
    require(isinstance(cells, list) and len(cells) == count, "Wrong measurement count")
    return cells


def summary(directory, rows):
    with (directory / "summary.csv").open("w", newline="", encoding="utf-8") as dest:
        writer = csv.DictWriter(dest, fieldnames=list(rows[0]))
        writer.writeheader()
        writer.writerows(rows)
    print(f"Verified {len(rows)} measurement cells. Timing is observational.")


def consistent(work, key, value):
    require(work.setdefault(key, value) == value, f"Logical work differs across measurements: {key}")


def unique(seen, key):
    require(key not in seen, f"Duplicate cell: {key}")
    seen.add(key)


def diagnostics(directory, runs):
    expected = {}
    for mode in ("default", "locations", "capture-0", "capture-8", "capture-128"):
        expected["ok", mode] = 9998
        expected["trap", mode] = 9936
    for mode in ("default", "locations"):
        expected["compile-drop", mode] = expected["cache-load-drop", mode] = 33
    for size, work in ((0, 0), (8, 8), (128, 33)):
        expected["live-snapshot-drop", f"capture-{size}"] = work
    expected.update({("name-parse-drop", "chain"): 32, ("source-lookup", "rust"): 9,
                     ("dwarf-parse-drop", "rust"): None})
    rows = []
    work = {}
    for run in range(1, runs + 1):
        for backend in BACKENDS:
            report = load(directory / f"{backend}-{run}.json")
            cells = metadata(report, 20, schema_version=1, profile="release", backend=backend,
                             samples=30, iterations=100, warmups=3, workload_depth=32)
            seen = set()
            for cell in cells:
                phase, mode = key = cell["phase"], cell["mode"]
                unique(seen, key)
                require(key in expected, f"Unknown diagnostic cell: {key}")
                value = number(cell["expected"])
                require(value > 0 if expected[key] is None else value == expected[key],
                        f"Unexpected logical work: {key}")
                consistent(work, key, value)
                size = number(cell["location_bytes"])
                require(mode != "default" or size == 0, "Disabled locations retained storage")
                if phase in ("compile-drop", "cache-load-drop", "ok", "trap"):
                    require(mode == "default" or size > 0, "Missing location accounting")
                    native = number(cell["native_functions"])
                    require(native == 0 if backend == "interpreter" else native >= 1,
                            "Wrong backend coverage")
                count = 1 if phase in ("compile-drop", "cache-load-drop", "dwarf-parse-drop") else 100
                rows.append(dict(run=run, backend=backend, phase=phase, mode=mode,
                                 **quantiles(cell, count, 1e-6), logical_bytes=size))
        cells = metadata(load(directory / f"cli-{run}.json"), 12, schema_version=1, profile="release",
                         samples=30, warmups=3)
        seen = set()
        for cell in cells:
            phase, frames, names = key = cell["phase"], cell["frames"], cell["names"]
            unique(seen, key)
            require(phase in ("json", "dump") and type(frames) is int and frames in (0, 8, 128)
                    and type(names) is bool, "Invalid CLI cell")
            size = number(cell["encoded_bytes"], 65536)
            require(size > 0, "Empty CLI encoding")
            consistent(work, key, size)
            rows.append(dict(run=run, backend="cli", phase=phase, mode=f"{frames}/{names}",
                             **quantiles(cell, 100), logical_bytes=size))
        for frames in (0, 8, 128):
            require(work["dump", frames, False] == work["dump", frames, True],
                    "Dump size depends on private labels")
    summary(directory, rows)


def gc(directory, runs, samples, objects):
    workloads = ("acyclic", "self-cycles", "rooted-cycles", "ring", "wide-arrays",
                 "oversized-array", "host-drop")
    grid = {(w, b, p) for w in workloads for b in (0, 16, 64) for p in (False, True)}
    work = {}
    rows = []
    for run in range(1, runs + 1):
        for backend in BACKENDS:
            report = load(directory / f"{backend}-{run}.json")
            cells = metadata(report, len(grid), schema_version=1, profile="release", backend=backend,
                             samples=samples, objects=objects, warmups=3)
            seen = set()
            for cell in cells:
                workload, batch, pooled = key = cell["workload"], cell["batch_objects"], cell["pooled"]
                require(type(pooled) is bool and type(batch) is int and key in grid, f"Invalid GC cell: {key}")
                unique(seen, key)
                require(len(cell["samples"]) == samples, "Wrong GC sample count")
                for sample in cell["samples"]:
                    record = sample["work"]
                    consistent(work, (workload, batch), json.dumps(record, sort_keys=True))
                    require(record["final_live_objects"] == record["final_live_bytes"] == 0,
                            "GC cleanup leaked")
                record = cell["samples"][0]["work"]
                row = dict(run=run, backend=backend, workload=workload, pooled=pooled, batch=batch,
                           allocation_p50_us=number(cell["allocation"]["p50_ns"]) / 1000,
                           collection_p50_us=number(cell["collection_wall"]["p50_ns"]) / 1000)
                for name in ("step", "release", "full"):
                    value = cell[name]
                    row[name + "_p99_us"] = None if value is None else number(value["p99_ns"]) / 1000
                row.update(cleanup_p50_us=number(cell["cleanup"]["p50_ns"]) / 1000,
                           retained=record["live_after_pass"], budget_too_small=record["budget_too_small"])
                rows.append(row)
    summary(directory, rows)


def observer(directory, runs):
    runtime = ("compile", "instantiate", "call", "host", "trap", "gc", "pool")
    grid = {(p, m) for p in runtime for m in ("off", "noop", "zero", "metrics")}
    grid.update({("snapshot", "metrics"), ("visit", "metrics")})
    rows = []
    for run in range(1, runs + 1):
        for backend in BACKENDS:
            report = load(directory / f"{backend}-{run}.json")
            cells = metadata(report, len(grid), schema="wasmd.observer-cost.v1", profile="release",
                             backend=backend, samples=30, iterations=100, warmups=3)
            seen = set()
            for cell in cells:
                phase, mode = key = cell["phase"], cell["mode"]
                unique(seen, key)
                require(key in grid, f"Unknown observer cell: {key}")
                count = 1 if phase == "compile" else 100
                quantiles(cell, count, 1e-5, 2**53 - 1)
                events = 33 * count * (2 if phase in ("host", "trap") else 1) if phase in runtime else 0
                counters = dict(attempted=events if mode in ("noop", "metrics") else 0,
                                suppressed=events if mode == "zero" else 0,
                                delivered=events if mode == "metrics" else 0, dropped=0)
                for name, value in counters.items():
                    require(number(cell[name]) == value, f"Observer delivery mismatch: {key}/{name}")
                native = number(cell["native_functions"], 2)
                require(native == int(native) and (backend != "interpreter" or native == 0),
                        "Invalid backend coverage")
                reported = {f"p{p}_ns": cell[f"p{p}_ns"] for p in PERCENTILES}
                rows.append(dict(run=run, backend=backend, phase=phase, mode=mode, **reported,
                                 native_functions=native))
    summary(directory, rows)


def regression(baseline, candidate, threshold, exclude):
    maximum = float(threshold)
    require(math.isfinite(maximum) and maximum >= 0, "MaxRegressionPercent must be finite and nonnegative")
    old, new = load(baseline), load(candidate)
    metrics = ("wat_compile", "wasm_compile", "cache_load", "instantiate", "invoke", "async_dispatch")
    failures = []
    print(f"{'metric':<30} {'baseline':>12} {'candidate':>12} {'change_percent':>15} status")
    for metric in (name + "_ns_per_op" for name in metrics):
        if metric in exclude.split(","):
            continue
        a, b = old.get(metric), new.get(metric)
        if a is None or b is None or not number(a) or not number(b):
            failures.append(f"{metric} must be present and positive in both reports")
            continue
        change = (b - a) / a * 100
        status = "PASS" if change <= maximum else "FAIL"
        print(f"{metric:<30} {a:12.2f} {b:12.2f} {change:15.2f} {status}")
        if status == "FAIL":
            failures.append(f"{metric} regressed by {change:.2f}%")
    require(not failures, "Benchmark regression gate failed: " + "; ".join(failures))
    print(f"Benchmark regression gate passed (maximum regression {maximum:g}%).")


if __name__ == "__main__":
    try:
        mode, *args = sys.argv[1:]
        if mode == "regression":
            regression(*args)
        else:
            {"gc": gc, "observer": observer, "diagnostics": diagnostics}[mode](
                Path(args[0]), *map(int, args[1:]))
    except (KeyError, ValueError, OSError, TypeError, OverflowError) as error:
        sys.exit(f"Benchmark check failed: {error}")
