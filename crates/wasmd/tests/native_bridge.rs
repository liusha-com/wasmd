//! Interpreter/native boundary regression vectors for M19.3.
#![cfg(feature = "cranelift")]

use std::sync::{Arc, Mutex};
use std::task::Poll;
use wasmd::{
    Config, Engine, ExecutionBackend, Extern, Func, FunctionType, Linker, NumberType,
    RuntimeConfig, Trap, Value, ValueType,
};

const I32: ValueType = ValueType::Number(NumberType::I32);

#[test]
fn component_async_callbacks_execute_native_sites_and_return_the_store() {
    let e = engine(ExecutionBackend::Cranelift, 100);
    let bytes =
        wasmd_text::encode(include_str!("../../../examples/component/async-task.wat")).unwrap();
    let component = e.compile_component(bytes).unwrap();
    assert!(component.backend_coverage().hybrid_functions() > 0);
    let mut store = e.new_store();
    store.set_fuel(1000);
    let instance = e
        .instantiate_component(&component, &wasmd::ComponentLinker::new(), &mut store)
        .unwrap();
    let executor = wasmd::AsyncExecutor::default();
    for (name, expected) in [("run", 42), ("run", 42), ("stackful", 43)] {
        let before = store.fuel().unwrap();
        let (returned, result) = instance
            .invoke_async(&executor, store, name, vec![])
            .unwrap()
            .wait()
            .into_parts();
        store = returned;
        assert_eq!(result.unwrap(), Some(wasmd::CanonicalValue::U32(expected)));
        assert!(store.fuel().unwrap() < before);
    }
}

fn engine(backend: ExecutionBackend, max_stack: usize) -> Engine {
    Engine::new(
        &Config::new()
            .with_execution_backend(backend)
            .with_runtime_config(RuntimeConfig {
                max_value_stack: max_stack,
                ..RuntimeConfig::default()
            }),
    )
}

const STATEFUL: &str = r#"(module
    (type $unary (func (param i32) (result i32)))
    (import "host" "observe" (func $observe (type $unary)))
    (memory (export "memory") 1 2)
    (global $g (export "g") (mut i32) (i32.const 0))
    (table (export "table") 1 funcref)
    (elem (i32.const 0) $double)
    (func $double (type $unary) local.get 0 i32.const 2 i32.mul)
    (func (export "run") (param i32) (result i32)
        local.get 0 i32.const 3 i32.add global.set $g
        i32.const 0 global.get $g i32.store
        global.get $g call $observe i32.const 0 call_indirect (type $unary)
        i32.const 1 i32.sub global.set $g
        i32.const 1 memory.grow drop
        i32.const 65536 global.get $g i32.store
        i32.const 65536 i32.load))"#;

#[test]
fn every_fuel_boundary_preserves_calls_memory_tables_globals_and_effect_order() {
    let engines = [
        engine(ExecutionBackend::Interpreter, 100),
        engine(ExecutionBackend::Cranelift, 100),
    ];
    let modules: Vec<_> = engines
        .iter()
        .map(|engine| engine.compile_text(STATEFUL).unwrap())
        .collect();
    let coverage = modules[1].backend_coverage();
    assert_eq!(
        (
            coverage.native_functions(),
            coverage.hybrid_functions(),
            coverage.interpreted_functions()
        ),
        (1, 1, 0)
    );
    assert_eq!(coverage.native_instruction_sites(), 3);
    for fuel in 0..50 {
        let mut outcomes = Vec::new();
        for (engine, module) in engines.iter().zip(&modules) {
            let observations = Arc::new(Mutex::new(Vec::new()));
            let seen = observations.clone();
            let mut linker = Linker::new();
            linker.define(
                "host",
                "observe",
                Extern::Function(Func::host_with_caller(
                    FunctionType {
                        parameters: vec![I32],
                        results: vec![I32],
                    },
                    move |caller, args| {
                        let mut bytes = [0; 4];
                        caller.memory(0).unwrap().read(0, &mut bytes)?;
                        seen.lock().unwrap().push(u32::from_le_bytes(bytes));
                        Ok(args.to_vec())
                    },
                )),
            );
            let mut store = engine.new_store();
            let instance = engine.instantiate(module, &linker, &mut store).unwrap();
            store.set_fuel(fuel);
            let result = instance.invoke(&mut store, "run", &[Value::I32(19)]);
            let Some(Extern::Global(global)) = instance.export("g") else {
                panic!("global");
            };
            let Some(Extern::Memory(memory)) = instance.export("memory") else {
                panic!("memory");
            };
            let mut first = [0; 4];
            let mut second = [0; 4];
            memory.read(0, &mut first).unwrap();
            let grown = memory.read(65536, &mut second);
            if fuel == 49 {
                assert_eq!(result, Ok(vec![Value::I32(43)]));
            }
            outcomes.push((
                result,
                store.fuel(),
                global.get().unwrap(),
                first,
                second,
                grown,
                observations.lock().unwrap().clone(),
            ));
        }
        assert_eq!(outcomes[0], outcomes[1], "fuel boundary {fuel}");
    }
}

#[test]
fn native_paths_preserve_value_stack_limits_and_trap_priority() {
    for source in [
        r#"(module (func (export "run") (param i32 i32) (result i32) local.get 0 local.get 1 i32.add))"#,
        r#"(module (func (export "run") (param i32 i32) (result i32) (local i32)
            local.get 0 local.get 1 i32.mul local.set 2 local.get 2))"#,
    ] {
        for limit in 0..5 {
            let engines = [
                engine(ExecutionBackend::Interpreter, limit),
                engine(ExecutionBackend::Cranelift, limit),
            ];
            let modules: Vec<_> = engines
                .iter()
                .map(|e| e.compile_text(source).unwrap())
                .collect();
            for fuel in 0..12 {
                let results: Vec<_> = engines
                    .iter()
                    .zip(&modules)
                    .map(|(e, m)| {
                        let mut store = e.new_store();
                        let instance = e.instantiate(m, &Linker::new(), &mut store).unwrap();
                        store.set_fuel(fuel);
                        let result =
                            instance.invoke(&mut store, "run", &[Value::I32(20), Value::I32(22)]);
                        (result, store.fuel())
                    })
                    .collect();
                assert_eq!(results[0], results[1], "stack {limit}, fuel {fuel}");
            }
        }
    }
}

#[test]
fn traps_after_native_arithmetic_keep_the_interpreter_diagnostic_and_fuel() {
    for (body, trap) in [
        ("i32.const 0 i32.div_s", Trap::IntegerDivisionByZero),
        ("drop unreachable", Trap::Unreachable),
        ("i32.load", Trap::MemoryOutOfBounds),
        ("call_indirect (type $void)", Trap::TableOutOfBounds),
    ] {
        let source = format!(
            r#"(module (type $void (func (result i32))) (memory 1)
            (table 1 funcref) (func (export "run") (result i32)
                i32.const 65535 i32.const 2 i32.add {body}))"#
        );
        let mut results = Vec::new();
        for backend in [ExecutionBackend::Interpreter, ExecutionBackend::Cranelift] {
            let e = engine(backend, 100);
            let m = e.compile_text(&source).unwrap();
            let mut store = e.new_store();
            let instance = e.instantiate(&m, &Linker::new(), &mut store).unwrap();
            store.set_fuel(50);
            let result = instance.invoke(&mut store, "run", &[]);
            assert_eq!(result, Err(trap.clone()));
            results.push((result, store.fuel()));
        }
        assert_eq!(results[0], results[1]);
    }
}

#[test]
fn suspended_native_frame_keeps_gc_roots_and_resumes_without_replaying_import() {
    let e = engine(ExecutionBackend::Cranelift, 100);
    let m = e
        .compile_text(
            r#"(module
        (type $box (struct (field i32)))
        (import "host" "wait" (func $wait))
        (func (export "run") (result i32) (local $root (ref null $box))
            i32.const 19 i32.const 2 i32.mul struct.new $box local.set $root
            call $wait local.get $root struct.get $box 0 i32.const 4 i32.add))"#,
        )
        .unwrap();
    assert_eq!(m.backend_coverage().hybrid_functions(), 1);
    let starts = Arc::new(Mutex::new(0));
    let seen = starts.clone();
    let mut linker = Linker::new();
    linker.define(
        "host",
        "wait",
        Extern::Function(Func::host_resumable(
            FunctionType {
                parameters: vec![],
                results: vec![],
            },
            move |_| {
                *seen.lock().unwrap() += 1;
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
    store.set_fuel(50);
    let instance = e.instantiate(&m, &linker, &mut store).unwrap();
    let mut call =
        wasmd_runtime::CoreContinuation::new(instance.function(1).unwrap(), vec![]).unwrap();
    assert!(call.resume(&mut store).is_pending());
    assert_eq!(store.collect_gc(), 1);
    assert_eq!(
        call.resume(&mut store),
        Poll::Ready(Ok(vec![Value::I32(42)]))
    );
    assert_eq!(*starts.lock().unwrap(), 1);
    assert_eq!(store.collect_gc(), 0);

    let mut call =
        wasmd_runtime::CoreContinuation::new(instance.function(1).unwrap(), vec![]).unwrap();
    assert!(call.resume(&mut store).is_pending());
    store.cancellation_handle().cancel();
    assert_eq!(call.resume(&mut store), Poll::Ready(Err(Trap::Cancelled)));
    assert_eq!(store.collect_gc(), 0);
}

#[test]
fn host_interrupt_and_panic_stop_before_the_next_native_instruction() {
    for mode in 0..3 {
        let e = engine(ExecutionBackend::Cranelift, 100);
        let m = e
            .compile_text(
                r#"(module (import "host" "stop" (func $stop))
            (func (export "run") (result i32)
                i32.const 20 i32.const 2 i32.mul call $stop i32.const 2 i32.add))"#,
            )
            .unwrap();
        let mut linker = Linker::new();
        linker.define(
            "host",
            "stop",
            Extern::Function(Func::host_with_store(
                FunctionType {
                    parameters: vec![],
                    results: vec![],
                },
                move |store, _| {
                    match mode {
                        0 => store.cancellation_handle().cancel(),
                        1 => {
                            store.set_epoch_deadline(1);
                            let _ = store.epoch_handle().increment();
                        }
                        _ => panic!("host failure"),
                    }
                    Ok(vec![])
                },
            )),
        );
        let mut store = e.new_store();
        let instance = e.instantiate(&m, &linker, &mut store).unwrap();
        let result = instance.invoke(&mut store, "run", &[]);
        match mode {
            0 => assert_eq!(result, Err(Trap::Cancelled)),
            1 => assert_eq!(result, Err(Trap::EpochDeadlineReached)),
            _ => {
                assert!(matches!(result, Err(Trap::Host(message)) if message.contains("panicked")));
            }
        }
    }
}

#[test]
fn nested_components_use_prepared_native_core_and_round_trip_cache() {
    let e = engine(ExecutionBackend::Cranelift, 100);
    let bytes = wasmd_text::encode(
        r#"(component
        (component $child
            (core module $m
                (global $g (mut i32) (i32.const 40))
                (func (export "run") (result i32) global.get $g i32.const 2 i32.add))
            (core instance $i (instantiate $m))
            (func (export "run") (result u32) (canon lift (core func $i "run"))))
        (instance $child-instance (instantiate $child))
        (alias export $child-instance "run" (func $run))
        (export "run" (func $run)))"#,
    )
    .unwrap();
    // Exercise the direct constructor as well as Engine's public entry point.
    let component = wasmd::Component::new(&e, bytes).unwrap();
    assert_eq!(component.backend_coverage().hybrid_functions(), 1);
    let restored = e.deserialize_component(&component.serialize()).unwrap();
    assert_eq!(restored.backend_coverage(), component.backend_coverage());
    let mut store = e.new_store();
    let instance = e
        .instantiate_component(&restored, &wasmd::ComponentLinker::new(), &mut store)
        .unwrap();
    assert_eq!(
        instance.invoke(&mut store, "run", &[]).unwrap(),
        Some(wasmd::CanonicalValue::U32(42))
    );
    assert!(
        Engine::default()
            .deserialize_component(&component.serialize())
            .is_err()
    );
}

#[test]
fn mixed_integer_native_sites_match_bit_patterns_and_fuel() {
    let source = r#"(module (func (export "run") (param i32 i32 i64 i64) (result i32 i64)
        local.get 0 local.get 1 i32.add local.get 0 i32.sub local.get 1 i32.mul
        local.get 2 local.get 3 i64.add local.get 2 i64.sub local.get 3 i64.mul))"#;
    let engines = [
        engine(ExecutionBackend::Interpreter, 100),
        engine(ExecutionBackend::Cranelift, 100),
    ];
    let modules: Vec<_> = engines
        .iter()
        .map(|e| e.compile_text(source).unwrap())
        .collect();
    assert_eq!(modules[1].backend_coverage().hybrid_functions(), 1);
    assert_eq!(modules[1].backend_coverage().native_instruction_sites(), 6);
    let mut stores: Vec<_> = engines.iter().map(Engine::new_store).collect();
    let instances: Vec<_> = engines
        .iter()
        .zip(&modules)
        .zip(&mut stores)
        .map(|((e, m), s)| e.instantiate(m, &Linker::new(), s).unwrap())
        .collect();
    let mut state = u64::MAX;
    for _ in 0..256 {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        let bytes = state.to_le_bytes();
        let low = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
        let args = [
            Value::I32(low),
            Value::I32(!low),
            Value::I64(state),
            Value::I64(!state),
        ];
        let results: Vec<_> = instances
            .iter()
            .zip(&mut stores)
            .map(|(instance, store)| {
                store.set_fuel(100);
                let result = instance.invoke(store, "run", &args);
                (result, store.fuel())
            })
            .collect();
        assert_eq!(results[0], results[1]);
        assert_eq!(
            results[1].0,
            Ok(vec![
                Value::I32((!low).wrapping_mul(!low)),
                Value::I64((!state).wrapping_mul(!state))
            ])
        );
    }
}

#[test]
fn loop_tail_calls_and_exception_handlers_cross_native_sites() {
    let source = r#"(module
        (tag $tag (param i32))
        (func $tail (param i32) (result i32)
            local.get 0 i32.eqz if (result i32) i32.const 42
            else local.get 0 i32.const 1 i32.sub return_call $tail end)
        (func (export "run") (result i32) (local i32)
            i32.const 10 local.set 0
            loop $again
                local.get 0 i32.const 1 i32.sub local.tee 0 br_if $again
            end
            block $caught (result i32)
                try_table (result i32) (catch $tag $caught)
                    i32.const 200 call $tail i32.const 1 i32.add throw $tag
                end
            end i32.const 1 i32.sub))"#;
    let mut outcomes = Vec::new();
    for backend in [ExecutionBackend::Interpreter, ExecutionBackend::Cranelift] {
        let e = Engine::new(
            &Config::new()
                .with_execution_backend(backend)
                .with_runtime_config(RuntimeConfig {
                    max_call_depth: 2,
                    ..RuntimeConfig::default()
                }),
        );
        let m = e.compile_text(source).unwrap();
        let mut store = e.new_store();
        store.set_fuel(5000);
        let instance = e.instantiate(&m, &Linker::new(), &mut store).unwrap();
        let result = instance.invoke(&mut store, "run", &[]);
        assert_eq!(result, Ok(vec![Value::I32(42)]));
        outcomes.push((result, store.fuel()));
    }
    assert_eq!(outcomes[0], outcomes[1]);
}

#[test]
fn canonical_host_lowering_returns_to_native_arithmetic() {
    let e = engine(ExecutionBackend::Cranelift, 100);
    let bytes = wasmd_text::encode(
        r#"(component
        (import "increment" (func $increment (param "value" u32) (result u32)))
        (core func $host (canon lower (func $increment)))
        (core module $m
            (import "" "host" (func $host (param i32) (result i32)))
            (func (export "run") (result i32)
                i32.const 19 i32.const 2 i32.mul call $host i32.const 3 i32.add))
        (core instance $i (instantiate $m (with "" (instance (export "host" (func $host))))))
        (func (export "run") (result u32) (canon lift (core func $i "run"))))"#,
    )
    .unwrap();
    let component = e.compile_component(bytes).unwrap();
    assert_eq!(component.backend_coverage().hybrid_functions(), 1);
    let mut linker = wasmd::ComponentLinker::new();
    linker.define_func("increment", |_store, args| {
        let [wasmd::CanonicalValue::U32(value)] = args else {
            panic!("arguments");
        };
        Ok(Some(wasmd::CanonicalValue::U32(value + 1)))
    });
    let mut store = e.new_store();
    let instance = e
        .instantiate_component(&component, &linker, &mut store)
        .unwrap();
    assert_eq!(
        instance.invoke(&mut store, "run", &[]).unwrap(),
        Some(wasmd::CanonicalValue::U32(42))
    );
}
