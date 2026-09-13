# M22.5: GC governance final acceptance

This checkpoint closes the selected M22.1–M22.4 delivery scope: resource admission and
telemetry, a consistent non-moving graph transaction, explicitly bounded candidate work,
separately scheduled destruction, and reproducible performance evidence. It does **not**
redefine WebAssembly GC semantics or claim a generational/hard-real-time collector.

## Scope and evidence map

| Contract | Implementation / executable evidence |
|---|---|
| Admission before payload construction | Runtime Store allocation entry, `gc_policy`, private `gc::tests`; ordinary/constant constructors, byte/object limits, error/panic refunds |
| Lifetime accounting and host roots | Object-owned charges, `gc_policy`, `gc_roots`, native bridge and pool suites; escaped handles, exceptions, globals/tables and suspended continuations |
| Consistent candidate-local graph | Shared `trace_candidates` transaction, `gc::graph_tests`; all candidate locks held through count/mark/detach, no foreign traversal |
| Mutation correctness | `gc_roots` inventory for struct, array, global, table and segment mutations; concurrent edge replacement alongside both full and bounded collectors |
| Bounded work / resumable enumeration | `gc_steps`, `gc::step_tests`; dead weak slots, frozen horizon, restart/full reset, cancellation/epoch/fuel, invalid/oversized budgets |
| Hard Value budget boundaries | M22.5 adds zero-Value rooted-pin test and exact 262,144-visit reservation versus one additional payload slot |
| Deferred release and teardown | Public/private step tests; all pins retained, host Drop and single-panic cleanup, foreign Arc cascades, Store clone/drop, pool scrubbing |
| Independent graph oracle | Two fixed seeded 256-graph sets: full transactions and partial/graph-covering batches; repeated roots and cross-batch conservative retention |
| Performance honesty | `wasmd-gc-bench`, report checker and six negative report cases; raw phases/work/liveness, no timing threshold, separate leftover cleanup |
| Normative compatibility | Fresh full interpreter/Cranelift Core and pinned Threads suites; no fixture rewriting, skipping or exception-list changes |

There are no cross-step marking snapshots in this design. Mutation/write-barrier coverage
means auditing all root/edge mutation paths against the consistent transaction; it does
**not** mean a marking write barrier or remembered set was implemented. Those prerequisites
were evaluated and explicitly deferred in [M22.2](M22_GC_GRAPH_AND_INCREMENTAL_DESIGN.md).
The original generational/incremental direction was an evaluation, not an additional
unimplemented requirement hidden by this completion claim.

## Public compatibility and limits

- `RuntimeConfig::max_gc_bytes` defaults to 256 MiB of logical object/header/Value/supertype
  storage, alongside the 1,000,000-object ceiling. This is a host resource-policy change,
  not a change to feature bits or guest permissions. Larger workloads must opt into larger
  budgets. Exhaustive Rust configuration/statistics literals may require new fields.
- Store clones share charges/telemetry but not merged tracing registries. Fresh Stores have
  fresh allocation domains. Cross-registry, cross-batch and opaque ownership cycles may be
  conservatively retained. Stable GC identities and ordinary strong host handles remain.
- `collect_gc_step` caps weak slots, candidate pins and Value visits. It does not run detached
  Value destructors or full compaction/fallback. Default budgets are 256 / 64 / 4,096;
  hard ceilings are 65,536 / 4,096 / 262,144. Value preflight reserves twice payload lengths.
- Every upgraded pin is retained in at most one pending batch per Store. Detachment is not
  destruction or a logical-byte refund. `release_gc_pending` is explicit and potentially
  unbounded; its returned pin count is not a reclaimed-object count.
- Full collection, ordinary allocation pressure, host destruction and Store/pool teardown
  remain potentially unbounded. Bounded calls do not compact stale weak slots; pass completion
  does not promise that every cycle was collected. Cancellation/epoch checks occur at entry,
  preserve pending ownership and do not consume deterministic guest fuel.
- Scratch allocation, scheduling, mutex contention and arbitrary host finalizers prevent
  hard-real-time or universal host-OOM recovery guarantees. Logical live bytes, idle cache
  capacity and process RSS are distinct. No nursery, promotion ages, remembered sets,
  global graph merging, concurrent cross-step marking or direct native GC lowering is claimed.

See [the public scheduling guide](M22_BOUNDED_GC_STEPS.md) and
[measured performance evidence](M22_GC_PERFORMANCE_EVIDENCE.md). Measurements do not justify
an automatic default-policy change; pool hits alone are not evidence of throughput gains.

## Repeatable local gate

```powershell
powershell.exe -NoProfile -ExecutionPolicy Bypass -File scripts/check-m22-5.ps1
```

The script is compatible with Windows PowerShell 5.1. It runs locked serial Cargo operations,
the full workspace and no-default runtime/facade suites, both strict Clippy configurations,
fmt/whitespace, both GC examples, and 20 rounds of all five GC suites. The new hard-boundary
tests join the private step suite; concurrent mutation coverage now tests each collection mode.

It then runs fresh Core/Threads conformance on both backends and reproduces the M22.4 release
matrix (three runs per backend, 30 samples, 256 base objects) in a separate acceptance directory,
including benchmark tests/Clippy with and without default features and report corruption tests.
`-StressRounds`, `-CoreSpecRoot` and `-ThreadsSpecRoot` are configurable; no stage has a skip flag.
The existing pinned specification checkouts must already be available: this gate never fetches,
resets or edits them. Normative Core checks and Threads revision/prose hashes are checked again
at completion. The Threads runner verifies its exact WAST manifest before guest execution.

The M22.4 archived evidence hash is pinned and checked, not overwritten. New logs and raw
measurements live in `target/m22-5-acceptance/`, with benchmark evidence in `benchmark/`.
Repeated runs reuse those output names; preserve that directory first if prior results matter.
No commit/push, external publication, registry change or cross-platform/remote CI is performed.

## Final result

**M22.5 and the selected parent M22 scope completed locally on 2026-09-06**, Windows
x86_64, Rust 1.85.1. `scripts/check-m22-5.ps1` exited successfully after every stage.

| Final gate | Result |
|---|---|
| Workspace / all features | **487 passed**, 0 failed, 1 existing ignored release benchmark; 56 targets |
| Runtime + facade / no default features | **246 passed**, 0 failed/ignored; 17 targets |
| Strict Clippy | Workspace/all-feature, runtime+facade/no-default and benchmark/both configurations, all targets, `-D warnings`: passed |
| Format / whitespace | Passed |
| GC policy / public roots / private graph | **20 × (9 + 9 + 8) = 520** passing cases |
| Public steps / private step graph | **20 × (10 + 6) = 320** passing cases |
| GC examples | `gc_telemetry` and `gc_steps` passed without default features |
| Default Core | Interpreter and Cranelift each: **258 files / 65,294 directives**, zero failed/disputed/deferred/skipped |
| Pinned Threads | Interpreter and Cranelift each: **13 files / 551 directives**, zero failed/disputed/deferred/skipped |
| Fresh release matrix | **252 cells / 7,560 measured requests**, plus excluded warmups; identical logical work, zero final charges |
| Benchmark contracts | Three Rust tests passed with and without Cranelift; six corrupted-report classes rejected |
| Normative source / historical evidence | Core baseline/content manifest and Threads revision/prose hashes verified; M22.4 archive unchanged |

The 840 stress cases overlap workspace tests; no-default counts also overlap. Across 20
rounds, the public mutation test runs 10,000 link/read/unlink rounds with full collection
and another 10,000 with bounded collection/release. The private overlapping-full-collector
test adds 8,000 collector calls. Each of the two fixed 256-graph sets is evaluated 20 times;
these are repeated evaluations, not newly generated unique graphs. Legal lock deferral is
not treated as failure or evidence of a particular operating-system schedule.

The Core baseline remains `fc209c5ed8afc4dfeb9252024d217da3376c7a6f`, content manifest
`c423f43190b91ce64a98aeb01124ec4f453bb16e201cc88dc29078321d198b23`. Threads remains
`cc535ada1aa21cfaa3cabf3ac73b89acef78a0a0`, with exact sources described in
[`spec/THREADS_BASELINE.md`](../spec/THREADS_BASELINE.md).

[The final acceptance archive](benchmarks/m22-5-windows-x86_64-acceptance.zip) preserves
workspace/configuration/stress logs, four fresh conformance reports and the fresh benchmark
raw JSON/CSV/provenance. SHA-256:
`109e482eb8d8c856c261ba1f2479e4b2d985e0b8f7831f00b97a39cf0c8a5e1d`.
This is new acceptance evidence, not a replacement of the historical M22.4 measurements
or a second-machine performance result. No new speedup or maximum-pause claim is inferred.

This checkpoint changed tests, local acceptance automation and documentation only; production
GC algorithms, defaults, feature bits, metering/cache versions and dependencies are unchanged
from M22.4. Existing uncommitted M21/M22 work was preserved. No commit/push, registry or
specification-source edits, remote CI, cross-platform verification, Miri/sanitizer or long-run
fuzz campaign was performed as part of this local gate.

**Next roadmap milestone: M23 — debugging information, backtraces and optional core dumps.**
Its implementation starts with a separate scoped plan; this checkpoint does not begin M23.
