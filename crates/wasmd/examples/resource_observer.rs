//! Run with: `cargo run -p wasmd --example resource_observer --locked -j 1`
use std::sync::{
    Arc,
    atomic::{AtomicU64, AtomicUsize, Ordering},
};
use wasmd::{
    Engine, InstancePool, Linker, ObservedOperation, Observer, ObserverHandle, PoolConfig,
    ResourceObservation, RuntimeEvent,
};

#[derive(Default)]
struct Counters {
    gc: AtomicUsize,
    admission: AtomicUsize,
    snapshot: AtomicUsize,
    released: AtomicU64,
}
impl Observer for Counters {
    fn on_event(&self, event: &RuntimeEvent) {
        match event.operation {
            ObservedOperation::GcCollect => {
                self.gc.fetch_add(1, Ordering::Relaxed);
            }
            ObservedOperation::PoolAdmission => {
                self.admission.fetch_add(1, Ordering::Relaxed);
            }
            ObservedOperation::PoolState => {
                self.snapshot.fetch_add(1, Ordering::Relaxed);
                if let Some(ResourceObservation::Pool(pool)) = event.resources {
                    // Cumulative snapshots are assigned, never added together.
                    self.released
                        .store(pool.metrics.released, Ordering::Relaxed);
                }
            }
            _ => {}
        }
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let engine = Engine::default();
    let module = engine.compile_text("(module)")?;
    let pool = InstancePool::new(
        engine.preinstantiate(&module, &Linker::new())?,
        PoolConfig {
            max_instances: 1,
            max_reserved_bytes: 0,
        },
    )?;
    let counters = Arc::new(Counters::default());
    let observer = ObserverHandle::new(counters.clone(), 100);
    let mut store = engine.new_pool_store(&pool);
    store.set_observer(Some(observer.clone()));
    store.collect_gc();
    drop(pool.instantiate(&mut store)?);
    // Release changed accounting, but did not run a callback from Drop.
    pool.observe_state(&observer);
    println!(
        "gc={} admission={} snapshot={} released={}",
        counters.gc.load(Ordering::Relaxed),
        counters.admission.load(Ordering::Relaxed),
        counters.snapshot.load(Ordering::Relaxed),
        counters.released.load(Ordering::Relaxed)
    );
    Ok(())
}
