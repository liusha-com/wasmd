# M9: Public API, CLI, and Compatibility Stability

M9 adds the stable `wasmd` embedding API and `wasmd` command-line entry point. The public layer exposes only validated `Module` values; unvalidated syntax trees cannot enter instantiation directly.

## Embedding API

```rust
use wasmd::{Config, Engine, Linker, Value};

let engine = Engine::new(&Config::new());
let module = engine.compile_text(
    r#"(module
        (func (export "add") (param i32 i32) (result i32)
            local.get 0 local.get 1 i32.add))"#,
)?;
let mut store = engine.new_store();
let instance = engine.instantiate(&module, &Linker::new(), &mut store)?;
let result = instance.invoke(
    &mut store,
    "add",
    &[Value::from_i32(19), Value::from_i32(23)],
)?;
assert_eq!(result, vec![Value::from_i32(42)]);
# Ok::<(), Box<dyn std::error::Error>>(())
```

Public objects and ownership semantics:

- `Engine`, `Module`, and resource handles use shared ownership and can safely cross threads; `Engine` and `Module` are `Send + Sync`.
- `Store` holds mutable state for each execution flow. Calls require `&mut Store`, preventing concurrent execution of the same Store.
- `Func`, `Memory`, `Table`, `Global`, `Tag`, and `Instance` handles keep underlying resources alive. Functions registered in a Linker or stored in tables remain valid after the original Instance handle is released.
- Host functions must be `Send + Sync + 'static`. Host panics are caught and converted to `Trap::Host` without unwinding across the runtime boundary.
- `CancellationHandle::cancel()` can be called from another thread. The interpreter returns `Trap::Cancelled` at the next instruction budget check. Explicitly call `Store::reset_cancellation()` before executing again.

## CLI

```text
wasmd <module.wasm|module.wat> [OPTIONS] [-- PROGRAM_ARGS...]
wasmd validate <module.wasm|module.wat> [--json]
wasmd run [OPTIONS] <module|namespace/package[:version]> [OPTIONS] [-- PROGRAM_ARGS...]
wasmd volume create <NAME> | inspect <NAME> | ls
wasmd inspect <module> [--json]
wasmd login [REGISTRY] [--token-stdin]
wasmd logout [REGISTRY]
wasmd namespace create <NAME> [--description TEXT] [--registry URL]
wasmd namespace inspect <NAME> [--registry URL]
wasmd push <module.wasm> <namespace/package:version> [OPTIONS]
wasmd pull <namespace/package[:version]> [OPTIONS]
wasmd test-spec <core-test-root> [--report PATH] [--json]
```

The CLI forwards guest stdout/stderr directly by default and automatically recognizes WASI Preview 1 imports.
`--json` retains a stable machine-readable envelope. Options include exported functions and arguments, fuel,
wall-clock timeouts, and memory/table/call/value-stack/GC resource limits. Guest execution runs in a separate
controlled thread with a large stack so complex valid modules do not exhaust the caller's default host stack.

`run` also automatically pulls registry packages and recognizes HTTP components. `-p [IP:]HOST:GUEST` publishes
one TCP handler, listening on `0.0.0.0:8080` by default. `-v NAME:/path` creates and reuses named volumes; a host
directory can also be used as the source. HTTP services receive a stable `/data` volume by default. Legacy `serve`,
`--listen`, and `--data` have been removed; see the [README](../README.md#running-a-wasi-http-service) for migration examples.
The syntax follows [Docker run](https://docs.docker.com/engine/containers/run/); Docker container networking is not provided.

Registry commands use `wasmd.package/v0`. By default, push submits `README.md` (also `readme.md` / `Readme.md`)
from the Git repository containing the `.wasm` file as the manifest's `overview` field. Worktrees with `.git` files
are supported. Outside Git, it looks next to the artifact, independently of the command's working directory.
`--readme PATH` selects a file explicitly; `--no-readme` skips submission. A missing README preserves the server's
existing Overview. The README must be UTF-8 and at most 64 KiB; validation failure prevents artifact upload.
Registries supporting Overview update package-page documentation while historical version manifests remain unchanged.

Push computes and uploads an immutable SHA-256 blob, then publishes a SemVer manifest. Pull resolves an exact
version or the highest non-yanked version, streams to disk, and verifies digest and size before committing the cache
file. `pull` and `run` share `.wasmd/images`; repeated pulls reuse validated cache entries. `--force` downloads again;
`-o` / `--output` is no longer accepted. `login` verifies bearer tokens through `/v1/auth/check`; `--token-stdin`
is suitable for CI, and `WASMD_CONFIG` isolates the configuration directory. Before the first push, an `admin` or
a token with `namespace:create` scope must explicitly create the namespace. Pushing to a missing namespace returns
a directly executable remediation command.

Stable exit codes:

| Code | Meaning |
|---:|---|
| 0 | Success |
| 2 | CLI usage error |
| 3 | Input, path, or I/O error |
| 4 | Text parsing, decoding, or validation failure |
| 5 | Linking or instantiation failure |
| 6 | Execution trap, including fuel/cancellation |
| 7 | Failed specification test directive |
| 8 | Registry network, authentication, protocol, or integrity error |

JSON errors contain stable `code`, `kind`, and `message` fields. Diagnostic wording may improve between versions; automation should match `code` or the exit code.

`wasmd inspect --json` also outputs the module's actual `required_features`, the compiling Engine's `enabled_features`, execution backend metadata, and `metering_version`. Feature names follow a stable kebab-case ID order. Non-JSON output presents the same capabilities and module resource counts as a readable summary.

Automation must use `--json`, ignore unknown fields, and read by field name. Human-readable layouts and diagnostic
prose may improve in compatible releases. See the [Engine Compatibility and Upgrade Guide](M13_ENGINE_COMPATIBILITY.md)
for M13 fields, stable IDs, and the compatibility matrix.

## Portable cache

`Module::serialize()` produces a version 2 cache containing:

- Wasmd crate version;
- A portable backend identifier, or OS, architecture, and platform family for nonportable backends;
- Stable Core feature-profile bitmap;
- Stable execution backend ID and backend compatibility version;
- Deterministic metering compatibility version;
- Original Wasm length and SHA-256 integrity digest.

Format v2 uses an explicit header length for safe parsing and future extension. `Engine::deserialize()` checks all metadata before decoding and validating the Wasm again. Feature-profile, backend ID/version, or metering-version mismatches return `ErrorKind::Cache`. The cache contains, maps, and deserializes no native machine code and cannot bypass the decoder/validator. Treat caches as untrusted input, subject to current Engine decoding limits. The v2 loader does not silently accept v1 caches; regenerate them from original Wasm.

Applications must retain original Wasm. On a cache miss or `ErrorKind::Cache`, recompile and serialize with the
same explicit Engine configuration; do not patch cache headers in place. See the
[M13 upgrade guide](M13_ENGINE_COMPATIBILITY.md#portable-cache-v1-to-v2) for the complete v1→v2 procedure.

## Compatibility policy

- Semantic versioning applies from 1.0: major releases carry breaking public API/CLI machine-interface changes, minor releases add backward-compatible capabilities, and patches fix defects.
- Error enums marked `#[non_exhaustive]` may gain categories; callers must keep a wildcard branch.
- CLI exit codes, JSON `code`, and cache format versions are explicit compatibility surfaces. Breaking changes require a new major/minor release or cache format number.
- `wasmd-types`, `wasmd-binary`, `wasmd-validation`, and `wasmd-runtime` are implementation-layer crates. Embedders should prefer the top-level `wasmd` crate.

## Verification

M9 tests cover API compilation/execution, cache round trips and tamper rejection, Send/Sync constraints, cancellation/reset, four CLI subcommands, direct module execution, WASI autodetection, deadlines, real subprocess exit codes, and JSON schemas. The M8 conformance suite of 258 files and 65,294 directives remains the compatibility regression gate.
