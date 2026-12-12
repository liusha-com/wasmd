# Wasmd Implementation Plan

> Status: Wasmd 1.0 complete<br>
> Specification baseline: `D:\code\spec`, WebAssembly Core 3.0 / `main@fc209c5ed8afc4dfeb9252024d217da3376c7a6f`<br>
> Last updated: 2026-08-26

## 1. Goals and definition of completion

Wasmd is a native WebAssembly runtime written in Rust. It aims to provide an embeddable, testable, production runtime with controlled resources and no dependency on a particular container or orchestration platform, then develop open Wasm-native ecosystem specifications on a stable Core foundation.

In this project, a complete WebAssembly implementation means:

1. Fully implement the baseline Core 3.0 binary format, validation rules, instantiation, and execution semantics.
2. Pass all 258 official `.wast` files under `D:\code\spec\test\core`; after specification upgrades, the locked baseline inventory determines the count.
3. Check nondeterministic semantics, such as NaN and Relaxed SIMD, against specification-permitted result sets.
4. Provide explicit feature/profile switches for all optional features, accurately report default support, and never silently accept unimplemented semantics.
5. Always return structured errors for invalid modules without panics, out-of-bounds reads, or undefined behavior.

WASI, the Component Model, Native Package, Native Registry, and Native Orchestration are outside Core and require independent scope, versions, and conformance suites. Wasmd defines no private runtime ABI.

## 2. Scope

### 2.1 Core 3.0 specification features

| Area | Features | Acceptance basis |
|---|---|---|
| Module format | Magic/version, all standard sections, custom sections, canonical ordering, UTF-8 names, LEB128 | Binary chapter, `binary*.wast` |
| Type system | Numeric/vector/reference types, recursive types, subtyping, final/supertype, composite types | Validation chapter, type/GC tests |
| Control flow | block/loop/if, branches, calls, indirect calls, reference calls, tail calls | Control-flow and tail-call tests |
| Numeric | All i32/i64/f32/f64 operations, conversions, sign extension, saturating conversions | Numeric tests |
| SIMD | v128, lanes, integer/floating-point vectors, Relaxed SIMD | SIMD tests and allowed result sets |
| Storage | globals, tables, memories, data/elem, bulk memory, multi-memory, memory64 | Corresponding Core tests |
| References and GC | typed funcref, struct, array, i31, cast/test, extern/any/eq references | GC and function-references tests |
| Exceptions | tags, throw, throw_ref, try_table, catch clauses | exception-handling tests |
| Module lifecycle | imports, allocation, initialization, start, exports | Modules chapter and test suite |
| Text and scripts | `.wat` parsing, `.wast` commands and assertion harness | Text chapter and 258 `.wast` files |

### 2.2 Product capabilities

- Rust embedding API: compilation, instantiation, calls, host functions, imports/exports, and structured traps.
- CLI: `validate`, `run`, `inspect`, `compile`, `test-spec`.
- WASI Preview 1 compatibility layer; Preview 2/Component Model follow without mixing either into Core semantics.
- Interpreter as the specification-correctness baseline; optimized executors evolve as separate backends.
- Deterministic resource metering: fuel, epoch/deadline, maximum stack depth, and memory/table/instance quotas.
- Standardize WASI, Native Package, Native Registry, and Native Orchestration before implementation, without reusing removed Kubernetes product interfaces or private runtime ABIs.

### 2.3 Excluded from initial Core completion criteria

- JavaScript/DOM API tests, which belong to Web APIs rather than a Rust Core runtime.
- Browser JIT, debugger GUIs, and vendor-specific cloud control planes.
- Component Model and WASI Preview 2 do not block Core 3.0 conformance but are implemented in later product milestones.

## 3. Architecture

```text
       wasmd-cli / wasmd API
                    |
              wasmd-runtime
                    |
          wasmd-validation
                    |
       wasmd-binary + wasmd-types
                    |
              wasmd-text

Independent boundaries: wasmd-spec-test (specification tests), wasmd-wasi, benchmarks, observability, and resource policies
```

Planned crates:

| Crate | Responsibility |
|---|---|
| `wasmd-types` | Specification types, indices, module ASTs, values, and error locations; independent of execution backends |
| `wasmd-binary` | Bounded reading, LEB128, section/instruction decoding, preserved byte offsets |
| `wasmd-validation` | Type contexts, subtyping, stack polymorphism, module validation |
| `wasmd-runtime` | Store, Linker, Instance, host functions, resource limits, portable interpreter |
| `wasmd-text` | WAT text frontend |
| `wasmd-spec-test` | Official WAST specification script executor |
| `wasmd-wasi` | Capability-restricted WASI implementation |
| `wasmd` | Stable embedding API and portable caches |
| `wasmd-cli` | Command-line entry point |
| `wasmd-bench` | M11 reproducible microbenchmark tools |

Dependencies flow downward only; type/parsing/validation layers must not depend on runtime or OS capabilities. Core defaults to `forbid(unsafe_code)`. Any unsafe code demonstrably required for performance must be isolated in a small crate with documented safety invariants, Miri tests, and independent review.

## 4. Phased roadmap

Each milestone requires implementation, unit tests, negative tests, documentation, formatting, Clippy, and relevant official specification tests. Status markers are `[ ]`, `[~]`, and `[x]`.

### M0: Engineering baseline and specification lock `[x]`

- Establish Cargo workspace, Rust toolchain, licenses, README, and CI baseline.
- Record specification commit, version, and test inventory; provide synchronization/diff scripts.
- Establish error policies, code style, no-unsafe policy, and crate dependency rules.
- First delivery: `wasmd-types` and `wasmd-binary` scaffolding.

Exit criteria: workspace formatting, builds, and tests succeed; minimal valid modules can be read; bad magic, bad versions, truncated input, and invalid LEB128 are rejected correctly.

### M1: Core 1.0 binary module decoding `[x]`

- `[x]` Decode integers, floats, names, vectors, and all MVP sections.
- `[x]` Decode MVP instructions, nested expressions, and block types.
- `[x]` Enforce section order, uniqueness, length boundaries, reserved bytes, and resource limits.
- `[x]` Add deterministic arbitrary-byte no-panic regression corpora with valid module headers; continuous fuzzing infrastructure expands in M11.

Exit criteria: positive/negative MVP binary tests pass; arbitrary bytes never panic and parsing stays within declared section bounds.

### M2: Core 1.0 validator `[x]`

- `[x]` Implement index spaces, limits, constant expressions, and function/table/memory/global validation.
- `[x]` Implement operand/control stacks, unreachable stack polymorphism, and block typing.
- `[x]` Errors include stable categories, module context, and nested instruction paths; binary byte-offset mapping follows with the M8 diagnostics/source-map layer.
- `[x]` Provide the `ValidatedModule` proof wrapper so execution layers need not accept unvalidated ASTs.

Exit criteria: representative positive/negative MVP validation tests pass. Cross-crate tests demonstrate that successful decoding does not imply successful validation, and API states cannot be confused. The complete official WAST validation matrix runs after the M8 harness is ready.

### M3: MVP interpreter and instantiation `[x]`

- `[x]` Implement Store/Instance/Frame/Label/Stack/Trap; execution accepts only `ValidatedModule`.
- `[x]` Implement all MVP scalar numeric instructions, control flow, direct/indirect calls, memory, tables, globals, active data/elements, and start.
- `[x]` Implement integer division-by-zero/overflow/conversion traps, floating-point bit patterns, NaN, signed zero, and ties-to-even rounding.
- `[x]` Implement type-safe host functions and Linker; convert host panics to traps and avoid same-Store reentry by not lending the current Store to callbacks.
- `[x]` Limit fuel, call depth, value stacks, memory pages, and table elements, including growth-failure semantics.

Exit criteria: representative MVP execution tests pass; recursion depth, memory growth, and fuel are bounded. The complete official Core 1.0 execution matrix runs after the M8 WAST harness is ready.

### M4: Bulk memory, multi-value, and reference types `[x]`

- `[x]` Implement bulk memory, DataCount, active/passive/declarative data/element lifecycles, multi-value blocks/functions, and typed select.
- `[x]` Implement nullable externref/funcref, ref.null/ref.is_null/ref.func, and table get/set/init/drop/copy/fill/grow/size.
- `[x]` Implement i32/i64 sign extension and eight nontrapping saturating float-to-int conversions.
- `[x]` Implement extended constant expressions for integer add/subtract/multiply, previous immutable globals, and ref.null/ref.func.
- `[x]` Expose `ExternReference` with explicit identity semantics and support reference values in host functions, globals, tables, and multi-value APIs.

Exit criteria: representative positive/negative binary, validation, and execution tests for the proposals pass. The complete official proposal WAST matrix runs after the M8 harness is ready.

### M5: SIMD and Relaxed SIMD `[x]`

- `[x]` Complete binary decoding, reserved-encoding rejection, immediate modeling, and validation for all `0xfd` opcodes.
- `[x]` Complete all v128 loads/stores, lanes, shuffles, bit operations, arithmetic, comparisons, and conversions.
- `[x]` Use a portable scalar reference implementation without `unsafe` and with explicit little-endian lane conversion. Architecture-specific optimization is evaluated in M11 and must pass differential tests against this baseline.
- `[x]` Implement all 20 Relaxed SIMD instructions with deterministic specification-permitted results for this baseline.
- `[x]` Add complete valid/reserved opcode matrices, negative immediate cases, constant expressions, representative semantics, and per-opcode end-to-end execution tests.

Exit criteria: every SIMD/Relaxed SIMD opcode has binary, validation, and execution coverage. The complete official WAST matrix runs after M8; any optimized backend must pass differential tests against the scalar reference backend.

### M6: Multi-memory, memory64, tail calls, and exceptions `[x]`

- `[x]` Support multiple memory/table instances, explicit memarg memory indices, 64-bit offsets, and memory64 address types.
- `[x]` Validate and execute bulk memory according to source/destination address widths; capacities unsupported by host `usize` or Store page policies produce explicit resource errors or bounds traps.
- `[x]` Implement return_call, return_call_indirect, and return_call_ref, with trampolines that actually reuse the current activation.
- `[x]` Implement tag definitions/imports/exports, identity semantics, throw, throw_ref, try_table, and catch/catch_ref/catch_all/catch_all_ref.
- `[x]` Add validation/execution tests for multi-memory/memory64, 10,000 tail-recursion iterations at constant call depth, indirect/reference tail calls, and exception payload/catch/ref/rethrow.

Exit criteria: representative positive/negative binary, validation, and execution tests pass; the full official WAST matrix follows M8. Capacities unsupported by 32-bit hosts or Store policies produce explicit errors.

### M7: Recursive types, function references, and GC `[x]`

- `[x]` Decode rec/sub/final/supertype, function/struct/array, and field/storage/packed types, preserving recursive-group boundaries and a flat canonical type graph.
- `[x]` Validate nominal supertype closure, final constraints, function covariance/contravariance, struct width subtyping, mutable-field invariance, and immutable-field covariance.
- `[x]` Implement concrete typed function references, call_ref/return_call_ref, ref.eq/as_non_null, br_on_null/non_null, ref.test/cast, and cast branches.
- `[x]` Implement struct/array/i31, packed i8/i16, default construction, data/elem initialization, array fill/copy/init, any/extern conversions, and GC extended constant expressions.
- `[x]` Implement Store `max_gc_objects` and a cycle-aware tracing collector; stacks, locals, globals, tables, exception payloads, and host `Value` handles automatically form roots through strong references.
- `[x]` Add tests for recursive-type/GC encodings, negative final-subtype cases, struct/array/i31/call_ref/cast, GC constant expressions, and self-cycle collection.

Exit criteria: representative positive/negative binary, validation, and execution tests pass; GC roots cover stacks, locals, globals, tables, host handles, and exceptions. The full Core 3.0 GC/function-reference `.wast` matrix follows the M8 harness.

### M8: Text format and official WAST harness `[x]`

- `[x]` Implement complete `.wat` lexing/parsing, abbreviation expansion, name resolution, and binary literals.
- `[x]` Implement `.wast` module/register/invoke/get and all Core assert commands.
- `[x]` Support malformed/invalid/unlinkable/uninstantiable/trap/exhaustion/exception.
- `[x]` Generate conformance reports by file, feature, and assertion type.

Exit criteria: met. All 258 locked Core `.wast` files and 65,294 directives pass, with zero failures and zero skips. See [M8 Text Format and WAST Harness](M8_TEXT_AND_WAST.md) for implementation and reproduction.

### M9: Public API, CLI, and compatibility stability `[x]`

- `[x]` Complete Engine/Config/Module/Store/Linker/Instance/Func/Memory/Table/Global APIs.
- `[x]` Support CLI validate/run/inspect/test-spec, stable exit codes, and JSON errors.
- `[x]` Define Send/Sync, lifetimes, host panic, concurrency, and cancellation semantics.
- `[x]` Include version, target platform, features, and SHA-256 integrity checks in serialized caches; do not deserialize untrusted native code.

Exit criteria: met. API examples, semantic-versioning policy, cache/cancellation compatibility tests, and real subprocess CLI end-to-end tests are complete. The new `test-spec` CLI reran the locked baseline: 258 files, 65,294 directives, zero failures/skips. See [M9 Public API and CLI](M9_PUBLIC_API_AND_CLI.md).

### M10: WASI and the security sandbox `[x]`

- `[x]` WASI Preview 1: args/env, clock, random, fd/path, poll, proc_exit.
- `[x]` Capability-based directory preopens; no default network, environment, or host filesystem inheritance.
- `[x]` Resource limits, fuel/epoch, cancellation, deterministic mode, audit events.
- `[x]` Advance Preview 2/Component Model as separate subprojects.

Exit criteria: met. WASI Preview 1 and subprocess CLI end-to-end tests pass. Escape/fuzz audit cases are locked for directory traversal, out-of-bounds guest pointers, oversized paths, unauthorized network imports, and related cases. See [M10 WASI and Security Sandbox](M10_WASI_SANDBOX.md) for capabilities, threats, and remaining limits.

### M11: Performance, hardening, and 1.0 release `[x]`

- `[x]` Benchmark startup, compilation, instantiation, calls, throughput, and peak RSS.
- `[x]` Optimize hot function-call paths using profiles; retain the reference interpreter and exclude JIT/AOT from 1.0 until equivalent metering and continuous differential coverage are ready.
- `[x]` Five libFuzzer targets: decoder/validator/WAT/WAST/runtime; differential testing against WABT and Wasmtime.
- `[x]` Miri, AddressSanitizer, RustSec/cargo-deny, SPDX SBOMs, reproducible builds.
- `[x]` Publish conformance matrices, performance reports, security policy, CI/release workflows, and a long-term specification upgrade process.

Exit criteria: met. Core 3.0: 258 files, 65,294 directives, zero failures/skips. Key fuzz targets, Miri, ASan, dependency security policies, and reproducible builds passed. See [M11 Performance, Hardening, and 1.0](M11_RELEASE.md) and the [conformance matrix](COMPLIANCE_MATRIX.md).

## 5. Cross-cutting design requirements

### 5.1 Security and resource control

- Check every length before allocation: remaining input, specification/configuration limits, and `usize` conversion.
- Check LEB128 width, termination, and unused bits; accept specification-permitted nonminimal encodings within fixed-width limits.
- Use section subreaders to prevent consuming data beyond declared lengths.
- Use unified runtime budgets for memory/table/GC heap/stack/instances/fuel/deadline.
- Make host-call capabilities explicit; catch host panics as host errors and never unwind across FFI.

### 5.2 Correctness strategy

- Maintain a traceable matrix linking specification clauses, implementation modules, and official `.wast` files.
- Implement the reference interpreter before optimization; continuously differential-test optimized backends.
- Test floating-point bit patterns, distinguishing canonical NaN, arithmetic NaN, and permitted nondeterministic results.
- Separate parser, validator, and runtime error types for stable caller classification.

### 5.3 Performance strategy

- Borrow input where possible during decoding and avoid unbounded allocation; generate compact IR after validation.
- Measure hot paths before optimizing; never trade away validation or resource checks for speed.
- Introduce instance pools, compilation caches, and copy-on-write memory later as optional optimizations.

### 5.4 Observability

- Avoid unbounded metric labels such as module/function names to prevent cardinality explosion.
- Trace compilation, instantiation, host calls, traps, and resource exhaustion without sensitive arguments.
- Structured errors include stage, specification category, offset, module context, and optional source spans.

## 6. Verification gates

Run at least the following for every commit:

```text
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
cargo test --workspace --all-features --locked
cargo run --locked -p wasmd-spec-test --bin wasmd-spec-test -- D:\code\spec\test\core target\core-conformance.md
```

Add fuzzing, Miri, sanitizers, differential tests, and benchmarks according to risk. CI uses Linux/Windows/macOS and covers at least stable and the locked MSRV. Full specification tests may be sharded, but failures cannot be skipped before merging.

## 7. Near-term execution queue

1. `[x]` Create the workspace, `wasmd-types`, and `wasmd-binary`.
2. `[x]` Implement Reader, offsets, subreaders, and structured DecodeError.
3. `[x]` Implement u32/u64/i32/i64/s33 LEB128, checking width/unused bits and accepting permitted padding.
4. `[x]` Implement magic/version and section envelopes; reject duplicate, unordered, and unknown standard sections.
5. `[x]` Decode Core value/reference/composite types and limits.
6. `[x]` Decode Core 1.0 Module ASTs section by section and all MVP expression instructions.
7. `[x]` Integrate decoder/validator/WAT/WAST/runtime libFuzzer targets and the complete official WAST harness.

## 8. Risks and mitigations

| Risk | Mitigation |
|---|---|
| Core 3.0 GC/subtyping complexity | Isolate type canonicalization in a crate/module; first property/differential-test against Spectec and the reference interpreter |
| Cross-platform floating-point/Relaxed SIMD differences | Bit-level semantics, portable reference implementation, allowed-result-set acceptance |
| Malicious modules causing OOM/DoS | Independent decoding, validation, instantiation, and execution quotas with conservative defaults |
| Prematurely freezing ecosystem interfaces | Layer WASI, Package, Registry, and Orchestration; standards and tests first, no private runtime ABI |
| Evolving specification | Lock commits; upgrade through diff reports, feature gates, test matrices, and migration notes |
| Optimizations breaking semantics | Retain the interpreter as reference and continuously differential-test random modules and specification suites |

## 9. Current environment notes

The project was renamed Wasmd and the Kubernetes product layer removed on 2026-08-26. The host workspace requires Rust 1.88 and pins [the release toolchain](../rust-toolchain.toml). Miri, fuzzing, and sanitizers use nightly toolchains. See M11 for Wasmd 1.0 release gates and the [Wasm-native ecosystem roadmap](NATIVE_ECOSYSTEM_ROADMAP.md) for subsequent specification work.
