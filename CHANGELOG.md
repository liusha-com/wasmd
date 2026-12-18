# Changelog

## 0.5.1

### Instance logs

- Use `wasmd logs` to read output from all instances listed by `wasmd ps -a`,
  including standalone runs, Compose services and daemon workloads. Select
  instances by ID, prefix, name or `project/service`. Use `--tail N` per
  instance, `--follow` for live output and `--json` for one object per line.
- New standalone runs save stdout, stderr and HTTP diagnostics. `wasmd stop`
  keeps these logs and `wasmd rm` deletes them. For Compose, `wasmd logs`
  shows the selected instance's output and `wasmd compose logs` retains
  service history across restarts.

### Release workflow

- Run workspace tests, quality checks and runtime checks in parallel.
  Share one host CLI build across four SDK and MongoDB jobs for WASI
  Preview 2 and 3. Publication still requires all checks and both signed
  Linux archives.

## 0.5.0

### Upgrade notes

- Rust builds now default to `wasm32-wasip3` (Rust 1.100+). Use
  `--target wasm32-wasip2` or set `build.target` to keep an existing P2 build.
  Check hard-coded Cargo output paths when switching targets.
- The Rust SDK crates now share the root Cargo workspace. Update local
  path dependencies to point to [`crates/wasmd-sdk`](crates/wasmd-sdk/).
  Git dependencies keep the same package names and features.
- Remove `--workers` and `--queue-capacity` from `wasmd run` commands.
  Delete `workers` and `queue_capacity` from Compose manifests and daemon
  requests. Wasmd schedules requests automatically. Set optional service
  quotas with `cpus` and `mem_limit` or the CLI flags `--cpus` and `--memory`.
- Remove `--fuel` from `wasmd run` commands and `fuel` from Compose and
  daemon requests. Command JSON no longer includes `fuel_remaining`.
  Commands and HTTP requests have no default execution timeout. Use
  `timeout_ms` or `--timeout-ms` to set one. To keep the former HTTP
  execution timeout, set `timeout_ms: 30000`.
- Rebuild portable Core and Component caches (format 3) and signed native
  caches (format 2) from the original Wasm.

### WASI Preview 3 and serving

- Run Rust Preview 3 commands and [standard HTTP handlers](examples/wasip3-http/).
  Support the optional SDK `net` feature alongside standard HTTP handlers.
  Fix filesystem metadata, directory entries and error results for Rust's
  standard library.
- Support stateful SDK HTTP handlers, the MongoDB driver and client pools
  on Preview 3. Both the SDK driver and the [standalone MongoDB example](examples/mongodb/)
  use BSON 2.13.0 for compatible WASI randomness and retain Preview 2 support.
- Serve all HTTP components through Hyper and Tokio. Remove the vendored
  tiny_http server and its separate connection scheduler.

### Runtime and embedding

- Remove instruction metering from the Rust runtime,
  interpreter and Cranelift backend. Remove `Store::set_fuel`, `clear_fuel`,
  `fuel`, `Trap::OutOfFuel`, the corresponding observer events and metrics,
  and `metering_version` from engine metadata and `inspect`. Use cancellation
  handles or epoch deadlines to interrupt untrusted guests.
- Remove the C embedding library, its SDK tools and
  Python bindings. Use the [Rust API](docs/M9_PUBLIC_API_AND_CLI.md#embedding-api)
  for in-process execution or invoke the Wasmd CLI from other languages.

### Node management

- Manage local workloads through the opt-in [node runtime API](docs/runtime-api.md).
  Node agents can create, start, inspect, stop and delete workloads and read
  their logs. Enable autostart to restore the daemon listener at boot.
- Publish immutable local Wasm versions with `wasmd module publish`, list
  them and inspect their SHA-256 digests. Use `NAME:VERSION` with `run`,
  `validate`, `inspect` and Compose, including after deleting the source file.

## 0.4.2

### CLI

- `wasmd upgrade` reports download progress, verification and installation.
  `wasmd build`, `compose build` and `compose up --build` stream Cargo output
  and show numbered steps and timings. Use `--json` to suppress progress.
- Global `wasmd ps` shows Compose services as `project/service` for use with
  `wasmd stop` and `wasmd rm`. A damaged port record no longer hides the
  project from those commands.
- `compose up -d` and `compose down` print one instance ID per line. Their
  JSON responses include an `instances` array. Foreground HTTP and Compose
  startup messages include IDs on stderr.

## 0.4.1

### Performance

- The interpreter keeps the current Wasm frame in place across consecutive
  instructions and borrows its bytecode. It still checks fuel and interrupts
  before each instruction.
- Scalar stores now write little-endian bytes without allocating a temporary
  buffer on the heap. Writes to uniquely owned linear memory go directly to
  the backing storage. Shared memory snapshots retain copy-on-write behavior.

### Tests

- Added regression coverage for all nine scalar store instructions, including
  narrow writes, NaN payloads, exact fuel costs and traps that must leave
  memory unchanged.

## 0.4.0

### Added

- Added [`wasmd build` and `wasmd compose build`](docs/build.md) to build
  selected services from `wasmd.yaml`. Use `wasmd compose up -d --build` to
  build and start a deployment in one command.
- Added the [Wasmd Rust SDK](crates/wasmd-sdk/) with `http`, `net`
  and `mongodb` features for `wasm32-wasip2` guests. Its `ClientPool` creates
  a MongoDB client on first use and shares its connections across requests
  in the same Wasm instance.
- Added WASI 0.2.3 support for Rust 1.88 commands and versioned Wasmd
  component interfaces for persistent HTTP handlers, DNS, TCP and TLS.

### Changed

- Switched Rust builds and the guest SDK to `wasm32-wasip2`. Recompile
  services for the new HTTP and networking interfaces. Existing Preview 1
  binaries still run through the Core runtime.
- Compose now checks the module digest for services with a `build` section.
  Rebuilding identical bytes keeps the running instance. A failed build
  leaves the previous deployment running.
- The Wasmd port of MongoDB Rust Driver 2.8.2 now ships as source in the
  repository. Cargo builds it directly, removing the Python preparation
  step for applications. Rebuild deployed Wasm files to update the driver.

## 0.3.1

- Fixed a WASI MongoDB 2.8.2 shutdown deadlock between topology processing
  and heartbeat monitors. [Regenerate the driver and rebuild each guest](crates/wasmd-mongodb/README.md#client-shutdown)
  to apply this fix.
- Added [`on_failure: isolate`](docs/compose.md#service-failures) for independent
  services. Failed instances retain exit details in `ps -a --json`. An explicit
  `compose up -d` retries failed services while keeping healthy peers running.
  The default remains `on_failure: stop`.
- Preserve completed jobs across detached retries and boot recovery. A failed
  update no longer overwrites exit details for services outside the update.
- Fixed a Windows race where a concurrent status read could prevent Compose
  from saving its state and stop healthy services.

### Upgrading

- Restart older Compose supervisors with the new binary before enabling
  `on_failure`. Schedule this restart carefully because `compose down`
  clears completed job records.

## 0.3.0

### Added

- Core HTTP modules can export `wasmd_http_poll` to interleave requests
  in one persistent Wasm instance. The scheduler wakes requests on TCP
  and TLS readiness and tracks fuel and deadlines per request.
- Added `export_async!` to the Rust HTTP SDK and an optional `async-http`
  build of the MongoDB example that shares a client across requests.

### Changed

- Run `wasmd compose up -d` again to apply changes to `wasmd.yaml`,
  `.env` or service environment files. Wasmd recreates affected services,
  keeps unchanged instances and named volumes, and refreshes the boot list.
  If startup fails, it tries to restore the previous configuration.
- Async HTTP services default to one persistent worker. Existing
  `wasmd_http_handle` handlers keep their per-worker execution model.

### Upgrading

- For projects running under an older supervisor, run `wasmd compose down`
  once before starting them with 0.3.0.

## 0.2.4

### Added

- Added `wasmd autostart` to restore detached HTTP services and Compose
  projects at boot on Linux and Windows. Explicitly stopped services stay
  stopped. External boot managers can invoke `wasmd autostart restore`.
- Added optional per-service CPU and memory limits through Compose
  `cpus` and `mem_limit` or `wasmd run --cpus` and `--memory`.

### Changed

- HTTP workers now grow on demand and retire after idle periods, keeping
  one worker warm. The default queue has no length limit. Set `workers`
  and `queue_capacity` independently or use `1` and `16` for the previous
  defaults.
- HTTP services now use the runtime's standard linear memory limit unless
  `--max-memory-pages` is set.

## 0.2.3

### Security

- Updated Hickory Resolver, Net and Proto to 0.26.4 to address
  [RUSTSEC-2026-0514](https://rustsec.org/advisories/RUSTSEC-2026-0514.html).
  MongoDB SRV and TXT discovery propagates resolver failures and treats only
  NODATA and NXDOMAIN as empty answers. The DNSSEC feature remains disabled.
- Building the host workspace now requires Rust 1.88 or later.

## 0.2.2

### Fixed

- Fixed an intermittent failure in the WASI Preview 3 TCP test. The guest
  now waits asynchronously for the peer's reply and handles end-of-stream
  whether it arrives immediately or after the final byte.

## 0.2.1

### Core 3.0 compatibility

- Updated the official Core test suite to `WebAssembly/spec@c92c47a` and
  checked all 260 files on the interpreter and Cranelift hybrid backend.
- Fixed reference subtyping and casts, GC constant expressions, cross-module
  type identity, vector array initialization, array trap precedence, null
  tail calls and checked-build overflow in relaxed SIMD dot products.
- Corrected WAT type abbreviations, supertype lists, tag import order and
  Unicode escapes. The WAST runner now verifies trap categories and checks
  linking separately from execution.

### Added

- Added `--lifecycle persistent` for Core HTTP workers, Rust async request
  and response bindings, and Compose settings for `lifecycle`, `workers` and
  `queue_capacity`. Each persistent worker keeps its own instance and drops
  it on traps, invalid responses or resource-limit failures during execution.
- Packaged the Wasmd port of MongoDB Rust Driver 2.8.2 as a reusable path
  dependency with zlib support. Added a jobs API and a loopback benchmark
  covering concurrent HTTP, TLS, authentication, pool reuse and compression.
- Compose services accept `allow_tcp`, `allow_tls`, `allow_dns` and `tls_ca`.
  Relative CA paths resolve from the directory containing the manifest.
- Added endpoint-scoped TCP, TLS and DNS grants, async network imports and
  `wasmd run --async`. WASI 0.2 and 0.3 components can use outbound TCP
  and address lookup. Core guests can use `wasmd_net_v1` with WASI descriptors.
- Added Rust guest bindings and a buildable WASI port of the MongoDB Rust
  driver with a loopback integration test for TCP, TLS and SCRAM-SHA-256.

## 0.2.0

### Added

- Unified command and HTTP options under `wasmd run`. Both modes accept volume
  and environment grants, fuel, time and memory limits, and `--json`. WASI HTTP
  components are detected automatically. `-p` also serves legacy Core HTTP
  modules, and `--invoke` selects command execution. Existing HTTP tuning flags
  are available in `wasmd run --help-all`.
- Added `wasmd ps` to list running standalone instances and Compose services
  across projects sharing a Wasmd configuration directory. `--all` includes
  exited runs and retained service records, `--quiet` prints IDs, and `--json`
  returns an `instances` array. `wasmd compose ps` uses the same columns and
  flags within one project. Its JSON output now uses `instances` in place of
  the `services` and `ports` maps. Both commands omit the project field.
- Added `wasmd stop` and `wasmd rm` for individual standalone runs and Compose
  services. Both accept multiple targets and `--json` and preserve volumes.
  Stopped instances remain in `wasmd ps -a`. Use `wasmd rm --force` to stop and
  remove running instances.
- The Compose echo example now serves a browser page at <http://localhost:8080/>.
  Its same-origin `POST /echo` requests go through the gateway to `catalog:8137`.
  Only those requests add records to the history volume.
- Added `wasmd compose` for projects described by `wasmd.yaml`, including
  foreground and detached startup, live logs, service status, configuration
  validation, startup dependencies, persistent volumes and WASI HTTP networks.
  `wasmd compose down --remove` permanently deletes unused volumes the project
  created and owns. Plain `wasmd compose down` preserves volume data.
  `compose ps` lists running services by default. `compose ps --all` includes
  stopped and exited services until either form
  of `compose down` clears their records. Logs remain available through `compose logs`.
  Each service can use a public GitHub Release asset or a local Wasm file.
  This replaces built-in Registry login, logout, namespace, push and pull.
- Added `wasmd volume prune` to preview or remove unused volumes with names
  matching `run-[0-9a-f]{24}` across projects. `--all` includes all unused named volumes.
  `wasmd volume rm` removes specific unused volumes by name.
- Added the WASI 0.3.2 and 0.3.3 command and HTTP service contracts alongside earlier
  0.3 hosts. WASI 0.3.3 supports cooperative thread switching, two thread-local context
  slots and the experimental HTTP filter world through an opt-in Rust embedding API.

### Changed

- Release jobs and developer checks now run in Bash on Linux and WSL. See
  the [script guide](scripts/README.md) for prerequisites and examples.
- GitHub Releases provide two static Linux CLI archives for amd64 and arm64.
  The installer and `wasmd upgrade` use the same archives on glibc and musl
  systems. Users of the 0.1.1 GNU build can migrate by running the Linux
  installer again.
- Both Linux builds now check the final archive through an isolated install
  and exercise Core conformance, the CLI, HTTP, Compose and volume retention
  before signing.

### Fixed

- Scalar and SIMD rounding now produce arithmetic NaNs even on systems whose
  math library returns signaling NaNs unchanged.
- Protect volumes in bind-mounted directories from removal even when the
  volume directory is first created after the service starts.
- Validate the Core HTTP entry point before listening, avoid creating a volume
  on a failed bind and enforce response size limits during file reads.
  Internal error details go to server logs instead of HTTP clients.
- Reject malformed or duplicate checksum entries during installation.
- Updated the locked versions of `quinn-proto`, `quinn-udp`, `rustix` and
  `tokio` and refreshed the dependency inventory.

## Earlier development milestones

### Added

- Added M20.5 opt-in `serve` lifecycle policies, shared Core/Component instance admission with
  request-local host bindings, bounded snapshot metadata/payload, and pooled COW detachment.
  Added bounded request workers/queue, capacity 503 errors, initialization-through-handler
  cancellation deadlines, JSON lifecycle counters, real HTTP isolation/overload tests and
  cold/warm/concurrency/tail-latency benchmarks. Vendored the locked tiny_http 0.12.0 library
  with a tested connection-worker scheduling fix for bursty keep-alive traffic.
  Cross-platform CI gates are configured; remote release acceptance remains pending.
- Made the HTTP fix an explicit, exactly pinned `wasmd-tiny-http 0.12.0-wasmd.1` dependency,
  replacing the workspace-only Cargo patch. Added a dependency/package inventory regression
  gate and bundled the fork licenses/notice in binary release archives. No registry publication
  is performed; the maintained dependency must be published before a crates.io CLI release.
- Added M20.4 process-local initialization snapshots with explicit eligibility and payload limits,
  retained plan/backend identity, fresh resource identities, function-reference rebinding and
  checked whole-buffer memory copy-on-write. Restore preserves independent globals, tables and
  segment-drop state. Imports, starts and GC-allocating initializers are rejected before capture.
  Added isolation, corruption-shape, interruption, GC-root, concurrency and native lifetime tests.
- Completed M20.3 with explicit, independently bounded reuse caches for linear-memory, table and
  interpreter locals/operand allocations, plus GC payload buffers and empty Store tracking arenas. Allocations return
  only after their last safe owner disappears; bytes are zeroed and reference-bearing vectors are
  cleared before caching. Added fresh pooled Stores, cancellation/failure cleanup, cache telemetry,
  deterministic trimming, cross-request isolation and concurrent churn tests. Live instances and
  GC objects are never reset or reused; snapshot restore remains M20.4.
- Added M20.2 bounded Core admission pools and leases with atomic count/logical memory-table
  capacity limits, nonblocking rejection and lifecycle metrics. Reservations follow defined
  resource handles, cloned instances, continuations and retained failures, not lease wrappers;
  initialization and host callbacks run outside the accounting lock. No live-instance reset,
  allocation reuse, imported-capability cloning or process-RSS limit is implied.
- Added M20.1 Core pre-instantiation: reusable `InstancePre` plans freeze resolved/type-checked
  imports and canonical function metadata, retain compiled code and direct Wasm function providers,
  and create fresh defined state on each Store without repeating namespace lookup. Initialization,
  start effects, fuel and resource-policy checks remain per instance. Added isolation/lifetime/
  concurrency regressions and a 64-import prelink benchmark. This does not implement live-instance
  pooling, snapshots or automatic cloning of imported host state.
- Added M19.5 release gates: seeded interpreter/JIT/signed-cache differential tests check every
  fuel boundary and hybrid state/trap behavior; system-linked AOT objects execute 256 reference
  vectors. The Core harness now explicitly selects the backend and reports static compilation
  coverage. Both complete Core runs pass 65,294 directives locally on Windows x86_64. Added an
  explicit release-only compile/load/cold-engine/steady-state benchmark and a five-platform native
  CI matrix. Remote platform results remain pending; this does not declare M19 release closure.
- Completed M19.4 with generated per-instruction fuel/epoch/cancellation/yield checkpoints and
  Ed25519-signed Core native-code caches. Loading authenticates a caller-trusted compiler key,
  bounds payload allocation, and checks source/IR/code digests, target/CPU/settings and version
  identity before mapping executable code. Cached functions load without code generation; hybrid
  kernels initialize once per Engine. Trust is an explicit unsafe embedding capability, not a
  key supplied by the artifact. Executable allocations now have RAII cleanup, including failed
  compilations. Cranelift compatibility advances to version 3; default execution and existing
  source caches stay separate. Aggregate Component native caches remain unsupported.
- Completed M19.3's hybrid runtime bridge: Engine-shared native i32/i64 arithmetic kernels execute
  inside retained Core continuations alongside calls, host imports, memory/table/global state,
  GC roots and precise traps. Each native instruction follows the normal fuel/interrupt/yield
  checkpoint. Components precompile and share embedded Core modules, including nested components
  and Canonical ABI boundaries. Coverage distinguishes whole-native, hybrid and interpreter-only
  functions and reports native instruction sites. Whole-function JIT now respects stack/fuel
  limits and is bounded to 32 instructions; Cranelift compatibility advances to version 2.
- Completed M19.2 with validated Wasm-to-Cranelift lowering for pure straight-line `i32`/`i64`
  functions, an opt-in `ExecutionBackend::Cranelift`, explicit per-function compact-interpreter
  fallback, and truthful `Module::backend_coverage()` reporting. Native calls preserve integer bit
  patterns and exact fuel cost, contain panics, check interrupts at entry, and defer to the
  interpreter when cooperative yielding is configured. Cranelift-configured component compilation
  is rejected until the M19.3 semantic bridge exists.
- Started M19.1 with an optional, isolated `wasmd-cranelift` crate pinned to Cranelift 0.116.1.
  It validates a minimal native expression IR, executes real JIT code, emits PIC AOT objects with
  target/version/SHA-256 identity, and confines native function-pointer invocation to one documented
  unsafe boundary. Default Wasmd execution remains the portable interpreter until later M19 gates.
- Completed M18 with validation-time lowering to a portable compact interpreter IR, eight-byte
  dispatch cells, flat pre-resolved control ranges/block arities/catch metadata, shared immutable
  prepared modules and clone-free instruction dispatch. Added randomized AST/IR value, trap and
  fuel differential tests plus long-basic-block throughput measurement. Interpreter cache
  compatibility advances to backend version 2.
- Completed M17.9 production and performance closure with bounded asynchronous executor
  admission, deterministic overload traps that return Store ownership, lock-free queue/worker/
  outcome metrics, panic/cancellation accounting, concurrent saturation stress coverage and an
  asynchronous dispatch benchmark. The benchmark tooling now supports Windows PowerShell 5 and
  includes a same-host baseline regression gate.
- Completed M17.8: explicit async conformance profile/filter, bounded
  invocation and instantiation deadlines, diagnostic-aware async trap assertions,
  native task returns, cooperative stackless subtask continuations, STARTING/STARTED/RETURNED
  events, deferred argument lifting, backpressure admission, cancellation before start,
  callback cancellation, and shared structural future/stream type identities.
  Async handles now fit callback's 28-bit payload. Subtask resolution delivery is
  one-shot; traps clean up their reservations and waitable memberships, with bounded
  table allocation and scheduler recursion. Waitable sets cannot be dropped while nonempty
  or waited upon, and joined future/stream endpoints cannot cross a lifting boundary.
  The built-in WASI host profile intentionally grants no network capability; socket/DNS entry
  points return typed `access-denied`. Resource-bearing async payloads and bounded CLI/filesystem
  streams are implemented below.
- Synchronous canonical lowers targeting native async callbacks now resume the caller on
  task resolution rather than waiting for callback EXIT, with sibling callback progress
  and pending-call cleanup on traps/interruption. Canonical streams implement asymmetric
  zero-length readiness, accumulated partial-copy events, buffer reclamation on delivery,
  busy/done endpoint checks, and progress-preserving cancellation/drop notifications.
- Replaced recursive Core calls/control execution at the public invocation boundary with
  explicit resumable frames, preserving branches, tail calls and exception handlers.
  Added single-use Store-bound `CoreContinuation` and once-created resumable host operations;
  suspended frames retain locals and budgets without replay, Store cloning or native fibers.
  Native subtasks now include stackful lifts and async-typed synchronous lifts, with retained
  exclusive admission across nonempty callback/synchronous stacks. Synchronous future/stream
  copies suspend, reclaim on unwind, and prevent simultaneous synchronous/async waiting.
  Guest endpoint/set/subtask indices share a component-local space, with ownership removal on
  endpoint lifting, done/busy transfer guards and numeric-only intra-component rendezvous.
  Copy buffers are eagerly range/alignment checked and bounded by the canonical element limit.
  The locked normative-prose acceptance policy and exact dispute ledger are in the M17 document.
- Added cooperative guest threads with retained Core frames, per-thread contexts, ready-before-I/O
  scheduling and a rotating queue; shared task return/cancellation outcomes; instance poisoning
  after guest traps; closed wait-graph deadlock detection; and post-return admission guards.
- Unified resource/endpoint/set/subtask guest handles with LIFO reuse. Added ResourceUniverse-backed
  nominal async identities, imported/outer type substitution, lazy resource transfer at copy time,
  scoped loans across nested tasks and post-return, and borrowed-handle drop without an owned destructor.
  Pending future completion events retain the busy/drop guard until event delivery or cancellation.
  Composite resource moves are transactional and roll back table, transfer-token and guest-index
  state when a later nested move fails.
- Added WASI 0.3 stdio and filesystem canonical streams/completion futures: persistent multi-batch
  output consumers, bounded input/file/directory snapshots, permission checks, truncation errors and
  retained file descriptors. Input remains snapshot-based; append is serialized per descriptor, not
  use a dedicated OS append handle. Socket constructors and DNS return typed access-denied errors; no TCP/UDP
  capability is granted. Updated the versioned inventory without claiming network support.
- Completed the pinned synchronous Component profile (1,118 directives, no deferred cases).
  The unmodified async profile has 259 passed, 0 failed and 55 exact normative-prose disputes.
  Disputes are reported separately, are never passes/skips, and match file, line and observed
  behavior against the approved revision-pinned compatibility ledger.
- Completed M17.7 with ratified `wasi:http@0.3.0` types/client/handler interfaces,
  canonical stream request and response bodies, ready transmission/trailer futures, bounded
  outgoing transport, incoming service hosting, automatic `wasmd serve` discovery, and shared
  host/component async endpoint tables.
- Completed M17.6 with a dedicated ratified WASI 0.3 host crate, pinned interface inventory,
  CLI environment/exit, system and monotonic clocks, async timer waits, random and filesystem
  capability surfaces, command discovery, and an independent `--wasi-03` CLI mode.
- Completed M17.5 with all canonical `stream<T>` and waitable-set intrinsics, bounded
  generational endpoints, typed batch rendezvous, packed progress/backpressure, cancellation,
  drop notification, event joins, non-blocking poll and cancellation-aware blocking wait.
- Completed M17.4 with all canonical `future<T>` intrinsics, bounded generational endpoint
  handles, typed single-value rendezvous, dynamic memory/realloc payload transfer, completion
  events, cancellation/drop lifecycle enforcement and stale-handle rejection.
- Completed M17.3 with asynchronous Component export calls, typed Store-returning outcomes,
  pre-scheduling reentry exclusion, automatic post-return and RAII cleanup for cancellation,
  Core/post-return traps, host panics and dynamic resource scopes.
- Completed M17.2 with typed asynchronous Core host functions and linker imports, owned
  arguments/Caller state, Waker-driven suspension and frame resumption, cancellation/epoch
  wake-up, result validation and an explicit `AsyncRequired` synchronous boundary.
- Started M17.1 with a runtime-neutral asynchronous Store executor, a fixed worker pool,
  ownership-safe Store return, cooperative interpreter yields, explicit cancellation,
  cancel-on-drop and worker panic containment. Existing synchronous execution remains unchanged.
- Completed M16.7 with a machine-readable WASI 0.2 interface inventory, hostile
  incoming-handler/cancellation fixtures, authority and header-injection regressions,
  consistent Core/Component HTTP limits, pinned Component Model CI and release gates.
- Release archives now carry the WASI contract beside the SPDX SBOM, and reproducibility
  checks cover both metadata artifacts as well as the Wasmd executable.
- Completed M16.6 by running the complete Registry UI and API as a stable Rust
  `wasm32-wasip2` component exporting `wasi:http/incoming-handler@0.2.4`, with no
  Preview 1 exchange-directory dependency.
- Added WASI 0.2.4 host aliases needed by Rust 1.85 components and a deny-by-default
  `wasi:sockets` type surface for the proxy world; TCP/UDP operations receive no authority.
- Added the WASI 0.2.9 support-library imports emitted by Rust 1.85's `wasm32-wasip2`
  standard library, including Registry's I/O, CLI, filesystem and random interfaces.
- Accepted deferred type-only outer aliases emitted by Rust's flattened component metadata
  while preserving strict runtime alias resolution.
- Completed M16.5 with stable WASI HTTP fields, request/response/body, options, future,
  error and out-parameter resources for 0.2.0/0.2.12; synchronous outgoing-handler
  transport; and standard proxy incoming-handler hosting in `wasmd serve`.
- Added deny-by-default outgoing HTTP authority grants, bounded headers/bodies,
  per-request fuel/deadlines, duplicate-header preservation and automatic Core/Component
  service detection while retaining the legacy Preview 1 service profile for migration.
- Completed M16.4 command execution with automatic `wasi:cli/run` interface discovery,
  payload-free run-result process semantics, typed `exit`/`exit-with-code` propagation
  through lowered host calls, and stdout/stderr forwarding before process termination.
- Added a minimal standard WASI 0.2 command component example that runs without explicit
  `--wasi-02` or `--invoke` switches.
- Completed M16.3 with capability-based WASI 0.2 filesystem preopens and descriptors,
  bounded file streams and offset I/O, directory/path/metadata/timestamp operations,
  explicit wall and monotonic clocks, timer pollables, deterministic clock replay and
  component CLI `--dir` support.
- Extended host result-resource construction to find owned resources nested in standard
  Component Model results, tuples, records and lists.
- Completed M16.2 with standard `wasi:io/error`, `wasi:io/poll` and `wasi:io/streams`
  host resources, explicit in-memory stdio capabilities, bounded write permits, blocking and
  non-blocking operations, splice, poll subscriptions, terminal projections and CLI capture.
- Added transferable host payloads to Component Model resource objects so imported host
  resources preserve nominal ownership and release their payload on guest handle drop.
- Started M16.1 with typed host functions on imported component instances, a
  deny-by-default WASI 0.2 context, stable CLI environment/exit and random interfaces,
  deterministic insecure-random replay, secure-random omission, bounded allocation and
  `wasmd run --wasi-02` component execution.

- Closed M15.7 synchronous Component Model conformance: cross-component resource
  ownership/borrowing, nominal equality and generativity, destructor provenance,
  imported-instance type aliases, outer defined-type projections, kebab-name and
  maximum-value-size validation. The locked profile passes 1,043/1,043 directives;
  389 async/GC directives are explicitly deferred to M17 with no hidden skips.

- Completed the M15.6 composition infrastructure with nested component/instance
  instantiation, lexical outer captures, executable instance aliases, WIT world binding,
  type-separated component cache artifacts, Component Model CLI conformance tooling and
  hostile-input/aggregate-limit regression coverage.
- Hardened synchronous Canonical ABI memory access with mandatory indirect/string
  alignment checks, zero-length realloc-result bounds checks and spec-shaped per-instance
  guest resource-handle allocation.

- Added the M15.1 Component Model foundation: independent component syntax and
  bounds-checked binary crates, recursive component/Core-module decoding,
  configurable limits, a public `Engine::compile_component` API, and structural
  component support in CLI `validate` and `inspect`.
- Added M15.2 Component Model semantic validation with kind-specific index spaces,
  resource identity/subtyping, aliases, instances, canonical definitions and starts;
  `Component` now exposes owned typed imports/exports and CLI inspection reports typed
  interface metadata and definition counts.
- Added M15.3 WIT package resolution with versioned packages, interfaces, worlds,
  `use`/`include`, local `deps/`, deterministic dependency graphs, a shared owned type
  arena, typed function signatures, resource limits, stable diagnostics, Engine APIs,
  and CLI validation/inspection for `.wit` files and package directories.
- Added M15.4 Canonical ABI planning with memory32/memory64 size, alignment and offsets,
  deterministic flattening and variant joins, indirect parameter/result signatures,
  string-encoding and memory/realloc/post-return requirements, typed host values, Engine
  configuration, and CLI layout/call-plan inspection.
- Added M15.5 synchronous Component Model execution with ordered Core instance wiring,
  component host imports, canonical lift/lower trampolines, flat and indirect memory
  transfer, UTF encodings, realloc, generational resource handles, scoped borrows,
  destructors, enforced post-return state, and direct `wasmd run` component invocation.
- Added `wasmd serve` for hosting standard WASI command services over HTTP with
  bounded request exchange/data preopens, fuel, deadline, and body limits.
- Added `login`, `logout`, `push`, and `pull` commands for the Wasm Native
  Registry, including credential lookup, SemVer references, streaming transfer,
  and SHA-256/size verification.
- Added `namespace create` and `namespace inspect`; missing-namespace push
  errors now include an actionable recovery command.
- Added Wasmtime-style direct module execution and automatic WASI detection.
- Guest stdout/stderr are streamed as normal CLI output; `--json` preserves the
  stable automation envelope.
- Added natural trailing guest arguments and wall-clock execution deadlines.
- Added CLI limits for memory pages, table elements, call depth, value stack,
  and live GC objects.
- Added a compiled Rust WASI Hello World example.
- Added explicit `WasmFeature`/`WasmFeatures` profiles with stable IDs and
  names for all 14 proposals in the locked Core 3.0 baseline.
- Added stable interpreter backend metadata and deterministic metering identity
  across `Config`, `Engine`, `Module`, cache metadata, and CLI inspection.
- Added module required-feature analysis, per-feature executable fixtures, and
  `inspect --json` capability metadata.
- Added per-descriptor WASI Preview 1 base/inheriting rights and
  `fd_fdstat_set_rights` with irreversible rights attenuation.
- Added public `WasiDirPerms`/`WasiFilePerms`, a read-only preopen helper, and
  explicit per-preopen directory/file permission configuration.
- Added capability-directory-backed WASI preopens and child descriptors using
  `cap-std`, including host-directory replacement and symlink escape regressions.
- Completed the WASI Preview 1 descriptor surface with positional I/O,
  allocation, data sync, mutable fd flags, file size/time mutation, directory
  iteration, and descriptor renumbering.
- Completed the WASI Preview 1 path surface with capability-relative hard links,
  symbolic links, readlink, path timestamps, and follow/nofollow lookup flags.
- Added complete WASI Preview 1 clock/fd `poll_oneoff` event handling and
  sandbox-safe `proc_raise` through the public `Trap::ProcessSignal` variant.
- Added a Python-free official WASI Preview 1 conformance runner, locked upstream
  revision script, isolated test roots, host-limit classification, and per-import
  executable evidence matrix exposed through `wasmd test-wasi`.
- Completed all four WASI Preview 1 socket imports with explicit host-injected TCP
  listener/stream capabilities, fine-grained socket rights, fd limits, and loopback
  conformance tests; the default context still grants no network access.

### Changed

- Upgraded the portable validated-module cache to format v2, binding entries to
  the exact feature profile, backend ID/version, and metering version. Format v1
  entries must be regenerated from original Wasm.
- Changed human-readable `inspect` output to a concise capability and resource
  summary; its JSON form remains the stable automation interface.
- WASI filesystem calls now report exact descriptor rights and reject operations
  outside those rights with Preview 1 `ENOTCAPABLE` instead of exposing an
  all-rights descriptor facade.
- WASI context construction now rejects noncanonical, duplicate, overlapping,
  overlong, and descriptor-limit-exceeding guest preopen configurations.
- WASI path operations now execute relative to opened directory handles instead
  of canonicalizing and later reopening ambient host paths.
- WASI standard streams now participate in the descriptor table, so close,
  fdstat, rights attenuation, and renumbering use the same lifecycle semantics
  as file and directory descriptors.
- WASI path filestat now reports symlinks distinctly and validates lookup flags;
  symlink contents may be inspected without granting permission to escape the
  preopened directory capability.
- WASI clock polling is bounded by the configurable `max_poll_duration`; process
  and thread CPU clocks report portable `NOTSUP` instead of fabricating wall time.
- Hardened Preview 1 interoperability semantics for relative dot paths, directory
  rights/cookies/inodes, allocation and truncation, filestat timestamps, descriptor
  close/renumber/zero-length I/O, process exit status, and Windows errno mapping.
- Raised the explicit WASI service decoder nesting ceiling so Wasmd can host
  production Rust guests that embed Component/WIT tooling while retaining a
  bounded decoder stack policy.
- Removed the planned private runtime ABI; future host capabilities track
  versioned WASI and `wasi:http` standards only.
- Renamed the project, crates, CLI, cache identifiers and release artifacts from WasmFly to Wasmd; the project homepage is now `https://wasmd.com`.
- Replaced the platform-specific product roadmap with standard WASI, Wasm Native Package, Wasm Native Registry and Wasm Native Orchestration tracks.

### Removed

- Removed the Kubernetes-oriented HTTP server, Helm chart, Deployment/Job manifests, kind E2E, OCI runtime image and Pod resource mapping.

## 1.0.0 - 2026-08-25

### Added

- Complete WebAssembly Core 3.0 decoder, validator, interpreter, WAT frontend and WAST harness.
- Stable embedding API and CLI, capability-oriented WASI Preview 1, portable validated module cache.
- Performance harness, five libFuzzer targets, three-runtime differential tests, Miri/ASan and dependency policy gates.
- SPDX 2.3 SBOM, reproducible release archive and Linux/macOS/Windows release workflows.

### Security

- Core crates forbid unsafe Rust; untrusted modules pass bounded decoding and validation before execution.
- Fuel, epoch, stack, memory, table, GC and instance limits remain enforced on optimized interpreter paths.

All notable changes follow [Keep a Changelog](https://keepachangelog.com/) and semantic versioning.
