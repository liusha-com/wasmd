//! M26: portable properties, deterministic resource faults and concurrent recovery.
#[path = "support/hardening.rs"]
mod properties;

use std::sync::{Arc, Barrier};
use wasmd::{Engine, InstancePool, Linker, PoolConfig, RuntimeConfig, Store, Trap, Value};

#[test]
fn structured_program_properties() {
    for seed in 0..128_u64 {
        let mut state = seed + 1;
        let data: Vec<u8> = (0..128)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                state.to_le_bytes()[0]
            })
            .collect();
        properties::exercise(&data);
    }
    properties::exercise(&[]);
    properties::exercise(&[255; 128]);
}

#[test]
fn allocation_denial_and_start_traps_restore_pool_capacity() {
    let engine = Engine::default();
    for source in [
        "(module (memory 1 1))",
        "(module (memory 1 1) (func $s unreachable) (start $s))",
    ] {
        let module = engine.compile_text(source).unwrap();
        let pool = InstancePool::new(
            engine.preinstantiate(&module, &Linker::new()).unwrap(),
            PoolConfig {
                max_instances: 1,
                max_reserved_bytes: 65536,
            },
        )
        .unwrap();
        for _ in 0..128 {
            let mut store = Store::new(RuntimeConfig {
                max_memory_pages: 0,
                ..RuntimeConfig::default()
            });
            assert!(pool.instantiate(&mut store).is_err());
            drop(store);
            assert_eq!(
                (pool.metrics().in_use, pool.metrics().reserved_bytes),
                (0, 0)
            );
        }
        let mut store = engine.new_store();
        let result = pool.instantiate(&mut store);
        assert_eq!(result.is_ok(), !source.contains("unreachable"));
        drop(result);
        drop(store);
        assert_eq!(
            (pool.metrics().in_use, pool.metrics().reserved_bytes),
            (0, 0)
        );
    }
}

#[test]
fn cancellation_and_memory_growth_failures_preserve_a_usable_instance() {
    let engine = Engine::default();
    let module = engine
        .compile_text(
            r#"(module (memory 1 2)
      (func (export "must_not_run") unreachable)
      (func (export "grow") (result i32) i32.const 1 memory.grow)
      (func (export "ok") (result i32) i32.const 42))"#,
        )
        .unwrap();
    let mut store = Store::new(RuntimeConfig {
        max_memory_pages: 1,
        ..RuntimeConfig::default()
    });
    let instance = engine
        .instantiate(&module, &Linker::new(), &mut store)
        .unwrap();
    for _ in 0..64 {
        store.cancellation_handle().cancel();
        assert_eq!(
            instance.invoke(&mut store, "must_not_run", &[]),
            Err(Trap::Cancelled)
        );
        store.reset_cancellation();
        assert_eq!(
            instance.invoke(&mut store, "grow", &[]).unwrap(),
            vec![Value::I32(u32::MAX)]
        );
        assert_eq!(
            instance.invoke(&mut store, "ok", &[]).unwrap(),
            vec![Value::I32(42)]
        );
    }
}

#[test]
fn concurrent_admission_failure_and_release_do_not_leak_capacity() {
    let engine = Engine::default();
    let module = engine.compile_text("(module (memory 1 1))").unwrap();
    let pool = InstancePool::new(
        engine.preinstantiate(&module, &Linker::new()).unwrap(),
        PoolConfig {
            max_instances: 4,
            max_reserved_bytes: 4 * 65536,
        },
    )
    .unwrap();
    let barrier = Arc::new(Barrier::new(8));
    let handles: Vec<_> = (0..8)
        .map(|_| {
            let pool = pool.clone();
            let barrier = barrier.clone();
            std::thread::spawn(move || {
                for _ in 0..64 {
                    let mut store = Store::default();
                    barrier.wait();
                    let lease = pool.instantiate(&mut store);
                    // All successful leases stay live until every contender has tried.
                    barrier.wait();
                    drop(lease);
                    drop(store);
                    barrier.wait();
                }
            })
        })
        .collect();
    for handle in handles {
        handle.join().unwrap();
    }
    let metrics = pool.metrics();
    assert_eq!((metrics.in_use, metrics.reserved_bytes), (0, 0));
    assert_eq!(metrics.admitted, 4 * 64);
    assert_eq!(metrics.rejected, 4 * 64);
    assert_eq!(metrics.failed, 0);
}
