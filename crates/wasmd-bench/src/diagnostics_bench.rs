//! M23.6: observational diagnostic costs with deterministic semantic checks.
mod diagnostics_measure;
use diagnostics_measure::{Measurement, measure};
use serde::Serialize;
use wasmd::ExecutionBackend;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
struct Options {
    path: String,
    fixture: String,
    samples: usize,
    iterations: usize,
    backend: ExecutionBackend,
}
impl Options {
    fn parse(args: &[String]) -> Result<Self> {
        if !(2..=5).contains(&args.len()) {
            return Err("usage: wasmd-diagnostics-bench OUTPUT.json RUST.wasm [SAMPLES=30] [ITERATIONS=100] [interpreter|cranelift]".into());
        }
        let samples = args.get(2).map_or(Ok(30), |s| s.parse::<usize>())?;
        let iterations = args.get(3).map_or(Ok(100), |s| s.parse::<usize>())?;
        if !(1..=1000).contains(&samples) || !(1..=10000).contains(&iterations) {
            return Err("samples: 1..1000; iterations: 1..10000".into());
        }
        let backend = match args.get(4).map_or("interpreter", String::as_str) {
            "interpreter" => ExecutionBackend::Interpreter,
            #[cfg(feature = "cranelift")]
            "cranelift" => ExecutionBackend::Cranelift,
            _ => return Err("unsupported backend (Cranelift needs its feature)".into()),
        };
        Ok(Self {
            path: args[0].clone(),
            fixture: args[1].clone(),
            samples,
            iterations,
            backend,
        })
    }
}

#[derive(Serialize)]
struct Report {
    schema_version: u32,
    os: &'static str,
    arch: &'static str,
    profile: &'static str,
    backend: &'static str,
    rustc: String,
    git_head: String,
    samples: usize,
    iterations: usize,
    warmups: usize,
    workload_depth: usize,
    fixture_bytes: usize,
    notes: &'static str,
    measurements: Vec<Measurement>,
}
fn command(program: &str, args: &[&str]) -> Result<String> {
    let output = std::process::Command::new(program).args(args).output()?;
    if !output.status.success() {
        return Err(format!("{program} failed").into());
    }
    Ok(String::from_utf8(output.stdout)?.trim().to_owned())
}
fn main() -> Result<()> {
    let options = Options::parse(&std::env::args().skip(1).collect::<Vec<_>>())?;
    let fixture = std::fs::read(&options.fixture)?;
    let measurements = measure(
        options.backend,
        options.samples,
        options.iterations,
        &fixture,
    );
    let report = Report {
        schema_version: 1,
        os: std::env::consts::OS,
        arch: std::env::consts::ARCH,
        profile: if cfg!(debug_assertions) {
            "debug"
        } else {
            "release"
        },
        backend: options.backend.as_str(),
        rustc: command("rustc", &["-vV"])?,
        git_head: command("git", &["rev-parse", "HEAD"])?,
        samples: options.samples,
        iterations: options.iterations,
        warmups: 3,
        workload_depth: 32,
        fixture_bytes: fixture.len(),
        notes: "Fixed order within each process; 3 excluded warmups. Raw timings are batch nanoseconds; percentiles are batch averages per operation, not individual invocation tail latency. Compile/cache and DWARF parse use one operation per sample; all phases include result checks, black_box and dropping temporary results. Compile/cache exclude WAT encoding; invocation excludes compile/link but includes fuel reset and diagnostic replacement. Counts are logical storage, not allocations or RSS. Backend coverage is per whole module; trap chain falls back, success can be native. No timing thresholds or universal speedup claims.",
        measurements,
    };
    std::fs::write(&options.path, serde_json::to_vec_pretty(&report)?)?;
    println!(
        "wrote {} ({} cells)",
        options.path,
        report.measurements.len()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::Options;
    #[test]
    fn argument_limits_reject_unbounded_work() {
        for args in [
            vec![],
            vec!["out"],
            vec!["out", "fixture", "0"],
            vec!["out", "fixture", "1001"],
            vec!["out", "fixture", "1", "10001"],
            vec!["out", "fixture", "1", "1", "unknown"],
        ] {
            assert!(
                Options::parse(&args.into_iter().map(str::to_owned).collect::<Vec<_>>()).is_err()
            );
        }
    }
}
