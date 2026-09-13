# M28.2: Map Types and WIT Contract

Date: 2026-09-10. Related: [M28 plan](M28_WASI_031.md). This phase covers type validation and metadata.
Map Canonical ABI execution, memory budgets, and failure cleanup remain in M28.3; the WASI host is still 0.3.0.

## Specification and implementation

Component Model revision `d98a0c4553fba25d707810777a589bf17a068db6` is unchanged. In addition to M28.1 text
identities, the upgrade inventory adds `design/mvp/WIT.md` Git blob
`f7c58af7c6a56456fe10042e4cfaf23837a8ff8f`; the checker now verifies 12 objects.

- [Explainer type syntax](https://github.com/WebAssembly/component-model/blob/d98a0c4553fba25d707810777a589bf17a068db6/design/mvp/Explainer.md#type-definitions):
  keys are limited to bool, eight signed/unsigned integer types, char, and string. Map constructors are not type-equivalent to lists of pairs.
- [Binary](https://github.com/WebAssembly/component-model/blob/d98a0c4553fba25d707810777a589bf17a068db6/design/mvp/Binary.md):
  `0x63` is followed by key/value valtypes; keys may reference valid primitives by type index.
- [WIT](https://github.com/WebAssembly/component-model/blob/d98a0c4553fba25d707810777a589bf17a068db6/design/mvp/WIT.md):
  `kt` in `map '<' kt ',' ty '>'` lists direct primitive tokens only, excluding named types. Thus
  `type key = string; map<key, u8>` is rejected, while Map aliases, cross-interface use, and value aliases are valid.

Targeted negatives revealed that `wasmparser 0.254.0` checks the existence of both Map operands but not key
restrictions. After upstream validation succeeds, Wasmd now scans the entire resolved defined-type arena to
reject invalid keys. The scan includes unexported types in closed component/instance scopes, preventing
bypasses through public-metadata-only inspection. Upstream resolves aliases to actual type identities;
valid values are not subject to extra key constraints.

The scan is O(allocated type count), with no extra type graph, recursive expansion, or guest execution.
It uses the pinned parser's public but doc-hidden `TypeIdentifier::from_index` API. Dependency upgrades must
recheck contiguous arena indexing/retention semantics and rerun closed-scope regressions. The supplemental
diagnostic is `invalid map key type: expected bool, integer, char, or string`; its offset is the validation
end position (end of file), not a claimed precise key-token location. Existing parser errors retain original
offsets. WIT errors retain paths and Parse/Resolve categories, without new line/column guarantees.

The outer validation profile changes from `WasmFeatures::all()` to an explicit feature list. A snapshot test
confirms identical bits to 0.254.0's previous set; nested names remain disabled. Existing experimental features
serve the locked reference suite, not WASI-required features or execution claims. Future parser bits will not
activate automatically. Cargo.lock, MSRV, Core profiles, host grants, and existing async behavior are unchanged.

## Targeted matrix

| Scope | Assertion |
|---|---|
| Binary keys | Accept 11 primitives × direct/type-index forms; reject 17 invalid key categories × direct/index forms |
| Raw binary | Exact `0x63` metadata; reject invalid primitive/index, missing value, invalid value index |
| Aliases / nesting | Preserve outer aliases, instance-export aliases, nested Maps; closed unexported scopes cannot bypass checks |
| Values | 16 valid value categories including floats, containers, future/stream, own/borrow are not rejected by key rules |
| Type equivalence | Equal nested Map structures instantiate; different keys/values and list-of-pairs are inequivalent in both directions |
| WIT | 11 primitive keys accepted; 17 invalid categories and named keys rejected; Map aliases and cross-interface use preserve identity |
| CLI | inspect JSON retains keys/values, nested arena IDs, alias references; invalid WIT/components fail validation |
| Feature profile | Exact bit snapshot, no new bits, nested names remain disabled |

Test entry points: [Component](../crates/wasmd-component-validation/tests/map_contract.rs),
[WIT](../crates/wasmd-wit/tests/map_contract.rs), [CLI](../crates/wasmd-cli/tests/map_contract.rs),
[profile](../crates/wasmd-component-validation/src/features.rs).
14 integration tests plus 1 profile unit test; looped matrix cases are not inflated into independent test counts.
The existing duplicate-key preservation probe remains an M28.1 regression; no sorting, deduplication, or duplicate-key traps were added.

## Reproduction and acceptance

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/check-m28-2.ps1 `
  -PythonExecutable C:\path\to\python.exe `
  -WasiSpecRoot D:\code\wasmd\target\wasi-0.3.1-m28 `
  -ComponentSpecRoot D:\code\wasmd\target\component-model-d98a0c4
```

Gates use independent GUID output directories and serial Windows `--locked -j 1`. They first verify clean
official-source identities, then run targeted tests, eight related crates, strict Clippy, fmt/diff, and
sync/async component suites. Upstream files, M17 dispute identities, and skip/deferred sets are unchanged.

Local acceptance completed on Windows x86_64 / Rust 1.85.1 / LLVM 19.1.7:

| Gate | Result |
|---|---|
| Baseline checker and source identity | 3 self-tests passed; 12 objects and two clean checkouts verified |
| Targeted integration tests | 14 passed / 0 failed / 0 ignored |
| Eight-crate regressions (26 targets, including doc-tests) | 144 passed / 0 failed / 1 ignored; includes targeted/profile tests |
| Strict Clippy, fmt, diff check | Passed |
| Component sync | 29 files, 1118 passed, 0 failed/disputed/deferred/skipped |
| Component async | 35 files, 259 passed, 0 failed/deferred/skipped, 55 existing exact disputes |

The sole ignored test is CLI `diagnostic_encoding_cost_evidence`, an existing manual release-cost sampler
requiring an explicit output environment variable and unrelated to Map contracts. No new ignored tests were added.
The 55 async disputes still match M17's exact revision/file hashes, with no new or expanded exemptions. They
are not counted as specification passes; this reference regression is not a full WASI 0.3.1 conformance claim.

The first gate stopped when Clippy found an unnecessary raw-string `#` in a test. Only string syntax changed;
Clippy passed on rerun, followed by fmt/diff, builds, and both suites. The eight-crate regression was not repeated
for this formatting fix. Gate scripts additionally lock suite totals to reduce omitted-file or added deferred/skip risk.

Raw logs: `target/m28-2-3d2649b4a2634df0bb70d79ea1b96650`.
[Logs and inventory archive](acceptance/m28-2-windows-x86_64.zip), SHA-256:
`250c459f1c1bc59ab933e8848c52b6ffd6baf7b2e31c4c0c8ac92c87c4faa147`.
Historical PowerShell `NativeCommandError` wrappers come from normal stderr; gates use actual exit codes.
Linux/macOS and full dual-backend Core suites were not run. Map ABI, platform acceptance, and WASI 0.3.1
support claims remain in later phases. Next: **M28.3**. No commits, pushes, or GitHub Actions runs occurred.
