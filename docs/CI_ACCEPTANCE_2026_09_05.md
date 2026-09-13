# Cross-platform CI acceptance — 2026-09-05

## Revision and runs

The accumulated runtime work was pushed to `fengmao/wasmd` on `main` as
`c7342900d7c450896ae7695b628ff7bdcd2d7421`. Follow-up fixes are included in
`c39bb63fac2368a2923c9a5791b558c5a0eaa3da` (the last change repairs test-fixture
allocation; runtime fixes were already included in `13eadaa7c8f09423ff65b31e9e8b3ba58813448c`).

Acceptance of that latest code revision is **in progress**, not yet a completed release gate:

- [Native backend acceptance](https://github.com/fengmao/wasmd/actions/runs/33958703838)
- [Rust quality and specification CI](https://github.com/fengmao/wasmd/actions/runs/33958703849):
  **success**; Linux, Windows and macOS formatting/strict Clippy/all-feature tests, plus pinned
  Core and synchronous Component Model conformance, all passed.
- [Security checks](https://github.com/fengmao/wasmd/actions/runs/33958703835): **success**;
  dependency audit/policy, fuzz smoke, Miri and AddressSanitizer all passed.

Native matrix (each runs optimized execution, lifecycle/HTTP tests, both Core backends and
measured benchmarks):

| Host | Runner | Job | Result |
|---|---|---|---|
| Linux x86_64 | `ubuntu-24.04` | [Job](https://github.com/fengmao/wasmd/actions/runs/33958703838/job/101286645957) | Success |
| Linux ARM64 | `ubuntu-24.04-arm` | [Job](https://github.com/fengmao/wasmd/actions/runs/33958703838/job/101286646035) | Success |
| Windows x86_64 | `windows-2022` | [Job](https://github.com/fengmao/wasmd/actions/runs/33958703838/job/101286645924) | Pending |
| macOS ARM64 | `macos-15` | [Job](https://github.com/fengmao/wasmd/actions/runs/33958703838/job/101286645993) | Success |
| macOS x86_64 | `macos-15-intel` | [Job](https://github.com/fengmao/wasmd/actions/runs/33958703838/job/101286646044) | Pending |

Superseded runs were cancelled after diagnosis to release runner capacity. The three workflows
now automatically cancel older runs of the same workflow/ref. Failed gates were not removed,
ignored or changed into successful checks.

## Issues found by remote execution

1. **Windows specification checkout changed bytes.** Git's `core.autocrlf=true` checkout
   reproduced the failing content manifest exactly:
   `0b80a8f8b7f73a0aa1ede0901adf642714c11e61a33620add3c138ca0f99b434`.
   An independent checkout with conversion disabled passes the unchanged locked manifest
   `c423f43190b91ce64a98aeb01124ec4f453bb16e201cc88dc29078321d198b23`.
   Workflow-scoped Git configuration preserves the original bytes without changing user or
   global machine settings, expected hashes, file counts or the specification revision.
2. **Unix-only Clippy failures.** Windows errno constants and path normalization are now
   compiled only where used. Unix inode identity no longer compiles an unreachable fallback.
   Strict warning gates remain enabled; Windows WASI regression tests pass all 18 cases.
3. **Component revision typo.** The configured SHA had an extra trailing `d` (41 characters).
   The actual previously tested checkout and remotely fetchable upstream revision are
   `d98a0c4553fba25d707810777a589bf17a068db6` (40 characters). Code, CI, scripts and docs now
   agree, with a full-SHA regression. This corrects the identifier, not the normative content.
4. **Yanked lockfile entry.** Only `chacha20 0.10.1` was updated to non-yanked `0.10.2`, whose
   declared minimum Rust version remains 1.85. Audit warnings are still denied.
5. **ARM64 PIC JIT panic.** Cranelift 0.116.1's PIC JIT creates PLT stubs implemented only for
   x86_64. Both JIT entry paths now share target-appropriate configuration, enabling PIC only
   on x86_64. AOT object generation remains PIC. Cached code still rejects relocations and
   authenticates the full target/CPU/flags identity; checkpoint calls use explicit pointers.
   No ARM64 test, fuel check, signature check or fallback coverage requirement was disabled.
6. **Concurrent Windows fixture names.** The filesystem-stream test helper used only PID and
   a wall-clock timestamp, causing `AlreadyExists` when concurrent tests observed the same
   clock tick. An atomic suffix and exclusive directory creation now establish ownership;
   existing directories are skipped, never adopted. A fixed-clock concurrent regression
   passes eight consecutive rounds (128 independent directories). This changes test setup
   only; the filesystem implementation and guest assertions remain unchanged.

## Local follow-up evidence

- Full all-feature workspace: **374 passed, zero failed, one intentional release benchmark
  ignore**. Log: `target/ci-final-workspace-tests.log`.
- Corrected Component reference: synchronous **1,118 passed / 29 files**, asynchronous
  **259 passed / 35 files**, zero failures/skips; **55 existing normative disputes** unchanged.
  Reports: `target/ci-component-sync.md`, `target/ci-component-async.md`.
- Native regression: **12 passed, zero failed**, with the measured release benchmark run
  separately by the native workflow. Log: `target/ci-arm64-regression.log` (Windows host;
  this local run alone does not prove ARM64 execution).
- Strict Clippy checks for the changed code and final formatting/whitespace checks pass.
- Final source `c39bb63` rebuilt successfully with the unchanged standard ThinLTO release
  profile. The resulting Windows CLI SHA-256 is
  `E07967632C1140EAAE95D185669179E0703EDCFD3710DE737A9051C447DD5D65`.
- That executable passed another **306 real Registry HTTP requests** across fresh/pool/snapshot
  and 1/4 workers: every response was HTTP 200 with the same 11,228-byte UI, and final observed
  in-use/reserved-byte counters were zero. Four-worker p50 values were **18.27 / 18.56 / 19.17 ms**
  respectively, not evidence of a general application speedup. Snapshot reuse still covers
  only the eligible 1,184-byte helper image; the other embedded modules fall back normally.
  [Raw final-build HTTP measurements](benchmarks/m20-5-windows-x86_64-http-ci-release.json)
  preserve executable/module/body hashes and metrics. Fresh isolated data was used under
  this repository's `target`; production Registry data and inherited secrets were not used.

This work does not publish crates, tags, GitHub releases or change the registry repository.
