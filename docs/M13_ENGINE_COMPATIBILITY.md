# M13 Engine Compatibility and Upgrade Guide

M13 makes the WebAssembly language profile, execution backend, and deterministic
metering identity explicit. This document defines which identifiers are stable,
how embedding and CLI consumers should use them, and how to upgrade portable
caches from format v1 to v2.

## Compatibility surface

| Surface | Stable contract | Extension rule |
|---|---|---|
| Core feature | `WasmFeature` numeric ID and kebab-case name | New proposals receive new IDs; existing IDs are never reused |
| Feature profile | `WasmFeatures` bit positions match feature IDs | Unknown future bits must not be enabled implicitly |
| Backend | `ExecutionBackend::Interpreter` is ID `0`, name `interpreter` | New backends use new enum variants and IDs |
| Backend state | Interpreter compatibility version is `1` | Incremented when backend-owned cached state becomes incompatible |
| Metering | `METERING_VERSION` and `Engine::metering_version()` | Incremented when deterministic fuel accounting changes incompatibly |
| CLI inspection | JSON fields and feature/backend identifiers | Compatible releases may add fields; consumers must ignore unknown fields |
| Portable cache | Magic plus format version `2` | A format change requires cache regeneration from original Wasm |

`Config::new()` and `Engine::default()` continue to select the complete locked
Core 3.0 profile and the portable interpreter. M13 therefore does not require a
source change for applications that want the default behavior.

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

Use `wasmd inspect MODULE --json` for automation. M13 adds these top-level fields:

- `required_features`: stable kebab-case feature names used by the module;
- `enabled_features`: the engine profile used to compile it;
- `backend`: `name`, `id`, `version`, `portable`, and `native_code`;
- `metering_version`: deterministic execution-metering compatibility version.

Array order follows stable feature ID order. Empty `required_features` means the
module represents no optional Core proposal. Human-readable output is intended
for people and may improve without a compatibility bump. JSON consumers should
select the fields they need, ignore unknown fields, and use CLI exit codes plus
structured error `code` values instead of matching diagnostic prose.

## Portable cache v1 to v2

Portable cache files are local optimization artifacts, not package or module
distribution formats. Format v2 binds the cached Wasm to:

- the Wasmd crate version and target portability identity;
- the exact enabled Core feature bitset;
- execution backend ID and backend compatibility version;
- deterministic metering version;
- payload size and a SHA-256 integrity digest.

The v2 loader deliberately rejects v1 with `ErrorKind::Cache` and the message
`unsupported cache format version`. It also rejects any mismatched identity
before decoding the embedded Wasm. There is no in-place conversion because v1
does not contain all policy metadata required by v2.

Upgrade procedure:

1. Keep or retrieve the original `.wasm` artifact.
2. Delete or invalidate the application-owned v1 cache entry.
3. Compile the original bytes with the intended M13 `Engine` configuration.
4. Persist the result of `Module::serialize()` as a new v2 cache entry.
5. On any future `ErrorKind::Cache`, repeat from the original Wasm rather than
   editing cache bytes or retrying with a weaker feature profile.

Cache keys maintained by an embedding application should include its own schema
version plus Wasmd package version, feature bits, backend ID/version, metering
version, and a digest of the original Wasm. `Engine::deserialize()` remains the
authority even when the outer key matches.

## Security boundary

- Disabling a feature narrows accepted guest syntax; it does not grant a host
  capability or change WASI permissions.
- Cache loading always verifies integrity and compatibility, then decodes and
  validates the embedded Wasm under current limits.
- The interpreter is portable and does not produce or map native executable code.
- Backend and metering identifiers describe compatibility, not a security level.
- Never accept a cache failure by silently switching to a more permissive engine.

## Upgrade checklist

- Existing default-engine applications: no source migration required.
- Policy-sensitive applications: build and record an explicit `WasmFeatures` value.
- Inventory tooling: read `required_features`, not only `enabled_features`.
- CLI automation: consume `--json`, tolerate additional fields, avoid prose matching.
- Cache owners: retain original Wasm and regenerate all v1 entries as v2.
- Deployment metadata: record backend and metering versions with the feature profile.

The design rationale and per-feature executable fixtures are documented in
[M13 WebAssembly Feature Profiles](M13_FEATURE_PROFILES.md).
