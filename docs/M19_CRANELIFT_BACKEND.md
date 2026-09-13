# M19 optional Cranelift JIT/AOT backend

M19 is split into independently green checkpoints. The portable interpreter remains the default;
M19.2 adds an explicitly selected hybrid Core backend with truthful per-function native coverage.
Compiling a supported function must never make diagnostics claim that arbitrary Wasm is executing
through Cranelift.

## Delivery plan

1. `[x]` **M19.1 isolated compiler boundary.** Add optional `wasmd-cranelift`, pin an MSRV-compatible
   Cranelift, generate and execute a validated native function, emit an AOT object, reserve stable
   backend identity, and document the only unsafe boundary.
2. `[x]` **M19.2 Wasm-to-Cranelift lowering.** Lower eligible validated Core functions, use explicit
   interpreter fallback for unsupported functions, and expose truthful per-module coverage.
3. `[x]` **M19.3 runtime semantic bridge.** Integrate calls, memories, tables, globals, host imports,
   traps, GC roots and continuations without bypassing Store ownership.
4. `[x]` **M19.4 metering and signed native cache.** Preserve fuel/epoch/cancellation checkpoints;
   bind cached code to target triple, CPU features, backend/compiler versions, source digest and
   artifact integrity.
5. `[ ]` **M19.5 differential and release closure.** Run interpreter/JIT/AOT differential vectors,
   Core conformance and platform CI; publish compile, cold-start and steady-state benchmarks.
   Local implementation/verification is delivered below; remote platform results remain pending.

## M19.1 contract

`wasmd-cranelift` is a separate optional crate and is not pulled into a default `wasmd` build. It
uses Cranelift 0.116.1, whose declared Rust requirement is 1.81, under Wasmd's locked Rust 1.85
MSRV. Enabling `wasmd/cranelift` exposes compiler primitives under `wasmd::cranelift` but does not
change `Config::default`, `ExecutionBackend::Interpreter`, or the portable cache contract.

The checkpoint accepts a deliberately small validated expression IR: zero to four i64 parameters,
constants, wrapping add/subtract/multiply, and one i64 result. This proves both pipelines while
keeping WebAssembly semantics out of an incomplete adapter:

- `compile_jit` validates stack shape and parameter bounds, generates host code, finalizes it and
  retains the JIT memory owner for the lifetime of the callable function;
- `compile_aot` emits a position-independent native object with target triple, exact Cranelift
  version and SHA-256 integrity identity;
- malformed names, excessive arity, invalid parameter indices and stack-shape errors are rejected
  before code generation.

The crate denies unsafe code globally. `src/call.rs` is the single exception and contains the four
invariants required to convert a finalized code address into one of five exact host-ABI function
pointer signatures. No Wasm-provided address or signature reaches this boundary.

## M19.1 acceptance

- `[x]` Default Wasmd dependency graph and runtime choice remain interpreter-only.
- `[x]` `wasmd/cranelift` is explicit and optional.
- `[x]` JIT multiplication/addition produces the expected native result.
- `[x]` AOT output is nonempty and its target/version/SHA-256 metadata matches its bytes.
- `[x]` Negative validation vectors cannot enter code generation.
- `[x]` Native invocation unsafe is isolated and documented.
- `[x]` Formatting, strict Clippy, unit tests and default workspace tests pass.

M19.1 did not claim arbitrary Wasm execution, Store metering, host imports or native cache loading;
those boundaries remain explicit as later checkpoints are delivered.

## M19.2 contract

Enabling `wasmd/cranelift` now adds `ExecutionBackend::Cranelift`. Compilation walks every validated
defined function independently and installs native code only when the function is provably inside
the initial side-effect-free subset:

- zero through four parameters and exactly one result;
- parameters and result are all `i32`, or all `i64`;
- no declared locals;
- a straight-line body containing only `local.get`, same-width constants, and wrapping integer
  add/subtract/multiply.

Every other valid function remains available through the M18 compact interpreter. This is an
intentional hybrid backend, not a compilation failure. `Module::backend_coverage()` reports total,
native and interpreted defined-function counts so diagnostics never imply whole-module JIT
coverage. The lower-level `wasmd::cranelift::compile_wasm_module` API exposes the same indexed table
and coverage. `wasmd inspect` includes these three counts in both JSON and human-readable output.

The native adapter preserves raw `i32`/`i64` bit patterns, validates dynamic arguments and results,
catches backend panics, and retains the JIT memory owner for the callable lifetime. Native entry
checks cancellation and epoch state and precharges exactly the same entry-plus-compact-bytecode
fuel that the interpreter consumes. Since eligible functions have no effects before their result,
an out-of-fuel precharge is observably equivalent and leaves zero fuel. A Store configured for
cooperative yields uses interpreter fallback so scheduler checkpoints are not skipped.

Component compilation under a Cranelift-configured Engine is rejected in M19.2. Embedded Core
modules must not silently receive interpreter execution while the containing artifact advertises a
native backend. Component lowering, calls, memories, imports, traps and GC state belong to M19.3.

## M19.2 acceptance

- `[x]` Validated `i32` and `i64` expressions lower to real Cranelift machine code.
- `[x]` Unsupported functions fall back per function without rejecting the module.
- `[x]` Public module coverage exactly identifies native and interpreted functions.
- `[x]` Native invocation preserves integer bit semantics, result typing and panic containment.
- `[x]` Fuel success/exhaustion matches compact-interpreter instruction cost.
- `[x]` Cooperative-yield Stores explicitly select interpreter execution.
- `[x]` Components cannot make a false native-backend claim.
- `[x]` Default builds remain free of Cranelift dependencies and default to the interpreter.
- `[x]` Formatting, strict Clippy and feature-enabled tests pass.

M19 remains open. M19.3 expands the semantic bridge beyond pure expressions; M19.4 adds
instruction-level native interruption/metering and signed machine-code cache loading; M19.5 closes
the backend with broad differential tests, conformance, platform CI and performance publication.

## M19.3 contract (supersedes M19.2 restrictions)

The hybrid backend now crosses native arithmetic boundaries inside stateful functions. Six
Cranelift kernels implement wrapping `i32`/`i64` add, subtract and multiply. Kernels are initialized
once per Engine and shared across prepared modules and instances. Every supported instruction,
including those in nested blocks/loops/exception handlers and mixed-signature functions, executes
its kernel with two integer operands and returns a checked integer result to the same Core frame.

Calls (direct, indirect, reference, and tail), memory access/growth, tables, globals, GC operations,
and trapping instructions execute through the existing compact interpreter within that frame.
These operations are runtime bridges; they are **not newly native-lowered instructions**. No guest
reference, raw memory pointer, Store pointer or host callback crosses the generated-code ABI.
Consequently host calls can grow memory, reenter Wasm or suspend without retaining a native stack
or stale memory address. GC roots remain owned `Value`s in the continuation's locals and operand
stack. Suspension/resumption retains the program counter; cancellation and unwinding release the
same roots and active-call accounting used by the interpreter.

Native instruction entry follows the ordinary per-instruction fuel, cancellation, epoch and
cooperative-yield checkpoint. Callback panics and invalid result types become stable host traps.
The interpreter still produces precise division, memory, table, reference and exception traps.
Fuel exhaustion can therefore stop between native arithmetic and any visible state mutation.

Whole-function JIT remains an optimization for the original pure subset, now bounded to at most
32 instructions. It is used only when the Store's parameter/operand-stack budget and remaining fuel
are conservatively sufficient. Otherwise execution uses the same checked instruction path. This
fixes M19.2's bypass of custom `max_value_stack` limits and preserves stack-versus-fuel trap priority.
Whole-function code checks interrupts at entry; injected checkpoints within generated machine code
remain future M19.4 work. No performance improvement is claimed for per-instruction callbacks;
their purpose is a testable semantic boundary before larger native regions are introduced.

Component compilation now prepares each embedded Core module using the selected Engine backend.
Instantiation clones those prepared modules instead of recompiling them. Nested definitions and
outer-module aliases reuse their compiled state. This works through both `Component::new` and
`Engine::compile_component`, including cache restoration and Canonical ABI host lowering/lifting.

Coverage is static, counts **definitions rather than invocations**, and now has three disjoint
function classes:

- `native_functions`: whole-function code is available, subject to Store-policy fallback;
- `hybrid_functions`: native arithmetic sites coexist with interpreter-managed instructions;
- `interpreted_functions`: no native code is available for the function.

Their sum equals `total_functions`. `native_instruction_sites` also counts the checked arithmetic
sites available when a whole-native function falls back. `Component::backend_coverage()` aggregates
embedded and nested Core definitions, excluding imported modules and repeated instantiations.
CLI `inspect` JSON and human output include hybrid coverage and native site counts. Default CLI
execution still selects the interpreter; native selection is currently an embedding API feature.

Cranelift backend compatibility advances to **2**. Existing checksummed source caches must match
that version and recompile code on restoration; these caches are not signed machine-code caches.

## M19.3 validation

- Ten integration regressions cover every fuel boundary of a stateful guest (50 budgets),
  low stack limits and trap priority (120 combinations), 256 mixed i32/i64 bit-pattern vectors,
  memory growth, global writes, caller memory access, indirect calls, loop/tail-call/exception
  paths, GC roots across suspension/cancellation, host panic and epoch/cancellation interruption,
  nested component cache restoration, canonical host boundaries and asynchronous task callbacks
  returning the active Store across repeated invocations.
- A runtime callback probe verifies actual native instruction dispatch exactly once, result-type
  rejection, panic containment, duplicate/unsupported opcode rejection, and cooperative metering.
- Full workspace tests pass; the final native integration target passes all 10 tests. Both
  default-feature and all-feature strict Clippy, formatting and patch-integrity checks pass.
- Default `wasmd` dependency inspection confirms no Cranelift crates are pulled in.
- Default-interpreter conformance regression: Core **65,294 passed** across 258 files;
  synchronous Component **1,118 passed**; asynchronous Component **259 passed**, with the existing
  **55 normative-prose disputes**, and zero failed/deferred/skipped directives. Reports are
  `target/m19-3-core.md`, `target/m19-3-sync.md` and `target/m19-3-async.md`. These broad reports
  exercise the default interpreter; native coverage is checked by the dedicated bridge tests,
  not inferred from the conformance totals.

Reproduce the native bridge checks with:

```powershell
cargo test -p wasmd --features cranelift --test native_bridge --locked -j 1
cargo test --workspace --all-features --locked -j 1
cargo clippy --workspace --all-targets --all-features --locked -j 1 -- -D warnings
```

Embedding selects the backend explicitly:

```rust
let config = wasmd::Config::new()
    .with_execution_backend(wasmd::ExecutionBackend::Cranelift);
let engine = wasmd::Engine::new(&config);
// Enable the `cranelift` feature on the wasmd dependency.
```

M19.3 completes the runtime bridge using hybrid execution. Broader native instruction lowering,
native-region performance, signed machine-code caches and cross-platform native conformance remain
open under M19.4/M19.5; the parent M19 milestone remains unchecked.

## M19.4 contract (current)

This section supersedes the historical whole-function metering and cache limitations above.
Cranelift backend compatibility is now **3**. The portable interpreter remains the default.

### Generated instruction checkpoints

Eligible whole-function Wasm code now calls a checkpoint **before every original instruction**.
The existing function-entry checkpoint remains separate: an addition with two `local.get`s costs
four fuel units, including entry. Each generated checkpoint invokes the active Store's ordinary
fuel, cancellation, epoch and cooperative thread-yield checks. Failed checks return to Rust before
executing that instruction, preserving the original Trap and remaining fuel. Callback panics are
contained at the C ABI boundary; Rust unwinding does not cross generated machine code.

The relocation-free ABI passes four integer slots, an invocation-local opaque checkpoint context,
a callback pointer and a result pointer. These pointers are not retained after return. Generated
code does not receive guest memory/reference pointers or dereference the Store. Successful calls
write the result once; interrupted calls return a stopped status without a result.

The original pure integer subset and 32-instruction whole-function bound remain. Conservative
parameter/operand-stack checks still select interpreter fallback when necessary. The hybrid
arithmetic kernels remain checked by the surrounding interpreter before invocation. Calls, state,
GC roots and suspendable control flow continue to use the M19.3 bridge. This adds precise metering,
not broader instruction coverage or a claimed throughput improvement.

### Signed Core native caches

With the optional `cranelift` feature, embedding applications can use:

- `Module::serialize_native(&CacheSigningKey)` to compile and sign eligible functions;
- `Engine::deserialize_native(cache, original_wasm, &NativeCacheTrust)` to validate the source,
  authenticate the artifact, prepare interpreter fallback and install its machine code;
- `CacheSigningKey::generate` / `from_pkcs8` for caller-managed Ed25519 signing identities.

Serialization currently compiles artifact code separately; it does not promise free extraction
from an existing JIT module. Deserialization does **not** invoke code generation for cached
functions: it defines their relocation-free bytes and finalizes executable memory. A fresh Engine
may still compile the six fixed hybrid arithmetic kernels once. The original Wasm is supplied
separately, never recovered by trusting native artifact metadata.

The artifact is `WDNATV01` + JSON payload + a 64-byte Ed25519 signature over the entire prefix and
payload. Authentication precedes JSON parsing. Before allocating executable code, the loader checks:

- exact host target triple, detected ISA feature settings and compiler settings;
- runtime version, Cranelift version, backend ID/version, metering version and enabled Wasm features;
- SHA-256 of the supplied original Wasm;
- definition count, native/fallback eligibility, parameter count and integer width;
- each validated lowered IR digest and each nonempty machine-code digest.

All functions are checked before any is installed. Wrong keys, unsigned/corrupted artifacts,
incompatible hosts or policies, and malformed or mismatched code fail closed; the loader does not
silently execute an unsigned fallback artifact. Bounds include 64 MiB for the complete cache,
1 MiB per function and 100,000 definitions; serialization also caps aggregate machine-code bytes
at one fifth of the cache limit to bound JSON expansion. Unsupported relocations are rejected.
JIT finalization applies executable-memory protection, and RAII releases allocations after the
last callable owner is gone, including partial compilation/loading failure paths.

**Trust is not inferred from the artifact.** `NativeCacheTrust::new(public_key)` is deliberately
`unsafe`: a signature proves who signed code, not that machine code is safe. The embedding application
must pin a trusted compiler identity whose key signs only matching Wasmd compiler outputs with the
specified source and ABI. Never authorize a key supplied by an untrusted upload, use that key to
sign arbitrary code, or retain trust after key compromise. Key persistence, access controls and
rotation belong to the embedding application; no key is automatically written or logged.

```rust
use wasmd::{Config, Engine, ExecutionBackend, Linker, Value};
use wasmd::cranelift::{CacheSigningKey, NativeCacheTrust};

let config = Config::new().with_execution_backend(ExecutionBackend::Cranelift);
let compiler = Engine::new(&config);
let module = compiler.compile_text(
    "(module (func (export \"answer\") (result i32) i32.const 42))"
)?;
let (signer, secret_pkcs8) = CacheSigningKey::generate()?;
// Store secret_pkcs8 securely if this signing identity must survive a restart.
let artifact = module.serialize_native(&signer)?;
// SAFETY: This identity signs only trusted, matching Wasmd compiler output.
// Production consumers pin the compiler's public key independently of the artifact.
let trust = unsafe { NativeCacheTrust::new(signer.public_key()) };
let runner = Engine::new(&config);
let loaded = runner.deserialize_native(&artifact, module.bytes(), &trust)?;
let mut store = runner.new_store();
store.set_fuel(2); // Function entry + i32.const.
let instance = runner.instantiate(&loaded, &Linker::new(), &mut store)?;
assert_eq!(instance.invoke(&mut store, "answer", &[])?, vec![Value::I32(42)]);
```

This API currently covers **Core modules**, not an aggregate Component native-code artifact.
Components benefit from checkpointed JIT for eligible embedded Core functions; their existing
`serialize`/`deserialize_component` API remains a checksummed source cache that recompiles.
Ordinary Core `serialize`/`deserialize` also stays separate. No CLI native-cache flags or automatic
registry trust are introduced. M19.1 AOT object emission is not a general native-object loader.

### M19.4 validation

- Full all-feature workspace regression: **326 tests passed**, zero failed. Strict workspace
  all-feature and `wasmd` no-default-feature Clippy, formatting and patch-integrity checks pass.
  The no-default-feature normal dependency graph contains no Cranelift or native signing dependency.
- Eight compiler/cache tests cover actual native execution and AOT emission, cached-code loading
  without code generation, every generated checkpoint boundary, panic containment, concurrent
  invocation-local callbacks, mid-code cancellation/epoch/fuel interruption, signing-key round trips,
  source/CPU/version/policy/IR/code mismatch rejection and bounded malformed payload handling.
- The high-level cache round trip uses a fresh Engine and exercises both whole-native and hybrid
  functions, exact fuel budgets and incompatible-source/backend rejection.
- The ten M19.3 bridge integration regressions remain part of the all-feature workspace suite.
- An existing HTTP test fixture now accumulates TCP fragments with a bounded buffer and timeout,
  rather than assuming one read contains the entire request body; HTTP runtime behavior is unchanged.

Reproduce the checks with:

```powershell
cargo test --workspace --all-features --locked -j 1
cargo clippy --workspace --all-targets --all-features --locked -j 1 -- -D warnings
cargo clippy -p wasmd --no-default-features --all-targets --locked -j 1 -- -D warnings
cargo fmt --all -- --check
```

M19.4 completes this metering and Core native-cache checkpoint. M19.5 remains open for expanded
differential/native conformance, platform CI and measured compile/cold-start/steady-state results;
the parent M19 milestone is not yet complete. The M19.3 full conformance totals above are historical
interpreter results, not a new claim of full native conformance for M19.4.

## M19.5 local acceptance and platform release gate

The Core runner now uses the selected `wasmd::Engine` for module compilation and instantiation,
including start functions and unlinkable-module assertions. `run_suite_with_backend` accepts an
explicit backend and returns compilation-event coverage alongside the ordinary directive report.
Existing `run_suite` / `run_file` remain interpreter-default. The CLI accepts a third positional
argument, `interpreter` or `cranelift`; unsupported backend names and excess arguments fail.
Selecting Cranelift requires the harness's explicit `cranelift` Cargo feature.

### Differential and conformance evidence

- Local all-feature workspace regression: **329 tests passed**, zero failed; the one ignored
  release-only benchmark was executed explicitly and passed. Native compiler tests also pass in
  release (11 passed). Strict all-feature workspace and default-feature isolation Clippy, formatting
  and patch checks pass. The default normal dependency graph remains free of native dependencies.
- Seed `0x1905_2026` generates 24 distinct i32/i64 arithmetic bodies. Eight edge/random input vectors
  cover zero, all-one bits, signed boundaries and pseudo-random values. Every fuel boundary from
  zero through exact completion, plus a surplus budget, is checked against the interpreter, live
  JIT and signed native-code restoration in another Engine. All **2,688 configurations** compare
  result/Trap, remaining fuel and cooperative-yield count across all three modes.
- Another **125 configurations** compare signed-cache/live-JIT/interpreter global and memory effects,
  division traps, fuel exhaustion and value-stack limits across native calls within a hybrid frame.
- An emitted PIC AOT object is linked with a generated C harness using the host C compiler. The
  resulting executable checks **256 vectors** against independent wrapping arithmetic; the same
  vectors are checked through the interpreter and live JIT. This is actual system-linked object
  execution, not a nonempty-object assertion or a relabelled JIT result. It does not add a public
  general-purpose object loader to Wasmd. A missing compiler or linker error fails the test.
- Existing cache authentication/interrupt tests and the ten Core/Component bridge regressions stay
  enabled. Unsafe code remains confined to `src/call.rs`; acceptance helpers use its test-only
  ephemeral-key trust grant.

On Windows x86_64, the complete locked Core suite was run separately under both backends:

| Backend | Files | Passed directives | Failed / skipped | Native / hybrid / interpreted definitions |
|---|---:|---:|---:|---:|
| Interpreter | 258 | 65,294 | 0 / 0 | 0 / 0 / 8,838 |
| Cranelift hybrid | 258 | 65,294 | 0 / 0 | 2,442 / 269 / 6,127 |

The native run exposes 382 arithmetic instruction sites. Definition totals count compilation
events, including repeated source definitions, and describe available code, **not dynamic native
execution coverage**. Passing the hybrid suite does not claim all Core instructions are lowered
to native code. `scripts/check-spec.ps1` verified the pinned commit, 258-file inventory and content
manifest before accepting these reports. Full reports are `target/m19-5-interpreter-core.md` and
`target/m19-5-cranelift-core.md`.

### Reproduction

```powershell
cargo test -p wasmd-cranelift --locked -j 1
cargo test -p wasmd --features cranelift --test native_bridge --locked -j 1
cargo run --locked -j 1 -p wasmd-spec-test --features cranelift --bin wasmd-spec-test -- D:/code/spec/test/core target/m19-5-interpreter-core.md interpreter
cargo run --locked -j 1 -p wasmd-spec-test --features cranelift --bin wasmd-spec-test -- D:/code/spec/test/core target/m19-5-cranelift-core.md cranelift
cargo test --release -p wasmd-cranelift --locked -j 1 native_release_benchmark -- --ignored --nocapture
```

The performance test is intentionally ignored in ordinary debug tests and rejects debug execution.
Running the final command explicitly measures five samples per metric for two workloads in
interpreter, JIT and signed-native-cache modes. Each sample uses 30 compile/load/cold-engine
iterations or 20,000 steady invocations after 1,000 warmup calls. JSON includes every sample,
median/min/max, static coverage, artifact sizes, toolchain, target/CPU flags and measurement scope.
The output defaults to `target/m19-5-native-benchmark.json`; `WASMD_NATIVE_BENCH_REPORT` can select
another report path. Key generation and source/cache I/O are outside the timed region.

“Cold” measures a fresh Engine through its first result, including initialization and destruction,
with input bytes already in RAM; it is **not** process launch time, filesystem-cold startup or an
application-level workload. Warm cache load includes signature/compatibility checks; cold native
load also initializes hybrid kernels. Fuel is enabled for invocation measurements, with no deadline
or cooperative yielding. Numbers must be compared only on the same host/build and do not justify
changing the default backend.

The [published Windows baseline](M19_5_NATIVE_BENCHMARK.md) includes measured values and the raw
JSON. Pure-add live JIT is faster in steady invocation on this host, while the hybrid-state workload
is slower; signed native cache loading does not win for these tiny modules. These results do not
support changing the default interpreter or claiming a general native speedup.

### Cross-platform CI status

`.github/workflows/native.yml` adds explicit gates for Linux x86_64/ARM64, Windows x86_64 and macOS
ARM64/x86_64, using `ubuntu-24.04`, `ubuntu-24.04-arm`, `windows-2022`, `macos-15` and `macos-15-intel`.
Runner labels follow the [GitHub hosted-runner reference](https://docs.github.com/en/actions/reference/runners/github-hosted-runners).
Each job verifies default dependency isolation, executes release native/cache/system-linked AOT
tests and Component bridge regressions, runs both complete Core suites and uploads benchmark/report
artifacts even when a gate fails. Specification checkout is pinned to the existing baseline.

The workflow is configured but **has not been submitted or executed remotely in this change**.
Only Windows x86_64 has local execution evidence. The M19.5 release gate and parent M19 checkbox
remain open until all platform jobs are green; adding a workflow is not treated as a platform pass.
No commit, push, release publication or GitHub workflow dispatch is performed automatically.
