//! M24.5 reproducible observer costs. Raw batch times, not per-call tail latency.
mod observer_measure;
use serde::Serialize;
use wasmd::ExecutionBackend;

#[derive(Serialize)]
struct Report {
    schema: &'static str,
    os: &'static str,
    arch: &'static str,
    profile: &'static str,
    backend: &'static str,
    samples: usize,
    iterations: usize,
    warmups: usize,
    notes: &'static str,
    measurements: Vec<observer_measure::Measurement>,
}
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if args.len() != 4 {
        return Err(
            "usage: wasmd-observer-bench OUTPUT.json interpreter|cranelift SAMPLES ITERATIONS"
                .into(),
        );
    }
    let backend = match args[1].as_str() {
        "interpreter" => ExecutionBackend::Interpreter,
        #[cfg(feature = "cranelift")]
        "cranelift" => ExecutionBackend::Cranelift,
        _ => return Err("backend unavailable".into()),
    };
    let samples: usize = args[2].parse()?;
    let iterations: usize = args[3].parse()?;
    if !(1..=1000).contains(&samples) || !(1..=10000).contains(&iterations) {
        return Err("samples 1..1000, iterations 1..10000".into());
    }
    let report = Report {
        schema: "wasmd.observer-cost.v1",
        os: std::env::consts::OS,
        arch: std::env::consts::ARCH,
        profile: if cfg!(debug_assertions) {
            "debug"
        } else {
            "release"
        },
        backend: backend.as_str(),
        samples,
        iterations,
        warmups: 3,
        notes: "Fixed phase/mode order; 3 excluded warmups. Raw batch nanoseconds include black_box/result checks and temporary drops. Percentiles are batch averages, not invocation tail latency. Compile excludes WAT encoding; instantiate/call exclude compile. GC/pool work is empty-state accounting, not reclamation or allocation throughput. Export is fixed-schema visitor, not network/SDK/JSON I/O. Off is current binary with hooks disabled, not historical hook-free runtime. No timing thresholds or zero-overhead claims.",
        measurements: observer_measure::measure(backend, samples, iterations),
    };
    std::fs::write(&args[0], serde_json::to_vec_pretty(&report)?)?;
    println!("wrote {} cells", report.measurements.len());
    Ok(())
}
