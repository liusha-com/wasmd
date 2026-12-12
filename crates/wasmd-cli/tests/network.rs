//! A Preview 1 guest uses explicit endpoint grants and async I/O on loopback.
use std::{
    fs,
    io::{ErrorKind, Read, Write},
    net::TcpListener,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

const GUEST: &str = r#"(module
  (import "wasmd_net_v1" "dns_resolve" (func $dns (param i32 i32 i32 i32 i32 i32) (result i32)))
  (import "wasmd_net_v1" "tcp_connect" (func $tcp (param i32 i32 i32 i32 i32) (result i32)))
  (import "wasmd_net_v1" "tls_connect" (func $tls (param i32 i32 i32 i32 i32) (result i32)))
  (import "wasi_snapshot_preview1" "fd_write" (func $write (param i32 i32 i32 i32) (result i32)))
  (import "wasi_snapshot_preview1" "fd_read" (func $read (param i32 i32 i32 i32) (result i32)))
  (import "wasi_snapshot_preview1" "poll_oneoff" (func $poll (param i32 i32 i32 i32) (result i32)))
  (import "wasi_snapshot_preview1" "fd_close" (func $close (param i32) (result i32)))
  (memory (export "memory") 1)
  (data (i32.const 0) "localhost!")
  (func $check (param i32 i32)
    (if (i32.ne (local.get 0) (local.get 1)) (then unreachable)))
  (func $resolve (param i32) (result i32)
    i32.const 0 i32.const 9 i32.const PORT i32.const 256 local.get 0 i32.const 12 call $dns)
  (func $connect (result i32)
    i32.const 0 i32.const 9 i32.const PORT i32.const 5000 i32.const 16 call $tcp)
  (func (export "denied")
    (call $check (call $resolve (i32.const 1024)) (i32.const 76))
    (call $check (call $connect) (i32.const 76)))
  (func (export "tls_only")
    (call $check (call $resolve (i32.const 1024)) (i32.const 0))
    (call $check (call $connect) (i32.const 76)))
  (func $wait (param $kind i32)
    ;; One fd subscription followed by a five second monotonic timer.
    (i32.store8 (i32.const 72) (local.get $kind))
    (i32.store (i32.const 80) (i32.load (i32.const 16)))
    (i32.store (i32.const 128) (i32.const 1))
    (i64.store (i32.const 136) (i64.const 5000000000))
    (call $check (call $poll (i32.const 64) (i32.const 160) (i32.const 2) (i32.const 32)) (i32.const 0))
    (call $check (i32.load (i32.const 32)) (i32.const 1))
    (call $check (i32.load16_u (i32.const 168)) (i32.const 0))
    (call $check (i32.load8_u (i32.const 170)) (local.get $kind)))
  (func (export "exchange") (local $fd i32)
    ;; A TCP grant permits resolution but does not permit TLS.
    (call $check (call $resolve (i32.const 1)) (i32.const 42))
    (if (i32.le_u (i32.load (i32.const 12)) (i32.const 1)) (then unreachable))
    (call $check (call $resolve (i32.const 1024)) (i32.const 0))
    (if (i32.eqz (i32.load8_u (i32.const 256))) (then unreachable))
    i32.const 0 i32.const 9 i32.const PORT i32.const 5000 i32.const 16 call $tls
    i32.const 76 call $check
    (call $check (call $connect) (i32.const 0))
    (local.set $fd (i32.load (i32.const 16)))
    (call $wait (i32.const 2))
    (i32.store (i32.const 20) (i32.const 9))
    (i32.store (i32.const 24) (i32.const 1))
    (call $check (call $write (local.get $fd) (i32.const 20) (i32.const 1) (i32.const 28)) (i32.const 0))
    (call $check (i32.load (i32.const 28)) (i32.const 1))
    (call $wait (i32.const 1))
    (i32.store (i32.const 20) (i32.const 36))
    (call $check (call $read (local.get $fd) (i32.const 20) (i32.const 1) (i32.const 28)) (i32.const 0))
    (call $check (i32.load (i32.const 28)) (i32.const 1))
    (call $check (i32.load8_u (i32.const 36)) (i32.const 33))
    (call $check (call $close (local.get $fd)) (i32.const 0))))"#;

#[test]
fn dns_and_tcp_require_the_matching_grant() {
    let root = tempfile::tempdir().unwrap();
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    let endpoint = format!("localhost:{port}");
    let module = GUEST.replace("PORT", &port.to_string());
    fs::write(root.path().join("guest.wat"), module).unwrap();

    for (entry, grants) in [
        ("denied", &[][..]),
        ("tls_only", &["--allow-tls", endpoint.as_str()]),
        ("exchange", &["--allow-tcp", endpoint.as_str()]),
    ] {
        let mut child = Command::new(env!("CARGO_BIN_EXE_wasmd"))
            .current_dir(root.path())
            .env("WASMD_CONFIG", root.path().join("config"))
            .args(["run", "guest.wat", "--invoke", entry])
            .args(grants)
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(15);
        let mut echoed = false;
        while child.try_wait().unwrap().is_none() {
            if Instant::now() > deadline {
                let _ = child.kill();
                let _ = child.wait();
                panic!("network guest timed out in {entry}");
            }
            match listener.accept() {
                Ok((mut stream, _)) => {
                    assert_eq!(entry, "exchange");
                    stream.set_nonblocking(false).unwrap();
                    stream
                        .set_read_timeout(Some(Duration::from_secs(5)))
                        .unwrap();
                    let mut byte = [0];
                    stream.read_exact(&mut byte).unwrap();
                    assert_eq!(&byte, b"!");
                    stream.write_all(&byte).unwrap();
                    echoed = true;
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(10));
                }
                Err(e) => panic!("accept failed: {e}"),
            }
        }
        let output = child.wait_with_output().unwrap();
        assert!(
            output.status.success(),
            "{entry}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(echoed, entry == "exchange");
    }
}

#[test]
fn asynchronous_start_obeys_the_command_deadline() {
    let root = tempfile::tempdir().unwrap();
    fs::write(root.path().join("start.wat"), r#"(module
      (import "wasi_snapshot_preview1" "poll_oneoff" (func $poll (param i32 i32 i32 i32) (result i32)))
      (memory (export "memory") 1)
      (start $init)
      (func $init
        (i32.store (i32.const 16) (i32.const 1))
        (i64.store (i32.const 24) (i64.const 3000000000))
        (drop (call $poll (i32.const 0) (i32.const 64) (i32.const 1) (i32.const 100))))
      (func (export "_start")))"#).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_wasmd"))
        .current_dir(root.path())
        .env("WASMD_CONFIG", root.path().join("config"))
        .args(["run", "--async", "--timeout-ms", "30", "start.wat"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("epoch deadline"), "{stderr}");
}
