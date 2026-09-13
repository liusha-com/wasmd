# Wasmd 1.x Roadmap for a Leading WebAssembly Runtime

> Status: in progress
> Created: 2026-08-27
> Current version: Wasmd 1.0.0
> Core baseline: `WebAssembly/spec@fc209c5ed8afc4dfeb9252024d217da3376c7a6f`

## 1. Goals

Wasmd 1.0 implements parsing, validation, instantiation, and interpretation for the locked Core 3.0 baseline, with WASI Preview 1, stable Rust APIs, CLI, resource limits, specification tests, fuzzing, and release hardening. Beyond instruction coverage, 1.x aims to build a leading runtime meeting these requirements:

1. **Standards first**: Component Model, WIT, Canonical ABI, versioned WASI, without private guest ABIs.
2. **Verifiable correctness**: retain the reference interpreter; continuously differential-test optimized backends.
3. **Secure defaults**: no ambient/environment or network permissions, bounded resources, untrusted external inputs.
4. **Measurable performance**: fixed compilation/instantiation/call/memory/concurrency benchmarks and regression budgets.
5. **Production operations**: async execution, pooling, diagnostics, backtraces, metrics, tracing, stable embedding.
6. **Portable ecosystem**: cross-language component composition and standard wasi:http services.

## 2. Baseline and confirmed gaps

The 2026-08-27 table is a historical starting snapshot, not the current complete support inventory. See [M17](M17_ASYNC_WASI_03.md) for later WASI 0.3.0 acceptance. [M28: WASI 0.3.1](M28_WASI_031.md) was added on 2026-09-07 and prioritized by the user without waiving M25.5 or platform acceptance.

Executed against the worktree on 2026-08-27:

```text
cargo test --workspace --all-features --locked
```

Result: **105 passed, 0 failed**. 1.0 release evidence remains 258 Core WAST files, 65,294 directives, zero failures/skips.

| Area | Baseline status | Target | Priority |
|---|---|---|---|
| Core 3.0 | Complete locked baseline passes | Continuous upgrades, configurable features, independent proposals | P0 |
| WASI 0.1 | Common command/filesystem APIs | Complete surface, rights, official tests | P0 |
| Component Model | Registry analyzes; runtime cannot execute | Parsing, validation, linking, composition, Canonical ABI | P0 |
| WASI 0.2 | Unimplemented | wasi:cli, wasi:io, filesystem, clocks, random | P0 |
| Standard HTTP | Preview 1 file-exchange service profile | wasi:http/proxy / incoming-handler | P0 |
| WASI 0.3 | M17.7 HTTP complete | Native async functions/future/stream/cancellation/backpressure; cross-task completion M17.8 | P1 |
| Backends | AST interpreter without unsafe | Optimized bytecode interpreter + optional JIT/AOT | P1 |
| Instance management | Fresh instantiation | Preinstantiation, pools, snapshots/COW, concurrency quotas | P1 |
| New Core proposals | Shared/custom page sizes rejected | Maturity-based gates for threads/atomics, etc. | P1 |
| GC | Correctness-first cycle-aware tracing | Generational/incremental candidates, barriers, pause metrics | P1 |
| Async embedding | Synchronous hosts | Async Stores/hosts, cooperative yield | P1 |
| Debugging | Structured stage errors | name/DWARF, backtraces, dumps, source maps | P2 |
| Observability | WASI audit events | Hooks, low-cardinality metrics, tracing/OTel | P2 |
| Multilanguage embedding | Rust API | Stable C ABI for language bindings | P2 |

## 3. Optimization inventory

Status markers: `[ ]`, `[~]`, `[x]`.

### P0: Standards, compatibility, and foundational boundaries

- [x] **M13: Engine capabilities and backend boundaries**
  - Public queryable WasmFeatures with explicit Core proposal enable/disable.
  - ExecutionBackend retaining reference interpreter and stable future-backend boundaries.
  - Cache keys include feature profiles, backend versions, and metering versions.
  - inspect JSON reports required/enabled features; disabled features return stable errors.
- [x] **M14: WASI 0.1 completeness and filesystem hardening**
  - Complete fd/path metadata, rights, directory traversal, links, times, allocation.
  - Directory-handle resolution reduces check/use races.
  - Official/interoperability matrices and consistent platform errno mappings.
- [x] **M15: Component Model MVP, WIT, and Canonical ABI**
  - Independent component crates for binary parsing/validation.
  - Records, variants, flags, enums, options, results, lists, strings, resources.
  - lift/lower, realloc, post-return, handles, component linker.
  - WIT worlds, composition, structured import/export queries.
  - M15.1 complete: component types/binary crates, pinned binary version/layer, bounded section envelopes, embedded Core Modules, recursive Components, public Engine APIs.
  - M15.2 complete: full type validation, independent indices, resource identity/subtyping, alias/instance/canonical/start checks, typed APIs/CLI inspection.
  - M15.3 complete: WIT packages/interfaces/worlds, use/include, SemVer, local deps graphs, shared type arenas, stable diagnostics, Engine/CLI validate/inspect.
  - M15.4 complete: memory32/64 layouts, alignment/padding, flat signatures/variant joins, indirect 16-parameter/1-result transfer, encodings, memory/realloc/post-return plans, type-safe host values.
  - M15.5 complete: linker, Core wiring, synchronous trampolines, indirect memory/realloc, generational handles, borrow scopes, destructors, post-return state machines, Engine/CLI execution.
  - M15.6 complete: WIT binding, nested composition, lexical outer aliases, caches/CLI contracts, pinned upstream runner, alignment/realloc hardening, aggregate resource limits. Runner retains explicit cross-component resource/async failures as later baselines.
  - M15.7 complete: cross-component own/borrow transfer, nominal types/destructor provenance, instance eq aliases, outer type projection. All 1,043 locked synchronous directives pass; 389 async/GC directives explicitly assigned to M17, no failures/hidden skips.
- [x] **M16: WASI 0.2 and standard wasi:http**
  - Stable wasi:cli/command, io, filesystem, clocks, random.
  - wasi:http/proxy / incoming-handler replaces file exchange as the long-term HTTP ABI.
  - Migrate registry.wasm to standard component services.
  - M16.1 complete: imported-instance hosts, deny-by-default Wasi02Ctx, CLI environment/exit, stable/insecure random foundations, real run --wasi-02 execution.
  - M16.2 complete: wasi:io errors/pollables, all synchronous stream operations, splice, write permits/capacity, explicit stdio/terminal projections, generic host payloads destroyed with guest-owned handles.
  - M16.3 complete: capability filesystem preopens/descriptors, files/directories, metadata/timestamps, explicit wall/monotonic clocks, timers, deterministic clocks, CLI --dir projections.
  - M16.4 complete: command autodetection, nested run invocation, result-to-exit mapping, typed process-exit across lower/Core, stdout/stderr forwarding before exit.
  - M16.5 complete: synchronous HTTP resources, deny-by-default outgoing handler, authority allowlists, serve hosting of proxy handlers; bounded headers/bodies/fuel/deadlines. Preview 1 remains migration compatibility only.
  - M16.6 complete: full Registry compiled to wasm32-wasip2 exporting wasi:http/incoming-handler@0.2.4; UI, APIs, persistence, Component/WIT analysis verified end-to-end through standard resources without file exchange.
  - M16.7 complete: machine-checkable 0.2 inventory, positive/negative HTTP fixtures, resource/capability/cancellation/limit attacks; 1,043 Component directives, dependency policies, SPDX, interface contracts, reproducible archives in release gates.

### P1: Async execution, performance, and concurrency

- [ ] **M17: Async Store and WASI 0.3**
  - Async host/import/export calls and cooperative yield.
  - WASI 0.3 async functions, `future<T>`, `stream<T>`, cancellation, backpressure.
  - No implicit async conversion of synchronous APIs; types/errors state constraints.
  - M17.1 complete: runtime-neutral Future, fixed workers, exclusive Store transfer/return, cancellation/cancel-on-drop, panic isolation, checkpoint-based cooperative yield. Sync APIs do not yield by default; async hosts/suspendable Core frames follow M17.2.
  - M17.2 complete: typed async hosts/linker imports, owned Caller/arguments, Waker-driven frame suspension/resumption, cancellation/epoch wakeups, synchronous `AsyncRequired`. Component continuations follow M17.3.
  - M17.3 complete: Component `call_async`/`invoke_async`, prescheduling reservations, reentry exclusion across suspension, typed outcomes, automatic post-return, cancellation/trap/panic-safe activation/pending/resource cleanup. Futures follow M17.4.
  - M17.4 complete: all future intrinsics, bounded generational readable/writable endpoint tables, single-value rendezvous, completion events, four statuses, scalar/dynamic payloads through canonical memory/realloc.
  - M17.5 complete: all stream intrinsics, typed batches, progress/backpressure, cancel/drop lifetimes, generational handles, waitable-set join/poll/wait and events. Cross-task transfers/subtask events/upstream async completion follow M17.8.
  - M17.6 complete: separate pinned 0.3.0 host/inventory, CLI environment/exit, system/monotonic clocks, random, filesystem capabilities, async timers, `--wasi-03`, discovery. HTTP/stream-bearing cross-component transfer follow M17.7/M17.8.
  - M17.7 implements `wasi:http@0.3.0` types/client/handler, stream bodies, transmission/trailer futures, outbound grants/limits, hosted inbound services. General cross-task transfer follows M17.8.
  - M17.8 complete: separate async profile, typed structured future/stream registration, native task.return, callback subtasks, STARTING/STARTED/RETURNED, backpressure/deferred argument decoding, prestart cancellation, waitable/endpoint lifecycle checks, synchronous lower resumption after callback task.return, zero-length handshakes, partial-copy progress/buffer reclamation, 28-bit handles, cancellation/epoch wait interruption. Explicit Core stack continuations, stackful/synchronous lift scheduling, suspendable synchronous copies, exclusive nonempty callback-stack admission, and component-local endpoint/set/subtask spaces are integrated. Cooperative threads, nominal resource identity/substitution, lazy payload copying, cross-task borrowing, poisoning, post-return guards, and stdio/file streams are implemented/tested. Sync: 1,118 passed, 0 failed/deferred; async follows normative text. Compound resource transfer rolls back transactionally; exports enter indices in section order; append uses OS handles. Async: 259 passed, 0 failed, 55 normative-prose disputes, 0 deferred/skip; exact inventory: `docs/M17_8_SPEC_DISCREPANCIES.md`. Current host grants no networking.
- [x] **M18: Compact bytecode and optimized interpreter**
  - Lower validated modules to compact IR with resolved branches/types.
  - Consolidate fuel checks, reduce Value boxing/dispatch, preserve precise instruction traps.
  - Continuous AST differential tests using specification, random, application vectors.
- [ ] **M19: Optional Cranelift JIT/AOT**
  - Separate feature/crate, preserving default portable-interpreter safety claims.
  - Verify machine-code signatures, targets, CPU features, versions, integrity.
  - Equivalent fuel/epoch/traps/GC roots/host boundaries.
  - Isolate required unsafe to minimal executable-memory boundaries with invariants.
  - M19.1 complete: optional `wasmd-cranelift`, Cranelift 0.116.1, real JIT calls, PIC AOT objects, target/version/SHA-256, single-file unsafe. No arbitrary-Wasm native claim; lowering, Store bridges, signed caches, differential gates follow M19 documentation.
  - M19.2 complete: strict straight-line pure-integer lowering, optional backend, per-function M18 fallback, actual module coverage, exact fuel/yield protection.
  - M19.3 complete: native arithmetic shares Store/instruction checks with calls/memory/tables/globals/GC/continuations. Components precompile/share nested Core modules. Coverage distinguishes fully native/hybrid/interpreted; full-JIT value-stack/trap-priority fixes. Stateful instructions remain interpreted.
  - M19.4 complete: per-instruction native checkpoints and Core Ed25519 machine-code caches with explicitly trusted keys; source/IR/code/CPU/target/version verified before direct function loading. Whole-component native caches absent; comprehensive differential/platform/performance acceptance remains M19.5; M19 open.
  - M19.5 adds three-backend differential tests, system-linked AOT execution, backend-selectable Core tools/coverage, release benchmarks. Windows interpreter/hybrid each 65,294 passed, 0 failed. Linux/macOS/x86_64/ARM64 CI configured but unrun; release acceptance unchecked.
- [ ] **M20: Instance pools, preinitialization, snapshots**
  - Separate preinstantiation/link plans/per-instance state.
  - Pool memory/table/stack/GC storage with concurrency/reservation limits.
  - Read-only initialization snapshots and safe COW restore.
  - Server cold/warm/high-concurrency benchmarks.
  - Five phases: prelink, admission/leases, allocation reuse, snapshots, serving; see `docs/M20_INSTANCE_LIFECYCLE.md`. M20.1 complete: `Engine::preinstantiate` / `InstancePre` reuse bindings/immutable types, with independent module state/start per Store. 336 workspace tests and two full Core runs on interpreter/hybrid pass. No live reuse/snapshot restore at this checkpoint; parent unchecked.
  - M20.2 complete: `InstancePool` / `InstanceLease`, atomic slots/logical memory-table budgets/metrics. Reservations follow resources, exports, continuations, failed instances; no pool lock during initialization. 346 workspace/full dual-backend Core tests pass. No live-instance reuse or inclusion of host imports, GC/stacks, process RSS in capacity promises.
  - M20.3 complete: bounded memory/table/locals/operand/GC-payload/tracing-slot reuse; zero bytes/clear references on release, exported handles/continuations prevent early reclamation. Pool Stores receive fresh identity/fuel/cancellation/deadline, cancel waits/clean failed instances/unreachable cycles at destruction. No live-instance/GC-object reuse.
  - M20.4 provides in-process snapshots tied to original plans/backends, excluding imports/start/GC-constructing initializers. Checks payload budgets/Store policies; whole-buffer COW, index-rebound functions, independent globals/tables/passive segments.
  - M20.5 adds `serve --lifecycle fresh|pool|snapshot`, shared cross-request/nested-component admission, bounded image caches. Context/imports/Stores/live instances remain per-request. Bounded workers/queues, 503 capacity, initialization-to-handler cancellation timing, JSON metrics; real HTTP/cold/warm/concurrency/p95/p99/first-write COW benchmarks. Platform CI configured/unrun; parent unchecked. Local evidence: `docs/M20_INSTANCE_LIFECYCLE.md`.
  - Final M20.5 code passes standard ThinLTO release CLI, 15,600 warm Core requests, 306 real Registry HTTP checks, 50 release regressions. HTTP fix uses exact `wasmd-tiny-http 0.12.0-wasmd.1`; manifests/licenses/scheduling/unpacked archive builds pass, replacing workspace-only Cargo patches. Crate unpublished; remote platform evidence requires actual post-push runs.
- [x] **M21: Independently gated Threads, atomics, and future Core proposals (local acceptance)**
  - [Plan/contracts](M21_THREADS_AND_ATOMICS.md). M21.1 complete: default-off `shared-memory`, memory32/64 declarations/validation, synchronized reads/writes/growth, import typing, ownership. 387 workspace, 12 targeted × 20 rounds pass; both backends 65,294 Core, 0 failed/skip. No atomics/wait/notify at this checkpoint, not full Threads; no commits/CI.
  - M21.2 default-off `atomics`: 63 memory opcodes/fence, exact natural alignment, narrow CAS truncation, 65-bit effective addresses, cross-Engine/memory SC domains. Hybrid uses the same transactions, not direct native atomic lowering. 400 workspace, 11 tests × 20, both Core 65,294 pass; 8-thread counter=8,000, strict Clippy; no commits/CI.
  - M21.3 complete: default-off `atomic-wait-notify`, wait32/64/notify, atomic compare/enqueue, same-address notification, monotonic timeout, cancellation/epoch wakes, quotas/RAII. Pending retains nested stacks without duplicate fuel; sync waits sleep outside locks. 418 workspace, 15 × 20 tests, 4,000 compare/enqueue/notify and 4,000 timeout/notify races pass; both Core 65,294, strict checks. Example: `atomic-wait-notify: pending -> notified=1 -> result=0`. Executor remains bounded synchronous workers, not nonblocking/full Threads; no commits/CI.
  - M21.4 complete: `runtime_atomic_sites` static backend/CLI coverage, public `wasmd::CoreContinuation`, optional Cranelift test fixes. 23,940 per-fuel cases for 63 opcodes, call/value-stack limits, interruption effects, wait/notify traces, signed-cache restores pass; no direct native-atomic claim. 430 workspace, 156 interpreter tests; hybrid concurrency/signed-cache tests × 20 include 40,000 RMW and 10,000 cross-memory ordering rounds. Both Core 65,294 and strict checks pass; no commits/CI.
  - M21.5 complete: explicit Threads WAST profile, real OS child threads/independent Stores, child assertion aggregation, precise traps/cancellation, bounded admission/cleanup. Pin `cc535ada1aa21cfaa3cabf3ac73b89acef78a0a0`, 13 files bytewise SHA-256 checked; each backend 20 × 551 directives, zero failures/disputes/deferred/skips. 439 workspace, 172 interpreter, strict checks, both default Core 65,294 pass; defaults/pins unchanged. Script `scripts/check-m21-5.ps1`; [baseline](../spec/THREADS_BASELINE.md). Local Threads scope complete, without CLI/WASI spawn, native atomic lowering, or platform CI claims; no commits/pushes. Next **M22 GC performance/latency**.
  - Shared memory, atomic load/store/RMW/wait/notify/fence.
  - Explicit Store/Instance/Memory Send/Sync and agent-cluster semantics.
  - Custom page sizes/wide arithmetic remain separate future gated proposals, outside Threads completion.
  - New proposals must preserve default locked Core 3.0 profiles.
- [x] **M22: GC performance and latency management**
  - [Phased plan](M22_GC_PERFORMANCE_AND_LATENCY.md) complete under the selected nonmoving candidate-batch design. [Final scope/limits](M22_FINAL_ACCEPTANCE.md); historical phase results follow. **M22.1 complete**: preallocation object/logical-byte budgets, default 256 MiB `RuntimeConfig::max_gc_bytes`, unified instruction/constant constructors, failure rollback, lifetime budget return, shared clone ledger, `GcStats` / `Store::gc_stats()` for allocations/releases/pressure/scans/last-max-total pauses, direct pooled payload reuse. 451 workspace, 213 interpreter, 9 policy tests × 20, both Core 65,294/Threads 551, strict checks pass. `scripts/check-m22-1.ps1`, gc_telemetry; no commits/pushes/CI. No bounded-pause/barrier claim.
  - **M22.2 complete**: fixes inconsistent graph views from unlocking between incoming-edge/root/trace/clear phases. Consistent candidate transactions defer whole rounds on contention/poison, record deferred_collections, avoid external registries, and unlock before destruction/recycling. 8 private graph + 9 root/write tests; 468 workspace, 230 interpreter, three GC groups × 20, dual suites/strict checks pass. [Graph/root audit](M22_GC_GRAPH_AND_INCREMENTAL_DESIGN.md) records conservative cross-Store/opaque cycles. Nursery, barriers, remembered sets, bounded pauses absent; no commits/pushes/CI.
  - **M22.3 complete**: [bounded batches/explicit release](M22_BOUNDED_GC_STEPS.md). GcWorkBudget/GcStepReport/collect_gc_step limit weak slots/objects/Values, resumable enumeration, budget/contention deferral, cancellation/epoch checks without fuel. At most one pending batch per Store; release_gc_pending performs explicit unbounded destruction outside graph locks, not hidden full-heap or cross-Store Arc cascades in bounded steps. 482 workspace, 244 interpreter, five groups × 20, both Core 65,294/Threads 551, strict checks pass. gc_steps and scripts/check-m22-3.ps1; ordinary pressure/full collection/destruction may be unbounded, no hard-real-time claim; no commits/pushes/CI.
  - **M22.4 measured acceptance complete**: [method/evidence](M22_GC_PERFORMANCE_EVIDENCE.md). wasmd-gc-bench covers 7 deterministic workloads, two backends, pooled/unpooled, full/16-object/64-object batches, separately reporting scan/release/full cleanup/destruction. Three Release rounds: 252 cells, 7,560 samples, equal logical work; each backend passes 42 cells at 4,096 objects. Raw JSON/CSV/source/binary hashes archived. 485 workspace, 244 interpreter, strict checks, 6 corrupt-report categories pass. No general pooling-speedup/hard-real-time claim or default changes; no commits/pushes/CI.
  - **M22.5 and parent complete locally**: 487 workspace, 246 interpreter; five groups × 20 (840 repeated cases), new zero-Value/hard-limit/concurrent-root tests. Both Core 65,294/Threads 551, zero failures/disputes/deferred/skips; new Release 252 cells/7,560 samples, 6 corrupt-report categories pass. scripts/check-m22-5.ps1 and archived evidence. Generational GC, cross-step barriers/remembered sets deferred; no hard-real-time or platform CI claim. No commits/pushes; next **M23 debugging/backtraces**.
  - Measurable allocation bytes/objects and collector telemetry.
  - Generational/cross-step tracing evaluated with documented barrier/remembered-set prerequisites; current consistent-graph transactions accepted through root/write/concurrency tests, not claims of unimplemented barriers.
  - Bound individual GC work, record maximum pauses, preserve host-handle roots.

### P2: Production operations and ecosystem integration

- [x] **M23: Debug information, backtraces, and core dumps**
  - The [six-stage M23 plan](M23_DEBUGGING_AND_DIAGNOSTICS.md) covers bounded metadata → execution locations → Wasm backtraces → DWARF source mapping → CLI/core dumps → final acceptance. The documented Core scope is complete.
  - **M23.1 passed local acceptance**: `Module::debug_metadata`, bounded configuration, and structured diagnostics parse Core module/function/local/type/field/tag names and producers; `inspect` provides safe JSON output. Metadata errors do not affect valid Core execution or cache round trips; metadata is not used for optimization or permission decisions. Unknown extensions are conservatively skipped or preserved. All 496 workspace and 254 interpreter-only tests passed, with 20 rounds each of parser/API checks. Both backends passed 65,294 Core and 551 Threads directives, strict Clippy, and formatting checks. A WAT fuzz entry point and seeds were added; no extended fuzzing or cross-platform CI is claimed. No commit or push.
  - **M23.2 passed local acceptance**: Core function/instruction absolute byte offsets are disabled by default and have configurable budgets. `CoreContinuation::location()` retains precise portable instruction locations for suspended calls/atomic waits, distinguishing cross-module calls by compiled-code identity. Nested control, exceptions, indirect/reference/tail calls, and native hybrid fallback are supported; whole-function native PCs are not guessed. Budget exhaustion produces separate diagnostics; cache reloads collect locations under the receiving Engine's policy without changing execution, fuel, or cache format. All 508 workspace and 261 interpreter-only tests passed, with 20 rounds each of decoding/location checks. Both backends passed 65,294 Core and 551 Threads directives, strict Clippy, and formatting checks. See `scripts/check-m23-2.ps1` and the M23 document. No commit, push, or remote CI run.
  - **M23.3 passed local acceptance**: default-off Store-level Trap capture and active/terminal continuation backtrace APIs have bounded frame/byte budgets and a 1,024-frame hard limit. They distinguish Wasm, native functions, and opaque host boundaries while preserving typed Traps. Validation covers cross-module, indirect/reference/tail calls, exception unwinding, suspension/cancellation, host reentry, and asynchronous Futures. Successful/invalid resumes clear old diagnostics; failed return-value transfers do not retain returned callees, and saved traces hold no guest values or GC roots. All 525 workspace and 277 interpreter-only tests passed, including 20 × 14 backtrace checks. Both backends passed 65,294 Core and 551 Threads directives, strict Clippy, and formatting checks. See `scripts/check-m23-3.ps1` and the M23 document. No commit, push, or remote CI run.
  - **M23.4 passed local acceptance**: explicit `Module::source_map` provides bounded DWARF 2–5 file/line/column/function-name mapping. It reuses M23.2 instruction offsets and M23.3 backtrace identities without guessing native PCs or loading source files or external debug URLs. Reader clones/slices share parsing budgets; exhaustion, malformed data, cyclic references, overlapping ranges, and unsupported formats produce separate diagnostics. A real Rust `.wasm` resolves the caller to `dwarf_trap.rs:9` on both backends. All 536 workspace and 288 interpreter-only tests passed, including 20 × 9 source-map checks; both backends passed 65,294 Core and 551 Threads directives. Strict Clippy and formatting passed. The existing `gimli 0.31.1` reader was added as a direct dependency without upgrading packages. See `scripts/check-m23-4.ps1` and the M23 document. No commit, push, or remote CI run.
  - **M23.5 passed local acceptance**: Core `run --backtrace`, explicit name/source labels, and bounded `--coredump PATH` are available. Dumps default to numeric coordinates and partial Wasm state without guest values, using the tool convention format validated by an independent wasmparser. Files use create-new semantics without overwriting; budget/write failures preserve the original error and exit code, and unknown PCs are not represented as 0. Normal calls and call-stage WASI exits produce no dump; component/serve diagnostics are outside this stage. All 549 workspace and 288 interpreter-only tests passed, with 20 × 11 CLI and 20 × 9 source-map checks. Both backends passed 65,294 Core and 551 Threads directives and three strict Clippy/formatting configurations. See `scripts/check-m23-5.ps1` and the M23 document. Only a CLI dev-dependency edge to the existing wasmparser was added. No commit, push, or remote CI run.
  - **M23.6 passed local acceptance, completing parent M23**: 553 workspace and 289 interpreter-only tests passed, with 20 × 33 end-to-end, 20 × 11 CLI, and 20 × 4 decoding regressions. Both backends passed 65,294 Core and 551 Threads directives. Combined cancellation tests retaining maps/metadata/traces confirm that guest GC objects and host closures can be released. Four strict Clippy configurations and formatting passed. Local release cost evidence covers 156 cells / 4,680 batches with raw samples and provenance hashes; rejection tests for 10 malformed-report categories passed. No zero-overhead, full-process dump, or cross-platform acceptance claim is made. See [M23 final acceptance](M23_FINAL_ACCEPTANCE.md) and [cost evidence](M23_DIAGNOSTIC_COST_EVIDENCE.md). No commit, push, or remote CI run. Next: **M24: Observability and runtime hooks**.
  - Parse name sections, producers, and DWARF to map traps to functions/files/lines.
  - Provide stable Wasm backtrace APIs, CLI backtraces, and optional core dumps.
  - Apply decoding size, depth, and string limits to debug data too.
- [x] **M24: Observability and runtime hooks**
  - Staged plan and boundaries: [M24_OBSERVABILITY_AND_RUNTIME_HOOKS.md](M24_OBSERVABILITY_AND_RUNTIME_HOOKS.md).
  - [x] M24.1: dependency-free, budgeted observer and Engine Core/Component compilation/instantiation completion events. Workspace: 568 passed / 2 ignored; interpreter: 304 passed; 15 focused checks × 20 rounds, both Clippy configurations, formatting, and examples passed. Fixed labels, lossy concurrent/reentrant delivery, and panic isolation; no guest data is recorded.
  - [x] M24.2: Store/Core calls, host dispatch, and terminal trap/fuel events are integrated. Pending is not counted repeatedly; no per-instruction events or callbacks inside Drop. Workspace: 584 passed / 2 ignored; interpreter: 320 passed; 46 focused checks × 20 rounds, both Clippy configurations, formatting, and examples passed. Each backend passed 65,294 Core and 551 Threads directives, with failed/disputed/deferred/skipped all 0. Next: M24.3.
  - [x] M24.3: GC collect/step/release and pool admission/cumulative-state snapshots are integrated. Final resource refunds are counted separately from lease Drop; observers are not called in destructors or under internal locks. Workspace: 597 passed / 2 ignored; interpreter: 333 passed; (91 embedding checks + 2 lock probes) × 20 rounds, Clippy, formatting, and examples passed. Each backend passed 65,294 Core and 551 Threads directives, with failed/disputed/deferred/skipped all 0.
  - [x] M24.4: separate `wasmd-observability` crate, 66 fixed-label groups, 10 latency buckets, bounded lossy snapshots, and explicit tracing logs / OpenTelemetry Gauge bridge. No default upload or repeated summation of cumulative resource values. With the final lockfile, workspace: 612 passed / 2 ignored; minimal configuration: 346 passed; individual export features: 14 passed each; (15 adapter + 91 embedding checks + 2 lock probes) × 20 rounds, Clippy/formatting/rustdoc/examples passed. Each backend passed 65,294 Core and 551 Threads directives. Existing dependency versions and relationships are unchanged. See [metrics adapter](M24_METRICS_ADAPTER.md).
  - [x] M24.5: explicit bounded JSON snapshots for run/Core/Component, an embedding example with budget windows, and final audit. Workspace: 622 passed / 2 ignored; minimal configuration: 346 passed; (91 embedding + 15 adapter + 7 CLI checks + 2 lock probes) × 20 rounds, strict Clippy/formatting/docs/examples passed. Each backend passed all 65,294 Core and 551 Threads directives; 180 release cells and 10 validator negative tests passed. No default uploads, periodic serve collection, network SDK pipeline, or zero-overhead claim. [Final acceptance](M24_FINAL_ACCEPTANCE.md) / [cost evidence](M24_OBSERVABILITY_COST_EVIDENCE.md). M24 is complete; no commit, push, or remote CI run. Next: M25.
  - Hooks for compilation, instantiation, calls, host calls, traps, fuel, GC, and pool state.
  - Provide an observer trait without third-party dependencies; keep tracing/OpenTelemetry in adapter crates.
  - Metric labels must be bounded. By default, do not record arguments, environment values, path contents, or guest data.
- [ ] **M25: Stable C API and foundations for language bindings**
  - Staged plan and safety contracts: [M25_C_API_AND_BINDINGS.md](M25_C_API_AND_BINDINGS.md).
  - [x] **M25.1: Versioned C ABI foundation**. Separate `wasmd-c-api`, 10 v1 entry points, thread-bound integer handles, explicit ownership, fixed statuses/bounded error copies, Core numeric calls, and panic quarantine. Empty Linker and finite fuel by default; real Windows C11/C++17 DLL calls print `answer=42`. Workspace: 634 passed / 2 existing ignored; interpreter-only combination: 358 passed; both C API configurations: 20 × 12 each; strict Clippy/formatting passed. Each backend passed 65,294 Core / 551 Threads directives, with failed/disputed/deferred/skipped all 0. See [M25.1 acceptance](M25_1_ACCEPTANCE.md). No commit, push, or remote CI run. Continue with M25.2; parent M25 remains incomplete.
  - [x] **M25.2: Explicit configuration, signature queries, controlled host imports, and memory-copy interfaces**. ABI 1.1 has 18 symbols, preserving default denial in older entry points. Store-level callback/context lifetimes, BUSY reentry rejection, bounded copy/grow policies, and budget tests on both backends passed. Workspace: 640 passed / 2 existing ignored; interpreter-only combination: 364 passed; both configurations: 20 × 18 C API tests each. Real C/C++ DLL calls print `host=42 memory=ok`. Each backend passed 65,294 Core / 551 Threads directives, with failed/disputed/deferred/skipped all 0. [Safety contracts](M25_2_CONTROLLED_EMBEDDING.md) / [acceptance](M25_2_ACCEPTANCE.md). No commit, push, or remote CI run. Continue with M25.3.
  - [ ] **M25.3: Generated headers, ABI guards, and cross-platform dynamic/static library acceptance**.
    - [x] Rust AST header generation, independent ABI 1.1 inventory, rejection of signature/status/version drift, and layout assertions.
    - [x] Windows x86_64: workspace 647 passed / 2 existing ignored; interpreter-only combination 365 passed; both C API configurations 20 × 19 each; strict Clippy/docs/formatting passed. Each backend passed 65,294 Core / 551 Threads directives, with failed/disputed/deferred/skipped all 0.
    - [x] Windows/Linux x86_64: C11/C++17 dynamic/static linking and 18-symbol checks passed for both library configurations. Linux additionally passed 19 C API + 6 tool tests per configuration; this does not establish full-workspace Linux or MSRV acceptance.
    - [x] Native SDK candidate packages, per-file SHA-256 verification, and a three-platform/six-configuration CI workflow are implemented. Candidates are unsigned/unpublished; third-party license collections, SBOMs, and provenance for formal releases still need review.
    - [ ] Actual macOS hardware/runner acceptance. CI is configured only, with no commit/push/trigger; three-platform acceptance cannot be claimed.
    - The user confirmed that the Actions quota was exhausted: continue M25.4 locally without commits, pushes, or CI runs; macOS acceptance remains pending. Binding development can continue, but M25.3 stays open until real evidence is supplied; parent M25 is incomplete. [Implementation contracts](M25_3_ABI_AND_DISTRIBUTION.md) / [local evidence and remaining work](M25_3_ACCEPTANCE.md).
  - [x] **M25.4: First Python binding over the C ABI and Go/.NET integration contracts**. `bindings/python` provides a separate pure-Python development package with no third-party runtime dependencies. It explicitly loads trusted native libraries and checks versions/layouts/18 entry points, with deterministic close/with, thread/process restrictions, numeric bit patterns, host-callback lifetime and exception isolation, and memory copy/grow. No native GC finalizer or implicit WASI permissions. Windows CPython 3.12 / Linux CPython 3.11 each passed 3 configurations × 20 rounds × 26 tests. Windows offline wheel building/installation, examples on both platforms, and focused Rust C API tests in both configurations passed. Go/.NET are design contracts only; macOS, free-threaded Python, extended fuzzing, and cost evaluation are outside this stage's completion claim. [Usage](../bindings/python/README.md) / [integration contracts](M25_4_LANGUAGE_BINDINGS.md) / [acceptance](M25_4_ACCEPTANCE.md). No commit, push, or remote CI run. Next: M25.5. M25.4 follow-up hardening adds startup layout/missing-symbol diagnostics, six loader negative cases, and real process-isolation probes. Windows/Linux each passed 3 configurations × 20 rounds × 32 tests; spawn on both platforms and Linux fork rejection passed. [Follow-up acceptance](M25_4_FOLLOWUP_ACCEPTANCE.md) is archived separately, preserving the initial 26-test evidence.
  - [ ] M25.5: ABI freeze, extended fuzzing/lifetime/cost testing, and final acceptance.
    - [x] ABI 1.1 / 18-entry-point candidate audit and version/ownership/error compatibility policies.
    - [x] Lifetime/host-error replay, independent churn on 4 threads, and capacity recovery after failed compilation.
    - [x] Full Windows suite: 649 passed / 2 existing ignored; both C API configurations: 20 rounds × 21 tests each.
    - [x] Bounded Linux x86_64 ASan run: 601 seconds / 76,746 executions, no reported faults; not presented as extended testing evidence.
    - [x] Real Release C DLL consumer cost baseline: 9 cases × 30 batches × 2 backends, plus malformed-report rejection.
    - [ ] Multi-seed, hours-long/overnight fuzzing, actual macOS testing, and final ABI freeze sign-off.
    See [audit](M25_5_ABI_AUDIT.md), [cost](M25_5_C_API_COST_EVIDENCE.md), and [local acceptance and remaining work](M25_5_ACCEPTANCE.md). No commit, push, or Actions run; parent M25 remains open.
  - Opaque handles, explicit ownership, stable error objects, and ABI version negotiation.
  - C header generation, thread-safety rules, panic isolation, and cross-platform dynamic-library tests.
  - Python/Go/.NET bindings must use the C API or stable component interfaces.
- [ ] **M26: Multiple platforms and defense-in-depth hardening**
  - [x] M26.1: i686 / ARM64 / s390x-QEMU platform matrix and 256 MiB low-memory gates implemented.
  - [x] M26.2: bounded generated properties, little-endian/cache/out-of-bounds atomicity, resource-failure recovery, and concurrency stress tests.
  - [x] M26.3: structure-aware fuzzing, extended ASan workflow with 7 targets × 3 seeds, and evidence-retention scripts.
  - [x] M26.4: provenance/SBOM signing for final release archives, pinned Action SHAs, consumer identity verification, and local rejection drills.
  - [ ] M26.5: full platform CI, actual extended fuzzing, real release-signature verification, and maintainer sign-off on security-response drills.
    See [design and boundaries](M26_HARDENING.md), [local acceptance](M26_ACCEPTANCE.md), and [response drill](M26_SECURITY_DRILL.md). Implementation readiness does not replace external acceptance; parent M26 remains open.
- [ ] **M27: Continuous performance and compatibility governance**
  - [x] M27.1: fixed probes and real HTTP/RSS collection; PR base/head use identical workloads and toolchains.
  - [x] M27.2: AB/BA paired statistics, 15% practical threshold, sign-test correction across metrics, and rejection of noise/invalid data.
  - [x] M27.3: pinned Wasmd/Wasmtime/WAMR/Wasmer versions and digests, 11 behavior vectors, and raw per-case evidence.
  - [x] M27.4: per-PR workflow, build identities and digests, difference disposition, and rules preserving failure evidence.
  - [ ] M27.5: actual PR CI, threshold calibration over successive samples, and follow-up disposition of known cross-runtime differences.
    Fixed v2 calibration over 6 rounds, a minimal WASI-free reproducer, and Windows CI configuration are complete. Inconclusive results, actual CI, and maintainer disposition remain open; see [M27.5 record](M27_5_CALIBRATION.md). See [governance rules](M27_PERFORMANCE_AND_COMPATIBILITY.md), [local acceptance](M27_ACCEPTANCE.md), and [known differences](M27_KNOWN_DIFFERENCES.md). Comparisons detect changes; they do not rank performance across machines or engines.


## 4. Dependency order

New priority branch: **M28: WASI 0.3.1 compatibility upgrade**, without renumbering M26/M27.

- [x] M28.1: baseline/gap gates; 5 probes, 61 related regressions, strict checks passed. [Evidence](M28_1_BASELINE.md). Host remained 0.3.0 in this phase.
- [x] M28.2: Map types/WIT contracts.
- [x] M28.3: Map Canonical ABI and real calls.
- [x] M28.4: implements/external-id annotations/linking.
- [x] M28.5: 0.3.0/0.3.1 coexistence and CLI/HTTP integration.
- [x] M28.6: real application/toolchain interoperability.
- [x] M28.7: security, lifetimes, same-machine costs; extended fuzz separate from bounded evidence.
- [ ] M28.8: Windows/Linux x86_64 local matrices pass; macOS/native ARM64 pending. [Final record](M28_8_FINAL_ACCEPTANCE.md), no full compatibility claim.

See [M28 plan](M28_WASI_031.md) for scope, dependencies, phase exits. Hosts register 0.3.0/0.3.1; incomplete platform matrices prevent a full support claim.

```text
M13 Engine/feature/backend boundary
 ├─> M14 WASI 0.1 completeness
 ├─> M15 Component Model ─> M16 WASI 0.2 + wasi:http ─> M17 WASI 0.3 async
 ├─> M18 optimized interpreter ─> M19 JIT/AOT ─> M20 pooling/snapshots
 └─> M21 threads/proposals ────────┘

M15 ─> M22 GC evolution
M13 ─> M23 diagnostics ─> M24 observability
M13 ─> M25 C API
all milestones ─> M26 hardening + M27 continuous governance
```

Component Model and optimized backends can be designed concurrently, but new backends must enter through M13 feature/backend/cache boundaries. WASI 0.3 depends on Component Model/WASI 0.2 foundations, not direct Preview 1 emulation.

## 5. Shared milestone exit criteria

Every milestone requires:

1. Complete public APIs, implementation, positive/negative tests, security-boundary documentation.
2. Passing `cargo fmt --all -- --check`.
3. Passing `cargo clippy --workspace --all-targets --all-features --locked -- -D warnings`.
4. Passing `cargo test --workspace --all-features --locked`.
5. Locked Core conformance remains 65,294/65,294, zero failures/skips.
6. New standards use official tests or pinned vectors, not handwritten smoke substitutes.
7. Before/after benchmarks for hot paths; fuzz corpora for parsing/memory boundaries.
8. Default denial or explicit feature gates; no silent guest-permission expansion.

## 6. Initial M13 execution items

Commit in small steps, keeping the workspace buildable:

1. `[x]` Public WasmFeatures and stable IDs/names.
2. `[x]` Config feature profiles exactly matching the Core 3.0 default, with explicit configuration.
3. `[x]` Decoder/validator FeatureDisabled errors retaining offsets/paths. See [M13 Feature Profiles](M13_FEATURE_PROFILES.md).
4. `[x]` ExecutionBackend::Interpreter and queryable metadata; Config/Engine/Module share IDs/versions.
5. `[x]` Portable cache v2 includes feature/backend/metering identity; integrity/compatibility checked before decoding.
6. `[x]` JSON/human inspect distinguishes required/enabled features and backend/metering metadata.
7. `[x]` Minimal WAT for all 14 stable features: compile/instantiate/probe by default, stable rejection when disabled.
8. `[x]` Update API/CLI/cache/upgrade documentation. See [M13 compatibility guide](M13_ENGINE_COMPATIBILITY.md) for matrices and v1→v2.

## 7. Initial M14 execution items

1. `[x]` Exact descriptor base/inheriting rights/flags; all fd/path checks; fd_fdstat_set_rights only reduces permissions.
2. `[x]` Public WasiDirPerms/WasiFilePerms, read-only/explicit preopens; reject duplicate, invalid, overlapping, oversized/excess guest mounts at construction.
3. `[x]` cap_std::fs::Dir replaces canonicalize-then-use; open/metadata/create/rename/remove/unlink relative to open handles, with rename/symlink regressions.
4. `[x]` fd allocation/datasync/flags/size/times/pread/pwrite/readdir/renumber; positional offsets, cookies/short buffers, stdio renumbering, invalid flags tested end-to-end.
5. `[x]` path link/symlink/readlink/times/lookup flags; handle-relative operations with short-buffer, follow/nofollow, both-end rights, escape negatives.
6. `[x]` poll/event/proc_raise: mixed clock/fd subscriptions, exact layouts, bounded waits, per-subscription errno, deterministic timing, ProcessSignal isolation from native signals.
7. `[x]` Pin official/interoperability Preview 1 matrix; Rust runner executes 72 precompiled modules and generates 46-import evidence, zero skips for supported imports.
8. `[x]` Explicit socket capabilities through host-created/injected TCP descriptors; all four imports registered, default networking empty.

See [M14 WASI Preview 1](M14_WASI_PREVIEW1.md) for design, ABI inventory, TOCTOU limits, and acceptance.

## 8. Explicitly outside runtime Core

- Native Package, Registry, Orchestration control-plane protocols.
- Kubernetes, OCI, vendor-specific cloud APIs, private HTTP guest ABIs.
- Registry accounts, search, billing, UI.
- Marketing-oriented fast modes disabling validation, bounds, fuel, or security policies.

## 9. Upstream references

- WebAssembly proposals: <https://github.com/WebAssembly/proposals>
- WebAssembly Component Model: <https://github.com/WebAssembly/component-model>
- Component Model documentation/Canonical ABI: <https://component-model.bytecodealliance.org/>
- WASI releases: <https://wasi.dev/releases>
- WASI 0.3 release: <https://github.com/WebAssembly/WASI/releases>
- Wasmtime public capabilities: <https://docs.wasmtime.dev/api/wasmtime/>

These links track standards/engineering capabilities, not copied runtime internals. Acceptance remains based on pinned specifications, reproducible tests, and Wasmd security boundaries.
