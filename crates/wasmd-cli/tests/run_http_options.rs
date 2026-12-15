//! Run both HTTP guest formats through the CLI and discover their published ports with ps.
use serde_json::Value;
use std::{
    fs,
    net::{SocketAddr, TcpListener},
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

struct Server(Child);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn request(source: &str, options: &[&str]) -> (u16, String) {
    let root = tempfile::tempdir().unwrap();
    let config = root.path().join("home");
    let log = root.path().join("stderr");
    fs::write(
        root.path().join("service.wasm"),
        wasmd_text::encode(source).unwrap(),
    )
    .unwrap();
    let cli = || {
        let mut command = Command::new(env!("CARGO_BIN_EXE_wasmd"));
        command
            .current_dir(root.path())
            .env("WASMD_CONFIG", &config);
        command
    };
    let mut server = Server(
        cli()
            .args(["run", "service.wasm", "-p", "127.0.0.1:0:8080"])
            .args(options)
            .stdout(Stdio::null())
            .stderr(fs::File::create(&log).unwrap())
            .spawn()
            .unwrap(),
    );
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let diagnostic = fs::read_to_string(&log).unwrap();
        if diagnostic
            .lines()
            .any(|line| line.starts_with("Wasmd serving"))
        {
            break;
        }
        assert!(
            server.0.try_wait().unwrap().is_none() && Instant::now() < deadline,
            "server did not start: {diagnostic}"
        );
        thread::sleep(Duration::from_millis(25));
    }
    let output = cli().args(["ps", "--json"]).output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    let rows = report["instances"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{report}");
    assert_eq!(rows[0]["pid"], server.0.id());
    let id = rows[0]["id"].as_str().unwrap();
    assert!(
        fs::read_to_string(&log)
            .unwrap()
            .contains(&format!("(instance {id})"))
    );
    assert_eq!(rows[0]["module"], "service.wasm");
    assert_eq!(rows[0]["status"], "running");
    let address: SocketAddr = rows[0]["ports"]
        .as_str()
        .unwrap()
        .strip_suffix("->8080/tcp")
        .unwrap()
        .parse()
        .unwrap();
    assert!(
        address.ip().is_loopback() && address.port() != 0,
        "{address}"
    );
    let response = reqwest::blocking::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap()
        .get(format!("http://{address}/"))
        .send()
        .unwrap();
    (response.status().as_u16(), response.text().unwrap())
}

#[test]
fn published_component_runs_its_http_handler_with_worker_and_lifecycle_options() {
    let (status, body) = request(
        include_str!("../../../examples/server.wat"),
        &[
            "--workers",
            "2",
            "--lifecycle",
            "pool",
            "--max-memory-pages",
            "2",
        ],
    );
    assert_eq!(status, 200, "{body}");
    assert!(body.contains("<title>Hello from Wasmd!</title>"), "{body}");
}

#[test]
fn occupied_port_fails_without_creating_a_service_volume() {
    let root = tempfile::tempdir().unwrap();
    fs::write(
        root.path().join("server.wasm"),
        include_bytes!("../../../examples/server.wasm"),
    )
    .unwrap();
    let reserved = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = reserved.local_addr().unwrap();
    let log = root.path().join("stderr");
    let mut server = Server(
        Command::new(env!("CARGO_BIN_EXE_wasmd"))
            .current_dir(root.path())
            .env("WASMD_CONFIG", root.path().join("home"))
            .args(["run", "server.wasm", "-p"])
            .arg(format!("{address}:8080"))
            .stderr(fs::File::create(&log).unwrap())
            .spawn()
            .unwrap(),
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(status) = server.0.try_wait().unwrap() {
            assert!(!status.success());
            break;
        }
        assert!(
            Instant::now() < deadline,
            "server did not report the bind failure"
        );
        thread::sleep(Duration::from_millis(25));
    }
    assert!(fs::read_to_string(log).unwrap().contains("cannot listen"));
    assert!(!root.path().join("home/volumes").exists());
}

#[test]
fn published_core_guest_observes_environment_and_memory_limit() {
    let (status, body) = request(
        CORE_ENV,
        &[
            "-e",
            "FIRST=one",
            "--env",
            "SECOND=two",
            "--max-memory-pages",
            "1",
        ],
    );
    assert_eq!(status, 200, "{body}");
    let mut variables: Vec<_> = body.strip_suffix('\0').unwrap().split('\0').collect();
    variables.sort_unstable();
    assert_eq!(variables, ["FIRST=one", "SECOND=two"]);
}

#[test]
fn core_response_body_limit_is_inclusive() {
    // Preview1 returns the four bytes K=V followed by NUL.
    for (limit, expected) in [("4", 200), ("3", 500)] {
        let (status, body) = request(
            CORE_ENV,
            &[
                "-e",
                "K=V",
                "--max-memory-pages",
                "1",
                "--max-body-bytes",
                limit,
            ],
        );
        assert_eq!(status, expected, "{body}");
        if status == 200 {
            assert_eq!(body, "K=V\0");
        } else {
            let error: Value = serde_json::from_str(&body).unwrap();
            assert_eq!(error["error"]["code"], "WASMD_CLI_INPUT");
        }
    }
}

// Return the Preview1 environment block verbatim using the legacy /exchange HTTP interface.
const CORE_ENV: &str = r#"(module
  (import "wasi_snapshot_preview1" "environ_sizes_get" (func $sizes (param i32 i32) (result i32)))
  (import "wasi_snapshot_preview1" "environ_get" (func $env (param i32 i32) (result i32)))
  (import "wasi_snapshot_preview1" "path_open" (func $open (param i32 i32 i32 i32 i32 i64 i64 i32 i32) (result i32)))
  (import "wasi_snapshot_preview1" "fd_write" (func $write (param i32 i32 i32 i32) (result i32)))
  (import "wasi_snapshot_preview1" "fd_close" (func $close (param i32) (result i32)))
  (memory (export "memory") 1)
  (data (i32.const 128) "env.bin")
  (data (i32.const 144) "response.json")
  (data (i32.const 160) "{\22status\22:200,\22body_file\22:\22env.bin\22}")
  (func $file (param $path i32) (param $len i32) (param $data i32) (param $size i32)
    (if (call $open (i32.const 3) (i32.const 0) (local.get $path) (local.get $len)
        (i32.const 1) (i64.const 64) (i64.const 0) (i32.const 0) (i32.const 0)) (then unreachable))
    (i32.store (i32.const 8) (local.get $data))
    (i32.store (i32.const 12) (local.get $size))
    (if (call $write (i32.load (i32.const 0)) (i32.const 8) (i32.const 1) (i32.const 16)) (then unreachable))
    (if (call $close (i32.load (i32.const 0))) (then unreachable)))
  (func (export "_start")
    (if (i32.ne (memory.grow (i32.const 1)) (i32.const -1)) (then unreachable))
    (if (call $sizes (i32.const 20) (i32.const 24)) (then unreachable))
    (if (call $env (i32.const 256) (i32.const 1024)) (then unreachable))
    (call $file (i32.const 128) (i32.const 7) (i32.const 1024) (i32.load (i32.const 24)))
    (call $file (i32.const 144) (i32.const 13) (i32.const 160) (i32.const 36))))"#;
