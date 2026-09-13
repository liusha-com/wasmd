//! Explicit, bounded Core CLI diagnostics. Never serializes guest state or Trap text.
mod dump;
#[cfg(test)]
mod tests;

use crate::CliError;
use serde::Serialize;
use std::{ffi::OsString, io, path::PathBuf};
use wasmd::{BacktraceConfig, BacktraceFrameKind, BacktraceOrigin, Module, Store};

#[derive(Debug)]
pub(super) struct Options {
    pub backtrace: bool,
    pub names: bool,
    pub dump: Option<PathBuf>,
    frames: usize,
    bytes: usize,
    dump_bytes: usize,
    limits_requested: bool,
}
impl Default for Options {
    fn default() -> Self {
        Self {
            backtrace: false,
            names: false,
            dump: None,
            frames: 128,
            bytes: 64 * 1024,
            dump_bytes: 64 * 1024,
            limits_requested: false,
        }
    }
}
impl Options {
    pub fn enabled(&self) -> bool {
        self.backtrace || self.dump.is_some()
    }
    pub fn capture_config(&self) -> Option<BacktraceConfig> {
        self.enabled().then_some(BacktraceConfig {
            max_frames: self.frames,
            max_bytes: 64 * 1024,
        })
    }
    pub fn parse(&mut self, args: &[OsString], index: &mut usize) -> Result<bool, CliError> {
        let option = args[*index].to_string_lossy();
        match option.as_ref() {
            "--backtrace" => self.backtrace = true,
            "--debug-names" => self.names = true,
            "--coredump" | "--backtrace-frames" | "--diagnostic-bytes" | "--coredump-bytes" => {
                let value = args
                    .get(*index + 1)
                    .ok_or_else(|| CliError::usage(format!("missing value for {option}")))?;
                match option.as_ref() {
                    "--coredump" => {
                        if value.is_empty() {
                            return Err(CliError::usage("--coredump requires a nonempty path"));
                        }
                        self.dump = Some(PathBuf::from(value));
                    }
                    "--backtrace-frames" => self.frames = limit(value, 0, 1024, &option)?,
                    "--diagnostic-bytes" => self.bytes = limit(value, 512, 1024 * 1024, &option)?,
                    _ => self.dump_bytes = limit(value, 0, 16 * 1024 * 1024, &option)?,
                }
                self.limits_requested |= option != "--coredump";
                *index += 1;
            }
            _ => return Ok(false),
        }
        *index += 1;
        Ok(true)
    }
    pub fn validate(&self) -> Result<(), CliError> {
        if !self.enabled() && (self.names || self.limits_requested) {
            return Err(CliError::usage(
                "diagnostic options require --backtrace or --coredump",
            ));
        }
        Ok(())
    }

    pub fn attach(&self, mut error: CliError, module: &Module, store: &Store) -> CliError {
        if !self.enabled() {
            return error;
        }
        let mut report = Report::new(module, store, self);
        if let Some(path) = &self.dump {
            report.coredump = Some(if store.last_backtrace().is_none() {
                "unavailable"
            } else {
                match dump::encode(&report, self.dump_bytes) {
                    Ok(bytes) => dump::save_new(path, &bytes),
                    Err(()) => "byte_limit",
                }
            });
        }
        // Account for escaped JSON bytes, not just label lengths. Reserve enough for status
        // fields while constructing frames; the final check is authoritative.
        error.diagnostics = report.bounded(self.bytes).map(Box::new);
        error
    }
}

fn limit(value: &OsString, min: usize, max: usize, option: &str) -> Result<usize, CliError> {
    value
        .to_string_lossy()
        .parse::<usize>()
        .ok()
        .filter(|n| (min..=max).contains(n))
        .ok_or_else(|| CliError::usage(format!("{option} must be an integer in {min}..={max}")))
}

#[derive(Debug, Serialize)]
pub(super) struct Report {
    schema: &'static str,
    scope: &'static str,
    origin: &'static str,
    frames: Vec<Frame>,
    omitted_frames: usize,
    allocation_failed: bool,
    locations: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    name_error: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    source_error: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    coredump: Option<&'static str>,
}

#[derive(Debug, Serialize)]
struct Frame {
    kind: &'static str,
    module: Option<u32>,
    function: Option<u32>,
    instruction: Option<u32>,
    offset: Option<usize>,
    code_offset: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    source: Option<Source>,
}

#[derive(Debug, Serialize)]
struct Source {
    file: String,
    directory: Option<String>,
    compilation_directory: Option<String>,
    line: Option<u64>,
    column: Option<u64>,
    discriminator: u64,
}

impl From<wasmd::SourceLocation<'_>> for Source {
    fn from(source: wasmd::SourceLocation<'_>) -> Self {
        Self {
            file: source.file.path.clone(),
            directory: source.file.directory.clone(),
            compilation_directory: source.file.compilation_directory.clone(),
            line: source.line,
            column: source.column,
            discriminator: source.discriminator,
        }
    }
}

impl Report {
    fn new(module: &Module, store: &Store, options: &Options) -> Self {
        let trace = store.last_backtrace();
        let mut result = Self {
            schema: "wasmd.diagnostics.v1",
            scope: "core-continuation",
            origin: trace.map_or("unavailable", |trace| match trace.origin() {
                BacktraceOrigin::Live => "live",
                BacktraceOrigin::Trap => "trap",
                BacktraceOrigin::Exception => "exception",
            }),
            frames: Vec::new(),
            omitted_frames: trace.map_or(0, wasmd::WasmBacktrace::omitted_frames),
            allocation_failed: trace.is_some_and(wasmd::WasmBacktrace::allocation_failed),
            locations: match module.execution_locations() {
                Some(Ok(_)) => "ok",
                Some(Err(e)) => e.code,
                None => "disabled",
            },
            name_error: None,
            source_error: None,
            coredump: None,
        };
        let Some(trace) = trace else {
            return result;
        };
        if trace.frames().is_empty() {
            return result;
        }
        let names = options
            .names
            .then(|| module.debug_metadata(wasmd::DebugMetadataConfig::default()));
        let sources = options
            .names
            .then(|| module.source_map(wasmd::SourceMapConfig::default()));
        result.name_error = names
            .as_ref()
            .and_then(|r| r.as_ref().err())
            .map(|e| e.code);
        result.source_error = sources
            .as_ref()
            .and_then(|r| r.as_ref().err())
            .map(|e| e.code);
        let names = names
            .as_ref()
            .and_then(|r| r.as_ref().ok())
            .and_then(|n| n.names.get(&1));
        let sources = sources.as_ref().and_then(|r| r.as_ref().ok());
        let mut remaining = options.bytes.saturating_sub(512);
        for (index, frame) in trace.frames().iter().enumerate() {
            let location = frame.location().filter(|loc| module.contains_location(loc));
            let function = location.and_then(|loc| u32::try_from(loc.function_index()).ok());
            let offset = location.and_then(|loc| module.instruction_offset(loc));
            let code_offset = function.zip(offset).and_then(|(func, offset)| {
                let body = module
                    .execution_locations()?
                    .ok()?
                    .function(func)?
                    .body_offset;
                u32::try_from(offset.checked_sub(body)?).ok()
            });
            let source = location.and_then(|loc| sources?.resolve(loc));
            let name = source
                .as_ref()
                .and_then(|s| s.function_name)
                .or_else(|| {
                    let names = names?;
                    names
                        .binary_search_by_key(&function?, |n| n.index)
                        .ok()
                        .map(|i| names[i].name.as_str())
                })
                .map(str::to_owned);
            let frame = Frame {
                kind: match frame.kind() {
                    BacktraceFrameKind::Wasm => "wasm",
                    BacktraceFrameKind::Native => "native",
                    BacktraceFrameKind::Host => "host",
                },
                module: location.map(|_| 0),
                function,
                instruction: location.and_then(wasmd::CoreLocation::instruction_index),
                offset,
                code_offset,
                name,
                source: source.map(Source::from),
            };
            if let Ok(bytes) = bounded_json(&frame, remaining) {
                remaining = remaining.saturating_sub(bytes.len() + 1);
                result.frames.push(frame);
            } else {
                result.omitted_frames += trace.frames().len() - index;
                break;
            }
        }
        result
    }

    fn bounded(mut self, bytes: usize) -> Option<Self> {
        loop {
            if bounded_json(&self, bytes).is_ok() {
                return Some(self);
            }
            self.frames.pop()?;
            self.omitted_frames += 1;
        }
    }

    pub fn write_human(&self, output: &mut impl io::Write) -> io::Result<()> {
        // JSON quoting escapes terminal controls in untrusted labels; one bounded diagnostic
        // line is shared with the machine-readable envelope.
        output.write_all(b"wasmd backtrace: ")?;
        self.serialize(&mut serde_json::Serializer::with_formatter(
            &mut *output,
            Ascii,
        ))?;
        output.write_all(b"\n")
    }
}

fn bounded_json(value: &impl Serialize, limit: usize) -> Result<Vec<u8>, serde_json::Error> {
    struct Writer {
        bytes: Vec<u8>,
        limit: usize,
    }
    impl io::Write for Writer {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            if bytes.len() > self.limit.saturating_sub(self.bytes.len()) {
                return Err(io::Error::other("diagnostic byte limit"));
            }
            self.bytes
                .try_reserve(bytes.len())
                .map_err(|_| io::Error::other("diagnostic allocation"))?;
            self.bytes.extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let mut writer = Writer {
        bytes: Vec::new(),
        limit,
    };
    value.serialize(&mut serde_json::Serializer::with_formatter(
        &mut writer,
        Ascii,
    ))?;
    Ok(writer.bytes)
}

struct Ascii;
impl serde_json::ser::Formatter for Ascii {
    fn write_string_fragment<W: io::Write + ?Sized>(
        &mut self,
        writer: &mut W,
        value: &str,
    ) -> io::Result<()> {
        for ch in value.chars() {
            if ch.is_ascii() {
                writer.write_all(&[u8::try_from(u32::from(ch)).expect("ASCII")])?;
            } else {
                for word in ch.encode_utf16(&mut [0; 2]) {
                    write!(writer, "\\u{word:04x}")?;
                }
            }
        }
        Ok(())
    }
}
