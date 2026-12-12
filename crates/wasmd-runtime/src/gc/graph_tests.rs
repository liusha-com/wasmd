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
fn busy_candidate_defers_the_whole_graph_then_retry_reclaims() {
    let mut store = Store::default();
    let garbage = node(&mut store, 1);
    set(&garbage, 0, Value::GcRef(Some(garbage.clone())));
    drop(garbage);
    let busy = node(&mut store, 1);
    let locked = busy.0.kind.lock().unwrap();
    assert_eq!(store.collect_gc(), 2);
    assert_eq!(store.gc_stats().deferred_collections, 1);
    assert_eq!(store.gc_stats().released_objects, 0);
    drop(locked);
    drop(busy);
    assert_eq!(store.collect_gc(), 0);
}

#[test]
fn poisoned_candidate_never_yields_a_partially_counted_graph() {
    let mut store = Store::default();
    let garbage = node(&mut store, 1);
    set(&garbage, 0, Value::GcRef(Some(garbage.clone())));
    drop(garbage);
    let poisoned = node(&mut store, 1);
    assert!(
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = poisoned.0.kind.lock().unwrap();
            panic!("inject poison");
        }))
        .is_err()
    );
    assert_eq!(store.collect_gc(), 2);
    assert_eq!(store.gc_stats().deferred_collections, 1);
    // Only the test repairs poison; production conservatively retains candidates.
    poisoned.0.kind.clear_poison();
    drop(poisoned);
    assert_eq!(store.collect_gc(), 0);
}

#[test]
fn foreign_locks_are_not_visited_and_split_cycles_are_conservative() {
    let mut a = Store::default();
    let mut b = Store::default();
    let left = node(&mut a, 1);
    let right = node(&mut b, 1);
    set(&left, 0, Value::GcRef(Some(right.clone())));
    set(&right, 0, Value::GcRef(Some(left.clone())));
    let guard = right.0.kind.lock().unwrap();
    assert_eq!(a.collect_gc(), 1);
    assert_eq!(a.gc_stats().deferred_collections, 0);
    assert_eq!(a.gc_stats().scanned_values, 2, "only local candidate slots");
    drop(guard);
    let union = vec![Arc::downgrade(&left.0), Arc::downgrade(&right.0)];
    drop(left);
    drop(right);
    assert_eq!(a.collect_gc(), 1);
    assert_eq!(b.collect_gc(), 1);
    // Private oracle only: no production API silently merges Store registries.
    assert!(!collect_candidates(&union).deferred);
    assert_eq!(
        (a.gc_stats().live_objects, b.gc_stats().live_objects),
        (0, 0)
    );
}

#[test]
fn host_destructors_run_after_every_candidate_lock_is_released() {
    struct Probe {
        target: GcReference,
        observed: Arc<AtomicBool>,
    }
    impl Drop for Probe {
        fn drop(&mut self) {
            assert!(
                self.target.0.kind.try_lock().is_ok(),
                "collector retained a graph lock in host Drop"
            );
            self.observed.store(true, Ordering::Release);
        }
    }
    let mut store = Store::default();
    let target = node(&mut store, 1);
    let garbage = node(&mut store, 2);
    set(&garbage, 0, Value::GcRef(Some(garbage.clone())));
    let observed = Arc::new(AtomicBool::new(false));
    set(
        &garbage,
        1,
        Value::ExternRef(Some(ExternReference::new(Probe {
            target: target.clone(),
            observed: observed.clone(),
        }))),
    );
    drop(garbage);
    assert_eq!(store.collect_gc(), 1);
    assert!(observed.load(Ordering::Acquire));
    drop(target);
    assert_eq!(store.collect_gc(), 0);
}

#[test]
fn cloned_registries_do_not_discover_later_allocations_implicitly() {
    let mut original = Store::default();
    let mut earlier = original.clone();
    let garbage = node(&mut original, 1);
    set(&garbage, 0, Value::GcRef(Some(garbage.clone())));
    drop(garbage);
    assert_eq!(earlier.collect_gc(), 0);
    assert_eq!(earlier.gc_stats().live_objects, 1);
    assert_eq!(original.collect_gc(), 0);
    assert_eq!(earlier.gc_stats().live_objects, 0);
}

#[test]
fn opaque_wrapper_cycles_are_retained_instead_of_guessing_host_graph_edges() {
    let mut store = Store::default();
    let root = node(&mut store, 1);
    let weak = Arc::downgrade(&root.0);
    set(
        &root,
        0,
        Value::ExternRef(Some(ExternReference::new(vec![Value::GcRef(Some(
            root.clone(),
        ))]))),
    );
    drop(root);
    assert_eq!(store.collect_gc(), 1);
    // Private test cleanup. The production API does not inspect arbitrary Any payloads.
    let object = weak.upgrade().unwrap();
    let mut kind = object.kind.lock().unwrap();
    let GcObjectKind::Struct(values) = &mut *kind else {
        panic!("struct")
    };
    values.clear();
    drop(kind);
    drop(object);
    assert_eq!(store.collect_gc(), 0);
}

#[test]
fn overlapping_collectors_preserve_external_roots_without_lock_order_deadlock() {
    let mut store = Store::default();
    let root = node(&mut store, 1);
    set(&root, 0, Value::GcRef(Some(root.clone())));
    let barrier = Arc::new(std::sync::Barrier::new(2));
    let workers: Vec<_> = (0..2)
        .map(|_| {
            let mut collector = store.clone();
            let barrier = barrier.clone();
            std::thread::spawn(move || {
                barrier.wait();
                for _ in 0..200 {
                    assert_eq!(collector.collect_gc(), 1);
                }
            })
        })
        .collect();
    for worker in workers {
        worker.join().unwrap();
    }
    assert_eq!(values(&root.0.kind.lock().unwrap()).len(), 1);
    drop(root);
    assert_eq!(store.collect_gc(), 0);
}

#[test]
fn seeded_graphs_match_an_independent_reachability_oracle() {
    let mut seed = 0x2202_2026_u64;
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
        assert_eq!(
            store.collect_gc(),
            expected.iter().filter(|&&live| live).count()
        );
        for (index, node) in weak.iter().enumerate() {
            assert_eq!(node.strong_count() > 0, expected[index]);
        }
        drop(handles);
        assert_eq!(store.collect_gc(), 0);
    }
}
