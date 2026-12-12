//! Probe real candidate/ledger locks, including contention and destructor unwind.
use super::*;
use crate::{
    GcKind, GcReference, Observer, ObserverHandle, ResourceObservation, RuntimeEvent, Store,
};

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

struct Probe {
    target: Weak<GcObject>,
    domain: Mutex<Store>,
    events: Mutex<Vec<RuntimeEvent>>,
}
impl Observer for Probe {
    fn on_event(&self, event: &RuntimeEvent) {
        if event.resources.is_some() {
            if let Some(target) = self.target.upgrade() {
                assert!(
                    target.kind.try_lock().is_ok(),
                    "candidate graph guard survived collection"
                );
            }
            let stats = self.domain.lock().unwrap().gc_stats();
            let Some(ResourceObservation::Gc(gc)) = event.resources else {
                panic!("GC event")
            };
            assert_eq!(gc.live_bytes, stats.live_bytes);
            self.events.lock().unwrap().push(*event);
        }
    }
}

#[test]
fn callbacks_follow_graph_and_ledger_unlock_including_deferred_batches() {
    let mut store = Store::default();
    let target = node(&mut store, 0);
    let busy = node(&mut store, 0);
    let probe = Arc::new(Probe {
        target: Arc::downgrade(&target.0),
        domain: Mutex::new(store.clone()),
        events: Mutex::new(vec![]),
    });
    let handle = ObserverHandle::new(probe.clone(), 10);
    store.set_observer(Some(handle.clone()));
    let guard = busy.0.kind.lock().unwrap();
    assert_eq!(
        store
            .collect_gc_step(GcWorkBudget::default())
            .unwrap()
            .status,
        GcStepStatus::Deferred
    );
    store.release_gc_pending();
    store.collect_gc();
    let events = probe.events.lock().unwrap();
    assert_eq!(events.len(), 3);
    let Some(ResourceObservation::Gc(gc)) = events[2].resources else {
        panic!("GC event")
    };
    assert!(gc.deferred);
    drop(events);
    drop(guard);
    store.collect_gc();
    assert!(
        !handle.stats().panicked,
        "observer lock probes must all succeed"
    );
    assert_eq!(probe.events.lock().unwrap().len(), 4);
}

struct PanickingDrop;
impl Drop for PanickingDrop {
    fn drop(&mut self) {
        panic!("guest-owned host destructor");
    }
}

#[test]
fn destructor_unwind_does_not_fabricate_gc_release_completion() {
    let mut store = Store::default();
    let object = node(&mut store, 2);
    {
        let mut guard = object.0.kind.lock().unwrap();
        let GcObjectKind::Struct(values) = &mut *guard else {
            panic!("struct")
        };
        values[0] = Value::GcRef(Some(object.clone()));
        values[1] = Value::ExternRef(Some(crate::ExternReference::new(PanickingDrop)));
    }
    let probe = Arc::new(Probe {
        target: Weak::new(),
        domain: Mutex::new(store.clone()),
        events: Mutex::new(vec![]),
    });
    let handle = ObserverHandle::new(probe.clone(), 10);
    store.set_observer(Some(handle.clone()));
    drop(object);
    store.collect_gc_step(GcWorkBudget::default()).unwrap();
    assert!(
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| store.release_gc_pending()))
            .is_err()
    );
    assert_eq!(store.gc_pending_release_objects(), 0);
    assert_eq!(probe.events.lock().unwrap().len(), 1);
    assert_eq!(handle.stats().attempted, 1);
}
