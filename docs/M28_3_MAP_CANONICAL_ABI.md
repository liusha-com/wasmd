# M28.3：Map Canonical ABI

Date: 2026-09-10. Related: [M28 plan](M28_WASI_031.md). This phase verifies actual Map lift/lower,
cross-component memory conversion, and lifetimes. The WASI host version remains 0.3.0.

## Specification basis and fixes

Continues using [CanonicalABI.md](https://github.com/WebAssembly/component-model/blob/d98a0c4553fba25d707810777a589bf17a068db6/design/mvp/CanonicalABI.md)
at Component Model revision `d98a0c4553fba25d707810777a589bf17a068db6`. Maps use list-of-pairs layouts and retain
order and duplicate keys, without automatic sorting, deduplication, or duplicate-key traps. Pair field offsets
and trailing padding follow key/value alignment; outer pointers/lengths follow canonical memory width.

Tests and source auditing found and fixed:

1. `load_map` previously preallocated its result container before checking the full span and skipped pointer
   checks for zero lengths. It now checks length multiplication, `MAX_LIST_BYTE_LENGTH = (1 << 28) - 1`,
   alignment, pointer addition, and memory bounds before fallible `try_reserve_exact`. Empty Maps also validate
   addresses: aligned memory-end pointers are valid for empty values; unaligned/out-of-range pointers are not.
   Full-span checks ensure loop additions cannot overflow.
2. `store_map` now checks internal element and byte-length limits before guest realloc. Validation only at ordinary
   host argument entry points is insufficient because async payloads use the same helper.
3. Nested-list load/store uses the same byte checks. `read_bytes` validates ranges before allocating string/data
   buffers, addressing corresponding nested-container gaps as well as outer Maps.
4. Component adapters previously used `CanonicalAbiConfig::default()`, ignoring Engine host-value budgets.
   Every adapter in each instantiation, including nested instances, now inherits Engine limits. Memory width,
   string encoding, and callback ABI still follow component canon options, not host defaults for independent WIT layout queries.

Budgets retain existing per-dynamic-container/string and type-depth limits; no new cumulative per-call memory
budget API is added. Reportable capacity/allocation failures from `try_reserve_exact` become Canonical ABI errors.
Global OS exhaustion was not simulated, and survival under all OS memory pressure is not promised.

## Runnable evidence

Each [integration test](../crates/wasmd/tests/map_abi.rs) runs under interpreter and Cranelift Engine
configurations, then again in a separate build without the Cranelift feature. WAT is encoded with the pinned
local toolchain and actually executes Core memory, realloc, and canon lift/lower; host passthrough is not substituted for ABI evidence.

| Test scope | Actual assertion |
|---|---|
| host → guest → host | memory32/64, 11 key types, u64 value alignment/padding, integer boundaries, Unicode |
| guest → host → guest | Map arguments and indirect result areas of lower imports; lift back to host |
| Nested dynamic values | Map<string, Map<u32, list<u8>>>, empty containers, duplicate keys, non-ASCII, empty strings |
| String encodings | UTF-8, UTF-16, compact UTF-16 with both synchronous memory widths |
| guest → guest | Independent memories, 32→64 and 64→32, UTF-8↔UTF-16, equal results after reallocation |
| Invalid guest results | Empty Map pointers, alignment, end bounds, oversized lengths, u64 multiply/address overflow; nested-list bounds, invalid UTF-8 |
| Host budgets | Excess Map/list counts or string lengths; guest realloc/post-return counters remain zero |
| realloc failure | Inner string realloc traps after outer pair allocation; no post-return, call state ends under existing rules |
| Invalid host results | Wrong types trap; components crossing lower remain poisoned and reject reentry |
| future/stream payloads | Map<string,list<u8>> crosses components in memory32; duplicates preserved, zero endpoints after loops |
| Cancellation | Cancelling queued future/stream writes does not read corrupt unconsumed Maps; active Map calls cancel cooperatively, then poisoned instances reject reentry |
| Own resource | [Map resource future](../crates/wasmd/tests/fixtures/map-resource-future.wat) transfers through a future, consumer drops it, old handles reject |
| post-return | Once per successful echo, not once per Map entry |

[Internal tests](../crates/wasmd/src/component_runtime/map_tests.rs) additionally verify:

- If the first owned Map resource moves but a later handle is invalid, the transfer rolls back completely.
  No transfer tokens remain; releasing the original handle drops the host payload exactly once.
- A Map borrow loan keeps its owner alive; releasing pending-work holders allows owner collection.
- Direct `store_map` calls bypassing public argument entry still reject budgets before realloc/memory requirements.
- Exact byte limits, u64 multiplication overflow, and host-capacity overflow return errors without enormous real allocations.

Per-call rollback/free of guest allocator space is not promised after success/failure. The pinned Canonical ABI
OOM path traps and provides no general nested-realloc rollback protocol. This phase verifies resources, loans,
endpoints, and call state; guest memory remains instance-owned, without fabricated guest free calls.
The targeted matrix does not cover every future/stream memory64 combination; memory64 evidence comes from real synchronous calls.

## Reproduction

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/check-m28-3.ps1 `
  -PythonExecutable C:\path\to\python.exe `
  -WasiSpecRoot D:\code\wasmd\target\wasi-0.3.1-m28 `
  -ComponentSpecRoot D:\code\wasmd\target\component-model-d98a0c4
```

Windows gates run serially with `--locked -j 1`: 12 official-object/clean-checkout identities, 10 dual-backend
integration tests, 4 internal tests, all-features regressions across 11 related crates, interpreter-only targeted
tests, strict Clippy for both feature builds, fmt/diff, and locked component suites. Dependencies/MSRV and M17
dispute/skip inventories are unchanged. Full Core and Linux/macOS matrices follow later in M28; two-backend tests
in this phase do not establish platform acceptance.

## This round's results

Windows x86_64 / Rust 1.85.1 / LLVM 19.1.7; all local gates passed:

| Gate | Result |
|---|---|
| Baseline checker, official source identity | 3 self-tests passed; 12 objects and two clean checkouts verified |
| Dual-backend Map execution tests | 10 passed / 0 failed / 0 ignored; each traverses both engines |
| Internal Map resource/boundary tests | 4 passed / 0 failed / 0 ignored |
| 11-crate all-features regressions | 541 passed / 0 failed / 2 ignored, 54 targets (including targeted/doc-tests) |
| Build without Cranelift | All 10 Map execution tests passed |
| Strict Clippy | all-features and interpreter-only builds passed |
| fmt / diff check | Passed |
| Component sync | 29 files, 1118 passed, 0 failed/disputed/deferred/skipped |
| Component async | 35 files, 259 passed, 0 failed/deferred/skipped, 55 existing exact disputes |

The two ignored tests are existing manual release-cost tests: CLI `diagnostic_encoding_cost_evidence` and
Cranelift `native_release_benchmark`, not newly skipped Map tests. The 55 disputes remain constrained by M17's
revision/file hashes/exact locations, without expanded exemptions or counting them as passes.

Raw output: `target/m28-3-c1cd5c446bce4f38a6141f8774a56d8d`.
[Log archive](acceptance/m28-3-windows-x86_64.zip), SHA-256:
`bd0a278849d884b5396c039850f4b7ebf7bc5bc481f708bc19f6543bb84026c5`.
Includes environment, all gate logs, component reports, upgrade inventory, and related source SHA-256 hashes;
excludes builds. PowerShell `NativeCommandError` wrappers may come from normal stderr; actual exit codes govern.
Targeted-test findings and one Clippy empty-string syntax issue were fixed before the complete gate, which had no failures.

M28.3 local phase acceptance is complete. Next: **M28.4 annotations and linking semantics**.
No commits, pushes, or GitHub Actions runs occurred; WASI 0.3.0 host version and default permissions are unchanged.
