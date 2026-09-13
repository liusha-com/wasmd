# Opt-in Threads acceptance baseline (M21.5)

This is an additional **explicitly selected** specification profile, not a change to
the locked default Core 3.0 baseline in `baseline.json` or to `D:\code\spec`.
Normative specification prose is the compatibility authority; executable vectors
are reproducible evidence, not permission to change normative semantics.

## Pinned sources

The upstream [WebAssembly/threads source](https://github.com/WebAssembly/threads/tree/cc535ada1aa21cfaa3cabf3ac73b89acef78a0a0)
is pinned to commit `cc535ada1aa21cfaa3cabf3ac73b89acef78a0a0`.
The complete [test/core/threads directory](https://github.com/WebAssembly/threads/tree/cc535ada1aa21cfaa3cabf3ac73b89acef78a0a0/test/core/threads)
contains 13 WAST files. Their byte-exact SHA-256 hashes are recorded in
[threads-files.sha256](threads-files.sha256). The runner rejects missing, additional,
renamed or changed WAST files **before** guest execution. No fixture is rewritten,
normalized, skipped or classified as disputed/deferred for this profile.

The acceptance script also checks the checkout revision, clean relevant source tree
and these normative source hashes:

| Normative document | SHA-256 |
|---|---|
| [Execution instructions](https://github.com/WebAssembly/threads/blob/cc535ada1aa21cfaa3cabf3ac73b89acef78a0a0/document/core/exec/instructions.rst) | `8b74695d86f6200fc201bf4dddfd527df111ca1ed3f7557bd71817defdadf5fa` |
| [Validation instructions](https://github.com/WebAssembly/threads/blob/cc535ada1aa21cfaa3cabf3ac73b89acef78a0a0/document/core/valid/instructions.rst) | `2185c3e8b5fcb2694d17500b06f08e1663f94316f7e1be3cdafd337861af0fad` |

In particular, narrow compare-exchange wraps the expected operand to the access
width, as specified by the pinned execution prose. No conflicting vector required
an exception in this baseline. The only trap-text alias is the upstream phrase
`expected shared memory` for the typed `Trap::AtomicWaitUnshared`; it does not relax
the trap category or admit compilation, linking, host, cancellation or fuel errors.

## Runner contract

`wasmd-spec-test <suite-path> <report-path> <interpreter|cranelift> threads`
selects `CORE_3 + shared-memory + atomics + atomic-wait-notify` (`0x1ffff`).
Omitting the final profile, or specifying `core`, preserves `CORE_3` (`0x3fff`).
Malformed/invalid assertions decode and validate with the selected feature set.

Threads WAST `thread` directives create actual OS threads. Every agent owns a fresh
Store, linker, script registry and current-module state. An explicit
`(shared (module $name))` transfers only the named instance, whose exports must all
be shared memories. Parent module registrations/current-module selection are not
implicitly inherited. This is a bounded **test harness**, not a WASI thread-spawn API.

Nested agents reparse immutable source and retain original line locations. Reports
include all nested assertions, not just top-level spawn/join success: **551 script
directives** across the 13 files. Failed child assertions fail the suite. Missing
joins, unknown/double joins, disallowed shared exports and agent-limit exhaustion
fail closed. Every owned child is joined, including on failure cleanup.

Each file has a cooperative 30-second watchdog, at most 64 total agents (including
the root, reserved before OS thread creation), and a 4 MiB source limit. Root stack
reservation is 64 MiB; each child reserves 8 MiB. Cancellation wakes registered
Stores and atomic waiters; it cannot satisfy an expected guest trap. A cancelled
cluster cannot silently pass after its last guest checkpoint. These are test limits,
not a hard-real-time deadline or process-isolation guarantee. Decoding/compilation
and a non-cooperating host callback are not forcibly preempted.

## Reproduce locally

From the repository root, Windows PowerShell 5.1 is sufficient:

```powershell
powershell.exe -NoProfile -ExecutionPolicy Bypass -File scripts/check-m21-5.ps1 -Fetch
```

`-Fetch` only creates a missing `target/threads-spec` checkout. It pins the revision
and disables line-ending conversion for that new checkout. Existing checkouts are
read-only: a revision/content mismatch fails rather than pulling, resetting or
rewriting them. Sources are fetched from the public upstream, not committed here.

By default the script runs serial locked workspace tests, interpreter-only tests,
strict all-target/all-feature Clippy, formatting and whitespace checks, then 20 full
Threads suite rounds on each backend and the unchanged Core baseline on each backend.
Logs and per-round reports are in `target/m21-5-acceptance/`.
`-ThreadsSpecRoot` can select another pinned checkout; `-StressRounds` changes the
repetition count. `-SkipWorkspace` and `-SkipCore` are explicitly **partial** checks
and do not establish full M21.5 acceptance. No remote CI, commit, push or publication
is performed.

## Interpretation and limits

Passing this pinned suite and the runtime differential/stress tests supports the
implemented opt-in shared-memory/atomic/wait-notify contract. It is not a proof of
all possible schedules, universal WebAssembly conformance or cross-platform acceptance.
The default CLI profile still does not enable Threads, and no guest thread-spawn
interface is introduced. Cranelift uses the common runtime for atomic sites; it does
not yet lower them to direct native atomic machine instructions. The conservative
global sequential-consistency lock is not lock-free or a fairness guarantee.
`CoreContinuation` exposes owned pending waits, but the existing synchronous worker
executor is not a multiplexed nonblocking thread scheduler.

Custom page sizes, wide arithmetic, relaxed atomics and shared-everything are not
enabled by this milestone. Future proposals require separate scope, normative review
and explicit feature gates. See [M21 implementation and local acceptance](../docs/M21_THREADS_AND_ATOMICS.md).
