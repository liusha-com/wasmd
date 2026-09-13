# M26: Cross-platform and Defense-in-depth Hardening

This milestone turns platform assumptions, resource failures, and release provenance into executable gates.
Implementation and actual testing are recorded separately: workflow files are not successful Actions runs,
and emulators do not replace native ARM64 acceptance. Outstanding M25 requirements for extended C ABI fuzzing,
macOS, and freeze sign-off remain in effect.

## Platforms and resources

`.github/workflows/hardening.yml` runs Core and interpreter tests on i686 (32-bit), native Linux ARM64 runners,
and s390x/QEMU (big-endian). Cranelift is disabled on 32-bit and big-endian targets; existing `native.yml`
handles native-backend acceptance on supported platforms.

After compilation, the low-memory job runs actual test binaries inside a 256 MiB Docker cgroup with
`--memory-swap=256m` disabling additional swap and networking disabled. Configuration, exit codes, and OOM status
are retained. Compilation is outside this limit; this does not promise recovery from every process allocation failure.

`crates/wasmd/tests/hardening.rs` provides:

- 128 fixed PRNG seeds plus empty/all-255 boundary inputs, with at most 64 operations per program. Independent
  Rust wrapping/rotate calculations produce expected results, compared with freshly compiled and deserialized-cache execution.
- Checks for little-endian bytes at unaligned and last-valid addresses, and unchanged trailing bytes after out-of-bounds stores.
- Capacity recovery after 256 instance resource rejections/start traps; continued calls after 64 fuel exhaustion
  and memory.grow rejection cycles; 8 threads × 64 synchronized contention rounds with capacity 4 and exact admission/rejection counts.

Resource faults are deterministic policy rejections/guest trap injections. The global allocator is unchanged,
and malloc-failure coverage is not claimed. Existing GC, host-panic, shared-memory, and wait tests run as regressions.

## Fuzz

`structured_runtime` directly reuses this bounded driver, forming a valid executable program from every input
instead of stopping at random-binary parsing failures. It covers the interpreter, not JIT differential testing,
all instructions, or Component Model generation. The random `runtime` target adds memory/table/GC/stack budgets.

`fuzz-long.yml` runs 7 targets × 3 seeds for two ASan hours each. Each job has a three-hour timeout and uploads
logs, corpus, artifacts, toolchain, and source/lockfile/binary hashes even on failure. The total budget is about
42 runner-hours plus builds, scheduled weekly rather than as a PR gate; PRs retain smoke tests.
`scripts/fuzz-hardening.sh` runs in an independent source snapshot that remains unchanged during execution:

```bash
RUSTUP_TOOLCHAIN=nightly-2026-08-25 bash scripts/fuzz-hardening.sh structured_runtime 7200 2601 /absolute/new-evidence
```

Every nonzero exit, sanitizer report, timeout, or OOM requires reduction and regression coverage; a successful
seed cannot overwrite a failure. Execution counts, actual duration, and RSS come from logs. Short local smoke
runs do not satisfy extended-run exit criteria. The C API campaign defaults to the interpreter; M25 dual-backend
and extended ABI acceptance remain separate requirements.

## Release identity and dependencies

`release.yml` generates final tar.gz archives on each platform builder, retaining Cargo.lock, toolchain details,
and SPDX 2.3 inventories, then generates Sigstore-signed provenance and SBOM attestations for the same archive.
The publishing job downloads signed archives and verifies repository, workflow, tag, source commit, and both
predicates before creating a Release. Signature bundles accompany archives; SHA256SUMS uses directly verifiable
basenames. Directly referenced Actions in release and new hardening workflows are pinned to reviewed commit SHAs.

The SBOM lists normal/build dependencies reachable from the specified root using
`cargo metadata --locked --filter-platform`, excluding dev-only edges and unrelated workspace members. Cargo
workspace feature unification may conservatively enlarge the set; it is not an inventory of finally linked code.
Creation time is actual UTC, namespaces are unique, and dependency relationships use IDs that distinguish
packages with identical names/versions but different sources.

After obtaining the repository, tag, and commit through a trusted channel, consumers run:

```bash
bash scripts/verify-release.sh downloaded-release fengmao/wasmd refs/tags/vVERSION EXPECTED_40_HEX_COMMIT
```

Local `scripts/test-release-verifier.sh` uses mock gh to verify arguments and rejection paths. Final exit criteria
require actual GitHub OIDC signatures and real consumer verification. This implementation provides a path for
SLSA provenance evidence without claiming a SLSA level or certification. Actions attestations also depend on
repository visibility and plan restrictions.

References: [GitHub attestations](https://docs.github.com/en/actions/how-tos/secure-your-work/use-artifact-attestations/use-artifact-attestations),
[attest action](https://github.com/actions/attest), [gh verification policy](https://cli.github.com/manual/gh_attestation_verify).

## Exit criteria

- [ ] Complete CI logs for i686, native ARM64, and s390x/QEMU.
- [ ] Actual extended runs and failure-disposition records for every fuzz target/seed.
- [ ] Signatures, SBOMs, provenance, and consumer verification for a real candidate release.
- [ ] Maintainer-participating private reporting, triage, remediation, withdrawal, and disclosure drill sign-off.

See [M26_ACCEPTANCE.md](M26_ACCEPTANCE.md) for local evidence and remaining conditions.
