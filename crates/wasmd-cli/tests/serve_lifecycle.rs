//! Real HTTP processes: isolation, bounded admission, snapshot fallback and start deadlines.
use std::{
    fs,
    io::{BufRead, BufReader},
    process::{Child, Command, Stdio},
    sync::{Arc, Barrier, mpsc},
    time::{Duration, Instant},
};

struct Service {
    child: Child,
    _root: tempfile::TempDir,
    url: String,
    lines: mpsc::Receiver<String>,
}

impl Drop for Service {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        if std::thread::panicking() {
            for line in self.lines.try_iter() {
                eprintln!("server diagnostic: {line}");
            }
        }
    }
}

impl Service {
    fn start(source: &str, arguments: &[&str]) -> Self {
        let root = tempfile::tempdir().unwrap();
        let module = root.path().join("service.wasm");
        fs::write(&module, wasmd_text::encode(source).unwrap()).unwrap();
        let mut child = Command::new(env!("CARGO_BIN_EXE_wasmd"))
            .env("WASMD_CONFIG", root.path().join("home"))
            .arg("run")
            .arg(module)
            .args(["-p", "127.0.0.1:0:8080", "-v"])
            .arg(format!("{}:/data", root.path().join("data").display()))
            .args(["--lifecycle-metrics", "on"])
            .args(arguments)
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let stderr = child.stderr.take().unwrap();
        let (sender, lines) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                if sender.send(line).is_err() {
                    break;
                }
            }
        });
        let mut service = Self {
            child,
            _root: root,
            url: String::new(),
            lines,
        };
        let ready = service.lines.recv_timeout(Duration::from_secs(30)).unwrap();
        assert!(ready.starts_with("Wasmd serving"), "{ready}");
        ready
            .split(" on ")
            .nth(1)
            .unwrap()
            .split(" with WASI")
            .next()
            .unwrap()
            .clone_into(&mut service.url);
        service
    }

    fn metrics(&self) -> serde_json::Value {
        self.event("wasmd.serve.lifecycle")
    }

    fn event(&self, name: &str) -> serde_json::Value {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let line = self
                .lines
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .unwrap();
            let event: serde_json::Value = serde_json::from_str(&line).unwrap();
            if event["event"] == name {
                return event;
            }
        }
    }
}

fn client() -> reqwest::blocking::Client {
    reqwest::blocking::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap()
}

fn echo_source() -> String {
    let envelope = r#"{"status":200,"body_file":"request.body"}"#;
    format!(
        r#"(module
        (import "wasi_snapshot_preview1" "path_open" (func $open (param i32 i32 i32 i32 i32 i64 i64 i32 i32) (result i32)))
        (import "wasi_snapshot_preview1" "fd_write" (func $write (param i32 i32 i32 i32) (result i32)))
        (import "wasi_snapshot_preview1" "fd_close" (func $close (param i32) (result i32)))
        (memory (export "memory") 1 1)
        (data (i32.const 128) "response.json")
        (data (i32.const 160) "{}")
        (func (export "_start")
            i32.const 3 i32.const 0 i32.const 128 i32.const 13 i32.const 1
            i64.const 64 i64.const 0 i32.const 0 i32.const 0 call $open
            if unreachable end
            i32.const 8 i32.const 160 i32.store
            i32.const 12 i32.const {} i32.store
            i32.const 0 i32.load i32.const 8 i32.const 1 i32.const 16 call $write
            if unreachable end
            i32.const 0 i32.load call $close drop))"#,
        envelope.replace('"', "\\22"),
        envelope.len()
    )
}

#[test]
fn concurrent_core_requests_echo_independent_exchange_bodies_in_every_policy() {
    for mode in ["fresh", "pool", "snapshot"] {
        let service = Service::start(
            &echo_source(),
            &[
                "--lifecycle",
                mode,
                "--workers",
                "4",
                "--queue-capacity",
                "32",
            ],
        );
        let client = client();
        std::thread::scope(|scope| {
            for i in 0..16 {
                let (url, client) = (&service.url, &client);
                scope.spawn(move || {
                    let body = format!("isolated-request-{i}");
                    let response = client
                        .post(url)
                        .body(body.clone())
                        .send()
                        .unwrap_or_else(|error| panic!("policy={mode} request={i}: {error:?}"));
                    assert_eq!(response.status(), 200);
                    assert_eq!(response.text().unwrap(), body);
                });
            }
        });
        let metrics = (0..16).map(|_| service.metrics()).collect::<Vec<_>>();
        assert!(metrics.iter().all(|metric| metric["status"] == 200));
        // Completed log order may differ from execution order across workers.
        if mode != "fresh" {
            assert!(metrics.iter().any(|metric| metric["pool"]["in_use"] == 0));
            assert!(
                metrics
                    .iter()
                    .any(|metric| metric["pool"]["admitted"] == 16)
            );
            assert!(metrics.iter().all(|metric| metric["pool"]["rejected"] == 0));
        }
        if mode == "snapshot" {
            assert!(
                metrics
                    .iter()
                    .any(|metric| metric["snapshots"]["fallbacks"] == 16)
            );
            assert!(
                metrics
                    .iter()
                    .all(|metric| metric["snapshots"]["captures"] == 0)
            );
        }
    }
}

#[test]
fn component_http_uses_snapshot_and_preserves_failure_semantics() {
    let source = include_str!("../../../examples/component/wasi02-http-no-response.wat");
    let service = Service::start(source, &["--lifecycle", "snapshot"]);
    for _ in 0..3 {
        let response = client().get(&service.url).send().unwrap();
        assert_eq!(response.status(), 500);
        let body: serde_json::Value = response.json().unwrap();
        assert_eq!(body["error"]["code"], "WASMD_SERVE_TRAP");
    }
    let error = service.event("wasmd.serve.error");
    assert!(
        error["message"]
            .as_str()
            .unwrap()
            .contains("without setting response-outparam")
    );
    let metrics = (0..3).map(|_| service.metrics()).last().unwrap();
    assert_eq!(metrics["snapshots"]["captures"], 1);
    assert_eq!(metrics["snapshots"]["hits"], 2);
    assert_eq!(metrics["pool"]["in_use"], 0);
}

#[test]
fn guest_diagnostics_go_to_the_server_log() {
    let service = Service::start(
        r#"(module
        (import "wasi_snapshot_preview1" "fd_write" (func $write (param i32 i32 i32 i32) (result i32)))
        (memory (export "memory") 1)
        (data (i32.const 32) "local diagnostic")
        (func (export "_start")
            (i32.store (i32.const 0) (i32.const 32))
            (i32.store (i32.const 4) (i32.const 16))
            (drop (call $write (i32.const 2) (i32.const 0) (i32.const 1) (i32.const 16)))
            unreachable))"#,
        &[],
    );
    let response = client().get(&service.url).send().unwrap();
    assert_eq!(response.status(), 500);
    let body: serde_json::Value = response.json().unwrap();
    assert_eq!(body["error"]["code"], "WASMD_SERVE_TRAP");
    assert!(!body.to_string().contains("local diagnostic"));
    let error = service.event("wasmd.serve.error");
    assert_eq!(error["guest_stderr"], "local diagnostic");
}

#[test]
fn capacity_rejection_is_503_and_does_not_poison_following_requests() {
    let service = Service::start(
        &echo_source(),
        &["--lifecycle", "pool", "--pool-max-bytes", "0"],
    );
    for _ in 0..2 {
        let response = client().get(&service.url).send().unwrap();
        assert_eq!(response.status(), 503);
        let body: serde_json::Value = response.json().unwrap();
        assert_eq!(body["error"]["code"], "WASMD_SERVE_CAPACITY");
        let metrics = service.metrics();
        assert_eq!(metrics["pool"]["in_use"], 0);
        assert_eq!(metrics["pool"]["admitted"], 0);
    }
}

#[test]
fn start_deadline_and_full_queue_are_bounded_and_recover_capacity() {
    let service = Service::start(
        r#"(module
        (func $start (loop $forever br $forever)) (start $start)
        (func (export "_start")))"#,
        &[
            "--lifecycle",
            "snapshot",
            "--workers",
            "1",
            "--queue-capacity",
            "1",
            "--timeout-ms",
            "300",
            "--fuel",
            "18446744073709551615",
        ],
    );
    let barrier = Arc::new(Barrier::new(12));
    let statuses = std::thread::scope(|scope| {
        let mut threads = Vec::new();
        for _ in 0..12 {
            let (barrier, url) = (&barrier, &service.url);
            threads.push(scope.spawn(move || {
                let client = client();
                barrier.wait();
                let response = client.get(url).send().unwrap();
                let status = response.status().as_u16();
                let body: serde_json::Value = response.json().unwrap();
                if status == 500 {
                    assert_eq!(body["error"]["code"], "WASMD_SERVE_LINK");
                } else {
                    assert_eq!(body["error"]["code"], "WASMD_SERVE_BUSY");
                }
                status
            }));
        }
        threads
            .into_iter()
            .map(|thread| thread.join().unwrap())
            .collect::<Vec<_>>()
    });
    assert!(statuses.contains(&503));
    assert!(statuses.contains(&500));
    for _ in statuses.iter().filter(|status| **status == 500) {
        let event = service.event("wasmd.serve.error");
        assert!(
            event["message"].as_str().unwrap().contains("cancel"),
            "{event}"
        );
        assert_eq!(service.metrics()["pool"]["in_use"], 0);
    }
    let next = client().get(&service.url).send().unwrap();
    assert_eq!(next.status(), 500);
    assert_eq!(service.metrics()["pool"]["in_use"], 0);
}

#[test]
fn invalid_lifecycle_options_are_rejected_before_opening_a_service() {
    for arguments in [
        vec!["--lifecycle", "reuse-live"],
        vec!["--workers", "0"],
        vec!["--workers", "257"],
        vec!["--queue-capacity", "0"],
        vec!["--pool-max-bytes", "1"],
        vec!["--lifecycle", "pool", "--snapshot-max-bytes", "1"],
        vec!["--lifecycle", "snapshot", "--snapshot-max-bytes", "-1"],
        vec!["--lifecycle-metrics", "yes"],
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_wasmd"))
            .args(["run", "missing.wasm"])
            .args(arguments)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2));
    }
}
