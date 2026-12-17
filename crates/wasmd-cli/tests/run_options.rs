//! Public run help, argument placement and HTTP option routing.
use serde_json::Value;
use std::{
    fs,
    path::Path,
    process::{Command, Output, Stdio},
    thread,
    time::{Duration, Instant},
};

fn cli(dir: &Path, args: &[&str]) -> Output {
    let out = dir.join("stdout");
    let err = dir.join("stderr");
    let mut child = Command::new(env!("CARGO_BIN_EXE_wasmd"))
        .current_dir(dir)
        .env("WASMD_CONFIG", dir.join("config"))
        .args(args)
        .stdin(Stdio::null())
        .stdout(fs::File::create(&out).unwrap())
        .stderr(fs::File::create(&err).unwrap())
        .spawn()
        .unwrap();
    // A regression that starts an HTTP listener must not hang the test suite.
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            return Output {
                status,
                stdout: fs::read(out).unwrap(),
                stderr: fs::read(err).unwrap(),
            };
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!(
                "{args:?} did not exit: {}",
                fs::read_to_string(err).unwrap()
            );
        }
        thread::sleep(Duration::from_millis(10));
    }
}

fn success(dir: &Path, args: &[&str]) -> String {
    let result = cli(dir, args);
    assert!(
        result.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    String::from_utf8(result.stdout).unwrap()
}

fn mentions(help: &str, option: &str) -> bool {
    help.split(|c: char| !c.is_ascii_alphanumeric() && c != '-')
        .any(|word| word == option)
}

#[test]
fn named_versions_execute_verified_bytes_with_or_without_run() {
    let dir = tempfile::tempdir().unwrap();
    let bytes = wasmd_text::encode(r#"(module (func (export "value") (result i32) i32.const 42))"#)
        .unwrap();
    fs::write(dir.path().join("test.wasm"), bytes).unwrap();
    for reference in ["math:1.0.0", "math:v.wat", "math:v.wit"] {
        success(dir.path(), &["module", "publish", reference, "test.wasm"]);
        for args in [
            &["run", reference, "--invoke", "value"][..],
            &[reference, "--invoke", "value"],
        ] {
            assert_eq!(success(dir.path(), args).trim(), "i32:42");
        }
    }
    assert!(!cli(dir.path(), &["run", "math:unknown"]).status.success());
}

#[test]
fn help_separates_the_command_index_common_run_options_and_full_reference() {
    let dir = tempfile::tempdir().unwrap();
    let top = success(dir.path(), &["--help"]);
    assert!(top.contains("run --help"), "{top}");
    assert!(!top.to_ascii_lowercase().contains("http run options"));
    assert!(!top.contains("--pool-"));
    let common = success(dir.path(), &["run", "--help"]);
    assert_eq!(success(dir.path(), &["run", "-h"]), common);
    let full = success(dir.path(), &["run", "--help-all"]);
    for option in [
        "-p",
        "-v",
        "-e",
        "--env",
        "--invoke",
        "--arg",
        "--inherit-env",
        "--cpus",
        "--memory",
        "--timeout-ms",
        "--max-memory-pages",
        "--allow-http",
        "--json",
    ] {
        assert!(mentions(&common, option), "common help omitted {option}");
        assert!(mentions(&full, option), "full help omitted {option}");
    }
    for option in ["--workers", "--queue-capacity", "--fuel"] {
        for help in [&top, &common, &full] {
            assert!(!mentions(help, option), "unexpected {option}");
        }
    }
    assert!(
        common
            .lines()
            .any(|line| line.contains("--timeout-ms") && line.contains("default: none")),
        "{common}"
    );
    for option in [
        "--pool-max-instances",
        "--pool-max-bytes",
        "--pool-idle-memory-bytes",
        "--snapshot-max-entries",
        "--snapshot-max-bytes",
    ] {
        assert!(
            !mentions(&top, option) && !mentions(&common, option),
            "unexpected {option}"
        );
        assert!(mentions(&full, option), "full help omitted {option}");
    }
    for option in [
        "--lifecycle",
        "--lifecycle-metrics",
        "--max-body-bytes",
        "--max-header-bytes",
        "--max-table-elements",
        "--max-call-depth",
        "--max-value-stack",
        "--max-gc-objects",
        "--backtrace",
        "--backtrace-frames",
        "--debug-names",
        "--diagnostic-bytes",
        "--coredump",
        "--coredump-bytes",
        "--metrics",
        "--metrics-events",
        "--deterministic",
        "--wasi",
        "--wasi-02",
        "--wasi-03",
        "--wasi-arg",
        "--dir",
    ] {
        assert!(mentions(&full, option), "full help omitted {option}");
    }
}

fn write_environment_component(dir: &Path) {
    let wasm = wasmd_text::encode(include_str!(
        "../../../examples/component/wasi02-environment.wat"
    ))
    .unwrap();
    fs::write(dir.join("env.wasm"), wasm).unwrap();
}

#[test]
fn command_environment_volume_and_timeout_work_on_either_side_of_the_module() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    write_environment_component(dir);
    for (index, (flag, before)) in [
        ("-e", true),
        ("-e", false),
        ("--env", true),
        ("--env", false),
    ]
    .into_iter()
    .enumerate()
    {
        let name = format!("mount-{index}");
        let mount = format!("{name}:/data");
        let options = [
            "-v",
            &mount,
            flag,
            "RUN_OPTION=granted",
            "--timeout-ms",
            "5000",
        ];
        let mut args = vec!["run", "--json", "--wasi-02", "--invoke", "get-environment"];
        if before {
            args.extend(options);
            args.push("env.wasm");
        } else {
            args.push("env.wasm");
            args.extend(options);
        }
        let value: Value = serde_json::from_str(&success(dir, &args)).unwrap();
        let environment = value["results"][0]["value"].as_array().unwrap();
        assert!(
            environment
                .iter()
                .any(|entry| entry["value"][0]["value"] == "RUN_OPTION"
                    && entry["value"][1]["value"] == "granted"),
            "{value}"
        );
        success(dir, &["volume", "inspect", &name]);
    }
}

#[test]
fn help_flags_after_the_separator_reach_the_guest() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    write_environment_component(dir);
    let output = success(
        dir,
        &[
            "run",
            "--json",
            "env.wasm",
            "--wasi-02",
            "--invoke",
            "get-arguments",
            "--",
            "--help",
            "--help-all",
        ],
    );
    let result: Value = serde_json::from_str(&output).unwrap();
    let arguments = result["results"][0]["value"].as_array().unwrap();
    assert_eq!(arguments.len(), 3);
    assert_eq!(arguments[1]["value"], "--help");
    assert_eq!(arguments[2]["value"], "--help-all");
}

#[test]
fn removed_run_limits_are_rejected_for_commands_and_http_services() {
    let root = tempfile::tempdir().unwrap();
    fs::write(
        root.path().join("hello.wasm"),
        include_bytes!("../../../examples/hello.wasm"),
    )
    .unwrap();
    fs::write(
        root.path().join("service.wasm"),
        include_bytes!("../../../examples/server.wasm"),
    )
    .unwrap();
    for (flag, value) in [
        ("--workers", "2"),
        ("--queue-capacity", "32"),
        ("--fuel", "100"),
    ] {
        for args in [
            &["run", "hello.wasm", flag, value, "--json"][..],
            &[
                "run",
                flag,
                value,
                "service.wasm",
                "-p",
                "127.0.0.1:0:8080",
                "--json",
            ],
            &[
                "run",
                "service.wasm",
                "-p",
                "127.0.0.1:0:8080",
                flag,
                value,
                "--json",
            ],
        ] {
            let output = cli(root.path(), args);
            assert_eq!(output.status.code(), Some(2), "{args:?}");
            let error: Value = serde_json::from_slice(&output.stderr).unwrap();
            assert_eq!(error["code"], "WASMD_CLI_USAGE");
            assert!(error["message"].as_str().unwrap().contains(flag), "{error}");
        }
    }
}

#[test]
fn http_only_options_reject_a_plain_command_without_starting_a_service() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    fs::write(
        dir.join("hello.wasm"),
        include_bytes!("../../../examples/hello.wasm"),
    )
    .unwrap();
    for (option, value) in [("--lifecycle", "pool"), ("--allow-http", "example.org:443")] {
        let output = cli(dir, &["run", "hello.wasm", option, value, "--json"]);
        assert_eq!(output.status.code(), Some(2), "{option}");
        let error: Value = serde_json::from_slice(&output.stderr).unwrap();
        assert_eq!(error["code"], "WASMD_CLI_USAGE");
        let message = error["message"].as_str().unwrap();
        assert!(message.contains(option), "{message}");
        let reason = message.replace(option, "").to_ascii_lowercase();
        assert!(
            [
                "http",
                "service",
                "command",
                "applicable",
                "--publish",
                "-p"
            ]
            .into_iter()
            .any(|word| reason.contains(word)),
            "expected the applicability of {option} to be explained: {message}"
        );
    }
}
