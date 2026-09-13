//! Core pre-instantiation retains bindings, not executed guest state.
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use wasmd::{
    Config, Engine, ErrorKind, Extern, FunctionType, Linker, NumberType, RuntimeConfig, Value,
    ValueType,
};

const I32: ValueType = ValueType::Number(NumberType::I32);

#[test]
fn plan_does_not_run_start_and_freezes_bindings_but_not_host_state() {
    let engine = Engine::default();
    let module = engine
        .compile_text(
            r#"(module
        (import "h" "start" (func $start))
        (import "h" "answer" (func $answer (result i32)))
        (start $start) (export "answer" (func $answer)))"#,
        )
        .unwrap();
    let starts = Arc::new(AtomicUsize::new(0));
    let observed = starts.clone();
    let mut linker = Linker::new();
    linker.define_host_function(
        "h",
        "start",
        FunctionType {
            parameters: vec![],
            results: vec![],
        },
        move |_| {
            observed.fetch_add(1, Ordering::SeqCst);
            Ok(vec![])
        },
    );
    linker.define_host_function(
        "h",
        "answer",
        FunctionType {
            parameters: vec![],
            results: vec![I32],
        },
        |_| Ok(vec![Value::I32(42)]),
    );
    let plan = engine.preinstantiate(&module, &linker).unwrap();
    assert_eq!(starts.load(Ordering::SeqCst), 0);
    linker.define_host_function(
        "h",
        "answer",
        FunctionType {
            parameters: vec![],
            results: vec![I32],
        },
        |_| Ok(vec![Value::I32(99)]),
    );
    let mut store = engine.new_store();
    let direct = engine.instantiate(&module, &linker, &mut store).unwrap();
    assert_eq!(
        direct.invoke(&mut store, "answer", &[]).unwrap(),
        vec![Value::I32(99)]
    );
    drop(linker);
    drop(module);
    drop(engine);
    for expected in 2..=4 {
        let instance = plan.instantiate(&mut store).unwrap();
        assert_eq!(
            instance.invoke(&mut store, "answer", &[]).unwrap(),
            vec![Value::I32(42)]
        );
        assert_eq!(starts.load(Ordering::SeqCst), expected);
    }
}

const STATE: &str = r#"(module
    (memory (export "memory") 1 2)
    (global $g (export "g") (mut i32) (i32.const 10))
    (table (export "table") 1 funcref)
    (func $answer (result i32) global.get $g)
    (elem (i32.const 0) $answer)
    (data (i32.const 0) "init")
    (data $passive "fresh")
    (func (export "write") (param i32)
        local.get 0 global.set $g i32.const 0 local.get 0 i32.store)
    (func (export "read") (result i32) i32.const 0 call_indirect (result i32))
    (func (export "copy") i32.const 8 i32.const 0 i32.const 5 memory.init $passive data.drop $passive))"#;

#[test]
fn fresh_defined_memory_globals_tables_and_passive_segments_are_isolated() {
    let engine = Engine::default();
    let module = engine.compile_text(STATE).unwrap();
    let plan = engine.preinstantiate(&module, &Linker::new()).unwrap();
    let mut store = engine.new_store();
    let first = plan.instantiate(&mut store).unwrap();
    first
        .invoke(&mut store, "write", &[Value::I32(77)])
        .unwrap();
    first.invoke(&mut store, "copy", &[]).unwrap();
    assert!(first.invoke(&mut store, "copy", &[]).is_err());
    let second = plan.instantiate(&mut store).unwrap();
    assert_eq!(
        first.invoke(&mut store, "read", &[]).unwrap(),
        vec![Value::I32(77)]
    );
    assert_eq!(
        second.invoke(&mut store, "read", &[]).unwrap(),
        vec![Value::I32(10)]
    );
    let Some(Extern::Memory(a)) = first.export("memory") else {
        panic!("memory");
    };
    let Some(Extern::Memory(b)) = second.export("memory") else {
        panic!("memory");
    };
    assert!(!a.same(&b));
    let mut bytes = [0; 4];
    b.read(0, &mut bytes).unwrap();
    assert_eq!(&bytes, b"init");
    second.invoke(&mut store, "copy", &[]).unwrap();
    let mut bytes = [0; 5];
    b.read(8, &mut bytes).unwrap();
    assert_eq!(&bytes, b"fresh");
}

#[test]
fn import_errors_are_early_and_match_direct_instantiation() {
    let engine = Engine::default();
    let module = engine
        .compile_text("(module (import \"h\" \"f\" (func (param i32))))")
        .unwrap();
    let mut linker = Linker::new();
    for wrong_type in [false, true] {
        if wrong_type {
            linker.define_host_function(
                "h",
                "f",
                FunctionType {
                    parameters: vec![],
                    results: vec![],
                },
                |_| Ok(vec![]),
            );
        }
        let early = engine.preinstantiate(&module, &linker).unwrap_err();
        let direct = engine
            .instantiate(&module, &linker, &mut engine.new_store())
            .unwrap_err();
        assert_eq!(early.kind(), ErrorKind::Instantiation);
        assert_eq!(early, direct);
    }
}

#[test]
fn retained_function_providers_survive_linker_plan_and_source_instance_drops() {
    let engine = Engine::default();
    let mut store = engine.new_store();
    let provider = engine
        .compile_text("(module (func (export \"answer\") (result i32) i32.const 42))")
        .unwrap();
    let provider = engine
        .instantiate(&provider, &Linker::new(), &mut store)
        .unwrap();
    let mut linker = Linker::new();
    linker.define("h", "f", provider.export("answer").unwrap());
    let module = engine.compile_text("(module (import \"h\" \"f\" (func $f (result i32))) (func (export \"run\") (result i32) call $f))").unwrap();
    let plan = engine.preinstantiate(&module, &linker).unwrap();
    drop(provider);
    drop(linker);
    let instance = plan.instantiate(&mut store).unwrap();
    drop(plan);
    assert_eq!(
        instance.invoke(&mut store, "run", &[]).unwrap(),
        vec![Value::I32(42)]
    );
}

#[test]
fn policy_start_fuel_and_failure_effects_match_each_instantiation_attempt() {
    let engine = Engine::default();
    let module = engine
        .compile_text(
            r#"(module
        (import "h" "g" (global $g (mut i32)))
        (memory 1) (func $start global.get $g i32.const 1 i32.add global.set $g unreachable)
        (start $start))"#,
        )
        .unwrap();
    for fuel in 0..10 {
        let mut outcomes = Vec::new();
        for prelinked in [false, true] {
            let mut linker = Linker::new();
            // A provider supplies a mutable global using the ordinary validated path.
            let provider = engine
                .compile_text("(module (global (export \"g\") (mut i32) (i32.const 0)))")
                .unwrap();
            let mut store = engine.new_store();
            let provider = engine.instantiate(&provider, &linker, &mut store).unwrap();
            let external = provider.export("g").unwrap();
            let Extern::Global(global) = external.clone() else {
                panic!("global");
            };
            linker.define("h", "g", external);
            let plan = engine.preinstantiate(&module, &linker).unwrap();
            store.set_fuel(fuel);
            let error = if prelinked {
                plan.instantiate(&mut store).unwrap_err().to_string()
            } else {
                engine
                    .instantiate(&module, &linker, &mut store)
                    .unwrap_err()
                    .to_string()
            };
            outcomes.push((error, store.fuel(), global.get().unwrap()));
            // A trapping start does not poison the reusable plan or roll back imported effects.
            store.set_fuel(100);
            assert!(plan.instantiate(&mut store).is_err());
        }
        assert_eq!(outcomes[0], outcomes[1], "fuel={fuel}");
    }
    let standalone = engine.compile_text("(module (memory 1))").unwrap();
    let plan = engine.preinstantiate(&standalone, &Linker::new()).unwrap();
    let limited = Engine::new(&Config::new().with_runtime_config(RuntimeConfig {
        max_memory_pages: 0,
        ..RuntimeConfig::default()
    }));
    assert!(plan.instantiate(&mut limited.new_store()).is_err());
    assert!(plan.instantiate(&mut engine.new_store()).is_ok());
}

#[test]
fn cloned_plans_can_instantiate_concurrently_with_independent_defined_state() {
    let engine = Engine::default();
    let module = engine.compile_text(STATE).unwrap();
    let plan = engine.preinstantiate(&module, &Linker::new()).unwrap();
    let threads: Vec<_> = (0..8)
        .map(|value| {
            let plan = plan.clone();
            std::thread::spawn(move || {
                let mut store = wasmd::Store::default();
                let instance = plan.instantiate(&mut store).unwrap();
                instance
                    .invoke(&mut store, "write", &[Value::I32(value)])
                    .unwrap();
                assert_eq!(
                    instance.invoke(&mut store, "read", &[]).unwrap(),
                    vec![Value::I32(value)]
                );
            })
        })
        .collect();
    for thread in threads {
        thread.join().unwrap();
    }
}

#[cfg(feature = "cranelift")]
#[test]
fn prelinked_instantiation_retains_native_backend_after_engine_and_module_drop() {
    let engine =
        Engine::new(&Config::new().with_execution_backend(wasmd::ExecutionBackend::Cranelift));
    let module = engine.compile_text("(module (func (export \"add\") (param i32 i32) (result i32) local.get 0 local.get 1 i32.add))").unwrap();
    assert_eq!(module.backend_coverage().native_functions(), 1);
    let plan = engine.preinstantiate(&module, &Linker::new()).unwrap();
    let mut store = engine.new_store();
    drop(module);
    drop(engine);
    let instance = plan.instantiate(&mut store).unwrap();
    drop(plan);
    for fuel in 0..6 {
        store.set_fuel(fuel);
        let result = instance.invoke(&mut store, "add", &[Value::I32(19), Value::I32(23)]);
        if fuel < 4 {
            assert_eq!(result, Err(wasmd::Trap::OutOfFuel));
        } else {
            assert_eq!(result.unwrap(), vec![Value::I32(42)]);
        }
        assert_eq!(store.fuel(), Some(fuel.saturating_sub(4)));
    }
}
