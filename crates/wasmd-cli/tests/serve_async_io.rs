//! A single persistent guest serves a second request while the first awaits TCP.
use std::{
    fs,
    io::{ErrorKind, Write},
    net::TcpListener,
    process::{Child, Command},
    thread,
    time::{Duration, Instant},
};

// A fresh instance always connects. Only the instance with the pending
// request's fd in memory can send the immediate response.
const GUEST: &str = r#"(module
  (import "wasmd_net_v1" "tcp_connect" (func $connect (param i32 i32 i32 i32 i32) (result i32)))
  (import "wasi_snapshot_preview1" "fd_read" (func $read (param i32 i32 i32 i32) (result i32)))
  WAIT_IMPORT
  (import "wasmd_http_v1" "respond" (func $respond (param i32 i32 i32 i32) (result i32)))
  (memory (export "memory") 1)
  (global $pending (mut i32) (i32.const 0))
  (data (i32.const 32) "127.0.0.1")
  (data (i32.const 48) "{\22status\22:200}")
  (data (i32.const 64) "fast")
  (func (export "wasmd_http_poll") (param $id i32) (param $op i32) (result i32)
    (local $errno i32)
    local.get $op i32.const 2 i32.eq if i32.const 0 return end
    local.get $op i32.eqz if
      i32.const 0 i32.load if
        local.get $id global.get $pending i32.eq if unreachable end
        i32.const 48 i32.const 14 i32.const 64 i32.const 4 call $respond return
      end
      local.get $id global.set $pending
      i32.const 32 i32.const 9 i32.const PORT i32.const 5000 i32.const 0 call $connect
      if unreachable end
      i32.const 4 i32.const 80 i32.store
      i32.const 8 i32.const 1 i32.store
    end
    local.get $id global.get $pending i32.ne if unreachable end
    i32.const 0 i32.load i32.const 4 i32.const 1 i32.const 12 call $read local.tee $errno
    i32.const 6 i32.eq if
      WAIT_CALL
      i32.const 60000 return
    end
    local.get $errno if unreachable end
    i32.const 48 i32.const 14 i32.const 80 i32.const 12 i32.load call $respond))"#;

struct Server(Child);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn tcp_wakeup_resumes_one_request_after_another_finishes_in_the_same_instance() {
    let wat = GUEST
        .replace(
            "WAIT_IMPORT",
            r#"(import "wasmd_http_v2" "wait_io" (func $wait (param i32 i32) (result i32)))"#,
        )
        .replace(
            "WAIT_CALL",
            "i32.const 0 i32.load i32.const 0 call $wait if unreachable end",
        );
    check_wakeup(&wat);
}

#[test]
fn nonblocking_read_wakes_the_request_without_an_explicit_subscription() {
    let wat = GUEST.replace("WAIT_IMPORT", "").replace("WAIT_CALL", "");
    check_wakeup(&wat);
}

fn check_wakeup(guest: &str) {
    let root = tempfile::tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let address = listener.local_addr().unwrap();
    let wat = guest.replace("PORT", &address.port().to_string());
    fs::write(
        root.path().join("service.wasm"),
        wasmd_text::encode(&wat).unwrap(),
    )
    .unwrap();
    let log = root.path().join("stderr");
    let mut server = Server(
        Command::new(env!("CARGO_BIN_EXE_wasmd"))
            .current_dir(root.path())
            .env("WASMD_CONFIG", root.path().join("home"))
            .args([
                "run",
                "service.wasm",
                "-p",
                "127.0.0.1:0:8080",
                "--workers",
                "1",
                "--allow-tcp",
            ])
            .arg(address.to_string())
            .stderr(fs::File::create(&log).unwrap())
            .spawn()
            .unwrap(),
    );
    let deadline = Instant::now() + Duration::from_secs(20);
    let url = loop {
        let diagnostic = fs::read_to_string(&log).unwrap();
        if let Some((host, _)) = diagnostic
            .split_once(" on http://")
            .and_then(|(_, address)| address.split_once(" with WASI"))
        {
            break format!("http://{host}");
        }
        assert!(
            server.0.try_wait().unwrap().is_none() && Instant::now() < deadline,
            "server did not start: {diagnostic}"
        );
        thread::sleep(Duration::from_millis(20));
    };
    let client = reqwest::blocking::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(15))
        .build()
        .unwrap();
    let fetch = |path| {
        client
            .get(format!("{url}/{path}"))
            .send()
            .unwrap()
            .text()
            .unwrap()
    };
    thread::scope(|scope| {
        let slow = scope.spawn(|| fetch("slow"));
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut peer = loop {
            match listener.accept() {
                Ok((stream, _)) => break stream,
                Err(error)
                    if error.kind() == ErrorKind::WouldBlock && Instant::now() < deadline =>
                {
                    thread::sleep(Duration::from_millis(10));
                }
                Err(error) => panic!(
                    "guest did not connect: {error}, {:?}",
                    fs::read_to_string(&log)
                ),
            }
        };
        // Withhold the byte until the second request completes. The 60s
        // guest fallback cannot fire before the client's 15s timeout.
        assert_eq!(fetch("fast"), "fast");
        peer.write_all(b"!").unwrap();
        assert_eq!(slow.join().unwrap(), "!");
    });
}
