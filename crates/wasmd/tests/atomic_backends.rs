//! M21.4: deterministic backend differential gates, not native-atomic lowering.
#![cfg(feature = "cranelift")]

use std::num::NonZeroU64;
use std::sync::{Arc, Barrier};
use std::task::Poll;
use wasmd::{
    Config, Engine, ExecutionBackend, Extern, Func, FunctionType, Instance, Linker, Memory, Module,
    RuntimeConfig, Store, Trap, Value, WasmFeatures,
};
use wasmd_runtime::CoreContinuation;

fn engine(backend: ExecutionBackend, stack: usize, depth: u32) -> Engine {
    Engine::new(
        &Config::new()
            .with_execution_backend(backend)
            .with_wasm_features(WasmFeatures::ALL)
            .with_runtime_config(RuntimeConfig {
                max_value_stack: stack,
                max_call_depth: depth,
                ..RuntimeConfig::default()
            }),
    )
}

fn engines() -> [Engine; 2] {
    [
        engine(ExecutionBackend::Interpreter, 64, 32),
        engine(ExecutionBackend::Cranelift, 64, 32),
    ]
}

fn memory(instance: &Instance) -> Memory {
    let Some(Extern::Memory(memory)) = instance.export("memory") else {
        panic!("memory")
    };
    memory
}

fn integer(wide: bool, bits: u64) -> Value {
    if wide {
        Value::I64(bits)
    } else {
        Value::I32(u32::try_from(bits & u64::from(u32::MAX)).unwrap())
    }
}

#[derive(Debug, PartialEq)]
struct Outcome {
    result: Result<Vec<Value>, Trap>,
    fuel: Option<u64>,
    yields: u64,
    bytes: [u8; 24],
}

fn observe(store: &Store, memory: &Memory, result: Result<Vec<Value>, Trap>) -> Outcome {
    let mut bytes = [0; 24];
    memory.read(0, &mut bytes).unwrap();
    Outcome {
        result,
        fuel: store.fuel(),
        yields: store.cooperative_yield_count(),
        bytes,
    }
}

fn next(seed: &mut u64) -> u64 {
    *seed ^= *seed << 13;
    *seed ^= *seed >> 7;
    *seed ^= *seed << 17;
    *seed
}

// Independent textual table, intentionally not derived from AtomicOpcode metadata.
const SHAPES: [(&str, &str); 7] = [
    ("i32", ""),
    ("i64", ""),
    ("i32", "8"),
    ("i32", "16"),
    ("i64", "8"),
    ("i64", "16"),
    ("i64", "32"),
];

#[test]
fn all_atomic_opcodes_match_at_every_fuel_boundary_with_native_call_bridges() {
    let engines = engines();
    let mut seed = 0x2104_2026;
    for address64 in [false, true] {
        for shared in [false, true] {
            let address = if address64 { "i64" } else { "i32" };
            let memory64 = if address64 { "i64" } else { "" };
            let shared = if shared { "shared" } else { "" };
            for (ty, packed) in SHAPES {
                for op in [
                    "load", "store", "add", "sub", "and", "or", "xor", "xchg", "cmpxchg",
                ] {
                    let suffix = if packed.is_empty() || op == "store" {
                        ""
                    } else {
                        "_u"
                    };
                    let name = if op == "load" || op == "store" {
                        format!("{ty}.atomic.{op}{packed}{suffix}")
                    } else {
                        format!("{ty}.atomic.rmw{packed}.{op}{suffix}")
                    };
                    let operands = match op {
                        "load" => "",
                        "cmpxchg" => "local.get 2 local.get 1",
                        _ => "local.get 1",
                    };
                    let store_result = if op == "store" {
                        format!("{ty}.const 0")
                    } else {
                        String::new()
                    };
                    let source = format!(
                        r#"(module (memory (export "memory") {memory64} 1 2 {shared})
                (func $id (param {ty}) (result {ty}) local.get 0 {ty}.const 0 {ty}.add)
                (func (export "run") (param {address} {ty} {ty}) (result {ty})
                    atomic.fence local.get 0 {address}.const 0 {address}.add {operands}
                    {name} offset=8 {store_result} call $id atomic.fence))"#
                    );
                    let plain = engines[0].compile_text(&source).unwrap();
                    let jit = engines[1].compile(plain.bytes()).unwrap();
                    assert_eq!(jit.backend_coverage().native_functions(), 1);
                    assert_eq!(jit.backend_coverage().hybrid_functions(), 1);
                    assert_eq!(jit.backend_coverage().runtime_atomic_sites(), 3);
                    for vector in 0..5 {
                        let initial = next(&mut seed);
                        let value = next(&mut seed);
                        let expected = if vector % 2 == 0 { initial } else { !initial };
                        let base = match vector {
                            2 => 1,
                            3 => 65536,
                            4 => u64::MAX - 7,
                            _ => 0,
                        };
                        let args = [
                            integer(address64, base),
                            integer(ty == "i64", value),
                            integer(ty == "i64", expected),
                        ];
                        for fuel in 0..=18 {
                            let mut outcomes = Vec::new();
                            for (engine, module) in engines.iter().zip([&plain, &jit]) {
                                let mut store = engine.new_store();
                                let instance = engine
                                    .instantiate(module, &Linker::new(), &mut store)
                                    .unwrap();
                                let memory = memory(&instance);
                                memory.write(0, &[0xa5; 24]).unwrap();
                                memory.write(8, &initial.to_le_bytes()).unwrap();
                                store.set_fuel(fuel);
                                store.set_cooperative_yield_interval(NonZeroU64::new(3));
                                let result = instance.invoke(&mut store, "run", &args);
                                outcomes.push(observe(&store, &memory, result));
                            }
                            assert_eq!(
                                outcomes[0], outcomes[1],
                                "{name} address64={address64} shared={shared} vector={vector} fuel={fuel}"
                            );
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn value_stack_and_call_depth_traps_preserve_identical_partial_effects() {
    let source = r#"(module (memory (export "memory") 1 1 shared)
        (func $twice (param i32) (result i32) local.get 0 i32.const 2 i32.mul)
        (func (export "run") (result i32)
            i32.const 0 i32.const 7 i32.atomic.rmw.add call $twice
            i32.const 0 i32.atomic.load i32.add atomic.fence))"#;
    for stack in [1, 2, 3, 8] {
        for depth in [1, 2, 8] {
            let engines = [
                engine(ExecutionBackend::Interpreter, stack, depth),
                engine(ExecutionBackend::Cranelift, stack, depth),
            ];
            let modules = engines
                .each_ref()
                .map(|engine| engine.compile_text(source).unwrap());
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
                        let result = instance.invoke(&mut store, "run", &[]);
                        observe(&store, &memory(&instance), result)
                    })
                    .collect();
                assert_eq!(
                    outcomes[0], outcomes[1],
                    "stack={stack} depth={depth} fuel={fuel}"
                );
            }
        }
    }
}

#[test]
fn host_cancel_epoch_and_panic_have_identical_atomic_effect_boundaries() {
    let engines = engines();
    for after in [false, true] {
        for mode in 0..3 {
            let stop_before = if after { "" } else { "call $stop" };
            let stop_after = if after { "call $stop" } else { "" };
            let source = format!(
                r#"(module (import "h" "stop" (func $stop)) (memory (export "memory") 1 1 shared)
            (func (export "run") (result i32) {stop_before}
                i32.const 0 i32.const 3 i32.const 4 i32.add i32.atomic.rmw.add {stop_after}
                i32.const 1 i32.add atomic.fence))"#
            );
            let mut outcomes = Vec::new();
            for engine in &engines {
                let module = engine.compile_text(&source).unwrap();
                let mut linker = Linker::new();
                linker.define(
                    "h",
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
                                _ => panic!("atomic boundary"),
                            }
                            Ok(vec![])
                        },
                    )),
                );
                let mut store = engine.new_store();
                let instance = engine.instantiate(&module, &linker, &mut store).unwrap();
                store.set_fuel(100);
                let result = instance.invoke(&mut store, "run", &[]);
                let outcome = observe(&store, &memory(&instance), result);
                assert_eq!(outcome.bytes[0], if after { 7 } else { 0 });
                assert!(matches!(
                    (&outcome.result, mode),
                    (Err(Trap::Cancelled), 0)
                        | (Err(Trap::EpochDeadlineReached), 1)
                        | (Err(Trap::Host(_)), 2)
                ));
                outcomes.push(outcome);
            }
            assert_eq!(outcomes[0], outcomes[1]);
        }
    }
}

fn wait_module(engine: &Engine) -> Module {
    engine.compile_text(r#"(module (import "h" "m" (memory 1 1 shared)) (export "memory" (memory 0))
        (func (export "wait") (param i32 i64) (result i32)
            i32.const 0 local.get 0 local.get 1 memory.atomic.wait32 i32.const 1 i32.add)
        (func (export "notify") (result i32) i32.const 0 i32.const 1 memory.atomic.notify i32.const 0 i32.add))"#).unwrap()
}

#[test]
fn wait_resume_traces_and_notify_side_effects_match_at_every_fuel_boundary() {
    let engines = engines();
    for fuel in 0..=9 {
        for mode in 0..5 {
            let mut traces = Vec::new();
            for engine in &engines {
                let provider = engine
                    .compile_text("(module (memory (export \"memory\") 1 1 shared))")
                    .unwrap();
                let memory = memory(
                    &engine
                        .instantiate(&provider, &Linker::new(), &mut engine.new_store())
                        .unwrap(),
                );
                let module = wait_module(engine);
                let mut linker = Linker::new();
                linker.define("h", "m", Extern::Memory(memory.clone()));
                let mut store = engine.new_store();
                let instance = engine.instantiate(&module, &linker, &mut store).unwrap();
                store.set_fuel(fuel);
                store.set_cooperative_yield_interval(NonZeroU64::new(2));
                let mut call = CoreContinuation::new(
                    instance.function(0).unwrap(),
                    vec![
                        Value::I32(u32::from(mode == 1)),
                        Value::I64(if mode == 2 { 0 } else { u64::MAX }),
                    ],
                )
                .unwrap();
                let first = call.resume(&mut store);
                let remaining = store.fuel();
                let mut polls = vec![first.clone()];
                if first.is_pending() {
                    for _ in 0..3 {
                        polls.push(call.resume(&mut store));
                    }
                    assert_eq!(store.fuel(), remaining);
                    match mode {
                        3 => store.cancellation_handle().cancel(),
                        4 => {
                            store.set_epoch_deadline(1);
                            let _ = store.epoch_handle().increment();
                        }
                        _ => {}
                    }
                }
                let notified = instance
                    .invoke(&mut engine.new_store(), "notify", &[])
                    .unwrap();
                if first.is_pending() {
                    polls.push(call.resume(&mut store));
                }
                drop(call);
                let stale = instance
                    .invoke(&mut engine.new_store(), "notify", &[])
                    .unwrap();
                assert_eq!(stale, vec![Value::I32(0)]);
                traces.push((
                    polls,
                    remaining,
                    store.fuel(),
                    store.cooperative_yield_count(),
                    notified,
                ));
            }
            assert_eq!(traces[0], traces[1], "wait fuel={fuel} mode={mode}");
        }
    }
}

#[test]
fn mixed_backend_agents_share_one_atomic_order_and_wait_queue() {
    let engines = engines();
    let provider = engines[0]
        .compile_text("(module (memory (export \"memory\") 1 1 shared))")
        .unwrap();
    let memory = memory(
        &engines[0]
            .instantiate(&provider, &Linker::new(), &mut engines[0].new_store())
            .unwrap(),
    );
    let source = r#"(module (import "h" "m" (memory 1 1 shared))
        (func (export "inc") (result i32) i32.const 8 i32.const 1 i32.atomic.rmw.add i32.const 0 i32.add)
        (func (export "cas") (param i32) (result i32) i32.const 16 i32.const 0 local.get 0 i32.atomic.rmw.cmpxchg i32.const 0 i32.add))"#;
    let mut linker = Linker::new();
    linker.define("h", "m", Extern::Memory(memory.clone()));
    let plans = engines.each_ref().map(|engine| {
        engine
            .preinstantiate(&engine.compile_text(source).unwrap(), &linker)
            .unwrap()
    });
    let barrier = Arc::new(Barrier::new(8));
    let workers: Vec<_> = (0..8)
        .map(|index| {
            let plan = plans[index % 2].clone();
            let mut store = engines[index % 2].new_store();
            let barrier = barrier.clone();
            std::thread::spawn(move || {
                let instance = plan.instantiate(&mut store).unwrap();
                barrier.wait();
                let mut tickets = Vec::new();
                for _ in 0..250 {
                    let values = instance.invoke(&mut store, "inc", &[]).unwrap();
                    let [Value::I32(ticket)] = values.as_slice() else {
                        panic!("ticket")
                    };
                    tickets.push(*ticket);
                }
                let won = instance
                    .invoke(
                        &mut store,
                        "cas",
                        &[Value::I32(u32::try_from(index + 1).unwrap())],
                    )
                    .unwrap()
                    == vec![Value::I32(0)];
                (tickets, won)
            })
        })
        .collect();
    let mut tickets = Vec::new();
    let mut winners = 0;
    for worker in workers {
        let (values, won) = worker.join().unwrap();
        tickets.extend(values);
        winners += u32::from(won);
    }
    tickets.sort_unstable();
    assert_eq!(tickets, (0..2000).collect::<Vec<_>>());
    assert_eq!(winners, 1);
    // Both cross-backend notification directions, without comparing OS schedule order.
    for direction in 0..2 {
        let waiter = &engines[direction];
        let notifier = &engines[1 - direction];
        let mut store = waiter.new_store();
        let instance = waiter
            .instantiate(&wait_module(waiter), &linker, &mut store)
            .unwrap();
        let mut call = CoreContinuation::new(
            instance.function(0).unwrap(),
            vec![Value::I32(0), Value::I64(u64::MAX)],
        )
        .unwrap();
        assert!(call.resume(&mut store).is_pending());
        let mut other_store = notifier.new_store();
        let other = notifier
            .instantiate(&wait_module(notifier), &linker, &mut other_store)
            .unwrap();
        assert_eq!(
            other.invoke(&mut other_store, "notify", &[]),
            Ok(vec![Value::I32(1)])
        );
        assert_eq!(
            call.resume(&mut store),
            Poll::Ready(Ok(vec![Value::I32(1)]))
        );
    }
}

#[test]
fn runtime_atomic_coverage_is_static_nested_and_portable_cache_preserved() {
    for engine in engines() {
        let module = engine
            .compile_text(
                r"(module (memory 1 1 shared)
            (func block atomic.fence end i32.const 0 i32.atomic.load drop)
            (func (result i32) i32.const 0 i32.const 0 i64.const 0 memory.atomic.wait32)
            (func (result i32) i32.const 0 i32.const 0 memory.atomic.notify))",
            )
            .unwrap();
        assert_eq!(module.backend_coverage().runtime_atomic_sites(), 4);
        assert_eq!(module.backend_coverage().native_functions(), 0);
        assert_eq!(module.backend_coverage().hybrid_functions(), 0);
        assert_eq!(
            engine
                .deserialize(&module.serialize())
                .unwrap()
                .backend_coverage(),
            module.backend_coverage()
        );
        let bytes = wasmd_text::encode("(component (core module (func atomic.fence)) (component (core module (func atomic.fence))))").unwrap();
        let component = engine.compile_component(&bytes).unwrap();
        assert_eq!(component.backend_coverage().runtime_atomic_sites(), 2);
    }
}

#[test]
fn notify_fuel_boundary_controls_wakeup_even_when_the_notifier_later_traps() {
    for fuel in 0..=8 {
        let mut outcomes = Vec::new();
        for engine in engines() {
            let provider = engine
                .compile_text("(module (memory (export \"memory\") 1 1 shared))")
                .unwrap();
            let memory = memory(
                &engine
                    .instantiate(&provider, &Linker::new(), &mut engine.new_store())
                    .unwrap(),
            );
            let mut linker = Linker::new();
            linker.define("h", "m", Extern::Memory(memory));
            let module = wait_module(&engine);
            let mut waiting_store = engine.new_store();
            let waiting = engine
                .instantiate(&module, &linker, &mut waiting_store)
                .unwrap();
            let mut call = CoreContinuation::new(
                waiting.function(0).unwrap(),
                vec![Value::I32(0), Value::I64(u64::MAX)],
            )
            .unwrap();
            assert!(call.resume(&mut waiting_store).is_pending());
            let mut store = engine.new_store();
            let notifying = engine.instantiate(&module, &linker, &mut store).unwrap();
            store.set_fuel(fuel);
            let result = notifying.invoke(&mut store, "notify", &[]);
            let resumed = call.resume(&mut waiting_store);
            assert_eq!(resumed.is_ready(), fuel >= 4);
            drop(call);
            outcomes.push((result, resumed, store.fuel()));
        }
        assert_eq!(outcomes[0], outcomes[1], "notify fuel={fuel}");
    }
}

#[test]
fn mixed_backend_store_buffering_never_observes_both_old_values() {
    const ROUNDS: usize = 500;
    let engines = engines();
    let provider = engines[0]
        .compile_text("(module (memory (export \"memory\") 1 1 shared))")
        .unwrap();
    let memories = [0, 1].map(|_| {
        memory(
            &engines[0]
                .instantiate(&provider, &Linker::new(), &mut engines[0].new_store())
                .unwrap(),
        )
    });
    let barrier = Arc::new(Barrier::new(3));
    let (tx, rx) = std::sync::mpsc::channel();
    let workers: Vec<_> = engines.iter().enumerate().map(|(index, engine)| {
        let module = engine.compile_text(r#"(module (import "h" "a" (memory 1 1 shared)) (import "h" "b" (memory 1 1 shared))
            (func (export "run") (result i32) i32.const 0 i32.const 1 i32.atomic.store 0
                atomic.fence i32.const 0 i32.atomic.load 1 i32.const 0 i32.add))"#).unwrap();
        let mut linker = Linker::new();
        linker.define("h", "a", Extern::Memory(memories[index].clone()));
        linker.define("h", "b", Extern::Memory(memories[1 - index].clone()));
        let mut store = engine.new_store();
        let instance = engine.instantiate(&module, &linker, &mut store).unwrap();
        let barrier = barrier.clone();
        let tx = tx.clone();
        std::thread::spawn(move || {
            for _ in 0..ROUNDS {
                barrier.wait();
                let result = instance.invoke(&mut store, "run", &[]);
                // Send before assertions so the parent can always finish this barrier round.
                tx.send(result).unwrap();
                barrier.wait();
            }
        })
    }).collect();
    let mut observations = Vec::new();
    for _ in 0..ROUNDS {
        for memory in &memories {
            memory.write(0, &[0; 4]).unwrap();
        }
        barrier.wait();
        let values = [rx.recv().unwrap(), rx.recv().unwrap()];
        barrier.wait();
        observations.push(values);
    }
    for worker in workers {
        worker.join().unwrap();
    }
    for pair in observations {
        assert!(pair.iter().all(|result| matches!(result, Ok(values) if values == &[Value::I32(0)] || values == &[Value::I32(1)])));
        assert!(pair.iter().any(|result| result == &Ok(vec![Value::I32(1)])));
    }
}
