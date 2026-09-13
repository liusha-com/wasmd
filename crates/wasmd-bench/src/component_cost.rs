//! M28.7 paired component costs; raw samples, no timing-based pass threshold.
use std::{hint::black_box, path::PathBuf, time::Instant};
use wasmd::{CanonicalValue as V, ComponentLinker, Config, Engine, ExecutionBackend};

fn sample(
    batch: u32,
    backend: &str,
    case: &str,
    phase: &str,
    count: u32,
    mut operation: impl FnMut(),
) {
    let start = Instant::now();
    for _ in 0..count {
        operation();
    }
    let nanos = start.elapsed().as_nanos();
    if batch >= 4 {
        println!(
            "{}",
            serde_json::json!({"batch": batch - 4, "backend": backend,
            "case": case, "phase": phase, "iterations": count, "total_ns": nanos})
        );
    }
}

fn main() {
    let args: Vec<_> = std::env::args_os().collect();
    assert_eq!(
        args.len(),
        2,
        "usage: wasmd-component-cost FIXTURE_DIRECTORY"
    );
    let directory = PathBuf::from(&args[1]);
    #[allow(unused_mut)]
    let mut backends = vec![ExecutionBackend::Interpreter];
    #[cfg(feature = "cranelift")]
    backends.push(ExecutionBackend::Cranelift);
    for backend in backends {
        let engine = Engine::new(&Config::new().with_execution_backend(backend));
        for batch in 0..35 {
            let cases = if batch % 2 == 0 {
                ["map-0", "list-0", "map-32", "list-32", "annotated", "plain"]
            } else {
                ["plain", "annotated", "list-32", "map-32", "list-0", "map-0"]
            };
            for case in cases {
                let annotation = case == "annotated" || case == "plain";
                let bytes = std::fs::read(directory.join(format!("{case}.wasm"))).unwrap();
                let component = engine.compile_component(&bytes).unwrap();
                let mut linker = ComponentLinker::new();
                if annotation {
                    linker.define_instance_func("api", "value", |_, _| Ok(Some(V::U32(42))));
                }
                sample(batch, backend.as_str(), case, "compile", 5, || {
                    black_box(engine.compile_component(black_box(&bytes)).unwrap());
                });
                sample(batch, backend.as_str(), case, "instantiate", 25, || {
                    black_box(
                        engine
                            .instantiate_component(&component, &linker, &mut engine.new_store())
                            .unwrap(),
                    );
                });
                let mut store = engine.new_store();
                let instance = engine
                    .instantiate_component(&component, &linker, &mut store)
                    .unwrap();
                let count = if case.ends_with("32") { 32 } else { 0 };
                let pairs: Vec<_> = (0..count)
                    .map(|i| {
                        (
                            V::String(format!("key{}", i % 4)),
                            V::List(vec![V::U8(7); 8]),
                        )
                    })
                    .collect();
                let input = if case.starts_with("map") {
                    V::Map(pairs)
                } else {
                    V::List(
                        pairs
                            .into_iter()
                            .map(|(k, v)| V::Tuple(vec![k, v]))
                            .collect(),
                    )
                };
                if annotation {
                    let api = instance.get_instance("api").unwrap();
                    assert_eq!(
                        api.invoke(&mut store, "value", &[]).unwrap(),
                        Some(V::U32(42))
                    );
                    sample(batch, backend.as_str(), case, "invoke", 100, || {
                        assert_eq!(
                            black_box(api.invoke(&mut store, "value", &[]).unwrap()),
                            Some(V::U32(42))
                        );
                    });
                } else {
                    assert_eq!(
                        instance
                            .invoke(&mut store, "echo", std::slice::from_ref(&input))
                            .unwrap(),
                        Some(input.clone())
                    );
                    sample(batch, backend.as_str(), case, "invoke", 100, || {
                        assert_eq!(
                            black_box(
                                instance
                                    .invoke(&mut store, "echo", std::slice::from_ref(&input))
                                    .unwrap()
                            ),
                            Some(input.clone())
                        );
                    });
                }
            }
        }
    }
}
