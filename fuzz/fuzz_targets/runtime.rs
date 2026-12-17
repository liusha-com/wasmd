#![no_main]

use libfuzzer_sys::fuzz_target;
use std::{sync::OnceLock, thread, time::Duration};
use wasmd::{Engine, EpochHandle, Linker, RuntimeConfig, Store};

// Arbitrary inputs can loop in the start section or in the exported command.
// One clock per fuzz process keeps both calls interruptible across all inputs.
fn watchdog() -> &'static EpochHandle {
    static CLOCK: OnceLock<EpochHandle> = OnceLock::new();
    CLOCK.get_or_init(|| {
        let clock = EpochHandle::default();
        let ticker = clock.clone();
        thread::spawn(move || {
            loop {
                thread::sleep(Duration::from_millis(5));
                let _ = ticker.increment();
            }
        });
        clock
    })
}

fuzz_target!(|data: &[u8]| {
    let engine = Engine::default();
    let Ok(module) = engine.compile(data) else {
        return;
    };
    let clock = watchdog();
    let mut store = Store::with_epoch(
        RuntimeConfig {
            max_memory_pages: 4,
            max_table_elements: 1024,
            max_gc_objects: 1024,
            max_gc_bytes: 1024 * 1024,
            max_call_depth: 64,
            max_value_stack: 4096,
            ..RuntimeConfig::default()
        },
        clock.clone(),
    );
    store.set_epoch_deadline(clock.current().saturating_add(2));
    let Ok(instance) = engine.instantiate(&module, &Linker::new(), &mut store) else {
        return;
    };
    let _ = instance.invoke(&mut store, "_start", &[]);
});
