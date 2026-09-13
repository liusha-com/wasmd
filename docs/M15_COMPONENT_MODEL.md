# M15 WebAssembly Component Model

M15 adds the WebAssembly Component Model as a separate layer above Wasmd's locked Core
3.0 engine. It does not reinterpret component constructs as Core instructions and does
not add a private Wasmd ABI.

## Locked baseline

The implementation follows `WebAssembly/component-model` commit
`d98a0c4553fba25d707810777a589bf17a068db6`. The accepted pre-standard binary preamble
is `\0asm 0d 00 01 00`: version `0x000d`, component layer `0x0001`. Because this format
is explicitly pre-standard, a future version is a compatibility boundary rather than an
input that Wasmd silently accepts.

## Sub-milestones

1. `[x]` **M15.1 structural binary foundation**
   - independent `wasmd-component-types` and `wasmd-component-binary` crates;
   - exact preamble and section IDs 0 through 12;
   - bounded section lengths/counts, names, total input, and recursive depth;
   - UTF-8 custom names, embedded Core Module decoding, and nested Component decoding;
   - public `ComponentDecoderConfig`, `Engine::compile_component`, and `Component` API;
   - CLI structural `validate` and section-oriented `inspect`, for binary and text input.
2. `[x]` **M15.2 component types and validation**
   - decode all type, import, export, alias, instance, canonical, and start entries;
   - validate independent indexed environments, resource identity, subtyping,
     instantiation, canonical ABI options and start signatures through the locked
     Bytecode Alliance `wasmparser 0.254` validator;
   - expose owned, fully decoded imports/exports, type-definition forms, start metadata,
     and per-section definition counts;
   - reject invalid components before linking with a stable
     `ComponentValidation` error category and absolute byte offsets.
3. `[x]` **M15.3 WIT packages and worlds**
   - parse packages, interfaces, worlds, `use`, `include`, versions, and dependencies;
   - resolve WIT values into one topologically ordered shared type arena, retaining
     records, variants, flags, enums, resources, handles, futures and streams;
   - expose deterministic package/interface/world dependency graphs, elaborated world
     imports/exports, typed function signatures, source maps and stable diagnostics;
   - support in-memory sources, individual `.wit` files and conventional package
     directories with local `deps/` packages through Engine and CLI APIs.
4. `[x]` **M15.4 Canonical ABI values and layout**
   - records, variants, flags, enums, options, results, tuples, lists, strings and handles;
   - deterministic flattening, memory layout, alignment and realloc/post-return plans.
5. `[x]` **M15.5 component linker and execution**
   - Core instance wiring, component instantiation, lift/lower trampolines and resources;
   - ownership/borrow rules, handle tables, destructors and post-return enforcement.
6. `[x]` **M15.6 composition and conformance**
   - WIT world binding, component composition, text fixtures and the locked upstream suite;
   - cache/CLI upgrade contracts and complete hostile-input/resource-limit coverage.
7. `[x]` **M15.7 synchronous conformance closure**
   - cross-component owned/borrowed resource transfer with nominal identity, generativity,
     destructor provenance and dynamic lend/move exclusion;
   - imported-instance `eq` resource aliases and outer defined-type projections;
   - locked kebab-name collision and maximum canonical value-size validation;
   - an explicit M17 async/GC deferred profile instead of hidden skips or synchronous failures.

## M15.2 API boundary

```rust
use wasmd::{ComponentExternalKind, ComponentSectionId, Engine};

let engine = Engine::default();
let component = engine.compile_component(component_bytes)?;
assert_eq!(
    component.decoded().section_count(ComponentSectionId::CoreModule),
    1,
);
assert_eq!(component.imports()[0].ty.kind(), ComponentExternalKind::Func);
assert_eq!(component.exports()[0].kind, ComponentExternalKind::Func);
# Ok::<(), wasmd::Error>(())
```

`compile_component` now means structural decoding plus complete semantic validation for
the Component Model feature set implemented by the locked validator. This includes nested
components and embedded Core modules. CLI JSON reports `"validation": "typed"` and
`inspect` exposes imports, exports, start metadata and definition counts. Since M15.5,
`wasmd run` auto-detects Core modules and components.

## M15.3 WIT API boundary

```rust
use wasmd::Engine;

let engine = Engine::default();
let wit = engine.load_wit("wit")?;
let root = wit.root().expect("resolved root package");
println!("{}: {} worlds", root.name, root.worlds.len());
# Ok::<(), wasmd::Error>(())
```

`Engine::parse_wit` resolves a single in-memory package. `Engine::load_wit` accepts a
`.wit` file or a directory; a directory's `deps/` entries are resolved first and packages
are returned in dependency-first topological order. CLI `validate` and `inspect` recognize
both forms and report `"kind": "wit-package"` with `"validation": "resolved"`.

## M15.4 Canonical ABI API boundary

```rust
use wasmd::{CanonicalCallDirection, Engine, WitType};

let engine = Engine::default();
let wit = engine.load_wit("examples/wit")?;
let abi = engine.canonical_abi(&wit);
let layout = abi.layout(WitType::String)?;
assert_eq!((layout.size, layout.align), (8, 4));

let function = &wit.root().unwrap().interfaces[0].functions[0];
let plan = abi.function_plan(function, CanonicalCallDirection::Lift)?;
println!("memory={}, realloc={}", plan.requires_memory, plan.requires_realloc);
# Ok::<(), Box<dyn std::error::Error>>(())
```

The independent `wasmd-canonical-abi` crate implements memory32 and memory64 layouts,
field/payload offsets, discriminant and flags representations, deterministic Core
flattening and variant joins, and the synchronous 16-parameter/one-result indirect
fallback. Async lift/lower signature planning follows the locked ABI limits as well.
`CanonicalValue` provides a typed owned boundary value with recursive path-aware checks
and explicit string/list/depth/flattening limits. Planning reports memory and realloc
requirements and whether a lift may or should expose post-return cleanup. M15.5 executes
these plans and enforces resource tables and post-return state transitions.

CLI `inspect --json` now includes `canonical_abi` policy, layout and flat types for every
resolved arena entry, and both lift and lower plans for every WIT function. Raw nominal
resources intentionally report an unavailable layout: only `own<T>` and `borrow<T>` are
Canonical ABI values.

## M15.5 execution API boundary

```rust
use wasmd::{CanonicalValue, ComponentLinker, Engine};

let engine = Engine::default();
let component = engine.compile_component(component_bytes)?;
let mut store = engine.new_store();
let instance = engine.instantiate_component(
    &component,
    &ComponentLinker::new(),
    &mut store,
)?;
let result = instance.invoke(
    &mut store,
    "add",
    &[CanonicalValue::U32(20), CanonicalValue::U32(22)],
)?;
assert_eq!(result, Some(CanonicalValue::U32(42)));
# Ok::<(), Box<dyn std::error::Error>>(())
```

`ComponentLinker::define_func` supplies typed synchronous host imports. Instantiation
replays the validated initializer stream in binary order, compiles embedded Core modules,
wires Core instances and aliases, and materializes canonical lift/lower adapters. The
adapters implement flat and indirect parameters/results, all M15.4 value layouts,
UTF-8/UTF-16/compact UTF-16, memory32/memory64, realloc and post-return.

Resource values use a bounded generational handle table. `own<T>` transfer, scoped
`borrow<T>` invalidation, nominal type checks, stale-handle rejection and resource
destructors are enforced at the adapter boundary. `ComponentFunc::call` returns a
`ComponentCall`; callers that need explicit cleanup can inspect its result and then call
`finish`. `ComponentInstance::invoke` performs that phase automatically.

The M15.5 profile is deliberately synchronous. Async canonical built-ins, futures,
streams, error contexts, GC canonical built-ins and component value-section starts fail
closed with structured errors. Async support belongs to M17. M15.6 adds nested
composition while preserving this synchronous boundary.

CLI invocation uses the existing shape:

```text
wasmd run examples/component/add.wat --invoke add --arg u32:20 --arg u32:22
```

The CLI accepts scalar and string component arguments; embedding applications use
`CanonicalValue` for records, variants, lists, maps, options, results, flags and handles.

## M15.6 composition API boundary

`ComponentLinker` accepts modules, functions, instances and components. Nested
instantiation replays definitions, instantiations, aliases and canonical adapters in
binary order, and exported nested components retain their lexical outer-module and
outer-component environment. Synthetic instances and inline instance-export aliases are
executable rather than inspection-only metadata.

`Engine::bind_component_world` checks a compiled component against an elaborated WIT
world. It resolves the selected world by local or canonical name, checks import/export
kind and bare-function structure recursively, accepts declared `implements` names and
returns a stable `ComponentWorldBinding` for tooling. The CLI exposes the same contract:

```text
wasmd bind examples/component/composed-add.wat examples/component/calculator.wit --world calculator
```

Component cache artifacts use a component-specific magic header and retain the same
backend, feature-profile and metering compatibility checks as Core artifacts;
cross-artifact deserialization and tampering fail closed. `wasmd test-component` runs the
locked upstream reference tree only when the exact baseline revision is supplied and can
write a deterministic Markdown report. The runner has no skip state, so unsupported
proposal work remains visible as failures.

## Security invariants

- Every input read is bounds checked and all allocation-driving lengths are limited.
- Section count and nesting limits are aggregate, so nested components cannot bypass them.
- Embedded Core modules use the Engine's Core decoder limits and enabled feature profile.
- Unknown versions, layers and section IDs fail closed with stable offset diagnostics.
- Component metadata has independent aggregate/import/export limits.
- Kind-specific indices, aliases, instantiations, resources, subtyping, canonical options,
  and starts are checked before a `Component` value is constructed.
- Experimental section 12 component-value definitions remain fail-closed; host-side
  Canonical ABI values do not cause Wasmd to silently accept a non-baseline binary form.
- Component decoding and the existing runtime remain `forbid(unsafe_code)`.
- Core and Component cache artifacts have distinct type tags and authenticate the entire
  payload before decoding; backend, feature and metering identities must match the Engine.
- Canonical memory access checks pointer conversion, overflow, alignment and guest-memory
  bounds before reading or writing; allocation-driving strings/lists retain configured limits.
- A function with pending post-return rejects re-entry. Dropping such a call token keeps it
  fail-closed; finishing it runs guest cleanup and invalidates the dynamic borrow scope.
- WIT source bytes/files and resolved packages/interfaces/worlds/types/functions all have
  explicit configurable limits; dependency cycles, missing packages, invalid `use` and
  conflicting `include` expansions fail before a `WitDocument` is constructed.

## M15.2 verification

- Workspace: 157 unit/integration tests pass (including positive typed interfaces,
  instance/alias/canonical index spaces, nested semantic failures and configured limits).
- Formatting and warning-free workspace Clippy pass; `cargo deny check` passes.
- Locked Core 3.0: 258 files and 65,294 directives pass, zero failures/skips; report:
  `target/m15-2-core-conformance.md`.
- Locked WASI Preview 1: 72 modules, 67 pass, five Windows symlink-privilege
  host-limited, zero failures/unsupported/skips; report:
  `target/m15-2-wasi-preview1.md`.

## M15.3 verification

- Workspace: 162 unit/integration tests pass, including versioned packages, all major
  value-type forms, resource methods, `include` elaboration, cross-package `use`, local
  `deps/`, source maps, limit enforcement, Engine APIs and CLI subprocess behavior.
- Formatting and warning-free workspace Clippy pass; `cargo deny check` passes.
- Locked Core 3.0: 258 files and 65,294 directives pass, zero failures/skips; report:
  `target/m15-3-core-conformance.md`.
- Locked WASI Preview 1: 72 modules, 67 pass, five Windows symlink-privilege
  host-limited, zero failures/unsupported/skips; report:
  `target/m15-3-wasi-preview1.md`.
- A dependency-bearing package is available at `examples/wit` and can be explored with
  `wasmd inspect examples/wit`.

## M15.4 verification

- Workspace: 168 unit/integration tests pass. They cover memory32/memory64 layout, record offsets,
  variant payload padding and join, flat limits, synchronous/async call plans, indirect
  parameters/results, option requirements, nested host values, Engine configuration and
  CLI JSON inspection.
- Formatting and warning-free workspace Clippy pass; `cargo deny check` passes.
- Locked Core 3.0: 258 files and 65,294 directives pass, zero failures/skips; report:
  `target/m15-4-core-conformance.md`.
- Locked WASI Preview 1: 72 modules, 67 pass, five Windows symlink-privilege host-limited,
  zero failures/unsupported/skips; report: `target/m15-4-wasi-preview1.md`.

## M15.5 verification

- Workspace: 173 unit/integration tests pass. They cover lifted Core exports, lowered host
  imports, scalar and string memory transfer, realloc and indirect results, post-return
  re-entry exclusion, generational resource handles, scoped borrows and direct CLI
  component execution.
- Formatting, warning-free workspace Clippy and dependency-policy gates pass.
- Locked Core 3.0: 258 files and 65,294 directives pass, zero failures/skips; report:
  `target/m15-5-core-conformance.md`.
- Locked WASI Preview 1: 72 modules, 67 pass, five Windows symlink-privilege host-limited,
  zero failures/unsupported/skips; report: `target/m15-5-wasi-preview1.md`.

## M15.6 verification

- Composition coverage includes nested components and instances, argument wiring,
  instance/core aliases, lexical outer captures, inline export projections and WIT world
  mismatch diagnostics.
- Canonical memory tests enforce alignment and bounds for indirect values, UTF-16 and
  compact UTF-16 strings, and every realloc result including zero-sized allocations.
- Component cache round trips, Core/component cross-artifact rejection, tamper rejection,
  aggregate nested metadata limits and resource-table capacity are regression tested.
- The locked upstream synchronous runner currently records 1,024 passing and 86 failing
  directives across 28 non-async/non-NYI files, with zero hidden skips. The remaining
  report is primarily M17 async built-ins plus cross-component resource-transfer work;
  it is intentionally retained as a measurable compatibility backlog rather than being
  filtered out. Report: `target/m15-6-component-model.md`.

## M15.7 verification

- The locked synchronous Component Model profile passes all 1,043 applicable directives
  across a 64-file report with zero failures and zero skips.
- 389 async/GC directives are reported explicitly as `Deferred directives` for M17; they
  are neither silently omitted nor counted as M15.7 synchronous failures.
- Resource suites pass generational handle reuse, wrong-type traps, dynamic borrowing,
  ownership transfer, per-instance generativity, destructor routing and equality aliases.
- Validation suites pass kebab-normalized external-name uniqueness and the `< 2^28`
  maximum canonical element-size boundary, including overflow-shaped fixed lists.
- Report: `target/m15-7-component-model.md`.
