//! Real HTTP processes: isolation, concurrent admission, snapshot fallback and start deadlines.
use std::{
    collections::HashMap,
    fs,
    io::{BufRead, BufReader},
    process::{Child, Command, Stdio},
    sync::{Barrier, mpsc},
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
            let event = self.next_event(deadline);
            if event["event"] == name {
                return event;
            }
        }
    }

    fn next_event(&self, deadline: Instant) -> serde_json::Value {
        let line = self
            .lines
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .unwrap();
        serde_json::from_str(&line).unwrap()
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

// Prefix each response with a byte from persistent guest state. Single-letter
// bodies exercise guest faults, including traps after a successful respond().
const REACTOR: &str = r#"(module
    (import "wasmd_http_v1" "request_body" (func $body (param i32 i32) (result i32)))
    (import "wasmd_http_v1" "respond" (func $send (param i32 i32 i32 i32) (result i32)))
    (memory (export "memory") 1 1)
    (global $count (mut i32) (i32.const 0))
    (data (i32.const 0) "{\22status\22:200}")
    (func (export "_initialize") i32.const 40 global.set $count)
    (func (export "wasmd_http_handle") (local $len i32) (local $tag i32)
        global.get $count i32.const 1 i32.add global.set $count
        i32.const 1024 global.get $count i32.store8
        i32.const 0 i32.const 0 call $body local.set $len
        i32.const 1025 local.get $len call $body local.get $len i32.ne if unreachable end
        local.get $len if i32.const 1025 i32.load8_u local.set $tag end
        local.get $tag i32.const 78 i32.eq if return end
        local.get $tag i32.const 76 i32.eq if loop br 0 end end
        local.get $tag i32.const 77 i32.eq if
            i32.const 0 i32.const 14 i32.const -1 i32.const 1 call $send drop
        end
        i32.const 0 i32.const 14 i32.const 1024 local.get $len i32.const 1 i32.add call $send drop
        local.get $tag i32.const 84 i32.eq if unreachable end
        local.get $tag i32.const 68 i32.eq if
            i32.const 0 i32.const 14 i32.const 0 i32.const 0 call $send drop
        end))"#;

#[test]
fn keep_alive_burst_never_strands_an_accepted_connection() {
    use std::{
        io::{Read as _, Write as _},
        net::TcpStream,
    };

    let service = Service::start(REACTOR, &["--lifecycle", "persistent"]);
    let addr = service.url.strip_prefix("http://").unwrap();
    let connections: Vec<_> = (0..16)
        .map(|_| {
            let stream = TcpStream::connect(addr).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(10)))
                .unwrap();
            stream
        })
        .collect();
    // Leave every connection open. Previously the last request could stall
    // indefinitely until an earlier keep-alive connection was closed.
    let mut calls = HashMap::new();
    for _ in 0..2 {
        for mut stream in &connections {
            stream
                .write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\n\r\n")
                .unwrap();
        }
        let mut counters = Vec::new();
        for stream in &connections {
            let mut reader = BufReader::new(stream);
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            assert!(line.starts_with("HTTP/1.1 200 "), "{line}");
            loop {
                line.clear();
                assert_ne!(reader.read_line(&mut line).unwrap(), 0);
                if line == "\r\n" {
                    break;
                }
            }
            let mut byte = [0];
            reader.read_exact(&mut byte).unwrap();
            counters.push(byte[0]);
        }
        // The pool grows on demand. Each persistent instance must still
        // advance its own counter for every response across both rounds.
        let mut expected = Vec::new();
        for _ in &connections {
            let metrics = service.metrics();
            let reactor = &metrics["reactor"];
            assert_eq!(metrics["status"], 200);
            assert_eq!(reactor["starts"], 1);
            let count = calls
                .entry(reactor["worker"].as_u64().unwrap())
                .or_insert(0u8);
            assert_eq!(reactor["reused"], *count);
            expected.push(41 + *count);
            *count += 1;
        }
        counters.sort_unstable();
        expected.sort_unstable();
        assert_eq!(counters, expected);
    }
}

#[test]
fn parallel_uploads_do_not_reserve_an_instance_or_block_ready_requests() {
    use std::{
        io::{Read as _, Write as _},
        net::TcpStream,
    };
    let service = Service::start(REACTOR, &["--lifecycle", "persistent"]);
    let addr = service.url.strip_prefix("http://").unwrap();
    let mut uploads = Vec::new();
    for _ in 0..4 {
        let mut slow = TcpStream::connect(addr).unwrap();
        slow.set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        slow.write_all(b"POST / HTTP/1.1\r\nHost: localhost\r\nContent-Length: 1\r\nExpect: 100-continue\r\nConnection: close\r\n\r\n").unwrap();
        let mut reader = BufReader::new(slow);
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        assert!(line.contains(" 100 "), "{line}");
        uploads.push(reader);
    }
    let response = client().post(&service.url).body("fast").send().unwrap();
    assert_eq!(response.text().unwrap(), ")fast");
    let first = service.metrics();
    // Finish one upload at a time. The same persistent instance should
    // handle each request in order, including the earlier fast response.
    for (index, mut upload) in uploads.into_iter().enumerate() {
        upload.get_mut().write_all(b"a").unwrap();
        let mut response = Vec::new();
        upload.read_to_end(&mut response).unwrap();
        assert!(response.ends_with(&[42 + u8::try_from(index).unwrap(), b'a']));
        let metrics = service.metrics();
        assert_eq!(metrics["reactor"]["worker"], first["reactor"]["worker"]);
        assert_eq!(metrics["reactor"]["reused"], index + 1);
    }
}

#[test]
fn only_persistent_reactors_retain_guest_state_across_requests() {
    let client = client();
    for policy in ["fresh", "pool", "snapshot", "persistent"] {
        let service = Service::start(REACTOR, &["--lifecycle", policy]);
        for (index, body) in [b"abc\0\xff".as_slice(), b"", b"z"].into_iter().enumerate() {
            let response = client
                .post(&service.url)
                .body(body.to_vec())
                .send()
                .unwrap();
            assert_eq!(response.status(), 200);
            let reused = if policy == "persistent" { index } else { 0 };
            let bytes = response.bytes().unwrap();
            assert_eq!(usize::from(bytes[0]), 41 + reused);
            assert_eq!(&bytes[1..], body);
            let metrics = service.metrics();
            assert_eq!(metrics["reactor"]["starts"], index + 1 - reused);
            assert_eq!(metrics["reactor"]["reused"], reused);
        }
    }
}

#[test]
fn failed_handlers_discard_state_and_any_staged_response() {
    let service = Service::start(
        REACTOR,
        &[
            "--lifecycle",
            "persistent",
            "--max-body-bytes",
            "8",
            "--timeout-ms",
            "300",
        ],
    );
    let client = client();
    let post = |body: &'static str| client.post(&service.url).body(body).send().unwrap();
    assert_eq!(post("a").text().unwrap(), ")a");
    assert_eq!(post("123456789").status(), 413);
    assert_eq!(post("b").text().unwrap(), "*b");
    for _ in 0..3 {
        service.metrics();
    }
    for (index, fault) in ["T", "N", "D", "L", "M", "12345678"].iter().enumerate() {
        assert_eq!(post(fault).status(), 500);
        assert_eq!(service.metrics()["reactor"]["discarded"], index + 1);
        assert_eq!(post("ok").text().unwrap(), ")ok");
        assert_eq!(service.metrics()["reactor"]["starts"], index + 2);
    }
}

#[test]
fn request_metadata_is_scoped_to_the_current_call() {
    let service = Service::start(
        r#"(module
            (import "wasmd_http_v1" "request_head" (func $head (param i32 i32) (result i32)))
            (import "wasmd_http_v1" "respond" (func $send (param i32 i32 i32 i32) (result i32)))
            (memory (export "memory") 1 1)
            (data (i32.const 0) "{\22status\22:200}")
            (func (export "wasmd_http_handle") (local $size i32)
                i32.const 0 i32.const 1 call $head local.set $size
                i32.const 64 local.get $size call $head local.get $size i32.ne if unreachable end
                i32.const 0 i32.const 14 i32.const 64 local.get $size call $send drop))"#,
        &["--lifecycle", "persistent"],
    );
    let client = client();
    let head: serde_json::Value = client
        .post(format!("{}/jobs?a=1%202", service.url))
        .header("X-Test", "one")
        .send()
        .unwrap()
        .json()
        .unwrap();
    assert_eq!(head["method"], "POST");
    assert_eq!(head["path"], "/jobs");
    assert_eq!(head["query"], "a=1%202");
    assert_eq!(head["headers"]["x-test"], "one");
    assert!(head.get("body_file").is_none());
    assert_eq!(service.metrics()["reactor"]["reused"], 0);
    let next: serde_json::Value = client.get(&service.url).send().unwrap().json().unwrap();
    assert_eq!(next["method"], "GET");
    assert_eq!(next["path"], "/");
    assert_eq!(next["query"], "");
    assert!(next["headers"].get("x-test").is_none());
    assert_eq!(service.metrics()["reactor"]["reused"], 1);
}

#[test]
fn execution_timeout_replaces_only_the_interrupted_session() {
    let service = Service::start(
        REACTOR,
        &["--lifecycle", "persistent", "--timeout-ms", "300"],
    );
    let client = client();
    let post = |body: &'static str| client.post(&service.url).body(body).send().unwrap();
    assert_eq!(post("ok").text().unwrap(), ")ok");
    assert_eq!(post("L").status(), 500);
    let event = service.event("wasmd.serve.error");
    assert!(event["message"].as_str().unwrap().contains("cancel"));
    assert_eq!(service.metrics()["reactor"]["discarded"], 1);
    assert_eq!(post("ok").text().unwrap(), ")ok");
    assert_eq!(post("ok").text().unwrap(), "*ok");
}

// A shared start counter makes overlapping calls observable without relying on
// arrival order or sleeps. Each turn re-reads its own request into the same
// scratch buffer. The first call cannot finish until a second call has started.
const ASYNC_REACTOR: &str = r#"(module
    (import "wasmd_http_v1" "request_body" (func $body (param i32 i32) (result i32)))
    (import "wasmd_http_v1" "respond" (func $send (param i32 i32 i32 i32) (result i32)))
    (memory (export "memory") 1 1)
    (global $starts (mut i32) (i32.const 0))
    (global $first (mut i32) (i32.const 0))
    (global $polls (mut i32) (i32.const 0))
    (data (i32.const 0) "{\22status\22:200}")
    (func (export "wasmd_http_poll") (param $id i32) (param $op i32) (result i32)
        (local $len i32) (local $tag i32)
        local.get $op i32.eqz if
            global.get $starts i32.const 1 i32.add global.set $starts
            global.get $starts i32.const 1 i32.eq if
                local.get $id global.set $first
            end
        else
            local.get $id global.get $first i32.ne if unreachable end
            local.get $op i32.const 2 i32.eq if
                ;; Make cancellation observable to the next request.
                global.get $starts i32.const 5 i32.add global.set $starts
                i32.const 0 return
            end
            local.get $op i32.const 1 i32.ne if unreachable end
        end
        i32.const 1025 i32.const 64 call $body local.set $len
        i32.const 1025 i32.load8_u local.set $tag
        ;; W: wait for the other request to start on this same instance.
        local.get $tag i32.const 87 i32.eq if
            global.get $starts i32.const 1 i32.eq if i32.const 5 return end
            local.get $op i32.eqz local.get $id global.get $first i32.eq i32.and
            if unreachable end
        end
        ;; P: a suspended request whose deadline precedes its next poll.
        local.get $tag i32.const 80 i32.eq if i32.const 60000 return end
        ;; L: this turn never cooperates. A timer on the executor alone cannot interrupt it.
        local.get $tag i32.const 76 i32.eq if loop br 0 end end
        ;; T: the second call traps while the first is suspended.
        local.get $tag i32.const 84 i32.eq if
            global.get $starts i32.const 1 i32.eq if i32.const 60000 return end
            unreachable
        end
        ;; F: two 300ms waits exceed a 500ms deadline only when counted together.
        local.get $tag i32.const 70 i32.eq if
            global.get $polls i32.const 1 i32.add global.set $polls
            global.get $polls i32.const 3 i32.lt_u if i32.const 300 return end
        end
        i32.const 1024 global.get $starts i32.const 48 i32.add i32.store8
        i32.const 0 i32.const 14 i32.const 1024 local.get $len i32.const 1 i32.add call $send drop
        ;; S: deliberately violate the ABI by yielding after staging a response.
        local.get $tag i32.const 83 i32.eq))"#;

fn overlapping_posts(
    service: &Service,
    a: &'static str,
    b: &'static str,
) -> [reqwest::blocking::Response; 2] {
    let client = client();
    let url = &service.url;
    std::thread::scope(|scope| {
        let first = scope.spawn(|| client.post(url).body(a).send().unwrap());
        let second = client.post(url).body(b).send().unwrap();
        [first.join().unwrap(), second]
    })
}

#[test]
fn cooperative_requests_can_cross_the_old_upload_and_task_limit() {
    use std::{
        io::{Read as _, Write as _},
        net::TcpStream,
    };
    // No request can finish until the last one enters the same guest.
    let service = Service::start(
        r#"(module
            (import "wasmd_http_v1" "respond" (func $send (param i32 i32 i32 i32) (result i32)))
            (memory (export "memory") 1)
            (data (i32.const 0) "{\22status\22:200}")
            (global $arrived (mut i32) (i32.const 0))
            (func (export "wasmd_http_poll") (param i32) (param $op i32) (result i32)
                local.get $op i32.const 2 i32.eq if i32.const 0 return end
                local.get $op i32.eqz if
                    global.get $arrived i32.const 1 i32.add global.set $arrived
                end
                global.get $arrived i32.const 65 i32.lt_u if i32.const 10 return end
                i32.const 0 i32.const 14 i32.const 0 i32.const 0 call $send))"#,
        &[],
    );
    let addr = service.url.strip_prefix("http://").unwrap();
    let mut uploads = Vec::new();
    for _ in 0..65 {
        let mut stream = TcpStream::connect(addr).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        stream.write_all(b"POST / HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nContent-Length: 1\r\nExpect: 100-continue\r\n\r\n").unwrap();
        let mut status = [0; 25];
        stream.read_exact(&mut status).unwrap();
        assert_eq!(&status, b"HTTP/1.1 100 Continue\r\n\r\n");
        uploads.push(stream);
    }
    for stream in &mut uploads {
        stream.write_all(b"x").unwrap();
    }
    for mut stream in uploads {
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        assert!(response.starts_with("HTTP/1.1 200 "), "{response}");
    }
}

#[test]
fn async_requests_share_one_instance_and_keep_their_own_bodies() {
    let service = Service::start(ASYNC_REACTOR, &[]);
    let [first, second] = overlapping_posts(&service, "Wone", "Wtwo");
    assert_eq!(first.text().unwrap(), "2Wone");
    assert_eq!(second.text().unwrap(), "2Wtwo");
}

#[test]
fn async_pending_timeout_drops_only_the_expired_task() {
    let client = client();
    for tag in ["P", "F"] {
        let service = Service::start(ASYNC_REACTOR, &["--timeout-ms", "500"]);
        let response = client.post(&service.url).body(tag).send().unwrap();
        assert_eq!(response.status(), 500);
        let body: serde_json::Value = response.json().unwrap();
        assert_eq!(body["error"]["code"], "WASMD_SERVE_TRAP");
        let error = service.event("wasmd.serve.error");
        assert_eq!(error["execution"]["worker"], 0);
        assert_eq!(error["execution"]["timeout_ms"], 500);
        assert_eq!(error["execution"]["client_closed"], false);
        let next = client.post(&service.url).body("ok").send().unwrap();
        assert_eq!(next.text().unwrap(), "7ok");
    }
}

#[test]
fn async_runaway_turn_discards_the_instance_and_restores_capacity() {
    let service = Service::start(ASYNC_REACTOR, &["--timeout-ms", "300"]);
    let client = client();
    let response = client.post(&service.url).body("L").send().unwrap();
    assert_eq!(response.status(), 500);
    assert_eq!(
        service.event("wasmd.serve.error")["message"],
        "execution cancelled"
    );
    assert_eq!(service.metrics()["reactor"]["discarded"], 1);
    let next = client.post(&service.url).body("ok").send().unwrap();
    assert_eq!(next.text().unwrap(), "1ok");
}

#[test]
fn async_ingress_rejects_oversize_before_reading_and_serves_during_upload() {
    use std::{io::Write as _, net::TcpStream};
    let service = Service::start(ASYNC_REACTOR, &["--max-body-bytes", "16"]);
    let address = service.url.strip_prefix("http://").unwrap();
    let upload = |length: u32| {
        let mut stream = TcpStream::connect(address).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        write!(stream, "POST / HTTP/1.1\r\nHost: localhost\r\nContent-Length: {length}\r\nExpect: 100-continue\r\nConnection: close\r\n\r\n").unwrap();
        let mut reader = BufReader::new(stream);
        let mut status = String::new();
        reader.read_line(&mut status).unwrap();
        (reader, status)
    };
    assert!(upload(17).1.contains(" 413 "));
    let (mut slow, status) = upload(1);
    assert!(status.contains(" 100 "), "{status}");
    let fast = client().post(&service.url).body("fast").send().unwrap();
    assert_eq!(fast.text().unwrap(), "1fast");
    slow.get_mut().write_all(b"x").unwrap();
    let mut response = String::new();
    std::io::Read::read_to_string(&mut slow, &mut response).unwrap();
    assert!(response.ends_with("2x"), "{response}");
    assert_eq!(service.metrics()["reactor"]["starts"], 1);
    assert_eq!(service.metrics()["reactor"]["reused"], 1);
}

#[test]
fn async_trap_fails_suspended_peers_and_restarts_the_instance() {
    let service = Service::start(ASYNC_REACTOR, &[]);
    for response in overlapping_posts(&service, "T", "T") {
        assert_eq!(response.status(), 500);
    }
    let next = client().post(&service.url).body("ok").send().unwrap();
    assert_eq!(next.text().unwrap(), "1ok");
}

#[test]
fn async_turns_have_no_default_deadline_and_cannot_yield_after_responding() {
    let service = Service::start(ASYNC_REACTOR, &[]);
    let client = client();
    let post = |body: &'static str| client.post(&service.url).body(body).send().unwrap();
    assert_eq!(post("F").text().unwrap(), "1F");
    assert_eq!(post("S").status(), 500);
    let error = service.event("wasmd.serve.error");
    assert_eq!(
        error["execution"].get("timeout_ms"),
        Some(&serde_json::Value::Null)
    );
    assert!(
        error["message"]
            .as_str()
            .unwrap()
            .contains("invalid async HTTP poll result")
    );
    assert_eq!(post("ok").text().unwrap(), "1ok");
}

#[test]
fn concurrent_core_requests_echo_independent_exchange_bodies_in_every_policy() {
    for mode in ["fresh", "pool", "snapshot"] {
        let service = Service::start(&echo_source(), &["--lifecycle", mode]);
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
    // Consume the first two events before checking the third request's counters.
    for _ in 0..2 {
        service.metrics();
    }
    let metrics = service.metrics();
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
fn simultaneous_start_deadlines_cancel_each_request_and_recover_capacity() {
    const REQUESTS: usize = 12;
    let service = Service::start(
        r#"(module
        (func $start (loop $forever br $forever)) (start $start)
        (func (export "_start")))"#,
        &["--lifecycle", "snapshot", "--timeout-ms", "300"],
    );
    let barrier = Barrier::new(REQUESTS);
    let client = client();
    let url = &service.url;
    std::thread::scope(|scope| {
        for _ in 0..REQUESTS {
            scope.spawn(|| {
                barrier.wait();
                let response = client.get(url).send().unwrap();
                assert_eq!(response.status(), 500);
                let body: serde_json::Value = response.json().unwrap();
                assert_eq!(body["error"]["code"], "WASMD_SERVE_LINK");
            });
        }
    });
    // Concurrent starts can interleave their error and lifecycle events.
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut cancelled = 0;
    let mut completed = 0;
    let mut released = false;
    for _ in 0..2 * REQUESTS {
        let event = service.next_event(deadline);
        match event["event"].as_str() {
            Some("wasmd.serve.error") => {
                assert!(
                    event["message"].as_str().unwrap().contains("cancel"),
                    "{event}"
                );
                cancelled += 1;
            }
            Some("wasmd.serve.lifecycle") => {
                assert_eq!(event["status"], 500);
                released |= event["pool"]["in_use"] == 0;
                completed += 1;
            }
            _ => panic!("unexpected event: {event}"),
        }
    }
    assert_eq!((cancelled, completed), (REQUESTS, REQUESTS));
    assert!(released);
    let next = client.get(url).send().unwrap();
    assert_eq!(next.status(), 500);
    assert_eq!(service.metrics()["pool"]["in_use"], 0);
}

#[test]
fn invalid_lifecycle_options_are_rejected_before_opening_a_service() {
    let root = tempfile::tempdir().unwrap();
    let module = root.path().join("command.wasm");
    fs::write(&module, wasmd_text::encode(&echo_source()).unwrap()).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_wasmd"))
        .env("WASMD_CONFIG", root.path().join("home"))
        .arg("run")
        .arg(&module)
        .args(["-p", "127.0.0.1:0:8080", "--lifecycle", "persistent"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("wasmd_http_handle"));
    for arguments in [
        vec!["--lifecycle", "reuse-live"],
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
