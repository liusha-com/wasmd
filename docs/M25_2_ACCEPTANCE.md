# M25.2 Local Acceptance: Controlled C Embedding

> Status: complete. Date: 2026-09-07. Next: M25.3; parent M25 is not complete.
> Environment: Windows x86_64-pc-windows-msvc, Rust 1.85.1, MSVC C11/C++17.
> No commits, pushes, or remote CI runs.

## Delivered scope

ABI extends compatibly from 1.0 to **1.1**, preserving 10 symbols, statuses, numeric layouts, and default
permissions while adding 8 entry points: tighter Engine limits, pure numeric signature queries, Store host
registration, explicit linked instantiation, and memory size/read/write/grow. Legacy `instance_new` keeps an
empty Linker even when the Store has registered functions.

Callback context is a caller-managed `uint64_t`, valid after successful registration until successful Store
deletion. There is no finalizer, unregister, or callback reentry. Names/types are copied; duplicates or more
than 64 registrations reject before host Func construction. Callback failures/invalid results trap; foreign
unwind/longjmp is forbidden. Guest fuel/sandboxing does not constrain host work. Memory is copy-only, with no
borrowed pointers, no partial writes on range failure, policy-limited growth, and zeroed new regions.

Detailed interfaces/boundaries: [M25.2 controlled embedding contract](M25_2_CONTROLLED_EMBEDDING.md).
Changes are confined to the C API crate, examples, tests, fuzz replay, gates, and documentation. Runtime cores
are unchanged; no third-party dependencies or default guest WASI/network/file permissions were added.

## Complete gates

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/check-m25-2.ps1
```

Cargo runs serially with `--locked -j 1`; the final version passed all gates:

| Check | Result |
|---|---|
| Workspace all-features | **640 passed / 0 failed / 2 existing ignored**, 74 test/doc targets |
| wasmd/runtime/observability/c-api no-default-features | **364 passed / 0 failed / 0 ignored**, 31 targets |
| C API interpreter-only stress | **20 × 18 passed** (17 unit + 1 corpus replay) |
| C API all-features stress | **20 × 18 passed**; relevant units cover interpreter/Cranelift |
| Workspace all-targets/all-features Clippy | `-D warnings` passed |
| C API no-default-features/all-targets Clippy | `-D warnings` passed |
| rustdoc, fmt, git diff --check | Passed |
| Default/all-features DLL native calls | Each DLL: 2 examples × C11/C++17, 8 process checks total |
| Symbol sets | Header, Rust, DLL all match **18** v1 exports |
| Core interpreter / Cranelift | Each: **258 files / 65,294 passed directives** |
| Threads interpreter / Cranelift | Each: **13 files / 551 passed directives** |

All four specification reports have zero failed/disputed/deferred/skipped.
Core revision: `fc209c5ed8afc4dfeb9252024d217da3376c7a6f`, manifest SHA-256:
`c423f43190b91ce64a98aeb01124ec4f453bb16e201cc88dc29078321d198b23`.
Threads revision: `cc535ada1aa21cfaa3cabf3ac73b89acef78a0a0`, clean worktree.
Gates compile real Rust DWARF fixtures before workspace regressions. Suites use the original Rust runner;
the total is not described as entirely executed through C ABI.

Ignored tests remain `diagnostic_encoding_cost_evidence` and `native_release_benchmark`; none were added,
and release-cost tests not rerun are excluded from pass counts.

## Added boundary coverage

Six unit scenarios cover explicit imports/default denial, duplicate registration, callback errors/invalid
reserved results, start calls/zero fuel, BUSY on callback Store deletion, parent release and post-Store call
rejection, dual-array signature capacity and zero-result pure queries, reference rejection, unchanged failed
read outputs/no partial writes, zeroed growth and limit/overflow rejection, zero-length boundaries, configuration
and registration count/type limits, dual-backend call-depth/value-stack budgets, and import-signature mismatches.

Existing 11 tests retain thread affinity, stale/wrong-kind/wrong-owner handles, numeric bits, panic quarantine,
reentry, and handle-table capacity. Shared fuzz drivers add memory-end range copies/seeds. Regular integration
tests replay four seeds, empty input, and all-byte sequences using valid owned buffers, never fabricated pointers.

Real C/C++ example output (native examples select interpreter; Cranelift is covered through Rust C ABI tests):

```text
wasmd C ABI v1: answer=42
wasmd C ABI v1.1: host=42 memory=ok
```

## Evidence and remaining scope

Raw logs: `target/m25-2-acceptance`.
[79 text logs/specification reports](acceptance/m25-2-windows-x86_64.zip), excluding DLLs/executables.
SHA-256: `6046eca010b6a9d9780a712ce5c78eec1666c5755b77162914558ad52bc9b12f`.

No completion is claimed for Linux/macOS/static linking, extended libFuzzer/ASan/Miri, release C ABI costs,
Component/WASI C bindings, async callbacks, Caller memory, context finalizers, live library unloading, or final
ABI freeze. Local C/C++ smoke tests do not establish these.
Next: **M25.3 generated headers, ABI guards, and platform library acceptance**.
