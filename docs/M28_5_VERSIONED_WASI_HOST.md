# M28.5: Versioned WASI Host Integration

This phase adds exact 0.3.1 registration and entry-point discovery to the existing WASI 0.3 host while retaining
0.3.0. Local execution evidence remains separate from final compatibility claims. `compatibility_claim` in
`spec/wasi-031-upgrade.json` remains false; M28.6–M28.8 are not yet complete.

## Pinned stable WIT differences

Compares official [0.3.0 revision](https://github.com/WebAssembly/WASI/tree/3ee2a590c766594ae44a54730fc74fc27da5c609)
and [0.3.1 revision](https://github.com/WebAssembly/WASI/tree/59e48bfe3fae9bf2480eb15abd8f55999eb3b395).
The six packages are clocks, random, sockets, filesystem, cli, and http: 24 `.wit` files per version,
48 source SHA-256 hashes in the [snapshot inventory](../crates/wasmd-wasi-02/wit/sources.json).

The [snapshot script](../scripts/generate-wasi-031-contract.py) reads original text from fixed Git objects,
merging only duplicate package declarations within a package while preserving all attributes/comments.
`--check` compares committed sources with embedded snapshots. Runtime uses pinned snapshots without network,
on-disk SDK, or floating-main access.

`parse_wit_packages` parses in dependency order with the parser's default stable features. Tests map old
package/reference `@0.3.0` to `@0.3.1`, reparse, and compare complete owned WIT documents: packages, elaborated
worlds, interfaces, functions, and type arenas are equal, with unstable interfaces such as timezone disabled.
This compares parsed type graphs, not a compatibility assertion from text replacement. Separate HTTP fields
documentation changes clarify that returned fields retain original case while transport encoding may change it;
existing field storage/read policies can remain.

## Implementation and boundaries

- `add_to_linker` registers exact `0.3.0` and `0.3.1` names using the caller's shared context.
  `WASI_03_SUPPORTED_VERSIONS` exposes both; existing `WASI_03_VERSION`, revision, and command-world constants
  still represent the old baseline, preserving M17 inventory and acceptance records.
- Command/HTTP handler autodiscovery accepts only exact stable names in the support list. Multiple candidates,
  future versions, prereleases, version suffixes, and aliases carrying only implements/external-id are not
  automatically selected. CLI commands check async and full structural signatures before invocation; 0.3.1
  HTTP handlers are likewise checked before requests are passed.
- New host namespaces bind pinned stable WIT contracts. `define_instance_contract` adds only a type policy,
  without callbacks or capability grants. Declared functions, async flags, parameter names/types, results, and
  exported types must match. Resources associate actual nominal identities with stable type names; fields and
  response cannot merge. Outer resource aliases across interfaces may share identity; cross-version handles cannot mix.
- 0.3.0 retains its previous looser host-callback registration; strict new contracts are not retroactively applied
  to old simplified fixtures. `matches_wit_function` checks structure; actual transfer checks still govern resource
  identities/lifetimes. external-id does not determine types.
- 0.3.1 stdio/filesystem registration uses canonical stream/future with bounded snapshots, budgets, and explicit
  descriptor permissions. Filesystem failures become stable WIT variants, including stream-completion futures;
  old enum paths retain behavior.
- Full HTTP error types exposed two projection bugs: imported-instance internal indices cannot be copied directly
  to the top level, and outer compound-value aliases cannot retain source-scope indices. Internal types are now
  appended/remapped without moving original binary indices. Projection retains depth/count limits and nominal resource associations.

Versioning and annotations do not expand HTTP grants, default socket denial, explicit stdio capture, preopens,
deterministic randomness, or bounded file reads. This phase provides no general authorized TCP/UDP, live OS
streams, or all-platform conformance claim. Full interface-schema checking in the WIT world binder is not a new
general API here; strict contracts apply to the registered 0.3.1 host callbacks.

## Verification matrix

| Path | Local evidence |
|---|---|
| Stable sources/type graphs | Reproduced 48 pinned snapshots, equal parsed type graphs for six packages, unstable exclusions |
| Versioned hosts | 11 tests: environment, clocks, random, preopens, HTTP fields, mixed versions, handle isolation, bad signatures/resources/versions, no annotation autodiscovery |
| stdio | New stdout fixture executes real Core/canonical streams; no output without capture permission |
| filesystem | Actual descriptors + Core/canonical streams: reads, budget excess, denied access, writes; complete stable error-code |
| HTTP | Async handler with full stable HTTP error-code, POST-body round trip, status 202; old cases retained |
| CLI command | New [async command](../examples/component/wasi031-command.wat), both stable versions discovered/executed; future/prerelease/synchronous impostors rejected |
| CLI serve | Local HTTP requests verify 0.3.1 routing reaches new handler signature checks and rejects bad signatures before guest unreachable |

Successful HTTP round trips use the component API and explicit test host handlers; serve cases verify real
request routing and pre-failure checks. These are not compilation/deployment interoperability evidence for real
Rust HTTP applications; that remains M28.6 work.

## Reproduction

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/check-m28-5.ps1 `
  -PythonExecutable C:\path\to\python.exe `
  -WasiSpecRoot D:\code\wasmd\target\wasi-0.3.1-m28 `
  -ComponentSpecRoot D:\code\wasmd\target\component-model-d98a0c4
```

The WASI checkout must contain both fixed commit objects. If the older object is missing, run
`git -C target/wasi-0.3.1-m28 fetch origin 3ee2a590c766594ae44a54730fc74fc27da5c609 --depth=1`.
This does not switch the checkout. Windows gates use serial `--locked -j 1` without dependency/MSRV changes.

Windows x86_64 / Rust 1.85.1 / LLVM 19.1.7; local gates passed:

| Gate | Result |
|---|---|
| Official source identity | 3 baseline self-tests, 12 official objects, two clean checkouts passed |
| WIT snapshots | 48 pinned official files match embedded snapshots |
| M28.5 targeted tests | 1 stable graph, 2 HTTP/filesystem, 11 versioned hosts, 1 CLI command, 1 serve routing: 16 passed |
| 11-crate all-features regressions | 569 passed, 0 failed, 2 ignored, 59 targets including targeted/doc-tests |
| interpreter-only annotation regressions | 8 passed; full related regressions include existing Map/resource/dual-backend cases |
| Strict Clippy | all-features and interpreter-only passed |
| fmt / diff check | Passed |
| Component sync | 29 files, 1118 passed, 0 failed/disputed/deferred/skipped |
| Component async | 35 files, 259 passed, 55 existing exact disputes, 0 failed/deferred/skipped |

The two ignored tests are existing manual release-cost tests; the 55 disputes were neither expanded nor counted
as passes. After tests and Clippy passed, the first full gate found CRLF differences in sockets/stdio through
diff-check. Restoring original LF endings passed format/diff checks, followed by build and both suites.
The continuation changed no behavior; the archive retains the initial check and continuation script.

Raw output: `target/m28-5-e36d0e30e2e44f3ab450bc795811848e`.
[Acceptance log archive](acceptance/m28-5-windows-x86_64.zip), SHA-256:
`355d8d2103ff094d9a6adeb03a09f4d87fe7459df0b3ffc958d9db9a28997de1`.
Includes environment, identity, targeted/regression tests, Clippy/format checks, component reports, source hashes,
WIT source inventories, and continuation records, excluding builds. PowerShell NativeCommandError may wrap
normal stderr; gates always use actual exit codes.

M28.5 local acceptance is complete. Next: M28.6 application interoperability.
No commits, pushes, or GitHub Actions runs occurred. Linux/macOS, full Core, and final support claims follow later-phase matrices.
