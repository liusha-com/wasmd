//! Fixed export schema, shared by optional bridges.
use crate::{Snapshot, has_latency};
use wasmd_runtime::{
    ObservedArtifact as Artifact, ObservedOperation as Operation, ObservedOutcome as Outcome,
    ObservedTrap,
};

/// Static instrument name/unit. All exported instruments are snapshot gauges.
#[derive(Clone, Copy, Debug)]
pub struct MetricDefinition {
    /// Stable name; no module names, URLs or identifiers.
    pub name: &'static str,
    /// Unit shared by all measurements of this instrument.
    pub unit: &'static str,
}
/// Closed metric schema. Optional exporters never create instruments from guest data.
pub const METRIC_DEFINITIONS: [MetricDefinition; 36] = [
    MetricDefinition {
        name: "wasmd.snapshot.events",
        unit: "{event}",
    },
    MetricDefinition {
        name: "wasmd.snapshot.duration.count",
        unit: "{sample}",
    },
    MetricDefinition {
        name: "wasmd.snapshot.duration.sum",
        unit: "ns",
    },
    MetricDefinition {
        name: "wasmd.snapshot.duration.bucket",
        unit: "{sample}",
    },
    MetricDefinition {
        name: "wasmd.snapshot.traps",
        unit: "{event}",
    },
    MetricDefinition {
        name: "wasmd.snapshot.fuel.remaining",
        unit: "{unit}",
    },
    MetricDefinition {
        name: "wasmd.snapshot.delivery.attempted",
        unit: "{event}",
    },
    MetricDefinition {
        name: "wasmd.snapshot.delivery.suppressed",
        unit: "{event}",
    },
    MetricDefinition {
        name: "wasmd.snapshot.delivery.panicked",
        unit: "1",
    },
    MetricDefinition {
        name: "wasmd.snapshot.adapter.dropped",
        unit: "{event}",
    },
    MetricDefinition {
        name: "wasmd.snapshot.adapter.rejected",
        unit: "{event}",
    },
    MetricDefinition {
        name: "wasmd.snapshot.adapter.saturated",
        unit: "1",
    },
    MetricDefinition {
        name: "wasmd.snapshot.gc.live_objects",
        unit: "{item}",
    },
    MetricDefinition {
        name: "wasmd.snapshot.gc.live_bytes",
        unit: "By",
    },
    MetricDefinition {
        name: "wasmd.snapshot.gc.scanned_objects",
        unit: "{item}",
    },
    MetricDefinition {
        name: "wasmd.snapshot.gc.scanned_values",
        unit: "{item}",
    },
    MetricDefinition {
        name: "wasmd.snapshot.gc.released_pins",
        unit: "{item}",
    },
    MetricDefinition {
        name: "wasmd.snapshot.gc.pending_release_objects",
        unit: "{item}",
    },
    MetricDefinition {
        name: "wasmd.snapshot.gc.pressure",
        unit: "1",
    },
    MetricDefinition {
        name: "wasmd.snapshot.gc.deferred",
        unit: "1",
    },
    MetricDefinition {
        name: "wasmd.snapshot.pool.in_use",
        unit: "{item}",
    },
    MetricDefinition {
        name: "wasmd.snapshot.pool.reserved_bytes",
        unit: "By",
    },
    MetricDefinition {
        name: "wasmd.snapshot.pool.peak_in_use",
        unit: "{item}",
    },
    MetricDefinition {
        name: "wasmd.snapshot.pool.peak_reserved_bytes",
        unit: "By",
    },
    MetricDefinition {
        name: "wasmd.snapshot.pool.admitted",
        unit: "{item}",
    },
    MetricDefinition {
        name: "wasmd.snapshot.pool.released",
        unit: "{item}",
    },
    MetricDefinition {
        name: "wasmd.snapshot.pool.rejected",
        unit: "{item}",
    },
    MetricDefinition {
        name: "wasmd.snapshot.pool.failed",
        unit: "{item}",
    },
    MetricDefinition {
        name: "wasmd.snapshot.pool.idle_memory_bytes",
        unit: "By",
    },
    MetricDefinition {
        name: "wasmd.snapshot.pool.idle_table_elements",
        unit: "{item}",
    },
    MetricDefinition {
        name: "wasmd.snapshot.pool.idle_operand_values",
        unit: "{item}",
    },
    MetricDefinition {
        name: "wasmd.snapshot.pool.idle_gc_slots",
        unit: "{item}",
    },
    MetricDefinition {
        name: "wasmd.snapshot.pool.idle_gc_payload_values",
        unit: "{item}",
    },
    MetricDefinition {
        name: "wasmd.snapshot.pool.reuse_hits",
        unit: "{item}",
    },
    MetricDefinition {
        name: "wasmd.snapshot.pool.reuse_misses",
        unit: "{item}",
    },
    MetricDefinition {
        name: "wasmd.snapshot.pool.reuse_evictions",
        unit: "{item}",
    },
];
const BUCKET_LABELS: [&str; 10] = [
    "1000",
    "10000",
    "100000",
    "1000000",
    "10000000",
    "100000000",
    "1000000000",
    "10000000000",
    "60000000000",
    "+Inf",
];
const TRAP_LABELS: [(ObservedTrap, &str); 10] = [
    (ObservedTrap::Fault, "fault"),
    (ObservedTrap::ResourceLimit, "resource_limit"),
    (ObservedTrap::FuelExhausted, "fuel_exhausted"),
    (ObservedTrap::Cancelled, "cancelled"),
    (ObservedTrap::EpochDeadline, "epoch_deadline"),
    (ObservedTrap::ProcessExit, "process_exit"),
    (ObservedTrap::ProcessSignal, "process_signal"),
    (ObservedTrap::Exception, "exception"),
    (ObservedTrap::Host, "host"),
    (ObservedTrap::AsyncRequired, "async_required"),
];

/// One numeric snapshot measurement; every label is selected from a fixed vocabulary.
#[derive(Clone, Copy, Debug)]
pub struct Measurement {
    /// Index into [`METRIC_DEFINITIONS`].
    pub metric: usize,
    /// Fixed operation, or empty for global scope.
    pub operation: &'static str,
    /// Fixed artifact, or empty for global scope.
    pub artifact: &'static str,
    /// Fixed outcome, or empty for global scope.
    pub outcome: &'static str,
    /// Inclusive upper bound for cumulative export buckets, otherwise empty.
    pub le: &'static str,
    /// Fixed trap category, otherwise empty.
    pub reason: &'static str,
    /// Numeric gauge, never a label.
    pub value: u64,
}
impl Snapshot {
    /// Visit a bounded number of measurements without retaining events or allocating.
    /// All values are gauges of this detached snapshot, including cumulative counts.
    /// Histogram buckets are converted from exclusive storage to cumulative `le`
    /// buckets. Trap/Fuel/PoolState emit no latency. Unseen resource/fuel gauges are
    /// omitted; seen gauges can be stale after loss, budget exhaustion or scope reuse.
    /// Visitor code runs on the caller's thread, never under the accumulator lock.
    pub fn visit(&self, mut visitor: impl FnMut(Measurement)) {
        let empty = Measurement {
            metric: 0,
            operation: "",
            artifact: "",
            outcome: "",
            le: "",
            reason: "",
            value: 0,
        };
        for (operation, artifact, outcome, series) in self.iter() {
            let base = Measurement {
                operation: operation_label(operation),
                artifact: artifact_label(artifact),
                outcome: match outcome {
                    Outcome::Success => "success",
                    Outcome::Failure => "failure",
                },
                ..empty
            };
            visitor(Measurement {
                metric: 0,
                value: series.events,
                ..base
            });
            if has_latency(operation) {
                visitor(Measurement {
                    metric: 1,
                    value: series.latency.count,
                    ..base
                });
                visitor(Measurement {
                    metric: 2,
                    value: series.latency.sum_ns,
                    ..base
                });
                let mut cumulative = 0_u64;
                for (count, le) in series.latency.buckets.iter().zip(BUCKET_LABELS) {
                    cumulative = cumulative.saturating_add(*count);
                    visitor(Measurement {
                        metric: 3,
                        value: cumulative,
                        le,
                        ..base
                    });
                }
            }
        }
        for (reason, label) in TRAP_LABELS {
            visitor(Measurement {
                metric: 4,
                value: self.traps(reason).unwrap_or(0),
                reason: label,
                ..empty
            });
        }
        let mut gauge = |metric, value| {
            visitor(Measurement {
                metric,
                value,
                ..empty
            });
        };
        if let Some(fuel) = self.fuel_remaining {
            gauge(5, fuel);
        }
        gauge(6, integer(self.delivery.attempted));
        gauge(7, integer(self.delivery.suppressed));
        gauge(8, u64::from(self.delivery.panicked));
        gauge(9, self.dropped);
        gauge(10, self.rejected);
        gauge(11, u64::from(self.saturated));
        if let Some(gc) = self.gc {
            gauge(12, integer(gc.live_objects));
            gauge(13, integer(gc.live_bytes));
            gauge(14, integer(gc.scanned_objects));
            gauge(15, gc.scanned_values);
            gauge(16, integer(gc.released_pins));
            gauge(17, integer(gc.pending_release_objects));
            gauge(18, u64::from(gc.pressure));
            gauge(19, u64::from(gc.deferred));
        }
        if let Some(pool) = self.pool {
            gauge(20, integer(pool.metrics.in_use));
            gauge(21, pool.metrics.reserved_bytes);
            gauge(22, integer(pool.metrics.peak_in_use));
            gauge(23, pool.metrics.peak_reserved_bytes);
            gauge(24, pool.metrics.admitted);
            gauge(25, pool.metrics.released);
            gauge(26, pool.metrics.rejected);
            gauge(27, pool.metrics.failed);
            gauge(28, pool.metrics.idle_memory_bytes);
            gauge(29, integer(pool.metrics.idle_table_elements));
            gauge(30, integer(pool.metrics.idle_operand_values));
            gauge(31, integer(pool.metrics.idle_gc_slots));
            gauge(32, integer(pool.metrics.idle_gc_payload_values));
            gauge(33, pool.metrics.reuse_hits);
            gauge(34, pool.metrics.reuse_misses);
            gauge(35, pool.metrics.reuse_evictions);
        }
    }

    /// Emit fixed-label numeric snapshot events to the application's tracing subscriber.
    /// This is explicit snapshot logging, not guest spans. Subscriber code can block
    /// or panic; call outside guest execution, with application-owned error isolation.
    #[cfg(feature = "tracing")]
    pub fn emit_tracing(&self) {
        self.visit(|point| {
            let definition = METRIC_DEFINITIONS[point.metric];
            tracing::event!(target: "wasmd_observability", tracing::Level::INFO,
                metric = definition.name, unit = definition.unit,
                operation = point.operation, artifact = point.artifact, outcome = point.outcome,
                le = point.le, reason = point.reason, value = point.value,
                "wasmd snapshot");
        });
    }
}
fn integer(value: usize) -> u64 {
    u64::try_from(value).unwrap_or(u64::MAX)
}
fn operation_label(op: Operation) -> &'static str {
    match op {
        Operation::Compile => "compile",
        Operation::Instantiate => "instantiate",
        Operation::Call => "call",
        Operation::HostCall => "host_call",
        Operation::Trap => "trap",
        Operation::Fuel => "fuel",
        Operation::GcCollect => "gc_collect",
        Operation::GcStep => "gc_step",
        Operation::GcRelease => "gc_release",
        Operation::PoolAdmission => "pool_admission",
        Operation::PoolState => "pool_state",
        _ => "unknown",
    }
}
fn artifact_label(artifact: Artifact) -> &'static str {
    match artifact {
        Artifact::Core => "core",
        Artifact::Component => "component",
        Artifact::Runtime => "runtime",
        _ => "unknown",
    }
}
