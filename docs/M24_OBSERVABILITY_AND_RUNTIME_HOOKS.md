# M24: Observability and Runtime Hooks

M23 completed Core diagnostics. M24 adds optional runtime events without exposing guest data or changing execution semantics. The goal of no default observation overhead means no event creation, clock reads, queues, or callbacks when disabled; configuration branches cannot be called free and require measurement.

## Phased plan

| Phase | Deliverables and exit criteria | Status |
| --- | --- | --- |
| M24.1 | Dependency-free observers, Engine compile/instantiate completion; budgets, concurrency, reentry, panic, privacy, dual backends | Complete |
| M24.2 | Store/Core calls, host calls, traps, fuel; sync/async/Pending/cancellation/nesting; no per-instruction callbacks | Complete |
| M24.3 | GC steps/collection and pool admission/reuse/release state; notifications outside locks, fixed labels, lifecycle regressions | Complete |
| M24.4 | Separate metrics adapter: fixed histograms, counters, bounded snapshots; optional tracing/OTel in adapters only | Complete |
| M24.5 | Explicit embedding/CLI integration, off/on costs, negative/stress tests, specification regressions, final audit | Complete |

This milestone does not restore Kubernetes/WARI, default telemetry uploads, or external collectors. New adapter dependencies require MSRV/lock/compatibility checks without arbitrary runtime upgrades.

## M24.1 public contract

This section records initial M24.1 coverage/history. M24.2/M24.3 sections govern added coverage, Store ownership, and event fields. Budget, privacy, synchronous lossy-delivery, and panic-isolation principles remain.

`wasmd-runtime` defines `Observer: Send + Sync`, `ObserverHandle`, `RuntimeEvent`, and `ObserverStats`, reexported by `wasmd`, using only std. Enable explicitly through `Config::with_observer(Some(handle))`; default is None.

Each normally returning observed operation delivers at most one **completion event**, not paired start/end spans. Fields are limited to:

- `operation`: `Compile` / `Instantiate`.
- `artifact`: `Core` / `Component`.
- `outcome`: `Success` / `Failure`, without error prose.
- `elapsed_ns`: monotonic nanoseconds, saturating at `u64::MAX`, excluding the current callback.

Current label combinations: 2 × 2 × 2 = **8**. Time is a measurement, never a label. No names, module hashes, paths, WIT/import/export names, arguments, environment, sources, memory, exception values, or Store/Instance/Module references. Events are Copy; the core retains none and creates no queues/threads. Nested durations are inclusive, not disjoint CPU time; cross-thread chronological order is not guaranteed.

### Entry-point coverage

| Entry | M24.1 behavior |
| --- | --- |
| `Engine::compile` | One Core Compile, including decode/validate/backend preparation failures |
| `Engine::compile_text` | One Core Compile including text errors, no duplicate binary event |
| `Engine::compile_component` | One Component Compile; embedded Core/nested components not separately counted |
| `Engine::instantiate` | One Core Instantiate including link/resource/start failures |
| `Engine::instantiate_component` | One Component Instantiate including internal Core initialization |
| Portable `deserialize*` | Underlying recompilation emits Compile after cache checks; rejected cache checks emit nothing |
| Native deserialize, direct `Module::new` / `Component::new` | Uncovered; no all-path hook claim |
| `preinstantiate` / `InstancePre::instantiate` / low-level Instance / snapshot restore | Uncovered; future extensions need explicit contracts |
| Store calls, host, trap/fuel, GC, pools, CLI | Not integrated until later phases |

Ordinary Rust runtime unwind does not fabricate completion and is not swallowed by observers. Normal Err returns such as Wasm traps map only to Failure, preserving errors, fuel, and results.

### Budgets and delivery

`ObserverHandle::new(Arc<dyn Observer>, max_events)` budgets the **entire handle lifetime**. Config/Engine/handle clones share it, without per-module/Store/request/thread reset. Zero disables delivery; exhaustion is not a runtime error. New handles start fresh budgets. M24.1 Engine configuration is not hot-swappable; long-running collectors explicitly manage Engine/handle lifetimes, with hot replacement assessed later.

Synchronous callbacks run after operations return and internal locks release. A nonblocking atomic latch serializes each handle; active-callback reentry/concurrency drops events **without waiting on observer locks/queues** while ordinary work proceeds. Handles have independent budgets/latches. Callbacks may trigger runtime work but must not wait on mutually dependent callback/execution tasks. This lossy diagnostic channel is not exact auditing or lossless metrics; adapters must expose suppressed counts.

`attempted` includes panicking callbacks and never exceeds budget; `suppressed` saturates. Concurrent snapshots are not atomic across fields. Exhausted/quarantined suppression counts at entry, other suppression at delivery, so unwind prevents exact completion inference. Disabled mode retains only a branch; exhausted/quarantined paths skip clocks but still pay atomic suppression costs.

### Panic, trust, and lifetime

Observers are trusted host extensions, not sandboxes. Ordinary unwind panics are caught and permanently quarantine the handle without changing completed Ok/Err. Payload destruction has a second catch; extreme cases intentionally forget the second panic payload, at most once per handle, with host-controlled size and no absolute memory bound. Panic hooks still run/may print. panic=abort, abort, OOM, blocking, and external callback effects are excluded. Adapters must bound callback storage/queues; core cannot enforce callback duration/memory.

Handle Debug never calls observer Debug or reveals contents. In this phase Module/Store/Instance do not retain observers; applications must break their own observer→Engine→observer Arc cycles.

## Usage and acceptance

Runnable example: [observer.rs](../crates/wasmd/examples/observer.rs).

```powershell
cargo run -p wasmd --example observer --locked -j 1
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/check-m24-1.ps1
```

### M24.1 local acceptance (2026-09-06)

Windows x86_64 / Rust 1.85.1, serial `--locked -j 1`, without dependency additions/upgrades. Complete script passed; logs: `target/m24-1-acceptance/`.

| Gate | Result |
| --- | --- |
| Workspace all-features | 568 passed / 0 failed / 2 existing ignored, 63 targets |
| Facade + runtime no-default-features | 304 passed / 0 failed / 0 ignored, 22 targets |
| Observer tests | 15 tests × 20 rounds passed; compile/instantiate cover Interpreter/Cranelift |
| Workspace all-targets/all-features Clippy | `-D warnings` passed |
| Facade + runtime no-default-features Clippy | `-D warnings` passed |
| `cargo fmt --all -- --check` / `git diff --check` | Passed |
| M23 Rust DWARF fixture | Recompiled and explicitly enabled for regressions |
| Observer example | `completed operations: 2`; attempted=2 / suppressed=0 / panicked=false |

Targeted tests cover default-off/explicit disable, Core text/binary errors, Component compile/link errors, start traps, preserved errors/fuel/results, cache boundaries, 0/1/7 budgets/clones, normal/destructor panics, runtime unwind, same-thread reentry, active cross-thread callbacks, 8×100 concurrent budgets, and lifetimes.

The first gate found a new fuel test using Option instead of `set_fuel(u64)`. Correcting the test allowed a complete passing rerun. System PowerShell policy stayed unchanged; Bypass applied only to the acceptance process.

Full Core/Threads runners, platform CI, and benchmarks were not rerun; M23 history is not new M24 evidence. These belong to M24.5. No GitHub commits/pushes. **M24.1 complete.**

## M24.2: Core execution events

### Enablement and ownership

Adds `Store::set_observer(Option<ObserverHandle>)` / `Store::observer()`. Engine `new_store`, `new_pool_store`, and `new_allocator_store` inherit the Config handle; low-level Store new/default remain disabled. Using another Engine to instantiate does not replace existing Store policy. Clones share budgets, not continuations/start times/in-flight spans.

Core Call samples policy at **first valid resume**; HostCall at each dispatch start. Started observations independently retain original handles across thread moves/Pending. Store replacement/disable affects only later calls/dispatches; a subsequent host may use a new policy while outer Call uses the old. Stores/in-flight observations retain observers, but events retain no Stores, instances, code, or guest references. Replacing policy does not reset old shared budgets.

### Events and precise boundaries

| Event | Definition |
| --- | --- |
| `Call` | One CoreContinuation from first valid resume to Ready/synchronous-wait abort; internal Wasm/tail calls not separately counted |
| `HostCall` | One Core host dispatch attempt across ordinary, Caller, Store-aware, resumable, Future, Caller-Future forms; factory/polls/result checks combined |
| `Trap` | Structured Trap escaping one continuation, not one per faulty instruction/frame |
| `Fuel` | One terminal remaining-fuel snapshot if Store metering remains enabled; no changed metering points or instruction callbacks |

`Func::call`, `Instance::invoke`, start, and AsyncExecutor call/invoke share one boundary without wrapper duplicates. Component work through Core continuations is included, but **not full component call/resource scheduling hooks**; pure component hosts are not Core calls. Preinstantiation/pool/snapshot starts emit Call when entering Core, but no new Instantiate events for those lower-level paths. Direct set_fuel/clear_fuel/native_checkpoint/check_interrupt calls emit nothing; const/API/metering semantics remain, with Fuel/Trap summarized only at Core boundaries.

HostCall is a dispatch attempt that may fail during fuel/interruption, async-required, or factory checks before callbacks execute. Repeated internal host dispatches each produce an event. HostWithStore reentry creates independent continuations: internally handled failures leave inner Call/Trap Failure but outer HostCall/Call may succeed. Propagation emits one Trap per escaping continuation, not unique root failures. Wasm-caught exceptions emit no Trap for that continuation; host-thrown exceptions may still produce HostCall Failure.

Normal completion order: HostCall if any, Call, Trap on terminal error, Fuel if metered. Events are independent/lossy, not atomic batches; budgets, suppression, or panic can truncate sequences. Reentrant events may interleave, so no global contiguous ordering is guaranteed.

### Pending, cancellation, and error entries

- Repeated Pending emits no duplicate Call/HostCall/Fuel; elapsed time includes suspension/scheduling.
- Cancelled/epoch/fuel/call-depth restoration failures terminate existing observations without replaying host factories.
- Synchronous atomic-wait aborts share Ready finalization; atomic waits are not host calls.
- Resuming completed continuations emits nothing. Precreation errors such as arguments, missing exports, or expired weak instances start no continuation. Rejected executor admission/unexecuted queued work is not a Core call.
- Resuming with another Store is misuse: preserve prior finalization/cleanup, abandon observation, and fabricate no execution Trap for either Store. Dropping unstarted/suspended continuations also emits no callbacks or invented Cancelled.
- AsyncCall Drop only requests cooperative cancellation; workers observing it emit normal terminal events. Rust unwind emits no observation-Drop event, and executor task errors do not invent Core completions. Existing host-panic-to-Trap paths are observed normally.

### Fixed labels and measurements

RuntimeEvent adds `trap: Option<ObservedTrap>` and `fuel_remaining: Option<u64>`. Ten fixed trap categories: Fault, ResourceLimit, FuelExhausted, Cancelled, EpochDeadline, ProcessExit, ProcessSignal, Exception, Host, AsyncRequired. Process exit/signal remain distinct control categories, without numeric status/signal values. No error prose, exception tags/payloads, names, or arguments are read/formatted.

Conservative label bound: 6 operations × 2 artifacts × 2 outcomes × 11 optional trap values = **264**, with fewer valid combinations. elapsed_ns/fuel_remaining are measurements, never labels. Compile/Instantiate new fields are None; Call/HostCall/Trap error categories occur only on failures.

Call/HostCall duration spans sampled start to boundary completion, excluding its own observer callback. It is inclusive wall time, possibly nested callbacks, not CPU time. Trap/Fuel durations are zero and cannot be added to Call duration. Fuel outcome is Failure only for OutOfFuel; other terminal errors produce Success fuel snapshots. Hosts may return traps deliberately; categories are not root-cause proof.

Fuel is a **terminal remaining-value gauge**, not consumption: hosts/suspension may refill, clear, or enable it. Initial-minus-final is not reliable consumption; nested values cannot sum. Disabled observations do not read clocks, nor do exhausted/quarantined ones, though terminal suppressed atomics remain. Continuations gain two optional observation fields with nonzero structural cost; M24.5 measures performance.

### Callback safety boundaries

Completion notifications hold no additional observer queues/mutexes and do not invoke callbacks inside GC/pool locks or frame destructors. Core calls may already be inside host/component/embedder critical sections; outer callers may still hold locks. Keep observers short, preferably atomic updates or bounded nonblocking queue attempts, without waiting on the same Store/component or work dependent on current completion. Direct/cross-thread reentry can lose events. Async I/O/exporters belong to separate adapters, not runtime-started services.

### Example and acceptance

[execution_observer.rs](../crates/wasmd/examples/execution_observer.rs) uses fixed counters and prints guest results only after main's call completes; observers never output guest values.

```powershell
cargo run -p wasmd --example execution_observer --locked -j 1
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/check-m24-2.ps1
```

Expected: `result: [I32(42)]`, `call=1 host=1 trap=0 fuel=1`.

### M24.2 local acceptance (2026-09-06)

Windows x86_64 / Rust 1.85.1; complete final `check-m24-2.ps1` rerun passed. All Cargo operations serial `--locked -j 1`, without dependency changes. Logs/reports: `target/m24-2-acceptance/`.

| Gate | Result |
| --- | --- |
| Workspace all-features | 584 passed / 0 failed / 2 existing ignored, 64 targets |
| Facade + runtime no-default-features | 320 passed / 0 failed / 0 ignored, 23 targets |
| 20 targeted rounds | Each: 15 base observer + 16 execution observer + 15 Core backtrace, all passed |
| Workspace all-targets/all-features Clippy | `-D warnings` passed |
| Facade + runtime no-default-features Clippy | `-D warnings` passed |
| Format / git diff | Passed |
| Rust DWARF fixture | Recompiled/explicitly enabled for embedding regressions |
| Execution example | `[I32(42)]`; call=1 / host=1 / trap=0 / fuel=1 |
| Interpreter Core | 258 files, 65,294 directives passed |
| Cranelift Core | 258 files, 65,294 directives passed |
| Interpreter / Cranelift Threads | Each: 13 files, 551 directives passed |

All four reports have zero failed/disputed/deferred/skipped. Core normative/content manifests passed; Threads revision `cc535ada1aa21cfaa3cabf3ac73b89acef78a0a0` has a clean checkout. Full runners disable observation; enabled dual-backend comparisons are targeted tests, not observer-on full-suite results.

Development updated three M24.1 assertions for Store inheritance/start Call/Trap, used explicit PoolConfig fields, and corrected Clippy numeric formatting. First full gates stopped on missing Markdown backticks in an example-command comment; fixing it allowed a full passing rerun. Fuel points, cancellation/exception priority, GC/pool algorithms, and scheduling are unchanged. No remote CI, benchmarks, commits, or pushes; performance/final acceptance remain M24.5.

**M24.2 complete.**

## M24.3: GC and pool state

### Coverage and events

New `ObservedArtifact::Runtime` represents Store GC domains/shared pools unrelated to a Core/Component file. `RuntimeEvent.resources` is `Option<ResourceObservation>`, mutually exclusive fixed-size Copy GC/Pool snapshots retaining no modules, Stores, instances, memory, tags, or guest Values. Existing event resources remain None.

| Entry | Event and sampling point |
| --- | --- |
| `Store::collect_gc` | GcCollect after full collection, weak-registry compaction, accounting |
| Allocation-pressure full collection | Same GcCollect with pressure=true; not per allocation |
| `Store::collect_gc_step` | GcStep including Idle, Progress, PassComplete, Deferred, BudgetTooSmall, ReleaseRequired, InvalidBudget, entry interruption |
| `Store::release_gc_pending` | GcRelease after explicit release, including zero pins |
| `InstancePool::instantiate` / automatic allocator admission | PoolAdmission after admission/initialization returns; success, oversized/full pool, initialization failures |
| `InstancePool::observe_state(&handle)` / `InstanceAllocator::observe_state(&handle)` | PoolState with explicit cumulative snapshot under the same accounting lock |

Pending releases inside full collection **contribute to GcCollect released_pins**, without separate GcRelease. Read-only gc_stats/metrics/snapshot_metrics never callback; neither do GC-pass reset, allocation/individual Arc release, or trim_idle itself. Snapshot-cache statistics retain existing APIs without new image-cache events. Automatic allocator binding and explicit pools observe admission once; Core admissions in Components reuse it, not full component pool coverage.

### GC measurements and statuses

GcObservation includes shared-domain live_objects/live_bytes, current Store pending pins, full-collection scanned_objects/scanned_values/deferred, optional original GcStepReport, released_pins, and pressure. Counts, bytes, and time are measurements, never labels.

released_pins counts removed candidate pins, **not reclaimed objects**. Live values can change through other Stores/external roots in the shared domain, so adjacent differences are not exact collection amounts. Ledger snapshots copy under locks then unlock, without new atomic transactions across ledger/registry/step state. GcObservation.deferred describes only full collection; step Deferred uses step.status.

Ok(report) produces Success even for InvalidBudget, Deferred, or ReleaseRequired, preserving API control semantics without claiming reclamation. Entry Cancelled/EpochDeadlineReached emits one GcStep Failure with fixed trap category and step=None, preserving steps/progress/pending ownership and adding no Core Trap. Explicit release remains callable after cancellation. Destructor unwind does not fabricate GcRelease completion.

### Admission, reuse, and final release

PoolObservation.status has five fixed categories: Initialized, Exhausted, ReservationTooLarge, InitializationFailed, Snapshot. metrics snapshots existing PoolMetrics plus `released: u64`, incremented once when the last Reservation owner drops, saturating. This is normal pool accounting available even without observers.

Lease Drop is not a refund: cloned Instances, escaped memory/table/functions, and failed initialization retained by Stores may keep budgets. Final Reservation Drop updates balances/counters under the existing lock, **without callbacks, observer retention, or queued events**. Existing allocation caches still account reuse hits/misses/evictions without per-event callbacks.

Release/reuse delivery is therefore **cumulative snapshots, not lossless state-change streams**. Applications call observe_state at safe boundaries or observe changes in later admission metrics. Repeated released=1 snapshots still mean one release, not two. Concurrent snapshots include other requests and are not per-request deltas. Separate pools through bounded application adapters; core generates no pool IDs, paths, hashes, or high-cardinality labels.

### Locks, destruction, and default costs

GC notifications follow candidate-graph/ledger unlock; PoolAdmission follows initialization, Attempt failure accounting, and image-cache critical sections. PoolState releases snapshot guards before delivery. Probes verify callbacks can read the same ledger, acquire candidate locks, read allocator snapshots, and reenter pool metrics/trim. Same-handle nested delivery remains lossy. Guarantees concern only locks held by observed boundaries, not outer embedder/host locks.

PoolStore Drop's existing cleanup calls full GC, so it first removes observer policy, retaining local handle ownership while disabling cleanup callbacks. Explicit collect still notifies; ordinary Store/lease/memory/Reservation/GC-charge Drop gains no on_event. Applications remain responsible for observer destruction/effects/Arc cycles; trusted callbacks are not sandboxes.

Disabled observation builds no resource snapshots, acquires no extra ledger/pool snapshot locks, and reads no **observation timer**; existing GC pause timing remains. Exhausted enabled mode skips clocks but still captures fixed snapshots and updates suppressed, so it is not free. RuntimeEvent gains a fixed resource union and PoolMetrics a cumulative count; M24.5 measures sizes/off/on costs. GC candidate/budget/collection, pool capacity/reuse, fuel, and cancellation priority remain unchanged.

Label domains are fixed enums/booleans: 11 operations, 3 artifacts, 2 outcomes, 11 optional traps, 3 resource kinds, 8 optional GC step statuses, 2 each pressure/deferred, 6 optional pool statuses. Only applicable event labels are used; no counts/bytes/time. M24.2's 264 bound described its earlier event scope, not all M24.3 events.

### Example and acceptance

[resource_observer.rs](../crates/wasmd/examples/resource_observer.rs) updates fixed atomics only, without callback I/O, assigning cumulative released instead of adding it.

```powershell
cargo run -p wasmd --example resource_observer --locked -j 1
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/check-m24-3.ps1
```

Expected output: `gc=1 admission=1 snapshot=1 released=1`.

### M24.3 local acceptance (2026-09-06)

Windows x86_64 / Rust 1.85.1; complete check-m24-3.ps1 passed with serial `--locked -j 1`. No dependency changes; logs: `target/m24-3-acceptance/`.

| Gate | Result |
| --- | --- |
| Workspace all-features | 597 passed / 0 failed / 2 existing ignored, 65 targets |
| Facade + runtime no-default-features | 333 passed / 0 failed / 0 ignored, 24 targets |
| 20 embedding rounds | 91 tests each: base/execution/resource observers, backtrace, GC policy/steps, pools |
| 20 low-level GC-lock rounds | 2 each: callbacks outside graph/ledger locks, no fabricated destructor-unwind completion |
| Dual-configuration Clippy | Workspace all-targets/all-features and facade/runtime no-default passed `-D warnings` |
| Format / git diff | Passed |
| Rust DWARF fixture | Recompiled/explicitly enabled for regressions |
| Example | `gc=1 admission=1 snapshot=1 released=1` |
| Interpreter / Cranelift Core | Each: 258 files, 65,294 directives passed |
| Interpreter / Cranelift Threads | Each: 13 files, 551 directives passed |

All four reports have zero failed/disputed/deferred/skipped. Core normative/manifest checks passed; Threads pin verified and checkout unchanged. Full runners disable observers; targeted tests cover observation, not full observer-on results.

11 new resource integrations and 2 low-level probes cover full/step/release, pressure, empty/invalid budgets, pending-release requirements, interruption, retained events without guest roots, full/oversized/failed pools, delayed refunds from escaped memory, reuse/trim, no PoolStore Drop callbacks, outside-lock image/accounting reads, exactly 160 refunds for 160 concurrent reservations, repeated snapshots, reentry suppression, and preserved results on exhaustion/panic. M24.2 explicit-GC regression now checks GcCollect alongside prior execution order.

No remote CI, benchmarks, commits, or pushes. Size/enabled costs remain M24.5. **M24.3 complete; next M24.4 separate metrics adapter. Parent M24 remains incomplete at this stage.**

## M24.4: Independent bounded metrics adapter (complete)

Adds wasmd-observability without reverse runtime/facade dependencies or changed defaults. Public entries: Metrics::new(max_events), observer(), snapshot(); snapshots support fixed rows, traversal, and schema-defined numeric access. Full usage: [metrics adapter](M24_METRICS_ADAPTER.md).

- 66 operation/artifact/outcome groups, 10 latency buckets, saturating event/duration counts, 10 escaping-trap categories. Instantaneous Trap/Fuel/PoolState emit no fake latency; inclusive duration is not CPU time.
- Fixed Snapshot; latest fuel/GC/pool reports are assigned, not accumulated repeatedly. Shared pools/domains retain last resource values; applications bound scopes without unlimited identity labels.
- Callbacks do not wait for locks, allocate event/label containers, export, or access networks. Contention/poison loses events with dropped/rejected/suppressed/panicked health data. Not exact auditing.
- tracing explicitly exports snapshots, not fabricated execution spans. OTel is a fixed u64 Gauge bridge with at most 683 cumulative-bucket points, not native Histograms/Counter deltas. Applications export outside guest callbacks and manage providers/SDKs/order/scheduling/transport.
- Reuses tracing 0.1.44 and adds OTel API 0.32.0 without SDK, both defaults disabled; Rust remains 1.85.1. Blockwise checks preserve every prior lock package/dependency, adding only local adapter/OTel API. Three automatically reselected Windows transitive dependencies were restored and tests rerun with the final lock.

### M24.4 local acceptance (2026-09-06, Windows x86_64)

Rerun command:

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/check-m24-4.ps1
```

| Check | Result |
| --- | --- |
| Workspace all-features (final lock rerun) | **612 passed / 0 failed / 2 existing ignored**, 69 targets |
| Facade + runtime + adapter no-default-features | **346 passed / 0 failed / 0 ignored**, 28 targets |
| tracing-only / opentelemetry-only | 14 passed each, independent strict Clippy |
| Adapter all-features | 15 new tests: 10 aggregation/boundary + 3 embedding + 2 export bridges |
| 20 stress rounds | Each 15 adapter + 91 embedding + 2 GC-lock probes, all passed |
| Clippy / fmt / git diff / rustdoc | Workspace/minimal `-D warnings`, single-feature Clippy, format/docs passed |
| Default normal graph | runtime/types/validation only, no tracing/OTel/SDK |
| Real Rust DWARF | Rebuilt/enabled, including final-lock workspace rerun |
| Metrics example | `[I32(42)]`, `calls=1 samples=1 suppressed=0 dropped=0` |
| Interpreter / Cranelift Core | Each: **258 files / 65,294 directives** passed |
| Interpreter / Cranelift Threads | Each: **13 files / 551 directives** passed |

All four reports have zero failed/disputed/deferred/skipped. Core text/Threads pins are unchanged and Threads clean. Runners disable observers; targeted tests cover enabled mode, not full observer-on specification/performance claims.

Logs: `target/m24-4-acceptance/`; final workspace evidence: workspace-final-lock.log, standard script output: workspace.log. Units cover exact bucket boundaries/0/MAX/overflow, budgets/clones, busy/poison loss, concurrent snapshot consistency, no guest labels, extreme GC/pool values, repeated cumulative snapshots/export values, export reentry/exceptions, and core-isolation boundaries. Full semantic validation of arbitrary custom events is not claimed.

No remote CI, benchmarks, commits, or pushes. **M24.4 complete. Next M24.5: explicit embedding/CLI integration, off/on costs, final audit; parent M24 remains incomplete at this stage.**

## M24.5: Explicit CLI integration and final acceptance (complete)

Adds `run --metrics PATH [--metrics-events N]`, including component runs. Default-off, new files only, bounded terminal JSON outside guest paths. Success/errors/timeouts/nonzero WASI exits are preserved; export failure warns best-effort, with no Drop/panic export. Periodic serve collection/HTTP scrape are excluded. Adds application-managed budget-window examples and off/noop/zero/metrics cost benchmarks.

Windows x86_64 / Rust 1.85.1: workspace **622 passed / 2 existing ignored**, minimal **346 passed**; **91 embedding + 15 adapter + 7 CLI + 2 lock probes** per round × 20 passed. Strict Clippy, formatting, docs, DWARF, examples passed. Both backends: Core **65,294** and Threads **551** directives each, zero failed/disputed/deferred/skipped. Release **180 measurement cells** and 10 checker negatives passed, with raw samples/provenance/gates archived. Observation has measurable cost; zero overhead is not claimed.

See [final acceptance/coverage](M24_FINAL_ACCEPTANCE.md) and [cost evidence](M24_OBSERVABILITY_COST_EVIDENCE.md). No commits, pushes, or remote CI. **M24.5 and M24 complete; next M25 stable C API and multilanguage binding foundations.**
