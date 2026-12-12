//! M28.5 CLI discovery and stable version boundaries.
use std::{fs, process::Command};

#[test]
fn wasi_033_command_switches_cooperative_threads() {
    let output = Command::new(env!("CARGO_BIN_EXE_wasmd"))
        .args([
            "run",
            concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../examples/component/wasi033-threads.wat"
            ),
            "--json",
            "--timeout-ms",
            "2000",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(json["ok"], true);
}

#[test]
fn command_discovery_preserves_explicit_other_version_linking() {
    let root = std::env::temp_dir().join(format!("wasmd-cli-m28-6-{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    let path = root.join("mixed.wat");
    let source = include_str!("../../../examples/component/wasi02-command.wat").replacen(
        "(component",
        "(component (import \"wasi:cli/environment@0.3.1\" (instance
          (export \"get-arguments\" (func (result (list string))))))",
        1,
    );
    fs::write(&path, source).unwrap();
    let run = |extra: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_wasmd"))
            .arg("run")
            .arg(&path)
            .args(extra)
            .args(["--json", "--timeout-ms", "2000"])
            .output()
            .unwrap()
    };
    assert!(!run(&[]).status.success());
    let output = run(&["--wasi-03"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn standard_async_commands_run_at_each_supported_version() {
    let root = std::env::temp_dir().join(format!("wasmd-cli-m28-5-{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    let path = root.join("command.wat");
    let source = include_str!("../../../examples/component/wasi031-command.wat");
    for version in ["0.3.0", "0.3.1", "0.3.2", "0.3.3"] {
        fs::write(&path, source.replace("@0.3.1", &format!("@{version}"))).unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_wasmd"))
            .arg("run")
            .arg(&path)
            .args(["--json", "--timeout-ms", "2000"])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(json["ok"], true);
    }
    for version in ["0.3.4", "0.4.0", "0.3.3-rc.1"] {
        fs::write(&path, source.replace("@0.3.1", &format!("@{version}"))).unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_wasmd"))
            .arg("run")
            .arg(&path)
            .arg("--json")
            .output()
            .unwrap();
        assert!(!output.status.success());
    }
    // A familiar export name cannot make a sync function an async WASI command.
    let wrong =
        include_str!("../../../examples/component/wasi02-command.wat").replace("@0.2.12", "@0.3.1");
    fs::write(&path, wrong).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_wasmd"))
        .arg("run")
        .arg(&path)
        .arg("--json")
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("signature"));
    fs::remove_dir_all(root).unwrap();
}
