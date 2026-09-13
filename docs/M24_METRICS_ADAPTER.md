# M24.4: Bounded Metrics Adapter

`wasmd-observability` is a separate opt-in adapter. `wasmd-runtime` / `wasmd` do not depend back on it; defaults remain unchanged. Default features are empty and the only normal dependency is `wasmd-runtime`; optional exporter dependencies stay outside the default graph.

## Usage

Runnable repository example:

```powershell
cargo run -p wasmd-observability --example metrics --locked -j 1
cargo run -p wasmd-observability --example metrics --all-features --locked -j 1
```

Expected application result: `[I32(42)]`; observation: `calls=1 samples=1 suppressed=0 dropped=0`. The application prints the result explicitly; metrics do not collect arguments or guest return values.

```rust
use wasmd::{Config, Engine};
use wasmd_observability::Metrics;

let metrics = Metrics::new(100_000); // Lifetime callback budget, not a per-second quota
let engine = Engine::new(&Config::new().with_observer(Some(metrics.observer())));
engine.compile_text("(module)")?;
let snapshot = metrics.snapshot(); // Application control/export path, not a guest/host callback
snapshot.visit(|point| { /* Send fixed labels and values to an application-owned destination */ });
```

Existing Stores can use `store.set_observer(Some(metrics.observer()))`. Retain Metrics for snapshots; Metrics/handle clones share data/budgets. Only new Metrics starts a new lifetime; no implicit reset, unlimited queues, or automatic rotation. Final snapshots remain readable after stopping collection. Issued handles may outlive it but retain no Engine, Store, Module, Instance, guest references, or exporters.

## Aggregation and memory boundaries

- 11 operations × 3 artifacts × 2 outcomes = **66 fixed rows**, including unused zero rows. No user labels, hash maps, paths, module/WIT names, arguments, environment, or error prose.
- Each row has saturating counts and 10 latency buckets with inclusive upper bounds **1µs, 10µs, 100µs, 1ms, 10ms, 100ms, 1s, 10s, 60s, +∞**. Zero enters the first; stored buckets are mutually exclusive.
- `count`, `sum_ns`, and buckets saturate independently. Overflow sets local/global `saturated`, invalidating exact averages, percentiles, and totals. Loss counters saturate separately; MAX also warrants alerts.
- `Trap` / `Fuel` / `PoolState` are instantaneous events/samples, excluded from histograms rather than treated as zero-duration calls. Others use inclusive wall time including Pending/nested work, not CPU time; Call/HostCall/Instantiate durations cannot sum as disjoint costs.
- Snapshot holds fixed arrays/bounded Copy reports; x86_64 tests assert less than 16 KiB. Callbacks allocate no event/label storage, invoke no exporters, and perform no external I/O.
- Callbacks only `try_lock`; snapshot contention or poisoned locks drop events and increment `dropped`, never waiting for exporters. Application `snapshot()` may wait briefly to copy, then unlock before export. This is not hard-real-time; scheduling/atomics cost time. Measurements belong to M24.5.

## Loss and resource semantics

Display `delivery.attempted/suppressed/panicked`, `dropped`, `rejected`, and `saturated` together. `suppressed` reflects core budgets/concurrency/reentry latches; `dropped` adapter contention/poison; `rejected` unmappable labels or inconsistent fuel/resource payloads. Entire events reject without partial updates. This is lightweight telemetry, not exact billing/auditing. Unknown future operation/artifact/trap/resource types cannot expand arrays. Arbitrary contradictory third-party events are not exhaustively validated; standard runtime contracts define inputs.

Rows/resources update under one lock and are snapshot-consistent. Delivery/loss atomics are read separately, so concurrent fields need not satisfy instantaneous equalities. Samples may be lost between snapshots; budget exhaustion stops updates.

- `traps(reason)` counts only separate escaping Trap events, not duplicated error fields on Call/HostCall. Original events count escaping continuations, not deduplicated underlying failures.
- `fuel_remaining` is latest terminal remaining fuel, not consumed delta. Refills may increase it; no new Fuel event does not clear it. Disabled fuel, exhausted budgets, or event loss can leave stale values.
- `gc` holds the latest full GC report/status, not summed live values. `InvalidBudget` / `Deferred` in `Ok(report)` remain successful events without implying successful reclamation.
- `pool` holds the latest full admission/state `PoolObservation`; cumulative `released`, `reuse_hits`, etc. are **assigned, not added**. Repeated observation/export does not inflate counts. No Drop callbacks.
- **Each Metrics is an application-defined scope, without automatic pool/GC-domain separation.** Shared sources aggregate events but keep only latest resource/fuel values, not sums. Applications create/manage bounded separate instances for per-domain data; new-pool cumulative values may be lower.

## Optional export

Features enable independently without SDKs, collectors, background threads, global subscribers/providers, or transport. Export is synchronous on application threads; applications handle scheduling, ordering, exception isolation, transport, and flush. Subscribers/providers may allocate, block, or panic; core observer isolation does not cover explicit export. Calling exporters in guest host callbacks does not create isolated background telemetry.

### tracing

Enable `features = ["tracing"]` and call `snapshot.emit_tracing()`. Fixed-field snapshot events go to the application's existing subscriber at INFO, target=`wasmd_observability`, without fabricated spans or global subscriber installation. Maximum 683 records per export; applications limit frequency.

### OpenTelemetry

With `features = ["opentelemetry"]`, use:

```rust
// The application-configured provider supplies meter; this library does not initialize a provider.
let exporter = wasmd_observability::OpenTelemetryExporter::new(&meter);
exporter.publish(&metrics.snapshot());
```

This is a **u64 Gauge bridge for preaggregated snapshots**, not native OTel Histograms or Counter.add increments. Metrics use `wasmd.snapshot.*`; `METRIC_DEFINITIONS` lists **36 static names/units**, covering events, latency count/sum/buckets, trap reasons, fuel, delivery health, GC, and pool counts. Export converts exclusive buckets to cumulative `le` with saturating addition; +Inf includes all samples. Native Histogram/OTLP conversion requires a separate protocol/SDK pipeline, not functionality already provided here.

Labels are fixed `operation/artifact/outcome/le/reason`, with empty strings for absent labels. 658 base + optional fuel 1 + GC 8 + pool 16 = **683 points maximum per snapshot**. Repeating snapshots records identical gauges without increments. Publish serially in sample order; older snapshots overwrite newer values if sent later. SDK aggregation/retention follows the application's provider; no provider means no output.

Raw Snapshots retain GC step/status and pool status; this bridge exports only public numeric subsets, without inventing successful-collection counts from enums. Unobserved fuel/resources are omitted; previously exported gauges may persist in providers, so omission is not deletion. Understand latest-observed semantics before use.

Different Metrics require explicitly managed instrument scopes or separate pipelines; identical meters/labels alias one series. The library does not create unlimited Store/pool IDs or guarantee remote backends retain instrumentation scopes as identities. Applications verify their SDK/backend configuration.

### Dependencies and MSRV

Pinned `tracing = 0.1.44` (existing lock, MSRV 1.65) and `opentelemetry = 0.32.0` (MSRV 1.75), enabling only std / metrics respectively with defaults disabled. Acceptance remains Rust 1.85.1; existing versions are unchanged. Lock additions are only the OTel API and local adapter, not an SDK. API checks use [tracing docs](https://docs.rs/tracing/0.1.44/tracing/), [OpenTelemetry metrics docs](https://docs.rs/opentelemetry/0.32.0/opentelemetry/metrics/), and exact-version local sources/Cargo.toml. `cranelift` supports example/embedding dual-backend tests without making production adapters depend on Engine/backends.

## Acceptance

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/check-m24-4.ps1
```

Scripts run serial locked Cargo: workspace, minimal interpreter, separate exporter features, strict Clippy, rustdoc, fmt, 20 concurrency/resource rounds, real Rust DWARF, examples, and dual-backend suites. Default dependency trees separately exclude tracing/OTel leakage. Logs: `target/m24-4-acceptance/`. See [M24 plan](M24_OBSERVABILITY_AND_RUNTIME_HOOKS.md) for final counts/status. M24.5 completed explicit CLI run integration, off/on cost evidence, and final boundary audits: [final acceptance](M24_FINAL_ACCEPTANCE.md). This page retains the M24.4 adapter contract.
