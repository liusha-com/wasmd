# M28.7: Security Regressions and Component Costs

2026-09-11: local bounded acceptance complete. Runtime production logic, default permissions, MSRV, and root
workspace dependencies are unchanged. This phase adds structured fuzzing, execution property tests, cost
benchmarks, and evidence checkers. It is not a full WASI 0.3.1 support claim and does not close M26 extended-run/platform work.

## Security tests

`crates/wasmd/tests/support/component_hardening.rs` supplies identical execution assertions for two libFuzzer
targets and deterministic tests:

- Maps: real Core-memory lift/lower round trips preserve Unicode, duplicate keys, list payloads, and order;
  repeated calls and reuse after post-return; rejection of 33 elements against a 32-element budget followed by
  a successful empty-map call; up to 64 mutations of valid binaries followed by recompilation.
- Annotations: input-derived opaque external-ids, cache fidelity, explicit selection, independent results from
  differently named instances of one interface, missing-host rejection, duplicate-ID ambiguity rejection, and
  valid-binary mutation. Unauthorized URLs remain identifiers and are not resolved into network access.
- Windows deterministic tests: 64 seeds execute both property families under interpreter and Cranelift. Existing
  10 Map ABI tests retain memory32/64, budgets, resource transfer, async cancellation, and endpoint cleanup coverage.
- Full regressions also run existing resource/future/stream lifetimes, callback epoch timeouts, cancellation,
  backpressure, buffer occupancy before ready-event delivery, and stale handle generations; short fuzzing does not replace these assertions.

### Bounded Linux ASan campaigns

Uses an isolated Docker Desktop Linux x86_64 source snapshot, image identity:
`sha256:7f8e09425b54b30bb72b07ac58624a133865088b7f6bd2833efa4b7f02a2938b`.
Rust nightly full commit `e7769602aca3770e8d8ea55716becb22e839a579`, rustc `1.100.0-nightly`,
cargo-fuzz `0.13.2`, `--sanitizer address --codegen-units 16`, serial builds. Both independent fuzz and
Rust 1.85.1 root lockfiles are retained; nightly ASan is not MSRV validation.

Each target/seed starts from a separate small corpus with a 60-second budget, `max_len=256`, 10-second
per-input timeout, and 2048 MiB RSS limit. Each actually ran 61 seconds; all exits were 0 and artifact directories empty.

| Target | Seed | Executions | Actual seconds | Peak RSS MiB |
|---|---:|---:|---:|---:|
| component_map | 2871 | 12784 | 61 | 475 |
| component_map | 2872 | 16418 | 61 | 478 |
| component_map | 2873 | 14258 | 61 | 476 |
| component_annotations | 2871 | 34299 | 61 | 475 |
| component_annotations | 2872 | 37520 | 61 | 476 |
| component_annotations | 2873 | 38171 | 61 | 476 |

Total: **153450 executions / 366 seconds of process runtime**, with no sanitizer failure reports.
This does not prove complete coverage: maximum input limits do not mean all lengths occurred in the corpus;
the largest final corpus file was 98 bytes. Deterministic cases cover larger structures. Total executions are
not described as independent semantic cases.

`scripts/check_component_fuzz_031.py` checks driver source hashes, successful builds, exits, full duration,
sanitizer errors, and artifacts. Short runs, missing results, or crashes cannot pass.
`.github/workflows/fuzz-long.yml` adds both new targets as independent two-hour-per-seed campaigns.
actionlint, Bash syntax, and ShellCheck passed; **Actions were not triggered and two-hour campaigns remain unexecuted**.

## Same-machine cost data

Windows x86_64, Intel Core i5-13500H, 12 cores/16 threads, Rust 1.85.1 release builds, with Cranelift enabled
for `wasmd-component-cost`. No task-related concurrent builds/fuzzers were running before sampling. CPU affinity,
frequency, and other OS activity were not isolated; absolute timing reproducibility across machines is not promised.

Fixed 4 warmup batches and 31 measured batches alternate control/treatment order. Two backends, 6 cases, and
compile/instantiate/invoke stages produce **1116 raw batch records**. Each batch performs 5 compilations,
25 instantiations, and 100 invocations. Reports include ns/op median, p95, min/max, median of 31 paired ratios,
and fixed-seed 2000-resample bootstrap 95% intervals.

- Map controls use `list<tuple<string,list<u8>>>` with identical Canonical ABI layouts, testing empty and 32-pair
  values. Host-object costs differ; call timing includes result comparison and expected-value cloning, so costs
  cannot be attributed solely to an ABI instruction. Compile/instantiate cases for 0 and 32 use identical binaries
  at independent paired sampling positions.
- Annotation controls remove only `implements`/`external-id`, retaining interfaces/host callbacks. This case has
  no Core guest computation; Cranelift rows do not imply calls execute native compiled code.
- These are **structural controls at one revision**, not historical regressions against older versions; no uncalibrated speed thresholds are imposed.

Treatment/control ratios below include paired-median bootstrap 95% intervals. Values below 1 mean lower costs
for this local batch's structural comparison, not an engine ranking.

| Comparison | Stage | Interpreter | Cranelift |
|---|---|---|---|
| Empty map/list | compile | 0.945 (0.870–0.961) | 0.888 (0.850–0.948) |
| Empty map/list | instantiate | 0.983 (0.932–1.023) | 0.904 (0.867–0.964) |
| Empty map/list | invoke | 0.991 (0.972–1.007) | 0.995 (0.982–1.007) |
| 32-pair map/list | compile | 0.906 (0.836–0.966) | 0.884 (0.815–0.955) |
| 32-pair map/list | instantiate | 0.956 (0.921–1.031) | 0.926 (0.903–0.958) |
| 32-pair map/list | invoke | 0.879 (0.859–0.964) | 0.916 (0.873–0.922) |
| Annotated/unannotated | compile | 1.483 (1.087–1.630) | 1.170 (1.100–1.564) |
| Annotated/unannotated | instantiate | 1.203 (1.042–1.355) | 1.082 (1.022–1.203) |
| Annotated/unannotated | invoke | 1.000 (0.996–1.004) | 0.998 (0.994–1.000) |

Extra annotation metadata processing is visible during compilation/instantiation; invocation costs are close
to unannotated controls for this fixed workload. Complete raw samples, absolute timing percentiles, fixture
contents/hashes, probe hashes, and commands are in `cost/samples.jsonl` and `cost/report.json`, not only the ratios above.

## Regression and reproduction

Evidence root: `target/m28-7-ee16b7f4e8744810b564b75a7617d002`.

Archive: [m28-7-windows-linux-x86_64.zip](acceptance/m28-7-windows-linux-x86_64.zip),
2310299 bytes, SHA-256: `abf2557ec3bf8cb9ec1501db692389737f104e4967a25024889b66cdebda67f8`.
Includes the actual Linux fuzz source snapshot, build manifests/locks, logs/corpora, Windows regressions/raw
cost data, and final added sources/scripts. Verified 241 fuzz sources, 2523 corpus files, and ZIP integrity.
Empty artifact directories are preserved so evidence checkers can rerun after extraction.

- 11 related crates: **571 passed / 0 failed / 2 existing ignored**, 60 test targets.
- 8 interpreter-only annotation tests, stable WIT/versioned host/CLI/serve, and M28.6 real application interop passed again.
- Pinned CM sync: 29 files, 1118 passed / 0 failed. Async: 35 files, 259 passed /
  55 existing exact disputes / 0 failed, no skipped/deferred cases or expanded disputes.
- Passed 2 new cost-checker tests, 1 fuzz-evidence checker negative test, Clippy, fmt, and diff-check.

Regular Windows regression gate (same arguments as M28.6):

```powershell
./scripts/check-m28-7.ps1 -PythonExecutable C:/path/python.exe `
  -WasiSpecRoot target/wasi-0.3.1-m28 -ComponentSpecRoot target/component-model-d98a0c4 `
  -WasmtimeExecutable C:/path/wasmtime.exe -WasmToolsExecutable C:/path/wasm-tools.exe
cargo build -p wasmd-bench --bin wasmd-component-cost --features cranelift --release --locked -j 1
python scripts/component_cost_031.py --probe target/release/wasmd-component-cost.exe `
  --wasm-tools C:/path/wasm-tools.exe --output target/new-m28-7-cost
python scripts/check_component_fuzz_031.py target/copied-asan-evidence
```

Isolated Linux snapshot, using the nightly/cargo-fuzz versions above:

```sh
bash scripts/fuzz-component-031.sh /absolute/new-asan-evidence 60
```

Benchmarks run independently after all tests/builds/fuzzing finish. Regular regression gates do not fabricate
ASan or performance reports; all three evidence groups are required separately. The local tree includes prior
phase changes, so source identity follows archived snapshots/hashes, not repository HEAD alone.

No runtime security regressions requiring fixes were found in this phase; bounded observations do not prove
the absence of latent defects. Full Linux/macOS matrices, native ARM64, extended ASan, and final compatibility
claims retain separate acceptance requirements. No commits, pushes, or Actions runs occurred. Next: M28.8.
