# M24.5: Observability Cost Evidence

## Conclusions

Observation remains disabled by default; zero cost cannot be claimed. In final samples, aggregated host/trap costs differ from disabled mode by about **41%–46%**, using the median of three runs' batch-mean p50 values. Small Cranelift functions add about **82 ns /42.9%**. Interpreter calls show **−4.8%**, demonstrating that fixed-order microbenchmark noise affects differences. This is not evidence of observation accelerating execution or a robust interpreter-overhead estimate. All raw/negative results are retained without selection. Do not extrapolate to requests, real GC, or concurrent pools; no performance pass threshold is imposed.

## Environment, method, and reproduction

- Windows x86_64 / Rust 1.85.1 / MSVC, Intel Core i5-13500H.
- Local release build on 2026-09-06 with uncommitted code; HEAD alone does not identify sources. Provenance retains source/Cargo SHA256, full dirty status, compiler, CPU, and binary hashes.
- Interpreter/Cranelift each run **3 independent processes**, alternating backends; **30 cells** per process, **30 raw batches** per cell, excluding 3 warmups: **180 cells** total.
- Compile uses 1 operation/batch; others 100. Table ns/op values are medians of three process batch-mean p50s, not individual-call tail latency. Raw p95/p99 also describe batch means.
- Within-process phase/mode order is fixed, not randomized paired sampling; frequency/cache/scheduling/warmup noise remains. Negative differences do not mean observation accelerates execution; similar values do not prove zero overhead.
- Modes: off (None observer in current binary), noop (unlimited empty callback), zero (zero budget, atomic suppressed counts, no delivery), metrics (real fixed-array/bucket aggregation, sufficient budget, verified no loss). **Off is not a historical binary with all hooks removed**, so it cannot isolate historical configuration-branch cost.
- Runtime cells verify results, warmup/sample attempted/suppressed/delivered counts, and zero dropped/rejected. Compilation excludes WAT encoding; instantiation/calls exclude precompilation. Timing includes black_box, assertions, and temporary Drop, without snapshot export or file/network I/O.
- GC/pool workloads use empty collection and small admission/accounting, not real payload reclamation/destructor costs. Cranelift modules have one native success function; host calls fall back, and module `native_functions=1` does not establish native trap execution. Coverage describes modules, not instructions of the current call.

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/benchmark-observer.ps1
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/check-observer-benchmark.ps1 -Directory target/m24-5-performance
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/test-observer-benchmark-checker.ps1 -EvidenceDirectory target/m24-5-performance
```

The checker validates closed/unique cells, raw sample counts/values, recomputed percentiles, logical event counts, zero loss, backend, and release identity. Ten negatives reject negative timing, incorrect sample counts, count mismatches, unknown/duplicate cells, wrong iterations/coverage, debug profiles, and nonnumeric percentiles; valid evidence passes again. Final source-hash checks detect edits during measurement.

## Measured summary

| Backend | Workload | off ns | noop ns | zero ns | metrics ns | metrics/off difference |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| interpreter | compile | 6,100 | 6,200 | 8,300 | 8,600 | +41.0% |
| interpreter | instantiate | 1,912 | 1,609 | 1,523 | 1,605 | -16.1% |
| interpreter | call | 441 | 427 | 374 | 420 | -4.8% |
| interpreter | host | 366 | 502 | 407 | 526 | +43.7% |
| interpreter | trap | 259 | 345 | 291 | 366 | +41.3% |
| interpreter | gc | 94 | 173 | 125 | 190 | +102.1% |
| interpreter | pool | 171 | 254 | 211 | 266 | +55.6% |
| cranelift | compile | 144,800 | 127,100 | 129,400 | 129,700 | -10.4% |
| cranelift | instantiate | 1,562 | 1,603 | 1,608 | 1,646 | +5.4% |
| cranelift | call | 191 | 259 | 212 | 273 | +42.9% |
| cranelift | host | 360 | 503 | 405 | 525 | +45.8% |
| cranelift | trap | 256 | 345 | 291 | 364 | +42.2% |
| cranelift | gc | 94 | 173 | 161 | 232 | +146.8% |
| cranelift | pool | 204 | 294 | 236 | 296 | +45.1% |

Separate application-control measurements: fixed Snapshot copying about **108/118 ns** median, visitor traversal of 658 points about **916/981 ns** (interpreter/Cranelift process groups). These do not directly depend on backends; differences reflect process measurement. Traversal **excludes JSON, tracing subscribers, OTel SDKs, network, and disk**. CLI reservation/serialization/sync costs were not quantified in release; visitor timing is not CLI export timing.

## Retained evidence

- [180-row CSV summary](benchmarks/m24-5-windows-x86_64-observer.csv)
- [Raw JSON, provenance, gate logs, specification reports](benchmarks/m24-5-windows-x86_64-observer.zip)
- ZIP SHA256: `91cb8b2d153c12842c37eb3ec41ea9801bb749df6e52c467bbfd1b630b586ecc`.
- Benchmark binary SHA256: `1350f1abfa4e9a4344d54789353682ea4ca06d8628f2c905e55de074e7d3eb63`.

The archive also includes an actual Hello World CLI metrics report, output `Hello, world from Rust on Wasmd!`, 5 deliveries, and zero suppressed/dropped/rejected/panicked/saturated. This is an execution/export example, not a performance sample. See [M24 final acceptance](M24_FINAL_ACCEPTANCE.md) for scope and residual limits.
