# M22.2: GC graph audit and bounded-collection decision

Status: historical M22.2 implementation audit and design decision. Subsequent
[M22.3 bounded scheduling](M22_BOUNDED_GC_STEPS.md) is implemented; cross-step marking
barriers and remembered sets remain deliberately deferred.
The locked Core prose remains the compatibility authority. This document describes Wasmd's
host implementation, not a new WebAssembly GC specification or a change to guest types.

## Audit findings and current fix

Before M22.2, `collect_gc` counted incoming edges while individually locking objects,
released those locks, identified roots, relocked objects during tracing and relocked again
to clear unreachable payloads. Another Store could modify the same aliased GC objects
between phases. Individually synchronized memory access did not make these observations
one consistent graph. There was also traversal into objects outside the candidate registry,
which blurred collection ownership and could acquire foreign locks.

A concrete failure ordering is a child with one host root and one parent-field edge.
After the collector counts that edge, a mutator removes it. The child's strong count is
then just the host root plus collector pin (2), while the stale test still subtracts pin
plus one incoming edge (also 2). It can misclassify the live child as unrooted. Holding a
consistent candidate graph prevents this removal between counting and classification.

The revised collector in `crates/wasmd-runtime/src/gc.rs` now:

1. Upgrades/deduplicates this Store's weak candidates and orders them by identity. It owns
   exactly one temporary strong handle for each candidate.
2. Attempts to lock **all** candidate payloads without waiting. Any busy or poisoned lock
   defers the **whole** attempt. Skipping one candidate's edges would invalidate root counts.
3. Counts only direct `GcRef` edges whose target is in that same candidate set. It identifies
   external roots using `strong_count > 1 + internal_incoming`, and traces with index-based
   worklists. No worklist Arc clones can perturb root arithmetic.
4. Holds those locks through counting, root classification, tracing and payload detachment.
   Foreign objects are never traversed or locked. Edges arriving from outside the set are
   conservatively external roots; they cannot be silently subtracted.
5. Releases **every** candidate lock before destroying any detached Value or recycling its
   payload. Value destruction may call arbitrary host `Drop` code and reenter runtime APIs.
   Empty buffers still participate in the existing bounded pool-cache reuse policy.

`GcStats::deferred_collections` is an additive counter. `collections` counts returned calls,
including deferred calls; `pressure_collections` and `deferred_collections` are subsets.
Deferral clears no fields. Candidate-count telemetry includes candidates considered, while
value-scan work is zero when acquiring a consistent candidate graph fails. A subsequent
quiescent call can reclaim normally. Poison is not silently repaired by production code.

This is a **synchronous candidate-local graph transaction**, not a process-wide stop-the-world
collector or an incremental mark/sweep implementation. Sorting, registry enumeration,
scratch allocation and tracing still scale with the heap. Mutators may wait for candidate
locks. Under contention, an allocation-pressure retry may legitimately fail its resource
budget because collection conservatively retained objects; no spin/retry loop is introduced.

## Executable root and mutation inventory

The primary new public regression file is `crates/wasmd/tests/gc_roots.rs`; the private
graph oracle and lock/finalizer regressions are in `crates/wasmd-runtime/src/gc/graph_tests.rs`.
Existing M22.1 and native/snapshot/pool tests remain part of the full gate.

| State / mutation | Ownership contract and executable coverage |
|---|---|
| Struct/array construction, including constants | Common admitted initialization; input temporaries remain roots during pressure collection (`gc_policy`) |
| `struct.set` | New child survives via rooted parent; overwritten child is released (`struct_writes…`) |
| `array.set`, `array.fill` | Every inserted slot is a direct edge, repeated aliases count separately; overwrite removes old edges (`array_writes…`) |
| `array.copy` | Both distinct arrays and overlapping self-copy retain copied children; source temporaries must not become permanent roots |
| `array.init_elem` / `elem.drop` | Array edges retain values after the element segment root is released (`segment_initialization…`) |
| `array.init_data` / `data.drop` | Numeric payload mutation does not invent GC edges; bytes survive GC and data-segment release |
| `global.set`, host `Global::set` | Global state owns its Value; failed type checks do not replace that root (`table_mutations…`) |
| `table.set/fill/copy/grow/init`, host `Table::set` | Stored Values root their objects until overwrite; initial element roots are separately dropped (`table_mutations…`) |
| Locals, operands and constructor temporaries | Value handles root allocations; pending operand roots and pressure-time popped inputs are exercised (`gc_roots`, `gc_policy`, `native_bridge`) |
| Returned host Values, arbitrary `ExternReference` | Strong ownership remains a root; opaque Any payloads are **not** recursively inspected |
| Exceptions and `extern.convert_any` / `any.convert_extern` | Payload/wrapper ownership protects GC objects across calls and collections (`exceptions_and_opaque…`) |
| `CoreContinuation` | Pending frames retain roots; ready, cancellation and dropping an abandoned call release them (`pending_operand…`, existing native-bridge tests) |
| Instance/global/element initialization, snapshots | Newly restored state owns independent roots; snapshot tests and full Core vectors are rerun |
| Store clone, cross-Store references | Admission domain sharing is not registry merging; foreign incoming references protect their origin allocations without rebilling |
| GC detachment, ordinary Drop and pool reuse | Detachment occurs under graph locks; finalizers/recycling occur after unlock; no stale references enter idle payload caches |

The private tests compare **256 seeded eight-node/two-edge graphs** with a separate
root-reachability oracle, including repeated edges, dead cycles and zero-root graphs.
They also check whole-attempt busy/poison deferral, foreign-lock exclusion, overlapping
collectors, clone registry boundaries, opaque-cycle conservatism and reentrant-safe finalizers.
The public concurrency regression performs 500 link/read/unlink rounds alongside 500
collections. These are executable contracts and stress evidence, not a formal proof of all
host programs or schedules. They do not grant permission to share arbitrary guest state as
independent WebAssembly agents.

## Intentional conservative boundaries

- Two Stores' separate registries can each own one half of a cycle. Both see an external
  incoming reference and may retain the cycle. No global traversal, automatic domain merge
  or transfer of byte charges is performed. The test-only union oracle is not a public API.
- A Store cloned before a later allocation does not automatically discover that allocation.
  Its domain statistics can include objects absent from its local tracking registry.
- Exception/function/host wrappers can hide ownership edges. Their strong references protect
  objects, but cycles involving opaque ownership may remain retained. Guessing arbitrary Any
  payload graphs would be unsound. There is no promise to reclaim every opaque/cross-domain cycle.
- Host identity (`GcReference`, equality, escaped Values) stays stable and non-moving.
  Explicit root/graph ownership redesign would need its own API and compatibility review.

## Decision for M22.3

**Choose non-moving, bounded candidate-batch collection first. Defer a generational nursery
and fully concurrent/incremental marking across mutable snapshots.** This is an engineering
decision for Wasmd's current Arc/weak-registry model, not a claim that this is the fastest
general-purpose GC design.

| Alternative | Fit and decision |
|---|---|
| Generational nursery | No allocation-survival measurements yet; ordinary Arc release already removes acyclic garbage. Requires ages, promotion, old-to-young remembered sets and barriers across every bulk/host mutation. Defer until measurements justify that complexity. |
| Pause the existing count/mark/sweep loops between objects | Reject: stale incoming counts and root transfers can invalidate reclamation; retaining MutexGuards across a yield can block guests indefinitely. |
| Fully concurrent/non-moving marking with barriers | Viable longer-term, but requires a coordinated root protocol, graph mutation protocol, publication ordering and finalization proof. Not safely enabled by an instruction-only write barrier. |
| Bounded candidate batches using the new graph transaction | Selected next baseline: resume bounded registry enumeration between calls; finish each admitted batch consistently without retaining locks across a yield. Treat cross-batch edges as external roots. |

Incremental tracing generally needs cooperation from root changes and graph writes; V8's
description illustrates the lost-edge problem and marking barrier, and its write-barrier
inventory distinguishes generational and marking responsibilities. These are design
references, not code copied into Wasmd. [V8 concurrent marking](https://v8.dev/blog/concurrent-marking),
[V8 write-barrier inventory](https://chromium.googlesource.com/v8/v8/+/HEAD/src/heap/WRITE_BARRIER.md).
The underlying collector/mutator cooperation requirement is also described in
[Dijkstra et al., EWD496A](https://www.cs.utexas.edu/~EWD/transcriptions/EWD04xx/EWD496A.html).

### Required M22.3 API and acceptance properties

The following requirements were recorded during M22.2. The subsequent implementation and
explicit release/scheduling contract are documented in [M22.3 bounded steps](M22_BOUNDED_GC_STEPS.md).

- Explicit work budgets must count inspected weak slots, candidate objects and visited Value
  slots, not only the number of collector calls. No hidden full-registry scan/sort/clone may
  precede a supposedly bounded step. A large array can exceed a step's edge budget by itself.
- Expose progress/idle/deferred/budget-too-small outcomes and retained work state. Never
  carry candidate locks across a scheduler yield or invoke host callbacks under them.
- Cross-batch cycles and oversized single objects must have an honest non-progress outcome;
  the embedder may explicitly request a larger/full collection. Never silently fall back to
  an unbounded full collection inside a bounded step or claim all large cycles were reclaimed.
- Detached-value destruction and Arc cascades require explicit treatment: an arbitrary host
  destructor cannot be constrained to a wall-clock deadline. Deferred release accounting must
  be visible, preserve budgets/root ownership and avoid recursive unbounded cleanup hidden
  behind a one-object work count. Do not call this hard-real-time GC.
- Cancellation, abandoned progress, pool teardown, stale weak entries and new allocations
  between steps need tests. Work-state overhead and queues must themselves be bounded.
- Test identical quiescent results versus full collection when a batch covers the graph,
  conservative retention otherwise, and safe progress after a caller increases its budget.
  Keep full collection as the explicit compatibility path; preserve deterministic fuel.

### Barriers and remembered sets for any later cross-step marking

These are prerequisites, **not implemented write barriers**:

1. All scalar and bulk reference stores in the inventory need one coherent mutation protocol.
   Marking must record/shade newly reachable children or invalidate/restart its snapshot before
   committing against stale incoming counts. Dirty-set exhaustion must invalidate the cycle,
   never drop a notification and continue sweeping.
2. Global/table/host-root publication, GcReference/Value clones, returned handles, exceptions,
   allocation and continuation suspension/resumption need a root-transfer protocol too. An
   instruction-only barrier cannot observe arbitrary host handle cloning/dropping.
3. Collector-owned pins and copied snapshot edges must be accounted separately from true roots.
   Epoch wrap, failed writes, self/overlapping copy, foreign domains and release ordering need
   adversarial tests before a stale snapshot is ever allowed to clear a Value.
4. A future generational collector additionally records old-to-young edges on every scalar/bulk
   store, promotion and host mutation. Remembered entries must remain valid across overwrite,
   reclamation and identity reuse. There is currently no age metadata or remembered set.

The existing synchronous transaction is the safety baseline for these future tests, not
evidence that any missing barrier or bounded scheduler already exists.
