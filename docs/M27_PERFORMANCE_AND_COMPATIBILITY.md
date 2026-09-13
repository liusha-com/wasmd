# M27: Continuous Performance and Compatibility Governance

M27 aims to provide reproducible evidence for performance changes and cross-runtime behavioral differences
in every PR. It changes no WebAssembly/WASI ABI and does not waive outstanding external M25/M26 acceptance.

## Performance gates

`.github/workflows/governance.yml` checks out exact PR base/head SHAs on the same Linux runner, preserving each
Cargo.lock and building both with Rust 1.85.1 and release/default features. In independent source copies,
`build_performance.py` places **the same candidate probe** into both bench crates, comparing library implementations
rather than different benchmark versions. Build failures remain failures; historical absolute values from another
machine or fabricated baselines are not substitutes. Protocol/API changes need separate review. This process
provides local evidence, not an unforgeable build attestation.

`performance_run.py` collects 21 pairs of independent-process samples by default, alternating AB/BA order.
Both builds finish before measurement; paired samples never execute simultaneously. The probe verifies add=42
and complete collection of each batch of 256 cyclic GC objects. HTTP uses the existing CLI serve interface with
standard Preview1 file exchange, verifying HTTP 200 and exact body `m27` for every response. All operations
are local, without external HTTP services.

| Metric | Meaning |
| --- | --- |
| compile_ns | Fixed Wasm binary compilation, 500 iterations per batch, ns/op; excludes WAT parsing |
| instantiate_ns | New Store + single-page memory instantiation, 2,000 warmups then 20,000 measurements, ns/op (v2) |
| invoke_ns | 2,000 warmups then 20,000 add calls, ns/op |
| gc_collect_ns | Full collect_gc for 16 batches × 256 unrooted cyclic objects, ns/batch; allocation excluded |
| rss_bytes | Probe lifetime peak resident working set, including compilation and GC |
| http_ns | 1 worker, fresh lifecycle, 40 serial POSTs; median latency after 8 warmups |
| http_rss_bytes | HTTP server process peak resident working set |

Linux RSS reads VmHWM from live `/proc/PID/status`; Windows uses GetProcessMemoryInfo PeakWorkingSetSize.
The probe waits after output for its parent to read, avoiding reliance on polling at the peak. RSS is neither
a sum of all subprocesses nor heap allocation volume. HTTP is a closed-loop, local, single-concurrency small
workload, not open-arrival traffic or production throughput. These RSS measurements cannot be compared directly across OSes.

Raw reports include session UUID, machine, platform, CPU, toolchain, fixed workload/probe hashes, configuration,
both executable/lock hashes, source identities, and ordered paired samples. Files are checked again at completion.
Before collection, both build manifests must match the tested toolchain, harness, probe, CLI, and lock hashes;
stale executables cannot impersonate new builds. CI source identities are commit SHAs; local runs can explicitly
identify dirty workspaces. Logs, samples, results, and Markdown summaries are retained as PR job artifacts;
this implementation does not automatically post PR comments.

### Statistical rules

All metrics are lower-is-better, with a default acceptable change of 15%. Check median paired candidate/base
ratios and apply an exact one-sided sign test to the count exceeding 1.15. Family alpha=0.05 uses Bonferroni
correction across 7 metrics. Regression requires both a median above 1.15 and a qualifying sign test.
Interpretation assumes relatively independent samples and a stable environment; AB/BA order and independent
processes do not eliminate all system noise.

If either side's MAD/median exceeds 15%, or the median regresses without sufficient statistical evidence,
classify as inconclusive and require environment review and rerunning. Reject missing, negative, zero, NaN,
infinite, changed-field, fewer-than-15-pair, identity-mismatched, and misordered data. Exit codes: pass=0,
regression=1, inconclusive=2, invalid=3. Pass means this sample did not trigger the gate, not proof that no workload regressed.

Existing `check-benchmark.ps1` retains its historical use; the M27 PR gate uses the new policy rather than
single-run absolute-value comparisons. Changes to thresholds, workloads, toolchains, or runtime pins require
explicit source review. Do not delete failing metrics or rerun until a chance pass. No automatic external-report exemption list exists.

## Compatibility vectors

`spec/interop/vectors.json` contains 11 self-checking cases: Preview1 fd_write output, i32 wrap, i64 shift masks,
unaligned little-endian access, memory.grow success/rejection, NaN comparison, indirect calls, signed division,
and OOB/div-zero/unreachable traps. Success requires exit 0 and exact `OK\n`; traps require nonsignal error
exits and corresponding semantic diagnostics. CLI usage, unsupported features, timeouts, and crashes do not
count as expected traps. There are no assertions about NaN payloads, complete engine error wording, or performance rankings.

Four engines execute the same encoded `.wasm` file, retaining byte hashes, commands, exit codes, stdout,
and stderr per case. Missing engines cannot pass. Every difference is retained and returns nonzero; mode
control experiments use separate reports and never overwrite default-mode results.

Reference engines are pinned to Wasmtime 48.0.1, WAMR 2.4.5, and Wasmer 7.4.0. Linux x86_64 and Windows x86_64
release-package hashes are recorded in `spec/interop/runtimes.json` from each project's public release-asset
digests. Downloads are verified before extraction into independent directories; no remote installation scripts
run and system PATH is unchanged. Version/feature upgrades update pins and rerun the matrix.

References: [Wasmtime CLI](https://docs.wasmtime.dev/cli-options.html),
[Wasmer CLI](https://docs.wasmer.io/runtime/cli/),
[WAMR releases](https://github.com/wasm-micro-runtime/wasm-micro-runtime/releases/tag/WAMR-2.4.5).
These vectors are Wasmd's local governance suite, not the complete official specification suite or an engine ranking.

## Difference disposition

First retain raw reports and Wasm digests, then check arguments, configuration, feature support, and backend
differences. Minimize reproductions and add regressions for Wasmd issues. Record independent controls for
external-engine differences; never weaken specification expectations to erase them. Contacting external
maintainers or publishing reports requires separate authorization; local governance sends no messages automatically.
For regressions, record triggering SHAs, affected workloads, same-machine retests, and remediation evidence;
never compare absolute values across machines.

See the [acceptance report](M27_ACCEPTANCE.md) for local commands, known differences, and final status.

## M27.5 Calibration and CI additions

v2 lengthens the instantiation window and adds fixed warmup; its samples are not mixed with v1.
`performance_calibrate.py` writes a plan in advance and alternates three A/A and three base/head rounds,
21 pairs each, without result-driven retries. Configuration JSON accepts all build-identity, harness, and
fixture argument names from `performance_run.py`, but cannot override fixed round counts or output paths.
A/A replaces the five base arguments with their corresponding head values.

```text
python scripts/performance_calibrate.py --config calibration-config.json --output fresh-calibration
```

Outside PR workflows, manual runs require full `base_sha` / `head_sha`. Interoperability covers Linux and
Windows with separate reports; any difference still fails its job, without automatic exemptions for the known
WAMR difference. The Windows job is currently expected to expose that difference and cannot be called all-green
before disposition. Actual Actions runs and required merge checks still need GitHub repository access;
workflow source does not mean remote configuration is complete.

See the [M27.5 record](M27_5_CALIBRATION.md) for this round's results and remaining exit criteria.
