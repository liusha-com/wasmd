# M27 Local Acceptance (2026-09-08)

This document preserves the original v1 acceptance conclusions. See the [M27.5 record](M27_5_CALIBRATION.md)
for later v2 calibration, minimized reproductions, and CI additions. Here, "final" refers to the final v1 measurements at that time.

M27.1–M27.4 collection, statistical rules, interoperability vectors, and PR workflows are implemented; M27.5
remains incomplete. No commits, pushes, Actions runs, or contacts with other project maintainers occurred.
Outstanding M25/M26 requirements remain independent.

## Final results

| Item | Result |
| --- | --- |
| Rust fmt / strict probe Clippy | Passed |
| Statistics/build-identity unit tests | 9 passed |
| Interoperability classification unit tests | 2 passed |
| Injected stale CLI hash | Rejected before collection, status=invalid, exit 3 |
| Workflow actionlint 1.7.12 | Passed |
| Final Windows base/head pairs | 21 pairs; 6 metrics passed, instantiation inconclusive, exit 2 |
| Linux four-runtime default modes | 44 match / 0 difference |
| Windows four-runtime default modes | 43 match / 1 difference (WAMR OOB) |
| Windows WAMR explicit interpreter control | 44 match / 0 difference, reported separately |
| Linux RSS path | Successfully read probe peak RSS of 3,735,552 bytes; one functional smoke run, not a performance comparison |

### Final Windows performance samples

Baseline was clean HEAD `c39bb63` (full SHA in samples.json); candidate was the dirty workspace containing
cumulative M21–M27 changes. Both used identical probe sources, Rust 1.85.1, and release/default configuration,
with both baseline and candidate CLIs explicitly built. Differences cannot be attributed entirely to M27.

| Metric | Median paired ratio (head/base) | Status |
| --- | ---: | --- |
| compile | 1.079 | pass |
| instantiate | 0.912 | inconclusive |
| invoke | 1.040 | pass |
| GC full collection | 0.933 | pass |
| probe peak RSS | 1.032 | pass |
| HTTP latency | 1.036 | pass |
| HTTP server peak RSS | 1.010 | pass |

Instantiation's larger relative MAD was 0.16544, exceeding the fixed 0.15 noise limit. Despite a median ratio
below 1, it was not marked passed and no performance gain was claimed. Offline recomputation still returned
exit 2. Thresholds were not relaxed, the metric was not removed, and final comparisons were not repeatedly rerun
to obtain a green result. Long-term stable-runner calibration remains in M27.5.

Final probe source SHA-256:
`2e313218bcbbddfb4523f3bc8ea5a57d2d8c2eb2f5c2898decb87866b03276ec`.
Final Windows CLI SHA-256:
`f8bd7bb7514f9463edfb0f9f37d3d2baab02b8ee8d0903bc1be6290e43e0677c`.
Build manifests were verified before collection; probe, CLI, lock, and workload hashes were checked again afterward.

### Interoperability

Wasmtime 48.0.1, WAMR 2.4.5, and Wasmer 7.4.0 used pinned release packages and SHA-256 hashes. Actual executable
hashes, versions, full commands, per-case input hashes, stdout, and stderr are retained. Linux ran through Docker
Desktop x86_64, with Wasmd built using nightly-2026-08-25; Windows used Rust 1.85.1. Linux behavioral verification
does not substitute for Linux MSRV or GitHub CI evidence.

Linux Wasmtime guest traps directly exited 134 rather than receiving SIGABRT; direct Python Popen signal exits
are negative. The initial classifier incorrectly treated all positive values >=128 as signals. After correction,
all three traps matched expectations, with added regressions for 134, negative values, and Windows exception statuses.

The Windows WAMR default/LLVM-JIT OOB difference reproduced in the final workspace, with `--interp` controls
recorded separately; see [known differences](M27_KNOWN_DIFFERENCES.md). Linux default WAMR did not show this
difference. Root causes, security impact, and other-version behavior were not inferred.

## Preparation-stage corrections

- An initial 15-pair self-control passed, but HTTP used an existing CLI whose source identity was unproven.
  Two initial base/head trials shared this gap and **are excluded from final source-performance conclusions**.
  After explicitly rebuilding the CLI, build-manifest matching and stale-binary rejection tests were added, followed by 21 new pairs.
- Initial pairs overlapped tool-package extraction; noise alerts are retained. Both builds and tooling were ready before final collection.
- Container Python 3.11.2 lacked tarfile's data-filter argument. Extraction was changed to regular files/directories
  only, with path checks and link/device rejection; download digest verification remains. Retries reuse only verified packages.
- The initial local Linux snapshot omitted spec/threads-files.sha256, causing a CLI build failure; completing spec
  fixed it. This was not a failure of a full GitHub checkout, and the first failure is not counted as a pass.

## Reproduction

Local policy gate (Python path is configurable):

```powershell
pwsh -NoProfile -File scripts/check-m27.ps1 -Python python
```

Run `build_performance.py` for the workflow's two independent checkout paths, then `performance_run.py`.
Both `--base-build-info` / `--head-build-info` manifests must match their binaries. See
`.github/workflows/governance.yml` for full argument templates; no system PATH changes are required.

Interoperability (build CLI and probe first):

```text
python scripts/fetch_interop.py --manifest spec/interop/runtimes.json --output target/m27-tools --platform windows
python scripts/interop.py --vectors spec/interop/vectors.json --encoder target/release/wasmd-governance-probe.exe --wasmd target/release/wasmd.exe --tools target/m27-tools/tools.json --output target/new-interop
```

Linux uses `--platform linux` and binary names without `.exe`. WAMR control experiments add
`--wamr-mode interp` and use a new output directory; they must not overwrite default experiments.

## Open exit criteria

- Actual GitHub workflow runs against PR base/head and required merge-check configuration.
- Consecutive samples on fixed runners, instantiation-noise disposition, and threshold calibration.
- Maintainer review and disposition of the Windows WAMR difference; no automatic reporting or exemptions.
- Expanded workloads/proposal coverage; the current 11 vectors are not complete specification interoperability.

## Evidence archive

[Raw samples, matrices, and code identity](acceptance/m27-local-governance.zip).
SHA-256: `4c5f16900d91aabda37d2dfd26713ddd24a8c5989e659a30dfbe7a153aa5c752`.

Includes final 21-pair performance samples, build manifests/logs, per-case Linux/Windows matrices and Wasm inputs,
WAMR mode controls, stale-build rejection, unit-test/Clippy/fmt/actionlint logs, and script/workload copies.
`exploratory/` separately retains initial measurements and exit-classification results excluded from final conclusions.
Third-party runtime packages and host executables are excluded; reacquire them from fixed pins.
