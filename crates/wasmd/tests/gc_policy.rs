//! M22.1 allocation admission, lifetime/root preservation and collector telemetry.
use wasmd::{Config, Engine, ExecutionBackend, GcStats, Linker, RuntimeConfig, Store, Trap, Value};

const SOURCE: &str = r#"(module
    (type $a (array (mut i32)))
    (type $b (struct (field (mut i32))))
    (type $n (struct (field (mut (ref null $n)))))
    (type $p (array (mut i8)))
    (type $r (array (mut (ref null $b))))
    (data $d "abcdefghijklmnop")
    (elem $e (ref null $b) (ref.null $b) (ref.null $b))
    (func (export "new") (param i32) (result (ref $a)) i32.const 7 local.get 0 array.new $a)
    (func (export "default") (param i32) (result (ref $a)) local.get 0 array.new_default $a)
    (func (export "fixed") (result (ref $a)) i32.const 1 i32.const 2 array.new_fixed $a 2)
    (func (export "data") (param i32) (result (ref $a)) i32.const 0 local.get 0 array.new_data $a $d)
    (func (export "elem") (param i32) (result (ref $r)) i32.const 0 local.get 0 array.new_elem $r $e)
    (func (export "packed") (param i32) (result (ref $p)) local.get 0 array.new_default $p)
    (func (export "box") (result (ref $b)) i32.const 42 struct.new $b)
    (func (export "box-default") (result (ref $b)) struct.new_default $b)
    (func (export "read") (param (ref null $b)) (result i32) local.get 0 struct.get $b 0)
    (func (export "wrap") (result i32)
        i32.const 42 struct.new $b i32.const 1 array.new $r
        i32.const 0 array.get $r struct.get $b 0)
    (func (export "cycle") (result (ref $n)) (local $v (ref null $n))
        struct.new_default $n local.tee $v local.get $v struct.set $n 0 local.get $v ref.as_non_null))"#;

fn backends() -> Vec<ExecutionBackend> {
    #[cfg(feature = "cranelift")]
    {
        vec![ExecutionBackend::Interpreter, ExecutionBackend::Cranelift]
    }
    #[cfg(not(feature = "cranelift"))]
    {
        vec![ExecutionBackend::Interpreter]
    }
}

fn engine(backend: ExecutionBackend, policy: RuntimeConfig) -> Engine {
    Engine::new(
        &Config::new()
            .with_execution_backend(backend)
            .with_runtime_config(policy),
    )
}

fn setup(backend: ExecutionBackend, policy: RuntimeConfig) -> (Store, wasmd::Instance) {
    let engine = engine(backend, policy);
    let module = engine.compile_text(SOURCE).unwrap();
    let mut store = engine.new_store();
    let instance = engine
        .instantiate(&module, &Linker::new(), &mut store)
        .unwrap();
    (store, instance)
}

fn header_charge() -> usize {
    let (mut store, instance) = setup(ExecutionBackend::Interpreter, RuntimeConfig::default());
    let _root = instance
        .invoke(&mut store, "default", &[Value::I32(0)])
        .unwrap();
    store.gc_stats().live_bytes
}

#[test]
fn every_constructor_uses_logical_value_slots_and_refunds_without_collection() {
    let header = header_charge();
    for backend in backends() {
        let (mut store, instance) = setup(backend, RuntimeConfig::default());
        for (name, args, slots) in [
            ("new", vec![Value::I32(2)], 2),
            ("default", vec![Value::I32(2)], 2),
            ("fixed", vec![], 2),
            ("data", vec![Value::I32(2)], 2),
            ("elem", vec![Value::I32(2)], 2),
            ("packed", vec![Value::I32(2)], 2),
            ("box", vec![], 1),
            ("box-default", vec![], 1),
        ] {
            let root = instance.invoke(&mut store, name, &args).unwrap();
            assert_eq!(
                store.gc_stats().live_bytes,
                header + slots * std::mem::size_of::<Value>(),
                "{backend:?}: {name}"
            );
            assert_eq!(store.gc_stats().live_objects, 1);
            drop(root);
            assert_eq!(store.gc_stats().live_bytes, 0);
        }
        let stats = store.gc_stats();
        assert_eq!(
            (stats.allocations, stats.released_objects, stats.collections),
            (8, 8, 0)
        );
        assert_eq!(stats.allocated_bytes, stats.released_bytes);
    }
}

#[test]
fn exact_byte_boundary_and_huge_lengths_fail_before_host_allocation() {
    let bytes = header_charge() + 2 * std::mem::size_of::<Value>();
    for backend in backends() {
        let (mut store, instance) = setup(
            backend,
            RuntimeConfig {
                max_gc_bytes: bytes,
                ..RuntimeConfig::default()
            },
        );
        let root = instance
            .invoke(&mut store, "new", &[Value::I32(2)])
            .unwrap();
        assert_eq!(store.gc_stats().live_bytes, bytes);
        assert_eq!(
            instance.invoke(&mut store, "box", &[]),
            Err(Trap::GcBytesExhausted)
        );
        assert_eq!(store.gc_stats().pressure_collections, 1);
        drop(root);
        // Core checks the source segment before attempting a GC allocation.
        for (name, expected) in [
            ("new", Trap::GcBytesExhausted),
            ("default", Trap::GcBytesExhausted),
            ("packed", Trap::GcBytesExhausted),
            ("data", Trap::MemoryOutOfBounds),
            ("elem", Trap::TableOutOfBounds),
        ] {
            assert_eq!(
                instance.invoke(&mut store, name, &[Value::I32(u32::MAX)]),
                Err(expected),
                "{backend:?}: {name}"
            );
        }
        assert_eq!(store.gc_stats().live_bytes, 0);
        let (mut tight, instance) = setup(
            backend,
            RuntimeConfig {
                max_gc_bytes: bytes - 1,
                ..RuntimeConfig::default()
            },
        );
        assert_eq!(
            instance.invoke(&mut tight, "fixed", &[]),
            Err(Trap::GcBytesExhausted)
        );
        for name in ["data", "elem"] {
            assert_eq!(
                instance.invoke(&mut tight, name, &[Value::I32(2)]),
                Err(Trap::GcBytesExhausted)
            );
        }
        assert_eq!(tight.gc_stats().allocations, 0);
    }
}

#[test]
fn zero_and_object_limits_are_independent_and_live_roots_survive_pressure() {
    for backend in backends() {
        for (policy, trap) in [
            (
                RuntimeConfig {
                    max_gc_objects: 0,
                    ..RuntimeConfig::default()
                },
                Trap::GcHeapExhausted,
            ),
            (
                RuntimeConfig {
                    max_gc_bytes: 0,
                    ..RuntimeConfig::default()
                },
                Trap::GcBytesExhausted,
            ),
        ] {
            let (mut store, instance) = setup(backend, policy);
            assert_eq!(
                instance.invoke(&mut store, "default", &[Value::I32(0)]),
                Err(trap)
            );
            assert_eq!(
                (store.gc_stats().live_objects, store.gc_stats().allocations),
                (0, 0)
            );
        }
        let (mut store, instance) = setup(
            backend,
            RuntimeConfig {
                max_gc_objects: 1,
                ..RuntimeConfig::default()
            },
        );
        let root = instance.invoke(&mut store, "box", &[]).unwrap();
        assert_eq!(
            instance.invoke(&mut store, "box", &[]),
            Err(Trap::GcHeapExhausted)
        );
        assert_eq!(
            instance.invoke(&mut store, "read", &root).unwrap(),
            vec![Value::I32(42)]
        );
        assert_eq!(store.gc_stats().collections, 1);
        drop(root);
        drop(instance.invoke(&mut store, "box", &[]).unwrap());
        assert_eq!(store.gc_stats().live_objects, 0);
    }
}

#[test]
fn cycles_remain_charged_until_collected_and_pause_work_counters_are_consistent() {
    for backend in backends() {
        let (mut store, instance) = setup(
            backend,
            RuntimeConfig {
                max_gc_objects: 1,
                ..RuntimeConfig::default()
            },
        );
        let root = instance.invoke(&mut store, "cycle", &[]).unwrap();
        store.set_fuel(99);
        assert_eq!(store.collect_gc(), 1);
        assert_eq!(store.fuel(), Some(99));
        assert_eq!(store.gc_stats().scanned_values, 2);
        drop(root);
        assert_eq!(store.gc_stats().live_objects, 1);
        drop(instance.invoke(&mut store, "box", &[]).unwrap());
        let stats = store.gc_stats();
        assert_eq!(
            (
                stats.live_objects,
                stats.live_bytes,
                stats.allocations,
                stats.released_objects
            ),
            (0, 0, 2, 2)
        );
        assert_eq!(
            (
                stats.collections,
                stats.pressure_collections,
                stats.scanned_objects,
                stats.scanned_values
            ),
            (2, 1, 2, 3)
        );
        assert!(stats.max_pause >= stats.last_pause);
        assert!(stats.total_pause >= stats.max_pause);
        store.collect_gc();
        assert_eq!(store.gc_stats().collections, 3);
    }
}

#[test]
fn byte_pressure_reclaims_cycles_without_losing_popped_constructor_roots() {
    let one_object = header_charge() + std::mem::size_of::<Value>();
    for backend in backends() {
        let (mut store, instance) = setup(
            backend,
            RuntimeConfig {
                max_gc_objects: 100,
                max_gc_bytes: 2 * one_object,
                ..RuntimeConfig::default()
            },
        );
        drop(instance.invoke(&mut store, "cycle", &[]).unwrap());
        assert_eq!(store.gc_stats().live_objects, 1);
        // array.new has popped its sole box reference into the initializer closure
        // when byte pressure collects. That temporary must still protect the box.
        assert_eq!(
            instance.invoke(&mut store, "wrap", &[]).unwrap(),
            vec![Value::I32(42)]
        );
        let stats = store.gc_stats();
        assert_eq!((stats.allocations, stats.released_objects), (3, 3));
        assert_eq!((stats.live_objects, stats.live_bytes), (0, 0));
        assert_eq!((stats.collections, stats.pressure_collections), (1, 1));
        assert_eq!(stats.peak_bytes, 2 * one_object);
    }
}

#[test]
fn all_extended_constant_constructors_obey_admission() {
    for backend in backends() {
        let e = engine(
            backend,
            RuntimeConfig {
                max_gc_bytes: 0,
                ..RuntimeConfig::default()
            },
        );
        for (types, value) in [
            (
                "(type $t (array i32))",
                "i32.const 7 i32.const -1 array.new $t",
            ),
            ("(type $t (array i32))", "i32.const -1 array.new_default $t"),
            ("(type $t (array i32))", "i32.const 1 array.new_fixed $t 1"),
            (
                "(type $t (struct (field i32)))",
                "i32.const 1 struct.new $t",
            ),
            ("(type $t (struct (field i32)))", "struct.new_default $t"),
        ] {
            let module = e
                .compile_text(&format!("(module {types} (global (ref $t) {value}))"))
                .unwrap();
            let mut store = e.new_store();
            let error = e
                .instantiate(&module, &Linker::new(), &mut store)
                .unwrap_err();
            assert!(
                error.to_string().contains("GC heap byte limit exhausted"),
                "{error}"
            );
            assert_eq!(
                (store.gc_stats().allocations, store.gc_stats().live_bytes),
                (0, 0)
            );
        }
    }
}

#[test]
fn invalid_segment_initialization_rejects_before_reservation_without_poisoning_future_calls() {
    let (mut store, instance) = setup(ExecutionBackend::Interpreter, RuntimeConfig::default());
    for (name, trap) in [
        ("data", Trap::MemoryOutOfBounds),
        ("elem", Trap::TableOutOfBounds),
    ] {
        assert_eq!(
            instance.invoke(&mut store, name, &[Value::I32(8)]),
            Err(trap)
        );
        assert_eq!(
            (store.gc_stats().live_objects, store.gc_stats().live_bytes),
            (0, 0)
        );
    }
    assert_eq!(store.gc_stats().allocation_failures, 2);
    assert_eq!(store.gc_stats().peak_bytes, 0);
    let _root = instance.invoke(&mut store, "box", &[]).unwrap();
    assert_eq!(store.gc_stats().allocations, 1);
}

#[test]
fn store_clones_share_budget_and_escaped_host_roots_keep_their_charge() {
    let (mut store, instance) = setup(
        ExecutionBackend::Interpreter,
        RuntimeConfig {
            max_gc_objects: 1,
            ..RuntimeConfig::default()
        },
    );
    let mut clone = store.clone();
    let root = instance.invoke(&mut store, "box", &[]).unwrap();
    drop(store);
    assert_eq!(clone.gc_stats().live_objects, 1);
    assert_eq!(
        instance.invoke(&mut clone, "box", &[]),
        Err(Trap::GcHeapExhausted)
    );
    assert_eq!(
        instance.invoke(&mut clone, "read", &root).unwrap(),
        vec![Value::I32(42)]
    );
    drop(root);
    assert_eq!(clone.gc_stats().live_objects, 0);
    drop(instance.invoke(&mut clone, "box", &[]).unwrap());
    assert_eq!(clone.gc_stats().allocations, 2);
    assert_eq!(Store::default().gc_stats(), GcStats::default());
}

#[test]
fn concurrent_clone_admission_cannot_overbook_the_shared_ledger() {
    let (store, instance) = setup(
        ExecutionBackend::Interpreter,
        RuntimeConfig {
            max_gc_objects: 1,
            ..RuntimeConfig::default()
        },
    );
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(8));
    let workers: Vec<_> = (0..8)
        .map(|_| {
            let mut agent = store.clone();
            let instance = instance.clone();
            let barrier = barrier.clone();
            std::thread::spawn(move || {
                barrier.wait();
                instance.invoke(&mut agent, "box", &[])
            })
        })
        .collect();
    let results: Vec<_> = workers
        .into_iter()
        .map(|worker| worker.join().unwrap())
        .collect();
    assert_eq!(results.iter().filter(|result| result.is_ok()).count(), 1);
    assert_eq!(store.gc_stats().peak_objects, 1);
    assert_eq!(store.gc_stats().allocation_failures, 7);
    drop(results);
    assert_eq!(store.gc_stats().live_objects, 0);
}
