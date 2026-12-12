use serde::Serialize;
use std::{fmt::Write as _, hint::black_box, task::Poll, time::Instant};
use wasmd::{
    BacktraceConfig, Config, CoreContinuation, Engine, ExecutionBackend, ExecutionLocationConfig,
    Extern, Func, FunctionType, Linker, Trap, Value,
};

#[derive(Serialize)]
pub struct Measurement {
    phase: &'static str,
    mode: &'static str,
    iterations: usize,
    p50_ns: f64,
    p95_ns: f64,
    p99_ns: f64,
    elapsed_ns: Vec<u64>,
    expected: u64,
    location_bytes: usize,
    native_functions: usize,
}
fn timed(
    phase: &'static str,
    mode: &'static str,
    samples: usize,
    iterations: usize,
    expected: u64,
    mut operation: impl FnMut() -> u64,
) -> Measurement {
    let mut elapsed_ns = Vec::with_capacity(samples);
    for sample in 0..samples + 3 {
        let start = Instant::now();
        for _ in 0..iterations {
            assert_eq!(black_box(operation()), expected);
        }
        let elapsed = u64::try_from(start.elapsed().as_nanos()).unwrap();
        if sample >= 3 {
            elapsed_ns.push(elapsed);
        }
    }
    let mut sorted = elapsed_ns.clone();
    sorted.sort_unstable();
    #[allow(clippy::cast_precision_loss)]
    // Observational nanosecond ratios, not exact integer contracts.
    let percentile = |p: usize| sorted[(samples * p).div_ceil(100) - 1] as f64 / iterations as f64;
    Measurement {
        phase,
        mode,
        iterations,
        p50_ns: percentile(50),
        p95_ns: percentile(95),
        p99_ns: percentile(99),
        elapsed_ns,
        expected,
        location_bytes: 0,
        native_functions: 0,
    }
}
fn engine(backend: ExecutionBackend, locations: bool) -> Engine {
    Engine::new(
        &Config::new()
            .with_execution_backend(backend)
            .with_execution_locations(locations.then(ExecutionLocationConfig::default)),
    )
}
fn source(pending: bool) -> String {
    let mut source = String::from("(module ");
    if pending {
        source.push_str(r#"(import "h" "wait" (func $wait))"#);
    }
    source.push_str(if pending {
        "(func $f0 call $wait)"
    } else {
        "(func $f0 unreachable)"
    });
    for n in 1..32 {
        let export = if n == 31 { r#"(export "trap")"# } else { "" };
        write!(source, "(func $f{n} {export} call $f{})", n - 1).unwrap();
    }
    source.push_str(r#"(func (export "ok") (result i32) i32.const 42))"#);
    source
}

pub fn measure(
    backend: ExecutionBackend,
    samples: usize,
    iterations: usize,
    fixture: &[u8],
) -> Vec<Measurement> {
    let bytes = engine(backend, false)
        .compile_text(&source(false))
        .unwrap()
        .bytes()
        .to_vec();
    let cache = engine(backend, false).compile(&bytes).unwrap().serialize();
    let mut cells = Vec::new();
    for (mode, locations, cap) in [
        ("default", false, None),
        ("locations", true, None),
        ("capture-0", true, Some(0)),
        ("capture-8", true, Some(8)),
        ("capture-128", true, Some(128)),
    ] {
        let e = engine(backend, locations);
        let m = e.compile(&bytes).unwrap();
        assert_eq!(m.serialize(), cache);
        let logical = m.execution_locations().map_or(0, |map| {
            let map = map.unwrap();
            map.functions
                .iter()
                .map(|f| {
                    std::mem::size_of_val(f)
                        + f.instruction_offsets.len() * std::mem::size_of::<usize>()
                })
                .sum()
        });
        if cap.is_none() {
            cells.push(timed("compile-drop", mode, samples, 1, 33, || {
                let module = e.compile(black_box(&bytes)).unwrap();
                black_box(module).core().functions.len() as u64
            }));
            cells.push(timed("cache-load-drop", mode, samples, 1, 33, || {
                black_box(e.deserialize(black_box(&cache)).unwrap())
                    .core()
                    .functions
                    .len() as u64
            }));
        }
        let mut store = e.new_store();
        store.set_backtrace_config(cap.map(|max_frames| BacktraceConfig {
            max_frames,
            ..BacktraceConfig::default()
        }));
        let instance = e.instantiate(&m, &Linker::new(), &mut store).unwrap();
        for (export, expected_fuel) in [("ok", 9998), ("trap", 9936)] {
            cells.push(timed(
                export,
                mode,
                samples,
                iterations,
                expected_fuel,
                || {
                    store.set_fuel(10000);
                    let result = instance.invoke(&mut store, export, &[]);
                    if export == "ok" {
                        assert_eq!(result, Ok(vec![Value::I32(42)]));
                        assert!(store.last_backtrace().is_none());
                    } else {
                        assert_eq!(result, Err(Trap::Unreachable));
                        assert_eq!(
                            store.last_backtrace().map(|t| t.frames().len()),
                            cap.map(|c| c.min(32))
                        );
                        if let Some(t) = store.last_backtrace() {
                            assert_eq!(t.frames().len() + t.omitted_frames(), 32);
                        }
                    }
                    store.fuel().unwrap()
                },
            ));
        }
        for cell in cells.iter_mut().filter(|c| c.mode == mode) {
            cell.location_bytes = logical;
            cell.native_functions = m.backend_coverage().native_functions();
        }
    }
    measure_optional(backend, samples, iterations, fixture, &mut cells);
    assert_eq!(cells.len(), 20);
    cells
}

fn measure_optional(
    backend: ExecutionBackend,
    samples: usize,
    iterations: usize,
    fixture: &[u8],
    cells: &mut Vec<Measurement>,
) {
    let e = engine(backend, true);
    let m = e.compile_text(&source(true)).unwrap();
    let mut linker = Linker::new();
    linker.define(
        "h",
        "wait",
        Extern::Function(Func::host_resumable(
            FunctionType {
                parameters: vec![],
                results: vec![],
            },
            |_| Box::new(|_| Poll::Pending),
        )),
    );
    let mut store = e.new_store();
    let instance = e.instantiate(&m, &linker, &mut store).unwrap();
    let mut pending = CoreContinuation::new(instance.function(32).unwrap(), vec![]).unwrap();
    assert!(pending.resume(&mut store).is_pending());
    for (mode, cap) in [("capture-0", 0), ("capture-8", 8), ("capture-128", 128)] {
        cells.push(timed(
            "live-snapshot-drop",
            mode,
            samples,
            iterations,
            cap.min(33) as u64,
            || {
                let trace = pending.backtrace(BacktraceConfig {
                    max_frames: cap,
                    ..BacktraceConfig::default()
                });
                assert_eq!(trace.frames().len() + trace.omitted_frames(), 33);
                black_box(trace).frames().len() as u64
            },
        ));
    }
    store.cancellation_handle().cancel();
    assert_eq!(
        pending.resume(&mut store),
        Poll::Ready(Err(Trap::Cancelled))
    );
    let module = e.compile(fixture).unwrap();
    let map = module
        .source_map(wasmd::SourceMapConfig::default())
        .unwrap();
    assert!(!map.is_empty());
    let count = map.line_range_count() as u64;
    cells.push(timed("dwarf-parse-drop", "rust", samples, 1, count, || {
        black_box(
            module
                .source_map(wasmd::SourceMapConfig::default())
                .unwrap(),
        )
        .line_range_count() as u64
    }));
    cells.push(timed(
        "name-parse-drop",
        "chain",
        samples,
        iterations,
        32,
        || {
            black_box(
                m.debug_metadata(wasmd::DebugMetadataConfig::default())
                    .unwrap(),
            )
            .names[&1]
                .len() as u64
                - 1
        },
    ));
    let mut store = e.new_store();
    store.set_backtrace_config(Some(BacktraceConfig::default()));
    let instance = e.instantiate(&module, &Linker::new(), &mut store).unwrap();
    assert_eq!(
        instance.invoke(&mut store, "debug_trap", &[]),
        Err(Trap::Unreachable)
    );
    let location = store
        .last_backtrace()
        .unwrap()
        .frames()
        .iter()
        .filter_map(|f| f.location())
        .find(|loc| {
            map.resolve(loc)
                .is_some_and(|s| s.file.path.ends_with("dwarf_trap.rs"))
        })
        .unwrap();
    cells.push(timed(
        "source-lookup",
        "rust",
        samples,
        iterations,
        9,
        || map.resolve(black_box(location)).unwrap().line.unwrap(),
    ));
}

#[cfg(test)]
mod tests {
    #[test]
    fn raw_samples_and_percentiles_use_batch_units() {
        let cell = super::timed("test", "test", 3, 5, 7, || 7);
        assert_eq!(cell.elapsed_ns.len(), 3);
        assert_eq!(cell.iterations, 5);
        assert!(cell.p50_ns <= cell.p95_ns && cell.p95_ns <= cell.p99_ns);
    }
    #[test]
    fn all_diagnostic_cells_preserve_semantics_when_fixture_is_available() {
        let Ok(path) = std::env::var("WASMD_DWARF_FIXTURE") else {
            return;
        };
        let fixture = std::fs::read(path).unwrap();
        #[cfg(feature = "cranelift")]
        let backends = [
            wasmd::ExecutionBackend::Interpreter,
            wasmd::ExecutionBackend::Cranelift,
        ];
        #[cfg(not(feature = "cranelift"))]
        let backends = [wasmd::ExecutionBackend::Interpreter];
        for backend in backends {
            assert_eq!(super::measure(backend, 1, 1, &fixture).len(), 20);
        }
    }
}
