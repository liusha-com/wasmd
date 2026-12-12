use super::*;
use crate::{ExternReference, GcKind, GcReference, Store};
use std::sync::atomic::{AtomicBool, Ordering};

fn node(store: &mut Store, slots: usize) -> GcReference {
    store
        .allocate_gc(
            TypeIndex::new(0),
            Arc::default(),
            GcKind::Struct,
            slots,
            |values| {
                values.resize(slots, Value::GcRef(None));
                Ok(())
            },
        )
        .unwrap()
}

fn set(node: &GcReference, index: usize, value: Value) {
    let mut kind = node.0.kind.lock().unwrap();
    let GcObjectKind::Struct(values) = &mut *kind else {
        panic!("struct")
    };
    values[index] = value;
}

#[test]
fn zero_value_budget_keeps_a_root_pin_until_explicit_release() {
    let mut store = Store::default();
    let root = node(&mut store, 0);
    let budget = GcWorkBudget {
        max_slots: 1,
        max_objects: 1,
        max_values: 0,
    };
    let report = store.collect_gc_step(budget).unwrap();
    assert_eq!(report.status, GcStepStatus::PassComplete);
    assert_eq!((report.visited_values, report.required_values), (0, 0));
    assert_eq!(report.pending_release_objects, 1);
    drop(root);
    assert_eq!(store.gc_stats().live_objects, 1);
    assert_eq!(
        store.collect_gc_step(budget).unwrap().status,
        GcStepStatus::ReleaseRequired
    );
    store.release_gc_pending();
    assert_eq!(store.gc_stats().live_objects, 0);
}

#[test]
fn hard_value_ceiling_accepts_exactly_fitting_payload_and_defers_one_more_slot() {
    for slots in [131_072, 131_073] {
        let mut store = Store::default();
        let garbage = node(&mut store, slots);
        set(&garbage, 0, Value::GcRef(Some(garbage.clone())));
        drop(garbage);
        let report = store
            .collect_gc_step(GcWorkBudget {
                max_slots: 65_536,
                max_objects: 4096,
                max_values: 262_144,
            })
            .unwrap();
        assert_eq!(report.required_values, slots * 2);
        assert_eq!(
            store.gc_stats().live_objects,
            1,
            "detachment cannot refund pinned objects"
        );
        if slots == 131_072 {
            assert_eq!(report.status, GcStepStatus::PassComplete);
            assert_eq!((report.visited_values, report.detached_objects), (slots, 1));
            store.release_gc_pending();
        } else {
            assert_eq!(report.status, GcStepStatus::BudgetTooSmall);
            assert_eq!((report.visited_values, report.detached_objects), (0, 0));
            store.release_gc_pending();
            assert_eq!(store.gc_stats().collections, 0);
            assert_eq!(store.gc_stats().live_objects, 1);
            store.collect_gc(); // Caller explicitly selects the unbounded compatibility path.
        }
        assert_eq!(
            (store.gc_stats().live_objects, store.gc_stats().live_bytes),
            (0, 0)
        );
    }
}

#[test]
fn busy_and_poisoned_batches_retry_without_destruction_or_retained_locks() {
    for poison in [false, true] {
        let mut store = Store::default();
        let garbage = node(&mut store, 1);
        set(&garbage, 0, Value::GcRef(Some(garbage.clone())));
        let weak = Arc::downgrade(&garbage.0);
        drop(garbage);
        let busy = node(&mut store, 0);
        if poison {
            assert!(
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let _guard = busy.0.kind.lock().unwrap();
                    panic!("injected poison");
                }))
                .is_err()
            );
        }
        let guard = if poison {
            None
        } else {
            Some(busy.0.kind.lock().unwrap())
        };
        let report = store.collect_gc_step(GcWorkBudget::default()).unwrap();
        assert_eq!(report.status, GcStepStatus::Deferred);
        assert_eq!((report.visited_values, report.detached_objects), (0, 0));
        assert_eq!(report.pending_release_objects, 2);
        assert!(weak.upgrade().unwrap().kind.try_lock().is_ok());
        drop(guard);
        busy.0.kind.clear_poison();
        drop(busy);
        assert_eq!(store.gc_stats().released_objects, 0);
        store.release_gc_pending();
        let retry = store.collect_gc_step(GcWorkBudget::default()).unwrap();
        assert_eq!(
            retry.scanned_slots, 2,
            "retry must start at the same cursor"
        );
        assert_eq!(retry.detached_objects, 1);
        store.release_gc_pending();
        assert_eq!(store.gc_stats().live_objects, 0);
    }
}

struct Probe {
    target: GcReference,
    observed: Arc<AtomicBool>,
    panic: bool,
}

impl Drop for Probe {
    fn drop(&mut self) {
        assert!(self.target.0.kind.try_lock().is_ok());
        self.observed.store(true, Ordering::Release);
        assert!(!self.panic, "injected destructor panic");
    }
}

#[test]
fn host_destructors_run_only_in_release_and_panic_clears_pending_ownership() {
    for panic in [false, true] {
        let mut store = Store::default();
        let target = node(&mut store, 0);
        let garbage = node(&mut store, 2);
        let observed = Arc::new(AtomicBool::new(false));
        set(&garbage, 0, Value::GcRef(Some(garbage.clone())));
        set(
            &garbage,
            1,
            Value::ExternRef(Some(ExternReference::new(Probe {
                target: target.clone(),
                observed: observed.clone(),
                panic,
            }))),
        );
        drop(garbage);
        let report = store.collect_gc_step(GcWorkBudget::default()).unwrap();
        assert_eq!(report.detached_objects, 1);
        assert!(!observed.load(Ordering::Acquire));
        drop(target);
        assert_eq!(
            store
                .collect_gc_step(GcWorkBudget::default())
                .unwrap()
                .status,
            GcStepStatus::ReleaseRequired
        );
        assert!(!observed.load(Ordering::Acquire));
        assert_eq!(store.gc_stats().live_objects, 2);
        let released =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| store.release_gc_pending()));
        assert_eq!(released.is_err(), panic);
        assert!(observed.load(Ordering::Acquire));
        assert_eq!(store.gc_pending_release_objects(), 0);
        assert_eq!(store.gc_stats().live_objects, 0);
    }
}

#[test]
fn foreign_arc_cascades_are_not_hidden_behind_one_local_candidate() {
    let mut local = Store::default();
    let mut foreign = Store::default();
    let mut chain = None;
    for _ in 0..128 {
        let next = node(&mut foreign, 1);
        set(&next, 0, Value::GcRef(chain.take()));
        chain = Some(next);
    }
    let garbage = node(&mut local, 2);
    set(&garbage, 0, Value::GcRef(Some(garbage.clone())));
    set(&garbage, 1, Value::GcRef(chain.take()));
    drop(garbage);
    let report = local
        .collect_gc_step(GcWorkBudget {
            max_slots: 1,
            max_objects: 1,
            max_values: 4,
        })
        .unwrap();
    assert_eq!((report.detached_objects, report.visited_values), (1, 2));
    assert_eq!(foreign.gc_stats().live_objects, 128);
    assert_eq!(local.gc_stats().live_objects, 1);
    local.release_gc_pending();
    assert_eq!(foreign.gc_stats().live_objects, 0);
    assert_eq!(local.gc_stats().live_objects, 0);
}

#[test]
fn seeded_bounded_batches_preserve_an_independent_reachability_oracle() {
    let mut seed = 0x2203_2026_u64;
    for _ in 0..256 {
        let mut next = || {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            seed >> 32
        };
        let edges: Vec<[usize; 2]> = (0..8)
            .map(|_| [(next() % 9) as usize, (next() % 9) as usize])
            .collect();
        let roots: Vec<bool> = (0..8).map(|_| next() % 4 == 0).collect();
        let mut expected = [false; 8];
        let mut pending: Vec<_> = (0..8).filter(|&index| roots[index]).collect();
        while let Some(index) = pending.pop() {
            if expected[index] {
                continue;
            }
            expected[index] = true;
            pending.extend(edges[index].iter().copied().filter(|&child| child < 8));
        }
        let mut store = Store::default();
        let nodes: Vec<_> = (0..8).map(|_| node(&mut store, 2)).collect();
        for (index, children) in edges.iter().enumerate() {
            for (slot, &child) in children.iter().enumerate() {
                if child < 8 {
                    set(
                        &nodes[index],
                        slot,
                        Value::GcRef(Some(nodes[child].clone())),
                    );
                }
            }
        }
        let weak: Vec<_> = nodes.iter().map(|node| Arc::downgrade(&node.0)).collect();
        let handles: Vec<_> = nodes
            .iter()
            .enumerate()
            .filter(|&(index, _)| roots[index])
            .map(|(_, node)| node.clone())
            .collect();
        drop(nodes);
        // A small pass may retain cross-batch garbage, but never loses reachable nodes.
        loop {
            let report = store
                .collect_gc_step(GcWorkBudget {
                    max_slots: 2,
                    max_objects: 2,
                    max_values: 8,
                })
                .unwrap();
            store.release_gc_pending();
            for (index, node) in weak.iter().enumerate() {
                if expected[index] {
                    assert!(node.strong_count() > 0);
                }
            }
            if report.status == GcStepStatus::PassComplete {
                break;
            }
            assert_eq!(report.status, GcStepStatus::Progress);
        }
        let report = store.collect_gc_step(GcWorkBudget::default()).unwrap();
        assert_eq!(report.status, GcStepStatus::PassComplete);
        store.release_gc_pending();
        for (index, node) in weak.iter().enumerate() {
            assert_eq!(node.strong_count() > 0, expected[index]);
        }
        drop(handles);
        store.collect_gc_step(GcWorkBudget::default()).unwrap();
        store.release_gc_pending();
        assert_eq!(store.gc_stats().live_objects, 0);
        assert_eq!(store.gc_stats().collections, 0);
    }
}
