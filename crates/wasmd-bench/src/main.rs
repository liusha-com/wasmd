//! Reproducible JSON microbenchmarks for `Wasmd` release builds.

#![forbid(unsafe_code)]

use serde::Serialize;
use std::{fmt::Write as _, hint::black_box, time::Instant};
use wasmd::{AsyncConfig, AsyncExecutor, Engine, Linker, Store, Value};

const SOURCE: &str = r#"(module
  (func (export "add") (param i32 i32) (result i32)
    local.get 0 local.get 1 i32.add))"#;

#[derive(Debug, Serialize)]
struct BenchmarkReport {
    preinstantiation: PreinstantiationReport,
    version: &'static str,
    compile_iterations: u64,
    instantiate_iterations: u64,
    invoke_iterations: u64,
    async_dispatch_iterations: u64,
    wat_compile_ns_per_op: u128,
    wasm_compile_ns_per_op: u128,
    cache_load_ns_per_op: u128,
    instantiate_ns_per_op: u128,
    invoke_ns_per_op: u128,
    invoke_per_second: u128,
    async_dispatch_ns_per_op: u128,
    async_dispatch_per_second: u128,
    interpreter_instructions_per_call: u64,
    interpreter_ns_per_instruction: u128,
    interpreter_instructions_per_second: u128,
}

fn main() {
    let compile_iterations = argument(1, 50);
    let instantiate_iterations = argument(2, 2_000);
    let invoke_iterations = argument(3, 200_000);
    let async_dispatch_iterations = argument(4, 20_000);
    let interpreter_iterations = argument(5, 20_000);
    let engine = Engine::default();
    let module = engine
        .compile_text(SOURCE)
        .expect("benchmark module compiles");
    let bytes = module.bytes().to_vec();
    let cache = module.serialize();

    let wat_compile = measure(compile_iterations, || {
        black_box(
            engine
                .compile_text(black_box(SOURCE))
                .expect("WAT compiles"),
        );
    });
    let wasm_compile = measure(compile_iterations, || {
        black_box(engine.compile(black_box(&bytes)).expect("Wasm compiles"));
    });
    let cache_load = measure(compile_iterations, || {
        black_box(engine.deserialize(black_box(&cache)).expect("cache loads"));
    });
    let instantiate = measure(instantiate_iterations, || {
        let mut store = engine.new_store();
        black_box(
            engine
                .instantiate(black_box(&module), &Linker::new(), &mut store)
                .expect("module instantiates"),
        );
    });

    let mut store = engine.new_store();
    let instance = engine
        .instantiate(&module, &Linker::new(), &mut store)
        .expect("module instantiates");
    for _ in 0..1_000 {
        black_box(
            instance
                .invoke(
                    &mut store,
                    "add",
                    &[Value::from_i32(19), Value::from_i32(23)],
                )
                .expect("add invokes"),
        );
    }
    let invoke = measure(invoke_iterations, || {
        black_box(
            instance
                .invoke(
                    &mut store,
                    "add",
                    &[Value::from_i32(19), Value::from_i32(23)],
                )
                .expect("add invokes"),
        );
    });
    let async_dispatch = measure_async_dispatch(async_dispatch_iterations);
    let (interpreter, interpreter_instructions_per_call) =
        measure_interpreter(&engine, interpreter_iterations);
    let interpreted_instructions = u128::from(interpreter_iterations)
        .saturating_mul(u128::from(interpreter_instructions_per_call));

    let report = BenchmarkReport {
        preinstantiation: measure_preinstantiation(compile_iterations, instantiate_iterations),
        version: env!("CARGO_PKG_VERSION"),
        compile_iterations,
        instantiate_iterations,
        invoke_iterations,
        async_dispatch_iterations,
        wat_compile_ns_per_op: per_operation(wat_compile, compile_iterations),
        wasm_compile_ns_per_op: per_operation(wasm_compile, compile_iterations),
        cache_load_ns_per_op: per_operation(cache_load, compile_iterations),
        instantiate_ns_per_op: per_operation(instantiate, instantiate_iterations),
        invoke_ns_per_op: per_operation(invoke, invoke_iterations),
        invoke_per_second: u128::from(invoke_iterations)
            .saturating_mul(1_000_000_000)
            .checked_div(invoke.as_nanos())
            .unwrap_or(u128::MAX),
        async_dispatch_ns_per_op: per_operation(async_dispatch, async_dispatch_iterations),
        async_dispatch_per_second: u128::from(async_dispatch_iterations)
            .saturating_mul(1_000_000_000)
            .checked_div(async_dispatch.as_nanos())
            .unwrap_or(u128::MAX),
        interpreter_instructions_per_call,
        interpreter_ns_per_instruction: interpreter
            .as_nanos()
            .checked_div(interpreted_instructions)
            .unwrap_or(u128::MAX),
        interpreter_instructions_per_second: interpreted_instructions
            .saturating_mul(1_000_000_000)
            .checked_div(interpreter.as_nanos())
            .unwrap_or(u128::MAX),
    };
    println!(
        "{}",
        serde_json::to_string(&report).expect("benchmark report serializes")
    );
}

#[derive(Debug, Serialize)]
struct PreinstantiationReport {
    imports: u32,
    prelink_ns_per_op: u128,
    ordinary_instantiate_ns_per_op: u128,
    prelinked_instantiate_ns_per_op: u128,
}

fn measure_preinstantiation(
    compile_iterations: u64,
    instantiate_iterations: u64,
) -> PreinstantiationReport {
    let engine = Engine::default();
    let mut linker = Linker::new();
    let mut source = String::from("(module ");
    for index in 0..64 {
        write!(source, "(import \"h\" \"f{index}\" (func)) ").unwrap();
        linker.define_host_function(
            "h",
            format!("f{index}"),
            wasmd::FunctionType {
                parameters: vec![],
                results: vec![],
            },
            |_| Ok(vec![]),
        );
    }
    source.push_str("(memory 1) (func (export \"run\") call 0 call 63))");
    let module = engine
        .compile_text(&source)
        .expect("prelink benchmark compiles");
    let plan = engine
        .preinstantiate(&module, &linker)
        .expect("prelink succeeds");
    let mut store = engine.new_store();
    plan.instantiate(&mut store)
        .unwrap()
        .invoke(&mut store, "run", &[])
        .unwrap();
    let prelink = measure(compile_iterations, || {
        black_box(engine.preinstantiate(&module, &linker).unwrap());
    });
    let ordinary = measure(instantiate_iterations, || {
        black_box(
            engine
                .instantiate(&module, &linker, &mut engine.new_store())
                .unwrap(),
        );
    });
    let prelinked = measure(instantiate_iterations, || {
        black_box(plan.instantiate(&mut engine.new_store()).unwrap());
    });
    PreinstantiationReport {
        imports: 64,
        prelink_ns_per_op: per_operation(prelink, compile_iterations),
        ordinary_instantiate_ns_per_op: per_operation(ordinary, instantiate_iterations),
        prelinked_instantiate_ns_per_op: per_operation(prelinked, instantiate_iterations),
    }
}

fn measure_async_dispatch(iterations: u64) -> std::time::Duration {
    let executor = AsyncExecutor::with_queue_capacity(AsyncConfig::default(), 1);
    for _ in 0..100 {
        let (_, result) = executor
            .execute(Store::default(), |_| Ok(()))
            .wait()
            .into_parts();
        result.expect("async dispatch warmup completes");
    }
    measure(iterations, || {
        let (_, result) = executor
            .execute(Store::default(), |_| Ok(()))
            .wait()
            .into_parts();
        result.expect("async dispatch completes");
    })
}

fn measure_interpreter(engine: &Engine, iterations: u64) -> (std::time::Duration, u64) {
    const INSTRUCTIONS_PER_CALL: u64 = 193;
    let source = format!(
        "(module (func (export \"hot\") (param i32) (result i32) local.get 0 {}))",
        "i32.const 3 i32.add i32.const 7 i32.xor ".repeat(48)
    );
    let module = engine
        .compile_text(&source)
        .expect("interpreter benchmark module compiles");
    let mut store = engine.new_store();
    let instance = engine
        .instantiate(&module, &Linker::new(), &mut store)
        .expect("interpreter benchmark module instantiates");
    let duration = measure(iterations, || {
        black_box(
            instance
                .invoke(&mut store, "hot", &[Value::from_i32(17)])
                .expect("hot function invokes"),
        );
    });
    (duration, INSTRUCTIONS_PER_CALL)
}

fn argument(index: usize, default: u64) -> u64 {
    std::env::args()
        .nth(index)
        .and_then(|value| value.parse().ok())
        .unwrap_or(default)
        .max(1)
}

fn measure(iterations: u64, mut operation: impl FnMut()) -> std::time::Duration {
    let started = Instant::now();
    for _ in 0..iterations {
        operation();
    }
    started.elapsed()
}

fn per_operation(duration: std::time::Duration, iterations: u64) -> u128 {
    duration.as_nanos() / u128::from(iterations)
}
