# M25.3 Acceptance: ABI Guards and Native SDK Candidates

> Date: 2026-09-07. Implementation and Windows/Linux x86_64 local acceptance complete; **macOS testing pending**.
> No commits, pushes, remote CI, or SDK publication. M25.3 has not met all Windows/Linux/macOS exit criteria.
> Later decision: the user confirmed Actions credits were exhausted and allowed local M25.4 work while retaining pending macOS acceptance.

## Implemented scope

Independent `wasmd-c-api-tools` generates headers from Rust ASTs and public contract templates, checks the independently committed ABI 1.1 baseline, and detects parameter/callback/status/layout/version drift. Generation cannot reset the baseline. ABI remains 1.1 with 18 entry points; C API execution/default permissions are unchanged. New `syn`/`sha2` tooling dependencies reuse existing pinned versions and stay outside the runtime library graph.

Added Rust layout tests, C11/C++17 static assertions, and Windows/Unix dynamic/static consumer gates inspecting actual dependencies and shared exports. SDK tooling refuses existing directories, creates per-file SHA-256 manifests, and rejects corruption, missing/duplicate entries, unsafe paths, and extra files. See [M25.3 generation/distribution contract](M25_3_ABI_AND_DISTRIBUTION.md) for usage and boundaries.

## Complete Windows gates

Environment: x86_64-pc-windows-msvc, Rust 1.85.1, VS 2022 MSVC x64.
Reproduction (serial Cargo `--locked -j 1`):

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/check-m25-3.ps1
```

| Check | Measured result |
|---|---|
| Workspace all-features | **647 passed / 0 failed / 2 existing ignored**, 76 test/doc targets |
| wasmd/runtime/observability/c-api no-default-features | **365 passed / 0 failed / 0 ignored**, 32 targets |
| C API interpreter stress | **20 × 19 passed**: 17 unit + 1 ABI layout + 1 corpus replay |
| C API all-features stress | **20 × 19 passed**, relevant units cover interpreter/Cranelift |
| Tool tests | **6 passed**, included in workspace totals |
| Workspace all-targets/all-features Clippy | `-D warnings` passed |
| C API no-default-features/all-targets Clippy | `-D warnings` passed |
| rustdoc, fmt, git diff --check | Passed |
| Header and independent inventory | ABI 1.1 / 18 exports match |
| Default/Cranelift native libraries | Each: 2 examples × C11/C++17 × dynamic/static, **16 process checks** total |
| Core interpreter / Cranelift | Each: **258 files / 65,294 passed directives** |
| Threads interpreter / Cranelift | Each: **13 files / 551 passed directives** |

All four specification reports have zero failed/disputed/deferred/skipped.
Core revision: `fc209c5ed8afc4dfeb9252024d217da3376c7a6f`, manifest SHA-256:
`c423f43190b91ce64a98aeb01124ec4f453bb16e201cc88dc29078321d198b23`.
Threads revision: `cc535ada1aa21cfaa3cabf3ac73b89acef78a0a0`, clean worktree.
Gates compile a real Rust DWARF fixture and use the existing Rust specification runner; not every case is reexecuted through C ABI.

Ignored tests remain `diagnostic_encoding_cost_evidence` and `native_release_benchmark`. None were added, and release-cost tests not rerun are excluded from pass counts.

## Native Linux gates

Environment: local Docker, Linux x86_64 GNU, Debian GCC 12.2, existing `wasmd-fuzz-tool:latest` image:
`sha256:7f8e09425b54b30bb72b07ac58624a133865088b7f6bd2833efa4b7f02a2938b`.
Actual toolchain: `nightly-2026-08-25`, rustc `1.100.0-nightly (e7769602a 2026-08-24)`, not default Rust 1.85.1. This does not establish Linux MSRV, full-workspace acceptance, or release performance.

Interpreter and Cranelift configurations each passed **19 C API + 6 tool tests**, builds, and ABI checks, plus 8 native-consumer checks each, **16 total**. `readelf` confirmed dynamic consumers depend on the SO and static consumers do not; `nm` confirmed 18 baseline exports. Static consumers still use system shared libraries.

The newer nightly warns that existing `Atomic::fetch_update` is deprecated; tests/builds succeeded. The API was retained for Rust 1.85.1 compatibility; Linux `-D warnings` success is not claimed.

Final container reproduction (fresh SDK/native directories for each configuration):

```sh
# Mount the repository read-only at /workspace and independent writable build storage at /build.
# Use bash -c with RUSTUP_TOOLCHAIN=nightly-2026-08-25,
# CARGO_TARGET_DIR=/build/target, and CARGO_HOME=/build/cargo.
cd /workspace
# Use --no-default-features for interpreter; --all-features for Cranelift.
cargo test -p wasmd-c-api -p wasmd-c-api-tools --no-default-features --locked -j 1
cargo build -p wasmd-c-api -p wasmd-c-api-tools --no-default-features --locked -j 1
/build/target/debug/wasmd-c-api-tools check
native=$(mktemp -d)
mkdir "$native/libs"
cp /build/target/debug/libwasmd_c_api.a /build/target/debug/libwasmd_c_api.so "$native/libs/"
bash scripts/check-c-api-linkage.sh "$native/libs" "$native/results"
/build/target/debug/wasmd-c-api-tools bundle /build/target/debug /build/sdk-new interpreter
/build/target/debug/wasmd-c-api-tools verify-bundle /build/sdk-new
```

Use `cranelift` for that configuration's packaging argument. Final linking ran on container temporary storage, then logs copied to `/build/native-*-final`, avoiding large debug-static-library I/O on Windows bind mounts. Earlier interrupted direct-mount links are excluded from success evidence. Archives contain final test/build logs and completed consumer logs from `fast-*.log` and `native-*-final`.

Native examples select interpreter; corresponding Rust C ABI tests cover Cranelift. Consumer smoke tests do not mean every combination executed JIT. Successful examples print:

```text
wasmd C ABI v1: answer=42
wasmd C ABI v1.1: host=42 memory=ok
```

## SDK candidate verification

All three local candidates completed `bundle` and `verify-bundle`. Digests below hash **MANIFEST.sha256 itself**, not the directory or an archive:

| Candidate directory (relative to repository root) | Manifest SHA-256 |
|---|---|
| `target/m25-3-sdk-windows` (Windows / Cranelift) | `fc94690f02e1d71d25ef18421f197494a628e49429910a90fddd3841a7566740` |
| `target/m25-3-linux/sdk-interpreter` (Linux / interpreter) | `f5f976402a65817787664bb01688493ed8ae2e1ec7ad88fe5f1ac651c72fe4e2` |
| `target/m25-3-linux/sdk-cranelift` (Linux / Cranelift) | `3ee593694e3b138fc9b7594e452d5c1bddecc2bdf1b0fcda08e5d67ed7f11ef5` |

These unsigned development SDKs are not formal releases: signatures/provenance and exact-build third-party license/NOTICE/SBOM review remain absent. BUILD.txt records packaging host, toolchain, and caller-declared configuration, not authenticated binary provenance. SHA-256 verifies integrity, not manifest trust.

## Evidence and remaining acceptance

Raw Windows logs: `target/m25-3-acceptance`.
Raw Linux logs: `target/m25-3-linux/final-*.log`, `fast-*.log`, `native-*-final`.
[Windows/Linux text evidence](acceptance/m25-3-windows-linux-x86_64.zip) contains 178 logs, specification reports, and SDK BUILD/manifest files, excluding large libraries/executables.
Archive SHA-256: `161565f07dee799326b8e0c3664278c2179d469971afcaf4141833d3fb2e8f0c`.

`.github/workflows/c-api.yml` configures six Windows/Ubuntu/macOS × interpreter/Cranelift jobs with ABI/tool tests, real dynamic/static consumers, SDK verification, and uploads, but **no run records**. No local macOS environment exists; Linux success or Darwin scripts are not macOS passes. After authorized commit/push, run the workflow and inspect architectures, all six results, and SDK artifacts. Complete macOS evidence and fix findings before closing M25.3 and proceeding to M25.4 under the original plan.

Extended fuzzing/ASan/Miri, 32-bit support, release ABI costs, Component/WASI C bindings, async callbacks, live library unloading, and final ABI freeze remain outside this completion claim.
