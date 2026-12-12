//! Exercise volume cleanup through the CLI, including pre-tracking volume directories.
use serde_json::{Value, json};
use std::{
    fs,
    path::PathBuf,
    process::{Command, Output, Stdio},
};

const AUTO: &str = "run-0123456789abcdef01234567";
const BUSY: &str = "run-aaaaaaaaaabbbbbbbbbbcccc";

struct Volumes(tempfile::TempDir);

impl Volumes {
    fn new() -> Self {
        Self(tempfile::tempdir().unwrap())
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.path().join("volumes").join(name)
    }

    fn legacy(&self, name: &str) {
        let data = self.path(name).join("_data");
        fs::create_dir_all(&data).unwrap();
        fs::write(data.join("marker"), name).unwrap();
    }

    fn verify(&self, name: &str) {
        assert_eq!(
            fs::read(self.path(name).join("_data/marker")).unwrap(),
            name.as_bytes()
        );
    }

    fn lease(&self, name: &str) -> fs::File {
        let locks = self.0.path().join("volume-locks");
        fs::create_dir_all(&locks).unwrap();
        let file = fs::File::create_new(locks.join(name)).unwrap();
        fs4::FileExt::lock_shared(&file).unwrap();
        file
    }

    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_wasmd"))
            .arg("volume")
            .args(args)
            .arg("--json")
            .env("WASMD_CONFIG", self.0.path())
            .stdin(Stdio::null())
            .output()
            .unwrap()
    }

    fn json(&self, args: &[&str]) -> Value {
        let output = self.run(args);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice(&output.stdout).unwrap()
    }
}

#[test]
fn default_prune_previews_and_removes_only_unused_automatic_volumes() {
    let volumes = Volumes::new();
    let named = [
        "database",
        "run-abc",
        "run-FFFFFFFFFFFFFFFFFFFFFFFF",
        "run-0123456789abcdef012345678",
    ];
    for name in [AUTO, BUSY].into_iter().chain(named) {
        volumes.legacy(name);
    }
    let lease = volumes.lease(BUSY);
    let preview = volumes.json(&["prune", "--dry-run"]);
    assert_eq!(preview["candidate_volumes"], json!([AUTO]));
    assert_eq!(preview["in_use_volumes"], json!([BUSY]));
    assert_eq!(preview["removed_volumes"], json!([]));
    assert!(!volumes.0.path().join("volume-locks").join(AUTO).exists());
    assert!(!volumes.run(&["prune"]).status.success());
    for name in [AUTO, BUSY].into_iter().chain(named) {
        volumes.verify(name);
    }

    let result = volumes.json(&["prune", "--force"]);
    assert_eq!(result["removed_volumes"], json!([AUTO]));
    assert_eq!(result["in_use_volumes"], json!([BUSY]));
    assert!(!volumes.path(AUTO).exists());
    volumes.verify(BUSY);
    drop(lease);
    assert_eq!(
        volumes.json(&["prune", "-f"])["removed_volumes"],
        json!([BUSY])
    );
    assert!(!volumes.path(BUSY).exists());
    assert_eq!(volumes.json(&["prune", "-f"])["removed_volumes"], json!([]));
    for name in named {
        volumes.verify(name);
    }
}

#[test]
fn all_includes_named_volumes_and_keeps_leased_data_even_with_force() {
    let volumes = Volumes::new();
    volumes.legacy("active");
    volumes.legacy("unused");
    let lease = volumes.lease("active");
    let preview = volumes.json(&["prune", "--all", "--dry-run"]);
    assert_eq!(preview["candidate_volumes"], json!(["unused"]));
    assert_eq!(preview["in_use_volumes"], json!(["active"]));
    assert_eq!(preview["removed_volumes"], json!([]));
    volumes.verify("unused");
    let result = volumes.json(&["prune", "-a", "-f"]);
    assert_eq!(result["removed_volumes"], json!(["unused"]));
    assert_eq!(result["in_use_volumes"], json!(["active"]));
    assert!(!volumes.path("unused").exists());
    volumes.verify("active");
    drop(lease);
    assert_eq!(
        volumes.json(&["prune", "--all", "--force"])["removed_volumes"],
        json!(["active"])
    );
    assert!(!volumes.path("active").exists());
}

#[test]
fn rm_removes_requested_names_and_rejects_invalid_missing_and_busy_volumes() {
    let volumes = Volumes::new();
    for name in ["first", "second", "busy"] {
        volumes.legacy(name);
    }
    let lease = volumes.lease("busy");
    for args in [
        &["rm"][..],
        &["rm", "../outside"],
        &["rm", "missing"],
        &["rm", "busy"],
        &["rm", "first", "busy"],
        &["rm", "second", "missing"],
        &["rm", "first", "../outside"],
        &["prune", "--unknown"],
        &["prune", "first"],
    ] {
        assert!(
            !volumes.run(args).status.success(),
            "unexpected success for {args:?}"
        );
    }
    volumes.verify("first");
    volumes.verify("second");
    let report = volumes.json(&["rm", "first", "second"]);
    assert_eq!(report["removed_volumes"], json!(["first", "second"]));
    assert!(!volumes.path("first").exists());
    assert!(!volumes.path("second").exists());
    assert!(!volumes.run(&["rm", "first"]).status.success());
    volumes.verify("busy");
    drop(lease);
    volumes.json(&["rm", "busy"]);
    assert!(!volumes.path("busy").exists());
}
