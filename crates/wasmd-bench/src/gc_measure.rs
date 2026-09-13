use crate::gc_workloads::{self, Workload};
use serde::Serialize;
use std::{
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Instant,
};
use wasmd::{
    Engine, GcStepStatus, GcWorkBudget, InstanceAllocator, Linker, Module, PoolConfig,
    PoolReuseConfig, Store, Value,
};

pub const WARMUPS: usize = 3;

#[derive(Debug, Serialize)]
pub struct Distribution {
    count: usize,
    p50_ns: u64,
    p95_ns: u64,
    p99_ns: u64,
    max_ns: u64,
}

fn distribution(mut values: Vec<u64>) -> Option<Distribution> {
    if values.is_empty() {
        return None;
    }
    values.sort_unstable();
    let at = |p: usize| values[(values.len() * p).div_ceil(100) - 1];
    Some(Distribution {
        count: values.len(),
        p50_ns: at(50),
        p95_ns: at(95),
        p99_ns: at(99),
        max_ns: *values.last().unwrap(),
    })
}

fn elapsed(start: Instant) -> u64 {
    u64::try_from(start.elapsed().as_nanos()).expect("duration fits u64")
}

#[derive(Debug, Default, Eq, PartialEq, Serialize)]
pub struct Work {
    allocated: u64,
    allocated_bytes: u64,
    peak_objects: usize,
    peak_bytes: usize,
    live_before: usize,
    live_after_pass: usize,
    bytes_after_pass: usize,
    released_after_pass: u64,
    scanned_slots: u64,
    candidates: u64,
    visited_values: u64,
    bounded_detached: usize,
    max_required_values: usize,
    max_pending_objects: usize,
    steps: u64,
    release_calls: u64,
    full_collections: u64,
    budget_too_small: usize,
    pass_complete: bool,
    final_live_objects: usize,
    final_live_bytes: usize,
    host_drops_after_pass: u64,
}

#[derive(Serialize)]
pub struct Sample {
    allocation_ns: u64,
    collection_wall_ns: u64,
    cleanup_ns: u64,
    teardown_ns: u64,
    step_ns: Vec<u64>,
    release_ns: Vec<u64>,
    full_ns: Vec<u64>,
    work: Work,
}

#[derive(Serialize)]
pub struct Measurement {
    workload: Workload,
    pooled: bool,
    batch_objects: usize,
    budget_slots: usize,
    budget_values: usize,
    allocation: Option<Distribution>,
    collection_wall: Option<Distribution>,
    step: Option<Distribution>,
    release: Option<Distribution>,
    full: Option<Distribution>,
    cleanup: Option<Distribution>,
    teardown: Option<Distribution>,
    warm_pool_reuse_hits: u64,
    warm_pool_reuse_misses: u64,
    idle_payload_values: usize,
    idle_gc_slots: usize,
    samples: Vec<Sample>,
}

fn collect(store: &mut Store, count: usize, batch: usize, sample: &mut Sample) {
    if batch == 0 {
        let start = Instant::now();
        store.collect_gc();
        sample.full_ns.push(elapsed(start));
        sample.work.pass_complete = true;
        return;
    }
    let budget = GcWorkBudget {
        max_slots: batch * 4,
        max_objects: batch,
        max_values: batch * 256,
    };
    // Finite guard: each successful batch scans at least one slot; failed batches stop.
    for _ in 0..=count {
        let start = Instant::now();
        let report = store.collect_gc_step(budget).unwrap();
        sample.step_ns.push(elapsed(start));
        assert!(report.scanned_slots <= budget.max_slots);
        assert!(report.candidate_objects <= budget.max_objects);
        assert!(report.visited_values <= budget.max_values);
        sample.work.bounded_detached += report.detached_objects;
        sample.work.max_required_values =
            sample.work.max_required_values.max(report.required_values);
        sample.work.max_pending_objects = sample
            .work
            .max_pending_objects
            .max(report.pending_release_objects);
        if report.pending_release_objects != 0 {
            let start = Instant::now();
            assert_eq!(store.release_gc_pending(), report.pending_release_objects);
            sample.release_ns.push(elapsed(start));
        }
        match report.status {
            GcStepStatus::Progress => (),
            GcStepStatus::PassComplete | GcStepStatus::Idle => {
                sample.work.pass_complete = true;
                return;
            }
            GcStepStatus::BudgetTooSmall => {
                sample.work.budget_too_small += 1;
                return;
            }
            status => panic!("unexpected quiescent benchmark status: {status:?}"),
        }
    }
    panic!("bounded pass made no progress");
}

fn request(
    engine: &Engine,
    module: &Module,
    allocator: Option<&InstanceAllocator>,
    workload: Workload,
    objects: u32,
    batch: usize,
) -> Sample {
    let mut plain;
    let mut pooled;
    let store = if let Some(allocator) = allocator {
        pooled = Some(engine.new_allocator_store(allocator));
        plain = None;
        &mut **pooled.as_mut().unwrap()
    } else {
        plain = Some(engine.new_store());
        pooled = None;
        plain.as_mut().unwrap()
    };
    let instance = engine.instantiate(module, &Linker::new(), store).unwrap();
    let drops = Arc::new(AtomicU64::new(0));
    let start = Instant::now();
    let roots = gc_workloads::allocate(workload, objects, &instance, store, &drops);
    let allocation_ns = elapsed(start);
    let before = store.gc_stats();
    assert_eq!(before.allocations, workload.count(objects) as u64);
    assert_eq!(before.pressure_collections, 0);
    let mut sample = Sample {
        allocation_ns,
        collection_wall_ns: 0,
        cleanup_ns: 0,
        teardown_ns: 0,
        step_ns: Vec::new(),
        release_ns: Vec::new(),
        full_ns: Vec::new(),
        work: Work::default(),
    };
    let start = Instant::now();
    collect(store, workload.count(objects), batch, &mut sample);
    sample.collection_wall_ns = elapsed(start);
    let after = store.gc_stats();
    assert_eq!(after.live_objects, workload.retained(objects, batch));
    assert_eq!(after.collections, u64::from(batch == 0));
    assert_eq!(after.pressure_collections, 0);
    assert_eq!(store.gc_pending_release_objects(), 0);
    assert_eq!(
        sample.work.budget_too_small,
        usize::from(workload == Workload::OversizedArray && batch != 0)
    );
    assert_eq!(
        drops.load(Ordering::Relaxed),
        if workload == Workload::HostDrop {
            workload.count(objects) as u64
        } else {
            0
        }
    );
    for (index, root) in roots.iter().enumerate() {
        assert_eq!(
            instance
                .invoke(store, "read", std::slice::from_ref(root))
                .unwrap(),
            vec![Value::I32(u32::try_from(index * 4).unwrap())]
        );
    }
    let start = Instant::now();
    drop(roots);
    store.collect_gc(); // Always explicit and measured, never hidden inside bounded work.
    sample.cleanup_ns = elapsed(start);
    let final_stats = store.gc_stats();
    assert_eq!((final_stats.live_objects, final_stats.live_bytes), (0, 0));
    sample.work = Work {
        allocated: before.allocations,
        allocated_bytes: before.allocated_bytes,
        peak_objects: before.peak_objects,
        peak_bytes: before.peak_bytes,
        live_before: before.live_objects,
        live_after_pass: after.live_objects,
        bytes_after_pass: after.live_bytes,
        released_after_pass: after.released_objects,
        scanned_slots: after.step_scanned_slots,
        candidates: after.step_candidates + after.scanned_objects,
        visited_values: after.step_scanned_values + after.scanned_values,
        steps: after.steps,
        release_calls: after.release_calls,
        full_collections: after.collections,
        final_live_objects: final_stats.live_objects,
        final_live_bytes: final_stats.live_bytes,
        host_drops_after_pass: drops.load(Ordering::Relaxed),
        ..sample.work
    };
    let start = Instant::now();
    drop(instance);
    drop(plain);
    drop(pooled);
    sample.teardown_ns = elapsed(start);
    sample
}

pub fn measure(
    engine: &Engine,
    module: &Module,
    workload: Workload,
    pooled: bool,
    batch: usize,
    objects: u32,
    samples: usize,
) -> Measurement {
    let allocator = pooled.then(|| {
        InstanceAllocator::new(
            PoolConfig {
                max_instances: 1,
                max_reserved_bytes: 0,
            },
            PoolReuseConfig {
                max_idle_gc_slots: 8192,
                max_idle_gc_payload_values: 65_536,
                ..PoolReuseConfig::default()
            },
            None,
        )
        .unwrap()
    });
    for _ in 0..WARMUPS {
        request(engine, module, allocator.as_ref(), workload, objects, batch);
    }
    let before = allocator
        .as_ref()
        .map(InstanceAllocator::metrics)
        .unwrap_or_default();
    let samples: Vec<_> = (0..samples)
        .map(|_| request(engine, module, allocator.as_ref(), workload, objects, batch))
        .collect();
    for pair in samples.windows(2) {
        assert_eq!(pair[0].work, pair[1].work, "nondeterministic logical work");
    }
    let after = allocator
        .as_ref()
        .map(InstanceAllocator::metrics)
        .unwrap_or_default();
    assert_eq!(
        (after.in_use, after.reserved_bytes, after.rejected),
        (0, 0, 0)
    );
    assert!(after.idle_gc_payload_values <= 65_536);
    assert!(after.idle_gc_slots <= 8192);
    Measurement {
        workload,
        pooled,
        batch_objects: batch,
        budget_slots: batch * 4,
        budget_values: batch * 256,
        allocation: distribution(samples.iter().map(|s| s.allocation_ns).collect()),
        collection_wall: distribution(samples.iter().map(|s| s.collection_wall_ns).collect()),
        step: distribution(
            samples
                .iter()
                .flat_map(|s| s.step_ns.iter().copied())
                .collect(),
        ),
        release: distribution(
            samples
                .iter()
                .flat_map(|s| s.release_ns.iter().copied())
                .collect(),
        ),
        full: distribution(
            samples
                .iter()
                .flat_map(|s| s.full_ns.iter().copied())
                .collect(),
        ),
        cleanup: distribution(samples.iter().map(|s| s.cleanup_ns).collect()),
        teardown: distribution(samples.iter().map(|s| s.teardown_ns).collect()),
        warm_pool_reuse_hits: after.reuse_hits - before.reuse_hits,
        warm_pool_reuse_misses: after.reuse_misses - before.reuse_misses,
        idle_payload_values: after.idle_gc_payload_values,
        idle_gc_slots: after.idle_gc_slots,
        samples,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn nearest_rank_percentiles_handle_empty_singleton_and_tail() {
        assert!(distribution(vec![]).is_none());
        let single = distribution(vec![0]).unwrap();
        assert_eq!((single.p50_ns, single.p99_ns), (0, 0));
        let ordered = distribution((1..=100).rev().collect()).unwrap();
        assert_eq!(
            (
                ordered.p50_ns,
                ordered.p95_ns,
                ordered.p99_ns,
                ordered.max_ns
            ),
            (50, 95, 99, 100)
        );
    }
}
