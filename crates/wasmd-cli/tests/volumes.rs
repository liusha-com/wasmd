//! Persistent named volumes and local HTTP listener option checks.
use std::{fs, process::Command};

struct Fixture {
    root: std::path::PathBuf,
}
impl Fixture {
    fn new(name: &str) -> Self {
        let root = std::env::temp_dir().join(format!("wasmd-run-{name}-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        Self { root }
    }
    fn command(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_wasmd"));
        command.env("WASMD_CONFIG", &self.root);
        command
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

#[test]
fn named_volume_retains_guest_writes_across_processes() {
    let fixture = Fixture::new("volume");
    let module = fixture.root.join("counter.wat");
    fs::write(&module, r#"(module
      (import "wasi_snapshot_preview1" "path_open" (func $open (param i32 i32 i32 i32 i32 i64 i64 i32 i32) (result i32)))
      (import "wasi_snapshot_preview1" "fd_read" (func $read (param i32 i32 i32 i32) (result i32)))
      (import "wasi_snapshot_preview1" "fd_seek" (func $seek (param i32 i64 i32 i32) (result i32)))
      (import "wasi_snapshot_preview1" "fd_write" (func $write (param i32 i32 i32 i32) (result i32)))
      (memory (export "memory") 1)
      (data (i32.const 100) "count")
      (func (export "_start")
        i32.const 3 i32.const 0 i32.const 100 i32.const 5 i32.const 1 i64.const 70 i64.const 0 i32.const 0 i32.const 0 call $open
        if unreachable end
        i32.const 8 i32.const 64 i32.store
        i32.const 12 i32.const 1 i32.store
        i32.const 0 i32.load i32.const 8 i32.const 1 i32.const 16 call $read if unreachable end
        i32.const 0 i32.load i64.const 0 i32.const 0 i32.const 24 call $seek if unreachable end
        i32.const 64 i32.const 64 i32.load8_u i32.const 1 i32.add i32.store8
        i32.const 0 i32.load i32.const 8 i32.const 1 i32.const 16 call $write if unreachable end))"#).unwrap();
    for expected in [1_u8, 2] {
        let output = fixture
            .command()
            .args(["run", "-v", "counter:/data"])
            .arg(&module)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            fs::read(fixture.root.join("volumes/counter/_data/count")).unwrap(),
            [expected]
        );
    }
    let output = fixture
        .command()
        .args(["volume", "inspect", "counter"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let output = fixture.command().args(["volume", "ls"]).output().unwrap();
    assert!(String::from_utf8_lossy(&output.stdout).contains("counter"));
}

#[test]
fn removed_options_and_invalid_ports_are_rejected() {
    let fixture = Fixture::new("invalid");
    for args in [
        vec!["serve", "missing.wasm"],
        vec!["run", "missing.wasm", "--listen", "127.0.0.1:8080"],
        vec!["run", "missing.wasm", "--data", "state"],
        vec!["run", "-p", "8080:8080/udp", "missing.wasm"],
        vec!["run", "-p", "8080:0", "missing.wasm"],
        vec!["run", "-p", "8080:8080", "-p", "9090:9090", "missing.wasm"],
    ] {
        let output = fixture.command().args(args).output().unwrap();
        assert_eq!(
            output.status.code(),
            Some(2),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}
