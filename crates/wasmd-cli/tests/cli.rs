//! End-to-end process tests for the stable CLI contract.

use std::{fs, process::Command};

fn binary() -> Command {
    Command::new(env!("CARGO_BIN_EXE_wasmd"))
}

#[test]
fn inspect_debug_annotations_are_json_escaped_and_nonfatal() {
    let root = std::env::temp_dir().join(format!("wasmd-debug-metadata-{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    let path = root.join("metadata.wat");
    for (source, ok) in [
        (r#"(module (@custom "name" "\00\02\01\1b"))"#, true),
        (r#"(module (@custom "name" "\00\01\ff"))"#, false),
    ] {
        fs::write(&path, source).unwrap();
        let output = binary()
            .args(["inspect", path.to_str().unwrap(), "--json"])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(!output.stdout.contains(&0x1b));
        let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(result["ok"], true);
        assert_eq!(result["debug_metadata"]["ok"], ok);
        if !ok {
            assert_eq!(result["debug_metadata"]["code"], "invalid_encoding");
        }
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn process_exit_codes_and_json_are_stable() {
    let dir = tempfile::tempdir().unwrap();
    for removed_or_unknown in ["up", "down", "unknown-command"] {
        let usage = binary()
            .current_dir(dir.path())
            .env("WASMD_CONFIG", dir.path().join("home"))
            .args([removed_or_unknown, "--json"])
            .output()
            .unwrap();
        assert_eq!(usage.status.code(), Some(2), "{removed_or_unknown}");
        let error: serde_json::Value = serde_json::from_slice(&usage.stderr).unwrap();
        assert_eq!(error["code"], "WASMD_CLI_USAGE");
    }

    let missing = binary()
        .args(["validate", "missing.wasm", "--json"])
        .output()
        .unwrap();
    assert_eq!(missing.status.code(), Some(3));
    let error: serde_json::Value = serde_json::from_slice(&missing.stderr).unwrap();
    assert_eq!(error["code"], "WASMD_CLI_INPUT");
    assert_eq!(error["kind"], "input");
}

#[test]
fn help_and_version_are_human_readable() {
    let help = binary().arg("--help").output().unwrap();
    assert!(help.status.success());
    let usage = std::str::from_utf8(&help.stdout).unwrap();
    assert!(usage.contains("Usage:"));
    let commands: Vec<_> = usage
        .lines()
        .filter_map(|line| line.trim_start().strip_prefix("wasmd "))
        .filter_map(|line| line.split_whitespace().next())
        .collect();
    assert!(commands.contains(&"compose"));
    assert!(!commands.contains(&"up"));
    assert!(!commands.contains(&"down"));
    assert!(help.stderr.is_empty());

    let version = binary().arg("--version").output().unwrap();
    assert!(version.status.success());
    assert!(String::from_utf8_lossy(&version.stdout).starts_with("wasmd "));
    assert!(version.stderr.is_empty());
}

#[test]
fn serve_limit_cli_contract_rejects_zero_values() {
    for option in ["--max-body-bytes", "--max-header-bytes", "--timeout-ms"] {
        let output = binary()
            .args([
                "run",
                "service.wasm",
                "-p",
                "8080:8080",
                option,
                "0",
                "--json",
            ])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2));
        let error: serde_json::Value = serde_json::from_slice(&output.stderr).unwrap();
        assert_eq!(error["code"], "WASMD_CLI_USAGE");
        assert!(
            error["message"]
                .as_str()
                .unwrap()
                .contains("positive integer")
        );
    }
}

#[test]
fn process_validate_inspect_and_run() {
    let root = std::env::temp_dir().join(format!("wasmd-cli-e2e-{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    let module = root.join("add.wat");
    fs::write(&module, "(module (func (export \"add\") (param i32 i32) (result i32) local.get 0 local.get 1 i32.add))").unwrap();

    for command in ["validate", "inspect"] {
        let output = binary()
            .args([command, module.to_str().unwrap(), "--json"])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(value["ok"], true);
        if command == "inspect" {
            assert_eq!(value["required_features"], serde_json::json!([]));
            assert_eq!(value["enabled_features"].as_array().unwrap().len(), 14);
            assert_eq!(value["backend"]["name"], "interpreter");
            assert_eq!(value["backend"]["id"], 0);
            assert_eq!(value["backend"]["version"], 2);
            assert_eq!(value["backend"]["portable"], true);
            assert_eq!(value["backend"]["native_code"], false);
            assert_eq!(value["backend"]["coverage"]["total_functions"], 1);
            assert_eq!(value["backend"]["coverage"]["native_functions"], 0);
            assert_eq!(value["backend"]["coverage"]["interpreted_functions"], 1);
            assert_eq!(value["backend"]["coverage"]["runtime_atomic_sites"], 0);
            assert!(value.get("metering_version").is_none());
        }
    }
    let output = binary()
        .args([
            "run",
            module.to_str().unwrap(),
            "--invoke",
            "add",
            "--arg",
            "i32:19",
            "--arg",
            "i32:23",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["results"][0]["value"], 42);
    assert!(value.get("fuel_remaining").is_none());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn validate_and_inspect_typed_component_interface() {
    let root = std::env::temp_dir().join(format!("wasmd-cli-component-{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    let component = root.join("nested.wat");
    fs::write(
        &component,
        r#"(component
            (core module)
            (component)
            (type $f (func (param "value" string) (result u32)))
            (import "run" (func $run (type $f)))
            (export "run" (func $run))
            (@custom "meta" "value"))"#,
    )
    .unwrap();

    let validate = binary()
        .args(["validate", component.to_str().unwrap(), "--json"])
        .output()
        .unwrap();
    assert!(
        validate.status.success(),
        "{}",
        String::from_utf8_lossy(&validate.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&validate.stdout).unwrap();
    assert_eq!(value["kind"], "component");
    assert_eq!(value["validation"], "typed");

    let inspect = binary()
        .args(["inspect", component.to_str().unwrap(), "--json"])
        .output()
        .unwrap();
    assert!(
        inspect.status.success(),
        "{}",
        String::from_utf8_lossy(&inspect.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&inspect.stdout).unwrap();
    assert_eq!(value["kind"], "component");
    assert_eq!(value["sections"], 7);
    assert_eq!(value["core_module_sections"], 1);
    assert_eq!(value["nested_components"], 1);
    assert_eq!(value["definition_counts"]["types"], 1);
    assert_eq!(value["imports"][0]["name"], "run");
    assert_eq!(value["imports"][0]["kind"], "func");
    assert_eq!(value["exports"][0]["name"], "run");
    assert_eq!(value["exports"][0]["kind"], "func");
    assert_eq!(value["section_details"][5]["name"], "meta");

    let human = binary()
        .args(["inspect", component.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(human.status.success());
    assert!(String::from_utf8_lossy(&human.stdout).contains("Component:"));

    let run = binary()
        .args(["run", component.to_str().unwrap(), "--json"])
        .output()
        .unwrap();
    assert_eq!(run.status.code(), Some(5));
    let error: serde_json::Value = serde_json::from_slice(&run.stderr).unwrap();
    assert_eq!(error["code"], "WASMD_CLI_COMPONENT_LINK");
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn validate_and_inspect_resolved_wit_package_graph() {
    let root = std::env::temp_dir().join(format!("wasmd-cli-wit-{}", std::process::id()));
    let dependency = root.join("deps").join("types");
    fs::create_dir_all(&dependency).unwrap();
    fs::write(
        dependency.join("types.wit"),
        "package acme:types@1.0.0; interface types { record request { body: list<u8> } }",
    )
    .unwrap();
    fs::write(
        root.join("service.wit"),
        r"package acme:service@2.0.0;
            interface api {
                use acme:types/types@1.0.0.{request};
                handle: func(request: request) -> result<string, string>;
            }
            world base { import api; }
            world service { include base; export run: func(); }",
    )
    .unwrap();

    let validate = binary()
        .args(["validate", root.to_str().unwrap(), "--json"])
        .output()
        .unwrap();
    assert!(
        validate.status.success(),
        "{}",
        String::from_utf8_lossy(&validate.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&validate.stdout).unwrap();
    assert_eq!(value["kind"], "wit-package");
    assert_eq!(value["validation"], "resolved");
    assert_eq!(value["root_package"], "acme:service@2.0.0");
    assert_eq!(value["packages"], 2);

    let inspect = binary()
        .args(["inspect", root.to_str().unwrap(), "--json"])
        .output()
        .unwrap();
    assert!(inspect.status.success());
    let value: serde_json::Value = serde_json::from_slice(&inspect.stdout).unwrap();
    assert_eq!(value["packages"][0]["name"], "acme:types@1.0.0");
    assert_eq!(value["packages"][1]["dependencies"][0], "acme:types@1.0.0");
    assert_eq!(value["packages"][1]["interfaces"][0]["name"], "api");
    assert_eq!(value["canonical_abi"]["memory"], "memory32");
    assert_eq!(value["canonical_abi"]["max_flat_params"], 16);
    assert_eq!(
        value["packages"][1]["interfaces"][0]["functions"][0]["params"][0]["type"]["kind"],
        "id"
    );
    assert_eq!(
        value["packages"][1]["interfaces"][0]["functions"][0]["canonical_abi"]["lift"]["requires_realloc"],
        true
    );
    assert_eq!(value["packages"][1]["worlds"][1]["name"], "service");
    assert_eq!(
        value["packages"][1]["worlds"][1]["imports"][0]["kind"],
        "interface"
    );
    assert!(value["type_arena"].as_array().unwrap().iter().any(|ty| {
        ty["kind"] == "record"
            && ty["definition"]["fields"][0]["name"] == "body"
            && ty["canonical_layout"]["align"] == 4
            && ty["flat_types"].as_array().is_some()
    }));

    let human = binary()
        .args(["inspect", root.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(human.status.success());
    assert!(String::from_utf8_lossy(&human.stdout).contains("WIT package:"));

    let run = binary()
        .args(["run", root.to_str().unwrap(), "--json"])
        .output()
        .unwrap();
    assert_eq!(run.status.code(), Some(4));
    let error: serde_json::Value = serde_json::from_slice(&run.stderr).unwrap();
    assert_eq!(error["code"], "WASMD_CLI_WIT_EXECUTION");
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn inspect_reports_required_features_in_json_and_human_output() {
    let root = std::env::temp_dir().join(format!("wasmd-cli-features-{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    let module = root.join("features.wat");
    fs::write(
        &module,
        "(module (func (param i32) (result i32) local.get 0 i32.extend8_s))",
    )
    .unwrap();

    let json_output = binary()
        .args(["inspect", module.to_str().unwrap(), "--json"])
        .output()
        .unwrap();
    assert!(json_output.status.success());
    let value: serde_json::Value = serde_json::from_slice(&json_output.stdout).unwrap();
    assert_eq!(
        value["required_features"],
        serde_json::json!(["sign-extension"])
    );

    let human_output = binary()
        .args(["inspect", module.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(human_output.status.success());
    let stdout = String::from_utf8(human_output.stdout).unwrap();
    assert!(stdout.contains("Backend: interpreter (id 0, version 2, portable)"));
    assert!(stdout.contains("Required features: sign-extension"));
    assert!(stdout.contains("Enabled features: sign-extension, saturating-float-to-int"));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn process_runs_wasi_with_explicit_capabilities() {
    let root = std::env::temp_dir().join(format!("wasmd-cli-wasi-{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    let module = root.join("wasi.wat");
    fs::write(
        &module,
        r#"(module
          (import "wasi_snapshot_preview1" "fd_write" (func $write (param i32 i32 i32 i32) (result i32)))
          (import "wasi_snapshot_preview1" "proc_exit" (func $exit (param i32)))
          (memory 1)
          (data (i32.const 32) "wasi")
          (func (export "_start")
            i32.const 0 i32.const 32 i32.store
            i32.const 4 i32.const 4 i32.store
            i32.const 1 i32.const 0 i32.const 1 i32.const 8 call $write drop
            i32.const 0 call $exit))"#,
    )
    .unwrap();
    let output = binary()
        .args([
            "run",
            module.to_str().unwrap(),
            "--wasi",
            "--wasi-arg",
            "app",
            "--env",
            "MODE=test",
            "--dir",
            &format!("/sandbox={}", root.display()),
            "--deterministic",
            "7:123456",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["stdout"], "wasi");
    assert_eq!(value["results"], serde_json::json!([]));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn foreground_deployment_keeps_guest_output_out_of_the_json_envelope() {
    let directory = tempfile::tempdir().unwrap();
    let wasm = wasmd_text::encode(r#"(module
        (import "wasi_snapshot_preview1" "fd_write" (func $write (param i32 i32 i32 i32) (result i32)))
        (memory (export "memory") 1)
        (data (i32.const 64) "guest-out\0aguest-err\0a")
        (func (export "_start")
          (i32.store (i32.const 0) (i32.const 64))
          (i32.store (i32.const 4) (i32.const 10))
          (drop (call $write (i32.const 1) (i32.const 0) (i32.const 1) (i32.const 8)))
          (i32.store (i32.const 0) (i32.const 74))
          (drop (call $write (i32.const 2) (i32.const 0) (i32.const 1) (i32.const 8)))))"#).unwrap();
    fs::write(directory.path().join("guest.wasm"), wasm).unwrap();
    fs::write(
        directory.path().join("wasmd.yaml"),
        "services:\n  job:\n    source: ./guest.wasm\n",
    )
    .unwrap();
    for json in [true, false] {
        let mut command = binary();
        command
            .current_dir(directory.path())
            .env("WASMD_CONFIG", directory.path().join("config"))
            .args(["compose", "up"]);
        if json {
            command.arg("--json");
        }
        let output = command.output().unwrap();
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(output.status.success(), "{stderr}");
        assert!(stderr.contains("guest-err"));
        if json {
            let envelope: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
            assert_eq!(envelope["command"], "up");
            assert_eq!(envelope["detached"], false);
            assert!(stderr.contains("guest-out"));
        } else {
            assert!(
                String::from_utf8(output.stdout)
                    .unwrap()
                    .contains("guest-out")
            );
            assert!(!stderr.contains("guest-out"));
        }
    }
}

#[test]
fn default_manifest_runs_a_cached_release_and_a_private_local_file_together() {
    use sha2::{Digest as _, Sha256};

    let directory = tempfile::tempdir().unwrap();
    let project = directory.path();
    let config = project.join("config");
    let release = "https://github.com/example/project/releases/download/v1/hello.wasm";
    let hello = include_bytes!("../../../examples/hello.wasm");
    let digest = hex::encode(Sha256::digest(hello));
    let cache = config
        .join("cache/github")
        .join(hex::encode(Sha256::digest(release)));
    fs::create_dir_all(&cache).unwrap();
    fs::write(cache.join(format!("{digest}.wasm")), hello).unwrap();
    let private =
        wasmd_text::encode(r#"(module (func (export "_start") (result i32) i32.const 37))"#)
            .unwrap();
    fs::write(project.join("private.wasm"), private).unwrap();
    fs::write(
        project.join(".env"),
        "WASMD_TEST_PRIVATE_MODULE=./private.wasm\n",
    )
    .unwrap();
    fs::write(project.join("wasmd.yaml"), format!(
        "services:\n  public:\n    source: {release}\n    sha256: {digest}\n  private:\n    source: ${{WASMD_TEST_PRIVATE_MODULE}}\n"
    )).unwrap();

    let output = binary()
        .current_dir(project)
        .env("WASMD_CONFIG", config)
        .args(["compose", "up"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(
        stdout.contains("Hello, world from Rust on Wasmd!"),
        "{stdout}"
    );
    assert!(stdout.contains("i32:37"), "{stdout}");
}

#[test]
fn run_forwards_mapped_environment_and_literal_guest_flags() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("inspect.wat");
    fs::write(&path, r#"(module
      (import "wasi_snapshot_preview1" "environ_sizes_get" (func $sizes (param i32 i32) (result i32)))
      (import "wasi_snapshot_preview1" "environ_get" (func $env (param i32 i32) (result i32)))
      (import "wasi_snapshot_preview1" "args_get" (func $args (param i32 i32) (result i32)))
      (import "wasi_snapshot_preview1" "fd_write" (func $write (param i32 i32 i32 i32) (result i32)))
      (memory (export "memory") 1)
      (func (export "_start")
        (drop (call $sizes (i32.const 0) (i32.const 4)))
        (if (i32.ne (i32.load (i32.const 0)) (i32.const 1)) (then unreachable))
        (drop (call $env (i32.const 16) (i32.const 128)))
        (i32.store (i32.const 20) (i32.sub (i32.load (i32.const 4)) (i32.const 1)))
        (drop (call $args (i32.const 64) (i32.const 1024)))
        (i32.store (i32.const 24) (i32.load (i32.const 68)))
        (i32.store (i32.const 28) (i32.const 6))
        (drop (call $write (i32.const 1) (i32.const 16) (i32.const 2) (i32.const 8)))))"#).unwrap();
    for (mapping, guest) in [("DEMO=HOST_SOURCE", "DEMO"), ("HOST_SOURCE", "HOST_SOURCE")] {
        for guest_flag in ["--", "--wasi-arg"] {
            let output = binary()
                .arg("run")
                .arg(&path)
                .args(["--inherit-env", mapping, guest_flag, "--json"])
                .env("HOST_SOURCE", "value=from host")
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            assert_eq!(
                String::from_utf8(output.stdout).unwrap(),
                format!("{guest}=value=from host--json")
            );
        }
    }
}

#[test]
fn guest_proc_exit_status_is_the_process_status_without_runtime_diagnostics() {
    let root = std::env::temp_dir().join(format!("wasmd-cli-exit-{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    let module = root.join("exit.wat");
    fs::write(
        &module,
        r#"(module
          (import "wasi_snapshot_preview1" "fd_write" (func $write (param i32 i32 i32 i32) (result i32)))
          (import "wasi_snapshot_preview1" "proc_exit" (func $exit (param i32)))
          (memory 1)
          (data (i32.const 32) "before exit\0a")
          (func (export "_start")
            i32.const 0 i32.const 32 i32.store
            i32.const 4 i32.const 12 i32.store
            i32.const 1 i32.const 0 i32.const 1 i32.const 8 call $write drop
            i32.const 33 call $exit))"#,
    )
    .unwrap();
    let output = binary().arg(&module).output().unwrap();
    assert_eq!(output.status.code(), Some(33));
    assert_eq!(String::from_utf8_lossy(&output.stdout), "before exit\n");
    assert!(output.stderr.is_empty());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn direct_execution_auto_detects_wasi_and_streams_stdout() {
    let root = std::env::temp_dir().join(format!("wasmd-cli-direct-{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    let module = root.join("hello.wat");
    fs::write(
        &module,
        r#"(module
          (import "wasi_snapshot_preview1" "fd_write" (func $write (param i32 i32 i32 i32) (result i32)))
          (memory 1)
          (data (i32.const 32) "hello from wasm\0a")
          (func (export "_start")
            i32.const 0 i32.const 32 i32.store
            i32.const 4 i32.const 16 i32.store
            i32.const 1 i32.const 0 i32.const 1 i32.const 8 call $write drop))"#,
    )
    .unwrap();
    let output = binary().arg(&module).output().unwrap();
    assert!(output.status.success());
    assert_eq!(String::from_utf8_lossy(&output.stdout), "hello from wasm\n");
    assert!(output.stderr.is_empty());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn execution_deadline_interrupts_runaway_wasm() {
    let root = std::env::temp_dir().join(format!("wasmd-cli-timeout-{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    let module = root.join("loop.wat");
    fs::write(&module, "(module (func (export \"_start\") (loop br 0)))").unwrap();
    let output = binary()
        .args(["run", module.to_str().unwrap(), "--timeout-ms", "10"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(6));
    assert!(String::from_utf8_lossy(&output.stderr).contains("epoch deadline"));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn wasi_02_component_receives_explicit_cli_arguments() {
    let root = std::env::temp_dir().join(format!("wasmd-cli-wasi02-{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    let component = root.join("arguments.wat");
    fs::write(
        &component,
        r#"(component
            (import "wasi:cli/environment@0.2.12" (instance $environment
                (export "get-arguments" (func (result (list string))))))
            (alias export $environment "get-arguments" (func $get-arguments))
            (export "get-arguments" (func $get-arguments)))"#,
    )
    .unwrap();
    let output = binary()
        .args([
            "run",
            component.to_str().unwrap(),
            "--wasi-02",
            "--invoke",
            "get-arguments",
            "--wasi-arg",
            "serve",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["kind"], "component");
    assert_eq!(value["results"][0]["type"], "list");
    assert_eq!(value["results"][0]["value"][1]["value"], "serve");
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn wasi_03_component_receives_explicit_cli_arguments() {
    let root = std::env::temp_dir().join(format!("wasmd-cli-wasi03-{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    let component = root.join("arguments.wat");
    fs::write(
        &component,
        r#"(component
            (import "wasi:cli/environment@0.3.0" (instance $environment
                (export "get-arguments" (func (result (list string))))))
            (alias export $environment "get-arguments" (func $get-arguments))
            (export "get-arguments" (func $get-arguments)))"#,
    )
    .unwrap();
    let output = binary()
        .args([
            "run",
            component.to_str().unwrap(),
            "--wasi-03",
            "--invoke",
            "get-arguments",
            "--wasi-arg",
            "serve-p3",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["kind"], "component");
    assert_eq!(value["results"][0]["type"], "list");
    assert_eq!(value["results"][0]["value"][1]["value"], "serve-p3");
    assert!(value.get("fuel_remaining").is_none());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn wasi_02_component_receives_preopened_directories() {
    let root = std::env::temp_dir().join(format!("wasmd-cli-wasi02-dir-{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    let component = root.join("preopens.wat");
    fs::write(
        &component,
        r#"(component
            (import "wasi:filesystem/types@0.2.12" (instance $types
                (export "descriptor" (type $descriptor (sub resource)))))
            (alias export $types "descriptor" (type $descriptor))
            (import "wasi:filesystem/preopens@0.2.12" (instance $preopens
                (export "get-directories"
                    (func (result (list (tuple (own $descriptor) string)))))))
            (alias export $preopens "get-directories" (func $get-directories))
            (export "get-directories" (func $get-directories)))"#,
    )
    .unwrap();
    let output = binary()
        .args([
            "run",
            component.to_str().unwrap(),
            "--wasi-02",
            "--invoke",
            "get-directories",
            "--dir",
            &format!("/workspace={}", root.display()),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["kind"], "component");
    assert_eq!(
        value["results"][0]["value"][0]["value"][1]["value"],
        "/workspace"
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn wasi_command_is_auto_detected_and_run() {
    let root = std::env::temp_dir().join(format!("wasmd-cli-command-{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    let component = root.join("command.wat");
    fs::write(
        &component,
        r#"(component
            (core module $m
                (func (export "run") (result i32) i32.const 0))
            (core instance $i (instantiate $m))
            (alias core export $i "run" (core func $core-run))
            (type $run-result (result))
            (type $run-type (func (result $run-result)))
            (func $run (type $run-type) (canon lift (core func $core-run)))
            (instance $command (export "run" (func $run)))
            (export "wasi:cli/run@0.2.12" (instance $command)))"#,
    )
    .unwrap();
    let output = binary()
        .args(["run", component.to_str().unwrap(), "--json"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["kind"], "component");
    assert_eq!(value["function"], "wasi:cli/run@0.2.12#run");
    assert_eq!(value["results"], serde_json::json!([]));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn wasi_command_error_result_becomes_process_status_one() {
    let root = std::env::temp_dir().join(format!("wasmd-cli-command-err-{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    let component = root.join("command-error.wat");
    fs::write(
        &component,
        r#"(component
            (core module $m
                (func (export "run") (result i32) i32.const 1))
            (core instance $i (instantiate $m))
            (alias core export $i "run" (core func $core-run))
            (type $run-result (result))
            (type $run-type (func (result $run-result)))
            (func $run (type $run-type) (canon lift (core func $core-run)))
            (instance $command (export "run" (func $run)))
            (export "wasi:cli/run@0.2.12" (instance $command)))"#,
    )
    .unwrap();
    let output = binary().arg(&component).output().unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    assert!(output.stderr.is_empty());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn wasi_command_exit_with_code_becomes_the_process_status() {
    let root = std::env::temp_dir().join(format!("wasmd-cli-command-exit-{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    let component = root.join("command-exit.wat");
    fs::write(
        &component,
        r#"(component
            (import "wasi:cli/exit@0.2.12" (instance $exit
                (export "exit-with-code" (func $exit-with-code (param "status-code" u8)))))
            (alias export $exit "exit-with-code" (func $exit-with-code))
            (core func $exit-core (canon lower (func $exit-with-code)))
            (core module $m
                (import "" "exit-with-code" (func $exit (param i32)))
                (func (export "run") (result i32)
                    i32.const 23
                    call $exit
                    i32.const 0))
            (core instance $i
                (instantiate $m
                    (with "" (instance
                        (export "exit-with-code" (func $exit-core))))))
            (alias core export $i "run" (core func $core-run))
            (type $run-result (result))
            (type $run-type (func (result $run-result)))
            (func $run (type $run-type) (canon lift (core func $core-run)))
            (instance $command (export "run" (func $run)))
            (export "wasi:cli/run@0.2.12" (instance $command)))"#,
    )
    .unwrap();
    let output = binary().arg(&component).output().unwrap();
    assert_eq!(output.status.code(), Some(23));
    assert!(output.stdout.is_empty());
    assert!(output.stderr.is_empty());
    fs::remove_dir_all(root).unwrap();
}
