//! Opt-in lifecycle acceptance microbenchmark; no timing assertions or universal speed claims.
use serde::Serialize;
use std::{sync::Barrier, time::Instant};
use wasmd::{Engine, InstanceAllocator, Linker, PoolConfig, PoolReuseConfig, SnapshotCacheConfig};

#[derive(Serialize)]
#[allow(clippy::struct_field_names)] // JSON units are explicit at every percentile.
struct Distribution {
    p50_us: f64,
    p95_us: f64,
    p99_us: f64,
    max_us: f64,
}

#[derive(Serialize)]
struct Measurement {
    policy: &'static str,
    workload: &'static str,
    workers: usize,
    warm_requests: usize,
    cold_request_us: f64,
    warm_request: Distribution,
    warm_instantiate: Distribution,
    warm_invoke: Distribution,
    requests_per_second: f64,
    peak_instances: usize,
    peak_reserved_bytes: u64,
    idle_memory_bytes: u64,
    reuse_hits: u64,
    rejected: u64,
    snapshot_bytes: u64,
    snapshot_hits: u64,
    snapshot_captures: u64,
}

#[derive(Serialize)]
struct Report {
    schema_version: u32,
    os: &'static str,
    arch: &'static str,
    backend: String,
    rustc: String,
    profile: &'static str,
    compile_us: f64,
    memory_bytes_per_instance: u64,
    notes: &'static str,
    measurements: Vec<Measurement>,
}

fn micros(duration: std::time::Duration) -> f64 {
    duration.as_secs_f64() * 1_000_000.0
}

fn distribution(mut samples: Vec<f64>) -> Distribution {
    samples.sort_by(f64::total_cmp);
    let at = |percent: usize| samples[(samples.len() * percent).div_ceil(100).saturating_sub(1)];
    Distribution {
        p50_us: at(50),
        p95_us: at(95),
        p99_us: at(99),
        max_us: *samples.last().unwrap(),
    }
}

fn request(
    engine: &Engine,
    module: &wasmd::Module,
    allocator: Option<&InstanceAllocator>,
    write: bool,
) -> (f64, f64, f64) {
    let started = Instant::now();
    let mut plain;
    let mut pooled;
    let store = if let Some(allocator) = allocator {
        pooled = engine.new_allocator_store(allocator);
        &mut *pooled
    } else {
        plain = engine.new_store();
        &mut plain
    };
    store.set_fuel(1000);
    let before = Instant::now();
    let instance = engine.instantiate(module, &Linker::new(), store).unwrap();
    let instantiate = micros(before.elapsed());
    let before = Instant::now();
    let result = instance
        .invoke(store, if write { "write" } else { "read" }, &[])
        .unwrap();
    assert_eq!(result, vec![wasmd::Value::I32(65)]);
    let invoke = micros(before.elapsed());
    drop(instance);
    // Store drop is measured by the caller around this function, including pooled GC cleanup.
    (micros(started.elapsed()), instantiate, invoke)
}

fn measure(
    engine: &Engine,
    module: &wasmd::Module,
    policy: &'static str,
    workers: usize,
    iterations: usize,
    write: bool,
) -> Measurement {
    let memory_bytes = 16 * 65536;
    let allocator = (policy != "fresh").then(|| {
        InstanceAllocator::new(
            PoolConfig {
                max_instances: workers,
                max_reserved_bytes: workers as u64 * memory_bytes,
            },
            PoolReuseConfig {
                max_idle_memory_bytes: workers as u64 * memory_bytes,
                ..PoolReuseConfig::default()
            },
            (policy == "snapshot").then_some(SnapshotCacheConfig {
                max_entries: 1,
                max_bytes: memory_bytes + 1,
            }),
        )
        .unwrap()
    });
    let cold = Instant::now();
    request(engine, module, allocator.as_ref(), write);
    let cold_request_us = micros(cold.elapsed());
    let barrier = Barrier::new(workers + 1);
    let (samples, elapsed) = std::thread::scope(|scope| {
        let handles = (0..workers)
            .map(|_| {
                let (allocator, barrier) = (&allocator, &barrier);
                scope.spawn(move || {
                    let mut samples = Vec::with_capacity(iterations);
                    barrier.wait();
                    for _ in 0..iterations {
                        let start = Instant::now();
                        let (_, instantiate, invoke) =
                            request(engine, module, allocator.as_ref(), write);
                        samples.push((micros(start.elapsed()), instantiate, invoke));
                    }
                    samples
                })
            })
            .collect::<Vec<_>>();
        let start = Instant::now();
        barrier.wait();
        let samples = handles
            .into_iter()
            .flat_map(|thread| thread.join().unwrap())
            .collect::<Vec<_>>();
        (samples, start.elapsed())
    });
    let pool = allocator
        .as_ref()
        .map(InstanceAllocator::metrics)
        .unwrap_or_default();
    let images = allocator
        .as_ref()
        .map(InstanceAllocator::snapshot_metrics)
        .unwrap_or_default();
    assert_eq!(pool.in_use, 0);
    assert_eq!(pool.reserved_bytes, 0);
    assert_eq!(pool.rejected, 0);
    Measurement {
        policy,
        workload: if write {
            "first-write-cow"
        } else {
            "read-only"
        },
        workers,
        warm_requests: samples.len(),
        cold_request_us,
        warm_request: distribution(samples.iter().map(|sample| sample.0).collect()),
        warm_instantiate: distribution(samples.iter().map(|sample| sample.1).collect()),
        warm_invoke: distribution(samples.iter().map(|sample| sample.2).collect()),
        requests_per_second: f64::from(u32::try_from(samples.len()).expect("bounded sample count"))
            / elapsed.as_secs_f64(),
        peak_instances: pool.peak_in_use,
        peak_reserved_bytes: pool.peak_reserved_bytes,
        idle_memory_bytes: pool.idle_memory_bytes,
        reuse_hits: pool.reuse_hits,
        rejected: pool.rejected,
        snapshot_bytes: images.bytes,
        snapshot_hits: images.hits,
        snapshot_captures: images.captures,
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let arguments = std::env::args().skip(1).collect::<Vec<_>>();
    let path = arguments.first().ok_or(
        "usage: wasmd-lifecycle-bench OUTPUT.json [ITERATIONS=200] [interpreter|cranelift]",
    )?;
    let iterations = arguments
        .get(1)
        .map_or(Ok(200), |value| value.parse::<usize>())?;
    if iterations == 0 || iterations > 1_000_000 {
        return Err("iterations must be between 1 and 1000000".into());
    }
    let backend = match arguments.get(2).map_or("interpreter", String::as_str) {
        "interpreter" => wasmd::ExecutionBackend::Interpreter,
        #[cfg(feature = "cranelift")]
        "cranelift" => wasmd::ExecutionBackend::Cranelift,
        _ => return Err("unsupported backend (cranelift requires --features cranelift)".into()),
    };
    let engine = Engine::new(&wasmd::Config::new().with_execution_backend(backend));
    let start = Instant::now();
    let module = engine.compile_text(
        r#"(module (memory 16 16) (data (i32.const 0) "A")
        (func (export "read") (result i32) i32.const 0 i32.load8_u)
        (func (export "write") (result i32)
            i32.const 0 i32.load8_u i32.const 0 i32.const 99 i32.store8))"#,
    )?;
    let compile_us = micros(start.elapsed());
    let mut measurements = Vec::new();
    for write in [false, true] {
        for workers in [1, 4, 8] {
            for policy in ["fresh", "pool", "snapshot"] {
                measurements.push(measure(
                    &engine, &module, policy, workers, iterations, write,
                ));
            }
        }
    }
    let report = Report {
        schema_version: 1,
        os: std::env::consts::OS,
        arch: std::env::consts::ARCH,
        backend: format!("{backend:?}"),
        rustc: String::from_utf8(
            std::process::Command::new("rustc")
                .arg("-vV")
                .output()?
                .stdout,
        )?,
        profile: if cfg!(debug_assertions) {
            "debug"
        } else {
            "release"
        },
        compile_us,
        memory_bytes_per_instance: 16 * 65536,
        notes: "Process-local Core microbenchmark, not HTTP/registry throughput or RSS. Cold excludes compilation; warm includes fresh linking, Store creation/drop, initialization and invocation. Snapshot first write copies the whole buffer. Logical live/idle/image budgets are distinct; thread scheduling affects tails. Fixed order, no universal speedup claim.",
        measurements,
    };
    std::fs::write(path, serde_json::to_vec_pretty(&report)?)?;
    println!("wrote {path}");
    Ok(())
}
