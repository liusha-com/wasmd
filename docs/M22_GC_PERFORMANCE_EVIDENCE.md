# M22.4: GC performance evidence

Historical measurement checkpoint. Subsequent [M22.5 final acceptance](M22_FINAL_ACCEPTANCE.md)
closes M22 locally; the measurements and original checkpoint counts below are unchanged.

This checkpoint measures the M22.1–M22.3 implementation without changing runtime policy,
collector semantics, feature selection, dependencies or the normative specification baseline.
It is a **single-machine microbenchmark**, not a release latency SLA, HTTP throughput test,
process RSS measurement or claim of superiority over another runtime.

## Reproduce

From the Wasmd repository root, with the existing Rust toolchain:

```powershell
powershell.exe -NoProfile -ExecutionPolicy Bypass -File scripts/benchmark-gc.ps1
```

Defaults: release build, 3 independent processes per backend, 30 measured samples per cell,
3 excluded warmup requests per cell, 256 base objects, one thread. Each process runs 42 cells:
7 workloads × fresh/pooled allocation × full/batch-16/batch-64 collection. Across both
backend selections and three runs this is 252 cells / 7,560 measured requests, plus warmups.
The script alternates backend launch order across runs; cell order inside each process stays
fixed. That limits, but does not eliminate, order/thermal/allocator effects.

`-Samples`, `-Objects`, `-Runs` and `-OutputDirectory` are configurable. Base objects must be
a multiple of 16 in 128–4,096. Samples are limited to 1–1,000 and runs to 1–20. Output uses
fixed per-run filenames: choose a different directory to preserve a previous measurement.
The script requires no PowerShell 7, downloads, network access, commit/push or remote CI.

For direct control of one process:

```powershell
cargo build --release --locked -j 1 -p wasmd-bench --features cranelift --bin wasmd-gc-bench
.\target\release\wasmd-gc-bench.exe target/gc.json 30 256 interpreter
```

The binary validates command-line bounds, graph/lifetime results, absence of pressure GC,
step budgets, progress, pool ownership and deterministic work across samples. The wrapper
also compares logical work across fresh/pooled allocation, both backends and repeated runs.
Neither tool has a timing pass/fail threshold. Debug runs are useful for functional checks
but are rejected by the release-report checker.

## Controlled workload matrix

The full WAT source is embedded in every JSON report. Workloads have no random inputs,
network/filesystem access, memory/table growth or Wasm imports. Allocation is driven through
public guest invocation and host Value handles, not a private collector shortcut.

| Workload | At default size | Expected outcome after measured collection |
|---|---|---|
| `acyclic` | 256 structs, dropped immediately | Arc already released every object; weak slots still require enumeration |
| `self-cycles` | 256 independent self-referencing structs | Full and both batch policies reclaim every object |
| `rooted-cycles` | 256 self-cycles, every fourth retained by a host handle | Exactly 64 remain; readback verifies their payloads |
| `ring` | One 256-node ring, no host roots | Full reclaims all; each bounded policy conservatively retains all 256 |
| `wide-arrays` | 16 self-referencing arrays, 128 Values each | All policies reclaim all arrays; Value work is larger than object count |
| `oversized-array` | One self-referencing array, 16,384 Values | Full reclaims it; both bounded policies return budget-too-small with zero element visits |
| `host-drop` | 16 self-cycles with opaque host payloads | All reclaimed; each host destructor runs 2,048 deterministic integer mixing iterations |

The host-destructor loop uses `black_box` to retain the synthetic work and an atomic count
to verify exactly-once destruction. It is not a model of a real application's finalizers.
With non-default base size N, ordinary struct counts are N, rooted handles N/4, wide-array
and host-drop counts N/16; the oversized array remains one fixed object. The ring is always
larger than either batch size. No concurrency/lock contention is included in timed requests;
those are correctness/stress subjects already covered by M22.2/M22.3.

| Policy | Weak-slot limit | Object limit | Value visit limit |
|---|---:|---:|---:|
| Full | Unbounded | Unbounded | Unbounded |
| Batch 16 | 64 | 16 | 4,096 |
| Batch 64 | 256 | 64 | 16,384 |

Every returned nonempty batch is explicitly released before the next step. A measured pass
ends on pass-complete/idle or budget-too-small; it never loops indefinitely, expands its
budget or hides a full-collection fallback. These are caller-selected benchmark budgets,
**not a change to the public API defaults**. Report fields with zero budgets represent
the full policy, not a valid zero-slot bounded call.

## Allocation, pooling and timing boundaries

Each request starts a fresh Store and instance. Compilation is performed once per process;
compilation, instance creation/linking and root verification are outside the phase timers.
The pool is shared within one matrix cell and warmed for three requests, then discarded
between cells. Snapshot reuse and idle memory/table/operand reuse are disabled. The only
enabled idle caches are 8,192 GC weak slots and 65,536 GC payload Value slots. Live GC
admission is 8,192 objects / 64 MiB logical bytes for both allocation policies.

New object headers and lifetime accounting are still needed when payloads are reused.
Pool hits/misses are allocator counters, not direct CPU savings or a payload-only allocation
count. Idle payload Values and logical live bytes have different units and ownership; neither
measures RSS. The pool is checked for zero live reservations, no rejection and capped idle
capacity after measurement. Host roots and cycles are cleaned before request teardown.

| JSON phase | Included work |
|---|---|
| `allocation` | Guest construction/link invocation, host handle/vector bookkeeping, immediate Arc release for acyclic objects |
| `step` | One public bounded graph call, including telemetry publication; excludes subsequent release |
| `release` | One explicit pending release and its pin-count assertion; can run host destructors, foreign Arc cascades and pool recycling |
| `full` | One public full collector call, including destruction and weak-registry compaction |
| `collection_wall` | Whole measured pass: graph/full calls, explicit releases, budget assertions, sample/report overhead |
| `cleanup` | Drop retained host roots and then **always** run an explicit full GC, including the ring/oversized leftovers |
| `teardown` | Drop instance and Store; pooled teardown includes its own remaining cleanup |

Step/release/full durations are nested inside collection-wall duration; **do not add them**
to it. Root verification happens between collection and cleanup and is untimed. Setup and
verification gaps mean adding the displayed phases does not produce end-to-end throughput.
Full and bounded pass latency is comparable as equal reclamation only on workloads with
the same retained-object outcome. A very short ring or oversized bounded pass is **not**
faster complete collection: the separately displayed cleanup pays the remaining work.

Distributions use nearest rank on integer nanoseconds and include sample counts, p50, p95,
p99 and observed max. Empty phases are JSON null, not zero-latency measurements. Per-call
step/release distributions can contain more samples than per-request distributions. With
30 requests, p99 of a request phase equals its maximum; these small samples cannot establish
a production tail SLA. No cross-run averaging of percentiles is used for acceptance.

Reports retain raw per-request phase times, per-call step/release/full times, logical
allocation/peak/liveness counters, candidates/Value visits, pending pins, required Value
budget, detachment counts, statuses and final-zero checks. `bounded_detached` is specific
to the bounded report; full collection does not expose that count and leaves it zero.
Fresh/pooled and backend comparisons must keep workload, N and collection policy fixed.

## Backend and provenance limits

Interpreter and Cranelift are separately selected through the public Engine API. The GC
instructions in these functions use the shared runtime fallback under Cranelift; a backend
label is **not evidence of native GC instruction lowering**. Differences here include
dispatch, allocation and measurement noise, not necessarily native code generation benefits.

Reports record OS/architecture, compiler details, profile, timestamp, hardware parallelism,
Git HEAD and dirty status. `provenance.json` adds CPU model, executable SHA-256 and hashes
for repository Rust sources/manifests, Cargo.lock and the measurement/check scripts. Sources
are checked again after the run to reject in-flight modifications. Git HEAD alone does not
identify this dirty working tree; use the source hashes. Documentation edits after measurement
do not change the measured binary. Cross-platform repetition is still future work.

`summary.csv` is a convenient flattened view; `{interpreter,cranelift}-{1..3}.json` contain
the raw evidence. The checker rejects missing/duplicate matrix cells, wrong configuration,
sample counts, leaked final charges and inconsistent logical work; it does not authenticate
third-party reports or certify machine performance.

## Recorded local results

Measured on **2026-09-06 (Asia/Shanghai)**, Windows x86_64, Intel Core i5-13500H,
16 available logical processors, Rust 1.85.1. Release uses the workspace's thin LTO and
single codegen unit. The dirty-source build is identified by the archived provenance, not
by Git HEAD alone. Binary SHA-256:
`842248aca69d60d2bb2b86d71edacb4c30a970057554a0d8ce90ca112b37638a`.

Evidence: [flattened CSV](benchmarks/m22-4-windows-x86_64-gc-release.csv) and
[raw JSON/provenance archive](benchmarks/m22-4-windows-x86_64-gc-release.zip).
The archive contains six default-size reports, two maximum-size smoke reports, provenance
and the CSV. Archive SHA-256:
`89b1d1494b23f518efad157252677857ea3a5961848fba93a8fb17ea00436aa4`.
The original uncompressed files and gate logs remain in `target/m22-4-benchmark/`.

The next table shows **ranges of the three per-run collection-wall p50s in microseconds**,
fresh allocation, N=256. They are not confidence intervals or pooled percentiles. Step/release
timings and the pool/batch-16 rows remain available in the complete evidence.

| Workload | Interpreter full | Interpreter batch 64 | Cranelift full | Cranelift batch 64 | Retained after bounded pass |
|---|---:|---:|---:|---:|---:|
| Acyclic | 4.3–5.7 | 0.5–0.7 | 4.3–4.5 | 0.5–0.6 | 0; dead registry slots remain |
| Self-cycles | 36.9–39.4 | 28.4–29.0 | 38.4–44.2 | 28.6–33.2 | 0 |
| Rooted cycles | 30.5–31.0 | 27.1–28.1 | 30.3–31.7 | 27.2–28.4 | 64 legitimate roots |
| Ring | 30.2–31.8 | 20.4–21.9 | 30.1–31.4 | 20.0–21.3 | **256; not reclaimed** |
| Wide arrays | 5.9–7.0 | 5.5–5.9 | 5.5–5.6 | 5.2–5.4 | 0 |
| Oversized array | 23.6–26.8 | 0.5–0.6 | 23.0–39.7 | 0.5–0.5 | **1; budget-too-small** |
| Host Drop | 26.8–28.3 | 25.4–26.6 | 25.6–27.1 | 24.9–26.7 | 0 |

### What these measurements do and do not support

- **Batching exposes a scheduling tradeoff, not free reclamation.** For fresh Interpreter
  self-cycles, batch-16 collection p50 was 34.6–35.0 us and step p99 3.3–4.3 us; batch-64
  collection p50 was 28.4–29.0 us and step p99 7.0–8.5 us. Larger batches reduced total
  pass overhead here but increased individual step work/duration. The subsequent explicit
  cleanup p50 was 4.5–9.0 us and 8.1–9.5 us respectively, versus 0.1–0.2 us after full
  collection. Bounded passes do not compact stale weak slots, even after reclaiming cycles.
- **Release can dominate a small graph step.** Fresh Interpreter host-drop batch 64 had
  step p99 1.3–1.4 us and release p99 33.3–47.8 us. Batch 16's release p99 reached 237.6 us
  in one run; that outlier is preserved, not discarded. The two policies both admit all 16
  host-drop objects at the default size, so their timing difference is not evidence of
  different logical work. Host destruction and OS noise prevent a hard latency promise.
- **Short non-progress passes must not be advertised as speedups.** Fresh Interpreter ring
  batch 64 retained every object and then needed cleanup p50 30.5–32.8 us. The oversized
  batch needed cleanup p50 22.6–29.2 us after visiting zero Value elements. These costs are
  additional to the short bounded pass. Acyclic scans similarly leave weak-slot compaction
  for later, even though object lifetimes have already ended.
- **Pooling is not a universal allocation win.** At batch 64, fresh Interpreter self-cycle
  allocation p50 was 291.0–300.8 us; pooled was 337.2–341.2 us. Cranelift-selected results
  were 303.0–333.9 us fresh and 354.9–369.6 us pooled. These results include public invocation
  and pool bookkeeping. Interpreter wide-array ranges overlap (26.6–27.5 us fresh versus
  25.7–27.9 us pooled). Successful buffer reuse alone does not establish a throughput benefit.
  The pooled self-cycle cell had 7,710 warm reuse hits and 768 idle payload Values in each
  default run; hits include the tracking arena, while disabled cache classes still count
  misses. No default pool/GC policy was changed based on this local sample.
- **Backend selection does not imply native GC speedup.** The shared-runtime GC fallback
  explains why these are primarily common-runtime/dispatch comparisons. This evidence does
  not justify a claim that Cranelift-native GC lowering exists or is faster.

## Checkpoint acceptance and follow-up

**M22.4 is complete locally.** The release script passed all 252 default-size cells, 7,560
measured requests, identical logical work across all comparisons and final-zero lifetime
checks. Both backends additionally passed 42 cells each at the supported maximum N=4,096
(one measured sample plus warmups; functional scale checks, not tail estimates).

The three new Rust tests check CLI bounds, nearest-rank statistics/empty phases and every
matrix cell's deterministic lifetime/work assertions, including both backend selections.
The same suite also passed without default features. `test-gc-benchmark-checker.ps1` rejected
six corrupted-report classes: debug profile, missing/duplicate cell, missing samples,
changed logical work and leaked charges. Valid reports passed the checker before those
negative checks. Workspace tests: **485 passed, 0 failed, 1 existing ignored release
benchmark, 56 targets**. Runtime/facade without default features: **244 passed, 0 failed,
17 targets**. Workspace/all-feature and benchmark/both-feature-config strict Clippy, fmt
and whitespace checks passed.

No runtime source or default budget changed in this checkpoint. No dependency/lockfile,
specification source, registry, commit/push or remote CI change was made. The Core/Threads
results recorded in M22.3 remain the prior conformance evidence; they were not relabeled
as fresh M22.4 runs. **Next: M22.5 milestone-wide final acceptance**, including a fresh
normative regression and consolidated documentation/limit checks. Parent M22 remains open.

The measurements suggest investigating weak-registry maintenance and small-payload pool
overhead in a future scoped change. They do not justify silently increasing work budgets,
changing pool defaults, claiming hard-real-time GC or starting a generational rewrite.
