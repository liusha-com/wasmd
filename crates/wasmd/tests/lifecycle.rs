//! Automatic per-request admission with fresh host bindings and bounded images.
use std::sync::{Arc, Barrier};
use wasmd::{
    CanonicalValue, ComponentLinker, Engine, Extern, FunctionType, InstanceAllocator, Linker,
    NumberType, PoolConfig, PoolReuseConfig, SnapshotCacheConfig, Value, ValueType,
};

fn allocator(count: usize, images: bool) -> InstanceAllocator {
    InstanceAllocator::new(
        PoolConfig {
            max_instances: count,
            max_reserved_bytes: 16 * 65536,
        },
        PoolReuseConfig {
            max_idle_memory_bytes: 4 * 65536,
            ..PoolReuseConfig::default()
        },
        images.then_some(SnapshotCacheConfig {
            max_entries: 8,
            max_bytes: 4 * 65536,
        }),
    )
    .unwrap()
}

#[test]
fn fresh_host_bindings_are_not_retained_by_negative_snapshot_entries() {
    let engine = Engine::default();
    let module = engine
        .compile_text(
            r#"(module
        (import "request" "id" (func $id (result i32)))
        (memory (export "memory") 1 1)
        (func (export "run") (result i32) call $id))"#,
        )
        .unwrap();
    let allocator = allocator(1, true);
    for id in 0..20 {
        let value = Arc::new(id);
        let weak = Arc::downgrade(&value);
        let mut linker = Linker::new();
        linker.define_host_function(
            "request",
            "id",
            FunctionType {
                parameters: vec![],
                results: vec![ValueType::Number(NumberType::I32)],
            },
            move |_| Ok(vec![Value::I32(*value)]),
        );
        let mut store = engine.new_allocator_store(&allocator);
        let instance = engine.instantiate(&module, &linker, &mut store).unwrap();
        assert_eq!(
            instance.invoke(&mut store, "run", &[]).unwrap(),
            vec![Value::I32(id)]
        );
        drop(instance);
        drop(linker);
        drop(store);
        assert!(
            weak.upgrade().is_none(),
            "a previous request context survived"
        );
        assert_eq!(allocator.metrics().in_use, 0);
    }
    assert_eq!(allocator.snapshot_metrics().entries, 1);
    assert_eq!(allocator.snapshot_metrics().fallbacks, 20);
    assert_eq!(allocator.snapshot_metrics().captures, 0);
    assert!(allocator.metrics().reuse_hits >= 19);
}

#[test]
fn snapshots_keep_reservations_for_escaped_resources_and_restore_clean_state() {
    let engine = Engine::default();
    let module = engine
        .compile_text(
            r#"(module (memory (export "memory") 1 1)
        (data (i32.const 0) "A")
        (func (export "read") (result i32) i32.const 0 i32.load8_u)
        (func (export "write") i32.const 0 i32.const 99 i32.store8))"#,
        )
        .unwrap();
    let allocator = allocator(1, true);
    let mut store = engine.new_allocator_store(&allocator);
    let first = engine
        .instantiate(&module, &Linker::new(), &mut store)
        .unwrap();
    first.invoke(&mut store, "write", &[]).unwrap();
    let Some(Extern::Memory(escaped)) = first.export("memory") else {
        panic!("memory")
    };
    drop(first);
    assert!(
        engine
            .instantiate(&module, &Linker::new(), &mut store)
            .is_err()
    );
    assert!(store.instance_admission_rejected());
    drop(store);
    assert_eq!(allocator.metrics().in_use, 1);
    drop(escaped);
    assert_eq!(allocator.metrics().in_use, 0);
    let mut fresh = engine.new_allocator_store(&allocator);
    assert!(!fresh.instance_admission_rejected());
    fresh.set_fuel(100);
    let second = engine
        .instantiate(&module, &Linker::new(), &mut fresh)
        .unwrap();
    assert_eq!(fresh.fuel(), Some(100));
    assert_eq!(
        second.invoke(&mut fresh, "read", &[]).unwrap(),
        vec![Value::I32(65)]
    );
    assert_eq!(allocator.snapshot_metrics().captures, 1);
    assert_eq!(allocator.snapshot_metrics().hits, 1);
}

#[test]
fn nested_component_modules_share_admission_and_snapshot_budgets() {
    let engine = Engine::default();
    let bytes = wasmd_text::encode(
        r#"(component
        (core module $m (memory (export "memory") 1 1)
            (func (export "run") (result i32) i32.const 42))
        (core instance $a (instantiate $m))
        (component $child
            (core module $m (memory (export "memory") 1 1)
                (func (export "run") (result i32) i32.const 7))
            (core instance $b (instantiate $m))
            (func (export "run") (result u32) (canon lift (core func $b "run"))))
        (instance $child-instance (instantiate $child))
        (func (export "run") (result u32) (canon lift (core func $a "run"))))"#,
    )
    .unwrap();
    let component = engine.compile_component(bytes).unwrap();
    let pool = allocator(2, true);
    for _ in 0..4 {
        let mut store = engine.new_allocator_store(&pool);
        let instance = engine
            .instantiate_component(&component, &ComponentLinker::new(), &mut store)
            .unwrap();
        assert_eq!(pool.metrics().in_use, 2);
        assert_eq!(
            instance.invoke(&mut store, "run", &[]).unwrap(),
            Some(CanonicalValue::U32(42))
        );
        drop(instance);
        drop(store);
        assert_eq!(pool.metrics().in_use, 0);
    }
    assert_eq!(pool.snapshot_metrics().captures, 2);
    assert_eq!(pool.snapshot_metrics().hits, 6);
    let limited = allocator(1, true);
    let mut store = engine.new_allocator_store(&limited);
    assert!(
        engine
            .instantiate_component(&component, &ComponentLinker::new(), &mut store)
            .is_err()
    );
    assert!(store.instance_admission_rejected());
    drop(store);
    assert_eq!(limited.metrics().in_use, 0);
}

#[test]
fn cache_entry_and_payload_limits_fallback_without_masking_invalid_initialization() {
    let engine = Engine::default();
    let pool = InstanceAllocator::new(
        PoolConfig {
            max_instances: 2,
            max_reserved_bytes: 4 * 65536,
        },
        PoolReuseConfig::default(),
        Some(SnapshotCacheConfig {
            max_entries: 2,
            max_bytes: 65536,
        }),
    )
    .unwrap();
    for source in ["(module (memory 1 1))", "(module (memory 2 2))", "(module)"] {
        let module = engine.compile_text(source).unwrap();
        for _ in 0..2 {
            let mut store = engine.new_allocator_store(&pool);
            drop(
                engine
                    .instantiate(&module, &Linker::new(), &mut store)
                    .unwrap(),
            );
        }
    }
    let metrics = pool.snapshot_metrics();
    assert_eq!(
        (
            metrics.entries,
            metrics.bytes,
            metrics.captures,
            metrics.hits,
            metrics.fallbacks
        ),
        (2, 65536, 1, 1, 4)
    );
    let invalid = engine
        .compile_text(r#"(module (memory 0 1) (data (i32.const 0) "bad"))"#)
        .unwrap();
    let other = allocator(1, true);
    let mut store = engine.new_allocator_store(&other);
    assert!(
        engine
            .instantiate(&invalid, &Linker::new(), &mut store)
            .is_err()
    );
    assert_eq!(other.metrics().failed, 1);
    assert_eq!(other.snapshot_metrics().captures, 0);
    assert!(!store.instance_admission_rejected());
}

#[test]
fn start_is_never_captured_and_cancellation_is_per_store() {
    let engine = Engine::default();
    let module = engine
        .compile_text(
            r#"(module (global $x (mut i32) (i32.const 0))
        (func $start i32.const 42 global.set $x) (start $start)
        (func (export "run") (result i32) global.get $x))"#,
        )
        .unwrap();
    let allocator = allocator(1, true);
    let mut cancelled = engine.new_allocator_store(&allocator);
    cancelled.cancellation_handle().cancel();
    assert!(
        engine
            .instantiate(&module, &Linker::new(), &mut cancelled)
            .is_err()
    );
    drop(cancelled);
    let mut store = engine.new_allocator_store(&allocator);
    let instance = engine
        .instantiate(&module, &Linker::new(), &mut store)
        .unwrap();
    assert_eq!(
        instance.invoke(&mut store, "run", &[]).unwrap(),
        vec![Value::I32(42)]
    );
    assert_eq!(allocator.snapshot_metrics().captures, 0);
}

#[test]
fn concurrent_requests_share_images_without_state_leakage() {
    let engine = Engine::default();
    let module = engine
        .compile_text(
            r#"(module (memory 1 1)
        (func (export "run") (result i32)
            i32.const 0 i32.load i32.const 0 i32.const 99 i32.store))"#,
        )
        .unwrap();
    let allocator = allocator(8, true);
    let barrier = Arc::new(Barrier::new(8));
    std::thread::scope(|scope| {
        for _ in 0..8 {
            let (engine, module, allocator, barrier) = (&engine, &module, &allocator, &barrier);
            scope.spawn(move || {
                barrier.wait();
                for _ in 0..20 {
                    let mut store = engine.new_allocator_store(allocator);
                    let instance = engine
                        .instantiate(module, &Linker::new(), &mut store)
                        .unwrap();
                    assert_eq!(
                        instance.invoke(&mut store, "run", &[]).unwrap(),
                        vec![Value::I32(0)]
                    );
                }
            });
        }
    });
    assert_eq!(allocator.metrics().in_use, 0);
    assert_eq!(allocator.metrics().admitted, 160);
    assert_eq!(allocator.snapshot_metrics().captures, 1);
    assert_eq!(allocator.snapshot_metrics().hits, 159);
}

#[cfg(feature = "cranelift")]
#[test]
fn lifecycle_matches_interpreter_and_native_results_and_fuel() {
    let mut outcomes = Vec::new();
    for backend in [
        wasmd::ExecutionBackend::Interpreter,
        wasmd::ExecutionBackend::Cranelift,
    ] {
        let engine = Engine::new(&wasmd::Config::new().with_execution_backend(backend));
        let module = engine
            .compile_text(
                r#"(module (func (export "run") (result i32)
            i32.const 6 i32.const 7 i32.mul))"#,
            )
            .unwrap();
        for images in [false, true] {
            let allocator = allocator(1, images);
            for _ in 0..2 {
                let mut store = engine.new_allocator_store(&allocator);
                store.set_fuel(100);
                let instance = engine
                    .instantiate(&module, &Linker::new(), &mut store)
                    .unwrap();
                outcomes.push((
                    instance.invoke(&mut store, "run", &[]).unwrap(),
                    store.fuel(),
                ));
            }
        }
    }
    assert!(outcomes.iter().all(|outcome| outcome == &outcomes[0]));
}
