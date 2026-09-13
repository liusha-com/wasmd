//! API-only bridge: the application owns SDK configuration, scheduling and transport.
use crate::{METRIC_DEFINITIONS, Snapshot};
use opentelemetry::{
    KeyValue,
    metrics::{Gauge, Meter},
};

/// Fixed instruments publishing preaggregated snapshots as synchronous gauges.
/// This is NOT a native OpenTelemetry Histogram or delta-counter exporter. Repeated
/// publication records the same cumulative values rather than adding them again.
/// Use one collector/scope per exporter; sharing the same Meter with other collectors
/// without distinct application-owned instrumentation scopes aliases their series.
pub struct OpenTelemetryExporter {
    gauges: [Gauge<u64>; METRIC_DEFINITIONS.len()],
}
impl OpenTelemetryExporter {
    /// Build the closed instrument set using an application-owned Meter. No global
    /// provider, SDK, collector endpoint, threads or network transport is installed.
    #[must_use]
    pub fn new(meter: &Meter) -> Self {
        Self {
            gauges: std::array::from_fn(|i| {
                let definition = METRIC_DEFINITIONS[i];
                meter
                    .u64_gauge(definition.name)
                    .with_unit(definition.unit)
                    .with_description("Lossy wasmd cumulative/latest snapshot; not a delta")
                    .build()
            }),
        }
    }
    /// Publish only on an application-owned export path, outside guest execution.
    /// Provider code can block, allocate or panic. Publish snapshots in sampling order;
    /// an older snapshot would overwrite newer gauges. This method does not flush.
    pub fn publish(&self, snapshot: &Snapshot) {
        snapshot.visit(|point| {
            self.gauges[point.metric].record(
                point.value,
                &[
                    KeyValue::new("operation", point.operation),
                    KeyValue::new("artifact", point.artifact),
                    KeyValue::new("outcome", point.outcome),
                    KeyValue::new("le", point.le),
                    KeyValue::new("reason", point.reason),
                ],
            );
        });
    }
}
