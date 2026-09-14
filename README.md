# Wasmd

Wasmd is a native WebAssembly runtime written in Rust, fully implementing the locked WebAssembly Core 3.0 specification baseline. The project does not integrate Kubernetes or treat existing container orchestration interfaces as the de facto standard for a future Wasm-native ecosystem.

- Website: <https://wasmd.com>
- Current stable version: 0.1.1
- Specification baseline: `WebAssembly/spec@fc209c5ed8afc4dfeb9252024d217da3376c7a6f`
- Conformance: 258 Core WAST files, 65,294 directives, zero failures and zero skips

## One-line Linux installation

```bash
curl -fsSL https://wasmd.com/install | bash
```

The installer downloads a static musl CLI from GitHub Releases in the public `liusha-com/wasmd` repository,
uses sudo when needed to write the system directory, automatically detects Linux x86_64 / ARM64, verifies `SHA256SUMS`, and installs to `/usr/local/bin/wasmd`.
No Rust toolchain is required; dependencies are Bash, curl, tar, gzip, sha256sum, and standard core utilities.
Common glibc and musl distributions are supported. The default system installation does not edit shell profiles.
Custom installation prefixes can update Bash / Zsh PATH configuration without duplicates.
After installation, follow the instructions to refresh your current terminal or open a new terminal and run
`wasmd --version`. For other shells, follow the instructions to add the directory to PATH manually.

```bash
# Pin a version; run again to reinstall or upgrade
curl -fsSL https://wasmd.com/install | bash -s -- v0.1.1
# Use a custom installation directory without modifying shell configuration
curl -fsSL https://wasmd.com/install | WASMD_INSTALL="$HOME/.local/wasmd" WASMD_NO_MODIFY_PATH=1 bash
```

Before installing, inspect the [script](https://wasmd.com/install) or download it for review.
SHA-256 verification detects corruption but does not independently establish publisher identity.
High-assurance environments should also use `scripts/verify-release.sh` to verify GitHub build
attestations, the source tag, and commit. To uninstall the CLI, delete only `/usr/local/bin/wasmd`
and remove any custom PATH entry. Preserve Registry configuration, image caches, and persistent volumes
under your Wasmd data directory.

## Upgrading the CLI

Run `wasmd upgrade` to check the latest stable release in `liusha-com/wasmd` and
install it if its semantic version is newer. Use `wasmd upgrade --json` for structured
status. Equal or older releases leave the current installation unchanged.

The command chooses the matching Windows, Linux (GNU/musl), or macOS archive,
verifies SHA-256, extracts only the CLI, checks its version, and replaces the current
executable in place. Registry settings, cached packages, volumes, and PATH are unchanged.
It uses native Rust download/extraction code; no shell installer or system tar is required.
For a system installation such as `/usr/local/bin/wasmd`, run `sudo wasmd upgrade`
if your account cannot write the executable directory.

The upgrade command is available starting with v0.1.1. Users of v0.1.0 must run the
Linux or Windows installer once to obtain it.

## Implemented capabilities

WASI 0.3.0 / 0.3.1 hosts coexist, and local bounded acceptance for M28.1–M28.7 is complete.
[M28.8 final acceptance](docs/M28_8_FINAL_ACCEPTANCE.md) passed the local Windows/Linux x86_64 matrix.
Evidence for macOS / native ARM64 is pending; full 0.3.1 compatibility is not currently claimed.
See the [support inventory](spec/wasi-031-support.json) for versions, deny-by-default permissions, and capability boundaries.

- WebAssembly Core 3.0 binary format, validation, instantiation, and interpreted execution.
- Bulk memory, multi-value, reference types, SIMD/Relaxed SIMD, memory64, multi-memory, tail calls, exceptions, GC, and function references.
- WAT frontend and complete WAST specification test harness.
- Stable Rust embedding API, `wasmd` CLI, explicit Core feature profiles, queryable execution backends, and portable cache v2.
- `wasmd inspect` exposes required module features, enabled Engine features, and backend/metering metadata; fuel/epoch/memory/table/stack/GC resource limits remain enforced.
- Complete capability-based WASI Preview 1 with 46 imports. Directories and host-precreated TCP sockets
  require explicit grants; network, environment, and host filesystem access are not inherited by default.
- Component Model M15.2 type validation: component binary recognition, bounded recursive decoding,
  independent index spaces, resources/subtyping, alias/instance/canonical/start validation, typed
  import/export APIs, and CLI `validate/inspect`.
- Component Model M15.3 WIT: package/interface/world, `use`/`include`, SemVer, local `deps/` dependencies,
  topological dependency graphs, a shared type arena, stable diagnostics, and CLI browsing.
- Component Model M15.5 execution: component linker, Core instance wiring, real `canon lift/lower`
  trampolines, memory32/memory64 value layouts, field and variant payload offsets, flat Core signatures,
  indirect parameters/results, UTF-8/UTF-16/compact UTF-16 policies, memory/realloc, resource ownership
  and dynamic borrowing, generational handle tables, destructors, and post-return state machines;
  `wasmd run` directly executes synchronous component exports.
- Component Model M15.6 composition: nested components/instances, lexical outer-alias capture,
  WIT world structural binding, independent component caches, `bind`/`test-component` CLI, and
  compatibility reports with zero skips against the locked upstream Component Model suite.
- Component Model M15.7 synchronous completion: cross-component resource ownership/borrow transfer,
  nominal type equivalence and generativity, outer defined-type projection, and kebab/maximum-size
  validation. The locked suite currently has 1,118 synchronous and 259 asynchronous passes,
  55 pre-existing disputes reported separately, and zero failed/deferred/skipped cases.
- WASI 0.2 M16.7: standard imported-instance host functions, deny-by-default component capability
  contexts, `wasi:cli` environment/exit/stdio, random, and `wasi:io` error/poll/streams resources;
  capability-based `wasi:filesystem` preopens/descriptors, file and directory operations, explicit
  wall/monotonic clocks, timer pollables, and component CLI `--dir`. The CLI automatically recognizes
  and runs `wasi:cli/command`, maps `run` results and `exit-with-code` precisely to process status,
  and forwards component stdout/stderr before exit. `wasi:http/types`, `outgoing-handler`, and `proxy`
  incoming-handler use standard resource interfaces. The complete `registry.wasm` has migrated to
  a standard `wasm32-wasip2` HTTP component. Outbound networking is denied by default; only explicitly
  authorized HTTP(S) authorities are accessible.
- M16.7 production completion: locked WASI 0.2 interface inventory, malicious HTTP/resource/cancellation
  fixtures, independent Component Model CI, release dependency gates, and reproducible platform
  archives containing SBOMs and interface contracts.
- M17.1 asynchronous Store foundation: runtime-neutral `Future`, fixed-size worker pools, exclusive
  Store ownership transfer/return, explicit cancellation and cancel-on-drop, and cooperative
  interpreter yielding without changing synchronous API semantics.
- M17.2 asynchronous host imports: typed async host functions, owned arguments/Caller, Waker-driven
  Core frame suspension/resumption, and cancellation/epoch wakeups. Synchronous entry points
  consistently return `AsyncRequired` for asynchronous functions without implicitly blocking.
- M17.3 asynchronous Component exports: `call_async`/`invoke_async`, typed async outcomes, reentry
  locking before scheduling, automatic post-return, and RAII cleanup of activation, pending, and
  resource scopes on cancellation/traps/panics.
- M17.4 canonical `future<T>`: all seven future.new/read/write/cancel/drop intrinsics, bounded
  generational endpoint tables, BLOCKED/completed/dropped/cancelled states, single-value rendezvous,
  typed memory/realloc dynamic payload transfer, and strict endpoint lifetimes. Waitable-set/stream
  backpressure was completed in M17.5.
- M17.5 canonical `stream<T>` and waitable-set: all stream new/read/write/cancel/drop intrinsics,
  typed batch rendezvous, packed-progress backpressure, generational handles, drop/cancel events,
  waitable join/poll/wait, and cancellation wakeups.
- M17.6 WASI 0.3 foundation: a separate `wasmd-wasi-03` crate pinned to official `0.3.0`, implementing
  CLI environment/exit, system/monotonic clocks, async timer waits, random, filesystem capability
  surfaces, separate `--wasi-03`, and `wasi:cli/run@0.3.0` discovery.
- M17.7 standard WASI HTTP 0.3: `types`, asynchronous `client.send`, hosted `handler.handle`,
  canonical `stream<u8>` bodies, future transmission/trailers, deny-by-default authorities,
  header/body limits, and timeout policies.
- Benchmarks, five categories of libFuzzer targets, Miri, AddressSanitizer, differential tests, dependency audits, SPDX SBOMs, and reproducible release artifacts.

M17.8 is complete: independent `test-component --async --filter PATTERN`, native `task.return`,
explicit Core call-stack continuations, callback/stackful subtask suspension/resumption,
STARTING/STARTED/RETURNED events, backpressure admission, pre-start cancellation, and synchronous lower waits.
Synchronous future/stream copies can suspend. Component-local handles are separate from internal endpoint
identities, with checks for waitable-set membership, busy/done states, cross-component transfers, and copy-buffer bounds.
Further additions include cooperative explicit threads, resource nominal identity and cross-task borrow lifetimes,
resource-bearing future/stream payloads, post-trap instance isolation, and WASI 0.3 stdio/file streams.
Input and file reads currently use bounded snapshots; output supports ongoing multi-batch writes and completion futures.
The locked async profile has 259 passed, zero failed, 55 precisely audited normative-prose disputes, and zero deferred/skipped.
Wasmd uses the normative text of the same specification version as its compatibility baseline. A dispute must match
the file, SHA-256, line number, and observed behavior, or it is counted as a failure again. The current WASI host profile
grants no socket permissions and returns standard `access-denied`; see [M17 acceptance](docs/M17_ASYNC_WASI_03.md).

M17.9 completes production and performance work: the async executor provides default and custom bounded admission,
stable overload traps with Store return, low-cardinality lock-free runtime metrics, and a 2,000-call concurrency
stress regression. Release benchmarks include async scheduling latency/throughput; `check-benchmark.ps1` applies
configurable performance regression gates against a baseline from the same machine.

M18 completes the compact bytecode interpreter: validated functions are lowered ahead of execution into eight-byte
dispatch cells, flat control ranges, and pre-resolved block arity/catch metadata. The execution hot path no longer
rebuilds AST paths or clones each instruction. Compiled modules and IR are shared across instances through `Arc`;
randomized AST/IR differential tests compare return values, traps, and fuel. The interpreter backend compatibility
version is now 2; old caches must be regenerated from the original Wasm.

M19.3 completes optional Cranelift hybrid execution. Enable `wasmd/cranelift` and select
`ExecutionBackend::Cranelift` to JIT entire small pure-integer functions and execute integer addition, subtraction,
and multiplication in stateful functions as native code. Calls, memory, tables, globals, and GC use the same
Store/continuations. Fuel, epoch, cancellation, and cooperative yielding are checked before each native arithmetic
instruction. Nested Core modules in Components are compiled ahead of time and shared. Module and component
`backend_coverage()` distinguish fully native, hybrid, and interpreted functions. The interpreter remains the default.
M19.4 adds per-instruction checkpoints to whole-function JIT and Ed25519-signed machine-code caches for Core modules.
Cache loading requires explicit application trust in the compiler public key and exact matches for original Wasm,
CPU/target, and versions. Ordinary `serialize` caches remain source caches; signed machine-code caches for entire
Components are not yet available. See [M19](docs/M19_CRANELIFT_BACKEND.md) for native performance and cross-platform acceptance.

M19.5 adds interpreter/JIT/signed-cache differential tests and AOT vector tests executed through the system linker.
Both backends pass the full Core suite on Windows x86_64: 65,294 passed, zero failed. Backend coverage is reported
separately; hybrid execution is not counted as fully native. Five-platform CI is configured, with remote results
pending acceptance. The published [Windows performance baseline](docs/M19_5_NATIVE_BENCHMARK.md) shows steady-state
gains for small pure-addition functions, additional overhead for hybrid stateful functions, and no demonstrated
loading advantage for signed caches of small modules. The interpreter therefore remains the default.

## Embedding example

M20.1 adds `Engine::preinstantiate(&module, &linker)`. After imports are resolved and checked,
`InstancePre::instantiate(&mut store)` can repeatedly create instances. Each allocates independent module-owned
state and runs initialization/start; imported host resources remain shared. This is not a state snapshot.
See the [M20 lifecycle plan](docs/M20_INSTANCE_LIFECYCLE.md).

M20.2 adds `InstancePool` / `InstanceLease`, explicitly limiting active instance slots and logical growth capacity
for module-owned memories/tables. Releasing a lease does not prematurely return budget still held by exported
handles, continuations, or failed instances. This is bounded admission, not live-instance reuse or a process-wide memory limit.

M20.3 adds explicit `PoolReuseConfig` to reuse zeroed memory, cleared tables, interpreter locals/operand buffers,
and GC payload buffers within a separate idle budget. `Engine::new_pool_store` can also reuse empty GC tracing slots
while creating a fresh Store identity, fuel, cancellation state, and deadline for every request. `PoolMetrics` reports
idle capacities and hits/misses/evictions; `trim_idle` immediately releases caches. Live instances and GC objects themselves are never reused.

M20.4 adds `InstancePre::snapshot` / `InstanceSnapshot::restore`. Eligible Core modules can produce in-process
initialization snapshots. Restore shares memory with copy-on-first-write, rebinds function references, and independently
restores globals, tables, and passive-segment state. The initial implementation requires no imports, no start, and
no GC-constructing initializers; checks enforce explicit snapshot budgets and target Store policies. See
[M20.4](docs/M20_INSTANCE_LIFECYCLE.md#m204-initialization-snapshots) for usage and scope.

M20.5 adds explicit `--lifecycle fresh|pool|snapshot` to `serve` (default: fresh). `--workers` / `--queue-capacity`
control execution concurrency and pending requests; queue or instance budget exhaustion returns 503. `snapshot`
caches only eligible Core initialization images. Ineligible modules inside Components automatically use pooled
initialization. Each request still receives an independent Store, WASI context, and import bindings. Use
`--lifecycle-metrics on` for admission/reuse/snapshot counters; see [M20.5 serving acceptance](docs/M20_INSTANCE_LIFECYCLE.md#m205-serving-and-local-acceptance).

M22 completes GC resource and latency management: pre-allocation object/logical-byte budget checks, public `GcStats`,
and consistent candidate-graph transactions protecting host roots. `collect_gc_step` supports explicit work budgets
and resumable enumeration; `release_gc_pending` separately performs potentially unbounded destruction. The default
logical GC byte limit is 256 MiB. This is neither generational nor hard-real-time GC. Ordinary allocation pressure,
full collection, and destruction may still be unbounded; cross-batch or opaque reference cycles may be conservatively
retained. See [M22 final acceptance](docs/M22_FINAL_ACCEPTANCE.md) for dual-backend specification regressions,
budget/root/pooling stress tests, and reproducible performance evidence.

M23.1 adds `Module::debug_metadata` and structured debugging metadata in `inspect`: bounded parsing of Core names
and producers. Corrupt metadata produces separate diagnostics without affecting valid module execution. M23.2 adds
budgeted Core function/instruction byte-location collection, disabled by default, and active call-location queries
through `CoreContinuation::location()`. Suspended calls, atomic waits, and native hybrid fallback are supported.
Locations resolve by compiled-code identity; exceeding budgets does not affect execution or cache compatibility.
M23.3 adds bounded Wasm backtraces and trap capture, disabled by default. Enable with `Store::set_backtrace_config`
and query through `Store::last_backtrace()` or `CoreContinuation::trap_backtrace()`. Typed traps are preserved;
host boundaries and native function-level locations remain distinct, without retaining guest values or GC roots.
M23.4 adds explicit `Module::source_map(SourceMapConfig)`: bounded parsing of embedded DWARF 2–5 maps instructions
and backtrace locations with matching module identities to files, lines, columns, and function names. Invalid data
or exceeded limits yield separate diagnostics. No source files or external debug URLs are loaded. Native function-level
frames without instruction locations remain unknown rather than guessing source lines. M23.5 adds Core
`run --backtrace` and `--coredump PATH`. Only numeric coordinates are recorded by default; `--debug-names` explicitly
enables function names/source labels. Bounded partial Wasm dumps contain no guest state or paths, never overwrite
existing files, and write failures do not replace the original error. Component-level/server diagnostics are not yet
available; see [M23 plan and acceptance](docs/M23_DEBUGGING_AND_DIAGNOSTICS.md) for boundaries and evidence.

M23.6 completes the Core diagnostics work: 553 workspace tests, dual-backend Core/Threads specifications, and
20 rounds of targeted regressions passed. Raw samples, provenance hashes, and diagnostic cost analysis cover
156 release measurement cells; zero overhead is not claimed. See [final acceptance](docs/M23_FINAL_ACCEPTANCE.md)
and [cost evidence](docs/M23_DIAGNOSTIC_COST_EVIDENCE.md).

M24.1 adds `Observer` / `ObserverHandle`, disabled by default, for explicit Engine Core/Component compilation and
instantiation completion events with fixed labels, shared lifetime budgets, lossy reentrant/concurrent delivery,
and panic isolation. Guest data is not recorded. M24.2 adds `Store::set_observer` and Core Call/HostCall/Trap/Fuel
events across synchronous, asynchronous, Pending, and cancellation boundaries. M24.3 adds GC collect/step/release
and pool admission events; `observe_state` exposes cumulative reuse/release state. Observers are not called from
destructors. See the [M24 phased plan and boundaries](docs/M24_OBSERVABILITY_AND_RUNTIME_HOOKS.md); run
`cargo run -p wasmd --example observer --locked -j 1`.

Execution observation example: `cargo run -p wasmd --example execution_observer --locked -j 1`
prints `[I32(42)]` and `call=1 host=1 trap=0 fuel=1`; the observer does not record guest return values.

Resource observation example: `cargo run -p wasmd --example resource_observer --locked -j 1`
prints `gc=1 admission=1 snapshot=1 released=1`.

M24.4 adds the separate `wasmd-observability` crate: 66 fixed metric groups, ten-bucket latency histograms,
lossy-delivery health statistics, and latest GC/pool/fuel observation snapshots. Tracing and the OpenTelemetry Gauge
bridge require explicit features; no SDK is installed and no telemetry uploaded automatically. See the
[metrics adapter guide](docs/M24_METRICS_ADAPTER.md); run
`cargo run -p wasmd-observability --example metrics --locked -j 1`.

M24.5/M24 is complete. `wasmd run app.wasm --metrics report.json --metrics-events 100000` explicitly writes a new,
bounded final snapshot file. Successful export preserves application output and exit codes; telemetry is not uploaded
automatically and existing files are not overwritten. Periodic collection for serve is not yet integrated. Workspace:
622 passed / 2 existing ignored; 20 stress rounds and dual-backend specification tests passed. Evidence retains
180 release cost cells; observation has a cost and zero overhead is not claimed. See
[final acceptance and usage boundaries](docs/M24_FINAL_ACCEPTANCE.md) and [cost evidence](docs/M24_OBSERVABILITY_COST_EVIDENCE.md).

M25.1 completes basic C embedding: separate `wasmd-c-api`, versioned headers, Core numeric calls, thread-bound
handles, explicit release, finite fuel, and panic isolation. WASI/host imports are not granted by default. Run
`cargo build -p wasmd-c-api --locked -j 1`, then
`powershell -NoProfile -ExecutionPolicy Bypass -File scripts/check-c-api-native.ps1`.
Both C/C++ programs print `wasmd C ABI v1: answer=42` through the DLL. This phase had
634 workspace passes / 2 existing ignored tests; M25.2 follows. See the
[C ABI plan and safety contract](docs/M25_C_API_AND_BINDINGS.md) and [M25.1 acceptance](docs/M25_1_ACCEPTANCE.md).

M25.2 is complete. ABI 1.1 adds explicit limits, signature queries, Store-level host functions, and memory copy/growth,
while legacy entry points retain default-deny permissions. Real C/C++ DLL programs print
`wasmd C ABI v1.1: host=42 memory=ok`. Workspace: 640 passed / 2 existing ignored. Both configurations passed
20 × 18 C API tests and dual-backend specification tests. See the
[callback/memory safety contract](docs/M25_2_CONTROLLED_EMBEDDING.md) and [M25.2 acceptance](docs/M25_2_ACCEPTANCE.md).

M25.3 implements Rust-source-driven header generation, independent ABI 1.1 baseline checks, C11/C++17 layout
assertions, dynamic/static linking gates, and development SDK candidate packages with SHA-256 manifests. Full
Windows regression passed (647 passed / 2 existing ignored); native linking passed for both library configurations
on Windows/Linux x86_64. Three-platform CI is configured but has not run. **macOS testing remains pending; M25.3
has not completed three-platform acceptance.** SDK candidates are unsigned and unpublished, not official releases;
the parent M25 milestone remains incomplete. See the [generation/distribution contract](docs/M25_3_ABI_AND_DISTRIBUTION.md)
and [M25.3 acceptance record](docs/M25_3_ACCEPTANCE.md).

M25.4 completes the Python binding developer preview: C ABI 1.1 Engine/Module/Store/Instance wrappers, deterministic
scoped release, numeric calls, controlled host callbacks, and copy-based memory interfaces. Native libraries are not
downloaded automatically. Windows/Linux each passed 3 configurations × 20 rounds × 26 tests, offline wheel
build/install, and examples. Go/.NET receive integration contracts in this phase; delivered SDKs are not claimed.
No commits, pushes, or Actions runs were performed. M25.3 macOS acceptance remains pending. See the
[Python guide](bindings/python/README.md), [language integration contract](docs/M25_4_LANGUAGE_BINDINGS.md),
and [M25.4 acceptance](docs/M25_4_ACCEPTANCE.md). Follow-up work adds loading-failure diagnostics, complete startup
layout checks, and real spawn/fork rejection probes. The latest Windows/Linux runs each passed
3 configurations × 20 rounds × 32 tests; see [follow-up acceptance, retaining the first-round record](docs/M25_4_FOLLOWUP_ACCEPTANCE.md).

M25.5 adds ABI 1.1 candidate-freeze auditing, lifecycle stress tests, real C DLL cost baselines, and local acceptance.
Windows workspace: 649 passed / 2 existing ignored. Linux ASan ran for 601 seconds / 76,746 executions with no
reported failures. This is not proof of long-term stability. Multi-seed extended fuzzing, macOS, and final freeze
sign-off remain pending; M25 is not closed. See the [ABI audit](docs/M25_5_ABI_AUDIT.md),
[cost baseline](docs/M25_5_C_API_COST_EVIDENCE.md), and [M25.5 acceptance and remaining work](docs/M25_5_ACCEPTANCE.md).
No commits, pushes, or Actions runs were performed.

```rust
use wasmd::{Engine, Linker, Value};

let engine = Engine::default();
let module = engine.compile_text(
    "(module (func (export \"answer\") (result i32) i32.const 42))",
)?;
let mut store = engine.new_store();
let instance = engine.instantiate(&module, &Linker::new(), &mut store)?;
assert_eq!(instance.invoke(&mut store, "answer", &[])?, vec![Value::from_i32(42)]);
# Ok::<(), Box<dyn std::error::Error>>(())
```

To restrict the Core proposals available to guests, configure the Engine explicitly:

```rust
use wasmd::{Config, Engine, WasmFeature, WasmFeatures};

let features = WasmFeatures::CORE_3.without(WasmFeature::RelaxedSimd);
let engine = Engine::new(&Config::new().with_wasm_features(features));
let module = engine.compile_text("(module)")?;
assert_eq!(module.enabled_features(), features);
# Ok::<(), wasmd::Error>(())
```

Run the complete example with `cargo run -p wasmd --example feature_profile`. See the
[M13 compatibility and upgrade guide](docs/M13_ENGINE_COMPATIBILITY.md) for cache v1→v2, CLI JSON, and stable identifier upgrade rules.

## Wasm-native ecosystem direction

The next phase defines specifications before implementing product layers:

1. WASI: implement and extend standard WASI interfaces only, without a Wasmd-specific runtime ABI.
2. Wasm Native Package: portable package format, manifests, dependencies, integrity, signatures, and compatibility declarations.
3. Wasm Native Registry: package addressing, publishing, resolution, trust, mirroring, and federation protocols.
4. Wasm Native Orchestration: deployment, scheduling, scaling, upgrades, and recovery based on WASI, Package, and Registry.

WASI capabilities follow upstream standards. The other three product specifications are currently planned directions,
not stable interfaces. See the [Wasm-native ecosystem roadmap](docs/NATIVE_ECOSYSTEM_ROADMAP.md) for boundaries, dependency order, and standardization process.

## Running a WASI HTTP service

`wasmd run` runs local files and registry packages through one entry point and automatically recognizes HTTP
Components. Components receive requests and return responses through standard `wasi:http/incoming-handler@0.2.x`,
without an exchange-directory ABI. Core Preview 1 services explicitly enable the exchange-directory compatibility
profile with `-p`; ordinary Core/CLI programs retain their existing execution behavior.

```powershell
wasmd run -p 8080:8080 -v registry-data:/data liusha/registry:0.1.0 `
  --env WASMD_REGISTRY_PUBLIC_URL=http://127.0.0.1:8080 `
  --fuel 100000000000 `
  --timeout-ms 180000
```

You can also run `wasmd run liusha/registry:0.1.0`; HTTP services listen on `0.0.0.0:8080` by default.
Unqualified packages use `https://hub.wasmd.com`. Other registries require a host prefix in the package
reference or `--registry URL`. Each run first queries the manifest.
Downloaded Wasm is cached by SHA-256 under `%USERPROFILE%\.wasmd\images`; cached files are reused after digest
and size verification. Local files are also supported: `wasmd run -p 8080:8080 ./registry.wasm`.

`-p` / `--publish` accepts `[HOST_IP:]HOST_PORT:GUEST_PORT` (optionally followed by `/tcp`) and binds to
`0.0.0.0` by default, for example `-p 127.0.0.1:9090:8080`. WASI HTTP exports a request handler, and the host
port dispatches directly to it. The guest port is a mapping identifier; no container network or guest socket is
created. Only one TCP mapping is currently supported.

`-v` / `--volume` accepts `NAME:/guest/path` or `HOST_PATH:/guest/path` and may be repeated. Named volumes
are created automatically under `%USERPROFILE%\.wasmd\volumes\NAME\_data` and persist after exit. If an
HTTP service does not mount `/data`, a stable default volume is derived from its registry address and package name
(or absolute path for local files) and reused across restarts and upgrades of the same package. Explicit named
volumes simplify management and sharing data across versions. `WASMD_CONFIG` overrides the `.wasmd` root.
Use `wasmd volume create NAME`, `wasmd volume ls`, and `wasmd volume inspect NAME` to manage and inspect volumes.

Migration: replace `serve` with `run`, `--listen 127.0.0.1:8080` with `-p 127.0.0.1:8080:8080`,
and `--data D:\state` with `-v D:\state:/data`. Other HTTP options and default budgets are unchanged.

Each Component request has an independent Store, fuel, and wall-clock deadline. Request/response bodies and
headers are bounded. Outbound HTTP is disabled by default; repeat `--allow-http AUTHORITY` for exact grants.

## Local verification

```powershell
.\scripts\check-spec.ps1 -SpecRoot D:\code\spec
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
cargo test --workspace --all-features --locked
cargo run --locked -p wasmd-spec-test --bin wasmd-spec-test -- D:\code\spec\test\core target\core-conformance.md
cargo run --locked -p wasmd-cli -- validate examples\add.wat --json
cargo run --locked -p wasmd-cli -- inspect examples\add.wat --json
cargo run --locked -p wasmd-cli -- run examples\add.wat --invoke add --arg i32:19 --arg i32:23
.\scripts\benchmark.ps1
.\scripts\check-benchmark.ps1 -Baseline target\accepted-benchmark.json
.\scripts\differential.ps1
.\scripts\fuzz.ps1 -Runs 10000
.\scripts\miri.ps1
.\scripts\sanitizers.ps1
.\scripts\supply-chain.ps1
.\scripts\reproducible-build.ps1
.\scripts\check-m16-7.ps1
```

## Running Rust WASI programs

Wasmd automatically recognizes `wasi_snapshot_preview1` imports, so ordinary Rust WASI programs do not need
an explicit `--wasi` flag. Default mode forwards guest stdout/stderr directly; use `--json` for stable
machine-readable results.

```powershell
rustup target add wasm32-wasip1
rustc --target wasm32-wasip1 -O -C strip=symbols examples\hello.rs -o examples\hello.wasm
cargo build --release -p wasmd-cli
.\target\release\wasmd.exe examples\hello.wasm
```

You can also use `run` explicitly and pass guest arguments after `--`:

```powershell
wasmd run app.wasm --timeout-ms 5000 --max-memory-pages 4096 -- arg1 arg2
```

## Registry publishing and pulling

`wasmd` integrates directly with Wasm Native Registry. Login verifies the token through the Registry and stores
credentials in `%USERPROFILE%\.wasmd\config.json`. Automation can use `WASMD_CONFIG` for a separate configuration
directory and `--token-stdin` to keep tokens out of command history.

```powershell
$env:WASMD_REGISTRY_TOKEN | wasmd login --token-stdin

# Create the namespace once; requires admin or namespace:create scope
wasmd namespace create demo --description "Demo packages"

wasmd push examples\hello.wasm demo/hello:1.0.0 `
  --description "Hello from Wasmd" `
  --license Apache-2.0

wasmd pull demo/hello:1.0.0
wasmd run demo/hello:1.0.0
wasmd logout
```

Unqualified references use `https://hub.wasmd.com` for pulling, running, and publishing. Login stores
credentials per registry without changing the default. Legacy `default_registry` configuration and
`WASMD_REGISTRY_URL` no longer select a source. For other registries, specify a prefix or `--registry`;
if both are supplied, they must identify the same origin:

```powershell
wasmd push examples\hello.wasm localhost:8080/demo/hello:1.0.0
wasmd pull localhost:8080/demo/hello:1.0.0
wasmd pull demo/hello:1.0.0 --registry http://localhost:8080
wasmd run demo/hello:1.0.0 --registry http://localhost:8080
```

By default, push reads `README.md` from the root of the Git repository containing the `.wasm` file and publishes
it as the package's Markdown Overview. It also supports `readme.md`, `Readme.md`, and Git worktrees. Discovery starts
from the artifact directory, independently of the current working directory. Outside Git, it reads a README next to
the artifact. If none is found, the existing Overview is preserved. Use `--readme ./PACKAGE.md` to select another
file or `--no-readme` to preserve existing content; these options are mutually exclusive. The README must be UTF-8
and at most 64 KiB; invalid files are rejected before artifact upload. Registries supporting Overview let owners
continue editing documentation on the package page while historical version manifests and digests remain unchanged.

Push requires an immutable SemVer version. Pull without a version resolves the highest non-yanked Registry
version. Downloads first write to a temporary file in the same directory and verify both the manifest's SHA-256
and byte length. `pull` and `run` share the digest-addressed image cache under `%USERPROFILE%\.wasmd\images`;
`WASMD_CONFIG` can change the root. Repeated pulls verify and reuse cached images; corrupt entries are downloaded
again. `--force` forces a fresh download. `-o` / `--output` has been removed; image files are no longer saved
to the current directory.

See [M9](docs/M9_PUBLIC_API_AND_CLI.md) for the API and CLI, [M10](docs/M10_WASI_SANDBOX.md) for WASI security boundaries, and [M11](docs/M11_RELEASE.md) for 1.0 release evidence.
