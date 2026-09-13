use super::*;

#[derive(Default)]
struct Recorder(Mutex<Option<RuntimeEvent>>);
impl Observer for Recorder {
    fn on_event(&self, event: &RuntimeEvent) {
        *self.0.lock().unwrap() = Some(*event);
    }
}
fn event() -> RuntimeEvent {
    let recorder = Arc::new(Recorder::default());
    ObserverHandle::new(recorder.clone(), 1)
        .observe(Operation::Call, Artifact::Core, || Ok::<_, ()>(()))
        .unwrap();
    recorder.0.lock().unwrap().unwrap()
}
fn observe(metrics: &Metrics) {
    assert_eq!(
        metrics
            .observer()
            .observe(Operation::Call, Artifact::Core, || Ok::<_, ()>(42)),
        Ok(42)
    );
}
fn total(snapshot: &Snapshot) -> u64 {
    snapshot.iter().map(|(_, _, _, s)| s.events).sum()
}

#[test]
fn histogram_exact_boundaries_zero_and_overflow() {
    for (i, bound) in LATENCY_BOUNDS_NS.into_iter().enumerate() {
        let mut histogram = Histogram::default();
        histogram.record(bound);
        histogram.record(bound + 1);
        assert_eq!(histogram.buckets[i], 1);
        assert_eq!(histogram.buckets[i + 1], 1);
        assert_eq!(histogram.count, 2);
        assert_eq!(histogram.sum_ns, bound * 2 + 1);
        assert!(!histogram.saturated);
    }
    let mut histogram = Histogram::default();
    histogram.record(0);
    histogram.record(u64::MAX);
    assert_eq!(histogram.buckets[0], 1);
    assert_eq!(histogram.buckets[9], 1);
    assert!(!histogram.saturated);
    histogram.record(1);
    assert_eq!(histogram.sum_ns, u64::MAX);
    assert!(histogram.saturated);
}

#[test]
fn all_accumulators_saturate_without_wrapping() {
    let mut histogram = Histogram {
        buckets: [u64::MAX; 10],
        count: u64::MAX,
        sum_ns: u64::MAX,
        saturated: false,
    };
    histogram.record(1);
    assert_eq!(histogram.buckets, [u64::MAX; 10]);
    assert_eq!(histogram.count, u64::MAX);
    assert_eq!(histogram.sum_ns, u64::MAX);
    assert!(histogram.saturated);
    let metrics = Metrics::new(10);
    let i = index(Operation::Call, Artifact::Core, Outcome::Success).unwrap();
    metrics.accumulator.state.lock().unwrap().series[i].events = u64::MAX;
    observe(&metrics);
    let snapshot = metrics.snapshot();
    assert_eq!(snapshot.series[i].events, u64::MAX);
    assert!(snapshot.series[i].saturated && snapshot.saturated);
    metrics
        .accumulator
        .dropped
        .store(u64::MAX, Ordering::Relaxed);
    increment(&metrics.accumulator.dropped);
    assert_eq!(metrics.snapshot().dropped, u64::MAX);
}

#[test]
fn schema_is_fixed_and_instantaneous_events_are_not_latency_samples() {
    let metrics = Metrics::new(1000);
    for op in OPERATIONS {
        for artifact in ARTIFACTS {
            for outcome in OUTCOMES {
                let mut e = event();
                e.operation = op;
                e.artifact = artifact;
                e.outcome = outcome;
                e.elapsed_ns = 123;
                metrics.accumulator.on_event(&e);
            }
        }
    }
    let snapshot = metrics.snapshot();
    assert_eq!(snapshot.iter().count(), SERIES_COUNT);
    for (op, _, _, row) in snapshot.iter() {
        assert_eq!(row.events, 1);
        assert_eq!(row.latency.count, u64::from(has_latency(op)));
    }
    let mut measurements = 0;
    snapshot.visit(|_| measurements += 1);
    assert_eq!(measurements, 658);
    let names: std::collections::BTreeSet<_> = METRIC_DEFINITIONS.iter().map(|d| d.name).collect();
    assert_eq!(names.len(), METRIC_DEFINITIONS.len());
    assert!(std::mem::size_of::<Snapshot>() < 16 * 1024);
}

#[test]
fn trap_reasons_count_only_escaping_trap_events_and_fuel_is_a_gauge() {
    let metrics = Metrics::new(10);
    let mut e = event();
    e.outcome = Outcome::Failure;
    e.trap = Some(ObservedTrap::FuelExhausted);
    for op in [Operation::HostCall, Operation::Call, Operation::Trap] {
        e.operation = op;
        metrics.accumulator.on_event(&e);
    }
    e.operation = Operation::Fuel;
    e.trap = None;
    for value in [100, 2, 500, 0] {
        e.fuel_remaining = Some(value);
        metrics.accumulator.on_event(&e);
    }
    let snapshot = metrics.snapshot();
    assert_eq!(snapshot.traps(ObservedTrap::FuelExhausted), Some(1));
    assert_eq!(snapshot.traps(ObservedTrap::Fault), Some(0));
    assert_eq!(snapshot.fuel_remaining, Some(0));
}

#[test]
fn malformed_payload_is_rejected_without_partial_counting() {
    let metrics = Metrics::new(10);
    let mut e = event();
    e.fuel_remaining = Some(7); // Fuel data on Call is not a valid resource gauge.
    metrics.accumulator.on_event(&e);
    let recorder = Arc::new(Recorder::default());
    let mut store = wasmd_runtime::Store::default();
    store.set_observer(Some(ObserverHandle::new(recorder.clone(), 10)));
    store.collect_gc();
    let mut e = recorder.0.lock().unwrap().unwrap();
    e.operation = Operation::Compile;
    metrics.accumulator.on_event(&e);
    let snapshot = metrics.snapshot();
    assert_eq!(snapshot.rejected, 2);
    assert_eq!(total(&snapshot), 0);
    assert!(snapshot.gc.is_none() && snapshot.fuel_remaining.is_none());
}

#[test]
fn finite_budget_clones_and_independent_scopes() {
    let disabled = Metrics::new(0);
    observe(&disabled);
    assert_eq!(disabled.snapshot().delivery.suppressed, 1);
    assert_eq!(total(&disabled.snapshot()), 0);
    let metrics = Metrics::new(2);
    let clone = metrics.clone();
    observe(&metrics);
    observe(&clone);
    observe(&metrics);
    assert_eq!(total(&clone.snapshot()), 2);
    assert_eq!(clone.snapshot().delivery.attempted, 2);
    assert_eq!(clone.snapshot().delivery.suppressed, 1);
    assert_eq!(total(&Metrics::new(2).snapshot()), 0);
}

#[test]
fn busy_or_poisoned_lock_drops_callback_without_changing_guest_result() {
    let metrics = Metrics::new(10);
    let held = metrics.accumulator.state.lock().unwrap();
    observe(&metrics); // same-thread lock contention would deadlock with lock().
    drop(held);
    assert_eq!(metrics.snapshot().dropped, 1);
    assert_eq!(metrics.snapshot().delivery.attempted, 1);
    let acc = metrics.accumulator.clone();
    assert!(
        std::thread::spawn(move || {
            let _guard = acc.state.lock().unwrap();
            panic!("test poison");
        })
        .join()
        .is_err()
    );
    observe(&metrics);
    let snapshot = metrics.snapshot();
    assert_eq!(snapshot.dropped, 2);
    assert!(!snapshot.delivery.panicked);
    assert_eq!(total(&snapshot), 0);
}

#[test]
fn concurrent_delivery_and_snapshot_reconcile_loss_after_join() {
    let metrics = Metrics::new(10000);
    let start = Arc::new(std::sync::Barrier::new(9));
    std::thread::scope(|scope| {
        for _ in 0..8 {
            let (metrics, start) = (metrics.clone(), start.clone());
            scope.spawn(move || {
                start.wait();
                for _ in 0..500 {
                    observe(&metrics);
                }
            });
        }
        start.wait();
        for _ in 0..128 {
            let snapshot = metrics.snapshot();
            for (op, _, _, row) in snapshot.iter() {
                if has_latency(op) {
                    assert_eq!(row.events, row.latency.count);
                    assert_eq!(row.latency.buckets.iter().sum::<u64>(), row.latency.count);
                }
            }
        }
    });
    let snapshot = metrics.snapshot();
    assert_eq!(
        snapshot.delivery.attempted + snapshot.delivery.suppressed,
        4000
    );
    assert_eq!(
        total(&snapshot) + snapshot.dropped,
        u64::try_from(snapshot.delivery.attempted).unwrap()
    );
    assert_eq!(snapshot.rejected, 0);
}

#[test]
fn exports_are_detached_cumulative_and_have_no_guest_data() {
    let metrics = Metrics::new(20);
    let mut e = event();
    e.elapsed_ns = 1000;
    metrics.accumulator.on_event(&e);
    e.elapsed_ns = 1001;
    metrics.accumulator.on_event(&e);
    let snapshot = metrics.snapshot();
    let mut buckets = Vec::new();
    snapshot.visit(|p| {
        if p.metric == 3 && p.operation == "call" && p.artifact == "core" && p.outcome == "success"
        {
            buckets.push(p.value);
        }
    });
    assert_eq!(buckets, [1, 2, 2, 2, 2, 2, 2, 2, 2, 2]);
    snapshot.visit(|_| {
        observe(&metrics);
        let _ = metrics.snapshot();
    });
    assert_eq!(total(&snapshot), 2); // export does not hold a lock or mutate snapshots.
    assert!(std::panic::catch_unwind(|| snapshot.visit(|_| panic!("export panic"))).is_err());
    assert!(!metrics.snapshot().delivery.panicked);
    assert_eq!(metrics.snapshot().dropped, 0);
}

#[test]
fn extreme_resource_values_remain_measurements_with_bounded_cardinality() {
    let recorder = Arc::new(Recorder::default());
    let handle = ObserverHandle::new(recorder.clone(), 100);
    let mut store = wasmd_runtime::Store::default();
    store.set_observer(Some(handle.clone()));
    store.collect_gc();
    let metrics = Metrics::new(100);
    let mut gc_event = recorder.0.lock().unwrap().unwrap();
    if let Some(ResourceObservation::Gc(ref mut gc)) = gc_event.resources {
        gc.live_bytes = usize::MAX;
        gc.live_objects = usize::MAX;
    }
    metrics.accumulator.on_event(&gc_event);
    let engine = wasmd::Engine::default();
    let module = engine.compile_text("(module)").unwrap();
    let pool = wasmd::InstancePool::new(
        engine
            .preinstantiate(&module, &wasmd::Linker::new())
            .unwrap(),
        wasmd::PoolConfig {
            max_instances: 1,
            max_reserved_bytes: 0,
        },
    )
    .unwrap();
    pool.observe_state(&handle);
    let mut pool_event = recorder.0.lock().unwrap().unwrap();
    if let Some(ResourceObservation::Pool(ref mut pool)) = pool_event.resources {
        pool.metrics.released = u64::MAX;
        pool.metrics.reuse_hits = u64::MAX;
        pool.metrics.reserved_bytes = u64::MAX;
    }
    for _ in 0..10 {
        metrics.accumulator.on_event(&pool_event);
    }
    let mut fuel = event();
    fuel.operation = Operation::Fuel;
    fuel.fuel_remaining = Some(u64::MAX);
    metrics.accumulator.on_event(&fuel);
    let snapshot = metrics.snapshot();
    assert_eq!(snapshot.pool.unwrap().metrics.released, u64::MAX);
    assert!(!snapshot.saturated); // sampled gauges are not summed and cannot overflow.
    let mut points = Vec::new();
    snapshot.visit(|point| points.push(point));
    assert_eq!(points.len(), 683);
    assert!(points.iter().any(|p| p.value == u64::MAX));
    assert!(points.iter().all(|p| {
        ![p.operation, p.artifact, p.outcome, p.le, p.reason].contains(&"18446744073709551615")
    }));
    // A different/new pool in this scope overwrites latest state; no identity inferred.
    pool.observe_state(&handle);
    metrics
        .accumulator
        .on_event(&recorder.0.lock().unwrap().unwrap());
    assert_eq!(metrics.snapshot().pool.unwrap().metrics.released, 0);
}
