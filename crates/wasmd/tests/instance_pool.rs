//! Pool accounting follows resource lifetimes rather than lease wrapper lifetimes.
use std::sync::{
    Arc, Barrier,
    atomic::{AtomicUsize, Ordering},
};
use wasmd::{
    Engine, Extern, InstancePool, Linker, PoolConfig, PoolError, PoolReuseConfig, RuntimeConfig,
    Store, Value,
};

fn pool(source: &str, linker: &Linker, count: usize, bytes: u64) -> InstancePool {
    let engine = Engine::default();
    let module = engine.compile_text(source).unwrap();
    InstancePool::new(
        engine.preinstantiate(&module, linker).unwrap(),
        PoolConfig {
            max_instances: count,
            max_reserved_bytes: bytes,
        },
    )
    .unwrap()
}

#[test]
fn count_and_aggregate_byte_limits_are_atomic_and_reusable() {
    let pool = pool("(module (memory 1 2))", &Linker::new(), 3, 4 * 65536);
    let first = pool.instantiate(&mut Store::default()).unwrap();
    let second = pool.clone().instantiate(&mut Store::default()).unwrap();
    assert_eq!(pool.metrics().reserved_bytes, 4 * 65536);
    assert_eq!(
        pool.instantiate(&mut Store::default()).unwrap_err(),
        PoolError::Exhausted
    );
    drop(first);
    let third = pool.instantiate(&mut Store::default()).unwrap();
    drop(second);
    drop(third);
    let metrics = pool.metrics();
    assert_eq!((metrics.in_use, metrics.reserved_bytes), (0, 0));
    assert_eq!(
        (metrics.admitted, metrics.rejected, metrics.failed),
        (3, 1, 0)
    );
    assert_eq!(
        (metrics.peak_in_use, metrics.peak_reserved_bytes),
        (2, 4 * 65536)
    );
    let empty = pool_helper_empty();
    let lease = empty.instantiate(&mut Store::default()).unwrap();
    assert_eq!(
        empty.instantiate(&mut Store::default()).unwrap_err(),
        PoolError::Exhausted
    );
    drop(lease);
    assert_eq!(empty.metrics().in_use, 0);
}

fn pool_helper_empty() -> InstancePool {
    pool("(module)", &Linker::new(), 1, 0)
}

#[test]
fn start_panic_and_escaped_memory_keep_capacity_after_failed_store_is_dropped() {
    let escaped = Arc::new(std::sync::Mutex::new(None));
    let seen = escaped.clone();
    let mut linker = Linker::new();
    linker.define(
        "h",
        "escape",
        Extern::Function(wasmd::Func::host_with_caller(
            wasmd::FunctionType {
                parameters: vec![],
                results: vec![],
            },
            move |caller, _| {
                *seen.lock().unwrap() = Some(caller.memory(0).unwrap());
                panic!("host start failure");
            },
        )),
    );
    let pool = pool(
        "(module (import \"h\" \"escape\" (func $e)) (memory 1 1) (func $s call $e) (start $s))",
        &linker,
        1,
        65536,
    );
    let mut store = Store::default();
    let error = pool.instantiate(&mut store).unwrap_err();
    assert!(matches!(error, PoolError::Instantiation(_)));
    assert_eq!((pool.metrics().in_use, pool.metrics().failed), (1, 1));
    drop(store);
    assert_eq!(pool.metrics().reserved_bytes, 65536);
    let memory = escaped.lock().unwrap().take().unwrap();
    memory.write(0, b"still owned").unwrap();
    assert_eq!(
        pool.instantiate(&mut Store::default()).unwrap_err(),
        PoolError::Exhausted
    );
    drop(memory);
    assert_eq!(
        (pool.metrics().in_use, pool.metrics().reserved_bytes),
        (0, 0)
    );
}

#[test]
fn imported_resources_are_shared_not_charged_as_defined_capacity() {
    let engine = Engine::default();
    let provider = engine
        .compile_text("(module (memory (export \"memory\") 1 1))")
        .unwrap();
    let provider = engine
        .instantiate(&provider, &Linker::new(), &mut Store::default())
        .unwrap();
    let mut linker = Linker::new();
    linker.define("h", "memory", provider.export("memory").unwrap());
    let pool = pool(
        "(module (import \"h\" \"memory\" (memory 1 1)) (export \"memory\" (memory 0)))",
        &linker,
        1,
        0,
    );
    let lease = pool
        .instantiate(&mut Store::new(RuntimeConfig {
            max_memory_pages: 0,
            ..RuntimeConfig::default()
        }))
        .unwrap();
    let export = lease.instance().export("memory").unwrap();
    assert_eq!(pool.metrics().reserved_bytes, 0);
    drop(lease);
    assert_eq!(pool.metrics().in_use, 0);
    let Extern::Memory(memory) = export else {
        panic!("memory");
    };
    memory.write(0, b"shared").unwrap();
}

#[cfg(feature = "cranelift")]
#[test]
fn native_code_and_escaped_function_reservations_survive_pool_drop() {
    let engine = Engine::new(
        &wasmd::Config::new().with_execution_backend(wasmd::ExecutionBackend::Cranelift),
    );
    let module = engine.compile_text("(module (func (export \"add\") (param i32 i32) (result i32) local.get 0 local.get 1 i32.add))").unwrap();
    assert_eq!(module.backend_coverage().native_functions(), 1);
    let pool = InstancePool::new(
        engine.preinstantiate(&module, &Linker::new()).unwrap(),
        PoolConfig {
            max_instances: 1,
            max_reserved_bytes: 0,
        },
    )
    .unwrap();
    let mut store = engine.new_store();
    let lease = pool.instantiate(&mut store).unwrap();
    let instance = lease.instance().clone();
    let function = instance.export("add").unwrap();
    let observer = pool.clone();
    drop(lease);
    drop(pool);
    drop(engine);
    drop(module);
    store.set_fuel(4);
    assert_eq!(
        instance
            .invoke(&mut store, "add", &[Value::I32(19), Value::I32(23)])
            .unwrap(),
        vec![Value::I32(42)]
    );
    assert_eq!(store.fuel(), Some(0));
    drop(instance);
    assert_eq!(observer.metrics().in_use, 1);
    drop(function);
    assert_eq!(observer.metrics().in_use, 0);
}

#[test]
fn admission_rejection_does_not_run_start_or_charge_guest_fuel() {
    let starts = Arc::new(AtomicUsize::new(0));
    let seen = starts.clone();
    let mut linker = Linker::new();
    linker.define_host_function(
        "h",
        "start",
        wasmd::FunctionType {
            parameters: vec![],
            results: vec![],
        },
        move |_| {
            seen.fetch_add(1, Ordering::SeqCst);
            Ok(vec![])
        },
    );
    let pool = pool(
        "(module (import \"h\" \"start\" (func $s)) (memory 1 2) (start $s))",
        &linker,
        1,
        65536,
    );
    let mut store = Store::default();
    store.set_fuel(42);
    assert_eq!(
        pool.instantiate(&mut store).unwrap_err(),
        PoolError::ReservationTooLarge
    );
    assert_eq!(store.fuel(), Some(42));
    assert_eq!(starts.load(Ordering::SeqCst), 0);
    assert_eq!((pool.metrics().in_use, pool.metrics().rejected), (0, 1));
    let plan = Engine::default()
        .preinstantiate(
            &Engine::default().compile_text("(module)").unwrap(),
            &Linker::new(),
        )
        .unwrap();
    assert_eq!(
        InstancePool::new(
            plan,
            PoolConfig {
                max_instances: 0,
                max_reserved_bytes: 0
            }
        )
        .unwrap_err(),
        PoolError::InvalidConfig
    );
}

#[test]
fn every_defined_export_and_instance_clone_retains_the_whole_reservation() {
    let source = r#"(module (memory (export "memory") 1 1)
        (table (export "table") 1 1 funcref)
        (global (export "global") (mut i32) (i32.const 0))
        (tag (export "tag")) (func (export "function")))"#;
    for name in ["memory", "table", "global", "tag", "function"] {
        let pool = pool(source, &Linker::new(), 1, 1_000_000);
        let lease = pool.instantiate(&mut Store::default()).unwrap();
        let export = lease.instance().export(name).unwrap();
        let instance = lease.instance().clone();
        drop(lease);
        assert_eq!(pool.metrics().in_use, 1);
        drop(instance);
        assert_eq!(pool.metrics().in_use, 1, "escaped {name}");
        assert_eq!(
            pool.instantiate(&mut Store::default()).unwrap_err(),
            PoolError::Exhausted
        );
        drop(export);
        assert_eq!(pool.metrics().in_use, 0, "released {name}");
        drop(pool.instantiate(&mut Store::default()).unwrap());
    }
}

#[test]
fn growth_is_covered_by_declared_and_store_ceilings_even_after_lease_drop() {
    let slot = u64::try_from(std::mem::size_of::<Value>()).unwrap();
    let pool = pool(
        r#"(module (memory 1) (table (export "table") 1 funcref)
        (func (export "grow") (result i32) i32.const 1 memory.grow))"#,
        &Linker::new(),
        1,
        2 * 65536 + 3 * slot,
    );
    let mut store = Store::new(RuntimeConfig {
        max_memory_pages: 2,
        max_table_elements: 3,
        ..RuntimeConfig::default()
    });
    let lease = pool.instantiate(&mut store).unwrap();
    assert_eq!(pool.metrics().reserved_bytes, 2 * 65536 + 3 * slot);
    assert_eq!(
        lease.instance().invoke(&mut store, "grow", &[]).unwrap(),
        vec![Value::I32(1)]
    );
    assert_eq!(
        lease.instance().invoke(&mut store, "grow", &[]).unwrap(),
        vec![Value::I32(u32::MAX)]
    );
    let Some(Extern::Table(table)) = lease.instance().export("table") else {
        panic!("table");
    };
    drop(lease);
    assert_eq!(table.grow(2, Value::FuncRef(None)).unwrap(), Some(1));
    assert_eq!(table.grow(1, Value::FuncRef(None)).unwrap(), None);
    assert_eq!(pool.metrics().reserved_bytes, 2 * 65536 + 3 * slot);
    drop(table);
    assert_eq!(pool.metrics().reserved_bytes, 0);
}

#[test]
fn allocation_failure_refunds_but_trapping_start_retains_capacity_with_the_store() {
    let pool = pool("(module (memory 1 1))", &Linker::new(), 1, 65536);
    let mut limited = Store::new(RuntimeConfig {
        max_memory_pages: 0,
        ..RuntimeConfig::default()
    });
    assert!(matches!(
        pool.instantiate(&mut limited),
        Err(PoolError::Instantiation(_))
    ));
    assert_eq!((pool.metrics().in_use, pool.metrics().failed), (0, 1));
    // The first allocation succeeds; failure of the second must release all partial guards.
    let partial = crate::pool(
        "(module (memory 1 1) (memory 2 2))",
        &Linker::new(),
        1,
        3 * 65536,
    );
    let mut small = Store::new(RuntimeConfig {
        max_memory_pages: 1,
        ..RuntimeConfig::default()
    });
    assert!(matches!(
        partial.instantiate(&mut small),
        Err(PoolError::Instantiation(_))
    ));
    assert_eq!(
        (
            partial.metrics().in_use,
            partial.metrics().reserved_bytes,
            partial.metrics().failed
        ),
        (0, 0, 1)
    );
    drop(partial.instantiate(&mut Store::default()).unwrap());
    let trapping = crate::pool(
        "(module (memory 1 1) (func $s unreachable) (start $s))",
        &Linker::new(),
        1,
        65536,
    );
    let mut store = Store::default();
    assert!(matches!(
        trapping.instantiate(&mut store),
        Err(PoolError::Instantiation(_))
    ));
    assert_eq!(trapping.metrics().in_use, 1);
    assert_eq!(
        trapping.instantiate(&mut Store::default()).unwrap_err(),
        PoolError::Exhausted
    );
    let retained = store.clone();
    drop(store);
    assert_eq!(trapping.metrics().in_use, 1);
    drop(retained);
    assert_eq!(
        (trapping.metrics().in_use, trapping.metrics().reserved_bytes),
        (0, 0)
    );
}

#[test]
fn suspended_continuation_holds_capacity_until_cancelled() {
    let mut linker = Linker::new();
    linker.define(
        "h",
        "wait",
        Extern::Function(wasmd::Func::host_resumable(
            wasmd::FunctionType {
                parameters: vec![],
                results: vec![],
            },
            |_| Box::new(|_| std::task::Poll::Pending),
        )),
    );
    let pool = pool(
        "(module (import \"h\" \"wait\" (func $w)) (func (export \"run\") call $w))",
        &linker,
        1,
        0,
    );
    let mut store = Store::default();
    let lease = pool.instantiate(&mut store).unwrap();
    let mut continuation =
        wasmd_runtime::CoreContinuation::new(lease.instance().function(1).unwrap(), vec![])
            .unwrap();
    assert!(continuation.resume(&mut store).is_pending());
    drop(lease);
    assert_eq!(pool.metrics().in_use, 1);
    store.cancellation_handle().cancel();
    assert_eq!(
        continuation.resume(&mut store),
        std::task::Poll::Ready(Err(wasmd::Trap::Cancelled))
    );
    drop(continuation);
    assert_eq!(pool.metrics().in_use, 0);
}

#[test]
fn concurrent_admission_is_bounded_and_callbacks_can_reenter_without_a_lock_deadlock() {
    let pool = pool("(module (memory 1 1))", &Linker::new(), 3, 3 * 65536);
    let start = Arc::new(Barrier::new(12));
    let admitted = Arc::new(Barrier::new(12));
    let wins = Arc::new(AtomicUsize::new(0));
    let workers: Vec<_> = (0..12)
        .map(|_| {
            let (pool, start, admitted, wins) =
                (pool.clone(), start.clone(), admitted.clone(), wins.clone());
            std::thread::spawn(move || {
                start.wait();
                let result = pool.instantiate(&mut Store::default());
                if result.is_ok() {
                    wins.fetch_add(1, Ordering::SeqCst);
                } else {
                    assert_eq!(result.as_ref().unwrap_err(), &PoolError::Exhausted);
                }
                admitted.wait();
                drop(result);
            })
        })
        .collect();
    for worker in workers {
        worker.join().unwrap();
    }
    assert_eq!(wins.load(Ordering::SeqCst), 3);
    assert_eq!(
        (
            pool.metrics().in_use,
            pool.metrics().rejected,
            pool.metrics().peak_in_use
        ),
        (0, 9, 3)
    );

    // Avoid a plan/host-capture ownership cycle by clearing the cell when this test finishes.
    let cell = Arc::new(std::sync::Mutex::new(None::<InstancePool>));
    let callback = cell.clone();
    let mut linker = Linker::new();
    linker.define_host_function(
        "h",
        "s",
        wasmd::FunctionType {
            parameters: vec![],
            results: vec![],
        },
        move |_| {
            let pool = callback.lock().unwrap().as_ref().unwrap().clone();
            assert_eq!(pool.metrics().in_use, 1);
            assert_eq!(
                pool.instantiate(&mut Store::default()).unwrap_err(),
                PoolError::Exhausted
            );
            Ok(vec![])
        },
    );
    let reentrant = crate::pool(
        "(module (import \"h\" \"s\" (func $s)) (start $s))",
        &linker,
        1,
        0,
    );
    *cell.lock().unwrap() = Some(reentrant.clone());
    drop(reentrant.instantiate(&mut Store::default()).unwrap());
    assert_eq!(reentrant.metrics().in_use, 0);
    cell.lock().unwrap().take();
}

fn reusable_pool(
    source: &str,
    config: PoolConfig,
    reuse: PoolReuseConfig,
) -> (Engine, InstancePool) {
    let engine = Engine::default();
    let module = engine.compile_text(source).unwrap();
    let plan = engine.preinstantiate(&module, &Linker::new()).unwrap();
    (
        engine,
        InstancePool::new_with_reuse(plan, config, reuse).unwrap(),
    )
}

#[test]
fn reusable_memory_table_and_operands_are_scrubbed_between_instances() {
    let (engine, pool) = reusable_pool(
        r#"(module
            (memory (export "memory") 1 1)
            (table (export "table") 1 1 funcref)
            (func (export "answer") (result i32) i32.const 42)
            (data (i32.const 1) "A"))"#,
        PoolConfig {
            max_instances: 1,
            max_reserved_bytes: 65_536 + u64::try_from(std::mem::size_of::<Value>()).unwrap(),
        },
        PoolReuseConfig {
            max_idle_memory_bytes: 65_536,
            max_idle_table_elements: 1,
            max_idle_operand_values: 64,
            max_idle_gc_slots: 0,
            max_idle_gc_payload_values: 0,
        },
    );
    let mut store = engine.new_store();
    let first = pool.instantiate(&mut store).unwrap();
    let Some(Extern::Memory(memory)) = first.instance().export("memory") else {
        panic!("memory");
    };
    let Some(Extern::Table(table)) = first.instance().export("table") else {
        panic!("table");
    };
    let Some(Extern::Function(function)) = first.instance().export("answer") else {
        panic!("function");
    };
    memory.write(0, &[0xcc, 0xdd]).unwrap();
    table
        .set(0, Value::FuncRef(Some(function.clone())))
        .unwrap();
    assert_eq!(
        first.instance().invoke(&mut store, "answer", &[]).unwrap(),
        vec![Value::I32(42)]
    );
    drop(function);
    drop(table);
    drop(memory);
    drop(first);
    let idle = pool.metrics();
    assert_eq!(idle.idle_memory_bytes, 65_536);
    assert_eq!(idle.idle_table_elements, 1);
    assert!(idle.idle_operand_values > 0);

    let hits_before = idle.reuse_hits;
    let second = pool.instantiate(&mut store).unwrap();
    let Some(Extern::Memory(memory)) = second.instance().export("memory") else {
        panic!("memory");
    };
    let Some(Extern::Table(table)) = second.instance().export("table") else {
        panic!("table");
    };
    let mut bytes = [0xff; 2];
    memory.read(0, &mut bytes).unwrap();
    assert_eq!(bytes, [0, b'A']);
    assert_eq!(table.get(0).unwrap(), Value::FuncRef(None));
    assert!(pool.metrics().reuse_hits >= hits_before + 2);
    drop(table);
    drop(memory);
    drop(second);
    assert_eq!(
        (pool.metrics().in_use, pool.metrics().reserved_bytes),
        (0, 0)
    );
    let evictions = pool.metrics().reuse_evictions;
    pool.trim_idle();
    let trimmed = pool.metrics();
    assert_eq!(
        (
            trimmed.idle_memory_bytes,
            trimmed.idle_table_elements,
            trimmed.idle_operand_values
        ),
        (0, 0, 0)
    );
    assert!(trimmed.reuse_evictions > evictions);
}

#[test]
fn pooled_store_recycles_only_empty_gc_tracking_and_resets_execution_state() {
    let (engine, pool) = reusable_pool(
        r#"(module
            (type $box (struct (field i32)))
            (func (export "make") i32.const 7 struct.new $box drop)
            (func (export "keep") (result (ref $box)) i32.const 9 struct.new $box))"#,
        PoolConfig {
            max_instances: 1,
            max_reserved_bytes: 0,
        },
        PoolReuseConfig {
            max_idle_gc_slots: 32,
            max_idle_gc_payload_values: 32,
            ..PoolReuseConfig::default()
        },
    );
    let mut store = engine.new_pool_store(&pool);
    let cancellation = store.cancellation_handle();
    store.set_fuel(20);
    let lease = pool.instantiate(&mut store).unwrap();
    lease.instance().invoke(&mut store, "make", &[]).unwrap();
    assert_eq!(store.gc_object_count(), 0);
    assert_eq!(store.gc_stats().live_bytes, 0);
    assert_eq!(store.gc_stats().allocations, 1);
    assert!(pool.metrics().idle_gc_payload_values > 0);
    let root = lease.instance().invoke(&mut store, "keep", &[]).unwrap();
    assert!(matches!(root.as_slice(), [Value::GcRef(Some(_))]));
    assert_eq!(store.gc_stats().live_objects, 1);
    let old_domain = store.clone();
    assert_eq!(pool.metrics().idle_gc_payload_values, 0);
    drop(lease);
    drop(store);
    assert!(cancellation.is_cancelled());
    assert_eq!(pool.metrics().idle_gc_payload_values, 0);
    drop(root);
    assert_eq!(old_domain.gc_stats().live_bytes, 0);
    let idle = pool.metrics();
    assert!(idle.idle_gc_slots > 0);
    assert!(idle.idle_gc_payload_values > 0);

    let hits = idle.reuse_hits;
    let mut store = engine.new_pool_store(&pool);
    assert_eq!(store.fuel(), None);
    assert_eq!(store.gc_stats(), wasmd::GcStats::default());
    assert!(!store.cancellation_handle().is_cancelled());
    assert_eq!(store.gc_object_count(), 0);
    assert_eq!(pool.metrics().reuse_hits, hits + 1);
    let lease = pool.instantiate(&mut store).unwrap();
    lease.instance().invoke(&mut store, "make", &[]).unwrap();
    assert!(pool.metrics().reuse_hits >= hits + 2);
}

#[test]
fn pooled_store_failure_and_abandoned_continuation_release_safely() {
    let (engine, trapping) = reusable_pool(
        "(module (memory 1 1) (func $s unreachable) (start $s))",
        PoolConfig {
            max_instances: 1,
            max_reserved_bytes: 65_536,
        },
        PoolReuseConfig {
            max_idle_memory_bytes: 65_536,
            max_idle_operand_values: 64,
            ..PoolReuseConfig::default()
        },
    );
    let mut store = engine.new_pool_store(&trapping);
    assert!(matches!(
        trapping.instantiate(&mut store),
        Err(PoolError::Instantiation(_))
    ));
    assert_eq!(
        (trapping.metrics().in_use, trapping.metrics().failed),
        (1, 1)
    );
    assert_eq!(trapping.metrics().idle_memory_bytes, 0);
    drop(store);
    assert_eq!(trapping.metrics().in_use, 0);
    assert_eq!(trapping.metrics().idle_memory_bytes, 65_536);

    let mut linker = Linker::new();
    linker.define(
        "h",
        "wait",
        Extern::Function(wasmd::Func::host_resumable(
            wasmd::FunctionType {
                parameters: vec![],
                results: vec![],
            },
            |_| Box::new(|_| std::task::Poll::Pending),
        )),
    );
    let module = engine
        .compile_text("(module (import \"h\" \"wait\" (func $w)) (func (export \"run\") i32.const 1 drop call $w))")
        .unwrap();
    let waiting = InstancePool::new_with_reuse(
        engine.preinstantiate(&module, &linker).unwrap(),
        PoolConfig {
            max_instances: 1,
            max_reserved_bytes: 0,
        },
        PoolReuseConfig {
            max_idle_operand_values: 64,
            ..PoolReuseConfig::default()
        },
    )
    .unwrap();
    let mut store = engine.new_pool_store(&waiting);
    let cancellation = store.cancellation_handle();
    let lease = waiting.instantiate(&mut store).unwrap();
    let mut continuation =
        wasmd_runtime::CoreContinuation::new(lease.instance().function(1).unwrap(), vec![])
            .unwrap();
    assert!(continuation.resume(&mut store).is_pending());
    drop(lease);
    drop(store);
    assert!(cancellation.is_cancelled());
    assert_eq!(waiting.metrics().in_use, 1);
    drop(continuation);
    assert_eq!(waiting.metrics().in_use, 0);
    assert!(waiting.metrics().idle_operand_values > 0);
}

#[test]
fn reusable_allocations_remain_bounded_under_contention() {
    let (_, pool) = reusable_pool(
        "(module (memory (export \"memory\") 1 1))",
        PoolConfig {
            max_instances: 4,
            max_reserved_bytes: 4 * 65_536,
        },
        PoolReuseConfig {
            max_idle_memory_bytes: 4 * 65_536,
            ..PoolReuseConfig::default()
        },
    );
    let start = Arc::new(Barrier::new(8));
    let workers: Vec<_> = (0_u8..8)
        .map(|worker| {
            let pool = pool.clone();
            let start = start.clone();
            std::thread::spawn(move || {
                start.wait();
                for _ in 0..25 {
                    loop {
                        match pool.instantiate(&mut Store::default()) {
                            Ok(lease) => {
                                let Some(Extern::Memory(memory)) =
                                    lease.instance().export("memory")
                                else {
                                    panic!("memory");
                                };
                                let mut byte = [0xff];
                                memory.read(0, &mut byte).unwrap();
                                assert_eq!(byte, [0]);
                                memory.write(0, &[worker]).unwrap();
                                drop(memory);
                                drop(lease);
                                break;
                            }
                            Err(PoolError::Exhausted) => std::thread::yield_now(),
                            Err(error) => panic!("unexpected pool error: {error}"),
                        }
                    }
                }
            })
        })
        .collect();
    for worker in workers {
        worker.join().unwrap();
    }
    let metrics = pool.metrics();
    assert_eq!((metrics.in_use, metrics.reserved_bytes), (0, 0));
    assert_eq!(metrics.admitted, 200);
    assert!(metrics.peak_in_use <= 4);
    assert!(metrics.idle_memory_bytes <= 4 * 65_536);
    assert!(metrics.reuse_hits > 0);
}

#[test]
fn oversized_idle_allocations_are_discarded_for_every_cache_class() {
    let (engine, pool) = reusable_pool(
        r#"(module
            (type $box (struct (field i32) (field i32)))
            (memory 1 1)
            (table 2 2 funcref)
            (func (export "make")
                i32.const 7 i32.const 8 struct.new $box drop
                i32.const 1 drop))"#,
        PoolConfig {
            max_instances: 1,
            max_reserved_bytes: 65_536 + 2 * u64::try_from(std::mem::size_of::<Value>()).unwrap(),
        },
        PoolReuseConfig {
            max_idle_memory_bytes: 65_535,
            max_idle_table_elements: 1,
            max_idle_operand_values: 1,
            max_idle_gc_slots: 1,
            max_idle_gc_payload_values: 1,
        },
    );
    let mut store = engine.new_pool_store(&pool);
    let lease = pool.instantiate(&mut store).unwrap();
    lease.instance().invoke(&mut store, "make", &[]).unwrap();
    drop(lease);
    drop(store);
    let metrics = pool.metrics();
    assert_eq!(
        (
            metrics.idle_memory_bytes,
            metrics.idle_table_elements,
            metrics.idle_operand_values,
            metrics.idle_gc_slots,
            metrics.idle_gc_payload_values,
        ),
        (0, 0, 0, 0, 0)
    );
    assert!(metrics.reuse_evictions >= 5);
}
