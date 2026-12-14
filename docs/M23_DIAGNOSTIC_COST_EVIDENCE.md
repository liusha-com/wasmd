# M23.6 diagnostic cost evidence

This is a local observational measurement, not a universal speedup, zero-overhead, allocation-free,
hard-real-time or cross-runtime performance claim. The combined acceptance command is
`bash scripts/check-m23-6.sh`.
The performance-only command is `scripts/benchmark-diagnostics.sh`; the default output directory
is `target/m23-6-performance/`. All Rust builds use the lockfile and serial `-j 1`.

## Method

- Release profile: repository `lto = "thin"`, `codegen-units = 1`, `strip = "debuginfo"`.
- Three independent processes per backend, alternating interpreter/Cranelift order between runs;
  three further CLI encoding test processes. There is a fixed cell order within each process.
- Thirty retained samples after three excluded warmup batches. Invocation, snapshots, names,
  lookups and encodings use 100 operations per batch. Compile/cache/DWARF parse use one.
- Raw values are **batch nanoseconds**. p50/p95/p99 are nearest-rank quantiles of per-batch
  averages, not p99 latency of individual requests. With thirty samples, p99 is the largest batch.
- Timings include assertions/black-box consumption, dropping temporary results, and, for invocation,
  fuel reset and replacement of previous diagnostic state. WAT encoding, module preparation and
  linking are excluded except in the named compile/cache phases. The original run built the
  fixture once with Rust `debuginfo=2`, `opt-level=0`, `panic=abort` and the WASI Preview 1 target.
  Current runs build this `no_std` Core fixture with `wasm32-unknown-unknown`.
- CPU, Rust version, git HEAD and dirty status, source/config/script SHA-256 hashes, fixture hash,
  and exact release benchmark/CLI/test-binary sizes/hashes are recorded in `provenance.json`.
  Source hashes are rechecked after measurement. The dirty tree is expected: historical milestone
  work is not replaced or committed by this task.

No wall-clock performance threshold is used as a correctness gate. The checker recomputes all
Core percentiles from raw data; validates phase/mode coverage, sample/iteration counts, logical
results, backend coverage and output sizes; and writes `summary.csv`. Ten negative checker tests
alter the profile, matrix, raw samples, work, quantiles, coverage or CLI encoding sizes to ensure
invalid evidence is rejected.

## Workloads and boundaries

The embedding benchmark has twenty cells per backend/run:

| Phase | Variants | What is included |
|---|---|---|
| Compile and cache load | Default / location collection | Compile/deserialize and drop; 33 defined functions; identical serialized cache bytes |
| Successful invocation | Default / locations / capture 0, 8, 128 | A scalar return of 42; identical fuel use and no stale saved trace |
| Trapping invocation | Same five modes | A 32-function call chain ending in `unreachable`; identical Trap/fuel, checked retained and omitted counts |
| Live snapshot | Capture 0, 8, 128 | A 32-Wasm-frame continuation plus opaque pending host boundary; snapshot and drop only |
| Name parsing | Fixed named chain | Bounded name parsing and drop; 32 named defined functions plus one host import name |
| DWARF parsing | Real Rust fixture | Full bounded map construction and drop, with nonempty line coverage |
| Source lookup | Real Rust fixture | Existing map and captured matching identity, resolving `dwarf_trap.rs:9` |

Cranelift coverage is reported per compiled module. The scalar success function can be whole-native;
the trap chain/pending host path uses portable/hybrid execution. These measurements do not claim
native instruction-PC mapping, native DWARF unwinding or native GC lowering. Live cancellation is
checked after sampling, not included in snapshot time.

The separate ignored release-only CLI test measures twelve prepared-report encoding cells:
JSON/dump × 0/8/128 frames × default/explicit synthetic Unicode names. It includes encoding,
ASCII-escaped JSON byte checks, fitting the partial dump, validation of output length and freeing
the encoded result. Capture, construction of report frames, metadata parsing, process startup,
actual file writes/sync and OS I/O are excluded. Dump bytes remain independent of names. Default
test runs skip this measurement; the benchmark script resolves the exact test executable from
Cargo's JSON artifact output and explicitly selects the ignored test with an output path.

Location-byte values are retained **logical records**, not allocator capacity, peak RSS or total
module memory. Frame snapshot budgets likewise exclude retained immutable code. No allocation
counter, allocator-failure injection, RSS peak sampler, cold-cache study, host I/O benchmark,
CPU-affinity/power-state pinning or multi-machine confidence interval is claimed. The recorded
CLI file size is a current absolute size, not an estimate of pre-M23 size or dependency delta.

## Results

Completed 2026-09-06 on Windows x86_64, Rust 1.85.1 / LLVM 19.1.7, Intel Core i5-13500H.
The final combined gate produced **156 cells / 4,680 retained batch samples**, all checked.
The tables below use the median of the three process p50 values, in **microseconds per operation**.
All per-run p50/p95/p99 values remain in the [CSV](benchmarks/m23-6-windows-x86_64-diagnostics.csv);
raw samples, provenance and acceptance logs are in the [archive](benchmarks/m23-6-windows-x86_64-diagnostics.zip).

### Invocation and capture

| Backend / phase | Default | Locations only | Capture 0 | Capture 8 | Capture 128 |
|---|---:|---:|---:|---:|---:|
| Interpreter / success | 0.600 | 0.367 | 0.374 | 0.374 | 0.366 |
| Interpreter / 32-frame Trap | 6.918 | 6.641 | 7.073 | 7.122 | 7.403 |
| Cranelift / success | 0.216 | 0.213 | 0.227 | 0.222 | 0.222 |
| Cranelift / 32-frame Trap | 7.149 | 7.284 | 7.319 | 7.626 | 7.773 |

The interpreter success/default run p50 values ranged **0.368–0.613 µs**, versus
0.364–0.368 µs with capture 128. This is not evidence that capture speeds execution up: fixed
mode order, warm-cache effects, scheduling and frequency variation confound such a conclusion.
Likewise, interpreter compile/default varied 35.3–144.8 µs. No precise switch-overhead percentage
or zero-cost claim is inferred from this campaign. Raw observations are retained rather than
discarding a slow baseline or selectively reporting the earlier pilot.

### Construction, explicit inspection and live snapshots

| Operation / setting | Interpreter | Cranelift |
|---|---:|---:|
| Compile + drop / default | 65.800 | 173.200 |
| Compile + drop / locations | 36.800 | 169.900 |
| Cache load + drop / default | 59.000 | 162.300 |
| Cache load + drop / locations | 37.700 | 180.000 |
| Live snapshot + drop / cap 0 | 0.045 | 0.042 |
| Live snapshot + drop / cap 8 | 0.142 | 0.131 |
| Live snapshot + drop / cap 128 (33 available frames) | 0.420 | 0.356 |
| Name parse + drop / fixed chain | 1.827 | 1.730 |
| DWARF map parse + drop / Rust fixture | 17.600 | 17.400 |
| Source lookup / existing Rust map | 0.016 | 0.015 |

The 33-function location map accounts for **1,584 logical retained bytes** on this host; the
disabled setting retains zero location records. This excludes compiled code, original module
bytes, parser temporaries, capacity overhead and allocator metadata. The tiny fixture's parse
cost is not representative of a large production DWARF payload. An existing map is explicitly
reusable; its lookup timing must not be mistaken for full map construction cost.

### Prepared CLI encoding

| Frames | Numeric JSON | Named JSON | Redacted dump (numeric input) | Dump bytes |
|---|---:|---:|---:|---:|
| 0 | 1.038 | 1.006 | 2.449 | 327 |
| 8 | 4.765 | 6.558 | 13.399 | 375 |
| 128 | 57.828 | 86.110 | 27.234 | 1,098 |

These are encoding-only costs, not end-to-end `run` or filesystem latency. Both named and
numeric inputs produce identical dump byte counts in every run. JSON encoding grows with frame
count and escaped label bytes. The dump encoder also performs bounded prefix fitting, so its
cost is not proportional only to final file size. At 128 frames, numeric/named JSON lengths
were 11,818/17,706 bytes, within the 65,536-byte budget. Full per-mode measurements, including
named-input dump timing, remain in the CSV/raw reports.

Current release file sizes: CLI **13,323,776 bytes**, benchmark 5,073,408 bytes, CLI test binary
13,899,264 bytes. These reflect different linked targets and are not a before/after size delta.
This evidence does not measure the standalone binary-size contribution of gimli or diagnostic code.

Archive SHA-256: `b78d41353f3b41ea3a1953f1682e802f903a5312b6201c526de3b7d5590d2c14`.
CSV SHA-256: `145d8f2f0e6fc7b57fe01d67ad51670f80c7b438a96b6eeb6035a8e9aadb8f9c`.
The preliminary smoke campaign is retained separately at `target/m23-6-performance-pilot.zip`,
not mixed into the final tables. Future statistical regression gates, larger workloads and
platform comparisons belong to the subsequent performance-governance work, not these measurements.
