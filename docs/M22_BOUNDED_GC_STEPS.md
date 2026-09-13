# M22.3: bounded candidate batches

M22.3 implements the non-moving candidate-local design selected in
[M22.2](M22_GC_GRAPH_AND_INCREMENTAL_DESIGN.md). It bounds admitted graph work,
**not wall-clock pauses**, and does not add cross-step marking, write barriers,
a nursery or remembered sets. Object addresses and host handles retain their semantics.

## Public scheduling contract

`wasmd` and `wasmd-runtime` export `GcWorkBudget`, `GcStepStatus` and `GcStepReport`.
`Store::collect_gc_step(budget)` returns a report or an entry cancellation/epoch trap.
Each call performs one consistent graph transaction; it holds no graph locks between calls.
It neither consumes guest fuel nor checks interrupts midway through a batch. Cancellation
arriving during the batch is observed at the next call. Entry traps preserve pending
ownership and enumeration progress and do not increment the step counters.

| Budget | Default | Accepted range | Counts |
|---|---:|---:|---|
| `max_slots` | 256 | 1–65,536 | Weak registry entries inspected, including dead entries |
| `max_objects` | 64 | 1–4,096 | Live candidate pins admitted before tracing |
| `max_values` | 4,096 | 0–262,144 | Incoming-edge plus mark-pass Value visits |

Candidate metadata, sorting, deduplication and graph scratch are bounded by the selected
batch, not the whole heap. The Value preflight checks **twice the sum of payload lengths**
under all candidate locks, without iterating their elements. This reserves incoming counting
and worst-case marking. An insufficient budget returns `BudgetTooSmall` with zero element
visits and no detached payloads. `required_values` reports that conservative reservation;
actual `visited_values` may be lower. Zero Value budget can process empty objects.

| Status | Meaning and caller action |
|---|---|
| `Progress` | The batch finished; more original pass entries remain. Release pins, then continue. |
| `PassComplete` | The original pass horizon was inspected, **not** proof that all garbage was reclaimed. Release pins; stop or schedule another pass. |
| `Idle` | This Store's tracking registry is empty, not a domain-wide liveness result. |
| `Deferred` | A candidate lock is busy/poisoned. Nothing detached; release pins before retrying the same cursor. |
| `BudgetTooSmall` | Nothing detached. Release pins, then increase Value budget or reduce object batch size. |
| `ReleaseRequired` | One previous batch still owns pins; zero new scan work. Explicit release is required. |
| `InvalidBudget` | A hard limit was violated; zero scan work. Correct the budget. |

Entry interrupts take precedence over statuses. Existing pending ownership takes precedence
over budget validation. Busy/poisoned locks defer the whole candidate graph, preserving
M22.2 root arithmetic; production does not repair poisoned locks automatically.

Objects requiring more than the hard Value ceiling cannot be processed by this API.
The caller may select the explicitly unbounded full collector. No status silently falls
back to full collection, skips an oversized object, or claims reclamation without progress.

## Release is a separate, potentially unbounded phase

Every successfully upgraded candidate pin is kept in **one pending batch per Store**,
including rooted, oversized and contended candidates. Keeping only detached garbage would
be unsafe for the work contract: a host could drop its last root while the step owns a
temporary Arc, making that temporary Arc's destruction execute arbitrary host code.

The step moves unreachable payload vectors out under candidate locks without destroying
their Values. `Store::release_gc_pending()` later destroys/recycles those payloads and
releases all pins, after all graph locks have been released. This call can execute arbitrary
host `Drop` implementations, foreign-object Arc cascades and pool operations. It is
**unbounded**, regardless of the number of local candidates, and remains callable after
cancellation. No further pinning step is allowed until release; pending batches do not
accumulate in an automatic queue.

`pending_release_objects`, `gc_pending_release_objects()` and the release return value count
pins, **not reclaimed objects**. Detachment is not lifetime destruction or a byte refund.
Pinned objects retain their original logical charges until actual destruction; use
`gc_stats().live_objects/live_bytes/released_objects` to observe lifetime accounting.

Release removes the pending ownership before running destructors. A single unwinding host
destructor does not leave a stale pending batch or leak its remaining pins; a second panic
during unwinding or an aborting destructor remains normal Rust process-abort behavior.
Automatic Store drop also releases its pending ownership, without promising bounded teardown
or collecting every remaining cycle. Pool teardown drains pending work before full collection
and caches only scrubbed payloads. Store clones share allocation accounting but start fresh
step cursors with no copied pending batch. Each clone can hold its own bounded batch; there
is no process-wide cap on the number of caller-created Stores.

## Enumeration and compatibility boundaries

The first batch freezes the current registry length as the pass horizon. Appended allocations
are considered in the next pass. Successful batches advance a cursor; deferral and oversized
batches retry the same cursor after release. Bounded calls never compact the weak registry,
so stale entries consume slot budget. `restart_gc_pass()` only resets enumeration metadata;
it does not destroy a pending batch. Full collection resets enumeration before compacting.

External roots are still strong references minus the single candidate pin and candidate-local
direct incoming edges. Worklists hold indices, not cloned Values. References from objects
outside the batch therefore act as roots: a cycle split across batches may remain forever
with that batch size. A larger restarted pass can reclaim a cycle wholly inside its candidate
set. Cross-registry or opaque host ownership cycles remain conservatively retained.

`collect_gc()` remains synchronous and unbounded. It first drains pending release, then
traces the full local registry and compacts dead entries. **Ordinary allocation pressure
still uses this legacy full path**, and may drain pending ownership. Guest invocation,
allocation, explicit full collection and Store/pool teardown are not bounded merely because
the embedder also calls `collect_gc_step`. This checkpoint introduces an opt-in scheduling
primitive, not automatic bounded allocation latency.

Scratch allocation, hashing, mutex scheduling and operating-system scheduling are not CPU
tick budgets or hard-real-time guarantees. There is no universal recovery from host allocator
failure. Logical heap charges exclude scratch metadata, idle pool capacity and process RSS.

## Telemetry and runnable example

New `GcStats` fields distinguish returned step calls (`steps`), scanned weak slots
(`step_scanned_slots`), admitted candidates (`step_candidates`), actual Value visits
(`step_scanned_values`) and observed `last_step_pause/max_step_pause`. No-work statuses
count as returned steps; entry traps do not. Counters saturate and Store clones share them.

`release_calls`, `last_release_pause` and `max_release_pause` track completed nonempty
pending releases, including those invoked by the full collector. Automatic Store-field drop
and panicking release are not recorded as completed release calls. Full-collector timing
includes its pending drain, so these timing categories overlap and must not be added as
disjoint measurements. None is a stable wall-clock acceptance threshold.

Run [the example](../crates/wasmd/examples/gc_steps.rs):

```powershell
cargo run --locked -j 1 -p wasmd --no-default-features --example gc_steps
powershell.exe -NoProfile -ExecutionPolicy Bypass -File scripts/check-m22-3.ps1
```

The example creates five self-cycles, processes batches of 2/2/1, explicitly releases each
batch and ends with zero live objects and zero full collections:

```text
Progress: slots=2 candidates=2 visits=2 detached=2
Progress: slots=2 candidates=2 visits=2 detached=2
PassComplete: slots=1 candidates=1 visits=1 detached=1
live=0 steps=3 releases=3 full_collections=0
```

A production scheduler
should schedule the unbounded release phase where host destruction is acceptable, handle
non-progress statuses explicitly and avoid busy-looping on poisoned/oversized candidates.

The acceptance script shares the locked serial M22 gates, adds 20 rounds each of the public
step suite and private step-graph suite, and keeps reports in `target/m22-3-acceptance/`.
It runs local tests and pinned Core/Threads suites without remote CI, fetching/resetting
specification sources, or modifying dependencies. Acceptance results are recorded in the
[milestone log](M22_GC_PERFORMANCE_AND_LATENCY.md).

Subsequent [M22.4 performance evidence](M22_GC_PERFORMANCE_EVIDENCE.md) measures graph,
release and cleanup phases separately. Its local results do not establish universal speedup
or a maximum-latency guarantee. [M22.5 milestone-wide acceptance](M22_FINAL_ACCEPTANCE.md)
has now completed locally, retaining the scheduling and reclamation limits above.
