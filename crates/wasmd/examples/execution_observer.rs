//! Run with: `cargo run -p wasmd --example execution_observer --locked -j 1`
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use wasmd::{Engine, Linker, ObservedOperation, Observer, ObserverHandle, RuntimeEvent};

#[derive(Default)]
struct Counters {
    call: AtomicUsize,
    host: AtomicUsize,
    trap: AtomicUsize,
    fuel: AtomicUsize,
}
impl Observer for Counters {
    fn on_event(&self, event: &RuntimeEvent) {
        let counter = match event.operation {
            ObservedOperation::Call => &self.call,
            ObservedOperation::HostCall => &self.host,
            ObservedOperation::Trap => &self.trap,
            ObservedOperation::Fuel => &self.fuel,
            _ => return,
        };
        counter.fetch_add(1, Ordering::Relaxed);
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let engine = Engine::default();
    let counters = Arc::new(Counters::default());
    let mut store = engine.new_store();
    store.set_observer(Some(ObserverHandle::new(counters.clone(), 100)));
    store.set_fuel(1000);
    let module = engine.compile_text(
        "(module (import \"host\" \"tick\" (func $tick))
        (func (export \"run\") (result i32) call $tick i32.const 42))",
    )?;
    let mut linker = Linker::new();
    linker.define_host_function(
        "host",
        "tick",
        wasmd::FunctionType {
            parameters: vec![],
            results: vec![],
        },
        |_| Ok(vec![]),
    );
    let instance = engine.instantiate(&module, &linker, &mut store)?;
    println!("result: {:?}", instance.invoke(&mut store, "run", &[])?);
    println!(
        "call={} host={} trap={} fuel={}",
        counters.call.load(Ordering::Relaxed),
        counters.host.load(Ordering::Relaxed),
        counters.trap.load(Ordering::Relaxed),
        counters.fuel.load(Ordering::Relaxed)
    );
    Ok(())
}
