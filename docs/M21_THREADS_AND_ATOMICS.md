# M21 threads, atomics and independent Core extensions

M21.1 establishes an **opt-in shared-memory foundation**; M21.2 adds non-waiting atomics;
M21.3 adds opt-in wait/notify and owned, interruptible suspension.
M21.4 integrates truthful backend coverage and executable differential gates.
M21.5 completes local acceptance of the opt-in shared-memory/atomic/wait-notify scope
against a pinned, unmodified upstream Threads suite. This is not a claim of all
thread-spawn APIs, future proposals, native atomic lowering or cross-platform acceptance.
No remote CI run, commit or push is part of this checkpoint. The M19/M20 remote acceptance
record is separate and remains at its last observed status.

## Delivery plan

1. `[x]` **M21.1 thread model and shared memory:** explicit feature gate, memory types,
   synchronized host access/growth, import identity, ownership and local regressions.
2. `[x]` **M21.2 atomic instructions:** load/store/RMW/CAS/fence, validation, alignment,
   little-endian access, bounds and sequentially consistent ordering.
3. `[x]` **M21.3 wait/notify:** waiter ownership, lost-wakeup prevention, timeout,
   cancellation, scheduler integration and shutdown cleanup.
4. `[x]` **M21.4 backend integration:** interpreter/Cranelift semantic equivalence,
   metering and concurrency differential coverage.
5. `[x]` **M21.5 acceptance:** specification vectors, stress tests and documented limits.
   Custom-page-size/wide-arithmetic work requires independently reviewed feature gates;
   none is implicitly enabled by this milestone.

## Compatibility baseline and scope

The locked Core 3.0 source at `D:\code\spec` remains the default baseline, with its
existing revision and content manifests unchanged. Threads additions are interpreted against
the [Threads specification](https://webassembly.github.io/threads/core/valid/types.html)
and [official proposal](https://github.com/WebAssembly/threads/blob/main/proposals/threads/Overview.md).
Shared memories require a declared maximum; sharedness must match at import binding.
The embedder, not a new Core instruction, creates and joins host threads.
The [Memory64 proposal](https://github.com/WebAssembly/memory64/blob/main/proposals/memory64/Overview.md)
describes composition with wider addresses. M21.1 accepts memory32 and memory64 shared declarations;
the latter requires both represented feature bits.

`WasmFeature::SharedMemory` has stable ID **14**, name **`shared-memory`**. It deliberately
does not use the name `threads`: this bit alone does not enable atomic opcodes. `WasmFeatures::CORE_3`
and `Default` remain exactly **0x3fff**, with 14 original features. `WasmFeatures::ALL`
includes implemented opt-in capabilities and must not be substituted for the default.
Required-feature analysis now starts from that complete capability set, avoiding false
reports that an extension needs every baseline feature. Portable cache identity includes
the feature bits, so the default Engine rejects an opt-in cache.

```rust
let config = wasmd::Config::new().with_wasm_features(
    wasmd::WasmFeatures::CORE_3.with(wasmd::WasmFeature::SharedMemory),
);
let engine = wasmd::Engine::new(&config);
```

This checkpoint exposes the opt-in through the embedding API. It does not add a CLI
`--threads` switch, a WASI thread-spawn interface, or an automatic worker/agent pool.
The CLI continues to use its existing default Core profile.

The low-level default memory decoder remains Core-only. Module decoding with the explicit
feature recognizes memory flags `0x03`/`0x07`; table flags do not gain sharedness. Missing
maxima, inverted limits, address-width overflow and custom page sizes fail. Direct AST
validation applies the same feature/limit rules. Explicit host `Memory::new` accepts a
shared `MemoryType` as a capability-creation request and validates its type before allocation;
it has no Engine feature profile and does not implicitly grant guest compilation permission.

## Agent and ownership contract (M21.1 foundation)

| Object | Rust contract | Embedding meaning |
|---|---|---|
| Engine / compiled Module | `Send + Sync` | Share immutable compilation and policy metadata. |
| Store | `Send + Sync`; execution takes `&mut Store` | One exclusive execution context; create a fresh Store for each concurrent agent. |
| Instance | `Send + Sync`; clone aliases state | Instantiate separately per agent; cloning is not an independent globals/tables/segment snapshot. |
| Memory | `Send + Sync`; clone aliases allocation | Explicit capability passed to agents; `is_shared()` reports the guest type, not Rust clone count. |

An **agent cluster is an embedding-defined capability-sharing group**, not an OS thread ID,
global singleton or new automatic scheduler. The host establishes membership by passing memory
handles to the Stores/instances it creates. M21.1 does not enforce a browser-origin policy,
provide an opaque cluster-ID API, or turn `Send + Sync` into permission to share all guest state.
Existing unshared Rust handles remain transferable for API compatibility; they never satisfy
a shared import. Embedders are responsible for using shared memories for their concurrent guest
agents, and for not sharing non-memory guest state through instance clones. Host callbacks retain
their own synchronization obligations. Existing cooperative Component threads are a different
execution facility, not an implementation of Core atomics or host thread creation.

Store cloning is not thread spawning or a safe way to subdivide budgets. Fresh Stores have
independent fuel, GC tracking, cancellation and call state. Sharing an Engine's epoch handle is
intentional; it does not merge those budgets. Sharing initialized memory does not suppress the
normal data-segment effects of each new instantiation.

## Memory safety, limits and lifecycle

The existing `Arc<Mutex<MemoryData>>` is the single synchronization boundary for host byte
access, guest loads/stores, size and growth. All paths copy bytes while locked; neither a
borrowed slice nor a raw backing pointer escapes. Vector relocation on growth is therefore
safe without pre-reserving the full declared maximum or introducing unsafe code.

`Memory::grow(delta)` returns the prior page count on success, `None` for limit/allocation
failure, and a trap for poisoned state. Successful growth publishes zeroed bytes to all
aliases and retains old contents. The creator's Store page ceiling and address-width ceiling
remain attached to the allocation; importing it through a different Store cannot enlarge that
grant. Imported resources remain host-owned capabilities, not newly allocated resources charged
again to each importing Store's pool. Type matching still checks current size, declared maximum,
address width and sharedness.

At M21.1, the mutex was a safe, conservative implementation foundation, **not** an exposed guest atomic
read-modify-write API. Separate `read` and `write` calls do not form an atomic transaction. No
lock-free, parallel-throughput or complete Threads memory-model conformance claim is made.
Wait/notify must release memory locks while parked and recheck registration atomically;
M21.3 below implements that contract.
M21.2's cross-memory ordering is specified separately below; it is not inferred merely from
per-memory locking.

Shared memories stay ineligible for initialization snapshots. Module-owned shared memory
exports retain M20 pool reservations until the final reachable handle is dropped. Ordinary
fresh allocation/reset paths remain in use; a live shared backing is never recycled to a new
instance. No guest state, pool limit or transport default is changed by enabling this feature.

## M21.1 local acceptance (historical checkpoint)

Verified locally on Windows x86_64 with locked dependencies and serial Cargo builds:

- Full all-feature workspace: **387 passed, zero failed**, one existing release-only
  benchmark intentionally ignored. Log: `target/m21-1-workspace-tests.log`.
- Shared-memory integration: **12 passed**, including the Cranelift bridge, plus a binary
  flag regression. Coverage includes default/AST/Component/cache gates, memory64, incompatible
  imports, creator-policy preservation, per-instantiation data effects, 8-thread disjoint
  writes, concurrent growth/zeroing and escaped-handle pool accounting.
- All 12 shared-memory tests also passed **20 consecutive stress rounds** (240 case runs),
  with fresh host threads and allocations each round. Last-round log:
  `target/m21-1-stress-last.log`.
- Strict workspace Clippy (`-D warnings`), formatting and whitespace checks pass.
- The executable example prints **`shared-memory: 42 + 42 = 84`**.
  Log: `target/m21-1-example.log`.
- The pinned Core source manifest passes unchanged: 258 files at
  `fc209c5ed8afc4dfeb9252024d217da3376c7a6f`.
- Full Core execution on **both interpreter and hybrid Cranelift**: **65,294 passed / 258
  files each**, zero failed, disputed, deferred or skipped directives. Reports:
  `target/m21-1-interpreter-core.md`, `target/m21-1-cranelift-core.md`;
  command log: `target/m21-1-core.log`. Hybrid conformance includes interpreter fallback;
  it is not a claim that every Core instruction is natively lowered.

No cross-platform result is claimed for this new code. No release performance assertion,
remote CI, commit, push or registry change is part of this checkpoint.

```powershell
cargo test --locked -j 1 -p wasmd --all-features --test shared_memory
cargo run --locked -j 1 -p wasmd --example shared_memory
cargo test --workspace --all-features --locked -j 1
cargo clippy --workspace --all-targets --all-features --locked -j 1 -- -D warnings
cargo fmt --all --check
cargo run --locked -j 1 -p wasmd-spec-test --features cranelift --bin wasmd-spec-test -- D:\code\spec\test\core target/m21-1-interpreter-core.md interpreter
cargo run --locked -j 1 -p wasmd-spec-test --features cranelift --bin wasmd-spec-test -- D:\code\spec\test\core target/m21-1-cranelift-core.md cranelift
```

The runnable [shared-memory example](../crates/wasmd/examples/shared_memory.rs) creates two
host threads with separate Stores/instances, writes disjoint words through one imported memory,
joins them and prints `shared-memory: 42 + 42 = 84`. Joining supplies the observation boundary;
the example does not emulate an atomic counter with racing non-atomic increments.

**M21.1 is complete locally (2026-09-05). Next: M21.2 atomic instructions.** The parent M21
remains open: atomic execution, wait/notify and complete Threads proposal acceptance are not
delivered by this checkpoint.

## M21.2 non-waiting atomics

### Implemented surface

`WasmFeature::Atomics` is stable feature ID **15**, name **`atomics`**, independent of
`SharedMemory`. The default Core profile remains **0x3fff**. Enable both bits when a module
uses both shared declarations and atomics; enable only `Atomics` for atomic access to ordinary
memory. There is still no CLI thread-spawn switch or WASI thread creation interface.

```rust
let config = wasmd::Config::new().with_wasm_features(
    wasmd::WasmFeatures::CORE_3
        .with(wasmd::WasmFeature::SharedMemory)
        .with(wasmd::WasmFeature::Atomics),
);
```

The implementation covers **63 memory opcodes (`0xfe 0x10..=0x4e`) and `atomic.fence`**:

- i32/i64 loads and stores, including unsigned packed 8/16/32-bit variants.
- add/sub/and/or/xor/exchange RMW and compare-exchange, with packed counterparts.
- Fence accepts exactly its reserved zero byte; unknown and malformed opcodes remain rejected.
  Wait/notify requires the separate M21.3 feature. Prefix subopcodes use the existing bounded
  u32 LEB reader.

`AtomicOpcode` is a checked type; unknown values cannot be constructed in a valid instruction
AST. Width/operand/result metadata is shared by validation and execution, while regression
expectations use a separate opcode/name/width table. Required-feature analysis, direct AST
validation, binary decoding and portable-cache compatibility all preserve the opt-in boundary.
Explicit memory indices, including explicitly encoded zero, also require `MultiMemory`.
Memory64 addresses require the existing `Memory64` feature.

### Semantic reference and traps

The [Threads execution specification source](https://github.com/WebAssembly/threads/blob/main/document/core/exec/instructions.rst)
and [validation specification source](https://github.com/WebAssembly/threads/blob/main/document/core/valid/instructions.rst)
are the compatibility reference, not the behavior of an unrelated engine:

- Validation requires exactly natural alignment, existing memory and correct operand types.
  Atomic instructions are not permitted in constant expressions. Non-shared memory is legal
  for these operations; sharedness is not an additional validation precondition.
- Packed loads and returned old RMW/CAS values are zero-extended. Writes truncate to access
  width; arithmetic wraps. Packed CAS truncates **both expected and replacement** as specified
  by the textual `wrap` rules before comparison/write.
- Effective address addition uses u128, retaining memory64's 65-bit sum. Misalignment traps
  before the bounds check; overflow never wraps into a valid address. The dedicated trap is
  `Trap::UnalignedAtomic` (`unaligned atomic`). Other range failures remain `MemoryOutOfBounds`.
- Alignment/bounds failures and failed CAS do not mutate memory. Failed CAS and loads do not
  detach snapshot backing; successful writes use the existing bounded COW path.

The M21.2 `atomics` feature alone does not enable `memory.atomic.wait32/64` or notify.
M21.3 introduces their separate feature below. Relaxed-atomic and shared-everything proposals
remain outside this checkpoint.

### Ordering, lock ownership and backend behavior

All Wasmd atomic transactions and fences enter one private **process-wide `SC_ORDER` mutex**
before acquiring a selected memory's mutex. This orders operations across independent memory
capabilities and Engines, including failed CAS. The complete read/compute/conditional-write
transaction runs while locked. Size/growth and ordinary byte access retain their existing
linearizable memory-lock path; zeroed growth and the creator's limits remain visible to atomics.

Lock order is SC domain → memory → existing bounded backing-allocation bookkeeping. No path
acquires SC while retaining a memory lock. No guest invocation, callback, external I/O, scheduler
wait or exposed borrowed pointer is inside the atomic transaction. Fence participates in the
same ordering domain, including when the module declares no memory.

This is a conservative, safe-Rust implementation, not a lock-free performance claim: unrelated
clusters contend for the same domain. OS mutex scheduling is not fair/bounded by a hard deadline;
fuel/cancellation/epoch remain instruction-checkpoint contracts, not mid-transaction preemption.
M21.3 waiters park outside these locks; their ownership/lost-wakeup design is recorded below.

The interpreter and existing Cranelift hybrid executor both use this same transaction path.
New atomic instructions are **not directly lowered to native atomic machine instructions**.
Cranelift coverage remains truthful: surrounding supported integer arithmetic can be native,
while atomic side effects execute through the shared runtime bridge. The normal instruction
checkpoint is retained, including before fence; `METERING_VERSION` for existing instructions is
unchanged. No new unsafe boundary or dependency is introduced.

### M21.2 local acceptance

Verified on Windows x86_64 (2026-09-05), with locked dependencies and serial Cargo builds:

- **400 workspace tests passed, zero failed**, one existing release-only benchmark ignored.
  Log: `target/m21-2-workspace-tests.log`.
- **11 atomic integration tests**, including 504 opcode/profile combinations across two
  backends, memory32/64 and shared/unshared memory. Native cases assert actual hybrid coverage
  around the atomic bridge. CAS success/failure, packed truncation (including changed 8-bit
  replacement values), zero extension, wraparound and guard bytes are checked independently.
- Additional binary-fence/memarg and private COW backing regressions passed. A failed CAS or
  trapping access retains the original backing identity; a successful write detaches safely.
- The final 11-case atomic target passed **20 stress rounds** (220 test-case runs), including
  **10,000 cross-memory store-buffering rounds**. Eight-thread counters return every distinct
  old value without gaps; contested CAS has one winner. Last log: `target/m21-2-stress-last.log`.
- Strict Clippy (`-D warnings`), formatting and whitespace checks pass.
  Log: `target/m21-2-clippy.log`.
- The eight-thread example printed **`atomic-counter: 8 threads x 1000 = 8000`**.
  Log: `target/m21-2-example.log`.
- Locked Core 3.0 baseline unchanged: **258 files**, revision
  `fc209c5ed8afc4dfeb9252024d217da3376c7a6f`. Interpreter and hybrid Cranelift each passed
  **65,294 directives**, with zero failures, disputes, deferrals or skips. Reports:
  `target/m21-2-interpreter-core.md`, `target/m21-2-cranelift-core.md`;
  command log: `target/m21-2-core.log`. These are default-profile Core regressions, not a
  claim that the entire Threads proposal suite is supported or all instructions are native.

No remote CI, commit, push, release build/performance claim or registry change is part of
this checkpoint.

```powershell
cargo test --locked -j 1 -p wasmd --all-features --test atomics
cargo run --locked -j 1 -p wasmd --example atomic_counter
cargo test --workspace --all-features --locked -j 1
cargo clippy --workspace --all-targets --all-features --locked -j 1 -- -D warnings
cargo fmt --all --check
```

The [atomic counter example](../crates/wasmd/examples/atomic_counter.rs) creates eight independent
host agents, each performing 1,000 guest atomic increments on the same imported memory. It checks
the exact total before printing `atomic-counter: 8 threads x 1000 = 8000`.

**M21.2 is complete locally.** Its follow-up is recorded below. M21 remains open until
the remaining backend/proposal acceptance work is delivered.

## M21.3: owned wait/notify suspension

### Feature and normative semantics

`WasmFeature::AtomicWaitNotify` has stable ID **16**, name **`atomic-wait-notify`**.
It gates binary subopcodes `0xfe 0/1/2`: notify, wait32 and wait64. It is independent
of `Atomics`; shared declarations still require `SharedMemory`. Default/Core 3 bits
remain **0x3fff**. Cache identity and required-feature discovery include the new bit.

The compatibility source is the [Threads execution specification](https://github.com/WebAssembly/threads/blob/main/document/core/exec/instructions.rst),
not another engine's observed behavior. Notify uses a four-byte aligned address and unsigned
i32 count. Wait uses four/eight-byte alignment and the corresponding expected integer width;
both use an i64 nanosecond timeout, with every negative value meaning indefinite wait.
Wait yields i32 **0** for notification, **1** for mismatch and **2** for timeout. Mismatch is
checked before timeout. Wait on unshared memory traps; notify on valid unshared memory returns
zero. Alignment traps precede sharedness/bounds checks. Validation requires exactly natural
alignment, the selected memory's address type and correct operands; non-shared waits remain
valid instructions with a runtime trap. Memory64 and multi-memory composition use the existing
feature gates. Effective addresses are widened before adding the offset, preventing wraparound.

### Ownership, ordering and bounded resources

- Wait comparison and queue registration occur together under `SC_ORDER` then the memory lock.
  Notify uses that same lock order, so a matching comparison cannot lose a concurrent notification
  in a gap before enqueue. Queue identity is **memory capability plus byte address**, not instance,
  Store, Engine or wait width. Wait32 and wait64 at the same address share notifications.
- A suspended frame owns an `AtomicWait`; its registration retains the `MemoryHandle`, including
  pool reservation ownership. The memory queue holds state only, not the registration or memory,
  so there is no ownership cycle. Memory growth does not replace queue identity.
- `RuntimeConfig::max_memory_waiters` defaults to **1,024 queued registrations per memory** and
  is captured from the creator Store. Imports cannot raise that memory's limit. Zero disallows
  queued waits but still permits mismatch and zero-timeout results. Exhaustion reports
  `Trap::AtomicWaitersExhausted`; no partially registered waiter remains. This is a per-memory
  limit, not a new process-wide scheduler/admission budget.
- Notification, timeout resolution and registration removal serialize on the memory lock.
  A notified registration cannot later become timed out; an expired registration is not counted
  by notify. Notify may return fewer than the requested count. No fairness guarantee is made.
- Notification and observed timeout remove entries. Cancellation/traps, wrong-Store resume and
  continuation drop release them through RAII. An abandoned-but-retained continuation still owns
  its resources; the embedder must resume or drop it. There is no background reaper or timer thread.
- Thread unparks happen after releasing memory/SC locks. Parking, guest execution and callbacks
  never occur under those locks. The implementation introduces neither unsafe code nor dependencies.

### Synchronous and cooperative scheduling contracts

`CoreContinuation::resume` intercepts wait before the synchronous instruction bridge and returns
`Pending` with the guest PC, locals, operand values and enclosing call/control frames preserved.
Repeated resumes check notification, elapsed timeout and interrupts without repeating comparison,
enqueue or fuel charge. Existing caller-driven component scheduling can therefore progress another
continuation on the same host thread. This interface is deliberately **not a Future**: like its
resumable host operations, callers must resume it to observe readiness; it does not register a Waker
or automatically schedule a deadline. No separate OS thread is allocated for a suspended continuation.

Synchronous Core invocation parks its current host thread with `park`/`park_timeout`, outside locks.
Before parking it installs an interrupt waker and rechecks interruption and completion, preventing
lost cancellation/notification between the check and sleep. Spurious unparks recheck the state.
Every epoch wake re-registers before sleeping again, including increments before the deadline.
Registration cleanup runs on all exits. Timeouts use monotonic elapsed time and saturating remaining
durations, not wall-clock time or potentially overflowing absolute deadlines. OS scheduling may delay
return; there is no hard real-time bound.

`AsyncExecutor::invoke` retains its existing bounded **synchronous worker-job** model: a parked wait
occupies that worker, and dropping its call requests cancellation by default, releasing the worker.
It is not a work-stealing or multiplexed Future executor. Do not queue all notifiers behind waiting
jobs on an exhausted pool; use caller-driven `CoreContinuation` scheduling or independently available
agent capacity. This checkpoint does not add an agent-spawn API or WASI thread interface.

Both interpreter and Cranelift hybrid execution share this path. Tests assert actual hybrid coverage
for supported arithmetic surrounding wait/notify, without claiming native atomic lowering.
Wait/notify cost one guest instruction checkpoint; resumes, host parking and elapsed time cost no
additional fuel. Existing function-entry charges and `METERING_VERSION = 1` remain unchanged.

### Runnable cooperative example

```powershell
cargo run --locked -j 1 -p wasmd --example atomic_wait_notify
```

The [example](../crates/wasmd/examples/atomic_wait_notify.rs) creates two independent Stores and
instances sharing an imported memory. One suspends, the other notifies on the same host thread,
and the first resumes. It asserts the values before printing:

```text
atomic-wait-notify: pending -> notified=1 -> result=0
```

### M21.3 local acceptance

Final source verified locally on Windows x86_64 (2026-09-05):

- Workspace, all features: **418 passed, 0 failed, 1 existing ignored release benchmark**, across
  51 test targets. Log: `target/m21-3-workspace-tests.log`.
- Strict all-target/all-feature Clippy, formatting and `git diff --check`: passed.
  Log: `target/m21-3-clippy.log`.
- [15 integration tests](../crates/wasmd/tests/atomic_waits.rs), **20 consecutive rounds**:
  300 passing test cases, including **4,000 compare/enqueue/notify races** across both backends.
  Log of the final round: `target/m21-3-stress-last.log`.
- Runtime waiter ownership and timeout/notify race tests: **20 consecutive rounds**,
  including **4,000 timeout/notify races**, checking exactly one winner and empty final queues.
  Log of the final round: `target/m21-3-runtime-stress-last.log`.
- Actual cooperative example output verified as above: `target/m21-3-example.log`.
- Locked Core baseline verified unchanged: commit
  `fc209c5ed8afc4dfeb9252024d217da3376c7a6f`, 258 WAST files, content manifest
  `c423f43190b91ce64a98aeb01124ec4f453bb16e201cc88dc29078321d198b23`.
- Interpreter **65,294 passed** and Cranelift **65,294 passed**, each across 258 files;
  **0 failed/disputed/deferred/skipped**. Reports: `target/m21-3-interpreter-core.md` and
  `target/m21-3-cranelift-core.md`. These are default Core regression results, not full Threads
  proposal conformance. No release-performance or cross-platform claim is inferred.

The integration suite covers result codes, exact width/signed-timeout boundaries, natural
alignment/trap priority, memory32/64 and 65-bit effective-address overflow, nonzero memory indices,
offsets, independent feature/cache gates, notify count/address/identity, creator limits, growing
memory, nested frame/fuel preservation, cancellation/epoch wakes, wrong-Store cleanup, pool leases
and cancel-on-drop recovery of a single-worker executor. Binary unit tests check explicit zero
memory indices directly: the WAT encoder can omit an explicit textual zero, so that syntax alone
cannot prove the binary multi-memory gate.

```powershell
cargo test --workspace --all-features --locked -j 1
cargo clippy --workspace --all-targets --all-features --locked -j 1 -- -D warnings
cargo fmt --all -- --check
git diff --check
cargo run --locked -j 1 -p wasmd --example atomic_wait_notify
powershell.exe -NoProfile -ExecutionPolicy Bypass -File scripts/check-spec.ps1
cargo run --locked -j 1 -p wasmd-spec-test --features cranelift --bin wasmd-spec-test -- D:\code\spec\test\core target/m21-3-interpreter-core.md interpreter
cargo run --locked -j 1 -p wasmd-spec-test --features cranelift --bin wasmd-spec-test -- D:\code\spec\test\core target/m21-3-cranelift-core.md cranelift
```

**M21.3 is complete locally.** Its backend-integration follow-up is recorded below.
M21 remains open. No commit, push, remote CI or registry changes were made.

## M21.4: backend integration and differential contracts

### Delivered integration

- `PreparedModule::runtime_atomic_sites()` counts memory atomics, wait/notify and fence in
  lowered function bodies, including nested blocks/branches. `BackendCoverage::runtime_atomic_sites()`
  exposes that count for interpreter, JIT and signed-cache restoration; nested Component coverage
  aggregates it too. CLI Core/Component inspection includes the additive JSON coverage field and
  human-readable count. Default CLI feature selection is unchanged.
- These are **static runtime-owned sites**, not dynamic execution telemetry or native atomic
  machine instructions. Existing native arithmetic/function counts retain their meaning. Atomic
  memory and queue ownership stays in the common runtime; native arithmetic can surround it or
  execute in called pure functions. Neither backend nor metering compatibility versions change.
- `wasmd::CoreContinuation` is now re-exported by the public embedding facade; callers and the
  cooperative example no longer need a direct runtime-crate dependency to suspend/resume Core calls.
- M21.2/M21.3 tests now conditionally reference the optional Cranelift enum variant. Interpreter-only
  builds execute their portable cases without requiring the optional backend. Previously, those
  suites were verified with all features and had unguarded references to the absent variant.

### Differential coverage

[Atomic backend tests](../crates/wasmd/tests/atomic_backends.rs) compare observable results, traps,
remaining fuel, cooperative yield counts and post-call memory, using a fixed seed `0x2104_2026`.

1. **63 atomic memory opcodes × memory32/64 × shared/unshared × 5 vectors × 19 fuel budgets**:
   23,940 differential cases / 47,880 invocations across interpreter and JIT. Vectors include
   matching/nonmatching CAS operands, seeded full-width values, unaligned addresses, OOB and
   effective-address overflow. Each module asserts a native pure helper, a hybrid caller and
   three runtime atomic sites (operation plus fences); native-call transitions are exercised
   at every instruction budget from zero through successful completion.
2. Stack capacities 1/2/3/8, call depths 1/2/8 and fuel 0..18 compare partial effects around
   RMW, pure native calls, loads and fence. Host cancellation, epoch advancement and panic are
   injected before/after RMW, checking that no backend moves its effect across the checkpoint.
3. Wait traces compare Pending/Ready, notification, mismatch, zero timeout, cancellation and epoch
   at fuel 0..9. Repeated Pending resumes do not consume additional fuel. Notify budgets 0..8
   independently check queue effects: the fourth checkpoint performs notification even if the
   notifier subsequently runs out of fuel while computing its return value.
4. Eight independently instantiated agents alternate interpreter/Cranelift Engines on one shared
   imported memory: 2,000 RMW tickets must be exactly 0..1,999 and CAS must have one winner.
   Wait/notify is checked in both backend directions. Two persistent mixed-backend agents also
   execute 500 cross-memory store/fence/load rounds: the forbidden pair of two old values must
   never occur. Tests check legal outcomes rather than requiring identical OS scheduling.
5. Coverage tests check nested static sites, portable-cache reconstruction and Component aggregation.

[Signed-cache gates](../crates/wasmd-cranelift/src/call/acceptance/atomics.rs) reuse the existing
ephemeral test signing/trust boundary; no new unsafe or production trust bypass is introduced.
They compare interpreter/JIT/signed-cache RMW and native-call results at 19 fuel budgets and five
integer edge vectors, plus wait suspension/notification/cancellation/epoch/drop at ten budgets.
Restoration cannot bypass disabled shared-memory, atomics or wait/notify feature profiles.
Distinct instantiations of restored code must not share module-defined mutable memory or queues.

### M21.4 local acceptance (historical checkpoint)

Final source verified locally on Windows x86_64 (2026-09-05):

- `cargo test --workspace --all-features --locked -j 1`: **430 passed, 0 failed, 1 existing ignored
  release benchmark**, across 52 test targets. Log: `target/m21-4-workspace-tests.log`.
- `cargo test --locked -j 1 -p wasmd --no-default-features`: **156 passed, 0 failed**, across 12
  targets, including the portable shared-memory/atomic/wait suites and coverage reconstruction.
  Log: `target/m21-4-interpreter-only.log`. This overlaps the workspace suite; do not add the counts.
- Strict all-target Clippy passed for both workspace/all-features and wasmd/no-default-features.
  Logs: `target/m21-4-clippy.log`, `target/m21-4-interpreter-clippy.log`.
  Formatting and `git diff --check` passed.
- All **8 backend differential tests** and **3 signed-cache gates** passed with final source.
  The two mixed-backend concurrency tests passed **20 consecutive rounds**: 40,000 RMW tickets,
  10,000 cross-memory store-buffering rounds and 40 directed cross-backend notifications.
  Log of the final round: `target/m21-4-mixed-stress-last.log`.
- The three signed-cache gates also passed **20 consecutive rounds** (60 passing test cases).
  Log of the final round: `target/m21-4-cache-stress-last.log`.
- The public-facade cooperative example runs without the Cranelift feature and prints
  `atomic-wait-notify: pending -> notified=1 -> result=0`. Log: `target/m21-4-example.log`.
- Locked Core baseline verification passed unchanged, using the same commit, 258 WAST files and
  manifest recorded for M21.3. Interpreter and Cranelift each passed **65,294 directives** across
  258 files, with **0 failed/disputed/deferred/skipped**. Reports: `target/m21-4-interpreter-core.md`
  and `target/m21-4-cranelift-core.md`. These verify the unchanged default Core profile, not full
  Threads conformance or native instruction coverage for every Core instruction.

```powershell
cargo test --workspace --all-features --locked -j 1
cargo test --locked -j 1 -p wasmd --no-default-features
cargo clippy --workspace --all-targets --all-features --locked -j 1 -- -D warnings
cargo clippy -p wasmd --no-default-features --all-targets --locked -j 1 -- -D warnings
cargo fmt --all -- --check
git diff --check
cargo run --locked -j 1 -p wasmd --no-default-features --example atomic_wait_notify
powershell.exe -NoProfile -ExecutionPolicy Bypass -File scripts/check-spec.ps1
cargo run --locked -j 1 -p wasmd-spec-test --features cranelift --bin wasmd-spec-test -- D:\code\spec\test\core target/m21-4-interpreter-core.md interpreter
cargo run --locked -j 1 -p wasmd-spec-test --features cranelift --bin wasmd-spec-test -- D:\code\spec\test\core target/m21-4-cranelift-core.md cranelift
```

M21.5 remains responsible for full Threads specification-vector acceptance; this checkpoint
does not claim native atomic lowering, hard-real-time cancellation, a multiplexed worker executor,
new proposal support or completed cross-platform/remote CI acceptance. No dependencies, lockfile,
release profile, default feature bits, metering version, registry files or remote CI state changed.

**M21.4 is complete locally. Next: M21.5 specification vectors, stress acceptance and documented
limits.** M21 remains open. No commit, push or remote CI run was performed.

## M21.5: pinned Threads vectors and final local acceptance

**M21.5 and the scoped M21 Threads milestone are complete locally (2026-09-05).**
The preceding checkpoint statuses are historical. Next: **M22 GC performance and
latency governance**. Independently scoped future Core proposals are not silently
included in either the default profile or this completion claim.

### Delivered

- An explicit `threads` profile in `wasmd-spec-test`, using actual OS threads, fresh
  Stores and isolated script registries, explicit shared-memory-only instance imports,
  owned joins and cancellation cleanup. Nested child assertions contribute to the report
  at their original source lines; spawning a thread does not stand in for its assertions.
- Correct feature-aware malformed/invalid checks and typed trap checks. An unknown export,
  wrong trap, host failure, fuel exhaustion or watchdog cancellation cannot be accepted as
  the expected Threads execution trap. Agent admission is bounded before OS thread creation.
- A complete byte-exact manifest of 13 upstream Threads WAST files pinned to commit
  `cc535ada1aa21cfaa3cabf3ac73b89acef78a0a0`. The runner checks the complete manifest before
  execution; the acceptance script additionally checks the Git revision and normative
  execution/validation prose hashes. No source fixture was changed or omitted.
- [Baseline, provenance and harness limits](../spec/THREADS_BASELINE.md), plus the
  [one-command local gate](../scripts/check-m21-5.ps1), compatible with Windows PowerShell
  5.1. A missing upstream checkout can be fetched with `-Fetch`; existing specification
  checkouts are never reset or updated by this script.
- Nine harness regressions cover nested reporting, child failure propagation, wrong/missing
  traps, cancellation of indefinite waits, missing joins/unknown agents/disallowed sharing,
  bounded admission, feature-aware validation, default-profile/manifest invariants and
  rejection of cancellation as an expected guest trap.

### Verified final source

The complete script finished successfully on Windows x86_64, Rust **1.85.1**, with
`Workspace omitted=False; Core omitted=False`:

| Local gate | Result |
|---|---|
| Workspace, all features, locked serial build | **439 passed**, 0 failed, 1 existing ignored release benchmark; 52 test targets |
| `wasmd` + `wasmd-spec-test`, no default features | **172 passed**, 0 failed, 0 ignored; 15 test targets |
| Strict workspace/all-target/all-feature Clippy | Passed with `-D warnings` |
| Formatting and `git diff --check` | Passed |
| Interpreter, complete pinned Threads suite | **20 rounds; 13 files / 551 directives per round**, 0 failed/disputed/deferred/skipped |
| Cranelift, complete pinned Threads suite | **20 rounds; 13 files / 551 directives per round**, 0 failed/disputed/deferred/skipped |
| Interpreter, unchanged default Core suite | **258 files, 65,294 directives**, 0 failed/disputed/deferred/skipped |
| Cranelift, unchanged default Core suite | **258 files, 65,294 directives**, 0 failed/disputed/deferred/skipped |

The Threads count is 551 total directives per round, **not** 551 per file; both backends
together executed **22,040 passing directives** over 40 full-suite rounds. This includes
LB/MP/SB concurrency vectors, atomics, wait/notify, nested agents and unlinkable imports.
Workspace tests also rerun the M21.1–M21.4 runtime/differential/cache/concurrency regressions.
No-default test counts overlap the workspace and are not an additional coverage total.

The upstream Threads report under the selected Cranelift configuration records **155
interpreted definitions, 0 native/hybrid definitions**: these fixtures use its common-runtime
fallback. Native-helper/atomic boundary equivalence is exercised by the separate M21.4
differential and signed-cache tests rerun in the workspace, not inferred from this report.
An additional strict no-default-feature Clippy run passed for `wasmd` and `wasmd-spec-test`.
The `-Fetch` path was also verified with a fresh, separate owned checkout and one full Threads
round per backend; this smoke run does not replace the full acceptance above.

All complete logs/reports are under `target/m21-5-acceptance/`: `workspace.log`,
`interpreter-only.log`, `clippy.log`, `threads-{interpreter,cranelift}-{1..20}.md`,
and `core-{interpreter,cranelift}.md`. The default Core commit remains
`fc209c5ed8afc4dfeb9252024d217da3376c7a6f`, with unchanged content-manifest SHA-256
`c423f43190b91ce64a98aeb01124ec4f453bb16e201cc88dc29078321d198b23`.

```powershell
powershell.exe -NoProfile -ExecutionPolicy Bypass -File scripts/check-m21-5.ps1 -Fetch
```

### Completion boundary

Implemented opt-in execution includes shared memory32/64, atomic load/store/RMW/CAS/fence,
wait32/wait64/notify, owned interruptible suspension and common-runtime semantics across
interpreter/Cranelift. Default Core remains `0x3fff`; embedding callers explicitly enable
the three implemented feature bits (`0x1ffff` combined with Core).

This does **not** add a CLI Threads switch, a WASI guest thread-spawn API, direct native
atomic lowering, a lock-free/fair scheduler, hard-real-time cancellation or a multiplexed
nonblocking worker executor. Global conservative SC locking remains the implementation
policy. The suite is executable compatibility evidence, not a proof of every possible
concurrent schedule. Custom page sizes, wide arithmetic, relaxed atomics and shared-everything
need separate normative review and feature-gated milestones. Cross-platform acceptance has
not been run in this checkpoint.

No dependency, Cargo.lock, default profile, metering version, registry source, `D:\code\spec`
content, release configuration or remote CI state was changed. No commit or push was performed.
