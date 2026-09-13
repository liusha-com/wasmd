# M25.1 Local Acceptance: C ABI Foundation

> Status: complete. Parent M25 remains in progress; next: M25.2.
> Environment: Windows x86_64-pc-windows-msvc, Rust 1.85.1, MSVC C11/C++17.
> Date: 2026-09-06. No commits, pushes, or remote CI runs.

## Delivered scope

Separate `wasmd-c-api` (rlib/cdylib/staticlib), 10 `wasmd_v1_*` exports, C/C++ headers, Core numeric
compilation/instantiation/calls, thread-local nonreused handles, explicit ownership, fixed statuses/error copying,
finite fuel, panic quarantine, bounded inputs/results, and short-buffer checks without guest effects.
No guest WASI, directory, network, or host-import permissions were added.

Resource-table safety logic forbids unsafe; production raw-pointer access is isolated to `ffi.rs`, with caller
contracts at each use. Null/alignment checks cannot detect dangling addresses; the library does not promise
to catch invalid memory access or aborts. Keep the library loaded until process exit; live unload/reload is unsupported.
See the [phase plan and safety contract](M25_C_API_AND_BINDINGS.md).

## Acceptance results

Run `powershell -NoProfile -ExecutionPolicy Bypass -File scripts/check-m25-1.ps1`;
all Cargo calls are serial with `--locked -j 1`:

| Check | Result |
|---|---|
| Workspace all-features | 634 passed / 0 failed / 2 existing ignored, 74 test/doc targets |
| wasmd/runtime/observability/c-api no-default-features | 358 passed / 0 failed / 0 ignored, 31 targets |
| C API interpreter stress | 20 × 12 passed (11 unit + 1 corpus replay) |
| C API all-features stress | 20 × 12 passed; numeric/multi-result/fuel tests cover interpreter and Cranelift |
| Strict workspace Clippy | all-targets/all-features, `-D warnings` passed |
| Strict C API Clippy | no-default-features/all-targets, `-D warnings` passed |
| C API rustdoc, workspace fmt, git diff --check | Passed |
| Default/all-features DLL builds | Each passed C11/C++17 `/W4 /WX` compilation and real dynamic calls |
| Header/Rust/DLL symbol sets | Both builds match 10 v1 exports; numeric structure size=16, bits offset=8 |
| Core interpreter / Cranelift | Each: 258 files, 65,294 passed directives |
| Threads interpreter / Cranelift | Each: 13 files, 551 passed directives |

All four specification reports have zero failed/disputed/deferred/skipped.
Core revision: `fc209c5ed8afc4dfeb9252024d217da3376c7a6f`, content-manifest SHA-256:
`c423f43190b91ce64a98aeb01124ec4f453bb16e201cc88dc29078321d198b23`.
Threads revision: `cc535ada1aa21cfaa3cabf3ac73b89acef78a0a0`, clean worktree.
A real Rust DWARF fixture was compiled before regressions, preserving actual debug-info coverage.
Suites use the existing Rust runner, not a full C ABI conformance proof.

Existing ignored tests are `diagnostic_encoding_cost_evidence` and `native_release_benchmark`, both requiring
explicit release-cost runs. No ignored tests were added.

C/C++ examples select the interpreter in both DLL builds and actually print:

```text
wasmd C ABI v1: answer=42
```

11 unit tests cover four numeric bit patterns, short buffers/invalid arguments without guest effects, valid
children after parent-handle release, stale/wrong-kind/foreign-thread/wrong-owner handles, zero/exhausted fuel,
traps, unsupported types, null/count limits, thread-local error copying, double-panic payload isolation, table
capacity/reentry, no implicit imports, multiple results, NULL zero-result buffers, invalid UTF-8, and call rejection after Store deletion.

A regular integration test also replays three fixed fuzz seeds, empty input, and all-byte sequences through
the shared `fuzz/fuzz_targets/c_api.rs` driver. No local libFuzzer engine, extended fuzzing, ASan/Miri, other-platform
dynamic/static linking, or release ABI cost measurements were run.

## Evidence and undelivered scope

Raw output: `target/m25-1-acceptance`.
[71 text logs/specification reports](acceptance/m25-1-windows-x86_64.zip), excluding DLLs/executables.
SHA-256: `befd979142a138303b14139f5bd523a096ce038fc6656144f1ec852c9cc78d7b`.

M25.1 is an initial v1 subset, not parent M25 completion or final ABI freeze. C host callbacks, Component/WASI
C bindings, linear-memory APIs, header generation, official Python/Go/.NET packages, platform library distribution,
and live unloading are not yet delivered. M25.2 adds controlled embedding and corresponding safety tests.
