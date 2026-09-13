//! Signed native cache keeps atomic state, wait queues and metering in the runtime.
use super::restore;
use std::task::Poll;
use wasmd::{
    Config, CoreContinuation, Engine, ExecutionBackend, Extern, Instance, Linker, Memory, Store,
    Trap, Value, WasmFeature, WasmFeatures,
};

const SOURCE: &str = r#"(module (memory (export "memory") 1 1 shared)
    (func $twice (param i32) (result i32) local.get 0 i32.const 2 i32.mul)
    (func (export "run") (param i32) (result i32)
        i32.const 0 local.get 0 call $twice i32.atomic.rmw.add local.get 0 i32.add atomic.fence)
    (func (export "wait") (param i64) (result i32)
        i32.const 8 i64.const 0 local.get 0 memory.atomic.wait64 i32.const 0 i32.add)
    (func (export "notify") (result i32)
        i32.const 8 i32.const 1 memory.atomic.notify i32.const 0 i32.add))"#;

fn engine(backend: ExecutionBackend) -> Engine {
    Engine::new(
        &Config::new()
            .with_execution_backend(backend)
            .with_wasm_features(WasmFeatures::ALL),
    )
}

fn memory(instance: &Instance) -> Memory {
    let Some(Extern::Memory(memory)) = instance.export("memory") else {
        panic!("memory")
    };
    memory
}

fn state(store: &Store, instance: &Instance) -> (Option<u64>, u64, [u8; 24]) {
    let mut bytes = [0; 24];
    memory(instance).read(0, &mut bytes).unwrap();
    (store.fuel(), store.cooperative_yield_count(), bytes)
}

#[test]
fn signed_atomic_native_call_bridge_matches_jit_and_interpreter_at_every_checkpoint() {
    let engines = [
        engine(ExecutionBackend::Interpreter),
        engine(ExecutionBackend::Cranelift),
        engine(ExecutionBackend::Cranelift),
    ];
    let plain = engines[0].compile_text(SOURCE).unwrap();
    let jit = engines[1].compile(plain.bytes()).unwrap();
    let cached = restore(&engines[2], &jit);
    assert_eq!(jit.backend_coverage().native_functions(), 1);
    assert_eq!(jit.backend_coverage().hybrid_functions(), 3);
    assert_eq!(jit.backend_coverage().runtime_atomic_sites(), 4);
    assert_eq!(cached.backend_coverage(), jit.backend_coverage());
    let modules = [plain, jit, cached];
    for bits in [0, 1, 7, u32::MAX, 0x8000_0000] {
        for fuel in 0..=18 {
            let outcomes: Vec<_> = engines
                .iter()
                .zip(&modules)
                .map(|(engine, module)| {
                    let mut store = engine.new_store();
                    let instance = engine
                        .instantiate(module, &Linker::new(), &mut store)
                        .unwrap();
                    store.set_fuel(fuel);
                    store.set_cooperative_yield_interval(std::num::NonZeroU64::new(2));
                    let result = instance.invoke(&mut store, "run", &[Value::I32(bits)]);
                    (result, state(&store, &instance))
                })
                .collect();
            assert_eq!(outcomes[0], outcomes[1], "JIT bits={bits} fuel={fuel}");
            assert_eq!(outcomes[0], outcomes[2], "signed bits={bits} fuel={fuel}");
        }
    }
}

#[test]
fn signed_wait_suspend_resume_cancel_epoch_and_drop_share_the_runtime_contract() {
    let engines = [
        engine(ExecutionBackend::Interpreter),
        engine(ExecutionBackend::Cranelift),
        engine(ExecutionBackend::Cranelift),
    ];
    let plain = engines[0].compile_text(SOURCE).unwrap();
    let jit = engines[1].compile(plain.bytes()).unwrap();
    let cached = restore(&engines[2], &jit);
    let modules = [plain, jit, cached];
    for mode in 0..5 {
        for fuel in 0..=9 {
            let mut outcomes = Vec::new();
            for (engine, module) in engines.iter().zip(&modules) {
                let mut store = engine.new_store();
                let instance = engine
                    .instantiate(module, &Linker::new(), &mut store)
                    .unwrap();
                store.set_fuel(fuel);
                let mut call = CoreContinuation::new(
                    instance.function(2).unwrap(),
                    vec![Value::I64(if mode == 4 { 0 } else { u64::MAX })],
                )
                .unwrap();
                let first = call.resume(&mut store);
                let mut trace = vec![first.clone()];
                if first.is_pending() {
                    trace.push(call.resume(&mut store));
                    match mode {
                        1 => store.cancellation_handle().cancel(),
                        2 => {
                            store.set_epoch_deadline(1);
                            let _ = store.epoch_handle().increment();
                        }
                        _ => {}
                    }
                    if mode == 0 {
                        assert_eq!(
                            instance.invoke(&mut engine.new_store(), "notify", &[]),
                            Ok(vec![Value::I32(1)])
                        );
                    }
                    if mode != 3 {
                        trace.push(call.resume(&mut store));
                    }
                    if mode == 1 {
                        assert_eq!(trace.last(), Some(&Poll::Ready(Err(Trap::Cancelled))));
                    }
                    if mode == 2 {
                        assert_eq!(
                            trace.last(),
                            Some(&Poll::Ready(Err(Trap::EpochDeadlineReached)))
                        );
                    }
                }
                drop(call);
                assert_eq!(
                    instance.invoke(&mut engine.new_store(), "notify", &[]),
                    Ok(vec![Value::I32(0)])
                );
                outcomes.push((trace, state(&store, &instance)));
            }
            assert_eq!(outcomes[0], outcomes[1], "JIT mode={mode} fuel={fuel}");
            assert_eq!(outcomes[0], outcomes[2], "signed mode={mode} fuel={fuel}");
        }
    }
}

#[test]
fn signed_atomic_cache_cannot_bypass_feature_profiles_or_capture_live_memory() {
    let engine = engine(ExecutionBackend::Cranelift);
    let module = engine.compile_text(SOURCE).unwrap();
    let (key, _) = wasmd::cranelift::CacheSigningKey::generate().unwrap();
    let trust = super::super::test_embedding_trust(key.public_key());
    let artifact = module.serialize_native(&key).unwrap();
    for disabled in [
        WasmFeature::SharedMemory,
        WasmFeature::Atomics,
        WasmFeature::AtomicWaitNotify,
    ] {
        let restricted = Engine::new(
            &Config::new()
                .with_execution_backend(ExecutionBackend::Cranelift)
                .with_wasm_features(WasmFeatures::ALL.without(disabled)),
        );
        assert!(
            restricted
                .deserialize_native(&artifact, module.bytes(), &trust)
                .is_err()
        );
    }
    let cached = engine
        .deserialize_native(&artifact, module.bytes(), &trust)
        .unwrap();
    let mut store = engine.new_store();
    let first = engine
        .instantiate(&cached, &Linker::new(), &mut store)
        .unwrap();
    first.invoke(&mut store, "run", &[Value::I32(7)]).unwrap();
    let second = engine
        .instantiate(&cached, &Linker::new(), &mut engine.new_store())
        .unwrap();
    assert!(!memory(&first).same(&memory(&second)));
    let mut bytes = [0; 4];
    memory(&first).read(0, &mut bytes).unwrap();
    assert_eq!(u32::from_le_bytes(bytes), 14);
    memory(&second).read(0, &mut bytes).unwrap();
    assert_eq!(bytes, [0; 4]);
    let mut call =
        CoreContinuation::new(first.function(2).unwrap(), vec![Value::I64(u64::MAX)]).unwrap();
    assert!(call.resume(&mut store).is_pending());
    assert_eq!(
        second.invoke(&mut engine.new_store(), "notify", &[]),
        Ok(vec![Value::I32(0)])
    );
    assert_eq!(
        first.invoke(&mut engine.new_store(), "notify", &[]),
        Ok(vec![Value::I32(1)])
    );
    assert_eq!(
        call.resume(&mut store),
        Poll::Ready(Ok(vec![Value::I32(0)]))
    );
}
