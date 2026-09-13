use super::{Frame, Report, bounded_json, dump};
use serde_json::Value;
use std::io;

struct Fails;
impl io::Write for Fails {
    fn write(&mut self, _: &[u8]) -> io::Result<usize> {
        Err(io::ErrorKind::BrokenPipe.into())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn report() -> Report {
    Report {
        schema: "wasmd.diagnostics.v1",
        scope: "core-continuation",
        origin: "trap",
        frames: Vec::new(),
        omitted_frames: 0,
        allocation_failed: false,
        locations: "ok",
        name_error: None,
        source_error: None,
        coredump: None,
    }
}
fn frame(kind: &'static str, code_offset: Option<u32>) -> Frame {
    Frame {
        kind,
        module: Some(0),
        function: Some(42),
        instruction: None,
        offset: None,
        code_offset,
        name: None,
        source: None,
    }
}

#[test]
fn serialization_limits_include_escaped_unicode_and_human_write_failures_are_fallible() {
    let label = "private\u{9b}\u{202e}\u{1f600}\u{1b}\n";
    let mut r = report();
    let mut f = frame("wasm", Some(1));
    f.name = Some(label.to_owned());
    r.frames.push(f);
    let bytes = bounded_json(&r, 65536).unwrap();
    assert!(bytes.is_ascii());
    assert!(!bytes.contains(&0x1b));
    let decoded: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(decoded["frames"][0]["name"], label);
    assert!(bounded_json(&r, bytes.len()).is_ok());
    assert!(bounded_json(&r, bytes.len() - 1).is_err());
    assert!(r.write_human(&mut Fails).is_err());
}

#[test]
fn dump_budgets_are_exact_and_unknown_frames_are_omitted_not_pc_zero() {
    let mut r = report();
    r.omitted_frames = 4;
    r.frames.push(frame("host", None));
    r.frames.push(frame("native", None));
    r.frames
        .extend((0..128).map(|n| frame("wasm", Some(n + 1))));
    let full = dump::encode(&r, 65536).unwrap();
    assert_eq!(dump::encode(&r, full.len()).unwrap(), full);
    let reduced = dump::encode(&r, full.len() - 1).unwrap();
    assert!(reduced.len() < full.len());
    let mut found = false;
    for payload in wasmparser::Parser::new(0).parse_all(&reduced) {
        if let wasmparser::Payload::CustomSection(section) = payload.unwrap() {
            if section.name() == "wasmd.coredump" {
                let metadata: Value = serde_json::from_slice(section.data()).unwrap();
                assert!(metadata["omitted_frames"].as_u64().unwrap() > 6);
                found = true;
            }
            if let wasmparser::KnownCustom::CoreDumpStack(stack) = section.as_known() {
                assert!(stack.frames.iter().all(|f| f.codeoffset != 0));
                assert!(stack.frames.len() < 128);
            }
        }
    }
    assert!(found);
    assert!(dump::encode(&r, 0).is_err());
}

#[test]
#[ignore = "release diagnostic cost evidence; requires explicit output environment variable"]
fn diagnostic_encoding_cost_evidence() {
    use std::{hint::black_box, time::Instant};
    assert!(!cfg!(debug_assertions), "measure with --release");
    let path = std::env::var("WASMD_DIAGNOSTICS_BENCH_OUTPUT").expect("explicit output path");
    let mut cells = Vec::new();
    for count in [0, 8, 128] {
        for names in [false, true] {
            let mut r = report();
            r.frames = (0..count)
                .map(|n| {
                    let mut f = frame("wasm", Some(n + 1));
                    if names {
                        f.name = Some("private_function_\u{4e2d}\u{6587}_\u{202e}".into());
                    }
                    f
                })
                .collect();
            for phase in ["json", "dump"] {
                let encode = || {
                    if phase == "json" {
                        bounded_json(black_box(&r), 65536).unwrap()
                    } else {
                        dump::encode(black_box(&r), 65536).unwrap()
                    }
                };
                let expected_bytes = encode().len();
                let mut samples = Vec::new();
                for sample in 0..33 {
                    let start = Instant::now();
                    for _ in 0..100 {
                        assert_eq!(black_box(encode()).len(), expected_bytes);
                    }
                    let elapsed = u64::try_from(start.elapsed().as_nanos()).unwrap();
                    if sample >= 3 {
                        samples.push(elapsed);
                    }
                }
                cells.push(
                    serde_json::json!({"phase":phase,"frames":count,"names":names,
                    "iterations":100,"elapsed_ns":samples,"encoded_bytes":expected_bytes}),
                );
            }
        }
    }
    let value = serde_json::json!({"schema_version":1,"profile":"release","samples":30,"warmups":3,
        "notes":"Synthetic prepared report. Timing includes encoding, byte checks and dropping output, excludes capture, report construction, source/name parsing, process startup, file writes and sync. Raw values are 100-operation batch nanoseconds, not single-request latency.","measurements":cells});
    std::fs::write(path, serde_json::to_vec_pretty(&value).unwrap()).unwrap();
}
