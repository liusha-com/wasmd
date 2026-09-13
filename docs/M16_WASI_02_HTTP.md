# M16 WASI 0.2 and `wasi:http`

M16 adds the stable WASI 0.2 component interfaces above Wasmd's Component Model runtime.
It does not translate WASI 0.2 to `wasi_snapshot_preview1`, and it does not introduce a
Wasmd-private component ABI. The implementation locks the official WASI 0.2.12 package
set while accepting the original 0.2.0 interface names where their signatures remain
compatible.

## Sub-milestones

1. `[x]` **M16.1 component-host foundation**
   - imported-instance host functions in `ComponentLinker` with instance-local WIT types;
   - deny-by-default `Wasi02Ctx` and explicit arguments, environment and initial cwd;
   - `wasi:cli/environment`, `wasi:cli/exit`, `wasi:random/random`,
     `wasi:random/insecure` and `wasi:random/insecure-seed`;
   - deterministic insecure randomness, secure-random omission and bounded requests;
   - `wasmd run COMPONENT --wasi-02` with process-level component integration tests.
2. `[x]` **M16.2 `wasi:io` resources**
   - error, pollable, input-stream and output-stream resource tables;
   - blocking and non-blocking stream operations, splice and explicit drop semantics;
   - stdin/stdout/stderr and terminal capability projections.
3. `[x]` **M16.3 filesystem, clocks and complete random**
   - descriptor/preopen resources with the existing capability-directory security model;
   - monotonic/wall clock, timezone-free datetime and poll subscriptions;
   - stable 0.2.12 filesystem and random conformance fixtures.
4. `[x]` **M16.4 `wasi:cli/command`**
   - the complete command world, `run` result and process-exit mapping;
   - CLI auto-detection and component stdout/stderr streaming.
5. `[x]` **M16.5 standard `wasi:http`**
   - fields, request, response, body and future resource types;
   - outgoing-handler plus `wasi:http/proxy` incoming-handler hosting;
   - request/body/deadline limits with no exchange-directory ABI.
6. `[x]` **M16.6 Registry component migration**
   - migrate `registry.wasm` to the standard proxy world;
   - preserve the existing UI and registry API through standard HTTP resources.
7. `[x]` **M16.7 conformance and production closure**
   - locked WIT/API inventory and positive/negative interoperability fixtures;
   - hostile resource, capability, cancellation and HTTP limit tests;
   - documentation, CLI stability, dependency policy and release artifacts.

## Security boundary

`Wasi02Ctx::builder()` starts empty. It never inherits host arguments, environment,
working directory, filesystem, clocks, streams, network or randomness by implication.
Secure random imports are not registered in deterministic mode, matching the stable WIT
contract instead of returning predictable bytes through a security-sensitive interface.
Every random byte request is bounded before host allocation.

The following milestones extend this same authority model with typed resources. A guest
resource handle is not itself authority: it must refer to a live entry created by an
explicitly configured host capability, and ownership/borrow rules remain enforced by the
M15.7 Component Model resource runtime.

## M16.1 embedding API

```rust
use std::sync::Arc;
use wasmd::{ComponentLinker, Engine};
use wasmd_wasi_02::{Wasi02Ctx, add_to_linker};

let engine = Engine::default();
let context = Arc::new(
    Wasi02Ctx::builder()
        .argument("app.wasm")
        .environment("MODE", "production")
        .initial_cwd("/workspace")
        .build()?,
);
let mut linker = ComponentLinker::new();
add_to_linker(&mut linker, &context);
# let _ = engine;
# Ok::<(), Box<dyn std::error::Error>>(())
```

CLI:

```powershell
wasmd run app.component.wasm --wasi-02 --wasi-arg serve --env MODE=production
```

M16.3 extends the same command with component-native preopens:

```powershell
wasmd run app.component.wasm --wasi-02 --dir /workspace=D:\data
```

## M16.2 I/O capabilities

The context keeps stdio deny-by-default for embedders. Each stream is granted explicitly,
bounded before allocation, and represented by a Component Model owned resource:

```rust
let context = Arc::new(
    Wasi02Ctx::builder()
        .stdin_bytes(b"request body".to_vec())
        .capture_stdout()
        .capture_stderr()
        .max_stream_bytes(16 * 1024 * 1024)
        .write_permit(64 * 1024)
        .build()?,
);
```

M16.2 implements the 0.2.12 `wasi:io/error`, `wasi:io/poll` and
`wasi:io/streams` function inventory, including non-blocking and blocking reads, skips,
writes, flushes, zero writes, splice and subscriptions. In-memory streams are immediately
ready; a poll operation traps instead of spinning if no configured source can make
progress. `check-write` creates a single-use bounded permit, and blocking writes retain the
standard 4,096-byte limit.

`wasi:cli/stdin`, `stdout` and `stderr` are registered only when their capabilities exist.
Terminal resource types are linkable, while terminal projections return `none` because the
M16.2 in-memory streams do not claim to be terminals. The CLI explicitly grants empty stdin
and captured stdout/stderr for `--wasi-02`, then streams the captured text through its normal
human/JSON output paths.

Host resources carry type-erased, thread-safe payloads inside the runtime resource object.
They retain nominal identity during cross-instance transfer and release the payload when the
owned guest handle is dropped. This shared mechanism is the resource base for M16.3
filesystem descriptors and M16.5 HTTP bodies.

## M16.3 filesystem and clock capabilities

Filesystem access remains deny-by-default. Embedders grant writable or read-only host
directories at normalized absolute guest paths; duplicate and overlapping guest mounts are
rejected. Descriptors retain attenuated read, write and directory-mutation authority, and all
guest paths are resolved by `cap-std` beneath the selected directory handle:

```rust
let context = Arc::new(
    Wasi02Ctx::builder()
        .preopened_dir_read_only("./assets", "/assets")
        .preopened_dir("./state", "/state")
        .wall_clock()
        .monotonic_clock()
        .build()?,
);
```

The 0.2.12 `wasi:filesystem/preopens` and `wasi:filesystem/types` synchronous inventories
cover descriptor streams, offset I/O, stat and metadata hashes, directory iteration, path
open/link/rename/create/remove operations, timestamps, synchronization and stable filesystem
error codes. File-backed output streams share the M16.2 poll/stream implementation. Resource
payload discovery also handles owned descriptors nested in results, tuples, records and lists,
as required by standard preopen and `open-at` signatures.

Wall and monotonic clocks are separate explicit capabilities. Monotonic timer subscriptions
produce standard `wasi:io/poll` pollables; deterministic mode fixes both clocks at the supplied
nanosecond value and never silently substitutes deterministic bytes for secure randomness.

## M16.4 command execution

Wasmd recognizes the standard `wasi:cli/run@0.2.0` and `@0.2.12` exported interface
instances. When no explicit `--invoke` is supplied, the CLI enables the WASI 0.2 host,
selects the nested `run` function and invokes it as a command:

```powershell
wasmd run app.component.wasm -- arg-one arg-two
```

The payload-free `run() -> result` contract is interpreted as a process contract rather
than printed as an application value: `ok` exits successfully and `error` exits with status
1. `wasi:cli/exit.exit` maps `ok`/`error` to status 0/1, while the 0.2.12
`exit-with-code` operation preserves its exact `u8` status. Process-exit signals now remain
typed while crossing a lowered Component Model host function and Core guest call, so they
cannot be mistaken for host traps.

Captured component stdout and stderr use the same human and JSON paths as Core WASI.
For a non-zero command exit, the human CLI forwards both captured streams before returning
the requested process status and does not emit a runtime diagnostic. Supplying `--invoke`
continues to select a normal root component function explicitly. See
`examples/component/wasi02-command.wat` for a minimal command component.

## M16.5 standard HTTP

The WASI 0.2 linker registers the stable `wasi:http/types` inventory under the
0.2.0, 0.2.4, 0.2.9 and 0.2.12 interface names: fields, incoming/outgoing requests and responses,
incoming/outgoing bodies, request options, response out-parameters, future responses and
trailers, and HTTP error-code projection. Poll subscriptions for synchronously completed
HTTP work are deterministic-ready and reuse the standard `wasi:io/poll` resource.

Outgoing HTTP is deny-by-default. Embedders grant all HTTP(S) destinations explicitly with
`allow_http()`, or grant exact case-insensitive authorities with repeatable
`allow_http_to(authority)` calls. Only HTTP and HTTPS schemes are accepted. URI, method and
header syntax is validated before transport; request/response headers and bodies are bounded,
and the request option or context deadline is enforced by the blocking transport.

`wasmd serve` detects components and invokes the exported
`wasi:http/incoming-handler@0.2.0`, `@0.2.4`, `@0.2.9` or `@0.2.12` resource function. The host injects owned
incoming-request and response-outparam resources, then converts the component's standard
outgoing-response resource back to HTTP without a private envelope or exchange directory.
Each request receives a fresh Store, component instance, fuel budget and epoch deadline.
The CLI grants no outgoing network by default; repeat `--allow-http AUTHORITY` to grant exact
destinations. `--max-header-bytes` and `--max-body-bytes` bound both directions.

```powershell
wasmd serve app.component.wasm `
  --listen 127.0.0.1:8080 `
  --data D:\service-data `
  --fuel 100000000 `
  --timeout-ms 30000 `
  --allow-http api.example.com:443
```

The Preview 1 exchange-directory service path remains available only when the input is a
Core module. This is a migration bridge for the Registry and is not the component HTTP ABI.
M16.6 removes the Registry's dependency on that bridge by rebuilding it for the proxy world.

## M16.6 Registry component migration

Registry now builds directly for `wasm32-wasip2` and exports
`wasi:http/incoming-handler@0.2.4`. Its existing browser UI, OpenAPI document, package API,
content-addressed storage and Component/WIT analysis execute inside the component through
standard request, response and stream resources. Only `/data` is preopened for persistent
state; the former request-scoped exchange directory and private envelope are gone.

Rust 1.85's stable `wasm32-wasip2` target exports the handler from the 0.2.4 `wasip2` crate
while its standard library imports the 0.2.9 support interfaces. The host links both sets
alongside its existing 0.2.0 and 0.2.12 names. The proxy world's socket type
surface is linkable but deny-by-default: Registry receives no socket-construction authority,
and any attempted TCP/UDP operation traps with an explicit capability error.

The component runtime also preserves unresolved type-only outer aliases in flattened Rust
component metadata until they are projected into their owning nested scope. Runtime value
aliases remain strictly resolved, so the compatibility path does not manufacture imports or
authority.

## M16.1 verification

- `cargo test --workspace`: 185 passed, 0 failed;
- locked Component Model synchronous suite: 1,043 directives in 64 files, 0 failed;
- `cargo clippy --workspace --all-targets -- -D warnings`: passed;
- `cargo deny check`: advisories, bans, licenses and sources passed (allowed duplicate
  dependency versions remain warnings).

## M16.2 verification

- `cargo test --workspace`: 190 passed, 0 failed;
- seven WASI 0.2 component-host tests cover environment/random isolation, stdin, stdout,
  write permits, splice and poll subscriptions;
- host resource payload drop is verified independently from the WIT interface layer;
- locked Component Model synchronous suite: 1,043 directives in 64 files, 0 failed;
- Clippy with warnings denied and dependency policy checks passed.

## M16.3 verification

- `cargo test --workspace`: 193 passed, 0 failed;
- nine WASI 0.2 component-host tests cover deterministic time, preopen discovery, file reads,
  path-escape rejection, random isolation and the M16.2 stream/resource behavior;
- CLI integration verifies `--dir` reaches `wasi:filesystem/preopens` for components;
- locked Component Model synchronous suite: 1,043 directives in 64 files, 0 failed;
- workspace Clippy passed with warnings denied; dependency advisories, bans, licenses and
  sources passed (allowed duplicate dependency versions remain warnings).

## M16.4 verification

- `cargo test --workspace`: 197 passed, 0 failed;
- command process tests cover automatic nested-interface discovery, `run` success/error,
  exact `exit-with-code` propagation and output forwarding before process exit;
- the WASI host test verifies typed component process-exit status independently of the CLI;
- locked Component Model synchronous suite: 1,043 directives in 64 files, 0 failed;
- workspace Clippy and dependency policy checks passed.

## M16.5 verification

- `cargo test --workspace --all-features --locked`: 201 passed, 0 failed;
- HTTP host tests cover default-denied outgoing access, exact-authority grants, a real local
  transport response, owned incoming-handler resource injection, response out-parameters,
  and header/body limit rejection;
- CLI tests cover repeatable outgoing-authority grants, while existing command, filesystem,
  process-exit and Core service compatibility tests remain green;
- locked Component Model synchronous suite: 1,043 directives in 64 files, 0 failed and
  0 skipped; report: `target/m16-5-component-model.md`;
- workspace formatting and Clippy passed with warnings denied; dependency advisories, bans,
  licenses and sources passed (allowed duplicate dependency versions remain warnings).

## M16.6 verification

- built Registry with stable Rust 1.85 for `wasm32-wasip2` and validated it as a typed
  component exporting `wasi:http/incoming-handler@0.2.4`;
- served its embedded UI and API through standard HTTP resources, uploaded the component to
  itself, extracted its imports/exports and reconstructed WIT dependency graph;
- published and resolved `m16/registry:16.6.0`, then verified JSON metadata and blob bytes
  survive a Wasmd restart using the same `/data` preopen;
- `cargo test --workspace --all-features --locked`: 201 passed, 0 failed; locked Component
  Model synchronous suite: 1,043/1,043 passed with 0 skipped;
- workspace formatting and Clippy passed with warnings denied; dependency advisories, bans,
  licenses and sources passed (allowed duplicate dependency versions remain warnings);
- `D:\code\registry\tools\test-wasmd-component.cmd` provides the repeatable end-to-end smoke
  path using Windows PowerShell 5.1 or later.

## M16.7 conformance and production closure

`spec/wasi-02-inventory.json` is the machine-readable release contract. It locks the
0.2.0, 0.2.4, 0.2.9 and 0.2.12 compatibility names, every implemented imported-instance
family, recognized incoming-handler exports, deny-by-default capabilities and service limit
categories. Public Rust constants mirror the file, and a test fails if either side drifts.

The hostile HTTP fixtures cover a handler that returns without setting its response outparam
and a runaway handler interrupted through the Store cancellation handle. Additional tests
reject CR/LF header injection, hop-by-hop headers, authority suffix/userinfo/port confusion,
oversized upstream responses, missing response contracts, path escape and wrong-resource
use. Core migration services and Components now share inclusive ingress body/header limits;
Core responses also receive the configured aggregate header bound.

CI runs the pinned synchronous Component Model suite as a first-class job. Tagged releases
must pass formatting, warning-free Clippy, the complete workspace, 1,043 locked Component
Model directives and cargo-deny before platform artifacts build. Each archive includes the
SPDX SBOM and the WASI 0.2 inventory; the reproducible archive check covers both files.

Run the local release gate with Windows PowerShell 5.1 or later:

```powershell
powershell.exe -NoProfile -ExecutionPolicy Bypass `
  -File .\scripts\check-m16-7.ps1
```

## M16.7 verification

- `cargo test --workspace --all-features --locked`: 207 passed, 0 failed;
- locked Component Model synchronous suite: 1,043/1,043 directives passed across 64 files,
  with 0 failed and 0 skipped;
- hostile HTTP/resource tests cover capability denial, authority confusion, invalid and
  hop-by-hop headers, oversized upstream responses, missing response outparams and runaway
  handler cancellation;
- workspace formatting and Clippy passed with warnings denied; dependency advisories, bans,
  licenses and sources passed (allowed duplicate dependency versions remain warnings);
- two clean Windows release builds produced identical `wasmd.exe` bytes
  (`2680c24b49a32aee9b24f6962272b5f608f35e949565f3e6136e3740a20e491a`) and identical
  release ZIP bytes
  (`66003323e277d80bbc3e497825173c3b0208c3e6fbd21a3a4e78fb66d99c4885`); the archive
  contains the binary, license, WASI 0.2 inventory and SPDX SBOM.

## Locked references

- WASI 0.2.12 overview: <https://github.com/WebAssembly/WASI/blob/main/specifications/wasi-0.2.12/Overview.md>
- Official release: <https://github.com/WebAssembly/WASI/releases/tag/v0.2.12>
- WebAssembly Component Model: <https://github.com/WebAssembly/component-model>
