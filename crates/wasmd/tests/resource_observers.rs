//! M24.3: lock-external, bounded resource observations and lifetime accounting.
use std::sync::{Arc, Mutex};
use wasmd::{
    Config, Engine, ExecutionBackend, GcObservation, GcStepStatus, GcWorkBudget, InstancePool,
    Linker, ObservedOperation as Op, ObservedOutcome as Outcome, ObservedPoolStatus as PoolStatus,
    Observer, ObserverHandle, PoolConfig, PoolObservation, PoolReuseConfig, ResourceObservation,
    RuntimeConfig, RuntimeEvent, Store, Trap,
};

#[cfg(feature = "cranelift")]
const BACKENDS: [ExecutionBackend; 2] =
    [ExecutionBackend::Interpreter, ExecutionBackend::Cranelift];
#[cfg(not(feature = "cranelift"))]
const BACKENDS: [ExecutionBackend; 1] = [ExecutionBackend::Interpreter];

#[derive(Default)]
struct Recording(Mutex<Vec<RuntimeEvent>>);
impl Observer for Recording {
    fn on_event(&self, event: &RuntimeEvent) {
        self.0.lock().unwrap().push(*event);
    }
}
impl Recording {
    fn take(&self) -> Vec<RuntimeEvent> {
        std::mem::take(&mut *self.0.lock().unwrap())
    }
}
fn policy() -> PoolConfig {
    PoolConfig {
        max_instances: 1,
        max_reserved_bytes: 65536,
    }
}
fn attach(store: &mut Store, max: usize) -> (Arc<Recording>, ObserverHandle) {
    let sink = Arc::new(Recording::default());
    let handle = ObserverHandle::new(sink.clone(), max);
    store.set_observer(Some(handle.clone()));
    (sink, handle)
}
fn gc(event: &RuntimeEvent) -> GcObservation {
    let Some(ResourceObservation::Gc(gc)) = event.resources else {
        panic!("GC event expected")
    };
    gc
}
fn pool(event: &RuntimeEvent) -> PoolObservation {
    let Some(ResourceObservation::Pool(pool)) = event.resources else {
        panic!("pool event expected")
    };
    pool
}
fn gc_setup(backend: ExecutionBackend, max_objects: usize) -> (Store, wasmd::Instance) {
    let engine = Engine::new(
        &Config::new()
            .with_execution_backend(backend)
            .with_runtime_config(RuntimeConfig {
                max_gc_objects: max_objects,
                ..RuntimeConfig::default()
            }),
    );
    let module = engine
        .compile_text(
            "(module
        (type $n (struct (field (mut (ref null $n)))))
        (func (export \"cycle\") (local $n (ref null $n))
        struct.new_default $n local.tee $n local.get $n struct.set $n 0))",
        )
        .unwrap();
    let mut store = engine.new_store();
    let instance = engine
        .instantiate(&module, &Linker::new(), &mut store)
        .unwrap();
    (store, instance)
}
fn make_pool(engine: &Engine, source: &str) -> InstancePool {
    let module = engine.compile_text(source).unwrap();
    InstancePool::new_with_reuse(
        engine.preinstantiate(&module, &Linker::new()).unwrap(),
        policy(),
        PoolReuseConfig {
            max_idle_memory_bytes: 65536,
            max_idle_gc_slots: 64,
            ..PoolReuseConfig::default()
        },
    )
    .unwrap()
}

#[test]
fn step_release_and_full_collection_report_work_without_duplicate_internal_release() {
    for backend in BACKENDS {
        let (mut store, instance) = gc_setup(backend, 100);
        instance.invoke(&mut store, "cycle", &[]).unwrap();
        let (sink, _) = attach(&mut store, 20);
        store.set_fuel(11);
        let report = store.collect_gc_step(GcWorkBudget::default()).unwrap();
        assert_eq!(report.detached_objects, 1);
        let event = sink.take()[0];
        assert_eq!(event.operation, Op::GcStep);
        assert_eq!(gc(&event).step, Some(report));
        assert_eq!(gc(&event).live_objects, 1);
        assert_eq!(store.release_gc_pending(), 1);
        let event = sink.take()[0];
        assert_eq!(event.operation, Op::GcRelease);
        assert_eq!(gc(&event).released_pins, 1);
        assert_eq!(gc(&event).live_objects, 0);
        store.set_observer(None);
        instance.invoke(&mut store, "cycle", &[]).unwrap();
        let (sink, _) = attach(&mut store, 20);
        store.collect_gc_step(GcWorkBudget::default()).unwrap();
        sink.take();
        store.set_fuel(11);
        assert_eq!(store.collect_gc(), 0);
        let events = sink.take();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].operation, Op::GcCollect);
        assert_eq!(gc(&events[0]).released_pins, 1);
        assert!(!gc(&events[0]).pressure);
        assert_eq!(store.fuel(), Some(11));
    }
}

#[test]
fn empty_invalid_budget_release_required_and_interrupt_are_explicit() {
    let (mut store, instance) = gc_setup(ExecutionBackend::Interpreter, 100);
    let (sink, _) = attach(&mut store, 100);
    assert_eq!(
        store
            .collect_gc_step(GcWorkBudget::default())
            .unwrap()
            .status,
        GcStepStatus::Idle
    );
    assert_eq!(gc(&sink.take()[0]).step.unwrap().status, GcStepStatus::Idle);
    assert_eq!(
        store
            .collect_gc_step(GcWorkBudget {
                max_slots: 0,
                ..GcWorkBudget::default()
            })
            .unwrap()
            .status,
        GcStepStatus::InvalidBudget
    );
    let events = sink.take();
    assert_eq!(events[0].outcome, Outcome::Success); // preserves Ok(report) semantics
    instance.invoke(&mut store, "cycle", &[]).unwrap();
    sink.take();
    let small = GcWorkBudget {
        max_values: 0,
        ..GcWorkBudget::default()
    };
    assert_eq!(
        store.collect_gc_step(small).unwrap().status,
        GcStepStatus::BudgetTooSmall
    );
    assert_eq!(
        store.collect_gc_step(small).unwrap().status,
        GcStepStatus::ReleaseRequired
    );
    let events = sink.take();
    assert_eq!(
        gc(&events[0]).step.unwrap().status,
        GcStepStatus::BudgetTooSmall
    );
    assert_eq!(
        gc(&events[1]).step.unwrap().status,
        GcStepStatus::ReleaseRequired
    );
    let before = store.gc_stats();
    store.cancellation_handle().cancel();
    assert_eq!(store.collect_gc_step(small), Err(Trap::Cancelled));
    let events = sink.take();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].trap, Some(wasmd::ObservedTrap::Cancelled));
    assert!(gc(&events[0]).step.is_none());
    assert_eq!(store.gc_stats(), before);
    assert_eq!(store.release_gc_pending(), 1);
    assert_eq!(sink.take()[0].operation, Op::GcRelease);
}

#[test]
fn allocation_pressure_collects_once_and_does_not_emit_per_allocation() {
    for backend in BACKENDS {
        let (mut store, instance) = gc_setup(backend, 1);
        instance.invoke(&mut store, "cycle", &[]).unwrap();
        let (sink, _) = attach(&mut store, 50);
        instance.invoke(&mut store, "cycle", &[]).unwrap();
        let events = sink.take();
        assert_eq!(
            events.iter().map(|e| e.operation).collect::<Vec<_>>(),
            [Op::GcCollect, Op::Call]
        );
        let work = gc(&events[0]);
        assert!(work.pressure);
        assert_eq!(work.scanned_objects, 1);
        assert_eq!(work.live_objects, 0);
        assert_eq!(store.gc_stats().live_objects, 1);
        assert_eq!(store.gc_stats().pressure_collections, 1);
    }
}

#[test]
fn pool_admission_rejection_and_final_resource_refund_are_distinct() {
    let engine = Engine::default();
    let pool_handle = make_pool(&engine, "(module (memory (export \"memory\") 1 1))");
    let mut store = engine.new_store();
    let (sink, observer) = attach(&mut store, 100);
    let lease = pool_handle.instantiate(&mut store).unwrap();
    let events = sink.take();
    assert_eq!(pool(&events[0]).status, PoolStatus::Initialized);
    assert_eq!(pool(&events[0]).metrics.admitted, 1);
    assert_eq!(
        pool_handle.instantiate(&mut store).unwrap_err(),
        wasmd::PoolError::Exhausted
    );
    assert_eq!(pool(&sink.take()[0]).status, PoolStatus::Exhausted);
    let escaped = lease.instance().export("memory").unwrap();
    drop(lease);
    assert!(sink.take().is_empty());
    pool_handle.observe_state(&observer);
    let state = pool(&sink.take()[0]);
    assert_eq!((state.metrics.in_use, state.metrics.released), (1, 0));
    drop(escaped);
    assert!(sink.take().is_empty());
    pool_handle.observe_state(&observer);
    let state = pool(&sink.take()[0]);
    assert_eq!(state.status, PoolStatus::Snapshot);
    assert_eq!((state.metrics.in_use, state.metrics.released), (0, 1));
    pool_handle.observe_state(&observer);
    assert_eq!(pool(&sink.take()[0]).metrics.released, 1); // not a second release
}

#[test]
fn failed_initialization_and_oversized_reservation_keep_original_errors() {
    let engine = Engine::default();
    for (source, status) in [
        ("(module (memory 2 2))", PoolStatus::ReservationTooLarge),
        (
            "(module (func unreachable) (start 0))",
            PoolStatus::InitializationFailed,
        ),
    ] {
        let pool_handle = make_pool(&engine, source);
        let mut store = engine.new_store();
        let (sink, _) = attach(&mut store, 100);
        assert!(pool_handle.instantiate(&mut store).is_err());
        let events = sink.take();
        let admission = events.last().unwrap();
        assert_eq!(admission.operation, Op::PoolAdmission);
        assert_eq!(admission.outcome, Outcome::Failure);
        let snapshot = pool(admission);
        assert_eq!(snapshot.status, status);
        if status == PoolStatus::InitializationFailed {
            assert_eq!((snapshot.metrics.admitted, snapshot.metrics.failed), (1, 1));
        } else {
            assert_eq!(snapshot.metrics.rejected, 1);
        }
    }
}

#[test]
fn reuse_and_trim_are_cumulative_snapshots_without_callbacks_in_drop() {
    let engine = Engine::default();
    let pool_handle = make_pool(&engine, "(module (memory 1 1))");
    let mut store = engine.new_store();
    let (sink, observer) = attach(&mut store, 100);
    drop(pool_handle.instantiate(&mut store).unwrap());
    assert_eq!(sink.take().len(), 1); // admission only
    let second = pool_handle.instantiate(&mut store).unwrap();
    let state = pool(&sink.take()[0]);
    assert!(state.metrics.reuse_hits > 0);
    drop(second);
    pool_handle.trim_idle();
    assert!(sink.take().is_empty());
    pool_handle.observe_state(&observer);
    let metrics = pool(&sink.take()[0]).metrics;
    assert_eq!(metrics.released, 2);
    assert_eq!(metrics.idle_memory_bytes, 0);
    assert!(metrics.reuse_evictions > 0);
}

#[test]
fn pooled_store_teardown_and_explicit_state_sampling_have_separate_ownership() {
    let engine = Engine::default();
    let pool_handle = make_pool(&engine, "(module (memory 1 1))");
    let mut store = engine.new_pool_store(&pool_handle);
    let (sink, observer) = attach(&mut store, 100);
    let weak = Arc::downgrade(&sink);
    let lease = pool_handle.instantiate(&mut store).unwrap();
    sink.take();
    drop(lease);
    drop(store);
    assert!(
        sink.take().is_empty(),
        "teardown GC must not invoke observers"
    );
    pool_handle.observe_state(&observer);
    assert_eq!(pool(&sink.take()[0]).metrics.released, 1);
    drop(observer);
    drop(sink);
    assert!(weak.upgrade().is_none(), "pool must not retain observer");
    assert_eq!(pool_handle.metrics().in_use, 0);
}

#[test]
fn allocator_snapshot_callbacks_can_reenter_metrics_without_image_or_pool_locks() {
    struct Probe {
        allocator: wasmd::InstanceAllocator,
        seen: Mutex<Vec<RuntimeEvent>>,
    }
    impl Observer for Probe {
        fn on_event(&self, event: &RuntimeEvent) {
            if event.resources.is_some() {
                let _ = self.allocator.metrics();
                let _ = self.allocator.snapshot_metrics();
            }
            self.seen.lock().unwrap().push(*event);
        }
    }
    let engine = Engine::default();
    let allocator = wasmd::InstanceAllocator::new(
        policy(),
        PoolReuseConfig::default(),
        Some(wasmd::SnapshotCacheConfig {
            max_entries: 2,
            max_bytes: 65536,
        }),
    )
    .unwrap();
    let sink = Arc::new(Probe {
        allocator: allocator.clone(),
        seen: Mutex::new(vec![]),
    });
    let observer = ObserverHandle::new(sink.clone(), 100);
    let mut store = engine.new_allocator_store(&allocator);
    store.set_observer(Some(observer.clone()));
    let module = engine.compile_text("(module (memory 1 1))").unwrap();
    let instance = engine
        .instantiate(&module, &Linker::new(), &mut store)
        .unwrap();
    assert_eq!(
        pool(&sink.seen.lock().unwrap()[0]).status,
        PoolStatus::Initialized
    );
    drop(instance);
    allocator.observe_state(&observer);
    assert_eq!(
        pool(sink.seen.lock().unwrap().last().unwrap())
            .metrics
            .released,
        1
    );
}

#[test]
fn budget_exhaustion_and_observer_panic_preserve_gc_and_pool_results() {
    struct Panic;
    impl Observer for Panic {
        fn on_event(&self, _: &RuntimeEvent) {
            panic!("observer only");
        }
    }
    for max in [0, 1, 3] {
        let (mut store, instance) = gc_setup(ExecutionBackend::Interpreter, 10);
        instance.invoke(&mut store, "cycle", &[]).unwrap();
        let (sink, observer) = attach(&mut store, max);
        store.collect_gc_step(GcWorkBudget::default()).unwrap();
        assert_eq!(store.release_gc_pending(), 1);
        assert_eq!(store.collect_gc(), 0);
        assert_eq!(observer.stats().attempted, max);
        assert_eq!(observer.stats().suppressed, 3 - max);
        assert_eq!(sink.take().len(), max);
    }
    let engine = Engine::default();
    let pool_handle = make_pool(&engine, "(module)");
    let observer = ObserverHandle::new(Arc::new(Panic), 100);
    let mut store = engine.new_store();
    store.set_observer(Some(observer.clone()));
    let lease = pool_handle.instantiate(&mut store).unwrap();
    assert!(observer.stats().panicked);
    drop(lease);
    assert_eq!(store.collect_gc(), 0);
    assert_eq!(pool_handle.metrics().released, 1);
}

#[test]
fn concurrent_reservations_refund_once_and_snapshots_are_monotonic() {
    let engine = Engine::default();
    let module = engine.compile_text("(module)").unwrap();
    let pool_handle = InstancePool::new(
        engine.preinstantiate(&module, &Linker::new()).unwrap(),
        PoolConfig {
            max_instances: 8,
            max_reserved_bytes: 0,
        },
    )
    .unwrap();
    std::thread::scope(|scope| {
        for _ in 0..8 {
            let pool_handle = &pool_handle;
            scope.spawn(move || {
                let mut store = Store::default();
                for _ in 0..20 {
                    let lease = pool_handle.instantiate(&mut store).unwrap();
                    let escaped = lease.instance().clone();
                    drop(lease);
                    drop(escaped);
                }
            });
        }
    });
    let sink = Arc::new(Recording::default());
    let observer = ObserverHandle::new(sink.clone(), 10);
    for _ in 0..3 {
        pool_handle.observe_state(&observer);
    }
    for event in sink.take() {
        let metrics = pool(&event).metrics;
        assert_eq!(
            (metrics.admitted, metrics.released, metrics.in_use),
            (160, 160, 0)
        );
    }
}

#[test]
fn pool_callbacks_can_trim_and_reenter_delivery_without_locking_or_recursing() {
    struct Reenter {
        pool: InstancePool,
        handle: Mutex<Option<ObserverHandle>>,
    }
    impl Observer for Reenter {
        fn on_event(&self, _: &RuntimeEvent) {
            self.pool.trim_idle();
            let handle = self.handle.lock().unwrap().as_ref().unwrap().clone();
            self.pool.observe_state(&handle);
        }
    }
    let engine = Engine::default();
    let pool_handle = make_pool(&engine, "(module)");
    let sink = Arc::new(Reenter {
        pool: pool_handle.clone(),
        handle: Mutex::new(None),
    });
    let observer = ObserverHandle::new(sink.clone(), 100);
    *sink.handle.lock().unwrap() = Some(observer.clone());
    let mut store = engine.new_store();
    store.set_observer(Some(observer.clone()));
    drop(pool_handle.instantiate(&mut store).unwrap());
    assert_eq!(observer.stats().attempted, 1);
    assert_eq!(observer.stats().suppressed, 1);
    assert!(!observer.stats().panicked);
    *sink.handle.lock().unwrap() = None;
}
