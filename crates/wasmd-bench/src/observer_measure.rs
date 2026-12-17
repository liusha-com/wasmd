use serde::Serialize;
use std::{hint::black_box, sync::Arc, time::Instant};
use wasmd::{
    Config, Engine, ExecutionBackend, FunctionType, InstancePool, Linker, Observer, ObserverHandle,
    PoolConfig, RuntimeEvent, Value,
};
use wasmd_observability::Metrics;

#[derive(Serialize)]
pub struct Measurement {
    phase: &'static str,
    mode: &'static str,
    iterations: usize,
    elapsed_ns: Vec<u64>,
    p50_ns: f64,
    p95_ns: f64,
    p99_ns: f64,
    attempted: usize,
    suppressed: usize,
    delivered: u64,
    dropped: u64,
    native_functions: usize,
}
struct Noop;
impl Observer for Noop {
    fn on_event(&self, _: &RuntimeEvent) {}
}
fn timed(
    phase: &'static str,
    mode: &'static str,
    samples: usize,
    iterations: usize,
    mut operation: impl FnMut(),
) -> Measurement {
    let mut elapsed_ns = Vec::with_capacity(samples);
    for sample in 0..samples + 3 {
        let start = Instant::now();
        for _ in 0..iterations {
            operation();
        }
        let ns = u64::try_from(start.elapsed().as_nanos()).unwrap();
        if sample >= 3 {
            elapsed_ns.push(ns);
        }
    }
    let mut sorted = elapsed_ns.clone();
    sorted.sort_unstable();
    #[allow(clippy::cast_precision_loss)]
    let percentile = |p: usize| sorted[(samples * p).div_ceil(100) - 1] as f64 / iterations as f64;
    Measurement {
        phase,
        mode,
        iterations,
        p50_ns: percentile(50),
        p95_ns: percentile(95),
        p99_ns: percentile(99),
        elapsed_ns,
        attempted: 0,
        suppressed: 0,
        delivered: 0,
        dropped: 0,
        native_functions: 0,
    }
}
#[allow(clippy::too_many_lines)]
pub fn measure(backend: ExecutionBackend, samples: usize, iterations: usize) -> Vec<Measurement> {
    let plain = Engine::new(&Config::new().with_execution_backend(backend));
    let module = plain.compile_text("(module (func (export \"ok\") (result i32) i32.const 42) (func (export \"trap\") unreachable))").unwrap();
    let host = plain
        .compile_text(
            "(module (import \"h\" \"tick\" (func $tick)) (func (export \"host\") call $tick))",
        )
        .unwrap();
    let mut linker = Linker::new();
    linker.define_host_function(
        "h",
        "tick",
        FunctionType {
            parameters: vec![],
            results: vec![],
        },
        |_| Ok(vec![]),
    );
    let mut cells = Vec::new();
    for phase in [
        "compile",
        "instantiate",
        "call",
        "host",
        "trap",
        "gc",
        "pool",
    ] {
        for mode in ["off", "noop", "zero", "metrics"] {
            let metrics = Metrics::new(usize::MAX);
            let handle = match mode {
                "noop" => Some(ObserverHandle::new(Arc::new(Noop), usize::MAX)),
                "zero" => Some(ObserverHandle::new(Arc::new(Noop), 0)),
                "metrics" => Some(metrics.observer()),
                _ => None,
            };
            let engine = Engine::new(
                &Config::new()
                    .with_execution_backend(backend)
                    .with_observer(handle.clone()),
            );
            let mut store = plain.new_store();
            let instance = plain
                .instantiate(&module, &Linker::new(), &mut store)
                .unwrap();
            let host_instance = plain.instantiate(&host, &linker, &mut store).unwrap();
            let empty = plain.compile_text("(module)").unwrap();
            let pool = InstancePool::new(
                plain.preinstantiate(&empty, &Linker::new()).unwrap(),
                PoolConfig {
                    max_instances: 1,
                    max_reserved_bytes: 0,
                },
            )
            .unwrap();
            store.set_observer(handle.clone());
            let n = if phase == "compile" { 1 } else { iterations };
            let mut cell = timed(phase, mode, samples, n, || match phase {
                "compile" => {
                    black_box(engine.compile(module.bytes()).unwrap());
                }
                "instantiate" => {
                    black_box(
                        engine
                            .instantiate(&module, &Linker::new(), &mut store)
                            .unwrap(),
                    );
                }
                "call" => {
                    assert_eq!(
                        black_box(instance.invoke(&mut store, "ok", &[]).unwrap()),
                        [Value::I32(42)]
                    );
                }
                "host" => {
                    assert!(
                        black_box(host_instance.invoke(&mut store, "host", &[]).unwrap())
                            .is_empty()
                    );
                }
                "trap" => {
                    assert!(black_box(instance.invoke(&mut store, "trap", &[])).is_err());
                }
                "gc" => {
                    assert_eq!(black_box(store.collect_gc()), 0);
                }
                "pool" => {
                    drop(black_box(pool.instantiate(&mut store).unwrap()));
                }
                _ => unreachable!(),
            });
            let expected = (samples + 3)
                * n
                * if matches!(phase, "host" | "trap") {
                    2
                } else {
                    1
                };
            if let Some(handle) = handle {
                let health = handle.stats();
                cell.attempted = health.attempted;
                cell.suppressed = health.suppressed;
                assert!(!health.panicked);
                if mode == "zero" {
                    assert_eq!(health.suppressed, expected);
                    assert_eq!(health.attempted, 0);
                } else {
                    assert_eq!(health.attempted, expected);
                    assert_eq!(health.suppressed, 0);
                }
            }
            let snapshot = metrics.snapshot();
            cell.native_functions = match phase {
                "host" => host.backend_coverage().native_functions(),
                "gc" | "pool" => 0,
                _ => module.backend_coverage().native_functions(),
            };
            cell.delivered = snapshot.iter().map(|(_, _, _, row)| row.events).sum();
            cell.dropped = snapshot.dropped;
            assert_eq!(snapshot.dropped + snapshot.rejected, 0);
            assert_eq!(
                cell.delivered,
                if mode == "metrics" {
                    u64::try_from(expected).unwrap()
                } else {
                    0
                }
            );
            cells.push(cell);
        }
    }
    let metrics = Metrics::new(100);
    let engine = Engine::new(&Config::new().with_observer(Some(metrics.observer())));
    engine.compile_text("(module)").unwrap();
    let snapshot = metrics.snapshot();
    cells.push(timed("snapshot", "metrics", samples, iterations, || {
        black_box(metrics.snapshot());
    }));
    cells.push(timed("visit", "metrics", samples, iterations, || {
        let mut points = 0;
        snapshot.visit(|p| {
            black_box(p);
            points += 1;
        });
        // 60 event rows, 48 latency rows with 12 points each, 9 traps and 6 health gauges.
        assert_eq!(points, 651);
    }));
    cells
}

#[cfg(test)]
mod tests {
    #[test]
    fn costs_have_semantic_and_delivery_checks() {
        let cells = super::measure(wasmd::ExecutionBackend::Interpreter, 2, 2);
        assert_eq!(cells.len(), 30);
        assert!(
            cells
                .iter()
                .all(|c| c.elapsed_ns.len() == 2 && c.p99_ns >= c.p50_ns)
        );
    }
}
