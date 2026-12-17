//! M24.5 process-level terminal snapshot contracts, including error and WASI exits.
use serde_json::Value;
use std::{
    fs,
    path::PathBuf,
    process::{Command, Output},
    sync::atomic::{AtomicUsize, Ordering},
};
struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "wasmd-m24-5-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
    fn source(&self, source: &str) -> PathBuf {
        let path = self.0.join("PRIVATE_INPUT.wat");
        fs::write(&path, source).unwrap();
        path
    }
    fn output(&self) -> PathBuf {
        self.0.join("metrics.json")
    }
    fn run(&self, source: &str, args: &[&str], enabled: bool) -> Output {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_wasmd"));
        cmd.arg("run").arg(self.source(source)).args(args);
        if enabled {
            cmd.arg("--metrics").arg(self.output());
        }
        cmd.output().unwrap()
    }
    fn report(&self) -> Value {
        let bytes = fs::read(self.output()).unwrap();
        assert!(bytes.len() <= 256 * 1024);
        let value: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(value["schema"], "wasmd.metrics.v1");
        assert_eq!(value["complete"], true);
        assert!(value["points"].as_array().unwrap().len() <= 675);
        assert!(!String::from_utf8(bytes).unwrap().contains("PRIVATE"));
        value
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn gauge(report: &Value, suffix: &str) -> u64 {
    report["points"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == format!("wasmd.snapshot.{suffix}"))
        .unwrap()["value"]
        .as_u64()
        .unwrap()
}
fn events(report: &Value, operation: &str, artifact: &str, outcome: &str) -> u64 {
    report["points"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| {
            p["name"] == "wasmd.snapshot.events"
                && p["operation"] == operation
                && p["artifact"] == artifact
                && p["outcome"] == outcome
        })
        .unwrap()["value"]
        .as_u64()
        .unwrap()
}
const OK: &str = "(module (func (export \"_start\") (result i32) i32.const 42))";
#[test]
fn disabled_and_enabled_preserve_json_and_human_output() {
    for args in [&[][..], &["--json"][..]] {
        let fixture = Fixture::new();
        let plain = fixture.run(OK, args, false);
        assert!(!fixture.output().exists());
        let observed = fixture.run(OK, args, true);
        assert!(observed.status.success());
        assert_eq!(plain.stdout, observed.stdout);
        assert_eq!(plain.stderr, observed.stderr);
        let report = fixture.report();
        assert_eq!(gauge(&report, "delivery.attempted"), 3);
        assert_eq!(events(&report, "call", "core", "success"), 1);
    }
}
#[test]
fn errors_and_timeouts_export_without_replacing_exit_or_error_envelope() {
    for (source, args, code) in [
        (
            "(module (func (export \"_start\") unreachable))",
            vec!["--json"],
            6,
        ),
        (
            "(module (func (export \"_start\") unreachable))",
            vec!["--json", "--backtrace"],
            6,
        ),
        (
            "(module (import \"PRIVATE\" \"missing\" (func)))",
            vec!["--json"],
            5,
        ),
        ("(module (func (result i32)))", vec!["--json"], 4),
        (
            "(module (func (export \"_start\") (loop br 0)))",
            vec!["--json", "--timeout-ms", "1"],
            6,
        ),
    ] {
        let fixture = Fixture::new();
        let plain = fixture.run(source, &args, false);
        let observed = fixture.run(source, &args, true);
        assert_eq!(observed.status.code(), Some(code));
        assert_eq!(plain.stdout, observed.stdout);
        assert_eq!(plain.stderr, observed.stderr);
        fixture.report();
    }
}
#[test]
fn metrics_zero_budget_and_budget_exhaustion_are_visible() {
    for (budget, attempted, suppressed) in [("0", 0, 3), ("1", 1, 2), ("100", 3, 0)] {
        let fixture = Fixture::new();
        assert!(
            fixture
                .run(OK, &["--metrics-events", budget], true)
                .status
                .success()
        );
        let report = fixture.report();
        assert_eq!(gauge(&report, "delivery.attempted"), attempted);
        assert_eq!(gauge(&report, "delivery.suppressed"), suppressed);
        assert!(
            report["points"]
                .as_array()
                .unwrap()
                .iter()
                .all(|point| point["name"] != "wasmd.snapshot.fuel.remaining")
        );
    }
}
#[test]
fn wasi_process_exit_status_and_streams_are_preserved() {
    let fixture = Fixture::new();
    let source = "(module (import \"wasi_snapshot_preview1\" \"proc_exit\" (func $exit (param i32))) (memory (export \"memory\") 1) (func (export \"_start\") i32.const 7 call $exit))";
    let plain = fixture.run(source, &["--json"], false);
    let observed = fixture.run(source, &["--json"], true);
    assert_eq!(observed.status.code(), Some(7));
    assert_eq!(observed.stdout, plain.stdout);
    assert_eq!(observed.stderr, plain.stderr);
    let report = fixture.report();
    assert_eq!(events(&report, "trap", "core", "failure"), 1);
}
#[test]
fn component_compile_and_instantiate_are_observed() {
    let fixture = Fixture::new();
    let source = "(component (core module $m (func (export \"f\") (result i32) i32.const 7)) (core instance $i (instantiate $m)) (func (export \"run\") (result u32) (canon lift (core func $i \"f\"))))";
    let output = fixture.run(source, &["--invoke", "run", "--json"], true);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report = fixture.report();
    assert_eq!(events(&report, "compile", "component", "success"), 1);
    assert_eq!(events(&report, "instantiate", "component", "success"), 1);
}
#[test]
fn collisions_are_rejected_before_execution_without_overwrite() {
    let fixture = Fixture::new();
    fs::write(fixture.output(), "sentinel").unwrap();
    assert_eq!(fixture.run(OK, &[], true).status.code(), Some(3));
    assert_eq!(fs::read_to_string(fixture.output()).unwrap(), "sentinel");
    let source = fixture.source(OK);
    let output = Command::new(env!("CARGO_BIN_EXE_wasmd"))
        .arg("run")
        .arg(&source)
        .arg("--metrics")
        .arg(&source)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(3));
    assert_eq!(fs::read_to_string(source).unwrap(), OK);
    #[cfg(windows)]
    {
        let output = fixture.run(OK, &["--metrics", "NUL", "--json"], false);
        assert_eq!(output.status.code(), Some(3));
        assert!(output.stdout.is_empty());
    }
}
#[test]
fn invalid_options_do_not_create_outputs_and_guest_arguments_are_not_flags() {
    for args in [
        vec!["--metrics-events", "1"],
        vec!["--metrics-events", "-1"],
        vec!["--metrics-events", "10000001"],
        vec!["--metrics", "-"],
        vec!["--metrics", ""],
        vec!["--metrics-events", "1", "--metrics-events", "2"],
    ] {
        let fixture = Fixture::new();
        assert_eq!(fixture.run(OK, &args, false).status.code(), Some(2));
        assert!(!fixture.output().exists());
    }
    let fixture = Fixture::new();
    let path = fixture.output();
    assert!(
        fixture
            .run(OK, &["--", "--metrics", path.to_str().unwrap()], false)
            .status
            .success()
    );
    assert!(!path.exists());
}
