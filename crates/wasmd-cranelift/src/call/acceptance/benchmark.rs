use super::{Engine, ExecutionBackend, Linker, Value, engine};
use serde::Serialize;
use std::{hint::black_box, time::Instant};

const COMPILES: u32 = 30;
const INVOKES: u32 = 20_000;
const SAMPLES: usize = 5;

#[derive(Serialize)]
struct Measurement {
    median: u128,
    min: u128,
    max: u128,
    samples: Vec<u128>,
}

fn measure(iterations: u32, mut work: impl FnMut()) -> Measurement {
    let mut samples = Vec::new();
    for _ in 0..SAMPLES {
        let start = Instant::now();
        for _ in 0..iterations {
            work();
        }
        samples.push(start.elapsed().as_nanos() / u128::from(iterations));
    }
    let mut sorted = samples.clone();
    sorted.sort_unstable();
    Measurement {
        median: sorted[SAMPLES / 2],
        min: sorted[0],
        max: sorted[SAMPLES - 1],
        samples,
    }
}

#[derive(Serialize)]
struct Row {
    workload: &'static str,
    backend: &'static str,
    native_functions: usize,
    hybrid_functions: usize,
    interpreted_functions: usize,
    native_sites: usize,
    wasm_bytes: usize,
    signed_cache_bytes: usize,
    warm_engine_compile_or_load: Measurement,
    cold_engine_first_result: Measurement,
    steady_invoke: Measurement,
    serialize_native: Option<Measurement>,
}

#[derive(Serialize)]
struct Report {
    schema: u32,
    runtime: &'static str,
    cranelift: &'static str,
    backend_version: u32,
    os: &'static str,
    arch: &'static str,
    target: crate::metered::Target,
    rustc: String,
    compile_iterations: u32,
    invoke_iterations: u32,
    samples: usize,
    profile: &'static str,
    notes: &'static str,
    rows: Vec<Row>,
}

#[test]
#[ignore = "release-only measured benchmark; run explicitly with --release --ignored"]
fn native_release_benchmark() {
    assert!(!cfg!(debug_assertions), "run this benchmark with --release");
    let workloads = [
        (
            "pure-add",
            "(module (func (export \"run\") (param i64 i64) (result i64) local.get 0 local.get 1 i64.add))",
            42,
        ),
        (
            "hybrid-state",
            "(module (global $g (mut i64) (i64.const 0)) (func (export \"run\") (param i64 i64) (result i64) local.get 0 local.get 1 i64.add global.set $g global.get $g i64.const 3 i64.mul))",
            126,
        ),
    ];
    let mut rows = Vec::new();
    for (workload, source, expected) in workloads {
        let compiler = engine(ExecutionBackend::Cranelift);
        let native = compiler.compile_text(source).unwrap();
        let bytes = native.bytes();
        let (key, _) = wasmd::cranelift::CacheSigningKey::generate().unwrap();
        let trust = super::super::test_embedding_trust(key.public_key());
        let cache = native.serialize_native(&key).unwrap();
        for mode in 0..3 {
            let backend = if mode == 0 {
                ExecutionBackend::Interpreter
            } else {
                ExecutionBackend::Cranelift
            };
            let runner = engine(backend);
            let load = |runner: &Engine| {
                if mode == 2 {
                    runner.deserialize_native(&cache, bytes, &trust).unwrap()
                } else {
                    runner.compile(bytes).unwrap()
                }
            };
            let module = load(&runner); // Warm Engine kernels outside warm measurements.
            let mut store = runner.new_store();
            store.set_fuel(u64::MAX);
            let instance = runner
                .instantiate(&module, &Linker::new(), &mut store)
                .unwrap();
            let args = [Value::I64(19), Value::I64(23)];
            assert_eq!(
                instance.invoke(&mut store, "run", &args).unwrap(),
                vec![Value::I64(expected)]
            );
            for _ in 0..1_000 {
                black_box(
                    instance
                        .invoke(&mut store, "run", black_box(&args))
                        .unwrap(),
                );
            }
            let steady = measure(INVOKES, || {
                black_box(
                    instance
                        .invoke(&mut store, "run", black_box(&args))
                        .unwrap(),
                );
            });
            let warm = measure(COMPILES, || {
                black_box(load(&runner));
            });
            let cold = measure(COMPILES, || {
                let fresh = engine(backend);
                let module = load(&fresh);
                let mut store = fresh.new_store();
                store.set_fuel(u64::MAX);
                let instance = fresh
                    .instantiate(&module, &Linker::new(), &mut store)
                    .unwrap();
                black_box(
                    instance
                        .invoke(&mut store, "run", black_box(&args))
                        .unwrap(),
                );
            });
            let coverage = module.backend_coverage();
            rows.push(Row {
                workload,
                backend: ["interpreter", "jit", "signed-native-cache"][mode],
                native_functions: coverage.native_functions(),
                hybrid_functions: coverage.hybrid_functions(),
                interpreted_functions: coverage.interpreted_functions(),
                native_sites: coverage.native_instruction_sites(),
                wasm_bytes: bytes.len(),
                signed_cache_bytes: if mode == 2 { cache.len() } else { 0 },
                warm_engine_compile_or_load: warm,
                cold_engine_first_result: cold,
                steady_invoke: steady,
                serialize_native: (mode == 2).then(|| {
                    measure(COMPILES, || {
                        black_box(native.serialize_native(&key).unwrap());
                    })
                }),
            });
        }
    }
    write_report(rows);
}

fn write_report(rows: Vec<Row>) {
    let rustc = std::process::Command::new("rustc")
        .arg("-vV")
        .output()
        .unwrap();
    assert!(rustc.status.success());
    let report = Report {
        schema: 1,
        runtime: env!("CARGO_PKG_VERSION"),
        cranelift: crate::CRANELIFT_VERSION,
        backend_version: crate::BACKEND_VERSION,
        os: std::env::consts::OS,
        arch: std::env::consts::ARCH,
        target: crate::metered::target(&crate::metered::module().unwrap()),
        rustc: String::from_utf8(rustc.stdout).unwrap(),
        compile_iterations: COMPILES,
        invoke_iterations: INVOKES,
        samples: SAMPLES,
        profile: "release; workspace thin LTO; codegen-units=1",
        notes: "Nanoseconds per operation, includes result/module destruction. Cold means fresh Engine to first result, not OS process startup or cold filesystem. Source/cache bytes and signing keys already in memory. Fuel enabled (u64::MAX); yields and deadlines disabled. Signed-cache load may compile fixed kernels once per fresh Engine. Static coverage is not dynamic native coverage. Compare same host/build only.",
        rows,
    };
    let path = std::env::var_os("WASMD_NATIVE_BENCH_REPORT").map_or_else(
        || {
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../../target/m19-5-native-benchmark.json")
        },
        std::path::PathBuf::from,
    );
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(&path, serde_json::to_vec_pretty(&report).unwrap()).unwrap();
    println!("native benchmark: {}", path.display());
}
