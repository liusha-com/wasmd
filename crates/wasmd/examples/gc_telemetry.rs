//! Observe logical GC admission and lifetime/collector statistics through the public facade.
use wasmd::{Config, Engine, Linker, RuntimeConfig, Value};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let engine = Engine::new(&Config::new().with_runtime_config(RuntimeConfig {
        max_gc_objects: 8,
        max_gc_bytes: 4096,
        ..RuntimeConfig::default()
    }));
    let module = engine.compile_text(
        r#"(module (type $a (array i32))
        (func (export "make") (param i32) (result (ref $a))
            local.get 0 array.new_default $a))"#,
    )?;
    let mut store = engine.new_store();
    let instance = engine.instantiate(&module, &Linker::new(), &mut store)?;
    let root = instance.invoke(&mut store, "make", &[Value::I32(16)])?;
    let stats = store.gc_stats();
    println!(
        "rooted: objects={} logical_bytes={}",
        stats.live_objects, stats.live_bytes
    );
    let trap = instance
        .invoke(&mut store, "make", &[Value::I32(u32::MAX)])
        .unwrap_err();
    println!("oversized: {trap}");
    drop(root);
    store.collect_gc();
    let stats = store.gc_stats();
    println!(
        "released: objects={} logical_bytes={} allocations={} released={} failures={} collections={}",
        stats.live_objects,
        stats.live_bytes,
        stats.allocations,
        stats.released_objects,
        stats.allocation_failures,
        stats.collections
    );
    println!("observed_max_pause_ns={}", stats.max_pause.as_nanos());
    Ok(())
}
