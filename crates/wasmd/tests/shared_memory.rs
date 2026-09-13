//! M21.1: explicit sharing, independent agents and unchanged default profiles.
use std::sync::{Arc, Barrier};
use wasmd::{
    Config, Engine, Extern, Instance, InstancePool, Linker, Memory, MemoryType, PoolConfig,
    RuntimeConfig, SnapshotConfig, SnapshotError, Store, Trap, Value, WasmFeature, WasmFeatures,
};
use wasmd_types::{IndexType, Limits};

fn engine() -> Engine {
    Engine::new(
        &Config::new().with_wasm_features(WasmFeatures::CORE_3.with(WasmFeature::SharedMemory)),
    )
}

fn memory_type(shared: bool, min: u64, max: Option<u64>) -> MemoryType {
    MemoryType {
        limits: Limits { min, max },
        index_type: IndexType::I32,
        shared,
        page_size_log2: None,
    }
}

fn exported(instance: &Instance) -> Memory {
    let Some(Extern::Memory(memory)) = instance.export("memory") else {
        panic!("memory export")
    };
    memory
}

#[test]
fn thread_safety_is_a_checked_rust_contract_not_a_guest_feature() {
    fn send_sync<T: Send + Sync>() {}
    send_sync::<Engine>();
    send_sync::<wasmd::Module>();
    send_sync::<Store>();
    send_sync::<Instance>();
    send_sync::<Memory>();
    let ordinary = Memory::new(memory_type(false, 0, None), &Store::default()).unwrap();
    assert!(ordinary.same(&ordinary.clone()));
    assert!(!ordinary.is_shared().unwrap());
}

#[test]
fn opt_in_is_required_for_definitions_imports_and_portable_cache() {
    assert_eq!(WasmFeatures::CORE_3.bits(), 0x3fff);
    assert_eq!(WasmFeature::SharedMemory.as_str(), "shared-memory");
    for source in [
        "(module (memory 1 2 shared))",
        "(module (import \"h\" \"m\" (memory 1 2 shared)))",
    ] {
        let error = Engine::default().compile_text(source).unwrap_err();
        assert!(error.message().contains("shared-memory"), "{error}");
        let module = engine().compile_text(source).unwrap();
        assert_eq!(
            module.required_features(),
            WasmFeatures::EMPTY.with(WasmFeature::SharedMemory)
        );
        let cache = module.serialize();
        assert!(engine().deserialize(&cache).is_ok());
        assert!(Engine::default().deserialize(&cache).is_err());
    }
}

#[test]
fn shared_memory64_requires_both_features_and_preserves_address_width() {
    let source = "(module (memory (export \"memory\") i64 0 2 shared) (func (export \"grow\") (result i64) i64.const 1 memory.grow))";
    let e = engine();
    let module = e.compile_text(source).unwrap();
    assert_eq!(
        module.required_features(),
        WasmFeatures::EMPTY
            .with(WasmFeature::Memory64)
            .with(WasmFeature::SharedMemory)
    );
    let restricted = Engine::new(
        &Config::new().with_wasm_features(WasmFeatures::EMPTY.with(WasmFeature::SharedMemory)),
    );
    assert!(
        restricted
            .compile_text(source)
            .unwrap_err()
            .message()
            .contains("memory64")
    );
    let mut store = e.new_store();
    let instance = e.instantiate(&module, &Linker::new(), &mut store).unwrap();
    assert_eq!(
        instance.invoke(&mut store, "grow", &[]).unwrap(),
        vec![Value::I64(0)]
    );
    assert_eq!(exported(&instance).index_type().unwrap(), IndexType::I64);
    assert_eq!(exported(&instance).size().unwrap(), 1);
}

#[test]
fn malformed_shared_types_fail_before_allocation_in_binary_and_host_paths() {
    for source in [
        "(module (memory 1 shared))",
        "(module (memory 2 1 shared))",
        "(module (memory 0 65537 shared))",
        "(module (memory i64 0 281474976710657 shared))",
    ] {
        assert!(engine().compile_text(source).is_err(), "{source}");
    }
    for ty in [
        memory_type(true, 0, None),
        memory_type(true, 2, Some(1)),
        memory_type(true, 0, Some(65537)),
        MemoryType {
            page_size_log2: Some(0),
            ..memory_type(true, 0, Some(1))
        },
    ] {
        assert!(Memory::new(ty, &Store::default()).is_err());
    }
    // Direct AST validation must not bypass the default profile or maximum rule.
    let mut ast = wasmd_types::Module::default();
    ast.memories.push(memory_type(true, 0, Some(1)));
    assert!(wasmd_validation::validate_module(&ast).is_err());
    assert!(wasmd_validation::validate_module_with_features(&ast, WasmFeatures::ALL).is_ok());
    ast.memories[0].limits.max = None;
    assert!(wasmd_validation::validate_module_with_features(&ast, WasmFeatures::ALL).is_err());
}

#[test]
fn shared_and_unshared_imports_never_match_each_other() {
    for expected_shared in [false, true] {
        let qualifier = if expected_shared { " shared" } else { "" };
        let e = engine();
        let module = e
            .compile_text(&format!(
                "(module (import \"h\" \"m\" (memory 1 2{qualifier})))"
            ))
            .unwrap();
        for actual_shared in [false, true] {
            let mut linker = Linker::new();
            linker.define(
                "h",
                "m",
                Extern::Memory(
                    Memory::new(memory_type(actual_shared, 1, Some(2)), &e.new_store()).unwrap(),
                ),
            );
            assert_eq!(
                e.preinstantiate(&module, &linker).is_ok(),
                expected_shared == actual_shared
            );
        }
    }
}

const AGENT: &str = r#"(module
    (import "h" "memory" (memory 1 9 shared))
    (global $local (mut i32) (i32.const 0))
    (func (export "write") (param i32 i32)
        local.get 0 local.get 1 i32.store
        global.get $local i32.const 1 i32.add global.set $local)
    (func (export "local") (result i32) global.get $local)
)"#;

fn run_agents(e: &Engine) {
    let memory = Memory::new(memory_type(true, 1, Some(9)), &e.new_store()).unwrap();
    let module = e.compile_text(AGENT).unwrap();
    let mut linker = Linker::new();
    linker.define("h", "memory", Extern::Memory(memory.clone()));
    let plan = e.preinstantiate(&module, &linker).unwrap();
    let barrier = Arc::new(Barrier::new(8));
    let threads: Vec<_> = (0..8)
        .map(|i| {
            let plan = plan.clone();
            let barrier = barrier.clone();
            let mut store = e.new_store();
            std::thread::spawn(move || {
                store.set_fuel(100);
                let instance = plan.instantiate(&mut store).unwrap();
                barrier.wait();
                instance
                    .invoke(&mut store, "write", &[Value::I32(i * 4), Value::I32(i + 1)])
                    .unwrap();
                assert_eq!(
                    instance.invoke(&mut store, "local", &[]).unwrap(),
                    vec![Value::I32(1)]
                );
                assert!(store.fuel().unwrap() < 100);
            })
        })
        .collect();
    for thread in threads {
        thread.join().unwrap();
    }
    for i in 0..8 {
        let mut bytes = [0; 4];
        memory.read(i * 4, &mut bytes).unwrap();
        assert_eq!(u32::from_le_bytes(bytes), u32::try_from(i + 1).unwrap());
    }
}

#[test]
fn independent_host_threads_share_memory_but_not_module_globals_or_fuel() {
    run_agents(&engine());
}

#[cfg(feature = "cranelift")]
#[test]
fn hybrid_backend_uses_the_same_synchronized_memory() {
    let e = Engine::new(
        &Config::new()
            .with_wasm_features(WasmFeatures::ALL)
            .with_execution_backend(wasmd::ExecutionBackend::Cranelift),
    );
    run_agents(&e);
}

#[test]
fn concurrent_growth_has_unique_old_sizes_and_preserves_allocator_policy() {
    let memory = Memory::new(
        memory_type(true, 1, Some(20)),
        &Store::new(RuntimeConfig {
            max_memory_pages: 9,
            ..RuntimeConfig::default()
        }),
    )
    .unwrap();
    memory.write(0, b"kept").unwrap();
    let barrier = Arc::new(Barrier::new(8));
    let threads: Vec<_> = (0..8)
        .map(|_| {
            let memory = memory.clone();
            let barrier = barrier.clone();
            std::thread::spawn(move || {
                barrier.wait();
                memory.grow(1).unwrap().unwrap()
            })
        })
        .collect();
    let mut sizes: Vec<_> = threads
        .into_iter()
        .map(|thread| thread.join().unwrap())
        .collect();
    sizes.sort_unstable();
    assert_eq!(sizes, (1..9).collect::<Vec<_>>());
    assert_eq!(memory.size().unwrap(), 9);
    assert_eq!(memory.grow(1).unwrap(), None);
    assert_eq!(memory.grow(u64::MAX).unwrap(), None);
    assert_eq!(memory.grow(0).unwrap(), Some(9));
    let mut bytes = vec![1; 8 * 65536];
    memory.read(65536, &mut bytes).unwrap();
    assert!(bytes.iter().all(|&byte| byte == 0));
    memory.read(0, &mut bytes[..4]).unwrap();
    assert_eq!(&bytes[..4], b"kept");
    assert_eq!(memory.write(9 * 65536, b"x"), Err(Trap::MemoryOutOfBounds));
    assert_eq!(
        memory.read(usize::MAX, &mut bytes[..1]),
        Err(Trap::MemoryOutOfBounds)
    );
}

#[test]
fn shared_exports_keep_pool_budget_alive_and_cannot_be_snapshotted() {
    let e = engine();
    let module = e
        .compile_text("(module (memory (export \"memory\") 1 2 shared))")
        .unwrap();
    let plan = e.preinstantiate(&module, &Linker::new()).unwrap();
    assert!(matches!(
        plan.snapshot(
            &e.new_store(),
            SnapshotConfig {
                max_bytes: 1_000_000
            }
        ),
        Err(SnapshotError::Unsupported(_))
    ));
    let pool = InstancePool::new(
        plan,
        PoolConfig {
            max_instances: 1,
            max_reserved_bytes: 2 * 65536,
        },
    )
    .unwrap();
    let lease = pool.instantiate(&mut e.new_store()).unwrap();
    let memory = exported(lease.instance());
    assert!(memory.is_shared().unwrap());
    drop(lease);
    assert_eq!(pool.metrics().in_use, 1);
    assert_eq!(pool.metrics().reserved_bytes, 2 * 65536);
    assert!(pool.instantiate(&mut e.new_store()).is_err());
    drop(memory);
    assert_eq!(pool.metrics().in_use, 0);
    assert_eq!(pool.metrics().reserved_bytes, 0);
}

#[test]
fn shared_memory_does_not_enable_atomic_instructions() {
    assert!(
        engine()
            .compile_text("(module (memory 1 1 shared) (func i32.const 0 i32.atomic.load drop))")
            .is_err()
    );
}

#[test]
fn nested_component_core_memories_obey_the_engine_feature_gate() {
    let bytes = wasmd_text::encode("(component (core module (memory 1 2 shared)))").unwrap();
    assert!(Engine::default().compile_component(&bytes).is_err());
    assert!(engine().compile_component(&bytes).is_ok());
}

#[test]
fn imported_shared_memory_preserves_data_initialization_and_creator_limits() {
    let e = engine();
    let memory = Memory::new(
        memory_type(true, 1, Some(2)),
        &Store::new(RuntimeConfig {
            max_memory_pages: 1,
            ..RuntimeConfig::default()
        }),
    )
    .unwrap();
    let mut linker = Linker::new();
    linker.define("h", "m", Extern::Memory(memory.clone()));
    let module = e
        .compile_text(
            r#"(module (import "h" "m" (memory 1 2 shared))
        (data (i32.const 0) "reset")
        (func (export "grow") (result i32) i32.const 1 memory.grow))"#,
        )
        .unwrap();
    let plan = e.preinstantiate(&module, &linker).unwrap();
    let pool = InstancePool::new(
        plan,
        PoolConfig {
            max_instances: 2,
            max_reserved_bytes: 0,
        },
    )
    .unwrap();
    let mut first_store = e.new_store();
    let first = pool.instantiate(&mut first_store).unwrap();
    memory.write(0, b"other").unwrap();
    let second = pool.instantiate(&mut e.new_store()).unwrap();
    let mut bytes = [0; 5];
    memory.read(0, &mut bytes).unwrap();
    assert_eq!(&bytes, b"reset");
    assert_eq!(
        first
            .instance()
            .invoke(&mut first_store, "grow", &[])
            .unwrap(),
        vec![Value::I32(u32::MAX)]
    );
    assert_eq!(pool.metrics().reserved_bytes, 0);
    drop(first);
    drop(second);
    assert_eq!(pool.metrics().in_use, 0);
    assert_eq!(memory.size().unwrap(), 1);
}
