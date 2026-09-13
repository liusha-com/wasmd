# M25: Stable C API and Multilanguage Binding Foundations

> Created: 2026-09-06. Updated: 2026-09-07. Current ABI 1.1; M25.1/M25.2 local acceptance complete.
> M25.3 implementation and Windows/Linux x86_64 validation complete; macOS testing and three-platform exit criteria pending.
> M25.4 Python binding and Go/.NET integration contracts passed local acceptance; the user confirmed CI should not run.
> M25.5 local audit/stress/cost and bounded ASan verified; extended fuzzing, macOS, and final freeze sign-off pending.
> This interface is for **host embedding**, not a new Wasm guest ABI or an implementation of the wasm-c-api standard.
> Existing WASI/Component Model capabilities are unaffected and not yet fully exposed to C.

## Phases and exit criteria

| Phase | Scope | Acceptance criteria |
|---|---|---|
| M25.1 | Separate C ABI foundation, Core numeric calls, ownership/error boundaries | Real C/C++ dynamic linking, invalid/cross-thread handles, panic isolation, finite fuel, negatives, dual-backend regressions |
| M25.2 | Explicit configuration, signatures, controlled host imports, memory copies | Callback/user-data lifetimes, reentry/exception rules, memory growth/bounds; no long-lived borrowed pointers |
| M25.3 | Header generation, ABI inventory, library distribution/platform gates | C/C++ layout/symbol drift checks; Windows/Linux/macOS dynamic/static linking; explicit architectures |
| M25.4 | First language binding (Python), Go/.NET integration contracts | Ownership wrappers, error conversion, thread restrictions, installation, end-to-end tests over versioned C ABI |
| M25.5 | ABI freeze audit, lifecycle stress, cost, final acceptance | Fixed ABI/version policy, extended fuzz/platform evidence, boundary-call costs, explicit remaining capabilities |

M25.4 entry points: [Python README](../bindings/python/README.md),
[language integration contract](M25_4_LANGUAGE_BINDINGS.md), [local acceptance](M25_4_ACCEPTANCE.md).
The user allowed local binding development while macOS acceptance remains pending; this does not cancel M25.3's three-platform exit criteria.

Current v1 names/layouts form the future compatibility baseline. M25.1 does not complete parent M25 or claim
a complete language ecosystem, platform release acceptance, or final production ABI freeze. Compatible extensions
add symbols without changing existing parameters, status codes, field layouts, or ownership. Breaking changes
require a new ABI major/symbol prefix.

## M25.1 usage

This document records the 1.0 foundation; the current version adds explicit imports, configuration, signatures,
and memory copies. Current ABI: `0x00010001`, 18 symbols; original 1.0 symbols/default permissions remain.
See the [M25.2 contract](M25_2_CONTROLLED_EMBEDDING.md) for additions, callback lifetimes, and limits.
References below to no callbacks/empty Linker describe original 1.0 entry points, not the explicit 1.1 opt-in APIs.

```powershell
cargo build -p wasmd-c-api --locked -j 1
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/check-c-api-native.ps1
```

For optional Cranelift, explicitly add `--features cranelift` and call `engine_new(1, ...)`.
Default libraries accept only backend 0 (interpreter), without fallback or automatic JIT enablement.

Outputs are `target/debug/wasmd_c_api.dll`, MSVC import library `wasmd_c_api.dll.lib`, and Rust `staticlib`.
M25.1 native gates verify only Windows MSVC x64 DLLs. M25.3 gates tested Windows/Linux x86_64 dynamic/static
linking; macOS remains pending. Producing a static library is not static-linking or other-platform acceptance.
`crates/wasmd-c-api/examples/hello.c` compiles as both C11 and C++17 and calls an embedded Core Wasm binary
through the DLL. Expected output:

```text
wasmd C ABI v1: answer=42
```

Header: `crates/wasmd-c-api/include/wasmd.h`. M25.1/M25.2 use a handwritten canonical header; M25.3 generates
it from Rust ASTs and public contract templates against an independent ABI 1.1 baseline, still with 18 v1 symbols.
Generated files, negative drift tests, Rust/C/C++ layouts, and actual library symbols jointly verify the ABI;
equal symbol sets alone do not prove equal signatures. See the
[M25.3 generation/distribution contract](M25_3_ABI_AND_DISTRIBUTION.md) and [acceptance record](M25_3_ACCEPTANCE.md).

## ABI and ownership

- `wasmd_v1_abi_version()` returns `0x00010001` (major 1/minor 1; M25.1 was minor 0), separate from Cargo package
  versions. Clients should check compatible major and their required minimum minor.
- Handles are nondereferenceable `uint64_t` IDs; 0 is null. Internal tables validate kinds/owners. Each thread
  permits at most 256 active entries. IDs increase monotonically within one library load, without reuse or wraparound.
- Use and release handles on the creating **OS thread**. Transfer is forbidden; cross-thread, stale, or wrong-kind
  access returns HANDLE. Different threads may independently create objects.
- Never mix handles from different DLL/static copies or reuse IDs after unload/reload. Numeric IDs may collide
  across library instances; HANDLE errors cannot reliably detect this caller violation.
- Ownership: Engine → Module, Engine → Store, Store → Instance. Module and Store must share an Engine ID; calls
  require the Instance's live Store. Children retain necessary Rust ownership, so deleting Engine/Module C handles
  does not dangle existing children. After Store deletion, Instance calls fail but its handle can still be released.
- `handle_delete(0)` succeeds. Release nonzero handles once; repeated release returns HANDLE. Never use C `free`
  or another allocator. All C buffers are caller-owned; no borrowed Rust memory is returned.
- Release all handles explicitly; thread exit destroys its table. M25.1 requires the library to remain loaded
  until process exit, without early unload/reload or accepted TLS-destruction/unload ordering. Thread destruction,
  process exit, and unload callbacks are outside in-call panic isolation.

`wasmd_val_t` is `tag:u32, reserved:u32, bits:u64`; local x64 checks size 16 and bits offset 8. Tags 1/2/3/4
mean i32/i64/f32/f64, reserved must be 0, and bits stores integer/IEEE-754 patterns. Upper 32 bits must be zero
for i32/f32. Use two's complement for negatives and memcpy-style bit extraction for floats, not numeric integer
casts. Multiple or zero numeric results are supported; reference/SIMD parameters/results are outside this ABI subset.

## Raw-pointer contract and execution boundaries

`ffi.rs` is the sole production module allowing unsafe; registry and runtime cores still forbid it. Checks
cover null, alignment, and count limits, but **cannot validate accessibility of arbitrary nonnull addresses**.
Callers must keep buffers valid throughout calls, allocate declared capacities, initialize inputs, provide
writable outputs, prevent overlap, and avoid concurrent access. NULL is allowed only for zero-length arrays;
scalar outputs must be nonnull. Dangling pointers, false capacities, and aliasing violations are caller UB,
not inputs for which the library promises errors.

Inputs are copied within calls; pointers are not retained. Names are explicit-length UTF-8 bytes **excluding**
a C NUL terminator. Calls first validate function, Store identity, numeric signature, and result capacity.
Insufficient capacity returns BUFFER and required count without changing result arrays or **executing guests**.
Zero-result functions actually execute with capacity 0, so not every zero-capacity call is a query. Execution
trap/fuel errors do not roll back prior guest effects. Initialization failures, including start traps/fuel, map to LINK in this phase.

Callers preinitialize all outputs and ignore them after errors, except explicitly documented BUFFER required
lengths. Do not assume every error clears outputs; reentry/quarantine may reject before accessing them.

## Errors and panics

Fixed status codes 0–13: OK, ARGUMENT, HANDLE, OWNER, LIMIT, COMPILE, LINK, TRAP, FUEL, UNSUPPORTED, BUFFER,
BUSY, PANIC, POISONED; exact definitions are in the header/Rust `Status`. This phase uses thread-local last-error
rather than allocated error objects. Ordinary success clears it; `abi_version` and both error queries preserve
it. Error text is fixed static diagnostics without guest names/data, copied to caller buffers (at most 256 bytes,
length includes NUL). `message(NULL,0,&written)` returns BUFFER and required bytes.

Ordinary operations run inside `catch_unwind`; nonblocking `try_borrow_mut` rejects same-thread reentry. Rust
unwind returns PANIC and quarantines the thread registry. Later ordinary operations return POISONED; only handle
cleanup remains, without reset. A second catch handles panicking panic-payload destruction. This does not catch
`panic=abort`, OOM, stack overflow, process signals/SEH, invalid pointers, panic-hook aborts, C++ exceptions, or
`longjmp`. This foundational phase has no external callbacks.

## Default permissions and resource policies

Only Core binaries compile, with an empty Linker and no implicit WASI, environment, directories, network, or
host imports. Every Store has finite fuel (including 0); `set_fuel` replaces remaining fuel and cannot disable
metering. Input modules: 16 MiB maximum; names: 4096 bytes; parameters/results: 256 each. Fixed runtime policy:
call depth 128, value stack 65536, 256 pages per memory, 64 waiters, 65536 table elements, 65536 GC objects,
16 MiB GC, decoder nesting 64. These are local policies, **not hard limits on process RSS, products across
module counts, or peak compilation memory**. Fuel is not a wall-clock timeout, and handle counts do not precisely
represent allocations retained by children.

## Testing and reproduction

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/check-m25-1.ps1
```

Serial `--locked -j 1`: workspace all-features, interpreter-only, strict Clippy, rustdoc, formatting, 20 C API
rounds per feature configuration, C/C++ native calls/symbol checks for both DLL configurations, and pinned
dual-backend Core/Threads suites. Full reports go to `target/m25-1-acceptance`. Specification regressions
verify no runtime regressions, not that all 65,294 directives execute through the new C ABI.

`fuzz/fuzz_targets/c_api.rs` reuses `c_api_driver.rs`; input controls owned-buffer contents and valid capacities,
never fabricated addresses. It covers bounded compilation, numeric bits, capacity queries, and lifecycles.
`fuzz/seeds/c_api` replays in regular integration tests. Extended libFuzzer/ASan requires dedicated toolchains
and independent acceptance; seed replay is not extended fuzzing or memory-safety proof. M25.5 measured batched
C ABI timing: [cost evidence](M25_5_C_API_COST_EVIDENCE.md). This times repeated single calls, not a new batch
ABI, and leaves existing execution hot paths unchanged. Candidate freeze, lifecycle/ASan, and remaining
conditions: [audit](M25_5_ABI_AUDIT.md), [M25.5 acceptance](M25_5_ACCEPTANCE.md). Parent M25 remains incomplete.

See [M25.1 acceptance](M25_1_ACCEPTANCE.md) for final local results.
