//! M23.5 process contracts; dump validation uses the independent wasmparser reader.
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::atomic::{AtomicUsize, Ordering},
};

struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "wasmd-m23-5-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
    fn source(&self, source: &str) -> PathBuf {
        let path = self.0.join("private-input.wat");
        fs::write(&path, source).unwrap();
        path
    }
    fn dump(&self) -> PathBuf {
        self.0.join("private-dump.wasm")
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn run(path: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_wasmd"))
        .arg("run")
        .arg(path)
        .args(args)
        .output()
        .unwrap()
}
fn error(output: &Output, status: i32) -> Value {
    assert_eq!(
        output.status.code(),
        Some(status),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stderr).unwrap()
}
const TRAP: &str = r#"(module
    (memory 1) (data (i32.const 0) "GUEST_MEMORY_SECRET")
    (global i64 (i64.const 987654321))
    (func $private_leaf (local i64) nop unreachable)
    (func $private_caller (export "_start") call $private_leaf))"#;

#[test]
fn default_output_is_unchanged_and_trace_is_numeric_without_labels() {
    let f = Fixture::new();
    let path = f.source(TRAP);
    let plain = run(&path, &["--json"]);
    let base = error(&plain, 6);
    assert!(base.get("diagnostics").is_none());
    assert_eq!(base.as_object().unwrap().len(), 3);
    let output = run(&path, &["--backtrace", "--json"]);
    let traced = error(&output, 6);
    assert_eq!(traced["code"], base["code"]);
    assert_eq!(traced["message"], base["message"]);
    let trace = &traced["diagnostics"];
    assert_eq!(trace["schema"], "wasmd.diagnostics.v1");
    assert_eq!(trace["frames"].as_array().unwrap().len(), 2);
    assert_eq!(trace["frames"][0]["function"], 0);
    assert_eq!(trace["frames"][1]["function"], 1);
    assert!(trace["frames"][0]["offset"].is_u64());
    let encoded = trace.to_string();
    for secret in [
        "private",
        "GUEST_MEMORY_SECRET",
        "987654321",
        "locals",
        "environment",
    ] {
        assert!(!encoded.contains(secret));
    }
}

#[test]
fn name_labels_are_explicit_and_terminal_controls_are_escaped() {
    let f = Fixture::new();
    let path = f.source(
        r#"(module
        (@custom "name" "\01\08\01\00\05a\1b[2J")
        (func (export "_start") unreachable))"#,
    );
    let output = run(&path, &["--backtrace", "--debug-names", "--json"]);
    let e = error(&output, 6);
    assert_eq!(e["diagnostics"]["frames"][0]["name"], "a\u{1b}[2J");
    assert!(!output.stderr.contains(&0x1b));
    let human = run(&path, &["--backtrace", "--debug-names"]);
    assert_eq!(human.status.code(), Some(6));
    assert!(!human.stderr.contains(&0x1b));
    assert!(String::from_utf8_lossy(&human.stderr).contains("wasmd backtrace:"));
}

#[test]
fn frame_and_serialized_byte_limits_truncate_without_replacing_trap() {
    let f = Fixture::new();
    let path = f.source(r#"(module (func $recurse (export "_start") call $recurse))"#);
    for frames in ["0", "3", "1024"] {
        let output = run(
            &path,
            &[
                "--backtrace",
                "--backtrace-frames",
                frames,
                "--max-call-depth",
                "64",
                "--diagnostic-bytes",
                "1024",
                "--json",
            ],
        );
        let e = error(&output, 6);
        let report = &e["diagnostics"];
        assert!(report["frames"].as_array().unwrap().len() <= frames.parse::<usize>().unwrap());
        assert!(report["omitted_frames"].as_u64().unwrap() > 0);
        assert!(serde_json::to_vec(report).unwrap().len() <= 1024);
        assert_eq!(e["code"], "WASMD_CLI_TRAP");
    }
    let output = run(
        &path,
        &[
            "--backtrace",
            "--max-call-depth",
            "64",
            "--diagnostic-bytes",
            "512",
            "--json",
        ],
    );
    let e = error(&output, 6);
    assert!(serde_json::to_vec(&e["diagnostics"]).unwrap().len() <= 512);
    assert!(e["diagnostics"]["frames"].as_array().unwrap().is_empty());
}

fn inspect_dump(bytes: &[u8]) -> (Vec<wasmparser::CoreDumpStackFrame>, Value) {
    use wasmparser::{KnownCustom, Parser, Payload};
    wasmparser::Validator::new().validate_all(bytes).unwrap();
    let mut frames = None;
    let mut metadata = None;
    let mut sections = Vec::new();
    for payload in Parser::new(0).parse_all(bytes) {
        match payload.unwrap() {
            Payload::Version { .. } | Payload::End(_) => (),
            Payload::CustomSection(section) => {
                sections.push(section.name());
                match section.as_known() {
                    KnownCustom::CoreDump(process) => assert_eq!(process.name, "wasmd-redacted"),
                    KnownCustom::CoreDumpModules(modules) => {
                        assert_eq!(modules.modules, vec!["module-0"]);
                    }
                    KnownCustom::CoreDumpInstances(instances) => {
                        assert_eq!(instances.instances.len(), 1);
                        assert!(instances.instances[0].memories.is_empty());
                        assert!(instances.instances[0].globals.is_empty());
                    }
                    KnownCustom::CoreDumpStack(stack) => {
                        assert_eq!(stack.name, "main");
                        frames = Some(stack.frames);
                    }
                    _ => {
                        assert_eq!(section.name(), "wasmd.coredump");
                        metadata = Some(serde_json::from_slice(section.data()).unwrap());
                    }
                }
            }
            _ => panic!("dump must contain only custom sections, no guest state or code"),
        }
    }
    assert_eq!(
        sections,
        [
            "core",
            "coremodules",
            "coreinstances",
            "corestack",
            "wasmd.coredump"
        ]
    );
    (frames.unwrap(), metadata.unwrap())
}

#[test]
fn dumps_interoperate_and_never_capture_guest_state_or_labels() {
    let f = Fixture::new();
    let path = f.source(TRAP);
    let dump = f.dump();
    let output = run(
        &path,
        &[
            "--coredump",
            dump.to_str().unwrap(),
            "--debug-names",
            "--json",
        ],
    );
    let e = error(&output, 6);
    assert_eq!(e["diagnostics"]["coredump"], "written");
    let bytes = fs::read(&dump).unwrap();
    assert!(bytes.len() <= 65536);
    let (frames, metadata) = inspect_dump(&bytes);
    assert_eq!(frames.len(), 2);
    assert_eq!(metadata["partial"], true);
    assert_eq!(metadata["guest_state"], "omitted");
    assert_eq!(metadata["labels"], "redacted");
    assert_eq!(metadata["omitted_frames"], 0);
    for (index, frame) in frames.iter().enumerate() {
        assert_eq!(
            u64::from(frame.funcidx),
            e["diagnostics"]["frames"][index]["function"]
                .as_u64()
                .unwrap()
        );
        assert_eq!(
            u64::from(frame.codeoffset),
            e["diagnostics"]["frames"][index]["code_offset"]
                .as_u64()
                .unwrap()
        );
        assert_eq!(frame.instanceidx, 0);
        assert!(frame.locals.is_empty() && frame.stack.is_empty());
    }
    // Local vector (one i64 local) occupies three bytes, then nop, then unreachable.
    assert_eq!(frames[0].codeoffset, 4);
    let text = String::from_utf8_lossy(&bytes);
    for secret in ["private", "GUEST_MEMORY_SECRET", "987654321"] {
        assert!(!text.contains(secret));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(dump).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
}

#[test]
fn dump_budget_and_filesystem_failures_preserve_the_error_and_existing_files() {
    let f = Fixture::new();
    let path = f.source(TRAP);
    let dump = f.dump();
    let e = error(
        &run(
            &path,
            &[
                "--coredump",
                dump.to_str().unwrap(),
                "--coredump-bytes",
                "0",
                "--json",
            ],
        ),
        6,
    );
    assert_eq!(e["diagnostics"]["coredump"], "byte_limit");
    assert!(!dump.exists());
    fs::write(&dump, b"DO_NOT_OVERWRITE").unwrap();
    let e = error(
        &run(&path, &["--coredump", dump.to_str().unwrap(), "--json"]),
        6,
    );
    assert_eq!(e["diagnostics"]["coredump"], "exists");
    assert_eq!(fs::read(&dump).unwrap(), b"DO_NOT_OVERWRITE");
    let missing = f.0.join("not-created/dump.wasm");
    let e = error(
        &run(&path, &["--coredump", missing.to_str().unwrap(), "--json"]),
        6,
    );
    assert_eq!(e["diagnostics"]["coredump"], "open_failed");
    assert!(!missing.parent().unwrap().exists());
}

#[test]
fn successful_calls_and_wasi_process_exit_never_write_dumps() {
    let f = Fixture::new();
    let dump = f.dump();
    let path = f.source(r#"(module (func (export "_start")))"#);
    assert!(
        run(
            &path,
            &["--backtrace", "--coredump", dump.to_str().unwrap()]
        )
        .status
        .success()
    );
    assert!(!dump.exists());
    for status in [0, 7] {
        let path = f.source(&format!(
            r#"(module
            (import "wasi_snapshot_preview1" "proc_exit" (func $exit (param i32)))
            (func (export "_start") i32.const {status} call $exit))"#
        ));
        let output = run(
            &path,
            &["--backtrace", "--coredump", dump.to_str().unwrap()],
        );
        assert_eq!(output.status.code(), Some(status));
        assert!(output.stderr.is_empty());
        assert!(!dump.exists());
    }
}

#[test]
fn start_traps_are_captured_but_link_and_api_errors_do_not_fabricate_frames() {
    let f = Fixture::new();
    let dump = f.dump();
    let path = f.source("(module (func $start unreachable) (start $start))");
    let e = error(
        &run(
            &path,
            &[
                "--backtrace",
                "--coredump",
                dump.to_str().unwrap(),
                "--json",
            ],
        ),
        5,
    );
    assert_eq!(e["code"], "WASMD_CLI_LINK");
    assert_eq!(e["diagnostics"]["frames"].as_array().unwrap().len(), 1);
    assert_eq!(e["diagnostics"]["coredump"], "written");
    fs::remove_file(&dump).unwrap();
    for (source, status) in [
        (r#"(module (import "unknown" "host" (func)))"#, 5),
        ("(module)", 6),
    ] {
        let path = f.source(source);
        let e = error(
            &run(
                &path,
                &[
                    "--backtrace",
                    "--coredump",
                    dump.to_str().unwrap(),
                    "--json",
                ],
            ),
            status,
        );
        assert_eq!(e["diagnostics"]["origin"], "unavailable");
        assert!(e["diagnostics"]["frames"].as_array().unwrap().is_empty());
        assert_eq!(e["diagnostics"]["coredump"], "unavailable");
        assert!(!dump.exists());
    }
}

#[test]
fn bad_metadata_is_nonfatal_and_components_and_invalid_options_are_explicit() {
    let f = Fixture::new();
    let path = f.source(r#"(module (@custom "name" "\ff") (@custom ".debug_info" "\ff") (func (export "_start") unreachable))"#);
    let e = error(&run(&path, &["--backtrace", "--debug-names", "--json"]), 6);
    assert!(e["diagnostics"]["name_error"].is_string());
    assert_eq!(e["diagnostics"]["source_error"], "missing_debug_info");
    assert_eq!(e["diagnostics"]["frames"].as_array().unwrap().len(), 1);
    for args in [
        vec!["--debug-names"],
        vec!["--backtrace", "--backtrace-frames", "1025"],
        vec!["--backtrace", "--diagnostic-bytes", "511"],
        vec!["--coredump"],
        vec!["--backtrace", "--coredump-bytes", "16777217"],
        vec!["--backtrace", "--backtrace-frames", "-1"],
    ] {
        assert_eq!(run(&path, &args).status.code(), Some(2));
    }
    let path = f.source("(component)");
    let e = error(&run(&path, &["--backtrace", "--json"]), 2);
    assert!(e["message"].as_str().unwrap().contains("Core module"));
}

#[test]
fn real_rust_source_labels_are_only_emitted_when_requested() {
    let Ok(path) = std::env::var("WASMD_DWARF_FIXTURE") else {
        return;
    };
    let output = run(
        Path::new(&path),
        &[
            "--invoke",
            "debug_trap",
            "--backtrace",
            "--debug-names",
            "--json",
        ],
    );
    let e = error(&output, 6);
    let frames = e["diagnostics"]["frames"].as_array().unwrap();
    assert!(frames.iter().any(|frame| {
        frame["source"]["file"]
            .as_str()
            .is_some_and(|file| file.ends_with("dwarf_trap.rs"))
            && frame["source"]["line"] == 9
    }));
    let e = error(
        &run(
            Path::new(&path),
            &["--invoke", "debug_trap", "--backtrace", "--json"],
        ),
        6,
    );
    assert!(!e["diagnostics"].to_string().contains("dwarf_trap.rs"));
}

#[test]
fn fuel_timeout_and_exception_traces_preserve_failure_origin() {
    let f = Fixture::new();
    for (source, options, origin) in [
        (
            r#"(module (func (export "_start") loop br 0 end))"#,
            vec!["--fuel", "10"],
            "trap",
        ),
        (
            r#"(module (func (export "_start") loop br 0 end))"#,
            vec!["--timeout-ms", "1"],
            "trap",
        ),
        (
            r#"(module (tag $e) (func (export "_start") throw $e))"#,
            vec![],
            "exception",
        ),
    ] {
        let path = f.source(source);
        let mut options = options;
        options.extend(["--backtrace", "--json"]);
        let e = error(&run(&path, &options), 6);
        assert_eq!(e["diagnostics"]["origin"], origin);
        assert_eq!(e["code"], "WASMD_CLI_TRAP");
        assert!(!e["diagnostics"]["frames"].as_array().unwrap().is_empty());
    }
}

#[test]
fn concurrent_dump_creators_have_only_one_winner() {
    let f = Fixture::new();
    let path = f.source(TRAP);
    let dump = f.dump();
    let command = || {
        let mut c = Command::new(env!("CARGO_BIN_EXE_wasmd"));
        c.arg("run")
            .arg(&path)
            .arg("--coredump")
            .arg(&dump)
            .arg("--json")
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        c.spawn().unwrap()
    };
    let first = command();
    let second = command();
    let a = error(&first.wait_with_output().unwrap(), 6);
    let b = error(&second.wait_with_output().unwrap(), 6);
    let mut outcomes = [
        a["diagnostics"]["coredump"].as_str().unwrap(),
        b["diagnostics"]["coredump"].as_str().unwrap(),
    ];
    outcomes.sort_unstable();
    assert_eq!(outcomes, ["exists", "written"]);
    inspect_dump(&fs::read(dump).unwrap());
}
