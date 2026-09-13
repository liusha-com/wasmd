"""Run a predeclared, fixed-size M27 calibration without retrying failed gates."""
import argparse
import json
import subprocess
import sys
from pathlib import Path


def schedule():
    return [(kind, index) for index in range(1, 4) for kind in ("aa", "base-head")]


def outcome(results):
    codes = {"pass": 0, "regression": 1, "inconclusive": 2, "invalid": 3}
    if [(item["kind"], item["index"]) for item in results] != schedule():
        return 3
    if any(codes.get(item["result"]["status"]) != item["exit_code"] for item in results):
        return 3
    statuses = {item["result"]["status"] for item in results}
    return 3 if "invalid" in statuses else 1 if "regression" in statuses else 2 if "inconclusive" in statuses else 0


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--config", type=Path, required=True,
                        help="JSON containing performance_run argument names and values")
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    config = json.loads(args.config.read_text(encoding="utf-8"))
    expected = {f"{side}-{field}" for side in ("base", "head")
                for field in ("probe", "cli", "lock", "source", "build-info")}
    expected.update(("harness", "fixture"))
    if set(config) != expected:
        raise ValueError("config must contain exactly the build identities, harness and fixture")
    args.output.mkdir(parents=True, exist_ok=False)
    plan = {"schema": 1, "pairs_per_run": 21, "runs": schedule(), "config": config,
            "policy": "15% threshold; 15% relative MAD; family alpha .05; no retries"}
    (args.output / "plan.json").write_text(json.dumps(plan, indent=2) + "\n", encoding="utf-8")
    results = []
    for kind, index in schedule():
        run_config = dict(config)
        if kind == "aa":
            for field in ("probe", "cli", "lock", "source", "build-info"):
                run_config[f"base-{field}"] = config[f"head-{field}"]
        destination = args.output / f"{index}-{kind}"
        command = [sys.executable, str(Path(__file__).with_name("performance_run.py"))]
        for name, value in run_config.items():
            command.extend((f"--{name}", str(value)))
        command.extend(("--pairs", "21", "--output", str(destination)))
        with (args.output / f"{index}-{kind}.log").open("w", encoding="utf-8") as log:
            completed = subprocess.run(command, stdout=log, stderr=subprocess.STDOUT, check=False)
        report = destination / "comparison.json"
        result = json.loads(report.read_text(encoding="utf-8")) if report.exists() else {"status": "invalid"}
        results.append({"kind": kind, "index": index, "exit_code": completed.returncode, "result": result})
        (args.output / "calibration.json").write_text(json.dumps(results, indent=2) + "\n", encoding="utf-8")
        print(f"{index}-{kind}: {result['status']}", flush=True)
    # Non-green results remain non-green even when later rounds pass.
    return outcome(results)


if __name__ == "__main__":
    raise SystemExit(main())
