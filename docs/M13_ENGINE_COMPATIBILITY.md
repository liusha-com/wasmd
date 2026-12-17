# M13 Engine Compatibility and Upgrade Guide

This guide describes the WebAssembly language profile, execution backend,
stable inspection fields and cache upgrades for embedders and CLI consumers.

## Compatibility surface

| Surface | Stable contract | Extension rule |
|---|---|---|
| Core feature | `WasmFeature` numeric ID and kebab-case name | New proposals receive new IDs; existing IDs are never reused |
| Feature profile | `WasmFeatures` bit positions match feature IDs | Unknown future bits must not be enabled implicitly |
| Backend | `ExecutionBackend::Interpreter` is ID `0`, name `interpreter` | New backends use new enum variants and IDs |
| Backend state | Interpreter compatibility version `2`, Cranelift version `3` | Incremented when backend-owned cached state becomes incompatible |
| CLI inspection | JSON fields and feature/backend identifiers | Compatible releases may add fields; consumers must ignore unknown fields |
| Portable cache | Core and Component magic plus format version `3` | Regenerate from original Wasm on format changes |
| Signed native cache | `WDNATV02` plus format version `2` | Recompile and sign with a trusted compiler key |

`Config::new()` and `Engine::default()` continue to select the complete locked
Core 3.0 profile and the portable interpreter.

## Embedding API

Applications that need an explicit language policy should construct one engine
per policy and keep that policy immutable for the lifetime of its modules:

```rust
use wasmd::{Config, Engine, ExecutionBackend, WasmFeature, WasmFeatures};

let features = WasmFeatures::CORE_3.without(WasmFeature::RelaxedSimd);
let config = Config::new()
    .with_wasm_features(features)
    .with_execution_backend(ExecutionBackend::Interpreter);
let engine = Engine::new(&config);

let module = engine.compile_text(
    "(module (func (param i32) (result i32) local.get 0 i32.extend8_s))",
)?;
assert!(module.required_features().contains(WasmFeature::SignExtension));
assert_eq!(module.enabled_features(), features);
assert_eq!(module.backend_metadata(), engine.backend_metadata());
# Ok::<(), wasmd::Error>(())
```

`required_features()` reports proposals represented by the module. It is useful
for inventory and deployment checks, but is not a substitute for validation.
Compilation always validates against the engine's complete enabled profile.

A runnable version is available as
`cargo run -p wasmd --example feature_profile`.

## CLI inspection contract

Use `wasmd inspect MODULE --json` for automation. Inspect these top-level fields
for a Core module.

- `required_features` lists stable kebab-case feature names used by the module.
- `enabled_features` lists the engine profile used to compile it.
- `backend` includes `name`, `id`, `version`, `portable`, `native_code` and `coverage`.

Array order follows stable feature ID order. Empty `required_features` means the
module represents no optional Core proposal. Human-readable output is intended
for people and may improve without a compatibility bump. JSON consumers should
select the fields they need, ignore unknown fields, and use CLI exit codes plus
structured error `code` values instead of matching diagnostic prose.

## Cache migration

Keep the original `.wasm` files. The portable loader rejects v1 and v2 entries
with `ErrorKind::Cache`. Format v3 removes the old instruction budget metadata.
It verifies the Wasmd crate version, target identity, exact Core feature bitset,
backend ID and version, payload size and SHA-256 digest before decoding Wasm.

1. Recompile the original bytes using the intended `Engine` configuration.
2. Persist the result of `Module::serialize()` or `Component::serialize()` as a new v3 entry.
3. For signed Core native caches, regenerate v1 entries with
   [`Module::serialize_native()`](M19_CRANELIFT_BACKEND.md#signed-core-native-caches)
   using the trusted signing key. The new loader requires native format v2.
4. On any future `ErrorKind::Cache`, repeat from the original Wasm with the
   same policy. Never patch a cache header in place.

Include the application schema, cache format, Wasmd package version, feature
bits, backend ID and version, target and source digest in application cache keys.
Always call the appropriate `Engine` deserializer even when the outer key matches.

## Security boundary

- Disabling a feature narrows accepted guest syntax; it does not grant a host
  capability or change WASI permissions.
- Portable cache loading verifies integrity and compatibility, then decodes and
  validates the embedded Wasm under current limits.
- The interpreter is portable and does not produce or map native executable code.
- Backend identifiers describe compatibility. Configure guest permissions separately.
- Never accept a cache failure by silently switching to a more permissive engine.

## Upgrade checklist

- Remove calls to the retired instruction budget and version APIs.
- Use cancellation or epoch deadlines if guests need an execution deadline.
- Record `WasmFeatures` and backend ID/version for policy-sensitive deployments.
- Read both `required_features` and `enabled_features` from JSON by name.
- Retain original Wasm and regenerate caches as described above.

The design rationale and per-feature executable fixtures are documented in
[M13 WebAssembly Feature Profiles](M13_FEATURE_PROFILES.md).
