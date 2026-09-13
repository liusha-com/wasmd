# M19.5 native performance baseline — Windows x86_64

Measured on 2026-09-05 using the M19.5 working tree (base commit `44cd901`, with uncommitted
M17–M19 changes). Host: Intel Core i5-13500H, 12 cores / 16 logical processors, Windows 11 Pro
10.0.26200. Toolchain: Rust 1.85.1; release profile, thin LTO, one codegen unit; Cranelift 0.116.1,
backend compatibility 3, target `x86_64-pc-windows-msvc`. This is a local measurement, not a
cross-platform claim or a benchmark against another runtime.

The final sampling run was performed after compilation and conformance tests finished.
[Raw JSON](benchmarks/m19-5-windows-x86_64.json) contains every sample, target/CPU/compiler flags,
coverage and artifact sizes. No signing key or executable artifact is published in that report.

## Measurements

All values below are **median nanoseconds per operation** across five samples. Compile/load and
cold-engine samples contain 30 operations; steady samples contain 20,000 invocations after
1,000 warmup calls. Minimum and maximum values are in the raw JSON.

| Workload | Mode | Warm Engine compile / cache load | Fresh Engine to first result | Steady invocation |
|---|---|---:|---:|---:|
| pure-add | interpreter | 3,143 | 5,470 | 427 |
| pure-add | jit | 203,876 | 1,139,140 | 241 |
| pure-add | signed-native-cache | 325,140 | 1,156,543 | 276 |
| hybrid-state | interpreter | 6,976 | 9,766 | 606 |
| hybrid-state | jit | 6,430 | 871,706 | 746 |
| hybrid-state | signed-native-cache | 184,006 | 1,068,766 | 726 |

`pure-add` calls an exported i64 addition with two arguments and one result; JIT/cache modes
have one whole-native function and one arithmetic site. `hybrid-state` adds two arguments,
stores/loads a mutable global and multiplies by three; it has one hybrid function with two
arithmetic sites. The latter has **no eligible whole-native function to cache**: its signed
artifact contains policy/source metadata, while fixed hybrid kernels are initialized separately.

Native serialization medians are 380,163 ns for pure-add
and 143,280 ns for hybrid-state. Signed artifacts
are 2316 and 1527 bytes respectively. Serialization
compiles eligible code and signs the artifact; signing-key generation is outside the measurement.

## Interpretation and limits

- Pure-add live JIT steady invocation is approximately 1.77×
  the interpreter's throughput in this microbenchmark. This does not predict application speedup.
- Hybrid-state live JIT takes approximately 23.1%
  more steady invocation time than the interpreter. Per-instruction arithmetic bridges are not
  currently a general-purpose performance win.
- Signed native cache loading does not beat live JIT compilation for either tiny workload here.
  Authentication, compatibility checks and executable-memory setup have fixed costs; cold native
  loading also initializes the Engine's fixed kernels. A no-codegen guarantee is not a low-latency
  guarantee. No specific cost breakdown is claimed without profiling.
- Some sample ranges are wide; the tiny warm-compile difference on hybrid-state is not evidence
  of a reliable native compilation advantage. There is no hard performance threshold derived
  after the fact from these results.
- “Fresh Engine” includes Engine/module/Store creation, compilation or cache restoration, linking,
  the first invocation and destruction; it excludes OS process launch and input disk I/O.
  It is not a filesystem-cold or registry/application cold-start benchmark.
- All invocation modes use fuel enabled with `u64::MAX`; deadlines and cooperative yields are
  disabled for these measurements. This preserves the normal instruction checkpoints.
- Input/source/cache bytes and public-key trust are prepared in memory before timing.
  System-linked AOT execution is verified by differential tests, not timed in this table.
- Native coverage is limited to the existing pure integer subset and hybrid arithmetic sites.
  Default execution stays the interpreter. Broader native regions and better cache amortization
  need separate performance work; cross-platform results still require CI execution.

## Reproduce

From the repository root, after other build/test jobs finish:

```powershell
cargo test --release -p wasmd-cranelift --locked -j 1 native_release_benchmark -- --ignored --nocapture
```

Read `target/m19-5-native-benchmark.json`. Set `WASMD_NATIVE_BENCH_REPORT` to choose another output.
The benchmark rejects a debug build and is deliberately ignored by the regular test suite.
The native CI workflow runs it explicitly and retains raw reports per platform; it does not
treat different runners as interchangeable performance baselines.
