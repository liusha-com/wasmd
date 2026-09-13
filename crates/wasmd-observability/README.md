# wasmd-observability

Opt-in, bounded, lossy metrics for wasmd runtime observers. The default feature set
has no third-party adapter dependencies. Runtime callbacks update fixed-size
counters/histograms; applications explicitly export detached snapshots.

- 66 operation/artifact/outcome rows; 10 fixed latency buckets.
- Finite shared callback budget, non-waiting writer, visible loss/saturation stats.
- Latest GC/pool/fuel observations, never sums of repeated cumulative snapshots.
- Optional `tracing` snapshot logging and `opentelemetry` API-only gauge bridge.
- No SDK setup, transport, background worker, guest values or dynamic labels.

```rust
use wasmd_observability::Metrics;

let metrics = Metrics::new(100_000);
// Pass metrics.observer() to wasmd Config::with_observer or Store::set_observer.
let snapshot = metrics.snapshot(); // On an application-owned control/export path.
snapshot.visit(|point| { /* fixed labels and a numeric gauge */ });
```

Counters describe delivered observations, not exact execution totals. Inspect
`delivery`, `dropped`, `rejected`, and `saturated` together. Keep one Metrics per
accounting scope if latest pool/GC/fuel gauges matter. Clones share the scope and
lifetime budget. Optional export code runs synchronously on the caller, not in the
runtime callback. It can block or panic according to the application's provider.

The OpenTelemetry bridge records cumulative snapshot values as gauges; it is not
a native OTel Histogram or a delta Counter exporter. Repeated snapshots do not add
their old counts again. Serialize exports in sampling order. All runtime/adapter
health statistics and latest gauges can be stale or approximate under event loss.

Repository example:

```text
cargo run -p wasmd-observability --example metrics --locked -j 1
```

See the repository's `docs/M24_METRICS_ADAPTER.md` for bucket boundaries, metric
schema, scope isolation, export semantics, dependency versions and acceptance.
