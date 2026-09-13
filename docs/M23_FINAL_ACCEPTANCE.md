# M23 final local acceptance

M23.6 closes the six-stage **Core diagnostics** delivery under the boundaries in
[the API and CLI contract](M23_DEBUGGING_AND_DIAGNOSTICS.md). It does not convert the runtime into
a complete debugger or remove explicitly unsupported component/native-PC/debug-format cases.

## Reproduction

```powershell
powershell.exe -NoProfile -ExecutionPolicy Bypass -File scripts/check-m23-6.ps1
```

Prerequisites are the existing installed Rust toolchain and `wasm32-wasip1` target, the pinned Core
repository at `D:\code\spec`, and the pinned Threads checkout at `target/threads-spec`. The script
does not fetch targets/specifications, invoke GitHub CI, publish artifacts or change registry data.
`-CoreSpecRoot`, `-ThreadsSpecRoot` and `-StressRounds` can select existing inputs and repetition.
Performance sampling remains the separate fixed 30-sample/100-operation protocol.

Core baseline: `fc209c5ed8afc4dfeb9252024d217da3376c7a6f`; manifest SHA-256:
`c423f43190b91ce64a98aeb01124ec4f453bb16e201cc88dc29078321d198b23`.
Threads baseline: `cc535ada1aa21cfaa3cabf3ac73b89acef78a0a0`.

## Acceptance coverage

| Boundary | Evidence |
|---|---|
| Optional untrusted metadata | Names/producers, corrupt/truncated input, budgets, cache round trips, escaped output |
| Execution coordinates | Nested flow, calls, imported module identity, long LEBs, locals, instruction prefixes, cache policy |
| Backtrace semantics | Direct/indirect/reference/tail calls, host errors/panics, native unknown-PC, exception origin, caught-result clearing |
| Suspension and cancellation | Live snapshots, atomic waits, async Future/worker outcomes, wrong-Store/repeated resume, reentry boundaries |
| Retention/privacy | Saved traces do not root guest values; default diagnostics/dumps do not serialize guest state or labels |
| Combined lifetime (new) | Eight cycles per backend retain maps + metadata + live/failed traces while cancelling a guest GC object; dropping execution owners releases host import closures |
| DWARF | DWARF 2–5 and 32/64-bit format fixtures, real Rust line mapping, bounded reader work, mutation corpus, no external file/URL access |
| CLI/dump | Stable default envelope and exit codes, explicit labels, bounded bytes/frames, independent coredump decoding, no overwrite/concurrent create-new |
| Diagnostic cost (new) | Release embedding and CLI encoding measurements with raw samples, semantic checks, source/binary provenance and negative report tests |

The combined lifetime test runs with interpreter and Cranelift selection. A suspended struct is
alive while needed; after cancellation `collect_gc()` reports zero live objects. An `Arc::Weak`
probe proves that the imported host closure is released after dropping execution owners even
while maps, metadata and both traces are retained. The source map intentionally holds an immutable
Module, so this checks the retention boundary rather than assuming maps retain no code/bytes.

Normative suites run with unchanged diagnostic-disabled defaults; targeted tests and benchmarks
explicitly enable diagnostics and compare typed results/fuel. No normative file is changed to
obtain a pass. Existing signed-native, GC root/pooling, async cancellation and other workspace
regressions remain part of the all-feature gate.

## Result

**Completed 2026-09-06 on Windows x86_64 / Rust 1.85.1.** The complete combined script passed,
including its final release measurements and negative report checks.

| Gate | Result |
|---|---|
| Workspace / all features | **553 passed**, 0 failed, 2 ignored; 62 targets |
| Runtime + facade / no default features | **289 passed**, 0 failed/ignored; 21 targets |
| Benchmark / no default features | **3 passed**, 0 failed/ignored |
| Strict Clippy | Workspace, facade/no-default, CLI/no-default and benchmark/no-default: passed |
| Formatting / whitespace | Workspace/fuzz formatting and `git diff --check`: passed |
| Complete embedding diagnostic chain | **20 × 33 = 660** passing cases: 2 metadata, 7 location, 15 backtrace, 9 source-map |
| CLI diagnostic contracts | **20 × 11 = 220** passing cases |
| Decoder location contracts | **20 × 4 = 80** passing cases |
| Default Core | Interpreter and Cranelift each: **258 files / 65,294 directives**, zero failed/disputed/deferred/skipped |
| Pinned Threads | Interpreter and Cranelift each: **13 files / 551 directives**, zero failed/disputed/deferred/skipped |
| Release diagnostic costs | **156 cells / 4,680 retained batch samples**, all semantic/raw-statistics/size checks passed |
| Invalid evidence rejection | **10 negative cases** rejected; valid baseline accepted first |

The two ordinary ignored tests are the existing manual benchmark and the new release-only CLI
cost test; the latter was explicitly run in three release test processes. Counts from repeated,
no-default and performance runs overlap workspace coverage. The full chain adds no claim that
every individual test executes both native and interpreter paths: backend coverage and function-only
native limitations are explicit in focused tests and performance reports.

An initial combined run exposed a test-only `cfg!` reference to the feature-gated Cranelift enum
when building the new benchmark without default features. The test now uses conditional compilation;
the full gate was restarted and passed. No acceptance check was skipped or relaxed.

Reports are under `target/m23-6-acceptance/` and `target/m23-6-performance/`, archived together in
[raw acceptance and performance evidence](benchmarks/m23-6-windows-x86_64-diagnostics.zip).
[Cost analysis](M23_DIAGNOSTIC_COST_EVIDENCE.md) links the CSV and explains batch units,
variability, logical storage and the absence of a universal overhead claim.

**M23.1–M23.6 and parent M23 are complete within the documented Core scope.** No commit/push,
registry mutation or remote CI run was performed. The repository retains the user's earlier
uncommitted milestone work.

## Accepted limitations and follow-up

- Maps are optional annotations, not validation of all DWARF data; split/external/compressed and
  some ambiguous or unsupported debug inputs can fail independently of execution.
- One Core continuation is the trace scope. Component-wide and `serve` diagnostics, automatic
  logical host reentry stitching, inline expansion, demangling and precise native PCs remain absent.
- Dumps follow the documented redacted partial profile. Guest memory, globals, locals and operands
  are not captured. They are not complete process images or guaranteed debugger sessions.
- Configured logical budgets are not whole-process RSS ceilings, hard-real-time bounds or general
  OOM recovery. A failed dump write may leave a clearly reported partial file.
- This is Windows x86_64 local acceptance, not cross-platform CI, sanitizer/long-running fuzz,
  real disk-full/sync fault injection or a performance comparison against other runtimes.

No public API, production execution/capability semantics, cache/metering format or dependency version
changes are required by M23.6. The next planned milestone is **M24: observability and runtime hooks**.
