"""M27 paired, same-session regression policy. Standard library only."""
import argparse
import json
import math
import statistics
from pathlib import Path

METRICS = ("compile_ns", "instantiate_ns", "invoke_ns", "gc_collect_ns",
           "rss_bytes", "http_ns", "http_rss_bytes")
IDENTITY = ("session", "machine", "platform", "cpu", "toolchain", "harness_sha256",
            "workload_sha256", "configuration", "protocol")


def compare(report, threshold=0.15, alpha=0.05):
    if not 0 < threshold <= 1 or not 0 < alpha < 1:
        raise ValueError("invalid statistical policy")
    if report.get("schema") != 1:
        raise ValueError("unknown report schema")
    base, head = report["base"], report["head"]
    for key in IDENTITY:
        if not base.get(key) or base[key] != head.get(key):
            raise ValueError(f"incomparable identity: {key}")
    for side in (base, head):
        for key in ("probe_sha256", "cli_sha256", "source", "lock_sha256", "build_info_sha256"):
            if not side.get(key):
                raise ValueError(f"missing build identity: {key}")
    pairs = report["pairs"]
    if not 15 <= len(pairs) <= 101:
        raise ValueError("15..101 paired samples required")
    results = {}
    for i, pair in enumerate(pairs):
        if pair.get("index") != i or pair.get("order") != (["base", "head"] if i % 2 == 0 else ["head", "base"]):
            raise ValueError("missing, duplicate or unordered pair")
        for side in ("base", "head"):
            if set(pair[side]) != set(METRICS):
                raise ValueError("missing or unknown metric")
            for value in pair[side].values():
                if isinstance(value, bool) or not isinstance(value, (int, float)) or not math.isfinite(value) or value <= 0:
                    raise ValueError("metrics must be finite positive numbers")
    for metric in METRICS:
        a = [p["base"][metric] for p in pairs]
        b = [p["head"][metric] for p in pairs]
        ratios = [y / x for x, y in zip(a, b)]
        slow = sum(r > 1 + threshold for r in ratios)
        # Exact one-sided sign test around the practical regression threshold.
        # Bonferroni bounds the family-wise false positive rate across all metrics.
        p_value = sum(math.comb(len(pairs), k) for k in range(slow, len(pairs) + 1)) / 2 ** len(pairs)
        relative_mad = max(statistics.median(abs(x - statistics.median(v)) for x in v) / statistics.median(v) for v in (a, b))
        ratio = statistics.median(ratios)
        status = "pass"
        if relative_mad > 0.15:
            status = "inconclusive"
        elif ratio > 1 + threshold:
            status = "regression" if p_value <= alpha / len(METRICS) else "inconclusive"
        results[metric] = {"base_median": statistics.median(a), "head_median": statistics.median(b),
                           "paired_median_ratio": ratio, "sign_p": p_value,
                           "relative_mad": relative_mad, "status": status}
    status = "regression" if any(x["status"] == "regression" for x in results.values()) else (
        "inconclusive" if any(x["status"] == "inconclusive" for x in results.values()) else "pass")
    return {"status": status, "threshold": threshold, "family_alpha": alpha,
            "pairs": len(pairs), "metrics": results}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("report", type=Path)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    try:
        result = compare(json.loads(args.report.read_text(encoding="utf-8")))
    except (ValueError, KeyError, TypeError, OSError, OverflowError) as error:
        result = {"status": "invalid", "error": str(error)}
    args.output.write_text(json.dumps(result, indent=2) + "\n", encoding="utf-8")
    print(json.dumps(result, indent=2))
    return {"pass": 0, "regression": 1, "inconclusive": 2, "invalid": 3}[result["status"]]


if __name__ == "__main__":
    raise SystemExit(main())
