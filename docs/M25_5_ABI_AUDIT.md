# M25.5: ABI 1.1 Freeze Audit and Compatibility Policy

> Audits the existing 18 `wasmd_v1_*` entry points, without new guest ABIs or WASI changes.
> Compatibility policy and audit inventory established; **release freeze awaits final evidence sign-off**. Documentation alone is not acceptance.

## Compatibility policy

- ABI major/minor is independent of Rust crates, Python packages, and runtime releases; currently `0x00010001`. Clients require major=1 and a sufficient minor, accepting compatible higher minors.
- Preserve all 18 symbol names, cdecl conventions, parameter/result types, and ownership. Never remove/reinterpret statuses 0–13, backends 0/1, or numeric tags 1–4. New statuses must be usable as unknown nonzero failures; new capabilities use explicit entry points or opt-in.
- `wasmd_val_t` remains 16 bytes, 8-byte aligned, with offsets 0/4/8; reserved stays 0. Never repurpose it as a handle/pointer or enlarge it for references/SIMD/Component values. Add separate interfaces/structures while retaining old ones.
- Handles remain nondereferenceable uint64 IDs, with 0 null, bound to creating OS threads/library loads and never reused. Never turn them into addresses, free them with C free/other library copies, or silently remove thread restrictions.
- Preserve empty default Linker, finite fuel, and security budgets; new permissions require opt-in. Interpreter/Cranelift selection cannot silently fall back. Host work is not guest-fuel-limited or sandboxed.
- Error prose is not a machine protocol; statuses/safety contracts are stable. Initialize outputs and read only permitted BUFFER lengths after errors, without assuming every entry clears outputs. Multiple invalid arguments have no global error priority; do not retry potentially effectful calls automatically.
- Breaking changes need new ABI majors/symbol prefixes and migration paths. Editing headers or resetting inventories cannot fix compatibility checks. Review independent baseline differences and behavioral regressions before release.

## Audit by API family

This round reviewed `src/api.rs` and `src/ffi.rs` against existing C/Python contracts and tests.

| Entry points (all prefixed wasmd_v1_) | Freeze checkpoint | Existing/new evidence |
|---|---|---|
| abi_version | Independent major/minor, no registry effects | AST inventory, Python compatibility/rejection |
| engine_new / engine_new_limits | Explicit backend, tighter budgets, no default host grants | Both C API configurations, negative budgets |
| module_compile | Copied/bounded Core inputs, no slots consumed on failure | Invalid-binary fuzz, capacity after 1,024 failures |
| store_new / store_set_fuel | Engine inheritance, finite fuel, valid zero | Dual-backend fuel/ownership |
| instance_new / instance_new_linked | Same Engine, default empty/explicit imports separate, start failure LINK | Default denial, callback start, capacity checked before start |
| instance_signature / instance_call | Pure signatures, type checks, short arrays do not execute, void executes once | C/Python capacities/effects, numeric-bit replay |
| store_define_host | Limits/duplicates, synchronous callback/context lifetime, BUSY reentry | Extended fuzz success/failure/bad-value/reentry modes |
| memory_size/read/write/grow | Copies only, no borrowed pointers, no partial range-failure writes, growth limits | Memory-end/growth fuzz, native Python/C cases |
| handle_delete | Owner thread, stale, zero no-op, retained parents, callback roots on failure | Release orders, thread churn, failed Python close |
| last_error_code/message | TLS, bounded static diagnostics, queries preserve state, NUL length | Boundary units, immediate Python copies |

These groups contain exactly 18 entry points. Runtime/FFI execution is unchanged; source review is not memory-safety proof. Valid, disjoint, initialized, correctly sized pointers and callback bounds remain C caller obligations. Explicit `unsafe` remains confined to FFI/test boundaries; runtime core constraints are unchanged.

## Engineering gates and evidence boundaries

1. `wasmd-c-api-tools check` validates generated headers, types/status/layout/version against independent `abi/v1.1.txt`. `generate` never resets it; AST-subset checks do not prove arbitrary macro expansion or behavior.
2. Windows/Linux C11/C++17 shared/static consumers and actual exports; Python prototype/layout checks. macOS remains untested, without automatic extension to all 64-bit platforms.
3. `tests/lifecycle.rs`: 4 independent OS threads × 128 replays, error callbacks and release orders; repeated compile failures preserve all 256 slots, restored after release.
4. `fuzz-c-api.sh`: isolated snapshots, independent fuzz lock, real libFuzzer + ASan, input-selected interpreter/Cranelift, valid owned buffers rather than dangling-pointer negatives.
5. `benchmark-c-api.ps1`: real dynamically linked Release C consumer, complete-cell validation, bad-report rejection. ABI version is only a harness-floor reference, never subtracted to claim pure FFI cost.

Sanitizers dynamically discover defects; they are not formal proofs. Cranelift guest machine code does not automatically receive Rust ASan instrumentation. Fuzz inputs choose backends without guaranteed proportions. Extended multi-seed/platform campaigns must separately retain duration, executions, failures/timeouts/limits, corpora, and locks. See [cargo-fuzz](https://rust-fuzz.github.io/book/cargo-fuzz/tutorial.html) and [LLVM libFuzzer options](https://llvm.org/docs/LibFuzzer.html).

## Capabilities outside this completion claim

No guarantees for arbitrary C address validation, foreign unwind/longjmp, OOM/abort, TLS destruction, or live unload. No async callbacks, Caller memory, Component/WASI C bindings, 32-bit, or free-threaded Python. Python requires deterministic close/with; Go/.NET remain designs, not SDKs. Signatures, SBOMs, third-party licenses, and provenance require formal release review.

Parent M25 requires macOS and agreed extended-run evidence. See [M25.5 acceptance](M25_5_ACCEPTANCE.md) for local results and pending work.
