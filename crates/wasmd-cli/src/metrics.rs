//! Explicit run-only terminal metrics. No exporters run in guest callbacks or Drop.
use crate::CliError;
use serde::Serialize;
use std::{
    ffi::OsString,
    fs::{File, OpenOptions},
    io::{self, Write},
    path::PathBuf,
};
use wasmd::ObserverHandle;
use wasmd_observability::{METRIC_DEFINITIONS, Metrics, Snapshot};

const MAX_BYTES: usize = 256 * 1024;
#[derive(Default)]
pub(super) struct Options {
    path: Option<PathBuf>,
    events: Option<usize>,
}
impl Options {
    pub fn parse(&mut self, args: &[OsString], index: &mut usize) -> Result<bool, CliError> {
        let option = args[*index].to_string_lossy();
        if !matches!(option.as_ref(), "--metrics" | "--metrics-events") {
            return Ok(false);
        }
        let value = args
            .get(*index + 1)
            .ok_or_else(|| CliError::usage(format!("missing value for {option}")))?;
        if option == "--metrics" {
            if self.path.is_some() || value.is_empty() || value == "-" {
                return Err(CliError::usage(
                    "--metrics requires one nonempty file path, not stdout (-)",
                ));
            }
            self.path = Some(PathBuf::from(value));
        } else {
            if self.events.is_some() {
                return Err(CliError::usage("duplicate --metrics-events"));
            }
            self.events = Some(
                value
                    .to_string_lossy()
                    .parse::<usize>()
                    .ok()
                    .filter(|n| *n <= 10_000_000)
                    .ok_or_else(|| CliError::usage("--metrics-events must be in 0..=10000000"))?,
            );
        }
        *index += 2;
        Ok(true)
    }
    pub fn start(self) -> Result<Option<Session>, CliError> {
        let Some(path) = self.path else {
            if self.events.is_some() {
                return Err(CliError::usage("--metrics-events requires --metrics"));
            }
            return Ok(None);
        };
        // Exclusive creation rejects existing input/output paths, hardlinks and symlinks.
        // Parent directory permissions and guest preopens remain the application's policy.
        let mut open = OpenOptions::new();
        open.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            open.mode(0o600);
        }
        let file = open.open(path).map_err(|_| {
            CliError::input(
                "cannot create metrics file (must be new in an existing writable directory)",
            )
        })?;
        if !file
            .metadata()
            .map_err(|_| CliError::input("cannot inspect metrics target"))?
            .is_file()
        {
            return Err(CliError::input("metrics target must be a regular file"));
        }
        Ok(Some(Session {
            file,
            metrics: Metrics::new(self.events.unwrap_or(100_000)),
        }))
    }
}
pub(super) struct Session {
    file: File,
    metrics: Metrics,
}
impl Session {
    pub fn observer(&self) -> ObserverHandle {
        self.metrics.observer()
    }
    pub fn finish(mut self) -> io::Result<()> {
        write_snapshot(&self.metrics.snapshot(), &mut self.file)?;
        self.file.sync_all()
    }
}
#[derive(Serialize)]
struct Point {
    name: &'static str,
    unit: &'static str,
    operation: &'static str,
    artifact: &'static str,
    outcome: &'static str,
    le: &'static str,
    reason: &'static str,
    value: u64,
}
#[derive(Serialize)]
struct Report {
    schema: &'static str,
    scope: &'static str,
    temporality: &'static str,
    complete: bool,
    points: Vec<Point>,
}
fn encode(snapshot: &Snapshot) -> io::Result<Vec<u8>> {
    let mut points = Vec::with_capacity(683);
    snapshot.visit(|p| {
        points.push(Point {
            name: METRIC_DEFINITIONS[p.metric].name,
            unit: METRIC_DEFINITIONS[p.metric].unit,
            operation: p.operation,
            artifact: p.artifact,
            outcome: p.outcome,
            le: p.le,
            reason: p.reason,
            value: p.value,
        });
    });
    let report = Report {
        schema: "wasmd.metrics.v1",
        scope: "run-terminal",
        temporality: "lossy-cumulative-and-latest-gauges",
        complete: true,
        points,
    };
    let mut writer = Bounded { bytes: Vec::new() };
    serde_json::to_writer(&mut writer, &report)?;
    writer.write_all(b"\n")?;
    Ok(writer.bytes)
}
struct Bounded {
    bytes: Vec<u8>,
}
fn write_snapshot(snapshot: &Snapshot, output: &mut impl Write) -> io::Result<()> {
    output.write_all(&encode(snapshot)?)
}
impl Write for Bounded {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > MAX_BYTES.saturating_sub(self.bytes.len()) {
            return Err(io::Error::other("metrics byte limit"));
        }
        self.bytes
            .try_reserve(bytes.len())
            .map_err(|_| io::Error::other("metrics allocation"))?;
        self.bytes.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn export_io_failure_is_returned_without_touching_collector_health() {
        struct Full;
        impl Write for Full {
            fn write(&mut self, _: &[u8]) -> io::Result<usize> {
                Err(io::Error::other("disk full"))
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let metrics = Metrics::new(1);
        assert!(write_snapshot(&metrics.snapshot(), &mut Full).is_err());
        assert_eq!(metrics.snapshot().delivery.attempted, 0);
        assert!(!metrics.snapshot().delivery.panicked);
    }
    #[test]
    fn snapshot_encoding_and_writer_are_bounded() {
        let mut snapshot = Metrics::new(0).snapshot();
        snapshot.fuel_remaining = Some(u64::MAX);
        let bytes = encode(&snapshot).unwrap();
        assert!(bytes.len() <= MAX_BYTES);
        let value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(value["schema"], "wasmd.metrics.v1");
        assert_eq!(value["points"].as_array().unwrap().len(), 659);
        let mut writer = Bounded {
            bytes: vec![0; MAX_BYTES],
        };
        assert!(writer.write_all(b"x").is_err());
        assert_eq!(writer.bytes.len(), MAX_BYTES);
    }
}
