//! M22.2 graph mutations, explicit roots and suspended/exception ownership contracts.
use std::task::Poll;
use wasmd::{
    Config, CoreContinuation, Engine, ExecutionBackend, Extern, ExternReference, Func,
    FunctionType, Instance, Linker, Store, Trap, Value,
};

const GRAPH: &str = r#"(module
 (type $n (struct (field (mut (ref null $n))) (field i32)))
 (type $a (array (mut (ref null $n))))
 (func (export "node") (param i32) (result (ref $n)) ref.null $n local.get 0 struct.new $n)
 (func (export "link") (param (ref $n) (ref null $n)) local.get 0 local.get 1 struct.set $n 0)
 (func (export "read") (param (ref $n)) (result i32) local.get 0 struct.get $n 1)
 (func (export "child") (param (ref $n)) (result i32) local.get 0 struct.get $n 0 struct.get $n 1)
 (func (export "array") (result (ref $a)) i32.const 4 array.new_default $a)
 (func (export "set") (param (ref $a) i32 (ref null $n)) local.get 0 local.get 1 local.get 2 array.set $a)
 (func (export "fill") (param (ref $a) (ref null $n)) local.get 0 i32.const 0 local.get 1 i32.const 4 array.fill $a)
 (func (export "copy") (param (ref $a) i32 (ref $a) i32 i32)
    local.get 0 local.get 1 local.get 2 local.get 3 local.get 4 array.copy $a $a)
 (func (export "get") (param (ref $a) i32) (result i32) local.get 0 local.get 1 array.get $a struct.get $n 1))"#;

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

fn setup(source: &str, backend: ExecutionBackend) -> (Store, Instance) {
    let e = Engine::new(&Config::new().with_execution_backend(backend));
    let m = e.compile_text(source).unwrap();
    let mut store = e.new_store();
    let instance = e.instantiate(&m, &Linker::new(), &mut store).unwrap();
    (store, instance)
}

fn value(instance: &Instance, store: &mut Store, name: &str, args: &[Value]) -> Value {
    instance.invoke(store, name, args).unwrap().remove(0)
}

#[test]
fn struct_writes_preserve_new_edges_and_release_overwritten_edges() {
    for backend in backends() {
        let (mut store, instance) = setup(GRAPH, backend);
        let parent = value(&instance, &mut store, "node", &[Value::I32(0)]);
        let child = value(&instance, &mut store, "node", &[Value::I32(42)]);
        instance
            .invoke(&mut store, "link", &[parent.clone(), child])
            .unwrap();
        assert_eq!(store.collect_gc(), 2);
        assert_eq!(
            value(
                &instance,
                &mut store,
                "child",
                std::slice::from_ref(&parent)
            ),
            Value::I32(42)
        );
        instance
            .invoke(&mut store, "link", &[parent.clone(), Value::GcRef(None)])
            .unwrap();
        assert_eq!(store.collect_gc(), 1);
        drop(parent);
        assert_eq!(store.collect_gc(), 0);
    }
}

#[test]
fn array_writes_preserve_new_edges_and_release_overwritten_edges() {
    for backend in backends() {
        let (mut store, instance) = setup(GRAPH, backend);
        for mode in ["set", "fill", "copy", "overlap"] {
            let array = value(&instance, &mut store, "array", &[]);
            let child = value(&instance, &mut store, "node", &[Value::I32(42)]);
            let index = u32::from(mode == "overlap");
            match mode {
                "set" | "overlap" => {
                    instance
                        .invoke(
                            &mut store,
                            "set",
                            &[array.clone(), Value::I32(0), child.clone()],
                        )
                        .unwrap();
                }
                "fill" => {
                    instance
                        .invoke(&mut store, "fill", &[array.clone(), child.clone()])
                        .unwrap();
                }
                _ => {
                    let source = value(&instance, &mut store, "array", &[]);
                    instance
                        .invoke(&mut store, "fill", &[source.clone(), child.clone()])
                        .unwrap();
                    instance
                        .invoke(
                            &mut store,
                            "copy",
                            &[
                                array.clone(),
                                Value::I32(0),
                                source,
                                Value::I32(0),
                                Value::I32(4),
                            ],
                        )
                        .unwrap();
                }
            }
            if mode == "overlap" {
                instance
                    .invoke(
                        &mut store,
                        "copy",
                        &[
                            array.clone(),
                            Value::I32(1),
                            array.clone(),
                            Value::I32(0),
                            Value::I32(3),
                        ],
                    )
                    .unwrap();
                instance
                    .invoke(
                        &mut store,
                        "set",
                        &[array.clone(), Value::I32(0), Value::GcRef(None)],
                    )
                    .unwrap();
            }
            drop(child);
            assert_eq!(store.collect_gc(), 2, "{mode}");
            assert_eq!(
                value(
                    &instance,
                    &mut store,
                    "get",
                    &[array.clone(), Value::I32(index)]
                ),
                Value::I32(42)
            );
            assert_eq!(
                instance.invoke(
                    &mut store,
                    "set",
                    &[array.clone(), Value::I32(4), Value::GcRef(None)]
                ),
                Err(Trap::ArrayOutOfBounds)
            );
            assert_eq!(
                value(
                    &instance,
                    &mut store,
                    "get",
                    &[array.clone(), Value::I32(index)]
                ),
                Value::I32(42)
            );
            instance
                .invoke(&mut store, "fill", &[array.clone(), Value::GcRef(None)])
                .unwrap();
            assert_eq!(store.collect_gc(), 1);
            drop(array);
            assert_eq!(store.collect_gc(), 0);
        }
    }
}

#[test]
fn segment_initialization_keeps_reference_edges_after_segment_drop() {
    let source = r#"(module
      (type $n (struct (field i32))) (type $a (array (mut (ref null $n)))) (type $b (array (mut i8)))
      (elem $e (ref $n) (struct.new $n (i32.const 42))) (data $d "AB")
      (func (export "refs") (result (ref $a)) i32.const 1 array.new_default $a)
      (func (export "bytes") (result (ref $b)) i32.const 2 array.new_default $b)
      (func (export "init") (param (ref $a) (ref $b))
        local.get 0 i32.const 0 i32.const 0 i32.const 1 array.init_elem $a $e elem.drop $e
        local.get 1 i32.const 0 i32.const 0 i32.const 2 array.init_data $b $d data.drop $d)
      (func (export "read") (param (ref $a) (ref $b)) (result i32 i32)
        local.get 0 i32.const 0 array.get $a struct.get $n 0
        local.get 1 i32.const 1 array.get_u $b))"#;
    for backend in backends() {
        let (mut store, instance) = setup(source, backend);
        let refs = value(&instance, &mut store, "refs", &[]);
        let bytes = value(&instance, &mut store, "bytes", &[]);
        instance
            .invoke(&mut store, "init", &[refs.clone(), bytes.clone()])
            .unwrap();
        assert_eq!(store.collect_gc(), 3);
        assert_eq!(
            instance.invoke(&mut store, "read", &[refs, bytes]).unwrap(),
            vec![Value::I32(42), Value::I32(66)]
        );
        assert_eq!(store.collect_gc(), 0);
    }
}

#[test]
fn table_mutations_and_global_host_handles_are_explicit_roots() {
    let source = r#"(module
      (type $n (struct (field i32))) (table (export "t") 2 4 (ref null $n))
      (global $g (export "g") (mut (ref null $n)) (ref.null $n))
      (elem $e (ref $n) (struct.new $n (i32.const 99)))
      (func (export "new") (result (ref $n)) i32.const 42 struct.new $n)
      (func (export "read") (param (ref $n)) (result i32) local.get 0 struct.get $n 0)
      (func (export "set") (param (ref $n)) i32.const 0 local.get 0 table.set)
      (func (export "fill") (param (ref $n)) i32.const 0 local.get 0 i32.const 2 table.fill)
      (func (export "copy") (param (ref $n)) i32.const 0 local.get 0 table.set
        i32.const 1 i32.const 0 i32.const 1 table.copy i32.const 0 ref.null $n table.set)
      (func (export "grow") (param (ref $n)) local.get 0 i32.const 1 table.grow drop)
      (func (export "init") (param (ref $n)) i32.const 0 i32.const 0 i32.const 1 table.init $e)
      (func (export "global") (param (ref $n)) local.get 0 global.set $g)
      (func (export "drop") elem.drop $e)
      (func (export "clear") i32.const 0 ref.null $n table.size table.fill ref.null $n global.set $g))"#;
    for backend in backends() {
        for mode in ["set", "fill", "copy", "grow", "init", "global", "host"] {
            let (mut store, instance) = setup(source, backend);
            let root = value(&instance, &mut store, "new", &[]);
            let Some(Extern::Table(table)) = instance.export("t") else {
                panic!("table")
            };
            let Some(Extern::Global(global)) = instance.export("g") else {
                panic!("global")
            };
            if mode == "host" {
                table.set(0, root).unwrap();
            } else {
                instance.invoke(&mut store, mode, &[root]).unwrap();
            }
            instance.invoke(&mut store, "drop", &[]).unwrap();
            assert_eq!(store.collect_gc(), 1, "{mode}");
            let root = if mode == "global" {
                global.get().unwrap()
            } else {
                table
                    .get(match mode {
                        "copy" => 1,
                        "grow" => 2,
                        _ => 0,
                    })
                    .unwrap()
            };
            assert_eq!(
                value(&instance, &mut store, "read", std::slice::from_ref(&root)),
                Value::I32(if mode == "init" { 99 } else { 42 })
            );
            global.set(root).unwrap();
            assert!(global.set(Value::I32(7)).is_err());
            instance.invoke(&mut store, "clear", &[]).unwrap();
            assert_eq!(store.collect_gc(), 0);
        }
    }
}

#[test]
fn exceptions_and_opaque_extern_handles_keep_gc_payloads_alive() {
    let source = r#"(module (type $n (struct (field i32))) (tag $e (param (ref $n)))
      (func (export "raise") i32.const 42 struct.new $n throw $e)
      (func (export "wrap") (result externref) i32.const 42 struct.new $n extern.convert_any)
      (func (export "unwrap") (param externref) (result i32) local.get 0 any.convert_extern ref.cast (ref $n) struct.get $n 0)
      (func (export "read") (param (ref $n)) (result i32) local.get 0 struct.get $n 0))"#;
    for backend in backends() {
        let (mut store, instance) = setup(source, backend);
        let Err(Trap::UncaughtException(exception)) = instance.invoke(&mut store, "raise", &[])
        else {
            panic!("exception")
        };
        assert_eq!(store.collect_gc(), 1);
        let opaque = ExternReference::new(exception.clone());
        drop(exception);
        assert_eq!(store.collect_gc(), 1);
        let saved = opaque.downcast_ref::<wasmd::ExceptionReference>().unwrap();
        assert_eq!(
            value(&instance, &mut store, "read", saved.payload()),
            Value::I32(42)
        );
        drop(opaque);
        assert_eq!(store.collect_gc(), 0);
        let root = value(&instance, &mut store, "wrap", &[]);
        assert_eq!(store.collect_gc(), 1);
        assert_eq!(
            value(&instance, &mut store, "unwrap", &[root]),
            Value::I32(42)
        );
        assert_eq!(store.collect_gc(), 0);
    }
}

#[test]
fn pending_operand_roots_survive_collection_and_release_on_ready_cancel_or_drop() {
    for backend in backends() {
        for mode in ["ready", "cancel", "drop"] {
            let e = Engine::new(&Config::new().with_execution_backend(backend));
            let m = e
                .compile_text(
                    r#"(module (type $n (struct (field i32)))
              (import "host" "wait" (func $wait))
              (func (export "run") (result i32)
                i32.const 42 struct.new $n call $wait struct.get $n 0))"#,
                )
                .unwrap();
            let mut linker = Linker::new();
            linker.define(
                "host",
                "wait",
                Extern::Function(Func::host_resumable(
                    FunctionType {
                        parameters: vec![],
                        results: vec![],
                    },
                    |_| {
                        let mut pending = true;
                        Box::new(move |_| {
                            if std::mem::take(&mut pending) {
                                Poll::Pending
                            } else {
                                Poll::Ready(Ok(vec![]))
                            }
                        })
                    },
                )),
            );
            let mut store = e.new_store();
            let instance = e.instantiate(&m, &linker, &mut store).unwrap();
            let mut call = CoreContinuation::new(instance.function(1).unwrap(), vec![]).unwrap();
            assert!(call.resume(&mut store).is_pending());
            assert_eq!(store.collect_gc(), 1);
            match mode {
                "ready" => assert_eq!(
                    call.resume(&mut store),
                    Poll::Ready(Ok(vec![Value::I32(42)]))
                ),
                "cancel" => {
                    store.cancellation_handle().cancel();
                    assert_eq!(call.resume(&mut store), Poll::Ready(Err(Trap::Cancelled)));
                }
                _ => (),
            }
            drop(call);
            assert_eq!(store.collect_gc(), 0);
        }
    }
}

#[test]
fn cross_store_incoming_edges_keep_origin_objects_alive_without_rebilling() {
    for backend in backends() {
        let (mut a, instance) = setup(GRAPH, backend);
        let mut b = Store::default();
        let parent = value(&instance, &mut b, "node", &[Value::I32(0)]);
        let child = value(&instance, &mut a, "node", &[Value::I32(42)]);
        instance
            .invoke(&mut b, "link", &[parent.clone(), child])
            .unwrap();
        assert_eq!(a.collect_gc(), 1);
        assert_eq!(b.collect_gc(), 1);
        assert_eq!((a.gc_stats().allocations, b.gc_stats().allocations), (1, 1));
        assert_eq!(
            value(&instance, &mut b, "child", std::slice::from_ref(&parent)),
            Value::I32(42)
        );
        instance
            .invoke(&mut b, "link", &[parent.clone(), Value::GcRef(None)])
            .unwrap();
        assert_eq!(a.collect_gc(), 0);
        drop(parent);
        assert_eq!(b.collect_gc(), 0);
    }
}

#[test]
fn concurrent_guest_edge_replacement_and_collection_preserve_rooted_children() {
    for bounded in [false, true] {
        let (mut store, instance) = setup(GRAPH, ExecutionBackend::Interpreter);
        let parent = value(&instance, &mut store, "node", &[Value::I32(0)]);
        let child = value(&instance, &mut store, "node", &[Value::I32(42)]);
        let mut mutator = store.clone();
        let mut collector = store.clone();
        let writer_instance = instance.clone();
        let writer_parent = parent.clone();
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
        let other = barrier.clone();
        let writer = std::thread::spawn(move || {
            other.wait();
            for _ in 0..500 {
                writer_instance
                    .invoke(
                        &mut mutator,
                        "link",
                        &[writer_parent.clone(), child.clone()],
                    )
                    .unwrap();
                assert_eq!(
                    value(
                        &writer_instance,
                        &mut mutator,
                        "child",
                        std::slice::from_ref(&writer_parent)
                    ),
                    Value::I32(42)
                );
                writer_instance
                    .invoke(
                        &mut mutator,
                        "link",
                        &[writer_parent.clone(), Value::GcRef(None)],
                    )
                    .unwrap();
            }
        });
        barrier.wait();
        for _ in 0..500 {
            if bounded {
                let report = collector
                    .collect_gc_step(wasmd::GcWorkBudget::default())
                    .unwrap();
                assert!(matches!(
                    report.status,
                    wasmd::GcStepStatus::PassComplete | wasmd::GcStepStatus::Deferred
                ));
                collector.release_gc_pending();
            } else {
                collector.collect_gc();
            }
        }
        writer.join().unwrap();
        drop(parent);
        assert_eq!(store.collect_gc(), 0);
    }
}

#[test]
fn collected_cycles_recycle_detached_payloads_without_retaining_references() {
    let engine = Engine::default();
    let module = engine.compile_text(GRAPH).unwrap();
    let plan = engine.preinstantiate(&module, &Linker::new()).unwrap();
    let pool = wasmd::InstancePool::new_with_reuse(
        plan,
        wasmd::PoolConfig {
            max_instances: 1,
            max_reserved_bytes: 0,
        },
        wasmd::PoolReuseConfig {
            max_idle_gc_payload_values: 32,
            ..wasmd::PoolReuseConfig::default()
        },
    )
    .unwrap();
    let mut store = engine.new_pool_store(&pool);
    let lease = pool.instantiate(&mut store).unwrap();
    let root = value(lease.instance(), &mut store, "node", &[Value::I32(42)]);
    lease
        .instance()
        .invoke(&mut store, "link", &[root.clone(), root])
        .unwrap();
    assert_eq!(store.gc_stats().live_objects, 1);
    assert_eq!(store.collect_gc(), 0);
    assert_eq!(store.gc_stats().live_bytes, 0);
    assert!(pool.metrics().idle_gc_payload_values >= 2);
    let hits = pool.metrics().reuse_hits;
    let root = value(lease.instance(), &mut store, "node", &[Value::I32(99)]);
    assert!(pool.metrics().reuse_hits > hits);
    assert_eq!(
        value(lease.instance(), &mut store, "read", &[root]),
        Value::I32(99)
    );
    assert_eq!(store.gc_stats().live_objects, 0);
}
