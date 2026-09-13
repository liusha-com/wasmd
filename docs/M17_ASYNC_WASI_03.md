# M17 asynchronous Store and WASI 0.3

M17 adds explicit asynchronous execution without changing the meaning of Wasmd's synchronous
API. A synchronous `Store` never starts background work on its own. Embedders opt in by moving
the Store into an `AsyncExecutor`; exclusive ownership returns only when the resulting
`AsyncCall` completes.

## Sub-milestones

1. `[x]` **M17.1 asynchronous Store foundation**
   - runtime-neutral `Future` API with no dependency on Tokio or another executor;
   - bounded fixed-size worker pool shared by cloned executor handles;
   - exclusive Store transfer and recovery through `AsyncOutcome`;
   - configurable cooperative interpreter yield intervals;
   - explicit cancellation, cancel-on-drop, panic containment and synchronous `wait` bridge.
2. `[x]` **M17.2 async host functions and imports**
   - typed `host_async` and `host_async_with_caller` function constructors;
   - linker helpers for asynchronous Core imports with owned arguments and Caller state;
   - standard Waker-driven suspension and exact Core frame continuation;
   - explicit `AsyncRequired` traps at every synchronous call boundary;
   - cancellation and epoch wake-up while a host future is pending.
3. `[x]` **M17.3 async Component exports and canonical call state**
   - `ComponentFunc::call_async` and `ComponentInstance::invoke_async`;
   - runtime-neutral `ComponentAsyncCall`/`ComponentAsyncOutcome` with typed errors;
   - call reservation before scheduling and reentry exclusion across suspension;
   - automatic post-return and resource borrow-scope completion;
   - cancellation, trap and panic-safe activation/pending/scope cleanup.
4. `[x]` **M17.4 canonical `future<T>`**
   - retain and execute all seven canonical future intrinsics;
   - bounded paired endpoint table with packed handles and stale-handle generations;
   - typed one-value rendezvous through Canonical ABI memory and realloc;
   - BLOCKED/completed/dropped/cancelled status and completion-event delivery;
   - strict read/write/cancel/drop endpoint lifecycle and deterministic cleanup.
5. `[x]` **M17.5 canonical `stream<T>`, backpressure and cancellation**
6. `[x]` **M17.6 WASI 0.3 interfaces**
7. `[x]` **M17.7 asynchronous `wasi:http` bodies and requests**
8. `[x]` **M17.8 upstream async conformance closure**
9. `[x]` **M17.9 production and performance closure**

## M17.1 embedding contract

`AsyncExecutor` owns a fixed worker pool, defaulting to the host parallelism capped at four
workers. Clone the executor to share the same pool; creating a new executor creates a separate
pool. An invocation consumes its Store, preventing simultaneous access from the calling thread.
Awaiting or blocking on the call yields an `AsyncOutcome` that
contains both the operation result and the Store:

```rust,no_run
use wasmd::{AsyncExecutor, Engine, Linker, Value};

# async fn example() -> Result<(), Box<dyn std::error::Error>> {
let engine = Engine::default();
let module = engine.compile_text(
    "(module (func (export \"answer\") (result i32) i32.const 42))",
)?;
let mut store = engine.new_store();
let instance = engine.instantiate(&module, &Linker::new(), &mut store)?;
let outcome = AsyncExecutor::default()
    .invoke(store, instance, "answer", Vec::new())
    .await;
let (store, result) = outcome.into_parts();
assert_eq!(result?, vec![Value::from_i32(42)]);
drop(store);
# Ok(())
# }
```

The Future is runtime-neutral and only uses the standard `Future`/`Waker` contract. Dropping an
unfinished call requests cancellation unless `AsyncConfig::cancel_on_drop` is disabled. Callers
that need the final Store after cancelling call `AsyncCall::cancel` and continue awaiting the
outcome. Guest execution observes cancellation at the same deterministic checkpoints used by
fuel and epoch deadlines.

The default cooperative interval is 10,000 interpreter checkpoints. At each interval the worker
calls the operating-system scheduler's yield primitive and records the yield count on the Store.
This does not alter fuel accounting, and synchronous Store execution retains its prior behavior
because cooperative yielding is disabled until the Store enters an `AsyncExecutor`.

M17.1 deliberately does not make host callbacks asynchronous. Existing synchronous host
functions continue to run synchronously on a pool worker. M17.2 adds suspended Core host imports;
Component async canonical functions remain the M17.3 boundary.

## M17.1 verification contract

- a real Core export runs through `AsyncExecutor::invoke` and returns its Store;
- the Future wakes an executor through the standard Waker contract;
- one-worker configuration serializes queued calls and bounds concurrent execution;
- explicit cancellation and cancel-on-drop reach the existing `Trap::Cancelled` checkpoint;
- cooperative yield counts are deterministic for a fixed checkpoint sequence;
- worker panics become a stable host trap instead of unwinding through the caller.

## M17.1 verification

- `cargo test --workspace --all-features --locked`: 214 passed, 0 failed;
- locked Component Model synchronous suite: 1,043/1,043 directives passed across 64 files,
  with 0 failed and 0 skipped; report: `target/m17-1-component-model.md`;
- `cargo clippy --workspace --all-targets --all-features --locked -- -D warnings`: passed;
- dependency advisories, bans, licenses and sources passed; allowed duplicate dependency
  versions remain warnings.

## M17.2 async host imports

Core linkers accept typed asynchronous host functions whose callbacks receive owned values:

```rust,no_run
use wasmd::{FunctionType, Linker, Trap, Value};

let mut linker = Linker::new();
let host_type = FunctionType {
    parameters: Vec::new(),
    results: Vec::new(),
};
linker.define_async_host_function("host", "ready", host_type, |_arguments| async move {
    Ok::<Vec<Value>, Trap>(Vec::new())
});
```

`define_async_host_function_with_caller` additionally moves an owned `Caller` into the future,
so memory and export handles remain valid across suspension without borrowing an interpreter
frame. Callback futures must be `Send + 'static`; returned values are checked against the
declared WebAssembly function type after the future resolves.

When an imported future returns `Pending`, Wasmd registers the worker Waker with the future and
the Store's cancellation and epoch handles, then parks without busy-waiting. A future wake resumes
the same Core call frame at the import boundary. Cancellation or an epoch increment also wakes the
worker and produces the existing deterministic trap before another guest instruction executes.
Waker registrations are removed on success, trap and panic paths.

Synchronous `FunctionHandle::call` and `Instance::invoke` never drive an async callback. They fail
with `Trap::AsyncRequired`, making the sync/async boundary observable and stable. The Store's
temporary async execution mode and cooperative yield interval are restored before it is returned
through `AsyncOutcome`.

M17.2 keeps a suspended Core frame on its bounded worker stack. It consumes no CPU while pending,
but the worker remains reserved for that call. Stackless continuations and higher fan-out
scheduling remain part of the later M17 production-performance closure.

## M17.2 verification contract

- a typed imported future suspends, receives an external wake and resumes subsequent Core code;
- synchronous invocation rejects the same function with `Trap::AsyncRequired`;
- owned Caller access remains valid after suspension;
- explicit cancellation and epoch deadlines wake a pending import;
- result type mismatch and callback/future panic paths fail closed;
- returned Stores leave async mode and recover their previous cooperative-yield policy.

## M17.2 verification

- `cargo test --workspace --all-features --locked`: 219 passed, 0 failed;
- locked Component Model synchronous suite: 1,043/1,043 directives passed across 64 files,
  with 0 failed and 0 skipped; report: `target/m17-2-component-model.md`;
- `cargo clippy --workspace --all-targets --all-features --locked -- -D warnings`: passed;
- dependency advisories, bans, licenses and sources passed; allowed duplicate dependency
  versions remain warnings.

## M17.3 asynchronous Component exports

Component functions and instances expose explicit asynchronous entry points:

```rust,no_run
use wasmd::{AsyncExecutor, CanonicalValue, ComponentInstance, Store};

# async fn invoke(instance: ComponentInstance, store: Store) -> Result<(), Box<dyn std::error::Error>> {
let executor = AsyncExecutor::default();
let outcome = instance
    .invoke_async(&executor, store, "run", Vec::<CanonicalValue>::new())?
    .await;
let (store, result) = outcome.into_parts();
let value = result?;
drop((store, value));
# Ok(())
# }
```

`invoke_async` resolves and reserves the exported function before enqueueing work. The reservation
blocks synchronous and asynchronous reentry while the call is queued, running or suspended in an
M17.2 host future. A missing export or rejected reservation returns `ComponentAsyncStartError`,
which contains both the unscheduled Store and structured diagnostic. `ComponentAsyncCall` forwards
explicit cancellation and cancel-on-drop to the Store; its outcome retains the structured
`ComponentExecutionError` rather than flattening it to a Core trap.

The asynchronous convenience path always completes canonical post-return before resolving its
Future. Function activation, pending post-return and dynamic resource scopes use independent RAII
guards. Cancellation, Core trap, post-return trap and host panic therefore release every temporary
state transition. An embedder cannot accidentally receive a lifted value while borrow handles or
post-return obligations are still live.

M17.3 drives the existing typed synchronous Component function ABI from an asynchronous Store and
can suspend through M17.2 Core host imports. It does not yet accept Component Model async canonical
built-ins, `future<T>` or `stream<T>`; those remain the M17.4 and M17.5 boundaries.

## M17.3 verification contract

- a canonical-lowered host import suspends a Component export and resumes to its lifted result;
- queued/pending calls reject reentry before the worker begins execution;
- pre-scheduling failures return the unchanged Store to the embedder;
- cancellation releases activation and resource scope so the same export can run again;
- successful async calls complete post-return before returning their Store;
- trapping post-return cannot leave the function permanently pending;
- callback panic is contained and releases activation and borrow-scope state;
- the Component wrapper implements the standard Future/Waker contract.

## M17.3 verification

- `cargo test --workspace --all-features --locked`: 226 passed, 0 failed;
- locked Component Model synchronous suite: 1,043/1,043 directives passed across 64 files,
  with 0 failed and 0 skipped; report: `target/m17-3-component-model.md`;
- `cargo clippy --workspace --all-targets --all-features --locked -- -D warnings`: passed;
- dependency advisories, bans, licenses and sources passed; allowed duplicate dependency
  versions remain warnings.

## M17.4 canonical futures

Component validation now retains `future.new`, `future.read`, `future.write`, both cancellation
intrinsics and both endpoint-drop intrinsics as typed executable definitions. Instantiation gives
each component a bounded future table. `future.new` allocates a readable and writable endpoint and
packs their handles into the low and high halves of the Canonical ABI `i64` result. Reused slots
advance a generation, so a previously dropped handle cannot alias a new endpoint.

The table implements a single-value rendezvous. The first async reader or writer records its typed
buffer and returns `BLOCKED`; the opposite endpoint completes the transfer and records a completion
event for the blocked side. Scalar payloads and dynamic payloads use the same Canonical ABI memory
algorithms as component function calls. This includes alignment/bounds validation, configured
string encoding, and guest realloc for values such as `future<string>`.

Future operations expose the specification's `COMPLETED`, `DROPPED`, `CANCELLED`, and `BLOCKED`
codes through `ComponentFutureStatus`. `ComponentInstance::futures()` provides bounded-table
introspection and `take_ready` for the completion-event bridge that M17.5 waitable sets will
consume. A writable endpoint cannot be dropped before completing or observing its reader drop;
copying endpoints cannot be dropped; cancellation is only accepted for a matching pending copy.

M17.4 intentionally does not emulate a blocking synchronous future operation by parking an OS
thread. A synchronous read or write succeeds when its counterpart is already present; otherwise it
returns an explicit unsupported diagnostic. M17.5 adds the canonical waitable-set scheduler used by
async future and stream operations; full upstream task semantics remain an M17.8 boundary.

## M17.4 verification contract

- all seven future canonical definitions survive validation with their type and async options;
- a writable-first `future<u32>` returns BLOCKED and a later read transfers exactly one value;
- `future<string>` performs typed dynamic-memory transfer through guest realloc;
- cancellation returns CANCELLED and leaves the readable endpoint safely droppable;
- dropping the reader causes a pending or later writer to observe DROPPED;
- completed endpoints release their table slots and stale generations are rejected;
- endpoint/type misuse and illegal drop/cancel transitions fail closed.

## M17.4 verification

- `cargo test --workspace --all-features --locked`: 231 passed, 0 failed;
- locked Component Model synchronous suite: 1,043/1,043 directives passed across 64 files,
  with 0 failed and 0 skipped; report: `target/m17-4-component-model.md`;
- `cargo clippy --workspace --all-targets --all-features --locked -- -D warnings`: passed;
- dependency advisories, bans, licenses and sources passed; allowed duplicate dependency
  versions remain warnings.

## M17.5 canonical streams and waitable sets

Validation and execution now cover all seven canonical `stream<T>` intrinsics plus
`waitable-set.new`, `waitable-set.wait`, `waitable-set.poll`, `waitable-set.drop`, and
`waitable.join`. Each stream allocates bounded, generation-checked readable and writable
endpoints in a handle space distinct from futures and waitable sets.

The first asynchronous reader or writer records its Canonical ABI buffer and returns `BLOCKED`.
The matching endpoint copies the smaller of the source length and destination capacity, returns
`COMPLETED | (progress << 4)`, and queues the same completion payload for the blocked endpoint.
This makes backpressure explicit: callers advance their buffer by the reported progress and retry.
Typed values use the existing memory layout, validation and guest realloc machinery; payload-free
streams transfer counts without touching memory. Zero-length copies complete immediately.

Waitables can move between sets with `waitable.join`; joining set zero removes membership.
`poll` returns `NONE` when no member is ready. `wait` sleeps on a shared event generation instead
of busy-spinning and wakes for stream/future completion or Store cancellation. Events use the
standard kind codes and write the waitable handle plus copy result to Canonical ABI memory.
Dropping an endpoint removes stale set membership, while dropping the opposite endpoint queues a
`DROPPED` event for an outstanding operation.

The remaining M17.8 conformance work is cross-component task/endpoint transfer, subtask events and
the complete upstream asynchronous proposal suite; it is not represented as silently compatible.

## M17.5 verification contract

- all stream and waitable canonical definitions survive validation with their options;
- a three-value write against a two-value read reports progress two and preserves backpressure;
- the blocked endpoint receives the correct stream event kind, handle and packed payload;
- cancellation restores an endpoint to idle and returns `CANCELLED`;
- opposite-end drop delivers `DROPPED`, endpoint slots are reclaimed, and stale handles fail;
- zero-length copies complete without suspension and endpoint drop removes waitable membership.

## M17.5 verification

- `cargo test --workspace --all-features --locked`: 234 passed, 0 failed;
- locked Component Model synchronous suite: 1,043/1,043 directives passed across 64 files,
  with 0 failed and 0 skipped; report: `target/m17-5-component-model.md`;
- `cargo clippy --workspace --all-targets --all-features --locked -- -D warnings`: passed;
- dependency advisories, bans, licenses and sources passed; allowed duplicate dependency
  versions remain warnings.

## M17.6 ratified WASI 0.3 host interfaces

Wasmd now has a dedicated `wasmd-wasi-03` host crate locked to the ratified WASI `0.3.0`
release at WebAssembly/WASI commit `3ee2a590c766594ae44a54730fc74fc27da5c609`.
`spec/wasi-03-inventory.json` records every non-HTTP interface family included by the standard
CLI imports world, the operational subset in this milestone, and the remaining async-transfer
boundary. The inventory deliberately excludes unstable timezone and later `0.3.x` additions.

The host implements the stable synchronous/value surface for CLI environment and exit, system
and monotonic clocks, secure and deterministic random sources, and capability-based filesystem
types/preopens. WASI 0.3 naming and shape changes are explicit: `get-initial-cwd`,
`system-clock`, signed system-clock seconds, `get-resolution`, and `get-insecure-seed` do not
alias their 0.2 spellings. Monotonic `wait-until` and `wait-for` are callable through the async
Component API, observe Store cancellation in bounded intervals, and fail deterministically when
a replay clock cannot advance.

The existing deny-by-default capability context is shared across 0.2 and 0.3 without granting
ambient process state. An empty filesystem capability still links the standard interface and
returns an empty preopen list. Deterministic mode omits secure-random imports. Socket namespaces
carry no authority, while socket operations remain in the M17.8 cross-component async-transfer
closure.

The CLI accepts `--wasi-03`, auto-detects `wasi:cli/run@0.3.0`, and links only the requested WASI
generation. `--wasi-02` does not silently opt into 0.3. CLI stdio and filesystem/socket
stream-bearing operations are represented in
the locked inventory but require M17.8 endpoint transfer before they are marked operational.

## M17.6 verification contract

- the checked-in inventory equals the public crate constants and official pinned revision;
- `@0.3.0` environment imports return only explicitly granted arguments, variables and cwd;
- deterministic system/monotonic clocks and insecure seed values are reproducible and bounded;
- an async monotonic wait executes through `ComponentInstance::invoke_async`;
- filesystem preopens link and return an empty list without an explicit directory grant;
- deterministic mode omits secure random and produces a stable link failure when requested;
- CLI `--wasi-03` links 0.3 imports independently of `--wasi-02`.

## M17.6 verification

- `cargo test --workspace --all-features --locked`: 242 passed, 0 failed;
- locked Component Model synchronous suite: 1,043/1,043 directives passed across 64 files,
  with 0 failed and 0 skipped; report: `target/m17-6-component-model.md`;
- `cargo clippy --workspace --all-targets --all-features --locked -- -D warnings`: passed;
- dependency advisories, bans, licenses and sources passed; allowed duplicate dependency
  versions remain warnings.

## M17.7 asynchronous WASI HTTP

M17.7 implements the ratified `wasi:http@0.3.0` contract instead of aliasing Preview 2 HTTP.
`wasi:http/types` provides fields, request options, request and response resources with the
standard `stream<u8>` body and future-based transmission/trailers shapes. `wasi:http/client.send`
is an async Component function backed by the existing bounded transport, and
`handle_incoming_03` invokes exported `wasi:http/handler.handle` services.
`wasmd serve` detects that export and selects the 0.3 linker/handler path without mixing 0.2
interfaces into the component.

Imported host instances now share the enclosing component's future and stream tables. Host-ready
body streams preserve unread batches and close after the buffered payload, while ready futures
retain only their readable endpoint. HTTP retains the deny-by-default authority allowlist,
header/body byte limits, request timeouts, cancellation propagation and immutable received
headers. The outer embedding API remains buffer-oriented so listeners can enforce a hard bound;
streaming CLI/filesystem/socket operations and general cross-component task transfer remain M17.8.

## M17.7 verification contract

- the locked inventory marks `wasi:http/types`, `client` and `handler` operational;
- the exact 0.3 `fields.copy-all` spelling links and executes;
- outgoing client transport sends a bounded request body and returns a buffered response body;
- incoming handler hosting transfers request/response resources and body bytes through the shared
  canonical stream table;
- host-ready streams preserve all bytes across bounded reads and reject configured-limit excess;
- deterministic and deny-by-default capability behavior from M17.6 remains unchanged.

## M17.7 verification

- `cargo test --workspace --all-features --locked`: 247 passed, 0 failed;
- locked Component Model synchronous suite: 1,043/1,043 directives passed across 64 files,
  with 0 failed and 0 skipped; report: `target/m17-7-component-model.md`;
- `cargo clippy --workspace --all-targets --all-features --locked -- -D warnings`: passed;
- dependency advisories, bans, licenses and sources passed; allowed duplicate dependency
  versions remain warnings;
- `cargo fmt --all -- --check` and `git diff --check`: passed.

## M17.8 work in progress (2026-09-02)

**Not accepted as complete.** The async profile is now executable and exposes failures rather
than classifying them as M17 deferred directives. This checkpoint implements:

- `wasmd test-component ... --async [--filter PATTERN]`, with a non-empty selection requirement;
- a two-second deadline for both instantiation (including Core start functions) and invocation;
  timed-out calls request cancellation and their instances cannot be reused by later directives;
- async trap assertions check the expected diagnostic. Timeout, unsupported execution and missing
  component/export errors cannot count as successful traps. The synchronous profile retains its
  historical diagnostic-agnostic trap matching, with runner failures excluded;
- Core ABI selection from canonical options, independent of the function's async effect;
  immediately resolved async lowers write the result buffer and return `RETURNED = 2`;
- native `task.return`, per-invocation context reset, callback EXIT/YIELD/WAIT, duplicate/missing
  return rejection, result-type and memory-instance/string-encoding agreement checks;
- cancellation and epoch checks while callback/waitable waits run outside the interpreter;
- shared nested-component future/stream tables with structural payload type registration, so
  matching types at different local indices interoperate and different payload types do not;
- 28-bit async handles (17 slot bits, 9 generation bits, 2 kind bits) that survive callback packing;
  exhausted generations retire, unknown-kind handles trap, invalid joins preserve old membership,
  and live waitable-set allocation is bounded.

Verification at this checkpoint:

| Gate | Result |
|---|---|
| Workspace tests (`--all-features --locked -j 1`) | 254 passed, 0 failed |
| Component synchronous profile | 29 files, 1,053 passed, 0 failed, 65 deferred |
| Component async profile | 35 files, 142 passed, **172 failed**, 0 deferred/skipped |
| `cross-task-future.wast` | 2/2 passed |
| `cross-abi-calls.wast` with strict option validation | 47/49 passed |
| Clippy (`--all-targets --all-features --locked -D warnings`) | passed |
| Dependency audit (`cargo deny check`) | passed; permitted duplicate-version warnings |
| Formatting and patch whitespace | passed |

The synchronous file count excludes the 35 async files previously listed only as deferred.
Ten directives outside the async directory now execute instead of being deferred, raising the
synchronous passed count from 1,043 to 1,053. Async totals must not be compared to the earlier
permissive runner's totals: expected-trap checks are now stricter and deferred cases are failures.
The two remaining `cross-abi-calls` failures are the 17-parameter async paths: the lift specifies
memory but its zero-result `task.return` does not, conflicting with the pinned Canonical ABI
`LiftOptions.equal` rule. Keep them visible; do not silently weaken runtime checks or patch the
upstream fixtures to obtain a green report.

Reproduce the full async report:

```powershell
.\target\debug\wasmd.exe test-component target/component-model-d98a0c4 --revision d98a0c4553fba25d707810777a589bf17a068db6 --async --report target/m17-8-async.md --json
```

Focused regression fixture: `examples/component/async-task.wat`. It exercises callback yield,
stackful immediate return, fresh context, duplicate/missing returns, invalid callback codes,
wrong result types and mismatched memory instances. Tests also cover cancellation/epoch waits,
cross-index structural types and handle-kind/packing boundaries.

### M17.8 continuation: stackless subtask checkpoint

Async canonical lowers targeting callback-style native lifts can now return a packed
`STARTED | (handle << 4)` while the callee is suspended. The caller can execute subsequent
Core instructions before progressing the callee through waitable poll/wait or another
callback's YIELD/WAIT loop. Each continuation saves its task-local context and result/cancel
state; only one Core segment executes at a time, without cloning Store or guest stacks.
Backpressure remains instance state rather than being restored from a task snapshot.

This checkpoint adds:

- one-shot `SUBTASK`/`RETURNED` events and result-area writes when `task.return` resolves;
- a separate resolution-delivered state: `subtask.drop` requires delivery, not just completion;
- cooperative callback cancellation via `TASK_CANCELLED`, acknowledged by `task.cancel`,
  preserving the caller's result area when no result is returned;
- `subtask.cancel` consuming an already-pending resolution, rejecting duplicate requests or
  already-delivered resolutions, and rejecting synchronous cancellation of waitable-set members;
- detached callback continuation after an eager return, progressed at subsequent scheduler points;
- reservation cleanup on subtask traps/unwind, including removal from waitable sets;
- rejection of resource-bearing subtask signatures before lifting/transferring caller handles;
- monotonically allocated, non-reused 28-bit subtask handles, a 65,536-entry live bound and a
  64-level host scheduler recursion bound; all progress observes Store interrupts.

The seven new workspace tests cover two suspended calls in one component, independent contexts,
result-buffer sentinels, callback cancellation, nested WAIT, one-shot events, completion versus
delivery, duplicate cancellation, detached continuations, failed admission, limits and cleanup.
The integration fixture is `examples/component/async-subtasks.wat`; scheduler implementation
and focused tests are in `crates/wasmd/src/component_runtime/subtasks.rs`.

Official profile results (same pinned revision and strict trap matching):

- synchronous profile: 29 files, 1,053 passed, 0 failed, 65 deferred;
- async profile: 35 files, **147 passed, 167 failed**, 0 deferred/skipped (previously 142/172);
- `drop-subtask.wast`: all 3 directives pass, including the premature-drop trap;
- `big-interleaving-test.wast`: 31 passed, 24 failed (previously 28/27);
- `cross-task-future.wast` remains 2/2; `cross-abi-calls.wast` remains 47/49;
- `cancel-subtask.wast` remains 1 passed, 1 failed: its latter call uses a synchronous lift
  waiting inside the Wasm stack, which this stackless scheduler cannot suspend. The runner
  deadline still reports a failure; the fixture is not rewritten or counted as deferred.

Reports: `target/m17-8-subtasks-async.md`, `target/m17-8-subtasks-sync.md`.
Workspace verification: 261 tests passed (`--all-features --locked -j 1`), including seven
new subtask tests; Clippy with warnings denied, formatting and patch whitespace checks passed.
This is **not** complete async Component Model support or M17.8 acceptance.

### M17.8 continuation: callback admission and waitable guards (2026-09-03)

Backpressured callback subtasks now return `STARTING` without lifting arguments. The caller's
flat Core values and adapter are retained; pointed-to argument data is read only when the
callee enters. `STARTED` therefore signals when the caller may reuse argument memory.
Cancellation before admission returns `CANCELLED_BEFORE_STARTED = 3` without touching argument
or result memory, invoking realloc, or running callee code. Already-queued calls are counted
per component, so newly arriving calls also queue instead of bypassing pending admission.
Each resume rechecks backpressure; decrementing then incrementing backpressure before a tick
does not release waiting tasks. Admission accounting is released on cancellation and errors.

Progress events coalesce: entering and returning within one scheduler segment produces only
the final RETURNED event. A STARTED event is observable if the newly entered callee suspends.
This remains the callback-style subset, not a stackful continuation implementation.

Waitable sets now retain waiter registrations across parked callbacks and blocking waits.
Dropping a nonempty set or a set with waiters traps, without deleting its membership. Resume,
cancellation and unwind release the registrations. Failed future/stream endpoint drops no
longer detach their waitable membership before the endpoint lifecycle check succeeds.
Lifting a future/stream still joined to a waitable set traps, both for flat values and endpoints
nested in memory-backed values. Adapter membership references are weak to avoid making a
caller's pending-job table own itself through the retained caller adapter. These checks do
not constitute full endpoint ownership/nominal identity or instance poisoning.

Regression fixture: `examples/component/async-backpressure.wat`. It checks nested backpressure,
release/re-enable, a mutated argument buffer read at admission, argument reuse after STARTED,
result sentinels and cancellation with invalid argument/result addresses. Additional tests cover
queue fairness, event coalescing, waiter cleanup and flat/nested joined-endpoint transfer.

Verification for this checkpoint:

| Gate | Result |
|---|---|
| Workspace (`--all-features --locked -j 1`) | 267 passed, 0 failed; six new tests |
| Component synchronous profile | 29 files, 1,053 passed, 0 failed, 65 deferred |
| Component async profile | 35 files, 151 passed, **163 failed**, 0 deferred/skipped |
| `big-interleaving-test.wast` | 33 passed, 22 failed (previously 31/24) |
| `trap-if-transfer-in-waitable-set.wast` | all 5 directives passed (previously 3/2) |
| Clippy, formatting, patch whitespace | passed |

The pinned upstream fixtures and strict async trap matching are unchanged. Reports are
`target/m17-8-admission-async.md`, `target/m17-8-admission-sync.md`, and
`target/m17-8-admission-workspace.log`. M17.8 remains **in progress**, not accepted.

### M17.8 continuation: synchronous lower and stream readiness (2026-09-03)

Synchronous canonical lowers targeting native async **callback-style** lifts now use the
subtask scheduler. They retain deferred arguments and wait for task resolution, not callback
EXIT. An eager `task.return` resumes the caller while the callee's remaining callback work is
retained; subsequent synchronous waits can progress sibling callbacks. Synchronous results are
held as canonical values and lowered using the caller's normal flat/indirect result ABI.
Traps and Store interruption release the pending synchronous call's scheduler reservation.
This does not preserve an arbitrary suspended Wasm/native stack: a non-callback callee that
blocks inside synchronous Core execution still requires the planned continuation work.

Canonical stream progress now follows the readiness protocol:

- zero-length operations rendezvous rather than always completing eagerly;
- when both sides use zero-length buffers, the writer completes and the reader stays pending;
- a subsequent nonzero write wakes that reader, while retaining the write for the next read;
- repeated reads/writes can accumulate progress in the outstanding complementary buffer until
  event delivery, including advancing the destination address between partial writes;
- event delivery reclaims the remaining buffer; later operations cannot silently consume it;
- endpoints stay busy until their event is delivered; duplicate copies and busy drops trap;
- cancellation delivers an already-ready partial result, and peer drop preserves accumulated
  progress while delivering DROPPED; after delivery a DONE endpoint only permits drop;
- buffered host consumption notifies a pending guest writer, while host-ready stream batches
  retain their existing drain-until-closed behavior.

Regression fixtures are `examples/component/sync-lower-async-callback.wat` (caller release
after early return) and `examples/component/stream-partial-progress.wat` (memory offsets,
coalesced progress and buffer reclamation). Unit coverage also checks both zero-length arrival
orders, busy/done guards, partial cancellation, bounded host drain and interrupted sync calls.
The unmodified pinned `zero-length.wast` now passes both directives, including its multi-component
producer/consumer handshake. Resource-bearing payloads, general synchronous stream waits and
full endpoint ownership remain outside this checkpoint.

Verification for this checkpoint (`--locked`, Cargo build/test jobs limited to `-j 1`):

| Gate | Result |
| --- | --- |
| Workspace, all features | 271 passed, 0 failed |
| Component synchronous profile | 29 files, 1053 passed, 0 failed, 65 deferred |
| Component async profile | 35 files, 158 passed, **156 failed**, 0 deferred/skipped |
| `zero-length.wast` | 2 passed, 0 failed |
| `big-interleaving-test.wast` | 38 passed, 17 failed |
| Clippy (all targets/features, warnings denied), formatting, patch whitespace | passed |

The async profile gains seven passing directives compared with the preceding 151/163
checkpoint; upstream fixtures and strict trap matching remain unchanged. Reports are
`target/m17-8-sync-lower-workspace.log`, `target/m17-8-sync-lower-sync.md`, and
`target/m17-8-sync-lower-async.md`. M17.8 remains **in progress**, not accepted.

### M17.8 continuation: explicit Core stacks and local handles (2026-09-03)

Core function invocation now uses owned function/control frames rather than recursive Rust
calls for guest control flow. `CoreContinuation` preserves instruction positions, operands,
locals, branches, loops, tail calls and exception handlers. A resumable host factory is called
once; its retained operation returns `Pending` without replaying guest effects. Continuations
are single-use and bind to one Store identity (a cloned Store is rejected). Fuel, cancellation,
epoch checks and call-depth policy remain in effect; parked depth is uncharged between polls.
Dropping a continuation releases retained operations without executing them.

The native subtask scheduler now runs callback lifts, stackful async lifts and async-typed
synchronous lifts through these frames. Synchronous canonical lowers retain a pending call
instead of blocking their Rust host closure. Callback/synchronous bodies retain exclusive
admission across a suspended nonempty Core stack; callback return releases that admission.
Resolved background work can progress before a subsequent async lower. This is still not the
complete guest-thread, reentry, start-function or direct-host admission protocol.

Synchronous future/stream copies now suspend Core execution and consume their completion
event on resume. Unwind cancels the retained copy and unregisters its synchronous waiter.
Joining, transferring or explicitly cancelling an endpoint with a synchronous waiter is
rejected, as is synchronous cancellation of a waitable-set member. Copy buffers are checked
for alignment and their full memory range before being retained, with the canonical element
limit applied before allocation. Zero-length rendezvous ignores its unused pointer, including
out-of-bounds/unaligned values, as required by the pinned Buffer constructor. Non-numeric
intra-component rendezvous is rejected per the
pinned temporary restriction; the string/realloc regression now transfers between components.

Guest future/stream endpoints, waitable sets and subtasks share a component-local index space.
Internal generational endpoint identities do not escape through Core handles. Lifting removes
the source index, lowering creates the receiving index, and callback/wait events translate
back into the receiver's local space. DONE/busy endpoints cannot be lifted. Resource handles
and nominal async payload identities have not yet joined this complete ownership protocol.
Owning component teardown drains pending jobs outside the scheduler lock to break retained
Core/import cycles and allow waiter cleanup.

New regressions cover 10,000 nested calls suspended without replay, exception handling after
nested suspension, rejection of cloned Store budgets, cancellation/drop cleanup, local handle
reuse across independent instances, synchronous copy waiter cleanup, and
`examples/component/stackful-subtasks.wat` (two tasks with 100 nested calls and independent
context slots, repeatedly returning 42). Existing canonical copy/stackless tests remain active.

The full Core suite was rerun after the interpreter replacement: **258 files, 65,294 passed,
0 failed/skipped**. The synchronous Component profile remains **29 files, 1,053 passed,
0 failed, 65 deferred**. The final all-feature workspace run passed **279 tests** with no
failures. Strict workspace/all-target/all-feature Clippy (`-D warnings`), `cargo fmt --check`
and `git diff --check` passed. Builds use `--locked -j 1`.

The final unmodified pinned async profile is **35 files, 188 passed, 126 failed,
0 deferred/skipped**. `async-calls-sync`, `same-component-stream-future`, `sync-streams`,
`trap-if-done`, `drop-stream` and `zero-length` now pass their complete files. Failures
still include unsupported explicit guest threads, resource ownership, instance poisoning,
reentry/start/deadlock rules and the documented source discrepancies. This is a checkpoint,
**not M17.8 completion**; the failed directives remain visible and the CLI exits nonzero.

Verification artifacts (local, not committed):

- `target/m17-8-continuation-workspace.log`
- `target/m17-8-continuation-core.md`
- `target/m17-8-continuation-sync.md`
- `target/m17-8-continuation-async.md`

Pinned-source conflicts are documented separately in
[M17.8 source discrepancies](M17_8_SPEC_DISCREPANCIES.md); they remain failures in the runner.

The first full parallel build exhausted Windows virtual memory. The retry with `-j 1` passed;
no system page-file settings were changed. Reports: `target/m17-8-sync.md` and
`target/m17-8-async.md`.

### M17.8 continuation: threads, nominal ownership and WASI streams (2026-09-03)

This section supersedes the earlier checkpoint's current status; earlier reports above remain
historical results. M17.8 was accepted on 2026-09-04 with normative prose as the compatibility
authority for the locked Component Model revision.

Implemented in this continuation:

- Cooperative `thread.index`, `thread.new-indirect`, suspend/resume/switch paths retain explicit
  Core frames, per-thread contexts and shared task return/cancellation outcomes. Ready work
  precedes external-I/O polling, with rotation to prevent low-index starvation. A repeated
  100-frame switching fixture returns 42 and leaves the thread table empty.
- Guest Core traps poison the component instance; subsequent entry fails. Native async
  resolution may return before callback EXIT. Closed wait-graph cycles are diagnosed, without
  treating every pending external endpoint as a deadlock. Post-return restores its saved task
  context and guards prohibited canonical calls. Empty waitable poll clears both event words.
- Resources now share the local guest handle table with streams/futures/subtasks/sets, with
  LIFO index reuse. Instantiated ResourceUniverse identities replace local resource ordinals
  in async payload fingerprints. Imported bare types, instance aliases and outer types preserve
  nominal identity; canonical lowering resolves the callee identity in the caller's table.
- Resource payloads move only when a stream/future actually copies its consumed prefix.
  Pending/cancelled writes retain unconsumed guest ownership. Scoped loans survive nested
  tasks and post-return; borrowed-handle drop does not run an owned destructor. Completion
  events retain a future's busy/drop guard until delivery, including delivery through cancel.
- Host stream consumers persist across multiple guest writes until writer close or error,
  returning a completion future. Capability/quota rejection happens before lifting a rejected
  buffer. Payload types are checked before allocating ready host endpoints.
- WASI 0.3 stdin/stdout/stderr and filesystem read/write/append/directory streams use canonical
  endpoints and completion futures. Output supports multiple batches and preserves prior
  successful batches on a later error. File writes retain the descriptor after guest drop.
  Reads are bounded snapshots and report truncation instead of false successful EOF. File
  descriptors opened for writing retain a separate OS append handle for atomic append position.
- The WASI 0.3 socket constructors and DNS entry point return typed `access-denied` results.
  No TCP/UDP capability or operational networking is enabled. The inventory promotes stdio,
  but continues to list sockets as deferred.

The built-in host profile deliberately provides configured in-memory stdin rather than ambient
OS stdin and grants no network capability. Both are explicit capability choices permitted by
WASI: unavailable socket/DNS operations return typed `access-denied`. File/directory reads are
bounded finite streams. The future i64/table64 extension marked with the elephant annotation in
the pinned prose is outside this revision's normative baseline and remains future proposal work.

Verification artifacts for this continuation (local, not committed):

- `target/m17-8-accepted-workspace.log`: 298 tests passed, zero failures.
- `target/m17-8-accepted-clippy.log`: strict workspace/all-target/all-feature Clippy passed.
- `target/m17-8-accepted-core.md`: 258 files, 65,294 passed, zero failed/deferred/skipped.
- `target/m17-8-accepted-sync.md`: 29 files, 1,118 passed, zero failed/deferred/skipped.
- `target/m17-8-accepted-async.md`: 35 files, 259 passed, zero failed,
  55 normative-prose disputes, zero deferred/skipped.
- `cargo fmt --all --check` and `git diff --check`: passed.

The synchronous Component profile previously deferred 65 directives; nominal substitution,
post-return and resource-handle fixes now pass all **1,118 directives across 29 files**.
The accepted async profile is **259 passed, 0 failed, 55 normative-prose disputes and no
deferred/skipped directives** across 35 files. Disputes are not passes: the runner reports them
separately and requires exact path, source SHA-256, line and normative observation. Any modified
source or unrelated diagnostic is a real failure. The unmodified checkout and raw details remain visible.

### M17.8 acceptance checklist

All normative M17.8 items are closed. M17.9 was scoped as production/performance hardening, not
as a place to hide a failed M17.8 directive.

1. `[x]` **Thread admission and scheduling.** Explicit Core continuations, implicit/explicit
   task state, ancestor admission, switching, cancellation, poisoning and deadlock regressions
   pass. Plain host code suspends through the resumable API rather than native stack capture.
2. `[x]` **Exceptional ownership closure.** Resource transfers, nominal substitution, loans,
   cancellation and teardown pass; composite moves snapshot and transactionally restore the
   resource table, universe tokens and guest indices if a later nested move fails.
3. `[x]` **WASI stream capability profile.** Bounded stdio/filesystem streams and completion
   futures pass; append uses an OS append handle. Network is intentionally ungranted and returns
   typed denial, rather than exposing ambient sockets.
4. `[x]` **Pinned-source compatibility decision.** Normative prose was selected explicitly.
   The exact 55 directive ledger is machine-enforced by path, source SHA-256, line and observed
   behavior, and separately reported; no broad pattern, skip, deferred marker or source edit is used.
5. `[x]` **Final release gate.** Core, synchronous Component, normative async Component,
   all-feature workspace tests, formatting, strict Clippy and diff checks pass on the same tree.
   Component exports now execute in section order and correctly extend their index spaces.

## M17.9 production and performance closure

M17.9 makes overload behavior measurable and bounded without changing the Store-ownership
contract established in M17.1. `AsyncExecutor::new` admits at most 256 queued calls per worker;
embedders can select an exact queue budget with `AsyncExecutor::with_queue_capacity`. Admission
above the running-worker plus queue budget completes immediately with the stable host trap
`asynchronous executor queue is full`. The rejected call is never executed, and its Store is
returned with its previous asynchronous/yield configuration restored.

`AsyncExecutor::metrics` returns a lock-free snapshot suitable for health endpoints and metrics
exporters. It exposes accepted, started, completed, trapped, cancelled, panicked and rejected
totals plus current/peak queued and active gauges. The metrics contain no guest-selected labels,
so their cardinality is bounded. Worker operation panics remain contained as stable host traps.

The release microbenchmark now measures asynchronous dispatch in addition to parsing, validation,
cache loading, instantiation and Core invocation. `scripts/check-benchmark.ps1` compares a candidate
with a baseline captured on the same host and fails when any latency metric exceeds the selected
percentage budget; it deliberately does not encode cross-machine absolute timing thresholds.
Both benchmark scripts run on Windows PowerShell 5 as well as PowerShell 7.

### M17.9 acceptance checklist

1. `[x]` **Bounded overload.** Default and explicitly configured executors bound admitted calls;
   saturation rejects without blocking the submitter or losing Store ownership.
2. `[x]` **Operational telemetry.** Lock-free, low-cardinality counters cover queue depth,
   concurrency, rejection, completion, traps, cancellation and contained panics.
3. `[x]` **Concurrency stress.** A 2,000-call saturation regression proves completion accounting,
   empty final queue/active gauges and the configured four-worker concurrency ceiling.
4. `[x]` **Performance gate.** Release JSON includes async dispatch latency/throughput and a
   same-host, configurable regression comparator. The accepted Windows sample measured 392-491
   ns Core invokes and 1.63-1.88 us asynchronous dispatch; these are observations, not portable
   product guarantees.
5. `[x]` **Release quality.** The all-feature workspace test suite, strict all-target Clippy,
   formatting and diff checks pass on the M17.9 tree without regressing the M17.8 conformance gate.
