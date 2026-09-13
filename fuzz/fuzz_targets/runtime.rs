#![no_main]

use libfuzzer_sys::fuzz_target;
use wasmd::{Engine, Linker, RuntimeConfig, Store};

fuzz_target!(|data: &[u8]| {
    let engine = Engine::default();
    let Ok(module) = engine.compile(data) else {
        return;
    };
    let mut store = Store::new(RuntimeConfig {
        max_memory_pages: 4,
        max_table_elements: 1024,
        max_gc_objects: 1024,
        max_gc_bytes: 1024 * 1024,
        max_call_depth: 64,
        max_value_stack: 4096,
        ..RuntimeConfig::default()
    });
    store.set_fuel(10_000);
    let Ok(instance) = engine.instantiate(&module, &Linker::new(), &mut store) else {
        return;
    };
    let _ = instance.invoke(&mut store, "_start", &[]);
});
