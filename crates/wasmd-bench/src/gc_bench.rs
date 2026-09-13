//! Deterministic GC work contracts with observational, separately timed release.
mod gc_measure;
mod gc_workloads;

use gc_measure::{Measurement, measure};
use gc_workloads::Workload;
use serde::Serialize;
use wasmd::{Config, Engine, ExecutionBackend, RuntimeConfig};

#[derive(Debug)]
struct Options {
    path: String,
    samples: usize,
    objects: u32,
    backend: ExecutionBackend,
}

impl Options {
    fn parse(args: &[String]) -> Result<Self, Box<dyn std::error::Error>> {
        if args.is_empty() || args.len() > 4 {
            return Err("usage: wasmd-gc-bench OUTPUT.json [SAMPLES=30] [OBJECTS=256] [interpreter|cranelift]".into());
        }
        let samples = args.get(1).map_or(Ok(30), |v| v.parse::<usize>())?;
        let objects = args.get(2).map_or(Ok(256), |v| v.parse::<u32>())?;
        if !(1..=1000).contains(&samples) || !(128..=4096).contains(&objects) || objects % 16 != 0 {
            return Err(
                "samples must be 1..=1000; objects must be a multiple of 16 in 128..=4096".into(),
            );
        }
        let backend = match args.get(3).map_or("interpreter", String::as_str) {
            "interpreter" => ExecutionBackend::Interpreter,
            #[cfg(feature = "cranelift")]
            "cranelift" => ExecutionBackend::Cranelift,
            _ => return Err("unsupported backend; cranelift requires --features cranelift".into()),
        };
        Ok(Self {
            path: args[0].clone(),
            samples,
            objects,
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
    git_status: String,
    unix_seconds: u64,
    available_parallelism: usize,
    objects: u32,
    samples: usize,
    warmups: usize,
    workload_wat: &'static str,
    notes: &'static str,
    measurements: Vec<Measurement>,
}

fn command(program: &str, args: &[&str]) -> Result<String, Box<dyn std::error::Error>> {
    let output = std::process::Command::new(program).args(args).output()?;
    if !output.status.success() {
        return Err(format!("{program} metadata command failed").into());
    }
    Ok(String::from_utf8(output.stdout)?.trim().to_owned())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let options = Options::parse(&std::env::args().skip(1).collect::<Vec<_>>())?;
    let engine = Engine::new(
        &Config::new()
            .with_execution_backend(options.backend)
            .with_runtime_config(RuntimeConfig {
                max_gc_objects: 8192,
                max_gc_bytes: 64 * 1024 * 1024,
                ..RuntimeConfig::default()
            }),
    );
    let module = engine.compile_text(gc_workloads::SOURCE)?;
    let mut measurements = Vec::new();
    for workload in Workload::ALL {
        for pooled in [false, true] {
            for batch in [0, 16, 64] {
                measurements.push(measure(
                    &engine,
                    &module,
                    workload,
                    pooled,
                    batch,
                    options.objects,
                    options.samples,
                ));
            }
        }
    }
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
        git_status: command("git", &["status", "--porcelain"])?,
        unix_seconds: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_secs(),
        available_parallelism: std::thread::available_parallelism()?.get(),
        objects: options.objects,
        samples: options.samples,
        warmups: gc_measure::WARMUPS,
        workload_wat: gc_workloads::SOURCE,
        notes: "Single-thread, fixed matrix order; warmups excluded. Compilation/linking and root/lifetime verification excluded from phase timers. Allocation includes host invocation overhead; teardown is separate. Collection wall includes budget assertions, timer/report overhead and explicit releases; release timing includes its pin-count assertion. Cleanup always drops roots and runs full GC, including retained rings/oversized objects. Logical bytes and idle Value capacity are not RSS. No timing threshold or universal speedup claim. Cranelift-selected GC functions use common-runtime fallback, not native GC lowering. Source SHA-256 provenance is emitted by benchmark-gc.ps1.",
        measurements,
    };
    std::fs::write(&options.path, serde_json::to_vec_pretty(&report)?)?;
    println!(
        "wrote {} ({} verified cells)",
        options.path,
        report.measurements.len()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options_reject_unbounded_or_ambiguous_runs() {
        for args in [
            vec![],
            vec!["out", "0"],
            vec!["out", "1001"],
            vec!["out", "1", "127"],
            vec!["out", "1", "129"],
            vec!["out", "1", "4097"],
            vec!["out", "1", "256", "unknown"],
            vec!["out", "1", "256", "interpreter", "extra"],
        ] {
            assert!(
                Options::parse(&args.into_iter().map(str::to_owned).collect::<Vec<_>>()).is_err()
            );
        }
        let defaults = Options::parse(&["out".to_owned()]).unwrap();
        assert_eq!((defaults.samples, defaults.objects), (30, 256));
    }

    #[test]
    fn every_matrix_cell_obeys_deterministic_work_and_lifetime_contracts() {
        let mut backends = vec![ExecutionBackend::Interpreter];
        #[cfg(feature = "cranelift")]
        backends.push(ExecutionBackend::Cranelift);
        for backend in backends.drain(..) {
            let engine = Engine::new(&Config::new().with_execution_backend(backend));
            let module = engine.compile_text(gc_workloads::SOURCE).unwrap();
            for workload in Workload::ALL {
                for pooled in [false, true] {
                    for batch in [0, 16, 64] {
                        let result = measure(&engine, &module, workload, pooled, batch, 128, 2);
                        let json = serde_json::to_value(result).unwrap();
                        assert_eq!(json["samples"].as_array().unwrap().len(), 2);
                    }
                }
            }
        }
    }
}
