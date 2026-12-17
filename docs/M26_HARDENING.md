# M26: Cross-platform and Defense-in-depth Hardening

This milestone turns platform assumptions, resource failures, and release provenance into executable gates.
Implementation and actual testing are recorded separately: workflow files are not successful Actions runs,
and emulators do not replace native ARM64 acceptance.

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
- Capacity recovery after 256 instance resource rejections or start traps and continued calls after 64 cancellation
  and memory.grow rejection cycles. Eight threads run 64 synchronized contention rounds with capacity 4
  and exact admission and rejection counts.

Resource faults are deterministic policy rejections/guest trap injections. The global allocator is unchanged,
and malloc-failure coverage is not claimed. Existing GC, host-panic, shared-memory, and wait tests run as regressions.

## Fuzz

`structured_runtime` directly reuses this bounded driver, forming a valid executable program from every input
instead of stopping at random-binary parsing failures. It covers the interpreter, not JIT differential testing,
all instructions, or Component Model generation. The random `runtime` target adds memory/table/GC/stack budgets.
A process-wide watchdog advances the epoch every 5 ms. Each input gets two ticks across instantiation
and the exported command, so an infinite loop in either entry point can be interrupted. This deadline
applies only to the fuzz harness.

The [fuzz workspace](../fuzz/Cargo.toml) covers binary decoding, validation, WAT, WAST, runtime execution,
structured programs, component maps and component annotations. Run [the hardening script](../scripts/fuzz-hardening.sh)
from a fixed source snapshot. It runs one target with AddressSanitizer and records the seed, time budget,
logs, corpus and hashes in a fresh directory.

```bash
RUSTUP_TOOLCHAIN=nightly-2026-08-25 bash scripts/fuzz-hardening.sh structured_runtime 7200 2601 /absolute/new-evidence
```

Every nonzero exit, sanitizer report, timeout, or OOM requires reduction and regression coverage; a successful
seed cannot overwrite a failure. Execution counts, actual duration, and RSS come from logs. Short local smoke
runs do not satisfy extended-run exit criteria.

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
