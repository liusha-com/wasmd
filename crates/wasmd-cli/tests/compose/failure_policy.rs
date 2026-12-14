use super::{Project, listener, published_port, reachable, success, wait_for};
use serde_json::Value;
use std::{
    fs,
    io::{ErrorKind, Read as _, Write as _},
    net::{TcpListener, TcpStream},
    process::Command,
    thread,
    time::{Duration, Instant},
};

// After service_ready, the guest connects to the test and waits for one byte.
// '!' takes the trap path. A second connection proves that a new guest ran.
const WORKER: &str = r#"(module
  (import "wasmd_net_v1" "tcp_connect" (func $connect (param i32 i32 i32 i32 i32) (result i32)))
  (import "wasi_snapshot_preview1" "poll_oneoff" (func $poll (param i32 i32 i32 i32) (result i32)))
  (import "wasi_snapshot_preview1" "fd_read" (func $read (param i32 i32 i32 i32) (result i32)))
  (memory (export "memory") 1)
  (data (i32.const 0) "127.0.0.1")
  (func (export "_start")
    i32.const 0 i32.const 9 i32.const PORT i32.const 5000 i32.const 16 call $connect if unreachable end
    ;; Wait for fd-read on the nonblocking socket.
    (i32.store8 (i32.const 72) (i32.const 1))
    (i32.store (i32.const 80) (i32.load (i32.const 16)))
    i32.const 64 i32.const 144 i32.const 1 i32.const 32 call $poll if unreachable end
    (i32.store (i32.const 48) (i32.const 192))
    (i32.store (i32.const 52) (i32.const 1))
    i32.const 16 i32.load i32.const 48 i32.const 1 i32.const 32 call $read if unreachable end
    i32.const 192 i32.load8_u i32.const 33 i32.eq if unreachable end))"#;

const WEB: &str = "  web:\n    source: ./server.wasm\n    ports: ['127.0.0.1:0:8080']\n";
const ISOLATE: &str = "    on_failure: isolate\n";

struct Deployment {
    project: Project,
    gate: TcpListener,
    root: tempfile::TempDir,
}

impl Drop for Deployment {
    fn drop(&mut self) {
        if thread::panicking() {
            let dir = self.project.state_dir();
            for file in [
                "services.json",
                "supervisor.log",
                "service-web.log",
                "service-worker.log",
            ] {
                if let Ok(text) = fs::read_to_string(dir.join(file)) {
                    eprintln!("{file}: {text}");
                }
            }
        }
    }
}

impl Deployment {
    fn start(worker_policy: &str, siblings: &str) -> Self {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        let project = Project::new(dir, "failure-policy", &[]);
        let gate = listener();
        gate.set_nonblocking(true).unwrap();
        let port = gate.local_addr().unwrap().port();
        let worker = wasmd_text::encode(&WORKER.replace("PORT", &port.to_string())).unwrap();
        fs::write(dir.join("worker.wasm"), worker).unwrap();
        fs::write(
            dir.join("append.wasm"),
            wasmd_text::encode(include_str!("append.wat")).unwrap(),
        )
        .unwrap();
        fs::write(
            dir.join("server.wasm"),
            include_bytes!("../../../../examples/server.wasm"),
        )
        .unwrap();
        fs::create_dir(dir.join("shared")).unwrap();
        fs::write(
            &project.manifest,
            format!(
                "name: failure-policy\nservices:\n{siblings}  init:\n    source: ./append.wasm\n    volumes: ['./shared:/data']\n  worker:\n    source: ./worker.wasm\n    allow_tcp: ['127.0.0.1:{port}']\n    depends_on: [init]\n{worker_policy}"
            ),
        )
        .unwrap();
        success(&project.detach());
        Self {
            project,
            gate,
            root,
        }
    }

    fn worker(&self) -> TcpStream {
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            match self.gate.accept() {
                Ok((stream, _)) => {
                    stream.set_nonblocking(false).unwrap();
                    stream
                        .set_read_timeout(Some(Duration::from_secs(5)))
                        .unwrap();
                    return stream;
                }
                Err(err) if err.kind() == ErrorKind::WouldBlock => {
                    assert!(
                        Instant::now() < deadline,
                        "worker never reached its runtime gate"
                    );
                    thread::sleep(Duration::from_millis(25));
                }
                Err(err) => panic!("worker gate: {err}"),
            }
        }
    }

    fn assert_ran_once(&self) {
        assert_eq!(fs::read(self.root.path().join("shared/log")).unwrap(), b"X");
    }
}

fn row<'a>(rows: &'a [Value], name: &str) -> &'a Value {
    rows.iter().find(|row| row["name"] == name).unwrap()
}

fn health(port: u16) {
    let response = reqwest::blocking::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap()
        .get(format!("http://127.0.0.1:{port}/health"))
        .send()
        .unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(
        response.json::<Value>().unwrap(),
        serde_json::json!({"status":"ok"})
    );
}

fn assert_closed(mut stream: TcpStream) {
    match stream.read(&mut [0]) {
        Ok(0) => {}
        Err(err)
            if matches!(
                err.kind(),
                ErrorKind::ConnectionReset | ErrorKind::ConnectionAborted
            ) => {}
        result => panic!("worker connection still open after down: {result:?}"),
    }
}

#[test]
fn isolated_worker_trap_keeps_web_live_and_retries_only_the_failed_guest() {
    let deployment = Deployment::start(ISOLATE, WEB);
    let project = &deployment.project;
    let mut first = deployment.worker();
    wait_for(|| project.statuses(&["-a"])["init"] == "exited");
    let before = project.instances(&["-a"]);
    let web = row(&before, "web");
    let port = published_port(std::slice::from_ref(web));
    health(port);
    assert_eq!(row(&before, "worker")["status"], "running");
    first.write_all(b"!").unwrap();

    wait_for(|| project.statuses(&["-a"])["worker"] == "failed");
    let failed = project.instances(&["-a"]);
    let worker = row(&failed, "worker");
    assert_eq!(worker["id"], row(&before, "worker")["id"]);
    assert!(worker["pid"].is_null(), "{worker}");
    assert_eq!(worker["exit_code"], 6, "{worker}");
    assert_eq!(worker["reason"], "WASMD_CLI_TRAP", "{worker}");
    let ps = project.compose("ps").arg("-a").output().unwrap();
    success(&ps);
    assert!(String::from_utf8(ps.stdout).unwrap().lines().any(|line| {
        let columns: Vec<_> = line.split_whitespace().collect();
        columns.contains(&"worker") && columns.contains(&"failed")
    }));
    let global = Command::new(env!("CARGO_BIN_EXE_wasmd"))
        .env("WASMD_CONFIG", &project.config)
        .args(["ps", "-a", "--json"])
        .output()
        .unwrap();
    success(&global);
    let report: Value = serde_json::from_slice(&global.stdout).unwrap();
    assert_eq!(
        row(report["instances"].as_array().unwrap(), "worker"),
        worker
    );
    assert_eq!(project.instances(&[]).as_slice(), std::slice::from_ref(web));
    assert!(project.logs(&["worker"]).contains("unreachable"));
    health(port);

    success(&project.detach());
    let second = deployment.worker();
    let after = project.instances(&["-a"]);
    assert_eq!(row(&after, "web"), web);
    assert_eq!(row(&after, "init")["id"], row(&before, "init")["id"]);
    let retried = row(&after, "worker");
    assert_ne!(retried["id"], worker["id"]);
    assert_eq!(retried["status"], "running");
    assert!(retried["pid"].is_u64());
    assert!(retried["reason"].is_null() && retried["exit_code"].is_null());
    health(port);
    deployment.assert_ran_once();
    success(&project.compose("down").output().unwrap());
    assert_closed(second);
    assert!(project.logs(&["worker"]).contains("unreachable"));
    assert!(!reachable(port));
    assert!(!project.state_dir().join("control.json").exists());
    project.assert_no_services();
}

#[test]
fn detached_up_retries_an_isolated_failure_after_all_guests_exit() {
    let deployment = Deployment::start(ISOLATE, "");
    let project = &deployment.project;
    let mut first = deployment.worker();
    first.write_all(b"!").unwrap();
    wait_for(|| {
        project.statuses(&["-a"]) == serde_json::json!({"init":"exited","worker":"failed"})
    });
    assert!(project.instances(&[]).is_empty());
    wait_for(|| !project.state_dir().join("control.json").exists());
    let before = project.instances(&["-a"]);
    success(&project.detach());
    let mut second = deployment.worker();
    second.write_all(b".").unwrap();
    wait_for(|| {
        project.statuses(&["-a"]) == serde_json::json!({"init":"exited","worker":"exited"})
    });
    let after = project.instances(&["-a"]);
    assert_ne!(row(&before, "worker")["id"], row(&after, "worker")["id"]);
    assert_eq!(row(&before, "init")["id"], row(&after, "init")["id"]);
    wait_for(|| !project.state_dir().join("control.json").exists());
    deployment.assert_ran_once();
    success(&project.compose("down").output().unwrap());
    project.assert_no_services();
}

#[test]
fn failed_worker_replacement_rolls_back_without_losing_the_isolated_failure() {
    let deployment = Deployment::start(ISOLATE, WEB);
    let project = &deployment.project;
    let mut worker = deployment.worker();
    let before = project.instances(&[]);
    let web = row(&before, "web");
    let port = published_port(std::slice::from_ref(web));
    worker.write_all(b"!").unwrap();
    wait_for(|| project.statuses(&["-a"])["worker"] == "failed");
    let failure = row(&project.instances(&["-a"]), "worker").clone();
    let original = fs::read_to_string(&project.manifest).unwrap();
    let invalid = original.replace("./worker.wasm", "./bad-start.wasm");
    fs::write(
        deployment.root.path().join("bad-start.wasm"),
        wasmd_text::encode(
            r#"(module (func $fail unreachable) (start $fail) (func (export "_start")))"#,
        )
        .unwrap(),
    )
    .unwrap();
    fs::write(&project.manifest, invalid).unwrap();
    let output = project.detach();
    assert!(!output.status.success(), "{output:?}");
    let rolled_back = project.instances(&["-a"]);
    assert_eq!(row(&rolled_back, "worker"), &failure);
    assert_eq!(row(&rolled_back, "web"), web);
    health(port);
    fs::write(&project.manifest, original).unwrap();
    success(&project.detach());
    let replacement = deployment.worker();
    assert_eq!(row(&project.instances(&[]), "web"), web);
    deployment.assert_ran_once();
    success(&project.compose("down").output().unwrap());
    assert_closed(replacement);
}

#[test]
#[cfg(windows)]
fn concurrent_status_reader_does_not_stop_the_project_on_worker_failure() {
    use std::os::windows::fs::OpenOptionsExt as _;

    let deployment = Deployment::start(ISOLATE, WEB);
    let project = &deployment.project;
    let mut worker = deployment.worker();
    wait_for(|| project.statuses(&["-a"])["init"] == "exited");
    let before = project.instances(&[]);
    let web = row(&before, "web");
    let port = published_port(std::slice::from_ref(web));
    let dir = project.state_dir();
    // Permit other readers and writers but hold off the atomic replacement.
    let snapshot = fs::OpenOptions::new()
        .read(true)
        .share_mode(3)
        .open(dir.join("services.json"))
        .unwrap();
    worker.write_all(b"!").unwrap();
    wait_for(|| {
        fs::read_to_string(dir.join("service-worker.log"))
            .unwrap()
            .contains("unreachable")
    });
    // Keep the reader open through several supervisor polling intervals.
    thread::sleep(Duration::from_millis(150));
    drop(snapshot);
    wait_for(|| project.statuses(&["-a"])["worker"] == "failed");
    assert_eq!(row(&project.instances(&[]), "web"), web);
    health(port);
}

#[test]
fn guest_exit_six_is_distinct_from_a_wasm_trap() {
    let dir = tempfile::tempdir().unwrap();
    let project = Project::new(dir.path(), "exit-code", &[]);
    let guest = wasmd_text::encode(
        r#"(module
            (import "wasi_snapshot_preview1" "proc_exit" (func $exit (param i32)))
            (memory (export "memory") 1)
            (func (export "_start") i32.const 6 call $exit))"#,
    )
    .unwrap();
    fs::write(dir.path().join("worker.wasm"), guest).unwrap();
    fs::write(
        &project.manifest,
        "services:\n  worker: {source: worker.wasm, on_failure: isolate}\n",
    )
    .unwrap();
    success(&project.detach());
    wait_for(|| !project.state_dir().join("control.json").exists());
    let instances = project.instances(&["-a"]);
    let worker = row(&instances, "worker");
    assert_eq!(worker["status"], "failed");
    assert_eq!(worker["exit_code"], 6);
    assert_eq!(worker["reason"], "WASMD_CLI_PROCESS_EXIT");
    assert!(worker["pid"].is_null());
}

#[test]
fn default_worker_trap_stops_the_web_service() {
    let deployment = Deployment::start("", WEB);
    let project = &deployment.project;
    let mut worker = deployment.worker();
    let running = project.instances(&[]);
    let port = published_port(std::slice::from_ref(row(&running, "web")));
    health(port);
    wait_for(|| project.statuses(&["-a"])["init"] == "exited");
    worker.write_all(b"!").unwrap();
    wait_for(|| {
        project.statuses(&["-a"])
            == serde_json::json!({
                "init":"exited", "worker":"failed", "web":"stopped"
            })
    });
    assert!(project.instances(&[]).is_empty());
    assert!(!reachable(port));
    deployment.assert_ran_once();
}
