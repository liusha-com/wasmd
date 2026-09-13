//! Run with: `cargo run --locked -j 1 -p wasmd --example atomic_counter`
use wasmd::{Config, Engine, Extern, Linker, WasmFeature, WasmFeatures};

fn main() {
    let engine = Engine::new(
        &Config::new().with_wasm_features(
            WasmFeatures::CORE_3
                .with(WasmFeature::SharedMemory)
                .with(WasmFeature::Atomics),
        ),
    );
    let provider = engine
        .compile_text("(module (memory (export \"memory\") 1 1 shared))")
        .unwrap();
    let instance = engine
        .instantiate(&provider, &Linker::new(), &mut engine.new_store())
        .unwrap();
    let Some(Extern::Memory(memory)) = instance.export("memory") else {
        panic!("memory export")
    };
    let module = engine
        .compile_text(
            r#"(module (import "env" "memory" (memory 1 1 shared))
        (func (export "increment") i32.const 0 i32.const 1 i32.atomic.rmw.add drop))"#,
        )
        .unwrap();
    let mut linker = Linker::new();
    linker.define("env", "memory", Extern::Memory(memory.clone()));
    let plan = engine.preinstantiate(&module, &linker).unwrap();
    let threads: Vec<_> = (0..8)
        .map(|_| {
            let plan = plan.clone();
            let mut store = engine.new_store();
            std::thread::spawn(move || {
                let instance = plan.instantiate(&mut store).unwrap();
                for _ in 0..1000 {
                    instance.invoke(&mut store, "increment", &[]).unwrap();
                }
            })
        })
        .collect();
    for thread in threads {
        thread.join().unwrap();
    }
    let mut bytes = [0; 4];
    memory.read(0, &mut bytes).unwrap();
    let total = u32::from_le_bytes(bytes);
    assert_eq!(total, 8000);
    println!("atomic-counter: 8 threads x 1000 = {total}");
}
