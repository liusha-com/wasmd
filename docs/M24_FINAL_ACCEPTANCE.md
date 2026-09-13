# M24.5 / M24: Explicit Integration and Final Boundary Audit

This phase integrates M24.1–M24.4 events/bounded adapters into `wasmd run`, adding application-managed collection-window examples, reproducible costs, and final gates. Event contracts follow the [M24 phased guide](M24_OBSERVABILITY_AND_RUNTIME_HOOKS.md) and [metrics adapter](M24_METRICS_ADAPTER.md), without expansion into exact auditing or default telemetry services.

## CLI usage and output contract

```powershell
cargo build -p wasmd-cli --locked -j 1
.\target\debug\wasmd.exe run examples\hello.wasm --metrics target\hello-metrics.json --metrics-events 100000
```

The example requires local `examples/hello.wasm`; any existing Core/Component `.wasm` / `.wat` can be used. Report paths must not exist; parent directories must exist and be writable. `--metrics` supports module-path shorthand but not stdout `-`. `--metrics-events` requires `--metrics`, ranges **0..=10,000,000**, and defaults to **100,000**. Duplicate options/invalid budgets reject before execution. After run-option parsing ends, `--metrics` in PROGRAM_ARGS is a guest argument and does not enable collection.

- Defaults create no collector, snapshot, or report. On successful export, existing success/error JSON, human stdout/stderr, and exit codes remain unchanged; reports go only to new specified files. CLI depends on the base adapter without tracing/OTel features, providers, SDKs, collectors, or background services.
- Atomic `create_new` reserves files before execution, followed by regular-file checks. Devices such as Windows NUL, existing outputs, input files, and existing links reject without overwrites/deletion. Unix mode is 0600; Windows inherits parent ACLs. Applications secure parents and should not expose metrics directories as guest-writable WASI preopens. Host directory writers are outside this protection.
- Explicit export follows success, compile/link errors, traps, timeouts, and nonzero WASI `proc_exit`, preserving guest exits/streams. Errors outside Engine hooks, such as input reads/text encoding, may yield zero rows. `--backtrace` remains compatible; metrics do not replace diagnostics.
- `wasmd.metrics.v1` is a **lossy cumulative/latest-value run-terminal snapshot**, not a Prometheus endpoint or OTel wire format. Maximum 683 fixed points and 256 KiB encoding; numeric labels follow fixed schemas, excluding paths, names, environment, guest memory/results.
- `complete: true` means only complete snapshot encoding, **not lossless events or guest success**. Read `wasmd.snapshot.delivery.*` / `adapter.*`; zero budgets still accumulate suppressed counts.
- Encoding/write/sync failures best-effort emit fixed JSON warning `WASMD_METRICS_WRITE_FAILED` to stderr without replacing guest results/exits. Consumers must handle this extra line; guest exits alone cannot prove telemetry success. Files may be empty/partial and require full schema parsing. Failed files are not deleted by path because another actor may have replaced them.
- No export from Drop/panic paths. Worker unwind, abort, forced kill, OOM, or power loss have no report guarantee; reserved empty files may remain. Reruns need fresh paths or user-reviewed cleanup.

### Coverage boundaries

| Entry/capability | Final M24 coverage |
| --- | --- |
| Engine Core/Component compile/instantiate | Existing completion boundaries, not arbitrary lower constructors/cache rejection |
| Core continuation / host dispatch | One terminal event including Pending wall waits; no instruction events |
| Component CLI run | compile/instantiate and triggered existing Core/host hooks; no component-wide call spans |
| GC / pool | Event reports and explicit cumulative sampling; no per-allocation/Drop/release push |
| CLI run / module shorthand | Explicit single terminal JSON file |
| CLI serve / validate / inspect / registry | No metrics options, periodic export, or HTTP scrape; do not infer from run |
| tracing / OpenTelemetry | Application snapshot bridges; no default subscriber/provider; OTel Gauge, not native Histogram |
| Billing/auditing | Unsupported: budgets, contention, reentry, isolation, overflow can make data incomplete |

Long-lived serve windows, final-release snapshots, transport permissions, collection frequency, and graceful shutdown need separate service-observability design. Kubernetes, WARI, and default telemetry uploads are not reintroduced.

## Embedding windows and ownership

```powershell
cargo run -p wasmd-observability --example metrics_windows --locked -j 1
```

Prints two windows, each `calls=1 suppressed=1`, while both guest calls return 42. Each round explicitly creates Metrics/Engine with budgets for compile + instantiate + first call; the second runs normally but is suppressed. Store observer removal/replacement controls Store collection; Config controls Engine compilation scope. No automatic budget reset or unlimited history. Applications publishing windows define scopes/reset/expiration and must not silently overwrite another collection scope under one Meter identity.

## Final audit and residual limits

1. Core observers do not depend on exporters. Disabled mode creates no events, reads no observation clock, and invokes no callbacks, but retains configuration branches. Zero budget counts suppression and differs from disabled.
2. Metric callbacks use no dynamic event/label containers, network/file I/O, or waiting locks. Export follows snapshot copying. Bounded storage/work structure is not a hard-real-time guarantee for OS scheduling, atomics, or arbitrary host code.
3. Finite handle budgets and adapter contention lose events. Row/resource snapshots are consistent; health atomics are approximate under concurrency. Reconcile after quiescence. Panic isolation excludes abort, hooks, and export code.
4. Traps count escaping continuations, not deduplicated root causes; fuel is latest terminal remaining fuel, not consumption. GC/pool/fuel can be stale; shared adapters keep latest resources, not automatic multi-pool sums.
5. Fixed-row latency is inclusive wall time; Pending/nested durations cannot sum to CPU work. OTel Gauges carry preaggregated buckets/counts; serialize export, and do not treat repeated snapshots as increments.
6. CLI reports preserve guest permissions/results; reservation and terminal I/O are explicit costs. Failed writes may leave partial files, without atomic persistence/crash-recovery guarantees.
7. Local evidence covers Windows x86_64 / Rust 1.85.1 only; no remote CI, platform performance guarantees, network-exporter stress, or default telemetry. Benchmarks exclude large multidomain contention and real request p99.

## Reproducible gates and evidence

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/check-m24-5.ps1
```

Serial `cargo --locked -j 1`: workspace/minimal configurations, separate export features, strict Clippy, formatting, docs, real Rust DWARF, 20 observer/GC/pool/CLI rounds, dual-backend suites, window examples, release costs, and checker negatives. Logs: `target/m24-5-acceptance/` and `target/m24-5-performance/`. Specification runners disable observers; targeted tests cover enabled observation, not full observer-on specifications.

See [observation cost evidence](M24_OBSERVABILITY_COST_EVIDENCE.md) for methodology/results. Complete gates passed on 2026-09-06, Windows x86_64 / Rust 1.85.1:

| Item | Result |
| --- | --- |
| Workspace all-features | **622 passed / 0 failed / 2 existing ignored**, 71 targets |
| Minimal facade + runtime + adapter | **346 passed / 0 failed / 0 ignored**, 28 targets |
| tracing-only / opentelemetry-only | 14 passed each, independent strict Clippy passed |
| Added targeted tests | 7 CLI process + 2 encoding/I/O fault units + 1 benchmark semantic self-check |
| 20 regression rounds | Each: 91 embedding + 15 adapter + 7 CLI + 2 GC-lock probes, all passed |
| Clippy / fmt / rustdoc / diff | Workspace/minimal/single features passed; Clippy `-D warnings` |
| Rust DWARF / two metrics examples | Actual fixture enabled, basic/window output verified |
| Interpreter / Cranelift Core | Each: **258 files, 65,294 directives** passed |
| Interpreter / Cranelift Threads | Each: **13 files, 551 directives** passed |
| Release cost evidence | 2 backends × 3 runs × 30 cells = **180 cells**, raw data/provenance hashes retained |
| Cost checker | **10 negatives + valid evidence** passed, no arbitrary performance threshold |

All four suite reports have zero failed/disputed/deferred/skipped. Normative/Core and Threads pins are unchanged; Threads checkout is clean. Only existing local adapters were added to CLI/bench dependencies, without new third-party packages or upgrades. Logs/raw data are retained in the cost archive.

Existing `examples/hello.wasm` also printed `Hello, world from Rust on Wasmd!`; complete report, 5 deliveries, no suppression/loss/rejection. No GitHub commits/pushes or remote CI.

**M24.5 and M24 are complete within these boundaries. Next: M25 stable C API and multilanguage binding foundations.**
