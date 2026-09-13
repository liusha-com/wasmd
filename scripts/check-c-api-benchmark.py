"""Validate complete raw C benchmark grids before deriving batch-mean statistics."""
import csv
import io
import json
import math
from pathlib import Path
import statistics
import sys

CASES = ("version_floor", "signature_i64", "call_i64", "host_i64", "read_64",
         "write_64", "read_4096", "write_4096", "store_instance_cycle")
FIELDS = ["schema", "backend", "case", "sample", "iterations", "elapsed_ns", "checksum"]


def validate(text, backend):
    reader = csv.DictReader(io.StringIO(text))
    if reader.fieldnames != FIELDS or backend not in (0, 1):
        raise ValueError("unexpected CSV schema or backend")
    groups = {case: {} for case in CASES}
    for row in reader:
        if set(row) != set(FIELDS) or any(value is None for value in row.values()):
            raise ValueError("malformed row")
        case = row["case"]
        if case not in groups or row["schema"] != "1" or int(row["backend"]) != backend:
            raise ValueError("case/schema/backend mismatch")
        sample, iterations = int(row["sample"]), int(row["iterations"])
        elapsed, checksum = int(row["elapsed_ns"]), int(row["checksum"])
        if sample not in range(30) or sample in groups[case] or iterations != (200 if case == CASES[-1] else 20000):
            raise ValueError("duplicate sample or invalid workload")
        if elapsed <= 0 or not 0 <= checksum < (1 << 64):
            raise ValueError("invalid timer/checksum")
        value = elapsed / iterations
        if not math.isfinite(value):
            raise ValueError("nonfinite measurement")
        groups[case][sample] = value
    if any(set(group) != set(range(30)) for group in groups.values()):
        raise ValueError("incomplete benchmark grid")
    return {
        "schema": 1, "backend": backend, "unit": "ns per operation; batch means including harness checks",
        "cases": {case: {"samples": 30, "median": statistics.median(values.values()),
                        "p95_batch_mean": sorted(values.values())[28], "max_batch_mean": max(values.values())}
                  for case, values in groups.items()},
    }


def self_test():
    rows = [dict(zip(FIELDS, ("1", "0", case, str(sample), "200" if case == CASES[-1] else "20000", "10000", "0")))
            for case in CASES for sample in range(30)]
    def render(items):
        buffer = io.StringIO()
        writer = csv.DictWriter(buffer, fieldnames=FIELDS)
        writer.writeheader()
        writer.writerows(items)
        return buffer.getvalue()
    validate(render(rows), 0)
    bad = [render(rows[:-1]), render(rows + [rows[0]])]
    for field, value in (("elapsed_ns", "0"), ("elapsed_ns", "NaN"), ("backend", "1"),
                         ("iterations", "1"), ("schema", "2"), ("case", "unknown"), ("checksum", "-1")):
        altered = [dict(row) for row in rows]
        altered[0][field] = value
        bad.append(render(altered))
    for text in bad:
        try:
            validate(text, 0)
        except ValueError:
            continue
        raise AssertionError("corrupted benchmark accepted")
    print(f"C benchmark checker: complete grid and {len(bad)} rejection cases passed")


if __name__ == "__main__":
    if sys.argv[1:] == ["--self-test"]:
        self_test()
    elif len(sys.argv) == 4:
        report = validate(Path(sys.argv[1]).read_text(encoding="utf-8-sig"), int(sys.argv[2]))
        with Path(sys.argv[3]).open("x", encoding="utf-8") as output:
            json.dump(report, output, indent=2, allow_nan=False)
        print("C benchmark grid passed: 9 cases x 30 batches")
    else:
        raise SystemExit("usage: check-c-api-benchmark.py CSV BACKEND NEW_JSON | --self-test")
