"""Check a wasmd Core WAST report against the pinned release inventory."""

import json
from pathlib import Path
import sys

if len(sys.argv) != 2:
    raise SystemExit("Usage: python3 scripts/check-core-report.py REPORT.md")

baseline = json.loads((Path(__file__).resolve().parents[1] / "spec/baseline.json").read_text())
report = Path(sys.argv[1]).read_text(encoding="utf-8").splitlines()
expected = {
    "Files": baseline["coreWastCount"],
    "Passed directives": baseline["coreDirectiveCount"],
    "Failed directives": 0,
    "Disputed directives": 0,
    "Deferred directives": 0,
    "Skipped directives": 0,
}
for label, count in expected.items():
    entries = [line for line in report if line.startswith(f"- {label}:")]
    if entries != [f"- {label}: {count}"]:
        raise SystemExit(f"{sys.argv[1]}: expected {label} = {count}, got {entries}")
