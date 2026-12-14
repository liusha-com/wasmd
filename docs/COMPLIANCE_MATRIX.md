# WebAssembly Core 3.0 Conformance Matrix

The December 11, 2026 edition of [Core 3.0](https://webassembly.github.io/spec/core/)
is tested against [WebAssembly/spec at c92c47a](https://github.com/WebAssembly/spec/tree/c92c47aa986f7e88a1bf355a17aaeeaa401f23ca/test/core).
[`spec/baseline.json`](../spec/baseline.json) pins the full commit, file and directive
counts, and SHA-256 digests of the paths and contents.

| Specification area | Primary implementation | Primary acceptance | Status |
|---|---|---|---|
| Binary format and types | `wasmd-binary`, `wasmd-types` | binary/types/core WAST，decoder fuzz | Passed |
| Static validation | `wasmd-validation` | invalid/malformed WAST，validator fuzz | Passed |
| Instantiation and scalar execution | `wasmd-runtime` | linking, start, numeric, memory, table | Passed |
| Bulk memory, multi-value, references | runtime/validation | bulk, multi-value, reference-types | Passed |
| SIMD and Relaxed SIMD | runtime portable scalar backend | SIMD/relaxed-SIMD complete opcode matrix | Passed |
| memory64, multi-memory, tail calls, exceptions | binary/validation/runtime | proposal Core suites | Passed |
| GC, recursive types, function references | types/validation/runtime | GC/function-references Core suites | Passed |
| WAT and WAST directives | `wasmd-text`, `wasmd-spec-test` | 260 files, 65,535 directives | Passed on both backends |

WASI Preview 1 and planned Wasm-native ecosystem specifications are excluded from Core conformance percentages. Core 3.0 release decisions require complete run reports for the locked suite; sampled unit tests are not a substitute.

## December 2026 verification

On Ubuntu 24.04 x86_64 under WSL 2 with Rust 1.85.1, the interpreter and
Cranelift hybrid backend each passed all 65,535 directives. Both reports
recorded zero failures, skips, disputes and deferrals. Cranelift used
interpreter fallback. Its compilation counts were 2,449 native, 274 hybrid
and 6,195 interpreted functions.

The new cases exercise mixed-width memory copies, exception references,
GC aggregate initialization, cross-module imports, tail calls and relaxed
SIMD arithmetic. The runner now checks the execution trap category and
separates linking failures from start-function traps.

The Core binary version, feature bits and public engine configuration are
unchanged. Portable caches store the Wasm bytes and revalidate them at load
time. Validation now rejects unrelated reference hierarchies and multiple
supertypes, including in previously cached modules.

To reproduce the run, set `SPEC` to a checkout of the pinned commit.

```sh
bash scripts/check-spec.sh --spec-root "$SPEC"
for backend in interpreter cranelift; do
  report="target/core-$backend.md"
  cargo run --locked -p wasmd-spec-test --features cranelift --bin wasmd-spec-test -- \
    "$SPEC/test/core" "$report" "$backend" core
  python3 scripts/check-core-report.py "$report"
done
```

## Historical baseline

M19.5 ran the August baseline (`fc209c5ed8afc4dfeb9252024d217da3376c7a6f`, 258 files) on Windows x86_64 with the interpreter and optional Cranelift hybrid backend.
Both produced 65,294 passed and zero failed/skipped. Native-backend compilation-event coverage was 2,442 fully native,
269 hybrid, and 6,127 interpreted functions. This is not dynamic execution coverage or a claim that every Core
instruction has native lowering. Cross-platform CI awaits remote results; see [M19 acceptance](M19_CRANELIFT_BACKEND.md).

## Component Model and WASI 0.2 Release Matrix

| Area | Locked baseline | Primary acceptance | Status |
|---|---|---|---|
| Component Model synchronous profile | `WebAssembly/component-model@d98a0c4553fba25d707810777a589bf17a068db6` | 29 files, 1,118 passed, 0 deferred/failed/skip; async files run separately | Passed (selected profile) |
| WASI 0.2 interface surface | `spec/wasi-02-inventory.json` | Exact match between Rust constants and JSON contract | Passed |
| WASI HTTP proxy | incoming-handler 0.2.0/0.2.3/0.2.4/0.2.9/0.2.12 | Registry, positive resource injection, negative missing-response fixture | Passed |
| Capability security | deny-by-default context | filesystem escape, outgoing authority confusion, socket denial | Passed |
| HTTP security limits | CLI configuration and context limits | request/response headers/body, fuel, deadline, cancellation | Passed |
| Release supply chain | Cargo.lock, cargo-deny, SPDX 2.3 | gated platform archives, SHA-256, two-build reproducibility | Passed |

The inventory defines M16 release compatibility. Adding or removing versions, interface families, default capabilities,
or service-limit categories requires updating the inventory, Rust constants, tests, and changelog together, not only the linker.

## M17 asynchronous execution matrix

| Area | M17.1 contract | Primary acceptance | Status |
|---|---|---|---|
| Async Store ownership | Store moves into `AsyncCall` and returns in `AsyncOutcome` | Core export and Store recovery | Passed |
| Executor fairness | fixed worker pool and configurable yield interval | serialized one-worker queue and deterministic yield count | Passed |
| Cancellation | explicit handle and cancel-on-drop | stable `Trap::Cancelled` | Passed |
| Runtime interoperability | standard Rust `Future`/`Waker` only | runtime-neutral block-on test | Passed |
| Async Core host imports | M17.2 typed futures | suspend/resume, Caller, cancellation, epoch, sync rejection | Passed |
| Async Component exports | M17.3 explicit async API | reentry, post-return, cancellation, trap/panic cleanup | Passed |
| Canonical `future<T>` | M17.4 paired endpoints | typed rendezvous, status/event, cancel/drop, dynamic payload | Passed |
| Canonical `stream<T>` + waitable sets | M17.5 | typed batch rendezvous, backpressure, cancel/drop, join/poll/wait events | Passed |
| WASI 0.3 base interfaces | M17.6 | pinned 0.3.0 inventory, CLI/clocks/random/filesystem capabilities | Passed |
| WASI 0.3 HTTP | M17.7 | standard types/client/handler, stream bodies, future trailers, bounded transport | Passed |
| Cross-task async transfer | M17.8 | CLI/filesystem streams and upstream async profile | Passed: async 259 passed, zero failed, 55 normative disputes, zero deferred/skipped |
| Stackless callback subtasks | M17.8 checkpoint | STARTING/STARTED/RETURNED, deferred lifting, backpressure admission, cancellation before start, task contexts and bounded cleanup | Limited subset implemented; not full scheduling conformance |
| Waitable lifecycle guards | M17.8 checkpoint | active-waiter/nonempty-set drop rejection, flat/nested endpoint transfer guards | Implemented; complete endpoint ownership remains pending |
| Explicit Core continuations | M17.8 checkpoint | 10,000 nested calls across suspension, retained exception handlers, Store identity, fuel and cancellation cleanup | Core stack save/restore implemented; non-resumable host closures cannot preserve their Rust stacks |
| Sync lower → async lift | M17.8 checkpoint | callback/stackful/synchronous lift bodies, result-before-EXIT, sibling progress, trap/interruption cleanup | Continuations integrated; full guest-thread scheduling awaits acceptance |
| Stream progress lifecycle | M17.8 checkpoint | zero-length handshake, coalesced progress, synchronous suspension, buffer reclamation, busy/done guards | Synchronous copying implemented under limited scheduling |
| Component-local handles | M17.8 checkpoint | shared resource/endpoint/set/subtask guest indices, LIFO reuse, nominal resource substitution and lazy payload moves | Implemented; complete exceptional-path cleanup still needs auditing |
| Cooperative guest threads | M17.8 checkpoint | deep-stack switch/resume, isolated contexts, shared outcomes, rotating ready queue | Limited scheduling implemented; general admission and implicit-thread promotion boundaries remain pending |
| Resource loans and poisoning | M17.8 checkpoint | cross-task borrow/drop, loan retention through post-return, trap poisoning | Relevant regressions passed; not acceptance of all cancellation/partial-failure paths |
| WASI 0.3 stdio/filesystem streams | M17.8 | canonical stream/future tuples, multi-batch output, retained descriptors, denied/quota cases | Passed; reads use bounded snapshots and append uses OS append handles |
| WASI 0.2 and 0.3 sockets | [Network grants](network.md) | Outbound TCP, address lookup, streams and denied destinations | Loopback tests cover endpoint isolation, asynchronous receive and EOF. UDP and listeners remain unavailable. |
