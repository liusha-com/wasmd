# WebAssembly Specification Upgrade Policy

Wasmd's conformance claims are always tied to an exact WebAssembly/spec commit, rather than a floating branch or version tag alone.

## Cadence and process

- Review upstream changes quarterly; security fixes and errata may be evaluated sooner.
- Update the commit, Core WAST file and directive counts, path digest and content digest together in `spec/baseline.json`. Keep the release checkout pinned to the same commit.
- Verify the checkout with `scripts/check-spec.sh` and check both backend reports with `python3 scripts/check-core-report.py REPORT.md`.
- First list syntax, binary, validation, and execution differences, then assess feature gates, cache feature sets, and public API impact.
- New or changed WAST tests must first produce explainable failures, followed by implementation and a complete suite with zero failures and zero skips.
- For NaN/Relaxed SIMD tests with specification-permitted result sets, retain cross-platform allowed-result checks; never hardcode a single incidental result.
- Change conformance claims only after the complete specification, fuzzing, Miri, ASan, differential, performance, and supply-chain gates pass.

## Compatibility

New Core behavior enabled by default may ship in a compatible release if it preserves stable APIs; cache feature sets change with semantics. Removing features, changing stable API/CLI machine interfaces, or making breaking changes to the accepted input set requires a major version and migration notes. Retain at least one release report for a historical specification baseline for auditing.
