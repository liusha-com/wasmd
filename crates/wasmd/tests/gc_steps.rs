//! M22.3 bounded graph work and explicit, separately scheduled release contracts.
use wasmd::{
    Config, Engine, ExecutionBackend, GcStepReport, GcStepStatus as Status, GcWorkBudget, Instance,
    Linker, RuntimeConfig, Store, Trap, Value,
};

const SOURCE: &str = r#"(module
 (type $n (struct (field (mut (ref null $n))) (field i32)))
 (type $a (array (mut (ref null $a))))
 (func (export "node") (param i32) (result (ref $n)) ref.null $n local.get 0 struct.new $n)
 (func (export "link") (param (ref $n) (ref null $n)) local.get 0 local.get 1 struct.set $n 0)
 (func (export "read") (param (ref $n)) (result i32) local.get 0 struct.get $n 1)
 (func (export "cycle") (param i32) (local $n (ref null $n))
   ref.null $n local.get 0 struct.new $n local.tee $n local.get $n struct.set $n 0)
 (func (export "large") (param i32) (local $a (ref null $a))
   local.get 0 array.new_default $a local.tee $a i32.const 0 local.get $a array.set $a))"#;

fn setup(backend: ExecutionBackend) -> (Store, Instance) {
    let engine = Engine::new(&Config::new().with_execution_backend(backend));
    let module = engine.compile_text(SOURCE).unwrap();
    let mut store = engine.new_store();
    let instance = engine
        .instantiate(&module, &Linker::new(), &mut store)
        .unwrap();
    (store, instance)
}

fn backends() -> Vec<ExecutionBackend> {
    #[cfg(feature = "cranelift")]
    {
        vec![ExecutionBackend::Interpreter, ExecutionBackend::Cranelift]
    }
    #[cfg(not(feature = "cranelift"))]
    {
        vec![ExecutionBackend::Interpreter]
    }
}

fn step(store: &mut Store, budget: GcWorkBudget) -> GcStepReport {
    let report = store.collect_gc_step(budget).unwrap();
    assert!(report.scanned_slots <= budget.max_slots);
    assert!(report.candidate_objects <= budget.max_objects);
    assert!(report.visited_values <= budget.max_values);
    assert!(report.pending_release_objects <= 4096);
    report
}

#[test]
fn batches_detach_cycles_but_do_not_destroy_or_refund_before_explicit_release() {
    for backend in backends() {
        let (mut store, instance) = setup(backend);
        for index in 0..5 {
            instance
                .invoke(&mut store, "cycle", &[Value::I32(index)])
                .unwrap();
        }
        let budget = GcWorkBudget {
            max_slots: 2,
            max_objects: 2,
            max_values: 8,
        };
        for remaining in [3, 1, 0] {
            let before = store.gc_stats().live_objects;
            let report = step(&mut store, budget);
            assert_eq!(
                report.status,
                if remaining == 0 {
                    Status::PassComplete
                } else {
                    Status::Progress
                }
            );
            assert_eq!(report.detached_objects, before - remaining);
            assert_eq!(store.gc_stats().live_objects, before);
            let stalled = step(&mut store, budget);
            assert_eq!(stalled.status, Status::ReleaseRequired);
            assert_eq!(stalled.scanned_slots, 0);
            assert_eq!(store.release_gc_pending(), report.candidate_objects);
            assert_eq!(store.gc_stats().live_objects, remaining);
        }
        assert_eq!(store.gc_stats().collections, 0, "no hidden full collection");
        assert_eq!(store.gc_stats().release_calls, 3);
    }
}

#[test]
fn weak_slot_budget_covers_dead_entries_without_a_hidden_registry_compaction() {
    let (mut store, instance) = setup(ExecutionBackend::Interpreter);
    for _ in 0..11 {
        drop(
            instance
                .invoke(&mut store, "node", &[Value::I32(1)])
                .unwrap(),
        );
    }
    let budget = GcWorkBudget {
        max_slots: 3,
        max_objects: 2,
        max_values: 8,
    };
    let mut scanned = 0;
    for index in 0..4 {
        let report = step(&mut store, budget);
        scanned += report.scanned_slots;
        assert_eq!(report.candidate_objects, 0);
        assert_eq!(
            report.status,
            if index == 3 {
                Status::PassComplete
            } else {
                Status::Progress
            }
        );
    }
    assert_eq!(scanned, 11);
    assert_eq!(store.gc_stats().collections, 0);
    assert_eq!(store.collect_gc(), 0);
    assert_eq!(step(&mut store, budget).status, Status::Idle);
}

#[test]
fn oversized_payload_has_zero_value_visits_and_can_retry_the_same_cursor() {
    for backend in backends() {
        let (mut store, instance) = setup(backend);
        instance
            .invoke(&mut store, "large", &[Value::I32(100)])
            .unwrap();
        let small = GcWorkBudget {
            max_slots: 1,
            max_objects: 1,
            max_values: 199,
        };
        let report = step(&mut store, small);
        assert_eq!(report.status, Status::BudgetTooSmall);
        assert_eq!(
            (
                report.visited_values,
                report.required_values,
                report.detached_objects
            ),
            (0, 200, 0)
        );
        store.release_gc_pending();
        let report = step(
            &mut store,
            GcWorkBudget {
                max_values: 200,
                ..small
            },
        );
        assert_eq!(
            (report.status, report.detached_objects),
            (Status::PassComplete, 1)
        );
        store.release_gc_pending();
        assert_eq!(store.gc_stats().live_objects, 0);
    }
}

#[test]
fn split_cycles_are_conservative_until_an_explicit_larger_pass() {
    let (mut store, instance) = setup(ExecutionBackend::Interpreter);
    let left = instance
        .invoke(&mut store, "node", &[Value::I32(1)])
        .unwrap()
        .remove(0);
    let right = instance
        .invoke(&mut store, "node", &[Value::I32(2)])
        .unwrap()
        .remove(0);
    instance
        .invoke(&mut store, "link", &[left.clone(), right.clone()])
        .unwrap();
    instance.invoke(&mut store, "link", &[right, left]).unwrap();
    let budget = GcWorkBudget {
        max_slots: 1,
        max_objects: 1,
        max_values: 4,
    };
    for _ in 0..2 {
        assert_eq!(step(&mut store, budget).detached_objects, 0);
        store.release_gc_pending();
    }
    assert_eq!(store.gc_stats().live_objects, 2);
    store.restart_gc_pass();
    assert_eq!(
        step(
            &mut store,
            GcWorkBudget {
                max_slots: 2,
                max_objects: 2,
                max_values: 8
            }
        )
        .detached_objects,
        2
    );
    store.release_gc_pending();
    assert_eq!(store.gc_stats().live_objects, 0);
}

#[test]
fn pass_horizon_excludes_later_allocations_and_full_collection_resets_it() {
    let (mut store, instance) = setup(ExecutionBackend::Interpreter);
    for _ in 0..2 {
        instance
            .invoke(&mut store, "cycle", &[Value::I32(1)])
            .unwrap();
    }
    let budget = GcWorkBudget {
        max_slots: 1,
        max_objects: 1,
        max_values: 4,
    };
    assert_eq!(step(&mut store, budget).status, Status::Progress);
    store.release_gc_pending();
    instance
        .invoke(&mut store, "cycle", &[Value::I32(3)])
        .unwrap();
    assert_eq!(step(&mut store, budget).status, Status::PassComplete);
    store.release_gc_pending();
    assert_eq!(store.gc_stats().live_objects, 1);
    assert_eq!(store.collect_gc(), 0);
    assert_eq!(step(&mut store, budget).status, Status::Idle);
}

#[test]
fn entry_interrupts_preserve_pending_ownership_and_never_consume_fuel() {
    let (mut store, instance) = setup(ExecutionBackend::Interpreter);
    instance
        .invoke(&mut store, "cycle", &[Value::I32(1)])
        .unwrap();
    store.set_fuel(99);
    let budget = GcWorkBudget::default();
    step(&mut store, budget);
    store.cancellation_handle().cancel();
    assert_eq!(store.collect_gc_step(budget), Err(Trap::Cancelled));
    assert_eq!(store.gc_pending_release_objects(), 1);
    store.restart_gc_pass();
    assert_eq!(
        store.release_gc_pending(),
        1,
        "release remains available under cancellation"
    );
    store.reset_cancellation();
    store.set_epoch_deadline(store.epoch_handle().current());
    assert_eq!(
        store.collect_gc_step(budget),
        Err(Trap::EpochDeadlineReached)
    );
    assert_eq!(store.fuel(), Some(99));
    assert_eq!(store.gc_stats().steps, 1);
}

#[test]
fn clone_and_abandoned_store_do_not_duplicate_or_leak_pending_ownership() {
    let (mut store, instance) = setup(ExecutionBackend::Interpreter);
    instance
        .invoke(&mut store, "cycle", &[Value::I32(1)])
        .unwrap();
    step(&mut store, GcWorkBudget::default());
    let observer = store.clone();
    assert_eq!(observer.gc_pending_release_objects(), 0);
    assert_eq!(observer.gc_stats().live_objects, 1);
    drop(store); // explicitly unbounded teardown, including pending release
    assert_eq!(observer.gc_stats().live_objects, 0);
}

#[test]
fn pending_pins_keep_domain_budget_charged_and_full_pressure_is_an_explicit_legacy_path() {
    let (original, instance) = setup(ExecutionBackend::Interpreter);
    drop(original);
    let mut store = Store::new(RuntimeConfig {
        max_gc_objects: 1,
        ..RuntimeConfig::default()
    });
    instance
        .invoke(&mut store, "cycle", &[Value::I32(1)])
        .unwrap();
    step(&mut store, GcWorkBudget::default());
    let observer = store.clone();
    assert_eq!(observer.gc_stats().live_objects, 1);
    assert_eq!(
        store.collect_gc(),
        0,
        "explicit full GC drains pending then compacts"
    );
    assert_eq!(store.gc_pending_release_objects(), 0);
    assert_eq!(
        step(&mut store, GcWorkBudget::default()).status,
        Status::Idle
    );
    instance
        .invoke(&mut store, "cycle", &[Value::I32(2)])
        .unwrap();
    step(&mut store, GcWorkBudget::default());
    // Ordinary guest allocation retains the pre-existing unbounded pressure policy.
    // The guarantee is scoped to collect_gc_step, not arbitrary guest execution.
    drop(
        instance
            .invoke(&mut store, "node", &[Value::I32(3)])
            .unwrap(),
    );
    assert_eq!(store.gc_pending_release_objects(), 0);
    assert_eq!(store.gc_stats().live_objects, 0);
}

#[test]
fn invalid_budgets_never_scan_and_rooted_candidates_survive_release() {
    let (mut store, instance) = setup(ExecutionBackend::Interpreter);
    let root = instance
        .invoke(&mut store, "node", &[Value::I32(42)])
        .unwrap();
    for budget in [
        GcWorkBudget {
            max_slots: 0,
            ..GcWorkBudget::default()
        },
        GcWorkBudget {
            max_slots: 65_537,
            ..GcWorkBudget::default()
        },
        GcWorkBudget {
            max_objects: 0,
            ..GcWorkBudget::default()
        },
        GcWorkBudget {
            max_objects: 4097,
            ..GcWorkBudget::default()
        },
        GcWorkBudget {
            max_values: 262_145,
            ..GcWorkBudget::default()
        },
    ] {
        let report = store.collect_gc_step(budget).unwrap();
        assert_eq!(
            (
                report.status,
                report.scanned_slots,
                report.pending_release_objects
            ),
            (Status::InvalidBudget, 0, 0)
        );
    }
    assert_eq!(
        step(&mut store, GcWorkBudget::default()).detached_objects,
        0
    );
    store.release_gc_pending();
    assert_eq!(
        instance.invoke(&mut store, "read", &root).unwrap(),
        vec![Value::I32(42)]
    );
}

#[test]
fn pooled_teardown_releases_a_pending_batch_and_reuses_scrubbed_payloads() {
    let engine = Engine::default();
    let module = engine.compile_text(SOURCE).unwrap();
    let plan = engine.preinstantiate(&module, &Linker::new()).unwrap();
    let pool = wasmd::InstancePool::new_with_reuse(
        plan,
        wasmd::PoolConfig {
            max_instances: 1,
            max_reserved_bytes: 0,
        },
        wasmd::PoolReuseConfig {
            max_idle_gc_payload_values: 32,
            ..wasmd::PoolReuseConfig::default()
        },
    )
    .unwrap();
    let mut store = engine.new_pool_store(&pool);
    let lease = pool.instantiate(&mut store).unwrap();
    lease
        .instance()
        .invoke(&mut store, "cycle", &[Value::I32(1)])
        .unwrap();
    step(&mut store, GcWorkBudget::default());
    assert_eq!(pool.metrics().idle_gc_payload_values, 0);
    let observer = store.clone();
    drop(lease);
    drop(store);
    assert_eq!(observer.gc_stats().live_objects, 0);
    assert!(pool.metrics().idle_gc_payload_values >= 2);
    let fresh = engine.new_pool_store(&pool);
    assert_eq!(fresh.gc_pending_release_objects(), 0);
    assert_eq!(fresh.gc_stats().steps, 0);
}
