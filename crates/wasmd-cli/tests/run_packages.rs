//! Package execution, integrity, and persistent named-volume regression coverage.
use sha2::{Digest as _, Sha256};
use std::{
    fs,
    process::Command,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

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
        command
            .env("WASMD_CONFIG", &self.root)
            .env_remove("WASMD_REGISTRY_TOKEN");
        command
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

#[test]
fn pull_and_run_share_verified_image_cache() {
    let fixture = Fixture::new("package");
    let wasm = wasmd_text::encode("(module (func (export \"answer\") (result i32) i32.const 42))")
        .unwrap();
    let digest = format!("sha256:{}", hex::encode(Sha256::digest(&wasm)));
    let manifest = serde_json::json!({
        "manifest": {"namespace":"test", "name":"answer", "version":"0.1.0", "artifacts":[{
            "name":"module", "digest":digest, "size":wasm.len(), "media_type":"application/wasm", "kind":"core-module"
        }]}, "record":{"version":"0.1.0", "manifest_digest":format!("sha256:{}", "a".repeat(64))}
    }).to_string();
    let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let url = format!("http://{}", server.server_addr());
    let downloads = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&downloads);
    let worker = std::thread::spawn(move || {
        // Five manifests: initial download, corruption repair, and forced refresh.
        for _ in 0..8 {
            let request = server
                .recv_timeout(Duration::from_secs(20))
                .unwrap()
                .expect("registry request");
            if request.url() == "/v1/packages/test/answer/0.1.0" {
                request
                    .respond(tiny_http::Response::from_string(&manifest))
                    .unwrap();
            } else {
                assert_eq!(request.url(), format!("/v1/blobs/{digest}"));
                count.fetch_add(1, Ordering::SeqCst);
                request
                    .respond(tiny_http::Response::from_data(wasm.clone()))
                    .unwrap();
            }
        }
    });
    for round in 0..5 {
        if round == 3 {
            let path = fs::read_dir(fixture.root.join("images"))
                .unwrap()
                .next()
                .unwrap()
                .unwrap()
                .path();
            fs::write(path, b"corrupted cache").unwrap();
        }
        let mut command = fixture.command();
        command.current_dir(&fixture.root);
        if round == 2 {
            command.args([
                "run",
                &format!("{}/test/answer:0.1.0", url.strip_prefix("http://").unwrap()),
                "--json",
            ]);
        } else {
            command.args(["pull", "--registry", &url, "test/answer:0.1.0", "--json"]);
        }
        if round == 2 {
            command.args(["--invoke", "answer"]);
        }
        if round == 4 {
            command.arg("--force");
        }
        let output = command.output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        if round == 2 {
            assert_eq!(value["results"][0]["value"], 42);
        } else {
            let path = std::path::Path::new(value["output"].as_str().unwrap());
            assert_eq!(path.parent().unwrap(), fixture.root.join("images"));
            assert!(path.is_file());
        }
        assert!(!fixture.root.join("answer-0.1.0.wasm").exists());
        assert_eq!(
            downloads.load(Ordering::SeqCst),
            if round < 3 { 1 } else { round - 1 }
        );
    }
    worker.join().unwrap();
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
fn pull_rejects_manual_output_before_contacting_registry() {
    let fixture = Fixture::new("pull-output");
    for option in ["-o", "--output"] {
        let output = fixture
            .command()
            .args(["pull", "test/answer:0.1.0", option, "registry.wasm"])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2));
        assert!(String::from_utf8_lossy(&output.stderr).contains("managed image cache"));
        assert!(!fixture.root.join("images").exists());
    }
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
