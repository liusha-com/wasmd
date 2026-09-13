//! Run with: `cargo run -p wasmd --example shared_memory --locked -j 1`
use wasmd::{Config, Engine, Extern, Linker, Memory, MemoryType, Value, WasmFeature, WasmFeatures};
use wasmd_types::{IndexType, Limits};

fn main() {
    let engine = Engine::new(
        &Config::new().with_wasm_features(WasmFeatures::CORE_3.with(WasmFeature::SharedMemory)),
    );
    let memory = Memory::new(
        MemoryType {
            limits: Limits {
                min: 1,
                max: Some(2),
            },
            index_type: IndexType::I32,
            shared: true,
            page_size_log2: None,
        },
        &engine.new_store(),
    )
    .unwrap();
    let module = engine
        .compile_text(
            r#"(module
        (import "env" "memory" (memory 1 2 shared))
        (func (export "write") (param i32)
            local.get 0 i32.const 42 i32.store))"#,
        )
        .unwrap();
    let mut linker = Linker::new();
    linker.define("env", "memory", Extern::Memory(memory.clone()));
    let plan = engine.preinstantiate(&module, &linker).unwrap();
    let threads: Vec<_> = [0, 4]
        .into_iter()
        .map(|offset| {
            let plan = plan.clone();
            let mut store = engine.new_store();
            std::thread::spawn(move || {
                let instance = plan.instantiate(&mut store).unwrap();
                instance
                    .invoke(&mut store, "write", &[Value::I32(offset)])
                    .unwrap();
            })
        })
        .collect();
    for thread in threads {
        thread.join().unwrap();
    }
    let mut bytes = [0; 8];
    memory.read(0, &mut bytes).unwrap();
    let first = i32::from_le_bytes(bytes[..4].try_into().unwrap());
    let second = i32::from_le_bytes(bytes[4..].try_into().unwrap());
    println!("shared-memory: {first} + {second} = {}", first + second);
}
