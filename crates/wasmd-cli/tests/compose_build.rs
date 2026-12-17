//! Exercise local Cargo builds without downloading crates or installing a Wasm target.
#![cfg(unix)]

use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use std::{
    fs,
    io::{BufRead as _, BufReader},
    os::unix::fs::PermissionsExt as _,
    path::Path,
    process::{Command, Output, Stdio},
    time::Duration,
};

// The only executable on the test's PATH. Each build context has its own
// artifact stream, argument log and optional failure marker.
const CARGO: &str = r#"#!/bin/sh
set -eu
printf '%s\n' "$*" >> cargo.calls
echo "Compiling fixture" >&2
if [ -f wait-for-reader ]; then
    attempts=0
    while [ ! -f progress-seen ]; do
        attempts=$((attempts + 1))
        [ "$attempts" -le 200 ] || exit 1
        /bin/sleep 0.05
    done
fi
if [ -f fail ]; then
    echo "fixture compiler error" >&2
    exit 101
fi
while IFS= read -r line; do printf '%s\n' "$line"; done < cargo.jsonl
"#;
const COMMON: &str =
    "build --release --target wasm32-wasip3 --message-format=json-render-diagnostics";
const PREVIEW2: &str =
    "build --release --target wasm32-wasip2 --message-format=json-render-diagnostics";
const UP: &[&str] = &["compose", "up", "-d", "--build"];
const WEB: &str = "services:
  web:
    source: dist/web.wasm
    build: {context: ., lib: true, features: [http, tls], locked: true}
    ports: ['127.0.0.1:0:8080']
";

fn guest(body: &str) -> Vec<u8> {
    wasmd_text::encode(&format!(
        r#"(component
            (import "wasmd:guest/http-v1@1.0.0" (instance $sdk
              (export "respond" (func (param "head" u32) (param "len" u32)
                (param "body" u32) (param "size" u32) (result s32)))))
            (alias export $sdk "respond" (func $response))
            (core func $respond (canon lower (func $response)))
            (core module $guest
              (import "" "respond" (func $reply (param i32 i32 i32 i32) (result i32)))
              (memory (export "memory") 1)
              (data (i32.const 0) "{{\22status\22:200}}")
              (data (i32.const 32) "{body}")
              (func (export "handle")
                i32.const 0 i32.const 14 i32.const 32 i32.const {} call $reply drop))
            (core instance $i (instantiate $guest
              (with "" (instance (export "respond" (func $respond))))))
            (func (export "wasmd-http-handle") (canon lift (core func $i "handle"))))"#,
        body.len()
    ))
    .unwrap()
}

fn context(dir: &Path, body: &str) {
    fs::create_dir_all(dir).unwrap();
    fs::write(dir.join("Cargo.toml"), "").unwrap();
    fs::write(dir.join("custom.wasm"), guest(body)).unwrap();
    let artifact = json!({
        "reason": "compiler-artifact", "manifest_path": dir.join("Cargo.toml"),
        "target": {"kind": ["cdylib", "rlib"], "name": "lib"},
        "profile": {"test": false}, "filenames": [dir.join("custom.wasm"), dir.join("custom.d")]
    });
    let mut test = artifact.clone();
    test["profile"]["test"] = json!(true);
    test["filenames"] = json!([dir.join("tests.wasm")]);
    let mut stream = format!("{test}\n{artifact}\n");
    if dir.ends_with("worker") {
        // Cargo builds both targets when the binary uses its own package's library.
        let mut binary = artifact;
        binary["target"] = json!({"kind":["bin"],"name":"job"});
        binary["filenames"] = json!([dir.join("job.wasm")]);
        fs::write(dir.join("job.wasm"), guest("worker command")).unwrap();
        stream.push_str(&binary.to_string());
        stream.push('\n');
    }
    fs::write(dir.join("cargo.jsonl"), stream).unwrap();
}

struct Project(tempfile::TempDir);

impl Project {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let cargo = dir.path().join("cargo");
        fs::write(&cargo, CARGO).unwrap();
        fs::set_permissions(cargo, fs::Permissions::from_mode(0o700)).unwrap();
        context(dir.path(), "one");
        Self(dir)
    }

    fn command(&self, args: &[&str]) -> Command {
        let root = self.0.path();
        let mut command = Command::new(env!("CARGO_BIN_EXE_wasmd"));
        command
            .current_dir(root)
            .env("WASMD_CONFIG", root.join("home"))
            .env_remove("WASMD_TEST_BUILD_TARGET")
            .env("PATH", root)
            .args(args);
        command
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }

    fn json(&self, args: &[&str]) -> Value {
        let output = self.run(&[args, &["--json"]].concat());
        assert!(output.status.success(), "{output:?}");
        assert!(output.stderr.is_empty(), "{output:?}");
        serde_json::from_slice(&output.stdout).unwrap()
    }

    fn assert_live(&self, body: &str) -> String {
        let report = self.json(&["compose", "ps"]);
        let rows = report["instances"].as_array().unwrap();
        assert_eq!(rows.len(), 1, "{report}");
        let address = rows[0]["ports"]
            .as_str()
            .unwrap()
            .strip_suffix("->8080/tcp")
            .unwrap();
        let response = reqwest::blocking::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(10))
            .build()
            .unwrap()
            .get(format!("http://{address}/"))
            .send()
            .unwrap();
        assert_eq!(response.status(), 200);
        assert_eq!(response.text().unwrap(), body);
        rows[0]["id"].as_str().unwrap().to_owned()
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = self.run(&["compose", "down"]);
    }
}

#[test]
fn build_streams_progress_to_stderr_before_cargo_exits() {
    let project = Project::new();
    let root = project.0.path();
    // Cargo cannot succeed unless the CLI forwards progress before it exits.
    fs::write(root.join("wait-for-reader"), "").unwrap();
    let mut child = project
        .command(&["build"])
        .stderr(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut progress = String::new();
    for line in BufReader::new(child.stderr.take().unwrap()).lines() {
        let line = line.unwrap();
        if line == "Compiling fixture" {
            fs::write(root.join("progress-seen"), "").unwrap();
        }
        progress.push_str(&line);
        progress.push('\n');
    }
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "{progress}");
    assert!(progress.contains("[1/3] Building Cargo project for wasm32-wasip3"));
    assert!(progress.contains("[2/3] Validating and staging"));
    assert!(progress.contains("[3/3] Publishing Wasm artifacts"));
    assert!(progress.contains("[3/3] DONE"));
    assert!(progress.contains("Build complete in "));
    assert!(!progress.contains("compiler-artifact"));
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert_eq!(stdout.lines().count(), 1);
    assert!(stdout.starts_with("Built custom -> "));
}

#[test]
fn json_build_errors_include_cargo_diagnostics_without_progress_lines() {
    let project = Project::new();
    let root = project.0.path();
    fs::write(root.join("wasmd.yaml"), WEB).unwrap();
    fs::write(root.join("fail"), "").unwrap();
    for args in [&["build"][..], &["compose", "build"], UP] {
        let failed = project.run(&[args, &["--json"]].concat());
        assert!(!failed.status.success());
        assert!(failed.stdout.is_empty());
        let error: Value = serde_json::from_slice(&failed.stderr).unwrap();
        let message = error["message"].as_str().unwrap();
        assert!(message.contains("service web: cargo build failed"));
        assert!(message.contains("fixture compiler error"));
    }
}

#[test]
fn build_selects_services_and_stages_all_outputs_before_publishing() {
    let project = Project::new();
    let root = project.0.path();
    context(&root.join("worker"), "two");
    let manifest = format!(
        "{WEB}    env_file: production.env
  worker:
    source: dist/job.wasm
    build: {{context: worker, bin: job, default_features: false}}
  prebuilt:
    source: existing.wasm
"
    );
    fs::write(root.join("release.yaml"), manifest).unwrap();
    let report = project.json(&["build", "-f", "release.yaml", "web"]);
    let web = root.join("dist/web.wasm");
    let worker = root.join("dist/job.wasm");
    assert_eq!(report["command"], "build");
    assert_eq!(
        report["artifacts"],
        json!([{
            "service": "web", "path": web.canonicalize().unwrap(),
            "sha256": hex::encode(Sha256::digest(guest("one")))
        }])
    );
    assert_eq!(
        fs::read_to_string(root.join("cargo.calls")).unwrap(),
        format!("{COMMON} --locked --lib --features http,tls\n")
    );
    assert!(!worker.exists());
    assert!(!root.join("worker/cargo.calls").exists());

    let build = &["compose", "-f", "release.yaml", "build"];
    let report = project.json(build);
    assert_eq!(report["artifacts"].as_array().unwrap().len(), 2);
    assert_eq!(
        fs::read_to_string(root.join("worker/cargo.calls")).unwrap(),
        format!("{COMMON} --bin job --no-default-features\n")
    );
    fs::write(root.join("custom.wasm"), guest("new")).unwrap();
    fs::write(root.join("worker/fail"), "").unwrap();
    let failed = project.run(build);
    assert!(!failed.status.success(), "{failed:?}");
    let progress = String::from_utf8(failed.stderr).unwrap();
    assert!(progress.contains("[1/5] Building web"));
    assert!(progress.contains("[3/5] Building worker"));
    assert_eq!(progress.matches("fixture compiler error").count(), 1);
    assert!(progress.contains("[3/5] ERROR"));
    assert!(!progress.contains("Publishing Wasm artifacts"));
    assert!(!progress.contains("Build complete"));
    assert_eq!(fs::read(web).unwrap(), guest("one"));
    assert_eq!(fs::read(worker).unwrap(), guest("worker command"));
}

#[test]
fn up_build_recreates_only_for_changed_bytes_and_keeps_the_last_successful_build() {
    let project = Project::new();
    let root = project.0.path();
    fs::write(root.join("wasmd.yaml"), WEB).unwrap();
    let report = project.json(UP);
    assert_eq!(report["command"], "up");
    assert_eq!(report["artifacts"][0]["service"], "web");
    let first = project.assert_live("one");
    project.json(UP);
    assert_eq!(project.assert_live("one"), first);

    fs::write(root.join("custom.wasm"), guest("two")).unwrap();
    project.json(UP);
    let second = project.assert_live("two");
    assert_ne!(first, second);
    fs::write(root.join("fail"), "").unwrap();
    let failed = project.run(UP);
    assert!(!failed.status.success(), "{failed:?}");
    assert!(String::from_utf8_lossy(&failed.stderr).contains("[1/3] ERROR"));
    assert_eq!(project.assert_live("two"), second);
    assert_eq!(fs::read(root.join("dist/web.wasm")).unwrap(), guest("two"));

    let calls = fs::read_to_string(root.join("cargo.calls")).unwrap();
    assert_eq!(
        calls,
        format!("{COMMON} --locked --lib --features http,tls\n").repeat(4)
    );
    project.json(&["compose", "up", "-d"]);
    assert_eq!(fs::read_to_string(root.join("cargo.calls")).unwrap(), calls);
    assert_eq!(project.assert_live("two"), second);
}

#[test]
fn prebuilt_service_never_invokes_cargo_even_with_build_flag() {
    let project = Project::new();
    let root = project.0.path();
    fs::write(
        root.join("wasmd.yaml"),
        "services:
  web:
    source: custom.wasm
    ports: ['127.0.0.1:0:8080']
",
    )
    .unwrap();
    fs::write(root.join("fail"), "").unwrap();
    project.json(UP);
    project.assert_live("one");
    assert!(!root.join("cargo.calls").exists());
}

#[test]
fn build_without_yaml_uses_the_cargo_artifact_name_and_existing_lockfile() {
    let project = Project::new();
    let root = project.0.path();
    fs::write(root.join("Cargo.lock"), "").unwrap();
    let report = project.json(&["build"]);
    assert_eq!(report["artifacts"][0]["service"], "custom");
    assert_eq!(
        fs::read(root.join("dist/custom.wasm")).unwrap(),
        guest("one")
    );
    assert_eq!(
        fs::read_to_string(root.join("cargo.calls")).unwrap(),
        format!("{COMMON} --locked\n")
    );
}

#[test]
fn standalone_build_can_select_preview2_and_reports_the_actual_target() {
    let project = Project::new();
    let root = project.0.path();
    let args = &["build", "--target", "wasm32-wasip2"];
    let output = project.run(args);
    assert!(output.status.success(), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stderr)
            .contains("Building Cargo project for wasm32-wasip2")
    );
    assert_eq!(
        fs::read_to_string(root.join("cargo.calls")).unwrap(),
        format!("{PREVIEW2}\n")
    );
    fs::write(
        root.join("custom.wasm"),
        wasmd_text::encode("(module)").unwrap(),
    )
    .unwrap();
    let failed = project.run(args);
    assert!(!failed.status.success());
    assert!(String::from_utf8_lossy(&failed.stderr).contains("wasm32-wasip2 component"));
    assert_eq!(
        fs::read(root.join("dist/custom.wasm")).unwrap(),
        guest("one")
    );
}

#[test]
fn compose_build_and_up_respect_service_targets_and_cli_override() {
    let project = Project::new();
    let root = project.0.path();
    let manifest = WEB.replace(
        "context: .",
        "context: ., target: '${WASMD_TEST_BUILD_TARGET}'",
    );
    fs::write(root.join("wasmd.yaml"), manifest).unwrap();
    fs::write(root.join(".env"), "WASMD_TEST_BUILD_TARGET=wasm32-wasip2\n").unwrap();
    let config = project.json(&["compose", "config"]);
    assert_eq!(
        config["config"]["services"]["web"]["build"]["target"],
        "wasm32-wasip2"
    );

    project.json(&["compose", "build", "--target", "wasm32-wasip3", "web"]);
    let output = project.run(UP);
    assert!(output.status.success(), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stderr).contains("Building web for wasm32-wasip2"));
    project.assert_live("one");
    let args = "--locked --lib --features http,tls";
    assert_eq!(
        fs::read_to_string(root.join("cargo.calls")).unwrap(),
        format!("{COMMON} {args}\n{PREVIEW2} {args}\n")
    );
}

#[test]
fn invalid_targets_are_rejected_before_cargo_runs() {
    let project = Project::new();
    let root = project.0.path();
    for args in [
        &["build", "--target"][..],
        &["build", "--target", "wasm32-wasip1"],
        &[
            "compose",
            "build",
            "--target",
            "wasm32-wasip2",
            "--target",
            "wasm32-wasip3",
        ],
    ] {
        assert_eq!(project.run(args).status.code(), Some(2), "{args:?}");
    }
    let manifest = WEB.replace("context: .", "context: ., target: native");
    fs::write(root.join("wasmd.yaml"), manifest).unwrap();
    for args in [&["build"][..], &["compose", "config"], UP] {
        let output = project.run(args);
        assert_eq!(output.status.code(), Some(2), "{output:?}");
        assert!(String::from_utf8_lossy(&output.stderr).contains("unsupported build target"));
    }
    assert!(!root.join("cargo.calls").exists());
}

#[test]
fn a_core_linker_override_cannot_replace_a_built_component() {
    let project = Project::new();
    let root = project.0.path();
    fs::write(root.join("wasmd.yaml"), WEB).unwrap();
    project.json(&["build"]);
    fs::write(
        root.join("custom.wasm"),
        wasmd_text::encode("(module)").unwrap(),
    )
    .unwrap();
    let failed = project.run(&["build"]);
    assert!(!failed.status.success());
    assert!(String::from_utf8_lossy(&failed.stderr).contains("wasm32-wasip3 component"));
    assert_eq!(fs::read(root.join("dist/web.wasm")).unwrap(), guest("one"));
}
