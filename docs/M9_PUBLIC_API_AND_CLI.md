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
wasmd <module.wasm|module.wat|NAME:VERSION> [OPTIONS] [-- PROGRAM_ARGS...]
wasmd validate <module.wasm|module.wat|NAME:VERSION> [--json]
wasmd module publish NAME:VERSION FILE [--json]
wasmd module list [NAME] [--json]
wasmd module inspect NAME:VERSION [--json]
wasmd run [OPTIONS] MODULE [OPTIONS] [-- PROGRAM_ARGS...]
wasmd ps [-a|--all] [-q|--quiet] [--json]
wasmd logs [-f|--follow] [--tail N] [TARGET...] [--json]
wasmd stop [-t|--timeout SECONDS] TARGET... [--json]
wasmd rm [-f|--force] TARGET... [--json]
wasmd daemon [-d|--detach] --module-dir DIR [--socket PATH | --listen IP:PORT] [--token-file FILE]
wasmd daemon status [--json]
wasmd daemon stop [--json]
wasmd compose [-f PATH] [up [-d]]
wasmd compose [-f PATH] down [--remove]
wasmd compose [-f PATH] ps [-a|--all] [-q|--quiet] [--json]
wasmd compose [-f PATH] logs [-f] [--tail N] [SERVICE...]
wasmd compose [-f PATH] config [--services]
wasmd volume create <NAME> | inspect <NAME> | ls
wasmd volume prune [--dry-run] [-a|--all] [-f|--force] [--json]
wasmd volume rm NAME [NAME...]
wasmd inspect <module> [--json]
wasmd upgrade [--json]
wasmd test-spec <core-test-root> [--report PATH] [--json]
```

### Local module versions

`module publish` validates a binary core module or component of up to
256 MiB. Names contain 1–63 lowercase ASCII letters, digits or hyphens,
beginning and ending with a letter or digit. Versions are case-sensitive
and match `[A-Za-z0-9_][A-Za-z0-9_.-]{0,127}`. Always provide a version.
Tags such as `latest` are immutable too. Prefix local paths that look like
references with `./`.

Each reference maps to one SHA-256. Republish the same bytes to retry a
command safely. Different references can share a single file. Concurrent
publishers cannot bind a reference to different binaries. Back up the entire
`registry` directory under `WASMD_CONFIG`, including `index.json` and the
digest-named binaries. There is no automatic removal of old versions.

`module publish --json` and `module inspect --json` return an object with
`name`, `version`, `reference`, `size` in bytes, lowercase `sha256` and the
absolute `path` of the snapshot. `module list --json` returns a `modules`
array in an object. Use `module inspect` to verify the stored bytes and
`wasmd inspect NAME:VERSION` to inspect the WebAssembly interface.

### Running workloads

The node runtime API serves local agents on a private Unix socket or
authenticated loopback TCP. The daemon runs in the foreground by default.
With `-d`, it runs in the background and registers for boot recovery after
binding if autostart is enabled. `wasmd daemon status` shows the actual
listening address, PID and status. `wasmd daemon stop` removes its boot
entry and stops the daemon while preserving running guests.
See the [node runtime API guide](runtime-api.md) and [boot setup](autostart.md).

The CLI forwards guest stdout/stderr directly by default and automatically recognizes WASI Preview 1 imports.
`--json` returns a machine-readable envelope. Options include exported functions and arguments,
optional timeouts, and memory/table/call/value-stack/GC resource limits. Guest execution runs in a separate
controlled thread with a large stack so complex valid modules do not exhaust the caller's default host stack.

`run` recognizes WASI HTTP components and serves them on `0.0.0.0:8080` by
default. `-p [IP:]HOST:GUEST` publishes an explicit port and also selects HTTP
serving for Core HTTP modules. `--invoke NAME` selects command execution.
HTTP services run in the foreground by default. `-d` or `--detach` starts an HTTP
service in the background and prints its instance ID once it is listening.
With `--json`, the response includes `id`, `pid` and `detached: true`.
Use `wasmd stop ID` to stop the service.
`--allow-http AUTHORITY` grants outbound HTTP access to a service. This grant
and HTTP tuning flags apply after the execution mode has been selected.

Core modules can use the [Rust HTTP reactor ABI](../crates/wasmd-http/#abi)
to accept a request in memory. With `--lifecycle persistent`, each worker
retains its own instance between successful handler invocations. See
[lifetime and error handling](M20_INSTANCE_LIFECYCLE.md#persistent-core-http-workers)
and the [Compose service options](compose.md#persistent-http-workers).

Use `--allow-tcp HOST:PORT` for TCP, `--allow-tls HOST:PORT` for verified
TLS and `--allow-dns NAME` for discovery. Each grant is repeatable.
`--tls-ca PATH` selects a PEM trust bundle. `--async` enables asynchronous
execution and is automatic for Core guests importing `wasmd_net_v1`.
The [network guide](network.md) covers ABI and component support.

Commands and HTTP services share `-v` / `--volume`, `-e` / `--env`, `--inherit-env`,
`--timeout-ms`, `--max-memory-pages` and `--json`. Execution has no deadline
unless you pass `--timeout-ms` with a positive value. Mount a named volume
with `-v NAME:/path` or supply a host directory as the source. `wasmd run --help`
lists common options. `wasmd run --help-all` includes advanced runtime and HTTP options.

`compose up` and `compose down` manage a project described by `wasmd.yaml`.
`compose up -d` prints all resulting instance IDs in service name order.
`compose down` prints the IDs it removes. Both use one line per ID or
an `instances` array with `--json`.
`compose ps` lists running services. Use `-a` or `--all` to include stopped and exited services.
Both `compose down` and `compose down --remove` clear the project's service records.
`compose logs` still shows their output.
Plain `compose down` preserves volumes. Add `--remove` to permanently delete unused
declared volumes and automatic HTTP data volumes created and owned by the project.

`wasmd ps` lists running Compose services and standalone instances across the
current `WASMD_CONFIG` directory. Standalone instances include `wasmd run` and
direct execution of `.wasm` and `.wat` files. `-a` or `--all` adds exited
standalone instances and all service states for projects still present.
Both `ps` and `compose ps` show the instance ID, name, module, PID, status and
ports. The global table shows `project/service` for Compose services.
The scoped table and both JSON formats keep the short service name.
`-q` or `--quiet` prints only instance IDs. `--json` returns an object
with `command` set to `ps` and an `instances` array. Each entry contains
`id`, `name`, `module`, `pid`, `status` and `ports`, or just the ID string
when `--quiet` is set.

`wasmd logs` selects all instances in `wasmd ps -a` by default, including
standalone runs, Compose services and launched daemon workloads. Supply
one or more IDs, unique prefixes, unique names or `project/service` names
to narrow the selection. Overlapping targets print once. Each line shows
the instance ID and name. With `--json` each line is a separate object with
`id`, `name`, `project` (null for standalone runs) and `message`.
Output is ordered within each instance. `--tail N` applies to each instance.
`--follow` watches the selected IDs until they exit or the viewer is
interrupted. Use `--tail 0 --follow` to skip existing lines.

New standalone runs retain combined guest stdout and stderr, plus HTTP
startup and diagnostic messages, in `$WASMD_CONFIG/instances/<id>.log`.
Treat guest output as sensitive. `stop` preserves it and `rm` deletes it.
Earlier standalone runs have no saved output. Compose keeps service history
across launches. New deployments record a starting offset for each instance
so `wasmd logs` can show just that run. Use `wasmd compose logs` for the full
history, including output retained after `compose down`.

`wasmd stop` and `wasmd rm` each accept one or more targets and support
`--json`. A target can be a full instance ID, a unique ID prefix, a unique
instance name, or a Compose `project/service` name. Stopped instances remain
in `wasmd ps -a` until removed. `wasmd rm` removes stopped instances. Add
`-f` or `--force` to stop a running instance before removing it. Both commands
preserve volumes. Targeting one Compose service leaves its dependencies running.

For HTTP services, `stop` allows up to 10 seconds for requests in progress to
finish. Set `-t` or `--timeout` to a nonnegative number of seconds. Zero
stops immediately. Command guests stop immediately. Start older deployments
again with this version to enable per-instance control.

`volume prune` considers unused volumes across the configuration directory. By
default it matches the full name `run-[0-9a-f]{24}`. `--all` includes all unused
named volumes. Noninteractive use requires `--dry-run` or `--force`. The latter
skips the confirmation prompt and preserves the usage check. In JSON mode a
preview reports `candidate_volumes`, a completed prune reports `removed_volumes`,
and both include `in_use_volumes`. `volume rm` deletes explicitly named volumes
without prompting and refuses volumes in use.

See the [deployment guide](compose.md) for artifact sources,
environment variables and foreground or detached operation.

Stable exit codes:

| Code | Meaning |
|---:|---|
| 0 | Success |
| 2 | CLI usage error |
| 3 | Input, path, or I/O error |
| 4 | Text parsing, decoding, or validation failure |
| 5 | Linking or instantiation failure |
| 6 | Execution trap, including cancellation |
| 7 | Failed specification test directive |

JSON errors contain stable `code`, `kind`, and `message` fields. Diagnostic wording may improve between versions; automation should match `code` or the exit code.

`wasmd inspect --json` also outputs the module's actual `required_features`, the compiling Engine's `enabled_features` and execution backend metadata. Feature names follow a stable kebab-case ID order. Non-JSON output presents the same capabilities and module resource counts as a readable summary.

Automation must use `--json`, ignore unknown fields, and read by field name. Human-readable layouts and diagnostic
prose may improve in compatible releases. See the [Engine Compatibility and Upgrade Guide](M13_ENGINE_COMPATIBILITY.md)
for M13 fields, stable IDs, and the compatibility matrix.

## Portable cache

`Module::serialize()` produces a version 3 cache with these fields.

- Wasmd crate version.
- A portable backend identifier, or OS, architecture, and platform family for nonportable backends.
- Stable Core feature-profile bitmap.
- Stable execution backend ID and backend compatibility version.
- Original Wasm length and SHA-256 integrity digest.

Format v3 uses an explicit header length. `Engine::deserialize()` checks metadata
and integrity before decoding and validating the original Wasm under current Engine
limits. An incompatible feature profile, backend ID/version or older cache format
returns `ErrorKind::Cache`. The portable cache contains no native machine code.

Applications must retain original Wasm. On a cache miss or `ErrorKind::Cache`, recompile and serialize with the
same explicit Engine configuration. See the
[M13 upgrade guide](M13_ENGINE_COMPATIBILITY.md#cache-migration) for instructions
on regenerating portable and signed native caches.

## Compatibility policy

- Semantic versioning applies from 1.0: major releases carry breaking public API/CLI machine-interface changes, minor releases add backward-compatible capabilities, and patches fix defects.
- Error enums marked `#[non_exhaustive]` may gain categories; callers must keep a wildcard branch.
- CLI exit codes, JSON `code`, and cache format versions are explicit compatibility surfaces. Breaking changes require a new major/minor release or cache format number.
- `wasmd-types`, `wasmd-binary`, `wasmd-validation`, and `wasmd-runtime` are implementation-layer crates. Embedders should prefer the top-level `wasmd` crate.

## Verification

M9 tests cover API compilation/execution, cache round trips and tamper rejection, Send/Sync constraints, cancellation/reset, four CLI subcommands, direct module execution, WASI autodetection, deadlines, real subprocess exit codes, and JSON schemas. The M8 conformance suite of 258 files and 65,294 directives remains the compatibility regression gate.
