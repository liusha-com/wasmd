//! Run with: cargo run -p wasmd --example observer --locked -j 1
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use wasmd::{Config, Engine, Linker, Observer, ObserverHandle, RuntimeEvent};

#[derive(Default)]
struct Counter(AtomicUsize);

impl Observer for Counter {
    fn on_event(&self, _event: &RuntimeEvent) {
        // No I/O, guest values, dynamically-created labels, or unbounded queue.
        self.0.fetch_add(1, Ordering::Relaxed);
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let counter = Arc::new(Counter::default());
    let observer = ObserverHandle::new(counter.clone(), 100);
    let engine = Engine::new(&Config::new().with_observer(Some(observer.clone())));
    let module = engine.compile_text("(module)")?;
    engine.instantiate(&module, &Linker::new(), &mut engine.new_store())?;
    println!(
        "completed operations: {}",
        counter.0.load(Ordering::Relaxed)
    );
    println!("observer: {:?}", observer.stats());
    Ok(())
}
