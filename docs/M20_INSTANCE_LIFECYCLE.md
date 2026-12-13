# M20 instance lifecycle: prelinking, pooling and snapshots

M20 is delivered as independently verified checkpoints. M19's pending remote platform gate stays
separate. Default execution remains the interpreter; this work does not submit or publish code.

## Delivery plan

1. `[x]` **M20.1 pre-instantiation and link plans.** Resolve and type-check Core imports once,
   retain immutable function/type metadata and compiled code, and instantiate repeatedly without
   namespace lookup. Preserve per-instance state, initialization/start effects, Store policy and
   direct-instantiation diagnostics. Add lifecycle/differential/concurrent tests and a benchmark.
2. `[x]` **M20.2 bounded pool admission and leases.** Define explicit instance ownership, maximum
   live instances and aggregate reserved-byte budgets. Releasing a lease must not recycle state
   while exported handles or continuations can still reach it; reject or defer unsafe reuse.
3. `[x]` **M20.3 reusable allocations.** Pool memory/table/operand storage and GC allocation arenas
   under those budgets, with complete reset/scrubbing, cancellation cleanup and failure accounting.
   Validate cross-request isolation and high-contention admission/release paths.
4. `[x]` **M20.4 initialization snapshots.** Define eligible modules and immutable snapshot identity.
   Exclude or explicitly rebind external state, host capabilities and side-effectful start functions.
   Implement safe copy-on-write restore with bounds, aliasing, corruption and GC-root tests.
5. `[ ]` **M20.5 server integration and release acceptance.** Integrate explicit opt-in lifecycle
   policies with serving, and measure cold/warm starts, memory budgets, concurrency and tail latency.
   Run Core/Component regressions, backend differential tests and platform CI before release claims.
   Local implementation and acceptance are tracked below; the parent checkbox intentionally
   includes the still-pending remote release gate.
   - `[x]` Local server/allocator implementation, isolation/overload regressions and debug measurements.
   - `[x]` Final-source standard ThinLTO release build and optimized Core/HTTP measurements.
   - `[ ]` Remote platform CI evidence.
   - `[x]` Select explicit maintained transport package identity and verify its distribution contract.

The initial checkpoint is a **Core link plan**, not a live-instance pool or an executed-state
snapshot. Component pre-instantiation, automatic host resource cloning, OS-page COW and allocation
reuse are not claimed by M20.1.

## M20.1 contract

`Engine::preinstantiate(&module, &linker)` returns a cloneable `InstancePre`. It resolves import
names, checks function/table/memory/global/tag compatibility, computes canonical function type
identities and supertype metadata, and retains compiled portable/native code. Plan clones share
the immutable plan through `Arc`. It does not need a Store, allocate guest memories/tables/globals,
evaluate constant expressions or segments, call host callbacks, execute start, or charge guest fuel.

`InstancePre::instantiate(&mut store)` allocates new module-defined memory, tables, globals, tags,
function handles and passive-segment state. It evaluates initializers and active segments in order
and runs start exactly once for that attempt, using that Store's resource policy, fuel and interrupt
state. Start failures preserve the existing failed-instance retention and observable imported-state
effects; a failure does not poison the plan or create a rollback guarantee. Each later attempt
performs initialization again. Ordinary `Engine::instantiate` now builds a one-use plan and calls
the same implementation, avoiding separate initialization semantics.

Bindings capture external **handles**, not copies of host state. Changing or dropping the original
Linker does not rebind an existing plan. Imported memory/table/global handles and callback captures
remain shared, with their original host capabilities and allocation/growth policies. A new Store's
allocation limits govern newly defined resources; they do not retroactively restrict an imported
memory created under another policy. Applications requiring tenant isolation must bind separate
host resources and create separate plans. This is not an automatic isolation boundary.

The plan and each instantiated consumer retain providers of directly imported Wasm functions,
whose function handles otherwise refer weakly to their defining instances. Dropping the original
provider, Linker, module, Engine or plan does not invalidate those direct function imports while
the consumer lives. An already orphaned direct function import is rejected during linking.
This does not add general ownership tracking for arbitrary function references later written into
external tables by a host; those existing host-handle lifetime rules still apply.

Plans can be cloned for concurrent instantiation with independent Stores. This guarantees fresh
defined state, not deterministic ordering of callbacks or independent copies of imported resources.
No live instance is reset or returned to a pool in this checkpoint; exported handles and suspended
continuations are not recycled. These restrictions are the starting point for M20.2 lease design.

## Example

```rust
use wasmd::{Engine, Linker, Value};

let engine = Engine::default();
let module = engine.compile_text(
    "(module (func (export \"answer\") (result i32) i32.const 42))"
)?;
let plan = engine.preinstantiate(&module, &Linker::new())?;
for _ in 0..3 {
    let mut store = engine.new_store();
    store.set_fuel(2);
    let instance = plan.instantiate(&mut store)?;
    assert_eq!(instance.invoke(&mut store, "answer", &[])?, vec![Value::I32(42)]);
}
```

The lower-level equivalent is `wasmd_runtime::InstancePre::new(prepared_module, &linker)`.
High-level prelink errors use `wasmd::ErrorKind::Instantiation`; the plan's runtime method returns
`wasmd_runtime::InstantiationError`, preserving its typed resource/start failures.

## Acceptance and reproduction

Seven feature-enabled integration tests cover frozen bindings, no early start, repeated start,
defined memory/global/table and passive-data isolation, early import diagnostics, provider lifetime,
fuel/start failure effects, retry with a different resource policy, eight concurrent instances,
and native-code lifetime/fuel accounting after the compiler Engine and module are dropped.
The six non-native tests also run without the Cranelift feature.

```powershell
cargo test -p wasmd --all-features --test preinstantiation --locked -j 1
cargo test --workspace --all-features --locked -j 1
cargo clippy --workspace --all-targets --all-features --locked -j 1 -- -D warnings
cargo run --locked -j 1 -p wasmd-spec-test --features cranelift --bin wasmd-spec-test -- D:/code/spec/test/core target/m20-1-interpreter-core.md interpreter
cargo run --locked -j 1 -p wasmd-spec-test --features cranelift --bin wasmd-spec-test -- D:/code/spec/test/core target/m20-1-cranelift-core.md cranelift
cargo run --release --locked -j 1 -p wasmd-bench -- 30 2000 20000 100 100
```

The benchmark JSON now includes `preinstantiation`: 64 imported host functions, one defined memory,
prelink cost, ordinary instantiation cost and reused-plan instantiation cost. Both paths allocate
a fresh Store and fresh memory and include destruction. Compiling WAT and creating the Linker are
outside these measurements; no host I/O or OS process startup is measured. Existing benchmark
fields remain unchanged. `scripts/benchmark.sh` also displays the new fields.

The existing native CI matrix includes the pre-instantiation tests in release mode. Remote CI
remains unexecuted until a separately authorized submission; no platform pass is inferred from
the workflow configuration.

## M20.1 local results (2026-09-05)

- All-feature workspace: **336 passed**, zero failed; the existing M19 release-only benchmark
  remains intentionally ignored in this ordinary test command.
- Pre-instantiation target: **7 passed** with Cranelift, **6 passed** without default features.
- Strict all-feature workspace Clippy and no-default-feature embedding Clippy pass; formatting,
  patch integrity, benchmark PowerShell syntax and default dependency isolation checks pass.
- The pinned Core baseline inventory/content checks pass. Complete interpreter and Cranelift
  hybrid runs each pass **65,294 directives across 258 files**, zero failed/deferred/disputed/skipped.
  Reports: `target/m20-1-interpreter-core.md` and `target/m20-1-cranelift-core.md`.

Windows 11 x86_64, Intel Core i5-13500H, Rust 1.85.1, release/thin-LTO/one-codegen-unit benchmark:
five sequential processes after other task builds/tests finished, each measuring 100 prelinks
and 10,000 instances. Values below are medians of the five per-run means, in nanoseconds/op.

| Operation (64 imports, one defined memory) | ns/op |
|---|---:|
| Create reusable link plan | 6261 |
| Ordinary instantiate, including per-call linking | 14009 |
| Instantiate using existing plan | 5304 |

This workload's reused-plan instantiation is approximately **2.64×** faster. It still allocates
fresh memory and does not pool or snapshot instances. This is not a whole-server speedup or a
cross-platform result. [Raw samples](benchmarks/m20-1-preinstantiation-windows.json) retain all runs.
Repeat the benchmark command with arguments `100 10000 20000 100 100` five times to reproduce the
sampling procedure; timings are expected to vary with host load and power policy.

M20.1 is complete locally. Next is **M20.2 bounded pool admission and leases**; the parent M20
milestone remains open until allocation reuse, snapshots and server/platform acceptance are done.

## M20.2 bounded admission and ownership contract

`InstancePool::new(plan, PoolConfig { max_instances, max_reserved_bytes })` creates a cloneable
admission pool for one Core link plan. All clones share a mutex-protected accounting state.
`instantiate(&mut store)` either reserves capacity and returns an `InstanceLease`, or fails
immediately with a typed `PoolError`. There is no wait queue, background worker, live-instance
reset, allocation reuse or snapshot restore in this checkpoint. Separate pools and unpooled
instances do not share this budget. The default instantiation path remains unpooled.

### Capacity definition

The instance limit counts **outstanding reservations**, including initializing instances, escaped
defined resources and retained failed instances, not just live lease wrappers. A zero count limit
is rejected. A zero byte limit is valid for requests with no reserved memory/table capacity.

The byte limit bounds **logical growth capacity of module-defined linear memories and table
slots**, summed for an admitted instance before guest allocation or start:

```text
memory capacity = min(declared maximum or infinity, Store page limit) * 65,536
table capacity  = min(declared maximum or infinity, Store element limit) * size_of::<Value>()
reservation    = sum(memory capacity) + sum(table capacity)
```

Arithmetic is checked. Each attempt uses its supplied Store's configuration; it does not silently
reduce growth limits to fit the pool. Missing declared maxima therefore reserve up to the Store's
limits. Prefer explicit module maxima or appropriately bounded Store policies. Existing growth
checks keep memories/tables within the reserved logical ceilings, including escaped table handles.

This is **not a process RSS or total heap cap**. Imported resources, compiled code, globals/tag
metadata, passive segments, allocator overhead/slack, stack buffers and GC payloads are excluded.
Stack/GC limits remain the Store's existing policy; their allocation reuse/accounting belongs to
M20.3. Imported resources retain host sharing and growth policy and are not double-counted as
resources defined by the consumer. If imported from another pooled instance, their original
reservation still follows their lifetime. Pool admission is not a tenant capability boundary.

### Lease and resource lifetime

The pool creates one shared reservation guard before initialization. It is attached to the
instance and every **defined** function, memory, table, global and tag before start can expose them.
Cloned instance handles, exported resource handles, function references stored externally, callers,
continuations and failed-instance retention therefore prevent premature refunds. The guard points
only to accounting, not the plan or instance, and introduces no instance/accounting ownership cycle.

`lease.instance()` borrows the ordinary `Instance`. Cloning it or exporting handles is allowed.
Dropping the lease drops only that owned handle; **the entire reservation** is returned exactly
once when the last guard owner is destroyed. Accounting is deliberately conservative: retaining
even one small defined handle retains the complete instance reservation. This does not change the
existing callability rules for a function handle whose defining instance is otherwise dropped.
Imported-only exports do not retain a consumer's reservation once its defined state is gone.

No accounting lock is held while allocating guest state, evaluating initializers, running start,
calling host code or dropping instance resources. Host callbacks can inspect metrics or attempt
reentrant admission without deadlocking that lock. Counter and byte checks are one atomic admission
decision; clones cannot oversubscribe the pool through concurrent admission.

### Failures and metrics

- `InvalidConfig`: zero instance-count limit.
- `ReservationTooLarge`: checked capacity overflow or one request larger than the byte budget.
- `Exhausted`: current reservations occupy the count or aggregate-byte budget.
- `Instantiation(error)`: admitted allocation/initialization/start failure, preserving the original
  runtime error. Host panic containment still produces the ordinary runtime host trap.

Admission rejection runs no guest code and charges no guest fuel. Early allocation errors release
reservations once partial resources unwind. Failed start/segment initialization retains the failed
instance under the existing Store semantics and **continues to occupy capacity**. Dropping all
retaining Stores and escaped resources eventually refunds it; a Store clone may retain it too.
There is intentionally no forced release/reset that could invalidate a still-reachable handle or
erase observable imported-state effects. Use separately owned Stores when failure cleanup needs
to end with a request. User-created host capture cycles can retain resources and must be broken
by the embedding application; the pool cannot safely collect arbitrary host ownership cycles.

`metrics()` returns a consistent snapshot of `in_use`, `reserved_bytes`, their peaks, `admitted`,
`rejected` and `failed`. Admissions include attempts that subsequently fail; failed counts track
initialization errors/unwinding, not later invocation traps. Cumulative counters saturate on overflow.

### Example

```rust
use wasmd::{Engine, InstancePool, Linker, PoolConfig};

let engine = Engine::default();
let module = engine.compile_text("(module (memory (export \"memory\") 1 2))")?;
let plan = engine.preinstantiate(&module, &Linker::new())?;
let pool = InstancePool::new(plan, PoolConfig {
    max_instances: 4,
    max_reserved_bytes: 4 * 2 * 65_536,
})?;
let mut store = engine.new_store();
let lease = pool.instantiate(&mut store)?;
let memory = lease.instance().export("memory").unwrap();
drop(lease);
assert_eq!(pool.metrics().in_use, 1); // Escaped defined memory still reserves the slot.
drop(memory);
assert_eq!(pool.metrics().in_use, 0);
```

### M20.2 acceptance

The `instance_pool` target covers count/aggregate-byte rejection, zero-byte modules and invalid
configuration, no-start/no-fuel admission failure, each defined export kind, cloned instances,
declared/Store growth limits, escaped table growth, partial allocation failures, failed Store clones,
suspended continuation cancellation, host panic with memory escaped during start, imported-resource
sharing, native-code lifetime, 12 racing admissions limited to 3 winners, and host reentrant admission.
All resources are newly allocated in these tests; they do not imply allocation-pool or COW coverage.

```powershell
cargo test -p wasmd --all-features --test instance_pool --locked -j 1
cargo test -p wasmd --no-default-features --test instance_pool --locked -j 1
cargo test --workspace --all-features --locked -j 1
cargo clippy --workspace --all-targets --all-features --locked -j 1 -- -D warnings
```

The existing native CI matrix also includes release-mode pool tests. Remote platform execution
still requires a separately authorized submission. M20.3 remains the next step for actual reusable
allocations; no server configuration, registry behavior or default backend is changed here.

### M20.2 local results (2026-09-05)

- All-feature workspace regression: **346 passed**, zero failed. The existing M19 release-only
  performance benchmark remains intentionally ignored by the ordinary workspace command.
- Pool integration target: **10 passed** with all features in debug and release; **9 passed**
  with no default features. A partial two-memory allocation failure also verifies exact refund
  after the first allocation has already acquired a reservation guard.
- Strict all-feature workspace and no-default-feature embedding Clippy, formatting, patch-integrity
  checks and default native-dependency isolation pass. The pinned Core content baseline is verified.
- Ordinary interpreter and hybrid Cranelift Core regression: each **65,294 passed across 258 files**,
  zero failed/deferred/disputed/skipped. Reports are `target/m20-2-interpreter-core.md` and
  `target/m20-2-cranelift-core.md`. These broad suites cover the shared ordinary construction path;
  pool admission and quota semantics are exercised by the dedicated integration tests, not inferred
  from Core directive totals.

M20.2 is complete locally. The parent M20 remains open; no remote platform run or GitHub submission
has been performed for this change.

## M20.3 reusable-allocation contract

`InstancePool::new_with_reuse(plan, admission, PoolReuseConfig { ... })` opts into five independent
idle caches. `InstancePool::new` keeps all cache limits at zero, preserving the M20.2 behavior.
Admission limits still describe **live logical capacity**. Idle limits describe allocator capacity
retained after release and are reported separately; neither is presented as a process RSS bound.

| Cache | Budget unit | Safe return point | Reset before reuse |
|---|---:|---|---|
| Defined linear memory | bytes of `Vec` capacity | last memory handle | fill guest-visible length with zero, clear length, zero-initialize the next logical length |
| Defined table | `Value` slots | last table handle | clear every element, dropping function/extern/GC references, then install the new null initializer |
| Interpreter locals/operands | `Value` slots | frame completion, trap, cancellation or continuation drop | clear every value/reference; result vectors transferred to the caller are never cached |
| Store GC tracking arena | weak-reference slots | `PoolStore` destruction | cancel/wake waiters, release failed instances, collect unreachable cycles, clear all weak entries |
| GC struct/array payload | `Value` slots | last object reference or cycle collection | clear every field/element reference before caching; object identity/header is never reused |

The cache uses a best-fit allocation only when its capacity satisfies the requested initial size.
Normal resource growth may enlarge it within the already admitted logical ceiling. On return, an
allocation larger than its class limit is discarded; otherwise older idle entries are evicted until
the new allocation fits. Scrubbing and reference destruction happen outside the accounting lock.
`trim_idle()` atomically detaches all idle entries, zeros their gauges and frees them without
changing live reservations. Cumulative `reuse_hits`, `reuse_misses` and `reuse_evictions` saturate;
the five `idle_*` gauges expose retained capacity by class.

Memory and table buffers carry the same reservation that M20.2 attached before initialization.
Consequently, an exported handle cannot donate its allocation while it remains usable. Interpreter
frames obtain the reservation from their defined function and return their buffers only from
`Frame::drop`; a suspended continuation therefore retains both state and capacity. Imported
memories/tables and host functions have no consumer reservation and are never inserted in this
cache. Cache entries contain no plan, instance, Store identity or host capability.

### Pooled Store boundary

`Engine::new_pool_store(&pool)` returns a `PoolStore` that dereferences to `Store`, so existing APIs
accept `&mut store`. Every checkout creates a new identity, fuel state, cancellation object, epoch
deadline, cooperative-yield counters and async mode while retaining the Engine's shared epoch.
The empty `Vec<Weak<GcObject>>` tracking allocation and scrubbed struct/array payload vectors are
reusable. Guest GC object identities and headers are **not** reset or reused: externally rooted
objects remain valid after Store destruction, while unreachable cycles are broken during cleanup.
An escaped object keeps only the allocation recycler alive and returns its payload after its last
reference disappears. Dropping a pooled Store marks its private cancellation handle cancelled and
wakes registered waiters. Store clones are ordinary independent Stores and do not return their
tracking vector to the pool.

Failed allocation/initialization attempts retain M20.2's accounting rules. Partial resources that
unwind return scrubbed allocations immediately. A failed instance retained by a `PoolStore` still
occupies its live reservation until that Store is destroyed; destruction releases it before the GC
arena is cached. `failed` counts the admitted attempt once, while cache misses or evictions do not
change admission/failure counts.

### Example

```rust
use wasmd::{Engine, InstancePool, Linker, PoolConfig, PoolReuseConfig};

let engine = Engine::default();
let module = engine.compile_text("(module (memory 1 2))")?;
let plan = engine.preinstantiate(&module, &Linker::new())?;
let pool = InstancePool::new_with_reuse(
    plan,
    PoolConfig {
        max_instances: 4,
        max_reserved_bytes: 4 * 2 * 65_536,
    },
    PoolReuseConfig {
        max_idle_memory_bytes: 4 * 65_536,
        max_idle_operand_values: 4_096,
        ..PoolReuseConfig::default()
    },
)?;
let mut store = engine.new_pool_store(&pool);
let lease = pool.instantiate(&mut store)?;
drop(lease); // last handles scrub and return eligible buffers
assert_eq!(pool.metrics().in_use, 0);
```

### M20.3 acceptance

The expanded `instance_pool` target validates memory/data-segment and table-reference isolation,
operand release on normal completion and abandoned suspension, fresh Store execution state, GC
tracking-arena reuse without GC-object reuse, failed-start retention/cleanup, explicit trimming,
escaped-GC-object lifetime, hard idle limits for all five classes and 200 admissions from eight
contending threads. Existing M20.2 ownership tests remain in the same target.

```powershell
cargo test -p wasmd --all-features --test instance_pool --locked -j 1
cargo test -p wasmd --no-default-features --test instance_pool --locked -j 1
cargo test --workspace --all-features --locked -j 1
cargo clippy --workspace --all-targets --all-features --locked -j 1 -- -D warnings
```

### M20.3 local results (2026-09-05)

- All-feature workspace regression: **351 passed**, zero failed; one release-only M19 performance
  benchmark remains intentionally ignored by the ordinary test command.
- Pool integration target: **15 passed** with all features and **14 passed** without default
  features. This includes exact cleanup after failures/cancellation, all five idle ceilings and
  high-contention reuse without stale memory/table values.
- Strict all-feature workspace and no-default-feature embedding Clippy, formatting and patch
  integrity checks pass.
- Ordinary interpreter and hybrid Cranelift Core regression: each **65,294 passed across 258
  files**, zero failed/skipped. Reports are `target/m20-3-interpreter-core.md` and
  `target/m20-3-cranelift-core.md`.

M20.3 is complete locally. Next is **M20.4 initialization snapshots**. The parent M20 remains open;
no server policy/default changes, remote platform run or GitHub submission were performed here.

## M20.4 initialization snapshots

`InstancePre::snapshot(&store, SnapshotConfig { max_bytes })` captures initialized Core state in a
private temporary Store with the caller's allocation policy. Eligibility and a checked conservative
payload budget are evaluated before allocation. Capture preserves the caller's fuel, GC tracking
and failed-instance list. An initializer bounds error destroys the private temporary instance.

Eligible modules have no imports, no start, and no shared/custom-page memory. Initializers may
use numeric/SIMD constants, scalar extended-constant arithmetic, previous globals, null references,
i31 and defined function references. GC construction and reference-conversion initializers return
`SnapshotError::Unsupported` before evaluation. GC instructions in ordinary function bodies remain
available after restore. Imports and all starts are explicitly rejected even if a particular start
would be pure; no host capability rebinding or side-effect replay is implicit.

`InstanceSnapshot` is an immutable, process-local object retaining its own prelinked plan and
compiled backend. `same` compares capture identity: clones match, independent captures do not.
`restore(&mut store)` cannot be supplied a different module, linker or backend. There is no byte
deserializer or API to capture a previously exposed live instance. Private shape, memory/table
length and function-index validation provides additional internal consistency checks, not a signed
on-disk format or a claim to detect arbitrary host memory corruption.

Restore checks interruption and the destination Store's memory/table minima, then creates fresh
resource identities and restores initialized values without running constant expressions or active
segments again. Tables and globals receive fresh values; non-null function references are encoded
as module indices in the image and rebound to the newly created functions. Passive segment payloads
and drop state are independent per restore; tags also have fresh identities. No GC object or host
reference is retained in an image. Guest-created GC roots belong to later execution as usual.

Memory uses safe `Arc<Vec<u8>>` sharing and **whole-buffer copy-on-write**. Reads share the backing;
the first successful write, fill, copy destination or positive growth detaches it using a checked
allocation. Bounds and growth policy are checked first. Failed bounds checks, zero-length writes
and zero growth do not detach. Newly grown bytes are zeroed. All public and interpreter memory
mutation paths use the same detachment mechanism, including writes through escaped handles. Memory
read/write handle aliases within one instance retain their normal shared identity; distinct restored
instances never observe each other's mutations. This is user-space buffer COW, not OS-page COW.

Snapshot payload accounting conservatively includes initialized memory, tables, globals and all
source segment payloads, excluding retained compiled code, container metadata and allocator overhead.
Restore limits remain the supplied Store policy. `restore` creates an unpooled instance; it does not
silently consume or bypass an `InstancePool` reservation. Pool/server snapshot admission is a separate
integration concern for M20.5. Default instantiation continues to evaluate initialization normally.

```rust
use wasmd::{Engine, Linker, SnapshotConfig};

let engine = Engine::default();
let module = engine.compile_text(
    "(module (memory (export \"memory\") 1 2) (data (i32.const 0) \"hello\"))",
)?;
let plan = engine.preinstantiate(&module, &Linker::new())?;
let image = plan.snapshot(&engine.new_store(), SnapshotConfig { max_bytes: 1_000_000 })?;
let first = image.restore(&mut engine.new_store())?;
let second = image.restore(&mut engine.new_store())?;
```

Acceptance covers direct backing identity and detachment, malformed private image shape, exact
payload limits, interruption, invalid initialization, Store policy, host/start/GC-initializer
rejection, memory fill/copy/growth, globals, function tables, passive segment drop, escaped handles,
160 concurrent restores, GC roots and native-code lifetime with exact fuel. Reproduce with:

```powershell
cargo test -p wasmd-runtime snapshot --locked -j 1
cargo test -p wasmd --all-features --test snapshots --locked -j 1
cargo test -p wasmd --no-default-features --test snapshots --locked -j 1
cargo test --workspace --all-features --locked -j 1
cargo clippy --workspace --all-targets --all-features --locked -j 1 -- -D warnings
```

### M20.4 local results (2026-09-05)

- All-feature workspace: **359 passed**, zero failed; the existing release-only M19 benchmark
  remains intentionally ignored by the ordinary workspace command.
- Snapshot integration tests: **6 passed** with all features, **5 passed** without default features;
  **2** additional runtime tests verify real backing sharing/detachment and malformed image shapes.
- All-feature workspace and no-default-feature embedding strict Clippy, formatting and patch
  integrity pass.
- Interpreter and hybrid Cranelift Core regressions each pass **65,294 directives across 258 files**,
  with zero failed, disputed, deferred or skipped. Reports: `target/m20-4-interpreter-core.md` and
  `target/m20-4-cranelift-core.md`. These cover the shared memory implementation; snapshot-specific
  behavior is established by the dedicated tests above.
- The native CI matrix includes the snapshot release-mode target; remote execution remains pending.

M20.4 is complete locally. Next is **M20.5 server integration and release acceptance**. M20 remains open until that acceptance
is complete. No GitHub submission or remote platform run is performed by this checkpoint.

## M20.5 serving and local acceptance

### Explicit policy and ownership

`wasmd run` serves HTTP with **fresh**, single-worker execution by default. `--lifecycle pool` enables
shared admission and scrubbed memory reuse. `--lifecycle snapshot` adds a bounded,
process-local initialization-image cache with **pool fallback**, not live-instance reset.
This works for both the Core `/exchange` command service and WASI 0.2/0.3 HTTP Components.

`InstanceAllocator` is the embedding API. `Engine::new_allocator_store(&allocator)` creates
a fresh `PoolStore` and applies its allocator to subsequent `InstancePre::instantiate` calls,
including nested Component Core modules. `InstanceAllocator::bind` optionally creates an
ordinary `InstancePool` sharing the same accounting. Explicit pool instantiation and explicit
snapshot restore retain their existing policies; these APIs do not silently change behavior.

In these three policies every request rebinds its own WASI imports and creates its own context, Store identity, fuel,
cancellation handle, files/streams/HTTP resources and live guest state. Only prepared code,
scrubbed buffers and eligible initialized images are retained. A negative snapshot entry stores
prepared **code**, never an import-bound plan or request context. Keys compare compiled/module/
native allocation identity, not only module bytes. This is not a Component link-plan cache:
Component canonical bindings and runtime resource handles are rebuilt on each request.

Images retain M20.4 eligibility: no imports/start, shared/custom-page memories or reference-bearing
GC initializers. Byte/entry exhaustion and unsupported modules use ordinary pooled initialization;
invalid initialization and interruption remain errors. Cache admission is serialized to bound
temporary captures; only callback-free eligible initialization runs under that separate cache lock.
There is no eviction loop or unbounded negative cache. First mutation copies the whole memory,
using a scrubbed pooled buffer when one fits. A snapshot-restored exported memory/function still
retains its live reservation after the instance wrapper is dropped.

### Persistent Core HTTP workers

Choose `--lifecycle persistent` explicitly to preserve application state.
A Core HTTP module selected with `-p` can export `wasmd_http_handle() -> ()`.
This export takes precedence over `_start`. Each worker instantiates lazily
and calls the optional `_initialize() -> ()` once before its first handler.
The host checks import types and entry point signatures before reporting
readiness. The async entry point below also supports persistence. CLI commands, the
legacy `/exchange` protocol and WASI HTTP components keep their own lifetimes.

Each worker serializes requests and owns a separate Store, instance,
WASI context, memory and open descriptors. The [Rust binding](../bindings/rust/wasmd-http/)
holds a Tokio current-thread runtime and application state there. Tokio
tasks progress during calls and pause between requests. The
[MongoDB service](../examples/mongodb-http/) reuses one client per worker.
Requests have no worker affinity. A process restart loses all in-memory state.

The host provides a fresh [request and response exchange](../bindings/rust/wasmd-http/#abi),
fuel allowance and cooperative deadline on each call. The guest must send
one valid response and return normally. A guest-selected HTTP error status
is a valid response. A trap, timeout, missing or duplicate response, invalid
metadata or oversized output discards the instance and any staged response.
The next request on that worker starts a new instance. Rejections before
handler entry, including a full queue or an oversized request, preserve it.
External writes made by the guest may already have committed.

Persistent guest memory, cached values, file offsets and connection pools
span requests, even across users. Keep credentials and user-specific buffers
out of long-lived state. Use the default fresh policy when requests require
separate guest state.

### Asynchronous Core HTTP workers

A module exporting `wasmd_http_poll(i32, i32) -> i32` selects the async
HTTP/1 server when published with `-p` or Compose. This export takes
precedence over `wasmd_http_handle` and `_start`. It requires persistent
state. Omit the lifecycle option or set it to `persistent`. The default
is one interpreter worker, so a burst of requests can share one runtime,
cache and MongoDB client. Setting `--workers N` creates N separate workers
with independent instances and application state.

Hyper reads and writes HTTP on a separate Tokio event loop. A worker
admits up to 64 active requests from the common FIFO. A slow upload does
not occupy a Wasm execution slot. The server allows up to 64 simultaneous
body readers, reduced to the queue capacity when that value is smaller.
It applies a 30-second header read timeout and a 30-second idle timeout
between body frames. Configure `--queue-capacity` and `--max-body-bytes`
to bound pending work and individual buffers.

Each worker runs one Wasm call at a time. A request retains its own host
input, fuel balance and deadline across calls. The host assigns a request
ID and calls the guest with that ID and an operation from this table.

| Operation | Meaning | Valid return |
| --- | --- | --- |
| 0 | Start an owned handler future | 0 with one response, or 1–60000 without one |
| 1 | Resume the same future | Same as start |
| 2 | Drop the suspended future | 0 without a response |

A positive result requests a delay in milliseconds before the next poll.
The executor can resume earlier on a socket notification. The existing
`wasmd_http_v1` imports see only the current request during each turn.
Nonblocking WASI stream reads and writes register the current task on
`WouldBlock` when the descriptor grants polling rights. Guests can also use
`wasmd_http_v2.wait_io(fd, write) -> i32` with 0 for read and 1 for write.
A zero result accepts the registration. Retry the operation after waking.
Keep one waiter per direction per socket. The [Rust SDK](../bindings/rust/wasmd-http/)
also schedules fallback turns at 1–16 ms intervals to drive Tokio timers
and background tasks while a request is pending.

The execution deadline starts at the first turn and covers initialization,
suspension and execution. A deadline or dropped HTTP response receiver while
suspended asks the guest to drop only that future. Cleanup uses the remaining
fuel and at most 250 ms, capped by the configured request timeout. A trap,
invalid poll result, exhausted fuel or interruption during an active turn
invalidates the entire instance. Suspended peers fail without replay and
the next request starts a new instance. External writes may already have
committed. A CPU loop or blocking import, including synchronous connects,
can occupy a worker until it returns or hits its deadline. Use cooperative
handlers and avoid holding shared mutable state across awaits.

`--lifecycle-metrics on` records the worker, request ID, queue time and
execution time in microseconds. Async guest errors include execution
context even when metrics are disabled. IDs are local to a worker.

### Serve configuration

| Option | Default | Contract |
|---|---:|---|
| `--lifecycle fresh\|pool\|snapshot\|persistent` | fresh, persistent for async | Persistent mode requires a Core HTTP reactor |
| `--workers N` | on demand, 1 for async | 1–256 interpreter workers |
| `--queue-capacity N` | unlimited | 1–65,536 pending application requests; excess returns 503 `WASMD_SERVE_BUSY` |
| `--pool-max-instances N` | 128 | Outstanding **Core** reservations across all requests/nested Components |
| `--pool-max-bytes N` | 1 GiB | Aggregate defined memory/table **growth ceilings**, not initial size |
| `--pool-idle-memory-bytes N` | 64 MiB | Separate scrubbed memory allocation capacity |
| `--snapshot-max-bytes N` | 64 MiB | Separate aggregate logical image payload |
| `--snapshot-max-entries N` | 128 | 1–65,536 retained module identities, including unsupported ones |
| `--lifecycle-metrics on\|off` | off | JSON counters/timing on stderr after handled requests |

Byte budgets accept zero. Counts must be positive. Pool budget options with fresh or persistent mode, and
snapshot budget options outside snapshot mode, are rejected instead of silently ignored. CLI
reuse enables memory caching only; the embedding `PoolReuseConfig` still exposes independent
table, operand, GC tracking and GC payload budgets.

Admission failure returns HTTP 503 `WASMD_SERVE_CAPACITY`. A Store-local sticky rejection flag
classifies Core errors even when wrapped by the Component linker, without racing shared counters.
Initialization and handler traps preserve existing error codes. One shared watchdog
tracks running calls, including instantiation and start. Before reusing a Store, the
worker disarms its deadline and waits for any racing cancellation to complete.
The guest deadline excludes HTTP I/O and queue wait. A blocking native host
callback must return before the guest can observe cancellation.

`wasmd.serve.lifecycle` reports status and handled-request microseconds.
The legacy HTTP path also includes live/peak admission, idle memory, allocation
hit/miss/failure counts and snapshot capture/hit/fallback/entry/payload counts.
Pool and snapshot counters are process-wide. The `reactor` object reports the
zero-based `worker` index and its cumulative `starts`, `reused` and `discarded`
counts. Concurrent logs can arrive out of order.
Timer latency excludes application queue wait. Use the [external HTTP benchmark](mongodb-http-benchmark.md) for
end-to-end latency. Queue-level rejections do not enter the guest lifecycle log.

```powershell
.\target\release\wasmd.exe run .\private\service.wasm `
  -p 127.0.0.1:8080:8080 -v service-data:/data `
  --fuel 2000000000 --timeout-ms 180000 `
  --lifecycle snapshot --workers 4 --queue-capacity 32 `
  --pool-max-instances 128 --pool-max-bytes 2147483648 `
  --pool-idle-memory-bytes 67108864 --snapshot-max-bytes 67108864 `
  --lifecycle-metrics on
```

Use `--inherit-env SERVICE_TOKEN` when the service needs that host variable.
Use one worker for persistent storage unless the application supports concurrent writers.
An imported Rust/WASI module may entirely fall back even in snapshot mode; counters report reality.

### Budget and transport boundaries

Live logical growth capacity, idle allocation capacity and image payload are **different** budgets.
They exclude compiled code/metadata, imported host resources, filesystem data, I/O buffering,
allocator overhead and transport threads. Images consume capture scratch space and shared backing;
logical reservations are not RSS. They are not a security claim of a total process memory cap.

Services without `wasmd_http_poll` use the existing `tiny_http` transport,
which has its own pre-parsed request queue and connection threads.
`--workers`/`--queue-capacity` bound the application stage, not TCP ingress. Production ingress
still needs connection/header/read/write limits at a front proxy. M20.5 vendors locked tiny_http
0.12.0 with a minimal worker-admission fix: queued connections now reserve reported waiters,
preventing bursty keep-alive connections from stranding later requests. Source, licenses, exact
patch rationale and deterministic regression are in `vendor/tiny_http/WASMD_PATCH.md`.

### Reproducible local acceptance

```bash
cargo test --locked -j 1 -p wasmd --all-features --test lifecycle
cargo test --locked -j 1 -p wasmd --no-default-features --test lifecycle
cargo test --locked -j 1 -p wasmd-cli --test serve_lifecycle
cargo test --locked -j 1 --workspace --all-features
cargo clippy --locked -j 1 --workspace --all-features --all-targets -- -D warnings
rustc --edition 2018 --test vendor/tiny_http/src/util/task_pool.rs -o target/m20-5-task-pool-tests
.\target/m20-5-task-pool-tests
cargo run --release --locked -j 1 -p wasmd-bench --bin wasmd-lifecycle-bench -- target/m20-5-lifecycle.json 200
bash scripts/benchmark-serve.sh --module ./api.wasm --build-label release
```

The Core benchmark reports compile time separately, first request cold time, warm per-request
p50/p95/p99, initialization/invocation distributions, throughput, live/idle/image accounting, and
1/4/8-worker read-only versus first-write COW workloads. This is not a full application throughput
claim. `benchmark-serve.sh` runs genuine HTTP GETs in isolated temporary data directories under
`target`, requires identical successful response hashes across policies, and reports cold/warm/
tail latency for concurrent closed-loop batches. Logs/data are retained for review. Neither tool
claims OS RSS, open-loop saturation or a universal speedup; timings depend on hardware/build/load.

The native CI matrix adds shared lifecycle, real HTTP, transport scheduling and release benchmark
gates on Linux/Windows/macOS and x86_64/ARM64. **No remote CI, commit or push is performed here.**
Cross-platform release acceptance remains open. The CLI now explicitly depends on the maintained
`wasmd-tiny-http = 0.12.0-wasmd.1` package (local alias `tiny_http`), rather than a root Cargo
`[patch]`. Exact package identity survives Cargo packaging, preventing silent fallback to the
unpatched upstream crate. `scripts/check-http-transport.sh` validates identity, package inventory,
license inclusion and the scheduling regression. The fork must be published by an authorized
maintainer before a crates.io CLI release; no name reservation, publication or downstream install
is claimed. Source and binary-archive builds do not require that publication.

### M20.5 local results (2026-09-05)

- Final-source all-feature workspace: **371 passed**, zero failed, one intentional existing
  release-only native benchmark ignore. The seven automatic lifecycle tests and five real HTTP
  process tests are included. Log: `target/m20-5-workspace-tests.log`.
- No-default-feature lifecycle **6 passed**, snapshots **5 passed**. All-feature workspace and
  no-default-feature embedding strict Clippy, formatting and patch checks pass.
- The deterministic vendored transport regression passes. The three-policy concurrent HTTP
  echo test then passes **8 consecutive rounds** (384 isolated request bodies), retaining
  keep-alive clients; no connection-closing test workaround was used.
- Interpreter and hybrid Cranelift Core regressions each pass **65,294 directives / 258 files**,
  zero failed/skipped. Reports: `target/m20-5-interpreter-core.md`, `target/m20-5-cranelift-core.md`.
- Component synchronous **1,118 passed / 29 files**; asynchronous **259 passed / 35 files**,
  zero failed/skipped and **55 existing normative disputes**, unchanged from the selected
  normative compatibility baseline. Reports: `target/m20-5-component-{sync,async}.md`.
- The existing `D:\code\registry\artifacts\registry.wasm` passes **306 real HTTP GETs** across
  fresh/pool/snapshot and 1/4 workers. Every request returns 200 and identical **11,228-byte** UI
  content (SHA-256 recorded in the report). No registry source or production data was changed.
  Snapshot mode captures just **one 1,184-byte helper image**; the other two Core modules per
  request fall back. This is partial Core snapshot acceleration, not a whole-Registry snapshot.
- Final-source Core debug measurements cover **15,600 warm requests** plus 18 first requests,
  read-only/first-write COW, and 1/4/8 workers. Live reservations return to zero and no request is
  rejected. Debug timings are diagnostic, **not optimized performance acceptance**.

Retained raw measurements:

- [Registry HTTP, debug CLI](benchmarks/m20-5-windows-x86_64-http-debug.json)
- [Core lifecycle, debug profile](benchmarks/m20-5-windows-x86_64-lifecycle-debug.json)

In the Registry sample, 4-worker p50 is 61.60 / 73.56 / 77.40 ms for fresh / pool / snapshot.
This run does **not** show a Registry throughput improvement from pooling/snapshots; defaults
remain fresh. Most Registry initialization cannot use an image, and debug scrubbing costs are
significant. Do not extrapolate these small closed-loop measurements to production capacity.

**Earlier acceptance blocker (superseded by the release follow-up below):** this host had roughly 1.2 GiB available commit during the
final build attempts. Standard final-source CLI and benchmark ThinLTO links failed with LLVM/MSVC
out-of-memory errors. Workspace testing succeeded with the temporary linker environment
`_LINK_=/DEBUG:NONE /INCREMENTAL:NO`; the no-default test executables and debug benchmark were
built with final-target `-C debuginfo=0 -C link-arg=/DEBUG:NONE`. These are local command overrides,
not changes to the repository profiles or system settings. An earlier pre-final release benchmark
is not used as final evidence. `target/debug/wasmd.exe` is the verified current CLI; an older
`target/release/wasmd.exe` must not be treated as evidence for this checkpoint.

At that checkpoint, M20.5's implementation and local functional checks were delivered, but its complete release
acceptance checkbox and the M20 parent remained **open** pending memory-available optimized builds,
remote platform gates and transport publication resolution. No commit, push or remote run occurred.

### M20.5 release follow-up (2026-09-05)

The standard `cargo build --release --locked -j 1 -p wasmd-cli` build now succeeds with the
maintained transport package selected. **ThinLTO, one codegen unit and the repository release
profile are unchanged.** No system settings or other applications were modified to obtain this
result. An intermediate renamed-package build still failed under memory pressure; the resumed
final build succeeded once sufficient commit was available. Evidence: `target/m20-5-release-resumed.log`.
The verified runtime is now `target/release/wasmd.exe`, not only the debug executable.

Release regression commands use the same unmodified optimization profile:

```powershell
cargo test --release --locked -j 1 -p wasmd-cli --test serve_lifecycle
cargo test --release --locked -j 1 -p wasmd --all-features `
  --test lifecycle --test snapshots --test instance_pool --test preinstantiation --test native_bridge
```

These final-source release regressions pass **50 tests**, zero failed: real HTTP **5**,
instance pool **15**, shared lifecycle **7**, native bridge **10**, pre-instantiation **7**
and snapshots **6**. Evidence: `target/m20-5-release-tests.log`. This optimized subset
supplements, rather than replaces, the full workspace and specification runs recorded above.
Final-source `cargo clippy --workspace --all-targets --all-features --locked -j 1 -- -D warnings`
also passes (`target/m20-5-final-clippy.log`), as do formatting and patch whitespace checks.

The final-source release benchmark also builds and runs under the standard profile:

```bash
cargo run --release --locked -j 1 -p wasmd-bench --bin wasmd-lifecycle-bench -- target/m20-5-lifecycle-release.json 200
bash scripts/benchmark-serve.sh \
  --module ./api.wasm \
  --report target/m20-5-http-release.json --build-label release
```

Retained optimized measurements (Windows x86_64, Rust 1.85.1):

- [Core lifecycle, standard release](benchmarks/m20-5-windows-x86_64-lifecycle-release.json)
- [Registry HTTP, standard release](benchmarks/m20-5-windows-x86_64-http-release.json)

One-worker warm Core requests for the 1 MiB fixture, in microseconds:

| Workload | Policy | p50 | p99 |
|---|---|---:|---:|
| Read-only | fresh | 274.8 | 553.0 |
| Read-only | pool | 32.8 | 42.6 |
| Read-only | snapshot | 3.4 | 3.9 |
| First write | fresh | 265.7 | 383.2 |
| First write | pool | 32.5 | 65.0 |
| First write | snapshot | 60.0 | 83.9 |

All 15,600 warm requests and 18 cold requests complete; pooled admission rejects zero attempts
and releases every live reservation. Snapshots improve this read-only fixture but still copy
the entire buffer on first write. The full report includes cold latency, p95, throughput,
1/4/8-worker concurrency and live/idle/image budgets. This is a measured fixture, not a universal
speedup guarantee or an RSS measurement.

The optimized Registry sample completes 306 HTTP GETs across all three policies and 1/4 workers,
with every request returning 200 and the identical 11,228-byte UI response. Four-worker p50 is
18.60 / 19.78 / 18.67 ms for fresh / pool / snapshot. Thus the full Registry still shows no
meaningful gain in this small run; fresh remains the default. Module/executable hashes and
snapshot/fallback counters are in the HTTP report. Registry source and production data are untouched.
The retained HTTP report was regenerated after the release test build; its executable SHA-256
is `A2F155D75EC69D579E437E4B1725E029A1405AB5C1D24476588ED123CD8DE18E`.

Transport distribution is no longer an unresolved design decision: the CLI explicitly pins
the maintained `wasmd-tiny-http = 0.12.0-wasmd.1` dependency. Its local Cargo archive includes
the normalized package identity, repair source and original licenses. Release archives now
include the fork notice/licenses, and release/native workflows run the contract checker.
The final [transport contract report](benchmarks/m20-5-windows-x86_64-http-transport.json)
retains the source hash, normalized package inventory and passing deterministic regression.
The actual 26-file `.crate` archive also passes Cargo's independent unpack-and-build verification:

```powershell
cargo package --manifest-path vendor/tiny_http/Cargo.toml --allow-dirty --offline `
  --target-dir target/m20-5-packaging -j 1
```

Evidence: `target/m20-5-package-verify.log`; archive
`target/m20-5-packaging/package/wasmd-tiny-http-0.12.0-wasmd.1.crate`, SHA-256
`5682F85B02BE8E95D574A2CD752682DB2972A1C56A8B92F331512AB5F662B124`.
This checks the fork's default-feature library as an extracted standalone package, not a
crates.io install of the entire CLI or the upstream optional TLS feature combinations.

Actual crates.io publication, ownership checks and downstream installation remain authorized
maintainer operations; nothing was published. See `vendor/tiny_http/WASMD_PATCH.md` for ordering.

Remote Linux/Windows/macOS and x86_64/ARM64 evidence is still pending. This local follow-up
does not close the remote CI gate or the M20 parent, and does not submit or push the working tree.
