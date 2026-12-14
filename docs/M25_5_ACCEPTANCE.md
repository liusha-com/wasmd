# M25.5: ABI Audit, Lifecycle Stress, Fuzzing, and Cost Acceptance

Date: 2026-09-07. **Local engineering deliverables verified; final M25.5 exit criteria remain incomplete.** M25.3 macOS acceptance remains pending; short sanitizer campaigns are not extended fuzzing. No commits, pushes, or GitHub Actions; previous M25.1–M25.4 archives are preserved.

## Deliverables

- [ABI 1.1 audit/policy](M25_5_ABI_AUDIT.md): all 18 entries, error/ownership/version policies; release freeze remains a candidate awaiting sign-off, without runtime/FFI execution changes.
- [Lifecycle tests](../crates/wasmd-c-api/tests/lifecycle.rs): 4 OS threads × 128 replays; all 256 slots remain usable after 1,024 failed compilations and recover after release.
- [Shared fuzz driver](../fuzz/fuzz_targets/c_api_driver.rs): numeric bits, memory bounds/growth, three release orders, explicit import success/failure/bad-result/reentry, early Store release.
- [Linux ASan runner](../scripts/fuzz-c-api.sh): bounded duration/input/RSS/per-case timeout, isolated corpora, toolchain/lock/binary hashes; fuzz workspace adds Cranelift and an independent lock.
- [Real C DLL cost baseline](M25_5_C_API_COST_EVIDENCE.md): 9 cases × 30 batches × 2 backends, complete-cell validation, 9 corrupt-report negatives.
- [Full acceptance checks](../scripts/check-m25-5.sh): independent M25.5 output, preserving prior logs.

## Windows x86_64 measurements

Rust 1.85.1 / MSVC; all Cargo operations serial with `--locked -j 1`.

| Check | Result |
|---|---|
| Workspace all-features | 649 passed / 0 failed / 2 existing ignored, 77 targets |
| Interpreter-only facade/runtime/observer/C API | 367 passed / 0 failed, 33 targets |
| C API all-features stress | 20 rounds, 21 passed each |
| C API interpreter-only stress | 20 rounds, 21 passed each |
| C11/C++17 dynamic/static consumers | 16 native probes passed across two configurations |
| ABI inventory/header | Passed, ABI 1.1 / 18 entries |
| Strict Clippy (both configurations), rustdoc, fmt, diff | Passed |
| Core interpreter / Cranelift | Each: 258 files / 65,294 passed directives |
| Threads interpreter / Cranelift | Each: 13 files / 551 passed directives |
| Existing installed Python wheel regressions | 32 tests per backend passed; real spawn probes passed each |

Each C API round has 17 unit + 1 ABI + 1 corpus + 2 lifecycle = 21 tests, with no added doc tests. Two existing ignored tests are explicit cost tests, not new skips. All specification reports have zero failed/disputed/deferred/skipped. Core pin `fc209c5ed8afc4dfeb9252024d217da3376c7a6f`, manifest SHA-256 `c423f43190b91ce64a98aeb01124ec4f453bb16e201cc88dc29078321d198b23`; Threads pin `cc535ada1aa21cfaa3cabf3ac73b89acef78a0a0`, clean source. Python wrappers/wheels were not changed/rebuilt; this reuses M25.4 follow-up installation.

## Linux x86_64 ASan measurements

- Docker `wasmd-fuzz-tool:latest`, image ID `sha256:7f8e09425b54b30bb72b07ac58624a133865088b7f6bd2833efa4b7f02a2938b`.
- Rust `nightly-2026-08-25` / 1.100.0-nightly, LLVM 23.1, cargo-fuzz 0.13.2, libfuzzer-sys 0.4.13; both backends in one harness, ASan build 10 minutes 43 seconds.
- seed 2505, max_len 4096, timeout 10 seconds, rss_limit_mb 2048, max_total_time 600 seconds.
- **601 seconds / 76,746 executions / exit 0**, average 127 exec/s, peak RSS 498 MiB. No sanitizer reports or crash/timeout artifacts; artifacts directory empty.
- Final libFuzzer cov 14,160, ft 18,754, active corpus 166 / 70 KiB; on-disk corpus 170 files / 72,881 bytes including retained seeds, a different accounting scope. Initial directory: 4 control seeds plus README.md, 5 files / 1,391 bytes.
- Binary SHA-256: `41b3742f7c667dfd658ac422edb3f6198c40540fa93056ff321060944715a528`.
- Fuzz lock SHA-256: `12dc4764dfcd57fab6bee7058e37c99544af57211a9ae7c100abe7c5498fee6a`.
- Snapshot/current driver SHA-256: `1d2718bbfc218d49425441c15c6075f8930fb75e44f37667c0f47fb75b7853a1`.

Initially, offline preparation lacked dependencies and never started a campaign; dependencies for the independent lock were supplied before rebuilding. After a successful build, editing the bind-mounted script during execution interrupted shell reading before fuzzer startup. The **same built binary with recorded hash** was then run directly for 601 seconds. Preparation failures are not passes. Final scripts separately passed syntax/lock metadata checks; uninterrupted rerunning of the complete final-script build is not claimed.

For reproduction, first copy complete sources/scripts to an unchanged snapshot. On Linux x86_64 with cargo-fuzz installed, set `RUSTUP_TOOLCHAIN=nightly-2026-08-25` and run from its root:

```bash
bash scripts/fuzz-c-api.sh 3600 /absolute/new-campaign-directory
```

The nightly-resolved fuzz lock differs from root Release dependencies; results do not prove Rust 1.85 MSRV or identical-Release-graph sanitizer coverage. The Rust harness calls the C ABI rlib with valid owned buffers, not Windows DLL-loader fuzzing or arbitrary bad-pointer validation. JIT guest code is not automatically ASan-instrumented. Backend/callback modes correlate through the first byte: success/bad-result use interpreter, failure/reentry use Cranelift. **Full combination coverage is not claimed**; dual-backend units remain separate. One seed for ten minutes cannot establish long-term stability or shared-thread safety.

## Remaining exit criteria

- [x] Candidate ABI audit, lifecycle/error stress, real C costs, full Windows regressions.
- [x] Bounded Linux ASan with traceable corpora/locks/binary identities.
- [ ] Multiple seeds, hours/overnight campaigns, failures/timeouts/limits and minimized reproductions.
- [ ] macOS native C/C++ dynamic/static libraries and Python acceptance, inherited from M25.3 without waiver.
- [ ] Confirm release freeze after gathering evidence; signatures/SBOM/provenance reviewed separately.

Thus **M25.5 and parent M25 remain unchecked** in the roadmap; completion of M25 before M26 is not claimed.

## Evidence archive

[Raw evidence](acceptance/m25-5-windows-linux-x86_64.zip), 304 files.
SHA-256: `60942e0f023d4ddf14c8a614861b68e9acb23a06e7a0de6696c2463c61cd2607`.
Includes Windows/Python logs, specification reports, final isolated CSV/JSON, build environment, fuzz lock/metadata/corpora, and source identities. Excludes DLL/EXE and sanitizer build directories. Hashes record binary identity, not cross-toolchain byte reproducibility.

To repeat the Windows run, supply the pinned Core and Threads checkouts and install
`wasm32-unknown-unknown` for the Core fixture.

```bash
bash scripts/check-m25-5.sh --core-spec-root ../spec --threads-spec-root target/threads-spec --stress-rounds 20
```

This script does not automatically run Python, Linux ASan, or C Release benchmarks. Their evidence/reproduction are in [Python follow-up](M25_4_FOLLOWUP_ACCEPTANCE.md), above, and [cost documentation](M25_5_C_API_COST_EVIDENCE.md).
