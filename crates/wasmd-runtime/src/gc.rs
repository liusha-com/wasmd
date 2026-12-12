//! Lifetime-based logical GC admission and allocation/collector telemetry.
#[cfg(test)]
mod graph_tests;
#[cfg(test)]
mod observer_tests;
mod step;
#[cfg(test)]
mod step_tests;
use crate::{
    RuntimeConfig, Trap, Value,
    value::{GcObject, GcObjectKind},
};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::Duration;
pub(crate) use step::GcStepState;
pub use step::{GcStepReport, GcStepStatus, GcWorkBudget};
use wasmd_types::TypeIndex;

/// Snapshot of a Store allocation domain. Store clones share this domain.
///
/// Bytes measure object headers, logical Value slots and supertype indices, not
/// allocator overhead, vector spare capacity, pool caches or recursively reached objects.
/// Live/peak charges include admitted constructions in progress. Counters saturate.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct GcStats {
    /// Charged objects, including rooted objects and uncollected cycles.
    pub live_objects: usize,
    /// Currently charged logical bytes.
    pub live_bytes: usize,
    /// High-water mark of charged objects.
    pub peak_objects: usize,
    /// High-water mark of charged logical bytes.
    pub peak_bytes: usize,
    /// Successfully constructed objects.
    pub allocations: u64,
    /// Total logical bytes successfully constructed.
    pub allocated_bytes: u64,
    /// Rejected or rolled-back construction attempts.
    pub allocation_failures: u64,
    /// Successfully constructed objects subsequently destroyed (including ordinary Arc release).
    pub released_objects: u64,
    /// Logical bytes released by destruction, not just tracing collection.
    pub released_bytes: u64,
    /// Returned synchronous collector calls, including empty and conservatively deferred calls.
    pub collections: u64,
    /// Collector calls requested by allocation pressure or a full tracking registry.
    pub pressure_collections: u64,
    /// Attempts conservatively deferred by a busy or poisoned candidate lock.
    /// A subset of collections; these attempts clear no candidate fields.
    pub deferred_collections: u64,
    /// Live tracked objects considered by completed collections, summed across calls.
    pub scanned_objects: u64,
    /// Value slots visited during incoming-edge counting and reachability tracing.
    pub scanned_values: u64,
    /// Duration of the last complete synchronous collection.
    pub last_pause: Duration,
    /// Longest observed synchronous collection (not a deadline guarantee).
    pub max_pause: Duration,
    /// Sum of complete synchronous collection durations.
    pub total_pause: Duration,
    /// Returned bounded-step calls (including no-work statuses, excluding entry interrupts).
    pub steps: u64,
    /// Weak registry slots inspected by bounded steps.
    pub step_scanned_slots: u64,
    /// Candidate objects admitted by bounded steps.
    pub step_candidates: u64,
    /// Value slots visited in bounded incoming/mark passes.
    pub step_scanned_values: u64,
    /// Duration of the last bounded graph step, excluding explicit pending release.
    pub last_step_pause: Duration,
    /// Maximum observed bounded graph-step duration; not a deadline guarantee.
    pub max_step_pause: Duration,
    /// Completed nonempty pending-batch releases, including full-collection drains.
    pub release_calls: u64,
    /// Last pending release duration, which can include arbitrary host destructors.
    pub last_release_pause: Duration,
    /// Maximum observed pending release duration (not automatic Store teardown).
    pub max_release_pause: Duration,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct GcAccounting(Arc<Mutex<GcStats>>);

impl GcAccounting {
    pub(crate) fn stepped(&self, report: GcStepReport, pause: Duration) {
        let mut stats = self.lock();
        stats.steps = stats.steps.saturating_add(1);
        stats.step_scanned_slots = stats
            .step_scanned_slots
            .saturating_add(report.scanned_slots as u64);
        stats.step_candidates = stats
            .step_candidates
            .saturating_add(report.candidate_objects as u64);
        stats.step_scanned_values = stats
            .step_scanned_values
            .saturating_add(report.visited_values as u64);
        stats.last_step_pause = pause;
        stats.max_step_pause = stats.max_step_pause.max(pause);
    }

    pub(crate) fn released_pending(&self, pause: Duration) {
        let mut stats = self.lock();
        stats.release_calls = stats.release_calls.saturating_add(1);
        stats.last_release_pause = pause;
        stats.max_release_pause = stats.max_release_pause.max(pause);
    }
    fn lock(&self) -> MutexGuard<'_, GcStats> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(crate) fn snapshot(&self) -> GcStats {
        *self.lock()
    }

    pub(crate) fn failed(&self) {
        let mut stats = self.lock();
        stats.allocation_failures = stats.allocation_failures.saturating_add(1);
    }

    pub(crate) fn reserve(&self, bytes: usize, config: RuntimeConfig) -> Result<GcCharge, Trap> {
        let mut stats = self.lock();
        if stats.live_objects >= config.max_gc_objects {
            return Err(Trap::GcHeapExhausted);
        }
        if bytes > config.max_gc_bytes.saturating_sub(stats.live_bytes) {
            return Err(Trap::GcBytesExhausted);
        }
        stats.live_objects += 1;
        stats.live_bytes += bytes;
        stats.peak_objects = stats.peak_objects.max(stats.live_objects);
        stats.peak_bytes = stats.peak_bytes.max(stats.live_bytes);
        Ok(GcCharge {
            accounting: self.clone(),
            bytes,
            committed: false,
        })
    }

    pub(crate) fn collected(&self, work: CollectionWork, pause: Duration, pressure: bool) {
        let mut stats = self.lock();
        stats.collections = stats.collections.saturating_add(1);
        stats.pressure_collections = stats
            .pressure_collections
            .saturating_add(u64::from(pressure));
        stats.deferred_collections = stats
            .deferred_collections
            .saturating_add(u64::from(work.deferred));
        stats.scanned_objects = stats.scanned_objects.saturating_add(work.objects as u64);
        stats.scanned_values = stats.scanned_values.saturating_add(work.values);
        stats.last_pause = pause;
        stats.max_pause = stats.max_pause.max(pause);
        stats.total_pause = stats.total_pause.saturating_add(pause);
    }
}

#[derive(Debug)]
pub(crate) struct GcCharge {
    accounting: GcAccounting,
    bytes: usize,
    committed: bool,
}

impl GcCharge {
    pub(crate) fn commit(&mut self) {
        let mut stats = self.accounting.lock();
        stats.allocations = stats.allocations.saturating_add(1);
        stats.allocated_bytes = stats.allocated_bytes.saturating_add(self.bytes as u64);
        self.committed = true;
    }
}

impl Drop for GcCharge {
    fn drop(&mut self) {
        let mut stats = self.accounting.lock();
        stats.live_objects -= 1;
        stats.live_bytes -= self.bytes;
        if self.committed {
            stats.released_objects = stats.released_objects.saturating_add(1);
            stats.released_bytes = stats.released_bytes.saturating_add(self.bytes as u64);
        } else {
            stats.allocation_failures = stats.allocation_failures.saturating_add(1);
        }
    }
}

pub(crate) fn allocation_bytes(slots: usize, supertypes: usize) -> Option<usize> {
    slots
        .checked_mul(std::mem::size_of::<Value>())?
        .checked_add(supertypes.checked_mul(std::mem::size_of::<TypeIndex>())?)?
        .checked_add(std::mem::size_of::<GcObject>())
}

#[derive(Clone, Copy, Default)]
pub(crate) struct CollectionWork {
    pub(crate) objects: usize,
    pub(crate) values: u64,
    pub(crate) deferred: bool,
}

fn values(kind: &GcObjectKind) -> &[Value] {
    match kind {
        GcObjectKind::Struct(values) | GcObjectKind::Array(values) => values,
    }
}

/// A non-moving, candidate-local, consistent graph transaction. Never follow a
/// foreign object or wait while holding another object's lock. This is deliberately
/// synchronous and conservative, not an incremental collector/write barrier.
pub(crate) fn collect_candidates(registry: &[Weak<GcObject>]) -> CollectionWork {
    let mut objects: Vec<_> = registry.iter().filter_map(Weak::upgrade).collect();
    objects.sort_unstable_by_key(|object| Arc::as_ptr(object) as usize);
    objects.dedup_by(|left, right| Arc::ptr_eq(left, right));
    let trace = trace_candidates(&objects, usize::MAX);
    let work = trace.work;
    drop(ReleaseBatch {
        objects,
        detached: trace.detached,
    });
    work
}

#[derive(Debug, Default)]
struct ReleaseBatch {
    objects: Vec<Arc<GcObject>>,
    detached: Vec<(usize, Vec<Value>)>,
}

impl Drop for ReleaseBatch {
    fn drop(&mut self) {
        for (index, payload) in self.detached.drain(..) {
            if let Some(pool) = &self.objects[index].pool {
                pool.recycle_payload(payload);
            } else {
                drop(payload);
            }
        }
        // Candidate pins are dropped by Rust after all detached payloads. This
        // can cascade through foreign objects and must never happen in a step.
    }
}

struct TraceResult {
    work: CollectionWork,
    required_values: usize,
    detached: Vec<(usize, Vec<Value>)>,
}

fn trace_candidates(objects: &[Arc<GcObject>], value_budget: usize) -> TraceResult {
    let mut result = CollectionWork {
        objects: objects.len(),
        ..CollectionWork::default()
    };
    let mut locked = Vec::with_capacity(objects.len());
    for object in objects {
        if let Ok(guard) = object.kind.try_lock() {
            locked.push(guard);
        } else {
            // Skipping just one object's edges invalidates root arithmetic.
            // Local guards drop before the temporary object references.
            result.deferred = true;
            return TraceResult {
                work: result,
                required_values: 0,
                detached: Vec::new(),
            };
        }
    }
    // Inspect lengths, not elements, before visiting the graph. Reserve enough
    // budget for both incoming counting and the worst-case complete mark pass.
    let required_values = locked
        .iter()
        .try_fold(0_usize, |sum, kind| {
            sum.checked_add(values(kind).len().checked_mul(2)?)
        })
        .unwrap_or(usize::MAX);
    if required_values > value_budget {
        return TraceResult {
            work: result,
            required_values,
            detached: Vec::new(),
        };
    }
    let indices: HashMap<_, _> = objects
        .iter()
        .enumerate()
        .map(|(index, object)| (Arc::as_ptr(object) as usize, index))
        .collect();
    let mut incoming = vec![0_usize; objects.len()];
    for kind in &locked {
        for value in values(kind) {
            result.values = result.values.saturating_add(1);
            if let Value::GcRef(Some(reference)) = value {
                if let Some(&index) = indices.get(&(Arc::as_ptr(&reference.0) as usize)) {
                    incoming[index] += 1;
                }
            }
        }
    }
    // Exactly one temporary Arc per candidate. Worklists hold indices so they
    // cannot distort external-root counts.
    let mut work = Vec::new();
    let mut marked = vec![false; objects.len()];
    for (index, object) in objects.iter().enumerate() {
        if Arc::strong_count(object) > 1 + incoming[index] {
            marked[index] = true;
            work.push(index);
        }
    }
    while let Some(index) = work.pop() {
        for value in values(&locked[index]) {
            result.values = result.values.saturating_add(1);
            if let Value::GcRef(Some(reference)) = value {
                if let Some(&child) = indices.get(&(Arc::as_ptr(&reference.0) as usize)) {
                    if !marked[child] {
                        marked[child] = true;
                        work.push(child);
                    }
                }
            }
        }
    }
    // Value destruction can call arbitrary host code. Detach payloads while
    // locked, then destroy/recycle them only after *all* graph locks are released.
    let mut detached = Vec::with_capacity(objects.len());
    for (index, kind) in locked.iter_mut().enumerate() {
        if !marked[index] {
            match &mut **kind {
                GcObjectKind::Struct(values) | GcObjectKind::Array(values) => {
                    detached.push((index, std::mem::take(values)));
                }
            }
        }
    }
    drop(locked);
    TraceResult {
        work: result,
        required_values,
        detached,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{GcKind, Store};

    #[test]
    fn checked_layout_and_capacity_fail_before_payload_initialization() {
        assert!(allocation_bytes(usize::MAX, 0).is_none());
        assert!(allocation_bytes(0, usize::MAX).is_none());
        let mut store = Store::new(RuntimeConfig {
            max_gc_bytes: usize::MAX,
            ..RuntimeConfig::default()
        });
        for (slots, trap) in [
            (usize::MAX, Trap::GcBytesExhausted),
            (
                (isize::MAX as usize) / std::mem::size_of::<Value>() + 1,
                Trap::GcAllocationFailed,
            ),
        ] {
            assert_eq!(
                store.allocate_gc(
                    TypeIndex::new(0),
                    Arc::default(),
                    GcKind::Array,
                    slots,
                    |_| panic!("initializer must not run")
                ),
                Err(trap)
            );
        }
        let stats = store.gc_stats();
        assert_eq!(
            (
                stats.live_objects,
                stats.live_bytes,
                stats.allocations,
                stats.allocation_failures
            ),
            (0, 0, 0, 2)
        );
    }

    #[test]
    fn initializer_errors_and_panics_refund_the_entire_reservation() {
        let mut store = Store::default();
        assert_eq!(
            store.allocate_gc(
                TypeIndex::new(0),
                Arc::default(),
                GcKind::Array,
                2,
                |values| {
                    values.push(Value::I32(1));
                    Err(Trap::Unreachable)
                }
            ),
            Err(Trap::Unreachable)
        );
        let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = store.allocate_gc(TypeIndex::new(0), Arc::default(), GcKind::Array, 2, |_| {
                panic!("injected initializer panic")
            });
        }));
        assert!(panic.is_err());
        let stats = store.gc_stats();
        assert_eq!(
            (
                stats.live_objects,
                stats.live_bytes,
                stats.allocations,
                stats.allocation_failures
            ),
            (0, 0, 0, 2)
        );
        assert_eq!(
            stats.released_objects, 0,
            "rollback is not successful-object destruction"
        );
    }

    #[test]
    fn supertype_metadata_is_charged_and_refunded_exactly() {
        let bytes = allocation_bytes(0, 3).unwrap();
        let mut store = Store::new(RuntimeConfig {
            max_gc_bytes: bytes,
            ..RuntimeConfig::default()
        });
        let root = store
            .allocate_gc(
                TypeIndex::new(0),
                Arc::new(crate::value::GcType {
                    supertypes: vec![TypeIndex::new(0); 3],
                    ..Default::default()
                }),
                GcKind::Struct,
                0,
                |_| Ok(()),
            )
            .unwrap();
        assert_eq!(store.gc_stats().live_bytes, bytes);
        drop(root);
        assert_eq!(store.gc_stats().live_bytes, 0);
        assert_eq!(store.gc_stats().released_bytes, bytes as u64);
    }
}
