# M22: GC performance and latency governance

The normative Core baseline and existing host-handle root semantics remain unchanged.
This milestone evolves the current cycle-aware, reference-count-assisted tracing collector;
it does not silently replace it with a generational or concurrent collector.

**Current status: M22.1–M22.5 completed locally on 2026-09-06.**
See [final acceptance and retained limits](M22_FINAL_ACCEPTANCE.md). The staged records
below retain their historical counts and next-step decisions. Cross-platform CI is separate.

## Staged delivery

1. [x] **M22.1 — allocation admission and telemetry:** object/byte budgets before payload
   construction, lifetime-based accounting, collector work/pause counters, portable public
   embedding API, failure/root/pool/backend regression tests and local Core acceptance.
2. [x] **M22.2 — graph and root audit:** executable contracts for all mutation sites,
   cross-Store references, host handles, exceptions and suspended continuations; evaluate
   incremental/generational designs and the required write barriers/remembered sets.
3. [x] **M22.3 — bounded collection work:** implement the selected non-moving candidate-batch
   design with explicit scan/edge budgets, resumable enumeration and cancellation, without
   weakening root safety or hiding unbounded cleanup/fallback inside a bounded step.
4. [x] **M22.4 — performance evidence:** deterministic allocation/graph workloads,
   pause/work telemetry, pooled/unpooled and interpreter/Cranelift comparisons; no unmeasured
   speedup claims or wall-clock pass/fail thresholds on noisy developer machines.
5. [x] **M22.5 — final acceptance:** full Core regression, stress/root/mutation coverage,
   documented limits and repeatable local gates. Cross-platform CI remains a separate action.

## M22.1 implementation contract

The old object-count check ran after payload construction. A guest-controlled array length
could therefore request a large host vector before reaching the GC policy. Admission now
covers normal execution and extended constant initializers, before constructing struct/array
payloads. Byte charges describe logical runtime storage, not process RSS, allocator metadata,
pool capacity or recursively reachable imported objects. Packed fields still occupy runtime
`Value` slots. Object limits and byte limits are independent.

Lifetime accounting follows each object, including escaped host roots and reference cycles.
Dropping a host reference releases an acyclic object's charge immediately; cycles retain
their charge until collected. Store clones share the original allocation ledger and ceilings
so cloning cannot split the allocation budget; fresh Stores have independent ledgers.

Telemetry distinguishes successful construction, rejection/rollback, normal lifetime
release and collection work. Pause measurements include the full synchronous collector call;
they measure behavior, not a hard deadline. M22.1 does not claim bounded collection work,
write barriers, generational collection or a latency improvement.

No commit, push, registry/specification-source changes or remote CI are authorized by this
checkpoint. Existing M21 changes are preserved.

### Admission and construction

`RuntimeConfig::max_gc_bytes` defaults to **256 MiB**, in addition to the existing
`max_gc_objects = 1_000_000`. This is a new resource-policy limit: applications that
previously relied on larger logical GC heaps must configure a larger limit explicitly.
Downstream exhaustive Rust `RuntimeConfig` literals must include the new field or use
`..RuntimeConfig::default()`.

Each admitted construction charges:

```text
size_of::<GcObject>()
  + number_of_payload_values * size_of::<Value>()
  + number_of_supertype_indices * size_of::<TypeIndex>()
```

Checked arithmetic rejects overflow. The charge is target/build-layout dependent; it is
not the serialized Wasm size, an allocation-capacity measurement or a cross-platform byte
format. Idle pools and tracking/collector scratch memory have separate ownership and are
not included in this logical live-heap metric. A packed i8/i16 field still uses a `Value`
slot in this implementation. Imported/reachable objects are charged to their origin domain,
not counted recursively in every referring Store.

The common Store allocation entry point reserves both budgets **before** creating/filling
the payload. It covers struct new/default, array new/default/fixed/data/elem, and the five
allowed struct/array forms in extended constant evaluation. Array length `u32::MAX` under
the default policy is rejected before requesting that vector. Fixed constructors drain
operands directly into admitted storage; segment constructors fill the admitted buffer.
Pooled construction initializes the reused empty payload directly instead of first building
and then copying a fresh payload. No throughput speedup is claimed without M22.4 measurements.

If a request fits the individual ceiling but the live domain is full, admission performs
one synchronous collection and retries. A full weak tracking registry also triggers that
same collection, not a second redundant collection. Requests that cannot fit even an empty
heap fail without a pointless collection. A returned reservation guard refunds both counts
on initializer errors or unwinding. Successful objects refund on destruction, including
ordinary reference-counted release without an explicit collection. Cycles stay charged
until tracing breaks them. Payload and weak-registry capacity requests use fallible reserve.

| Failure | Typed trap |
|---|---|
| Object-count ceiling | Existing `GcHeapExhausted` |
| Byte ceiling or charge-size overflow | `GcBytesExhausted` |
| Fallible payload/tracking capacity reservation | `GcAllocationFailed` |

These are host resource-policy failures, not changes to Core instruction feature selection.
If both limits are exhausted, ordinary admission checks the object ceiling first; charge
arithmetic overflow itself reports the byte error. The implementation does **not** promise
recovery from every host OOM: Arc headers, supertype-analysis temporaries, collector scratch
and other runtime subsystems still have separate allocation behavior.

### Lifetime and telemetry

The public facade re-exports `GcStats`; `Store::gc_stats()` takes a constant-size,
mutex-protected snapshot without a heap scan, collection or fuel consumption.

| Metric group | Meaning |
|---|---|
| `live_objects`, `live_bytes`, `peak_objects`, `peak_bytes` | Current/high-water admitted charges, including constructions in progress |
| `allocations`, `allocated_bytes` | Successful constructions and their logical bytes |
| `allocation_failures` | Rejections and reservation rollbacks, including initializer failure |
| `released_objects`, `released_bytes` | Destruction of successfully constructed objects, **not just GC-triggered reclamation** |
| `collections`, `pressure_collections` | Completed collector calls, including empty calls; pressure is a subset |
| `scanned_objects`, `scanned_values` | Tracked live candidates; Value slots visited by incoming-edge counting and tracing |
| `last_pause`, `max_pause`, `total_pause` | Observed complete synchronous collection durations |

Cumulative counters saturate; current charges use checked admission and exact lifetime
refunds. Pause timing starts before candidate enumeration and ends after weak-registry
cleanup, before publication of the statistics. It includes lock waits and object destruction
within that call, is nondeterministic, and is not included in deterministic guest fuel.
Work counters describe completed calls, not a resumable collector or a complete measure of
CPU work (hashing, destruction and locking are not separately counted).

Store clones share the admission/telemetry ledger, but **do not merge their weak tracing
registries or become safe independent guest agents**. The existing `gc_object_count()` still
counts live entries in that specific Store's registry; domain-wide `gc_stats().live_objects`
can differ after cloning. M22.2 must audit cross-Store graph/tracing behavior before making
stronger collection claims. Fresh normal or pooled Stores start with a new zeroed ledger.
Escaped host references keep their original charge/domain alive after the creating Store is
dropped. This does not force collection on ordinary Store drop or redesign escaped cycles.

### Public usage and reproducibility

```rust
let engine = wasmd::Engine::new(&wasmd::Config::new().with_runtime_config(
    wasmd::RuntimeConfig {
        max_gc_objects: 100_000,
        max_gc_bytes: 64 * 1024 * 1024,
        ..wasmd::RuntimeConfig::default()
    },
));
let mut store = engine.new_store();
store.collect_gc();
let stats: wasmd::GcStats = store.gc_stats();
assert!(stats.max_pause >= stats.last_pause);
```

[The runnable example](../crates/wasmd/examples/gc_telemetry.rs) demonstrates a rooted
array, oversized-array rejection and lifetime refund. Run the local acceptance script
from the repository root using Windows PowerShell 5.1:

```powershell
cargo run --locked -j 1 -p wasmd --no-default-features --example gc_telemetry
powershell.exe -NoProfile -ExecutionPolicy Bypass -File scripts/check-m22-1.ps1
```

The script runs serial locked workspace and interpreter-only tests, both strict Clippy
configurations, formatting/whitespace checks, the example, 20 GC-policy stress rounds,
both default Core suites and both pinned Threads suites. It requires the existing pinned
checkouts, checks them read-only, and places reports in `target/m22-1-acceptance/`.
`-CoreSpecRoot`, `-ThreadsSpecRoot` and `-StressRounds` are configurable. It never downloads
or resets specifications, submits code or starts remote CI.

### M22.1 local acceptance (historical checkpoint)

**M22.1 completed locally on Windows x86_64, Rust 1.85.1, on 2026-09-05.** The final
`scripts/check-m22-1.ps1` run exited successfully with all gates enabled:

| Gate | Final result |
|---|---|
| Workspace, all features | **451 passed**, 0 failed, 1 existing ignored release benchmark; 53 test targets |
| `wasmd` + `wasmd-runtime`, no default features | **213 passed**, 0 failed/ignored; 15 test targets |
| Strict Clippy | Both workspace/all-feature and runtime/facade/no-default configurations passed, all targets, `-D warnings` |
| Format / whitespace | `cargo fmt --all -- --check` and `git diff --check` passed |
| GC policy stress | **20 rounds × 9 tests = 180 passing test cases** |
| Interpreter Core baseline | **258 files, 65,294 directives**, 0 failed/disputed/deferred/skipped |
| Cranelift Core baseline | **258 files, 65,294 directives**, 0 failed/disputed/deferred/skipped |
| Pinned Threads regression | Both backend selections: **13 files, 551 directives each**, 0 failed/disputed/deferred/skipped |

No-default results and repeated stress cases overlap the workspace; do not add them to the
unique workspace count. Cranelift uses common-runtime execution for GC instructions; these
gates do not claim direct native GC lowering. Existing native bridge, suspended-root,
snapshot and pooled-allocation suites also passed in the workspace.

The nine new public-facade tests cover every constructor family, packed-slot charging,
exact/zero byte boundaries, independent object limits, huge guest lengths, extended constants,
cyclic/rooted lifetime accounting, segment-initializer rollback, shared-domain clone ceilings,
concurrent clone admission and byte-pressure recovery while a popped constructor reference
remains a root. Three additional runtime unit tests cover layout overflow, fallible Vec
capacity failure before initialization, initializer error/panic refunds and supertype charges.
The existing pool regression now also checks independent fresh telemetry, escaped-root
charges, immediate refund and reuse without carrying an old domain's statistics forward.

The example printed on this target:

```text
rooted: objects=1 logical_bytes=616
oversized: GC heap byte limit exhausted
released: objects=0 logical_bytes=0 allocations=1 released=1 failures=1 collections=1
```

It additionally prints the observed maximum pause in nanoseconds. That value is a measurement
of this tiny example, not a latency SLA or representative performance benchmark.

Complete logs and reports are in `target/m22-1-acceptance/`: `workspace.log`,
`interpreter-only.log`, `clippy.log`, `interpreter-clippy.log`, `gc-stress-{1..20}.log`,
`example.log`, `core-{interpreter,cranelift}.md` and `threads-{interpreter,cranelift}.md`.
The locked Core source remains at `fc209c5ed8afc4dfeb9252024d217da3376c7a6f`, content manifest
`c423f43190b91ce64a98aeb01124ec4f453bb16e201cc88dc29078321d198b23`.

No default Wasm feature bits, metering version, cache format, dependencies or Cargo.lock
changed. The new default **resource-policy** byte ceiling is explicitly documented above.
No specification source, registry, commit/push or remote CI state was changed.

**M22 remains open. Next: M22.2 graph/root audit and incremental/generational design.**
Single-collection work limits, write barriers, remembered sets and latency improvements
are not claimed by M22.1.

## M22.2: consistent graph audit and next-collector decision

**M22.2 completed locally on Windows x86_64, Rust 1.85.1, on 2026-09-05.**
The detailed [graph/root inventory and design decision](M22_GC_GRAPH_AND_INCREMENTAL_DESIGN.md)
records mutation sites, root ownership, the concrete stale-incoming-count failure ordering,
conservative boundaries and the M22.3 acceptance requirements.

### Implementation changes

- Moved the collection transaction into the GC module. Candidate identities are deduplicated,
  all candidate payload locks are acquired with `try_lock`, and one consistent graph is used
  for incoming-edge counting, root classification, tracing and detachment. Worklists hold
  indices rather than extra strong handles. This prevents graph changes between phases from
  turning a stale internal-edge count into a false loss of a host root.
- No foreign-registry objects are followed or locked. A busy/poisoned candidate defers the
  **whole** attempt, with the additive `GcStats::deferred_collections` counter. `collections`
  now counts all returned calls, including conservative deferrals. No spin loop, partial
  sweep, poison repair or automatic domain merge is introduced.
- Payloads are detached under the graph locks, but every lock is released before Value
  destruction/host finalizers or recycling. Cyclic pooled payloads remain reusable and scrubbed.
- Added eight private graph tests and nine public root/mutation tests. The full workspace also
  verifies existing constant initialization, temporary roots, snapshots, native bridges,
  exception handlers, pool ownership and M21 concurrency semantics.

### Final local acceptance

The complete `scripts/check-m22-2.ps1` gate exited successfully with final production and
test source. Its shared helper retains the original M22.1 defaults and writes M22.2 results
to a separate directory.

| Gate | Result |
|---|---|
| Workspace / all features | **468 passed**, 0 failed, 1 existing ignored release benchmark; 54 targets |
| Runtime + facade / no default features | **230 passed**, 0 failed/ignored; 16 targets |
| Strict Clippy | Workspace/all-feature and runtime/facade/no-default, all targets, `-D warnings`: passed |
| Format and whitespace | Passed |
| GC policy suite | **20 × 9 = 180** passing test cases |
| Public root/mutation suite | **20 × 9 = 180** passing test cases |
| Private graph suite | **20 × 8 = 160** passing test cases |
| Default Core | Interpreter and Cranelift each: **258 files / 65,294 directives**, zero failed/disputed/deferred/skipped |
| Pinned Threads | Interpreter and Cranelift each: **13 files / 551 directives**, zero failed/disputed/deferred/skipped |

The 520 passing repeated GC test cases overlap workspace coverage. The fixed set of 256
graph-oracle inputs was evaluated 20 times (5,120 graph evaluations, not 5,120 unique graphs).
Concurrent public tests completed 10,000 link/read/unlink rounds alongside 10,000 collection
calls; overlapping-collector tests completed another 8,000 calls. Legal conservative deferral
is allowed; no fixed OS schedule or nanosecond timing threshold is required.

Logs are in `target/m22-2-acceptance/`: `workspace.log`, `interpreter-only.log`, both Clippy
logs, `gc-stress-{1..20}.log`, `roots-stress-{1..20}.log`, `graph-stress-{1..20}.log`, and
`{core,threads}-{interpreter,cranelift}.md`. Normative Core/Threads sources and manifests
remain unchanged. No fixture rewriting/skipping, dependency/lockfile change, default feature
change, metering/cache-version change, registry edit, commit/push or remote CI was performed.

```powershell
powershell.exe -NoProfile -ExecutionPolicy Bypass -File scripts/check-m22-2.ps1
```

### Decision and remaining scope

M22.2 selected **M22.3: non-moving bounded candidate batches**, with resumable registry enumeration,
explicit object/edge/scan limits and honest non-progress outcomes for oversized objects or
cross-batch cycles. A full collection remains an explicit compatibility path, not a hidden
fallback inside a bounded call. See the design document for deferred-destruction and root
protocol prerequisites.

M22.2 does **not** provide bounded GC pauses, a nursery, age metadata, a remembered set,
cross-step marking barriers, global collection of all Store graphs or collection of arbitrary
opaque ownership cycles. The current full collector remains synchronous and potentially
expensive. Parent **M22 remains open**.

## M22.3 implementation contract

[The bounded-step API and scheduling guide](M22_BOUNDED_GC_STEPS.md) documents the implemented
non-moving candidate batches, explicit weak-slot/object/Value budgets, resumable pass horizon,
entry cancellation/epoch checks, and a separately scheduled unbounded release phase.

`Store::collect_gc_step` never performs full-registry compaction or silently falls back to
full collection. It retains all upgraded pins in one pending batch, including failed/rooted
candidates, so a concurrent last-host-root drop cannot trigger destruction inside the step.
`release_gc_pending` releases detached payloads/pins after all graph locks are gone. Full
collection, ordinary allocation pressure and teardown remain potentially unbounded.

The 10 new public tests cover both-backend batching and oversized arrays, weak slots,
cross-batch cycles, pass horizons, full reset/pressure, cancellation/epoch/fuel, clones,
abandoned pending ownership, invalid budgets, host roots and pooled scrubbing. Four private
tests cover lock contention/poison and retry, deferred host destruction including panic
cleanup, 128-object foreign Arc cascades, and 256 seeded graphs checked against an independent
reachability oracle with both partial and graph-covering batches. Neither timings nor
conservative reclamation are falsely treated as deterministic speedup evidence.

The runnable `gc_steps` example separates graph work and release; `scripts/check-m22-3.ps1`
adds both new test suites to 20-round stress runs while retaining all M22.1/M22.2 gates.
Results belong in `target/m22-3-acceptance/`, separate from historical milestone logs.

### Final local acceptance

`scripts/check-m22-3.ps1` completed successfully with final production/test source on
Windows x86_64, using locked serial Cargo gates. No remote CI was started.

| Gate | Result |
|---|---|
| Workspace / all features | **482 passed**, 0 failed, 1 existing ignored release benchmark; 55 targets |
| Runtime + facade / no default features | **244 passed**, 0 failed/ignored; 17 targets |
| Strict Clippy | Both configurations, all targets, `-D warnings`: passed |
| Format / whitespace | Passed |
| Policy / roots / private graph suites | **20 × (9 + 9 + 8) = 520** passing test cases |
| Public steps / private step-graph suites | **20 × (10 + 4) = 280** passing test cases |
| Examples | `gc_telemetry` and `gc_steps` passed with no default features |
| Default Core | Interpreter and Cranelift each: **258 files / 65,294 directives**, zero failed/disputed/deferred/skipped |
| Pinned Threads | Interpreter and Cranelift each: **13 files / 551 directives**, zero failed/disputed/deferred/skipped |

The 800 repeated test cases overlap workspace coverage. The new step oracle evaluates the
same 256 seeded graphs each round (5,120 evaluations), with conservative partial batches
followed by a graph-covering batch; these are not 5,120 unique graphs. All timing metrics
remain observational, not machine-dependent performance gates.

Logs: `target/m22-3-acceptance/{workspace,interpreter-only,clippy,interpreter-clippy}.log`,
`{gc,roots,graph,steps,step-graph}-stress-{1..20}.log`, `step-example.log` and
`{core,threads}-{interpreter,cranelift}.md`. Core baseline/content manifest is unchanged.
The Threads revision and normative execution/validation hashes were additionally checked
read-only against `spec/THREADS_BASELINE.md`; its relevant checkout paths remain clean.
No specification source/fixture, dependency/lockfile, default feature, metering/cache version
or registry change was made. Existing work was preserved; no commit/push was performed.

**M22.3 is complete; next is M22.4 performance evidence.** Parent M22 remains open until
the measurement and final acceptance stages are delivered. The completed checkpoint does
not claim automatic bounded guest-allocation pauses, generational GC, write barriers or
complete collection of cross-batch/cross-registry/opaque ownership cycles.

## M22.4: reproducible performance evidence

**Completed locally on 2026-09-06, Windows x86_64 / Rust 1.85.1.**
[The measurement methodology and findings](M22_GC_PERFORMANCE_EVIDENCE.md) cover seven
deterministic workloads, both backends, fresh/pooled allocation and full/batch-16/batch-64
collection. The new `wasmd-gc-bench` binary records raw samples, phase distributions,
logical work/liveness, explicit deferred-release cost and cleanup/teardown separately.

`scripts/benchmark-gc.ps1` passed three release runs per backend: **252 cells / 7,560 measured
requests**, plus excluded warmups. Logical work agrees across all samples, runs, pools and
backends. Both backends also passed 42 cells each at N=4,096. The report checker rejects
configuration/matrix/work/lifetime inconsistencies without timing thresholds; six negative
report tests passed. Source/executable SHA-256 provenance and the raw reports are archived
alongside a reviewable CSV under `docs/benchmarks/m22-4-windows-x86_64-gc-release.*`.

The data exposes bounded-step/release tradeoffs and non-progress costs rather than claiming
universal speedup: host destruction can dominate graph work; split rings/oversized arrays
still require explicit full cleanup; small-object pooled allocation was slower in this
measurement. No runtime policy/default was changed. Cranelift-selected GC remains common
runtime fallback, not direct native GC lowering.

Workspace tests **485 passed**, 0 failed, 1 existing ignored benchmark (56 targets);
runtime/facade no-default tests **244 passed** (17 targets). Three new benchmark tests passed
in both feature configurations. Strict Clippy, format and whitespace checks passed. No
dependency, lockfile, runtime source, normative fixture, registry, commit/push or remote CI
change was made. Prior Core/Threads evidence is the M22.3 run; a fresh milestone-wide
conformance gate belongs to **M22.5, the next step**. Parent M22 remains open.

## M22.5: final milestone acceptance

**M22 is complete within the selected non-moving candidate-batch scope.**
[Final acceptance](M22_FINAL_ACCEPTANCE.md) records the compatibility/limit matrix and
the successful `scripts/check-m22-5.ps1` run on 2026-09-06. New tests cover a zero-Value
budget, the exact hard Value ceiling versus one extra slot, and concurrent root/edge
replacement under both full and bounded collection. No production runtime policy changed.

Final workspace: **487 passed**, 0 failed, 1 existing ignored release benchmark; no-default
runtime/facade: **246 passed**. All five GC suites passed 20 rounds (**840 repeated cases**),
both backends each passed **65,294 Core / 551 Threads directives** with zero exceptions,
and the fresh release matrix passed **252 cells / 7,560 measured requests**. Strict Clippy,
format, examples and six negative report checks passed. The final archive preserves the
fresh logs/reports; M22.4 evidence and normative sources are unchanged.

The completion claim excludes generational GC, marking write barriers/remembered sets,
hard-real-time pauses and universal cross-registry/opaque-cycle reclamation. Those design
alternatives were evaluated rather than silently enabled. Full collection, pressure and
destruction remain potentially unbounded. No code was committed/pushed and no remote or
cross-platform CI was run. Next roadmap milestone: **M23 diagnostics/backtraces/core dumps**.
