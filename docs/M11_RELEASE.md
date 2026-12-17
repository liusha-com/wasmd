# M11: Performance, Hardening, and Wasmd 1.0

This historical milestone uses the original roadmap numbering. For v0.5.0
see the [release checks](../scripts/README.md#release-and-dependencies),
[release workflow](../.github/workflows/release.yml) and
[Linux operations guide](production.md).

Wasmd 1.0.0 completes Core 3.0 conformance, performance baselines, and release hardening. The portable interpreter without `unsafe` remains the sole execution reference. Profile-guided optimizations reduce argument copying on hot function-call paths and preallocate short-stack capacity. JIT/AOT can become candidates only with separate features, equivalent resource limits and interrupt checks, and continuous differential coverage.

## Performance baseline

Post-rename baseline on Windows x64, release thin-LTO, with 20 launches, 500 compilations, 10,000 instantiations, and 1,000,000 calls:

| Metric | Result |
|---|---:|
| Median CLI startup | 15.997 ms |
| WAT compilation | 8,656 ns/op |
| Wasm compilation and validation | 2,364 ns/op |
| Portable cache loading | 2,739 ns/op |
| Instantiation | 2,292 ns/op |
| Call | 243 ns/op |
| Call throughput | 4,105,703 ops/s |
| Peak RSS | 6,492,160 B |

Microbenchmarks detect same-machine regressions and are not cross-machine rankings. Reproduce with `scripts/benchmark.sh`.

## Hardening gates

- libFuzzer covers decoder, validator, WAT, WAST, and runtime; release gates require 10,000 runs per target.
- Miri checks types/binary/validation with strict provenance and symbolic alignment.
- Linux AddressSanitizer covers the entire workspace and doc-tests.
- Deterministic vectors continuously run differential checks against WABT `wasm-interp` and Wasmtime.
- RustSec, cargo-deny, SPDX 2.3 SBOMs, and reproducible CLI archives are release gates.

The project does not publish Kubernetes servers, Helm charts, cluster manifests, or Kubernetes E2E tests. Future daemon, package, registry, and orchestration artifacts must wait for their corresponding Wasm-native specifications to reach Experimental status.

## Release process

1. Verify the locked specification commit and run 258 Core files with 65,294 directives.
2. Run fmt, Clippy, workspace tests, fuzzing, Miri, ASan, differential tests, and supply-chain checks.
3. Run `scripts/reproducible-build.sh` and verify identical `wasmd` and ZIP SHA-256 hashes across two clean release builds.
4. Generate the SPDX SBOM and locked WASI 0.2 interface inventory, then create a version tag matching the CLI. The [release workflow](../.github/workflows/release.yml) publishes static Linux CLI archives for amd64 and arm64, along with `install.sh`, `SHA256SUMS` and verification bundles.

Public compatibility surfaces follow semantic versioning. See root `SECURITY.md` for security reporting and `SPEC_UPGRADE_POLICY.md` for specification upgrades.

Post-rename reproducible Windows artifacts: `wasmd.exe` SHA-256 `4067694988b8492072c01931bb317299f1ee0c0fa3f8fb512d390306ccd581d3`; ZIP SHA-256 `f6940ad9f1dd6a70d87573a0db6b0d33fcdb71101b7eed314cfdf597edd836ab`.
