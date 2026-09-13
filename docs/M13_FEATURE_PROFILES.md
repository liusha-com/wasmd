# M13 WebAssembly Feature Profiles

M13.2 makes Wasmd's Core proposal set explicit and enforceable. `WasmFeatures::CORE_3`
remains the default and preserves the locked Core 3.0 behavior. Embedders may derive a
restricted profile with `without` and install it through `Config::with_wasm_features`.

```rust
use wasmd::{Config, Engine, WasmFeature, WasmFeatures};

let features = WasmFeatures::CORE_3.without(WasmFeature::Simd);
let engine = Engine::new(&Config::new().with_wasm_features(features));
```

## Enforcement boundaries

| Boundary | Responsibility | Diagnostic location |
| --- | --- | --- |
| Binary decoder | Proposal-specific opcodes, block type indices and explicit memory indices | Absolute byte offset |
| Core validator | Types, imports, declarations, segment modes, constant expressions and recursively nested instructions | Module context plus instruction path |
| Embedding API | Pass one profile from `Config` through both boundaries | Stable `Decode` or `Validation` error category |

Disabled proposals return the structured `FeatureDisabled { feature }` reason. They are
never silently accepted. Malformed encodings still return their normal decode errors when
the opcode itself is not valid, independent of the selected profile.

The stable feature identifiers are: sign extension, saturating float-to-int, bulk memory,
multi-value, reference types, SIMD, relaxed SIMD, extended constants, multi-memory,
memory64, tail calls, exceptions, typed function references and GC.

## Compatibility and security

- The default profile enables the complete locked Core 3.0 baseline.
- Restricting a profile only removes accepted guest capabilities; it does not grant host
  resources or expand WASI authority.
- Profiles are copied into an `Engine` at construction and cannot be changed for that
  engine afterward.
- Decoder limits and the feature profile share the same `DecoderConfig`, preventing a
  decoder/validator configuration mismatch.
- Portable cache v2 records the exact feature profile and rejects a loading engine with a
  different profile before decoding its embedded Wasm.

## Execution backend boundary

M13.3 introduces `ExecutionBackend` without claiming an unimplemented compiler. The only
available backend is `ExecutionBackend::Interpreter`, stable ID `0`. It executes the
validated Core instruction representation directly and emits no native machine code.

`Config::with_execution_backend` selects a backend. `Engine::backend_metadata` and
`Module::backend_metadata` expose its immutable compatibility properties:

- stable backend kind and numeric ID;
- backend compatibility version (`1` for the initial AST interpreter contract, `2` for the M18
  compact-bytecode interpreter);
- whether backend state is portable across native targets;
- whether the backend produces native executable code.

A module records the metadata of the engine that compiled it. Portable cache format v2
stores the stable backend ID, backend compatibility version and deterministic metering
version. Deserialization verifies all three before recompiling the embedded Wasm with the
loading engine, so incompatible execution semantics cannot silently reuse a cache.

The interpreter is target-independent, therefore its v2 cache target is `portable`. A
future backend that emits target-specific state will instead bind the header to the native
architecture, operating system and platform family.

## Verification

Tests cover all instruction-gated proposals, exact decode offsets, declaration-only
features (`memory64` and extended constants), imported index-space context and nested
instruction paths. The existing default-profile unit, CLI and locked Core conformance
suites remain compatibility gates.

## Required feature inspection

M13.5 exposes `wasmd_validation::required_features`,
`ValidatedModule::required_features` and `wasmd::Module::required_features`. The analysis
uses the validator's actual feature gates rather than a separate opcode list. Results are
returned in stable feature-ID order and contain only proposals the module structurally
uses; MVP instructions therefore produce an empty required set.

`Module::enabled_features` reports the profile of the compiling engine. This is distinct
from `required_features`: a default engine enables the full Core 3.0 profile even when a
module only needs MVP or one optional proposal.

`wasmd inspect` displays both sets. Its JSON object includes:

- `required_features` and `enabled_features` arrays of stable kebab-case names;
- `backend` with `name`, `id`, `version`, `portable`, and `native_code`;
- `metering_version`;
- the existing module counts, imports, and exports.

Human output renders the same capability information as a concise module summary rather
than printing the JSON representation.

## Per-feature executable fixtures

M13.6 locks one minimal WAT fixture for every stable feature ID under
`crates/wasmd/tests/features`. Each fixture exports a no-argument `probe` function and is
subject to the same four assertions:

1. the default Core 3.0 engine compiles it;
2. `required_features` returns its exact proposal set;
3. the module instantiates and `probe` completes successfully;
4. an engine with the target feature removed rejects the same source with a structured
   Decode or Validation error naming that feature.

Relaxed SIMD necessarily reports both `simd` and `relaxed-simd`; the typed function
reference fixture reports both `reference-types` and `function-references`. The negative
case disables the more specific target proposal while leaving its dependency enabled.

The matrix also preserves the multi-memory encoding distinction between an implicit
memory zero and an explicitly encoded `memidx 0`, so inspection cannot under-report a
proposal required by the decoder.

## Consumer migration

The stable identifier matrix, embedding example, CLI JSON consumption rules, and
portable cache v1-to-v2 regeneration procedure are defined in
[M13 Engine Compatibility and Upgrade Guide](M13_ENGINE_COMPATIBILITY.md).
