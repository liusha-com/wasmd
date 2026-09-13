# M26 Local Acceptance (2026-09-07)

See [M26_HARDENING.md](M26_HARDENING.md) for scope. M26.1–M26.4 code and gates are implemented; M26.5 and the
parent M26 remain open. Local smoke tests cannot replace extended ASan, native ARM64 CI, real release signatures,
or maintainer-participating drills. No commits, pushes, tags, or Actions runs were made in the user's repository.

## Passed checks

| Tested item | Result |
| --- | --- |
| Windows x86_64, types/binary/validation/runtime/wasmd tests | 414 passed, 0 ignored |
| Final precise-Trap assertions, local M26 gate | fmt, strict Clippy, 4 property/fault/stress tests, and related regressions passed |
| i686/QEMU user-mode emulation | Core 143 + embedding 40 + final hardening 4 = 187 passed |
| s390x/QEMU big-endian emulation | Core 143 + embedding 40 + final hardening 4 = 187 passed |
| ARM64/QEMU emulation | Core 143 + embedding 40 + final hardening 4 = 187 passed |
| Linux x86_64, final hardening | 4 passed |
| Linux x86_64, 256 MiB / no extra swap / offline container | 4 passed, exit 0, OOMKilled=false |
| Workflows | actionlint 1.7.12 passed for 4 modified/new workflows |
| Shell | Bash syntax and ShellCheck passed |
| Release inventory | Official SPDX 2.3 JSON schema, unique IDs, and dependency references passed for wasmd-cli / Windows target |
| Local security drill | Identity forwarding, signature-service rejection, archive tampering, and invalid-manifest rejection passed; signature service was mocked |

The full relevant Windows tests ran before `is_err` was tightened to exact Trap assertions. Final test code
passed the local gate, Linux, three emulated architectures, and low-memory gates again. Runtime implementation
did not change with the assertion refinement. Core means wasmd-types, wasmd-binary, wasmd-validation, and
wasmd-runtime; embedding means shared_memory, atomic_waits, and instance_pool. This table does not claim
a complete workspace or official specification-suite run.

Linux used Docker Desktop's Linux x86_64 kernel, Rust nightly-2026-08-25
(rustc 1.100.0-nightly e7769602a), and QEMU 7.2.22. ARM64 was emulated, not a native runner;
i686 also ran through a QEMU cross sysroot. GitHub workflow native i686 multilib and ARM64 configurations
remain unexecuted.

The low-memory container used Memory=268435456 and MemorySwap=268435456; the final run took about 0.23 seconds.
This verifies a bounded workload and rejection paths in a constrained container, not that all workloads fit within 256 MiB.

## ASan smoke

The final structure-aware driver ran three independent seeds from empty corpora, each with a 60-second budget and 61-second actual duration:

| Seed | Actual executions | Peak RSS | Exit |
| --- | ---: | ---: | ---: |
| 2601 | 50,160 | 453 MiB | 0 |
| 2602 | 51,326 | 454 MiB | 0 |
| 2603 | 50,872 | 455 MiB | 0 |

Total: 152,358 executions, no sanitizer failure reports or crash/timeout artifacts; all three artifact directories
were empty. The independent fuzz lock differs from the root lock, so these nightly results do not establish Rust
1.85 MSRV compatibility or the release dependency graph. The modified random runtime target also passed an ASan
build and 1,000-input smoke run; short inputs and an empty initial corpus do not guarantee meaningful guest execution coverage.

Runs used an unchanged container snapshot. `revision.txt` in fuzz output identifies an empty metadata commit
used for tooling in that isolated snapshot, not a new user-repository commit or release identity. The actual
repository base commit is archived separately; source identity comes from `sources.sha256`, driver hashes, and
lockfiles. Each of the final driver's three campaigns separately records arguments, metadata, locks, build logs,
run.log, exit-code, corpus, and binary hashes. Exploratory smoke using weaker initial `is_err` assertions is excluded above.

## Reproduction

Windows：

```powershell
pwsh -NoProfile -File scripts/check-m26.ps1
cargo test --locked -p wasmd-types -p wasmd-binary -p wasmd-validation -p wasmd-runtime -p wasmd --tests
```

For native/cross Linux execution, refer to `.github/workflows/hardening.yml`. Emulators use matching cross GCC,
Rust targets, `CARGO_TARGET_<TRIPLE>_LINKER`, and `CARGO_TARGET_<TRIPLE>_RUNNER`. Local i686 used
`qemu-i386 -L /usr/i686-linux-gnu`; s390x and ARM64 used `qemu-s390x -L /usr/s390x-linux-gnu`
and `qemu-aarch64 -L /usr/aarch64-linux-gnu` respectively.

Preparation failures are not counted as passes: after Linux crates.io TLS download failures, the local Cargo
registry index/cache was copied and builds ran with `--locked --offline`. i686 initially lacked a native loader;
execution succeeded after adding QEMU/sysroot. The independent fuzz lock initially lacked packages such as ipnet;
`cargo fetch --manifest-path fuzz/Cargo.toml --locked` supplied them before rerunning, without changing locked versions.

## Remaining acceptance

- Complete GitHub platform matrix, especially native ARM64; emulation does not waive native acceptance.
- Actual extended campaigns for 7 targets × 3 seeds × 2 hours and disposition of every failure.
- Real GitHub OIDC signatures for a candidate release, with independent consumer verification of repo/workflow/tag/commit
  and provenance/SBOM. These identity credentials cannot be fabricated locally.
- Maintainer-participating private reporting, response timing, remediation/withdrawal/disclosure drills, and sign-off.
- Outstanding M25 requirements remain independent. This milestone claims neither a SLSA level nor an ABI freeze.

## Evidence archive

[Raw logs and corpus](acceptance/m26-local-hardening.zip).
SHA-256: `6e2ebcfbf2fb5c2437d3b85c7b03df3f9c38bdf19727776ed17e36b631daef0b`.
The archive retains local gates; Core/embedding/final test logs for three architectures; low-memory configuration
and binary hashes; SPDX checks; local rejection drills; all three final fuzz campaigns; code copies; and source manifests.
Local test and fuzzer binaries are not distributed.

Final structure-aware fuzzer binary SHA-256:
`9801870e8217be1bfbd8a0cbdc6901d2cc7f7391d652b89f4555163ce2879e66`.
Final shared driver SHA-256:
`5ec25286fa0d08cfd70bf712b71d51491692defbab355fada37efcff9e1b8e2b`.
Final script SHA-256:
`db120d264341379df018f8bcd1088e0a88b0dd878be4dcf931680fedc03d7360`.
