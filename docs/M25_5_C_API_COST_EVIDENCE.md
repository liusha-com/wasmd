# M25.5: C ABI Boundary Cost Measurements

Date: 2026-09-07. Real Windows x86_64 Release DLL + C11 consumer, not a Rust rlib benchmark or Python-wrapper cost. Raw CSV/JSON/build logs: [acceptance archive](M25_5_ACCEPTANCE.md).

## Method and environment

- Intel Core i5-13500H (12 cores / 16 logical processors), Windows 11 Pro 10.0.26200.
- Rust 1.85.1, `cargo build -p wasmd-c-api --release --all-features --locked -j 1`; VS 2022 MSVC C11 `/O2 /MD /W4 /WX`; dumpbin confirms dynamic dependency on `wasmd_c_api.dll`.
- [C consumer](../crates/wasmd-c-api/examples/benchmark.c) uses QPC: 3 warmup + 30 recorded batches per case, 20,000 operations each; Store/Instance lifecycle uses 200. Finite fuel resets outside each batch.
- Final `isolated/backend-{0,1}.csv` measured sequentially after all builds, full regressions, and fuzzing exited. Earlier overlapping calibration is excluded. CPU affinity/frequency/power mode were not pinned.
- Each value is batch duration divided by operations; median is the median of 30 batch means, p95 the sorted 29th. **Not per-call latency p95**, and not service tail latency.
- Includes loops, switch, result/status checks, and volatile checksums. `version_floor` is only a harness reference; no subtraction or pure-FFI-overhead claim. No before/after version or Wasmtime comparison.

## Results

Units: ns/op, two decimal places; raw precision is in JSON.

| Operation | Interpreter median | Interpreter p95 batch mean | Cranelift median | Cranelift p95 batch mean |
|---|---:|---:|---:|---:|
| ABI version query | 3.22 | 4.90 | 5.96 | 8.72 |
| i64 signature query | 114.63 | 123.24 | 112.81 | 119.07 |
| i64 identity call | 551.00 | 608.97 | 419.58 | 435.43 |
| guest → host i64 callback | 870.04 | 1,034.50 | 856.01 | 887.59 |
| memory read 64 B | 95.40 | 181.52 | 96.30 | 108.76 |
| memory write 64 B | 108.86 | 125.59 | 106.35 | 124.18 |
| memory read 4,096 B | 165.65 | 230.82 | 158.78 | 173.50 |
| memory write 4,096 B | 152.26 | 221.83 | 150.57 | 162.53 |
| Store + Instance create/release | 3,254.25 | 20,865.00 | 3,369.00 | 25,143.00 |

Lifecycle reuses compiled Modules and **excludes module compilation**. Batch means vary substantially; medians must not hide this, nor can these data alone determine causes. Fixed small memory buffers do not establish large-data throughput. Different timings for identical version-query logic also show the limits of short local microbenchmarks. This establishes a reproducible baseline, not cross-machine thresholds or performance gains.

## Reproduction and data quality

```powershell
powershell -NoProfile -File scripts/benchmark-c-api.ps1 -PythonExecutable C:\path\to\python.exe
```

Run after other task builds/tests finish. Scripts create fresh GUID output directories, preserving old reports. The [checker](../scripts/check-c-api-benchmark.py) validates complete 9 × 30 cells, duplicates/missing entries, backends, schema, iterations, positive timings, and uint64 checksums; 9 corrupt-report negatives passed. Checksum ranges alone do not prove semantics; C consumer result/status checks and functional tests jointly constrain them.

Measured DLL SHA-256: `a2deea9b36889876cf737ba1639ee3ed8526d483771f6a475e71a894837d393c`.
Consumer EXE SHA-256: `40cea961f00cf8c6882c329fb37e68f53810ca47da66377310cf06f4be45ce4d`.
