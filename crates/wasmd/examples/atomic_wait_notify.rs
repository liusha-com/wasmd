//! Two independent agents cooperate on one host thread without blocking it.
use std::task::Poll;
use wasmd::{Config, CoreContinuation, Engine, Extern, Linker, Value, WasmFeature, WasmFeatures};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let engine = Engine::new(
        &Config::new().with_wasm_features(
            WasmFeatures::CORE_3
                .with(WasmFeature::SharedMemory)
                .with(WasmFeature::AtomicWaitNotify),
        ),
    );
    let provider = engine.compile_text("(module (memory (export \"memory\") 1 1 shared))")?;
    let instance = engine.instantiate(&provider, &Linker::new(), &mut engine.new_store())?;
    let mut linker = Linker::new();
    let Some(Extern::Memory(memory)) = instance.export("memory") else {
        unreachable!()
    };
    linker.define("h", "m", Extern::Memory(memory));
    let module = engine.compile_text(
        r#"(module (import "h" "m" (memory 1 1 shared))
        (func (export "wait") (result i32)
            i32.const 0 i32.const 0 i64.const -1 memory.atomic.wait32)
        (func (export "notify") (result i32)
            i32.const 0 i32.const 1 memory.atomic.notify))"#,
    )?;
    let mut waiting_store = engine.new_store();
    let waiting = engine.instantiate(&module, &linker, &mut waiting_store)?;
    let mut notifying_store = engine.new_store();
    let notifying = engine.instantiate(&module, &linker, &mut notifying_store)?;
    let mut call = CoreContinuation::new(waiting.function(0).expect("wait function"), vec![])?;
    assert!(call.resume(&mut waiting_store).is_pending());
    assert_eq!(
        notifying.invoke(&mut notifying_store, "notify", &[])?,
        vec![Value::I32(1)]
    );
    assert_eq!(
        call.resume(&mut waiting_store),
        Poll::Ready(Ok(vec![Value::I32(0)]))
    );
    println!("atomic-wait-notify: pending -> notified=1 -> result=0");
    Ok(())
}
