//! Bounded, lossy metrics for wasmd. No exporter runs inside the runtime callback.
//!
//! Attach [`Metrics::observer`] to an Engine or Store, then take and export snapshots
//! on an application-owned thread. One instance is one accounting scope: do not
//! combine unrelated pools/GC domains if their latest resource gauges matter.
//! Counts describe delivered observations, not exact runtime totals. A finite
//! lifetime budget and contention can drop events; inspect snapshot health fields.
//! Optional `tracing` and `opentelemetry` bridges are explicit, synchronous exports;
//! neither installs a subscriber/provider, spawns threads, nor configures network I/O.

mod export;
#[cfg(feature = "opentelemetry")]
mod otel;
#[cfg(test)]
mod tests;

pub use export::{METRIC_DEFINITIONS, Measurement, MetricDefinition};
#[cfg(feature = "opentelemetry")]
pub use otel::OpenTelemetryExporter;

use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU64, Ordering},
};
use wasmd_runtime::{
    GcObservation, ObservedArtifact as Artifact, ObservedOperation as Operation,
    ObservedOutcome as Outcome, ObservedTrap, Observer, ObserverHandle, ObserverStats,
    PoolObservation, ResourceObservation, RuntimeEvent,
};

/// Inclusive nanosecond upper bounds; the tenth bucket is overflow (+infinity).
pub const LATENCY_BOUNDS_NS: [u64; 9] = [
    1_000,
    10_000,
    100_000,
    1_000_000,
    10_000_000,
    100_000_000,
    1_000_000_000,
    10_000_000_000,
    60_000_000_000,
];
/// Fixed operation × artifact × outcome cardinality. No user labels are accepted.
pub const SERIES_COUNT: usize = 11 * 3 * 2;
const OPERATIONS: [Operation; 11] = [
    Operation::Compile,
    Operation::Instantiate,
    Operation::Call,
    Operation::HostCall,
    Operation::Trap,
    Operation::Fuel,
    Operation::GcCollect,
    Operation::GcStep,
    Operation::GcRelease,
    Operation::PoolAdmission,
    Operation::PoolState,
];
const ARTIFACTS: [Artifact; 3] = [Artifact::Core, Artifact::Component, Artifact::Runtime];
const OUTCOMES: [Outcome; 2] = [Outcome::Success, Outcome::Failure];
const TRAPS: [ObservedTrap; 10] = [
    ObservedTrap::Fault,
    ObservedTrap::ResourceLimit,
    ObservedTrap::FuelExhausted,
    ObservedTrap::Cancelled,
    ObservedTrap::EpochDeadline,
    ObservedTrap::ProcessExit,
    ObservedTrap::ProcessSignal,
    ObservedTrap::Exception,
    ObservedTrap::Host,
    ObservedTrap::AsyncRequired,
];

/// Fixed-memory latency distribution. Buckets are exclusive, NOT cumulative.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Histogram {
    /// One bucket per upper bound, followed by overflow. Zero is in bucket zero.
    pub buckets: [u64; 10],
    /// Number of recorded latency samples, saturating independently of the sum.
    pub count: u64,
    /// Sum of inclusive wall-clock durations, not CPU time or exclusive work.
    pub sum_ns: u64,
    /// At least one field overflowed. No exact percentile/sum claim is then valid.
    pub saturated: bool,
}
impl Histogram {
    fn record(&mut self, ns: u64) {
        let bucket = LATENCY_BOUNDS_NS.partition_point(|bound| *bound < ns);
        add(&mut self.buckets[bucket], 1, &mut self.saturated);
        add(&mut self.count, 1, &mut self.saturated);
        add(&mut self.sum_ns, ns, &mut self.saturated);
    }
}

/// Aggregation of delivered observations for one fixed label tuple.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Series {
    /// Delivered event count; not an exact runtime operation count.
    pub events: u64,
    /// Latency-bearing operations only. Trap, Fuel and `PoolState` have no samples.
    pub latency: Histogram,
    /// Event count overflowed (histogram overflow has its own flag).
    pub saturated: bool,
}

/// Detached, fixed-size value snapshot; safe to export without holding runtime locks.
#[derive(Clone, Debug)]
pub struct Snapshot {
    series: [Series; SERIES_COUNT],
    traps: [u64; 10],
    /// Latest delivered Fuel observation; never a consumed-fuel delta. May be stale.
    pub fuel_remaining: Option<u64>,
    /// Latest delivered GC observation, not a sum or an exact current domain state.
    pub gc: Option<GcObservation>,
    /// Latest delivered pool observation. Cumulative counters are assigned, never added.
    pub pool: Option<PoolObservation>,
    /// Delivery stats from the owned handle. Concurrent reads are approximate.
    pub delivery: ObserverStats,
    /// Callback could not acquire the adapter lock (busy or poisoned); saturating.
    pub dropped: u64,
    /// Unknown labels or structurally inconsistent payloads rejected; saturating.
    pub rejected: u64,
    /// Any stored accumulator overflowed. Loss counters saturate at their max value.
    pub saturated: bool,
}
impl Default for Snapshot {
    fn default() -> Self {
        Self {
            series: [Series::default(); SERIES_COUNT],
            traps: [0; 10],
            fuel_remaining: None,
            gc: None,
            pool: None,
            delivery: ObserverStats {
                attempted: 0,
                suppressed: 0,
                panicked: false,
            },
            dropped: 0,
            rejected: 0,
            saturated: false,
        }
    }
}
impl Snapshot {
    /// Look up a fixed tuple. Future unknown labels return `None`, never grow storage.
    #[must_use]
    pub fn series(
        &self,
        operation: Operation,
        artifact: Artifact,
        outcome: Outcome,
    ) -> Option<&Series> {
        index(operation, artifact, outcome).map(|i| &self.series[i])
    }
    /// All 66 rows in stable operation/artifact/outcome order, including zero rows.
    pub fn iter(&self) -> impl Iterator<Item = (Operation, Artifact, Outcome, &Series)> {
        self.series.iter().enumerate().map(|(i, row)| {
            (
                OPERATIONS[i / 6],
                ARTIFACTS[(i / 2) % 3],
                OUTCOMES[i % 2],
                row,
            )
        })
    }
    /// Count of escaping Trap events only, not duplicate Call/HostCall error fields.
    #[must_use]
    pub fn traps(&self, reason: ObservedTrap) -> Option<u64> {
        TRAPS
            .iter()
            .position(|r| *r == reason)
            .map(|i| self.traps[i])
    }
}

#[derive(Default)]
struct Accumulator {
    state: Mutex<Snapshot>,
    dropped: AtomicU64,
    rejected: AtomicU64,
}

/// Shared, finite-budget collector. Clones share measurements and delivery budget.
/// There is no reset: construct a new instance for a new lifetime/accounting scope.
#[derive(Clone)]
pub struct Metrics {
    accumulator: Arc<Accumulator>,
    observer: ObserverHandle,
}
impl Metrics {
    /// Create a collector with a finite lifetime callback budget (zero disables it).
    #[must_use]
    pub fn new(max_events: usize) -> Self {
        let accumulator = Arc::new(Accumulator::default());
        let observer = ObserverHandle::new(accumulator.clone(), max_events);
        Self {
            accumulator,
            observer,
        }
    }
    /// Clone the owned runtime handle, preserving the shared budget and health stats.
    #[must_use]
    pub fn observer(&self) -> ObserverHandle {
        self.observer.clone()
    }

    /// Copy fixed-size metrics under a short lock. Call outside guest execution.
    /// This reader may wait; the callback uses `try_lock` and drops rather than waits.
    /// Rows/resource gauges are consistent; delivery/loss counters are approximate
    /// concurrent samples. Poisoned state is readable, but future callbacks drop.
    #[must_use]
    pub fn snapshot(&self) -> Snapshot {
        let mut snapshot = self
            .accumulator
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        snapshot.delivery = self.observer.stats();
        snapshot.dropped = self.accumulator.dropped.load(Ordering::Relaxed);
        snapshot.rejected = self.accumulator.rejected.load(Ordering::Relaxed);
        snapshot
    }
}
impl Observer for Accumulator {
    fn on_event(&self, event: &RuntimeEvent) {
        let Some(i) = index(event.operation, event.artifact, event.outcome) else {
            increment(&self.rejected);
            return;
        };
        if !valid_payload(event) {
            increment(&self.rejected);
            return;
        }
        let Ok(mut state) = self.state.try_lock() else {
            increment(&self.dropped);
            return;
        };
        let row = &mut state.series[i];
        add(&mut row.events, 1, &mut row.saturated);
        if has_latency(event.operation) {
            row.latency.record(event.elapsed_ns);
        }
        let overflowed = row.saturated || row.latency.saturated;
        state.saturated |= overflowed;
        if event.operation == Operation::Trap {
            if let Some(i) = event.trap.and_then(|r| TRAPS.iter().position(|t| *t == r)) {
                let mut saturated = false;
                add(&mut state.traps[i], 1, &mut saturated);
                state.saturated |= saturated;
            }
        }
        if let Some(fuel) = event.fuel_remaining {
            state.fuel_remaining = Some(fuel);
        }
        match event.resources {
            Some(ResourceObservation::Gc(gc)) => state.gc = Some(gc),
            Some(ResourceObservation::Pool(pool)) => state.pool = Some(pool),
            _ => {}
        }
    }
}
fn index(operation: Operation, artifact: Artifact, outcome: Outcome) -> Option<usize> {
    Some(
        OPERATIONS.iter().position(|op| *op == operation)? * 6
            + ARTIFACTS.iter().position(|a| *a == artifact)? * 2
            + usize::from(outcome == Outcome::Failure),
    )
}
fn has_latency(operation: Operation) -> bool {
    !matches!(
        operation,
        Operation::Trap | Operation::Fuel | Operation::PoolState
    )
}
fn valid_payload(event: &RuntimeEvent) -> bool {
    if event.trap.is_some_and(|r| !TRAPS.contains(&r)) {
        return false;
    }
    if event.fuel_remaining.is_some() && event.operation != Operation::Fuel {
        return false;
    }
    match event.resources {
        None => true,
        Some(ResourceObservation::Gc(_)) => {
            event.artifact == Artifact::Runtime
                && matches!(
                    event.operation,
                    Operation::GcCollect | Operation::GcStep | Operation::GcRelease
                )
        }
        Some(ResourceObservation::Pool(_)) => {
            event.artifact == Artifact::Runtime
                && matches!(
                    event.operation,
                    Operation::PoolAdmission | Operation::PoolState
                )
        }
        Some(_) => false,
    }
}
fn add(value: &mut u64, delta: u64, saturated: &mut bool) {
    *saturated |= value.checked_add(delta).is_none();
    *value = value.saturating_add(delta);
}
fn increment(value: &AtomicU64) {
    let _ = value.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
        Some(n.saturating_add(1))
    });
}
