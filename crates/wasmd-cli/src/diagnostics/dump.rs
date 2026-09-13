//! Redacted partial WebAssembly tool-conventions coredump, not a process image.
use super::Report;
use serde_json::json;
use std::{fs::OpenOptions, io::Write, path::Path};

pub(super) fn encode(report: &Report, limit: usize) -> Result<Vec<u8>, ()> {
    // The convention has no opaque-host or missing-PC frame encoding. Do not turn these
    // boundaries into fabricated module/function/PC zero frames.
    let frames: Vec<_> = report
        .frames
        .iter()
        .filter_map(|frame| {
            (frame.module == Some(0)).then_some(())?;
            Some((frame.function?, frame.code_offset?))
        })
        .collect();
    let total = report.omitted_frames + report.frames.len();
    let mut best = container(&[], total, report);
    if best.len() > limit {
        return Err(());
    }
    let mut low = 0;
    let mut high = frames.len();
    while low < high {
        let count = low + (high - low).div_ceil(2);
        let candidate = container(&frames[..count], total - count, report);
        if candidate.len() <= limit {
            low = count;
            best = candidate;
        } else {
            high = count - 1;
        }
    }
    Ok(best)
}

fn container(frames: &[(u32, u32)], omitted: usize, report: &Report) -> Vec<u8> {
    let mut bytes = b"\0asm\x01\0\0\0".to_vec();
    let mut process = vec![0];
    name(&mut process, "wasmd-redacted");
    section(&mut bytes, "core", &process);
    let mut modules = vec![1, 0]; // one module, version 0
    name(&mut modules, "module-0");
    section(&mut bytes, "coremodules", &modules);
    section(&mut bytes, "coreinstances", &[1, 0, 0, 0, 0]); // one instance; no captured memory/globals
    let mut stack = vec![0];
    name(&mut stack, "main");
    leb(
        &mut stack,
        u32::try_from(frames.len()).expect("bounded frames"),
    );
    for (function, offset) in frames {
        stack.extend([0, 0]); // frame version 0, instance 0
        leb(&mut stack, *function);
        leb(&mut stack, *offset);
        stack.extend([0, 0]); // local and operand vectors deliberately omitted
    }
    section(&mut bytes, "corestack", &stack);
    let metadata = json!({
        "schema": "wasmd.coredump.v1", "partial": true, "scope": "core-continuation",
        "origin": report.origin, "guest_state": "omitted", "labels": "redacted",
        "omitted_frames": omitted, "allocation_failed": report.allocation_failed,
        "code_offset_base": "function-body",
    })
    .to_string();
    section(&mut bytes, "wasmd.coredump", metadata.as_bytes());
    bytes
}

fn leb(bytes: &mut Vec<u8>, mut value: u32) {
    loop {
        let byte = u8::try_from(value & 127).expect("seven bits");
        value >>= 7;
        bytes.push(byte | if value == 0 { 0 } else { 128 });
        if value == 0 {
            return;
        }
    }
}
fn name(bytes: &mut Vec<u8>, name: &str) {
    leb(bytes, u32::try_from(name.len()).expect("fixed name"));
    bytes.extend_from_slice(name.as_bytes());
}
fn section(bytes: &mut Vec<u8>, label: &str, data: &[u8]) {
    let mut payload = Vec::new();
    name(&mut payload, label);
    payload.extend_from_slice(data);
    bytes.push(0);
    leb(
        bytes,
        u32::try_from(payload.len()).expect("bounded section"),
    );
    bytes.extend(payload);
}

pub(super) fn save_new(path: &Path, bytes: &[u8]) -> &'static str {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = match options.open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => return "exists",
        Err(_) => return "open_failed",
    };
    // Never remove by path on failure: it could have been replaced by another actor.
    // A newly created partial file may remain; the status explicitly warns the caller.
    if file
        .write_all(bytes)
        .and_then(|()| file.sync_all())
        .is_err()
    {
        return "write_failed_partial_file";
    }
    "written"
}
