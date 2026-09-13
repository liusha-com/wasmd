# M28.8 Final Acceptance Record

Date: 2026-09-11. Status: local Windows/Linux x86_64 acceptance complete; M28.8 remains open, with no full WASI 0.3.1 compatibility claim.

## Fixes in this round

Linking complete stable `wasi:cli/command@0.3.1` / `wasi:http/service@0.3.1` worlds exposed and fixed:

- 0.3.x registered terminal namespaces but lacked three query callbacks. Captured streams/bounded input snapshots now return `none`.
- Added the `wasi:clocks/types@0.3.x` type namespace.
- Three stable 0.3.x HTTP request-options getters now use the required `get-` prefix; 0.2 names retain compatibility.

Added full-world binary linking fixtures and tests for 0.3.0/0.3.1 terminals and guest Canonical ABI timeout
option reads/writes. Fixed `wasm-tools 1.259.0` generates full-world fixtures from official stable WIT. Dummy
function bodies are not executed and do not replace M28.6 real Rust interoperability. Reproduction commands:
[fixture guide](../examples/interop/m28-8/README.md).

The Component Model specification runner adds an explicit backend argument for separate interpreter/Cranelift
runs; the existing default API remains interpreter-based. Cranelift reports allow interpreter fallback, so
compilation configuration is not evidence that all instructions execute natively.

The initial Linux Preview 1 run also found 8 filesystem failures, now fixed: `path_open` validates lookup flags
and prevents following final symlinks during actual open, not only metadata prechecks. Directory opens respect
directory flags and Unix write permissions; absolute symlink targets are rejected; WASI errno mappings now
cover nonempty directories, directories used as files, and symlink loops. Fixes use an extension bridge to
existing pinned cap-primitives without dependency upgrades. All 72 official Linux modules passed on retest.

## Pinned identities and local environment

- Core: `fc209c5ed8afc4dfeb9252024d217da3376c7a6f`, 258 WAST files, 65294 directives.
- Component Model: `d98a0c4553fba25d707810777a589bf17a068db6`.
- WASI 0.3.1: `59e48bfe3fae9bf2480eb15abd8f55999eb3b395`, 48 official WIT snapshots reverified.
- Preview 1: `9f80ca35444cfd9e63100725615140a346652e6c`, 72 modules. Official archive redownloaded from this
  fixed commit and compared byte-for-byte with existing tests; all 629 archive files matched.
- Root Rust 1.85.1, existing Cargo.lock, serial `--locked -j 1`.
- Windows x86_64; Docker Linux x86_64 snapshot `/work/m28-8`. All 299 Linux Core-copy file SHA-256 hashes matched.

No dependency upgrades, commits, pushes, or Actions runs occurred in this phase.

## Verification results

- Final Windows workspace: 721 passed, 0 failed, 2 existing ignored, 93 test targets;
  `cargo test --workspace --all-features --locked -j 1` passed.
- Full-workspace `cargo clippy --workspace --all-targets --all-features --locked -j 1 -- -D warnings`,
  `cargo fmt --all -- --check`, and `git diff --check` passed.
- Initial Windows workspace: 718 passed, 0 failed, 2 existing ignored, 91 test targets.
- Final four related Windows crates: 136 passed, 0 failed, 1 existing ignored, 21 targets, covering
  WASI 0.2/0.3, specification runner, and CLI changes after the initial run.
- Windows versioned tests: 13 passed; full-world linking: 1 passed.
- Initial Linux runtime/WASI/CLI regressions: 440 passed, 1 ignored; final four related crates: 136 passed, 1 ignored.
- Post-fix Preview 1 host units: 18 passed, 0 failed/ignored on each of Windows/Linux; official suites below.

| Formal local matrix | Windows x86_64 | Linux x86_64 |
|---|---|---|
| Core interpreter / Cranelift (each) | 258 files, 65294 passed, 0 failed | Same |
| Component sync interpreter / Cranelift (each) | 29 files, 1118 passed, 0 failed, 0 disputed/deferred | Same |
| Component async interpreter / Cranelift (each) | 35 files, 259 passed, 0 failed, 55 existing disputed, 0 deferred | Same |
| Preview 1 default interpreter | 67 passed, 5 host-limited, 0 failed/unsupported/skipped | 72 passed, 0 host-limited/failed/unsupported/skipped |
| Complete stable command/service worlds | Linking passed; dummy functions not executed | Same |
| Real Rust commands, HTTP, multiple instances, negatives | Passed against pinned Wasmtime | Same binaries verified by SHA-256 and executed successfully in Wasmd |

The five Windows host-limited cases are `nofollow_errors`, `path_exists`, `readlink`, `symlink_create`, and
`symlink_filestat`, all recording symlink-creation permission errors; they are neither passes nor skips.
Applications use the default interpreter: three HTTP bodies (21/0/65536 bytes) match byte-for-byte with status
202 and `X-M28-Rust: 0.3.1`; missing arguments and incorrect instance bindings produce expected guest traps.
Formal Core/Component reports predate the Preview 1 host fix. Later changes were confined to that host;
Preview 1 suites, host units, and applications were retested separately without overwriting old failure logs.

## Retest entry points

First verify specification sources with `scripts/check-spec.ps1` and `scripts/check-wasi-031-baseline.py`,
then build `cargo build -p wasmd-spec-test --features cranelift --bins --release --locked -j 1`
and `cargo build -p wasmd-cli --locked -j 1`.

Use `scripts/check-m28-8-matrix.ps1` on Windows and `scripts/check-m28-8-matrix.sh` on Unix. Core points to
`spec/test/core`; Component points to the pinned checkout root, preserving the complete baseline. Do not pass
its `test` subdirectory, whose `nyi.txt` excludes baseline files. Preview 1 points to the pinned suite's
`tests` directory. Always use fresh output directories. Scripts strictly check baseline totals, never reclassify
failures as skips, and preserve disputes. An initial mistaken `test` path was rejected for reducing the suite
to 28 files/1110 directives. Formal runs restored the root and include upstream NYI files, matching M28.1–M28.7's 29/35-file baselines.

Real application comparisons use `scripts/interop_031.py`. Other platforms can run
`scripts/check-m28-8-application.py --wasmd PATH --artifacts INTEROP_DIR --output FRESH_DIR`
to retest the same binaries from that report. Cross-platform replay does not claim execution of the other platform's reference implementation.

## Retained exit criteria and capability boundaries

Claimed platforms include Windows x86_64, Linux x86_64, Linux ARM64, macOS x86_64, and macOS ARM64. Native
execution evidence for the last three is missing, so this phase remains unchecked; container x86_64 results
cannot replace them. M28.7 two-hour ASan campaigns remain unexecuted; short-run evidence is in its acceptance record.

The host retains explicit permissions, bounded input snapshots, output/HTTP budgets, default socket denial,
and no automatic external-id resolution or grants. See [wasi-031-support.json](../spec/wasi-031-support.json).
Existing `WASI_03_VERSION` remains 0.3.0 for API compatibility; actual registered versions are 0.3.0 and 0.3.1.

## Evidence archive

[Windows/Linux x86_64 archive](acceptance/m28-8-windows-linux-x86_64.zip), 1,407,829 bytes;
SHA-256: `f37f8b8e4ba021f4eb43288521f7cde952d18c20081a480728a2e03c22e5338f`.
ZIP integrity and all 505 file hashes passed verification.

`evidence-index.json` points to final reports; `archive-files.json` stores archive file hashes.
`final-source/` and `final-source-hashes.json` retain sources, fixtures, and gate scripts.
`linux/linux-source-hashes.json` records 213 Rust/Cargo files matching the final Windows workspace.
Initial errors and Linux's 8 Preview 1 failures remain in original logs; final passes explicitly point to
`preview1-windows-final.md` and `linux/linux-preview1-final.md`. The official 61 MB Preview 1 source archive
is not duplicated in the ZIP; its SHA-256 and 629 member identities are retained.
Complete local working directory: `target/m28-8-local`.
