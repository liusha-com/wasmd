//! Initialization snapshot isolation and lifecycle acceptance.
use wasmd::{
    Engine, Extern, Instance, InstanceSnapshot, Linker, RuntimeConfig, SnapshotConfig,
    SnapshotError, Store, Trap, Value,
};

fn capture(engine: &Engine, source: &str) -> InstanceSnapshot {
    let module = engine.compile_text(source).unwrap();
    engine
        .preinstantiate(&module, &Linker::new())
        .unwrap()
        .snapshot(
            &engine.new_store(),
            SnapshotConfig {
                max_bytes: 1_000_000,
            },
        )
        .unwrap()
}

fn memory(instance: &Instance, name: &str) -> wasmd::Memory {
    let Some(Extern::Memory(memory)) = instance.export(name) else {
        panic!("memory export");
    };
    memory
}

const STATE: &str = r#"(module
    (type $fn (func (result i32)))
    (memory (export "memory") 1 2)
    (memory (export "other") 1 2)
    (global $g (export "global") (mut i32) (i32.const 42))
    (table (export "table") 2 3 funcref)
    (func $read (result i32) global.get $g)
    (elem (i32.const 0) $read)
    (elem $passive func $read)
    (data (i32.const 0) "initial")
    (data $bytes "passive")
    (func (export "indirect") (result i32) i32.const 0 call_indirect (type $fn))
    (func (export "change") i32.const 99 global.set $g)
    (func (export "segments")
        i32.const 32 i32.const 0 i32.const 7 memory.init $bytes data.drop $bytes
        i32.const 1 i32.const 0 i32.const 1 table.init $passive elem.drop $passive)
    (func (export "bulk")
        i32.const 0 i32.const 88 i32.const 8 memory.fill
        i32.const 0 i32.const 0 i32.const 8 memory.copy 1 0)
    (func (export "grow") (result i32) i32.const 1 memory.grow)
)"#;

#[test]
fn restore_rebinds_functions_and_isolates_memory_globals_tables_and_segments() {
    let engine = Engine::default();
    let image = capture(&engine, STATE);
    assert!(image.same(&image.clone()));
    assert!(!image.same(&capture(&engine, STATE)));
    let mut store = engine.new_store();
    store.set_fuel(1000);
    let first = image.restore(&mut store).unwrap();
    assert_eq!(store.fuel(), Some(1000));
    let second = image.restore(&mut store).unwrap();
    first.invoke(&mut store, "change", &[]).unwrap();
    assert_eq!(
        first.invoke(&mut store, "indirect", &[]).unwrap(),
        vec![Value::I32(99)]
    );
    assert_eq!(
        second.invoke(&mut store, "indirect", &[]).unwrap(),
        vec![Value::I32(42)]
    );
    first.invoke(&mut store, "segments", &[]).unwrap();
    assert!(first.invoke(&mut store, "segments", &[]).is_err());
    second.invoke(&mut store, "segments", &[]).unwrap();
    first.invoke(&mut store, "bulk", &[]).unwrap();
    assert_eq!(
        first.invoke(&mut store, "grow", &[]).unwrap(),
        vec![Value::I32(1)]
    );
    assert_eq!(
        first.invoke(&mut store, "grow", &[]).unwrap(),
        vec![Value::I32(u32::MAX)]
    );
    assert_eq!(memory(&second, "memory").size().unwrap(), 1);
    let mut bytes = [0; 8];
    memory(&first, "other").read(0, &mut bytes).unwrap();
    assert_eq!(bytes, [88; 8]);
    memory(&second, "other").read(0, &mut bytes).unwrap();
    assert_eq!(bytes, [0; 8]);
    memory(&second, "memory").read(0, &mut bytes).unwrap();
    assert_eq!(&bytes, b"initial\0");
    let third = image.restore(&mut store).unwrap();
    third.invoke(&mut store, "segments", &[]).unwrap();
    let escaped = memory(&first, "memory");
    drop(first);
    drop(image);
    escaped.write(0, b"escaped").unwrap();
    assert_eq!(
        second.invoke(&mut store, "indirect", &[]).unwrap(),
        vec![Value::I32(42)]
    );
}

#[test]
fn capture_rejects_side_effects_and_gc_initializers_before_execution() {
    let engine = Engine::default();
    for source in [
        "(module (func $start unreachable) (start $start))",
        "(module (type $box (struct (field i32))) (global (ref $box) (struct.new $box (i32.const 1))))",
    ] {
        let module = engine.compile_text(source).unwrap();
        let plan = engine.preinstantiate(&module, &Linker::new()).unwrap();
        let mut store = engine.new_store();
        store.set_fuel(0);
        assert!(matches!(
            plan.snapshot(&store, SnapshotConfig { max_bytes: 1000 }),
            Err(SnapshotError::Unsupported(_))
        ));
        assert_eq!(store.gc_object_count(), 0);
        assert_eq!(store.fuel(), Some(0));
    }
    let mut linker = Linker::new();
    linker.define_host_function(
        "host",
        "call",
        wasmd::FunctionType {
            parameters: vec![],
            results: vec![],
        },
        |_| panic!("capture must not call host"),
    );
    let module = engine
        .compile_text("(module (import \"host\" \"call\" (func)))")
        .unwrap();
    let plan = engine.preinstantiate(&module, &linker).unwrap();
    assert!(matches!(
        plan.snapshot(&engine.new_store(), SnapshotConfig { max_bytes: 0 }),
        Err(SnapshotError::Unsupported(_))
    ));
}

#[test]
fn image_size_store_policy_interrupt_and_invalid_initialization_are_checked() {
    let engine = Engine::default();
    let module = engine
        .compile_text("(module (memory (export \"memory\") 1 2))")
        .unwrap();
    let plan = engine.preinstantiate(&module, &Linker::new()).unwrap();
    let store = engine.new_store();
    assert_eq!(
        plan.snapshot(&store, SnapshotConfig { max_bytes: 65535 })
            .unwrap_err(),
        SnapshotError::LimitExceeded
    );
    let image = plan
        .snapshot(&store, SnapshotConfig { max_bytes: 65536 })
        .unwrap();
    assert_eq!(image.payload_bytes(), 65536);
    let mut limited = Store::new(RuntimeConfig {
        max_memory_pages: 0,
        ..RuntimeConfig::default()
    });
    assert!(matches!(
        image.restore(&mut limited),
        Err(SnapshotError::Instantiation(_))
    ));
    let mut cancelled = engine.new_store();
    cancelled.cancellation_handle().cancel();
    assert!(matches!(
        image.restore(&mut cancelled),
        Err(SnapshotError::Instantiation(_))
    ));
    let instance = image.restore(&mut engine.new_store()).unwrap();
    let memory = memory(&instance, "memory");
    assert_eq!(memory.write(65536, &[1]), Err(Trap::MemoryOutOfBounds));
    assert_eq!(memory.write(usize::MAX, &[1]), Err(Trap::MemoryOutOfBounds));
    memory.write(65536, &[]).unwrap();
    let invalid = engine
        .compile_text("(module (memory 1 1) (data (i32.const 65536) \"x\"))")
        .unwrap();
    assert!(matches!(
        engine
            .preinstantiate(&invalid, &Linker::new())
            .unwrap()
            .snapshot(&store, SnapshotConfig { max_bytes: 70000 }),
        Err(SnapshotError::Instantiation(_))
    ));
}

#[test]
fn restored_gc_roots_are_independent_and_survive_image_drop() {
    let engine = Engine::default();
    let image = capture(
        &engine,
        r#"(module
        (type $box (struct (field i32)))
        (global $root (mut (ref null $box)) (ref.null $box))
        (func (export "make") (param i32) local.get 0 struct.new $box global.set $root)
        (func (export "get") (result i32) global.get $root struct.get $box 0))"#,
    );
    let mut a = engine.new_store();
    let mut b = engine.new_store();
    let first = image.restore(&mut a).unwrap();
    let second = image.restore(&mut b).unwrap();
    first.invoke(&mut a, "make", &[Value::I32(12)]).unwrap();
    second.invoke(&mut b, "make", &[Value::I32(34)]).unwrap();
    drop(image);
    assert_eq!(a.collect_gc(), 1);
    assert_eq!(b.collect_gc(), 1);
    assert_eq!(
        first.invoke(&mut a, "get", &[]).unwrap(),
        vec![Value::I32(12)]
    );
    assert_eq!(
        second.invoke(&mut b, "get", &[]).unwrap(),
        vec![Value::I32(34)]
    );
    drop(first);
    assert_eq!(a.collect_gc(), 0);
    assert_eq!(b.collect_gc(), 1);
}

#[test]
fn concurrent_restore_and_mutation_keep_image_immutable() {
    let image = capture(
        &Engine::default(),
        "(module (memory (export \"memory\") 1 1))",
    );
    let workers: Vec<_> = (1..=8_u8)
        .map(|index| {
            let image = image.clone();
            std::thread::spawn(move || {
                for _ in 0..20 {
                    let instance = image.restore(&mut Store::default()).unwrap();
                    let memory = memory(&instance, "memory");
                    let mut byte = [0xff];
                    memory.read(0, &mut byte).unwrap();
                    assert_eq!(byte, [0]);
                    memory.write(0, &[index]).unwrap();
                    memory.read(0, &mut byte).unwrap();
                    assert_eq!(byte, [index]);
                }
            })
        })
        .collect();
    for worker in workers {
        worker.join().unwrap();
    }
}

#[cfg(feature = "cranelift")]
#[test]
fn native_image_retains_code_and_exact_fuel_after_engine_drop() {
    let engine = Engine::new(
        &wasmd::Config::new().with_execution_backend(wasmd::ExecutionBackend::Cranelift),
    );
    let image = capture(
        &engine,
        "(module (func (export \"add\") (param i32 i32) (result i32) local.get 0 local.get 1 i32.add))",
    );
    drop(engine);
    let mut store = Store::default();
    store.set_fuel(4);
    let instance = image.restore(&mut store).unwrap();
    drop(image);
    assert_eq!(
        instance
            .invoke(&mut store, "add", &[Value::I32(19), Value::I32(23)])
            .unwrap(),
        vec![Value::I32(42)]
    );
    assert_eq!(store.fuel(), Some(0));
}
