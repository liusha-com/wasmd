//! Fixed workloads used by the paired M27 driver (also built against the PR base).
#![forbid(unsafe_code)]

use std::{
    hint::black_box,
    io::{self, Write},
    time::Instant,
};
use wasmd::{Engine, Linker, Value};

const ADD: &str = r#"(module (memory 1 1)
 (func (export "add") (param i32 i32) (result i32) local.get 0 local.get 1 i32.add))"#;
const GC: &str = r#"(module (type $n (struct (field (mut (ref null $n)))))
 (func (export "cycle") (local $v (ref null $n))
  struct.new_default $n local.tee $v local.get $v struct.set $n 0))"#;

fn measure(count: u32, mut operation: impl FnMut()) -> f64 {
    let start = Instant::now();
    for _ in 0..count {
        operation();
    }
    start.elapsed().as_secs_f64() * 1e9 / f64::from(count)
}

fn main() {
    let args: Vec<_> = std::env::args_os().collect();
    let engine = Engine::default();
    // Encode fixtures with the same parser, without requiring another WAT tool.
    if args.len() == 4 && args[1] == "encode" {
        let source = std::fs::read_to_string(&args[2]).expect("fixture readable");
        let module = engine.compile_text(&source).expect("fixture compiles");
        std::fs::write(&args[3], module.bytes()).expect("fixture written");
        return;
    }
    assert_eq!(args.len(), 1, "usage: probe [encode input.wat output.wasm]");
    let module = engine.compile_text(ADD).unwrap();
    let linker = Linker::new();
    let mut store = engine.new_store();
    let instance = engine.instantiate(&module, &linker, &mut store).unwrap();
    assert_eq!(
        instance
            .invoke(&mut store, "add", &[Value::I32(19), Value::I32(23)])
            .unwrap(),
        vec![Value::I32(42)]
    );
    for _ in 0..2000 {
        black_box(
            instance
                .invoke(&mut store, "add", &[Value::I32(19), Value::I32(23)])
                .unwrap(),
        );
    }
    let compile_ns = measure(500, || {
        black_box(engine.compile(black_box(module.bytes())).unwrap());
    });
    // Stabilize allocator/page reuse before a longer fixed-size timed window.
    // Both revisions perform exactly the same work; do not auto-tune by speed.
    for _ in 0..2000 {
        black_box(
            engine
                .instantiate(&module, &linker, &mut engine.new_store())
                .unwrap(),
        );
    }
    let instantiate_ns = measure(20_000, || {
        black_box(
            engine
                .instantiate(&module, &linker, &mut engine.new_store())
                .unwrap(),
        );
    });
    let invoke_ns = measure(20_000, || {
        black_box(
            instance
                .invoke(&mut store, "add", &[Value::I32(19), Value::I32(23)])
                .unwrap(),
        );
    });
    let gc_module = engine.compile_text(GC).unwrap();
    let mut gc_store = engine.new_store();
    let gc_instance = engine
        .instantiate(&gc_module, &linker, &mut gc_store)
        .unwrap();
    let mut collection = 0.0;
    for _ in 0..16 {
        for _ in 0..256 {
            gc_instance.invoke(&mut gc_store, "cycle", &[]).unwrap();
        }
        assert_eq!(gc_store.gc_object_count(), 256);
        let start = Instant::now();
        assert_eq!(gc_store.collect_gc(), 0);
        collection += start.elapsed().as_secs_f64() * 1e9;
    }
    println!(
        "{}",
        serde_json::json!({
            "compile_ns": compile_ns, "instantiate_ns": instantiate_ns,
            "invoke_ns": invoke_ns, "gc_collect_ns": collection / 16.0
        })
    );
    io::stdout().flush().unwrap();
    // The parent reads the live process high-water RSS, then releases it.
    let mut acknowledgement = String::new();
    io::stdin().read_line(&mut acknowledgement).unwrap();
}
