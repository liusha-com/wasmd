//! Exercise project-scoped and external volumes with real guest writes.

use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn command(dir: &Path, action: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_wasmd"))
        .current_dir(dir)
        .env("WASMD_CONFIG", dir.join("home"))
        .args(["compose", action, "-f", "wasmd.yaml"])
        .output()
        .unwrap()
}

fn up(dir: &Path, project: &str, service: &str, declaration: &str) -> Output {
    fs::write(dir.join("wasmd.yaml"), format!(
        "name: {project}\nvolumes:\n  data: {declaration}\nservices:\n  {service}:\n    source: ./append.wasm\n    volumes: ['data:/data']\n"
    )).unwrap();
    command(dir, "up")
}

fn success(output: &Output) {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn volumes_share_persistent_files_only_when_addressing_the_same_storage() {
    let project = tempfile::tempdir().unwrap();
    let dir = project.path();
    let wasm = wasmd_text::encode(r#"(module
        (import "wasi_snapshot_preview1" "path_open" (func $open (param i32 i32 i32 i32 i32 i64 i64 i32 i32) (result i32)))
        (import "wasi_snapshot_preview1" "fd_write" (func $write (param i32 i32 i32 i32) (result i32)))
        (memory (export "memory") 1)
        (data (i32.const 64) "logX")
        (func (export "_start")
          (if (call $open (i32.const 3) (i32.const 0) (i32.const 64) (i32.const 3)
                (i32.const 1) (i64.const 64) (i64.const 0) (i32.const 1) (i32.const 0)) (then unreachable))
          (i32.store (i32.const 8) (i32.const 67))
          (i32.store (i32.const 12) (i32.const 1))
          (if (call $write (i32.load (i32.const 0)) (i32.const 8) (i32.const 1) (i32.const 16)) (then unreachable))))"#).unwrap();
    fs::write(dir.join("append.wasm"), wasm).unwrap();
    let volumes = dir.join("home/volumes");
    let first = volumes.join("team_data/_data/log");
    success(&up(dir, "team", "writer", "null"));
    assert_eq!(fs::read(&first).unwrap(), b"X");
    success(&command(dir, "down"));
    success(&up(dir, "team", "reporter", "{}"));
    assert_eq!(fs::read(&first).unwrap(), b"XX");
    success(&up(dir, "other", "writer", "{}"));
    assert_eq!(
        fs::read(volumes.join("other_data/_data/log")).unwrap(),
        b"X"
    );
    success(&up(
        dir,
        "other",
        "writer",
        "{external: true, name: team_data}",
    ));
    assert_eq!(fs::read(&first).unwrap(), b"XXX");

    let failed = up(dir, "team", "writer", "{external: true, name: absent}");
    assert!(!failed.status.success());
    assert!(String::from_utf8_lossy(&failed.stderr).contains("external volume"));
    assert!(!volumes.join("absent").exists());
}
