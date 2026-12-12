# M28.6: Real Rust Application Interoperability

Date: 2026-09-11; local Windows x86_64 acceptance. Complete gate results and archive identities are below.
This phase does not claim full WASI 0.3.1 conformance.

## Pinned inputs and reproduction

Application sources, independent Cargo.lock, composition configuration, and tool identities are in
[`examples/interop/m28-6`](../examples/interop/m28-6/README.md). Generator: wit-bindgen **0.62.0**; application
compiler: Rust **1.98.0**, full commit `88d9e12ae178fab0fb5cc050a94da85685d449ea`.
`wasm32-wasip2` reactor mode exports stable async `wasi:cli/run@0.3.1` or `wasi:http/handler@0.3.1`.
Rust std also produces **0.2.9** imports; this is not a pure 0.3 standard-library target. The runtime remains
on Rust **1.85.1**; root workspace dependencies, MSRV, and Cargo.lock are unchanged by this phase.

WIT comes directly from audited WASI **0.3.1** commit `59e48bfe3fae9bf2480eb15abd8f55999eb3b395`.
Full gates verify pinned source-tree/snapshot identities before copying snapshots into application build
directories. No floating WIT downloads or version-string edits in generated binaries occur.

Reference implementation: [Wasmtime 48.0.1](https://github.com/bytecodealliance/wasmtime/releases/tag/v48.0.1);
composer: [wasm-tools 1.259.0](https://github.com/bytecodealliance/wasm-tools/releases/tag/v1.259.0).
The [toolchain manifest](../examples/interop/m28-6/toolchain.json) pins download URLs and archive and executable hashes for Linux and Windows. Mismatched
executable hashes/versions are rejected. Wasmd and the reference execute **the same generated file**, comparing
stable 0.3.1 interfaces and identical application expectations. This does not claim Wasmtime internally uses
the project's exact CM revision. Existing CM revision `d98a0c4553fba25d707810777a589bf17a068db6` runs separately as a pinned regression.

```bash
bash scripts/check-m28-6.sh \
  --python-executable python3 \
  --wasi-spec-root target/wasi-0.3.1-m28 \
  --component-spec-root target/component-model-d98a0c4 \
  --wasmtime-executable wasmtime \
  --wasm-tools-executable wasm-tools \
  --fixture-toolchain stable
```

`stable` is only a local toolchain selector; gates require its release and full commit to match pinned values.
An installed `1.98.0` can also be used. Applications build in an independent workspace with `--locked -j 1`.
Pinned `wasm-tools compose` emits a deprecation warning, but its version/configuration remain fixed for reproduction
and output validation stays enabled.

## Actual application matrix

| Application | Actual execution | Shared expectation |
|---|---|---|
| Rust command | Reads arguments through 0.3.1 environment, outputs through Rust std | `M28.6 Rust command: arguments verified`, exit 0 |
| Rust HTTP service | Loopback POST `/m28?case=echo`; validates method/path, forwards body streams/trailers | 202, `X-M28-Rust: 0.3.1`, byte-identical body |
| Rust multi-instance composition | Instantiates the same counter twice; Rust command interleaves calls | Left 1,2,3; right 1,2; exit 0 |
| Negative command | Missing `m28-check` argument | Nonzero exit, guest assertion unreachable trap |
| Negative composition | Intentionally wires both imports to one counter instance | Shared sequence, guest assertion unreachable trap |

HTTP sends 21-byte text, empty bodies, and 65,536-byte binary bodies, totaling **6** real HTTP comparisons.
Header-name comparison is case-insensitive; raw headers from both sides are retained and transport-permitted
case differences allowed. Bodies/statuses match strictly; errors are not ignored to pass acceptance. The service
forwards streams, without claiming every application stream scheduling mode, full service-world imports, or general network authorization.

The application matrix uses Wasmd CLI's default **interpreter**, with backend/coverage counts saved in inspect
JSON. Related regressions contain existing Cranelift/interpreter tests, but that does not make this application
matrix a dual-backend run. Linux/macOS, application-level Cranelift matrices, and broader toolchain combinations were not run in this phase.

## Fixes and regression boundaries

- CLI command autodetection preserves explicit `--wasi-02` / `--wasi-03`. Discovering a 0.3 command also
  registers Rust std's required 0.2 host, both sharing one explicitly constructed permission context.
- 0.3 command signature checking depends on the **selected entry version**, avoiding misclassification of
  0.2 commands with 0.3 imports as async entry points. A new targeted test covers this mixed-linking direction.
- `serve` registers 0.2 hosts alongside 0.3 handlers, reusing the request's existing context. The strict signature
  test adds a 0.2.9 import to confirm mixed linking still rejects invalid handler signatures.

Future/prerelease selection was not relaxed, and no default environment inheritance, socket, or outbound HTTP
grants were added. Real Rust standard-library mixed imports exposed gaps absent from earlier handwritten minimal components.

## Acceptance evidence

Complete local gate directory: `target/m28-6-eb134830df464e1fab043e0099c7c313`.

- Passed 3 baseline checker tests, 12 fixed source objects, 2 clean checkouts, and 48 WIT source identities.
- Passed 1 stable WIT comparison, 2 HTTP/filesystem tests, 11 versioned-host tests, 2 CLI tests, and 1 serve test.
- 11 related crates: **570 passed / 0 failed / 2 existing ignored**, 59 test targets; 8 interpreter-only annotation
  tests passed. The final entry-selection condition additionally passed both CLI tests again.
- Passed all-features/interpreter-only Clippy, root/application workspace fmt, and diff-check.
- Application gates recorded 35 tool/process operations, 6 HTTP comparisons, and 4 expected guest traps, all matching expectations.
- Pinned sync suite: 29 files, **1118 passed / 0 failed**. Pinned async suite: 35 files,
  **259 passed / 55 existing exact disputes / 0 failed**. Neither had skips/deferred cases; disputes were not expanded.

| Generated artifact | Bytes | SHA-256 |
|---|---:|---|
| command.wasm | 110759 | `cb857efff2d6db3ccf567f59085361108696aaa4e7ac2acd79de9103fe7b3ce2` |
| http.wasm | 150192 | `59cc34d5a5653b6ec984c4e363ffa573b90e58b200c83a75a3b659f7637f8eba` |
| multi-instance.wasm | 127482 | `dd9c6a8369430e4db8bb3b227565581a497510989b419b5dc698ee89f5952b4f` |

`interop/report.json` also retains provider, precomposition command, and miswired-artifact hashes. Evidence
includes all sources, build/run commands, exit codes, stdout/stderr, imports/exports, Wasmd inspect JSON, and
HTTP headers/bodies. Actual paths and toolchain identities affect builds. Reproduction should first verify
interfaces/behavior; rebuilding elsewhere cannot reuse these byte hashes without verification.

Archive: [m28-6-windows-x86_64.zip](acceptance/m28-6-windows-x86_64.zip), 415104 bytes;
SHA-256: `cb9917427e8dbba1e6f3b23a51e1aa789f7f9eacc65ae8e631cb5e479e27a5ed`.
The archive was reread and all component hashes and ZIP integrity verified.

No commits, pushes, or Actions runs occurred. Next: M28.7 security and performance regressions.
