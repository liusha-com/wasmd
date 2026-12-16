//! Local module versions remain immutable across independent CLI invocations.

use std::{
    fs,
    path::Path,
    process::{Command, Stdio},
};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tempfile::TempDir;

const CORE: &[u8] = b"\0asm\x01\0\0\0";
const COMPONENT: &[u8] = b"\0asm\x0d\0\x01\0";

fn cli(root: &TempDir) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_wasmd"));
    command
        .current_dir(root.path())
        .env("WASMD_CONFIG", "config");
    command
}

fn success(root: &TempDir, args: &[&str]) -> Value {
    let output = cli(root).args(args).arg("--json").output().unwrap();
    assert!(
        output.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

fn reject(root: &TempDir, args: &[&str]) -> String {
    let output = cli(root).args(args).arg("--json").output().unwrap();
    assert!(!output.status.success(), "{args:?} unexpectedly succeeded");
    let error: Value = serde_json::from_slice(&output.stderr).unwrap();
    error["message"].as_str().unwrap().to_owned()
}

#[test]
fn published_versions_survive_source_edits_and_deletion() {
    let root = tempfile::tempdir().unwrap();
    assert_eq!(success(&root, &["module", "list"]), json!({"modules":[]}));
    let path = root.path().join("service.wasm");
    fs::write(&path, CORE).unwrap();
    let publish = ["module", "publish", "api:1.0.0", "service.wasm"];
    let old = success(&root, &publish);
    assert_eq!(success(&root, &publish), old);
    assert_eq!(old["name"], "api");
    assert_eq!(old["version"], "1.0.0");
    assert_eq!(old["reference"], "api:1.0.0");
    assert_eq!(old["size"], CORE.len());
    assert_eq!(old["sha256"], hex::encode(Sha256::digest(CORE)));
    let file = Path::new(old["path"].as_str().unwrap());
    assert!(file.is_absolute());
    assert_eq!(fs::read(file).unwrap(), CORE);
    let alias = success(&root, &["module", "publish", "other:v1", "service.wasm"]);
    assert_eq!(old["path"], alias["path"]);
    fs::write(&path, COMPONENT).unwrap();
    assert!(reject(&root, &publish).contains("different bytes"));
    let new = success(&root, &["module", "publish", "api:2.0.0", "service.wasm"]);
    fs::remove_file(path).unwrap();
    assert_ne!(old["sha256"], new["sha256"]);
    assert_eq!(success(&root, &["module", "inspect", "api:1.0.0"]), old);
    assert_eq!(
        success(&root, &["module", "list", "api"]),
        json!({"modules":[old, new]})
    );
    assert_eq!(
        success(&root, &["validate", "api:2.0.0"])["kind"],
        "component"
    );
    assert_eq!(
        success(&root, &["inspect", "api:1.0.0"])["kind"],
        "core-module"
    );
    assert!(reject(&root, &["module", "inspect", "api:missing"]).contains("unknown"));
}

#[test]
fn validate_references_bytes_and_stored_digest() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("app.wasm");
    for bad in [&b"(module)"[..], &b"\0asm\xff\xff\xff\xff"[..]] {
        fs::write(&path, bad).unwrap();
        reject(&root, &["module", "publish", "app:test", "app.wasm"]);
    }
    fs::write(&path, CORE).unwrap();
    for label in [
        "App:1",
        "app:",
        "app:./1",
        "-app:v1",
        "app:-v1",
        "api:1:2",
        "api:1+2",
        "app",
        &format!("{}:v1", "a".repeat(64)),
        &format!("app:{}", "x".repeat(129)),
    ] {
        reject(&root, &["module", "publish", label, "app.wasm"]);
    }
    assert_eq!(success(&root, &["module", "list"]), json!({"modules":[]}));
    let old = success(&root, &["module", "publish", "app:_RC.wit", "app.wasm"]);
    assert_eq!(
        success(&root, &["validate", "app:_RC.wit"])["kind"],
        "core-module"
    );
    fs::write(path, COMPONENT).unwrap();
    success(&root, &["module", "publish", "app:_rc.wit", "app.wasm"]);
    assert_eq!(success(&root, &["module", "inspect", "app:_RC.wit"]), old);
    // Same size and still valid WebAssembly. Only digest verification can detect this.
    fs::write(old["path"].as_str().unwrap(), COMPONENT).unwrap();
    assert!(reject(&root, &["module", "inspect", "app:_RC.wit"]).contains("SHA-256"));
    assert!(reject(&root, &["validate", "app:_RC.wit"]).contains("SHA-256"));
}

#[test]
fn concurrent_conflicting_publishes_have_exactly_one_winner() {
    let root = tempfile::tempdir().unwrap();
    let publish = |file, bytes| {
        fs::write(root.path().join(file), bytes).unwrap();
        cli(&root)
            .args(["module", "publish", "echo:stable", file, "--json"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    };
    let first = publish("first.wasm", CORE);
    let second = publish("second.wasm", COMPONENT);
    let first = first.wait_with_output().unwrap();
    let second = second.wait_with_output().unwrap();
    assert_ne!(first.status.success(), second.status.success());
    let (winner, loser) = if first.status.success() {
        (first, second)
    } else {
        (second, first)
    };
    assert!(String::from_utf8_lossy(&loser.stderr).contains("different bytes"));
    let expected: Value = serde_json::from_slice(&winner.stdout).unwrap();
    assert_eq!(
        success(&root, &["module", "inspect", "echo:stable"]),
        expected
    );
}
