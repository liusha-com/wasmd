//! Deployment lifecycle coverage using real Wasm service processes and loopback sockets.
#[path = "compose/failure_policy.rs"]
mod failure_policy;

use sha2::{Digest as _, Sha256};
use std::{
    fs,
    io::{Read as _, Write as _},
    net::{Ipv4Addr, TcpListener, TcpStream},
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    thread,
    time::{Duration, Instant},
};

struct Project {
    manifest: PathBuf,
    config: PathBuf,
}

impl Project {
    fn new(dir: &Path, name: &str, ports: &[u16]) -> Self {
        let wasm = dir.join("web.wasm");
        let bytes = wasmd_text::encode("(module (func (export \"_start\")))").unwrap();
        fs::write(wasm, bytes).unwrap();
        let manifest = dir.join(format!("{name}.yaml"));
        let mut text = "services:\n".to_owned();
        for (i, port) in ports.iter().enumerate() {
            use std::fmt::Write as _;
            writeln!(
                text,
                "  web{i}:\n    source: ./web.wasm\n    ports: ['127.0.0.1:{port}:8080']"
            )
            .unwrap();
        }
        fs::write(&manifest, text).unwrap();
        Self {
            manifest,
            config: dir.join("config"),
        }
    }

    fn command(&self, action: &str) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_wasmd"));
        command
            .env("WASMD_CONFIG", &self.config)
            .arg(action)
            .arg("--file")
            .arg(&self.manifest);
        command
    }

    fn compose(&self, subcommand: &str) -> Command {
        let mut command = self.command("compose");
        command.arg(subcommand);
        command
    }

    fn detach(&self) -> Output {
        self.compose("up").arg("-d").output().unwrap()
    }

    fn instances(&self, flags: &[&str]) -> Vec<serde_json::Value> {
        let result = self
            .compose("ps")
            .args(flags)
            .arg("--json")
            .output()
            .unwrap();
        success(&result);
        let report: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
        assert_eq!(report["command"], "ps");
        let rows = report["instances"].as_array().unwrap();
        for row in rows {
            assert!(row.get("project").is_none(), "{row}");
            for key in ["id", "name", "module", "pid", "status", "ports"] {
                assert!(row.get(key).is_some(), "missing {key} in {row}");
            }
        }
        rows.clone()
    }

    fn statuses(&self, flags: &[&str]) -> serde_json::Value {
        let mut by_name = serde_json::Map::new();
        for row in self.instances(flags) {
            let name = row["name"].as_str().unwrap().to_owned();
            assert!(by_name.insert(name, row["status"].clone()).is_none());
        }
        serde_json::Value::Object(by_name)
    }

    fn assert_quiet(&self, flag: &str, rows: &[serde_json::Value]) {
        let result = self.compose("ps").arg(flag).output().unwrap();
        success(&result);
        let text = std::str::from_utf8(&result.stdout).unwrap();
        let mut actual: Vec<_> = text.lines().collect();
        let mut expected: Vec<_> = rows.iter().map(|row| row["id"].as_str().unwrap()).collect();
        actual.sort_unstable();
        expected.sort_unstable();
        assert_eq!(actual, expected);
    }

    fn assert_no_services(&self) {
        for flags in [&[][..], &["--all"]] {
            assert_eq!(self.statuses(flags), serde_json::json!({}), "ps {flags:?}");
        }
    }

    fn logs(&self, names: &[&str]) -> String {
        let output = self.compose("logs").args(names).output().unwrap();
        success(&output);
        String::from_utf8(output.stdout).unwrap()
    }

    fn state_dir(&self) -> PathBuf {
        let canonical = self.manifest.canonicalize().unwrap();
        self.config
            .join("deployments")
            .join(hex::encode(Sha256::digest(
                canonical.as_os_str().as_encoded_bytes(),
            )))
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = self.compose("down").output();
    }
}

fn listener() -> TcpListener {
    TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap()
}

fn port() -> u16 {
    listener().local_addr().unwrap().port()
}

// Let the service bind port zero atomically, then use the published address.
// A probe socket released before spawn can be reused by a parallel test.
fn published_port(rows: &[serde_json::Value]) -> u16 {
    assert_eq!(rows.len(), 1);
    rows[0]["ports"]
        .as_str()
        .unwrap()
        .strip_prefix("127.0.0.1:")
        .unwrap()
        .strip_suffix("->8080/tcp")
        .unwrap()
        .parse()
        .unwrap()
}

fn reachable(port: u16) -> bool {
    TcpStream::connect((Ipv4Addr::LOCALHOST, port)).is_ok()
}

#[track_caller]
fn wait_for(check: impl Fn() -> bool) {
    let start = Instant::now();
    while !check() {
        assert!(
            start.elapsed() < Duration::from_secs(15),
            "deployment did not reach the expected state"
        );
        thread::sleep(Duration::from_millis(25));
    }
}

fn success(output: &Output) {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn detached_up_is_idempotent_and_each_manifest_stops_its_own_services() {
    let dir = tempfile::tempdir().unwrap();
    let first = Project::new(dir.path(), "first", &[0]);
    let started = first.detach();
    success(&started);
    let first_rows = first.instances(&[]);
    let id = first_rows[0]["id"].as_str().unwrap();
    assert_eq!(started.stdout, format!("{id}\n").as_bytes());
    let first_port = published_port(&first_rows);
    assert!(reachable(first_port));
    let duplicate = first.detach();
    success(&duplicate);
    assert_eq!(duplicate.stdout, started.stdout);
    assert!(String::from_utf8_lossy(&duplicate.stderr).contains("up to date"));
    assert_eq!(first.instances(&[]), first_rows);
    let second = Project::new(dir.path(), "second", &[0]);
    success(&second.detach());
    let second_rows = second.instances(&[]);
    let second_port = published_port(&second_rows);
    assert!(reachable(second_port));
    assert_ne!(first_rows[0]["id"], second_rows[0]["id"]);
    first.assert_quiet("-q", &first_rows);
    second.assert_quiet("-q", &second_rows);
    let stopped = first.compose("down").output().unwrap();
    success(&stopped);
    assert_eq!(stopped.stdout, started.stdout);
    assert!(!reachable(first_port));
    assert!(reachable(second_port));
    first.assert_no_services();
    assert!(first.logs(&[]).contains("Wasmd serving"));
    success(&first.detach());
    let first_port = published_port(&first.instances(&[]));
    assert!(reachable(first_port));
    success(&second.compose("down").arg("--remove").output().unwrap());
    assert!(!reachable(second_port));
    assert!(reachable(first_port));
    second.assert_no_services();
    assert!(second.logs(&["web0"]).contains("Wasmd serving"));
    fs::remove_file(&first.manifest).unwrap();
    success(&first.compose("down").output().unwrap());
    assert!(!reachable(first_port));
}

#[test]
fn a_broken_port_record_does_not_hide_services_from_ps_stop_or_rm() {
    let dir = tempfile::tempdir().unwrap();
    let project = Project::new(dir.path(), "damaged", &[0, 0]);
    success(&project.detach());
    let before = project.instances(&[]);
    fs::write(project.state_dir().join("endpoint-web0.json"), b"{").unwrap();
    let rows = project.instances(&[]);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["id"], before[0]["id"]);
    assert!(rows[0]["ports"].is_null());
    assert_eq!(rows[1], before[1]);
    let id = rows[0]["id"].as_str().unwrap();
    for command in ["stop", "rm"] {
        let output = Command::new(env!("CARGO_BIN_EXE_wasmd"))
            .env("WASMD_CONFIG", &project.config)
            .args([command, id])
            .output()
            .unwrap();
        success(&output);
        assert_eq!(output.stdout, format!("{id}\n").as_bytes());
    }
    assert_eq!(project.instances(&["-a"]), before[1..]);
}

#[test]
fn down_removes_legacy_stopped_services_even_without_a_supervisor() {
    let dir = tempfile::tempdir().unwrap();
    let project = Project::new(dir.path(), "legacy", &[0]);
    let state = project.state_dir();
    fs::create_dir_all(&state).unwrap();
    let old = serde_json::json!({"backend":"stopped", "gateway":"stopped"});
    fs::write(state.join("services.json"), old.to_string()).unwrap();
    fs::write(state.join("endpoint-gateway.json"), "{}").unwrap();
    fs::write(state.join("service-backend.log"), "previous request\n").unwrap();
    assert_eq!(project.statuses(&[]), serde_json::json!({}));
    assert_eq!(project.statuses(&["--all"]), old);
    project.assert_quiet("-q", &[]);
    project.assert_quiet("-aq", &project.instances(&["-a"]));

    for _ in 0..2 {
        success(&project.compose("down").arg("--remove").output().unwrap());
        let ps = project.compose("ps").output().unwrap();
        success(&ps);
        let rows = String::from_utf8(ps.stdout).unwrap();
        assert_eq!(
            rows.split_whitespace().collect::<Vec<_>>(),
            ["INSTANCE", "ID", "NAME", "MODULE", "PID", "STATUS", "PORTS"]
        );
        project.assert_no_services();
        assert!(!state.join("services.json").exists());
        assert!(!state.join("endpoint-gateway.json").exists());
        assert_eq!(project.logs(&[]).trim(), "backend | previous request");
    }
}

#[test]
fn a_failed_bind_reaps_started_services_and_allows_retry() {
    let dir = tempfile::tempdir().unwrap();
    let busy = listener();
    let first = port();
    let second = busy.local_addr().unwrap().port();
    let project = Project::new(dir.path(), "fail", &[first, second]);
    let failed = project.detach();
    assert!(!failed.status.success());
    assert!(String::from_utf8_lossy(&failed.stderr).contains("web1"));
    assert!(!reachable(first));
    assert!(!project.state_dir().join("control.json").exists());
    drop(busy);
    success(&project.detach());
    assert!(reachable(first) && reachable(second));
}

#[test]
fn supervisor_exits_cleanly_after_the_launchers_output_pipe_closes() {
    let dir = tempfile::tempdir().unwrap();
    let project = Project::new(dir.path(), "hidden", &[0]);
    let log = dir.path().join("supervisor.log");
    let mut child = project
        .command("__supervise")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(fs::File::create(&log).unwrap())
        .spawn()
        .unwrap();
    let mut ready = [0; 12];
    child.stdout.take().unwrap().read_exact(&mut ready).unwrap();
    assert_eq!(ready, *b"START\nREADY\n");
    child.stdin.take().unwrap().write_all(b"ACK\n").unwrap();
    success(&project.compose("down").output().unwrap());
    assert!(child.wait().unwrap().success());
    assert!(fs::read_to_string(log).unwrap().is_empty());
}

#[test]
fn a_killed_foreground_supervisor_releases_its_service_and_stale_state() {
    let dir = tempfile::tempdir().unwrap();
    let web = port();
    let project = Project::new(dir.path(), "crash", &[web]);
    let mut supervisor = project
        .compose("up")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    wait_for(|| reachable(web));
    let detached = project.detach();
    assert!(!detached.status.success());
    assert!(String::from_utf8_lossy(&detached.stderr).contains("already running"));
    assert!(reachable(web));
    supervisor.kill().unwrap();
    supervisor.wait().unwrap();
    wait_for(|| !reachable(web));
    assert_eq!(project.statuses(&[]), serde_json::json!({}));
    assert_eq!(project.statuses(&["-a"])["web0"], "stopped");
    let state = project.state_dir().join("control.json");
    let unrelated = listener();
    unrelated.set_nonblocking(true).unwrap();
    fs::write(
        &state,
        serde_json::to_vec(&serde_json::json!({
            "pid": std::process::id(),
            "port": unrelated.local_addr().unwrap().port(),
            "token": "dead".repeat(16)
        }))
        .unwrap(),
    )
    .unwrap();
    success(&project.compose("down").output().unwrap());
    assert!(!state.exists());
    assert_eq!(
        unrelated.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

#[test]
fn a_dependent_waits_for_guest_initialization_and_foreground_logs_arrive_before_exit() {
    let dir = tempfile::tempdir().unwrap();
    let web = port();
    let project = Project::new(dir.path(), "ordered", &[web]);
    // The module's start function runs during instantiation, before service_ready.
    // The host creates the gate only after observing the real foreground output.
    let gate = wasmd_text::encode(r#"(module
        (import "wasi_snapshot_preview1" "path_open" (func $open (param i32 i32 i32 i32 i32 i64 i64 i32 i32) (result i32)))
        (import "wasi_snapshot_preview1" "fd_write" (func $write (param i32 i32 i32 i32) (result i32)))
        (memory (export "memory") 1)
        (data (i32.const 32) "gatehello\0awarn\0a")
        (func $start
          (i32.store (i32.const 0) (i32.const 36))
          (i32.store (i32.const 4) (i32.const 6))
          (drop (call $write (i32.const 1) (i32.const 0) (i32.const 1) (i32.const 8)))
          (i32.store (i32.const 0) (i32.const 42))
          (i32.store (i32.const 4) (i32.const 5))
          (drop (call $write (i32.const 2) (i32.const 0) (i32.const 1) (i32.const 8)))
          (loop $waiting (br_if $waiting (call $open (i32.const 3) (i32.const 0)
            (i32.const 32) (i32.const 4) (i32.const 0) (i64.const 2) (i64.const 0) (i32.const 0) (i32.const 16)))))
        (start $start)
        (func (export "_start")))"#).unwrap();
    fs::write(dir.path().join("init.wasm"), gate).unwrap();
    fs::create_dir(dir.path().join("shared")).unwrap();
    fs::write(&project.manifest, format!(
        "services:\n  api:\n    source: ./web.wasm\n    depends_on: [init]\n    ports: ['127.0.0.1:{web}:8080']\n  init:\n    source: ./init.wasm\n    volumes: ['./shared:/data']\n"
    )).unwrap();
    let stdout = dir.path().join("stdout");
    let stderr = dir.path().join("stderr");
    let mut launch = project
        .compose("up")
        .arg("--json")
        .stdout(fs::File::create(&stdout).unwrap())
        .stderr(fs::File::create(&stderr).unwrap())
        .spawn()
        .unwrap();
    wait_for(|| {
        let output = fs::read_to_string(&stderr).unwrap();
        output.contains("init | hello\n") && output.contains("init | warn\n")
    });
    assert_eq!(fs::read(&stdout).unwrap(), b"");
    assert_eq!(project.statuses(&[]), serde_json::json!({}));
    assert_eq!(
        project.statuses(&["--all"]),
        serde_json::json!({"api":"pending", "init":"starting"})
    );
    assert!(!project.state_dir().join("service-api.log").exists());
    let raw = fs::read_to_string(project.state_dir().join("service-init.log")).unwrap();
    assert!(raw.contains("hello\n") && raw.contains("warn\n") && !raw.contains("init | "));
    fs::write(dir.path().join("shared/gate"), "").unwrap();
    wait_for(|| project.statuses(&["-a"]) == serde_json::json!({"api":"running", "init":"exited"}));
    assert_eq!(project.statuses(&[]), serde_json::json!({"api":"running"}));
    assert!(reachable(web));
    success(&project.compose("down").output().unwrap());
    assert!(launch.wait().unwrap().success());
    project.assert_no_services();
    let logs = project.logs(&["init"]);
    assert!(logs.contains("hello") && logs.contains("warn"), "{logs}");
    let envelope: serde_json::Value = serde_json::from_slice(&fs::read(stdout).unwrap()).unwrap();
    assert_eq!(envelope["command"], "up");
}

#[test]
fn a_failed_dependency_is_recorded_and_its_dependents_never_start() {
    assert_failed_dependency("");
}

#[test]
fn isolation_does_not_hide_a_dependency_initialization_failure() {
    assert_failed_dependency("    on_failure: isolate\n");
}

fn assert_failed_dependency(policy: &str) {
    let dir = tempfile::tempdir().unwrap();
    let web = port();
    let project = Project::new(dir.path(), "rollback", &[web]);
    fs::write(
        dir.path().join("bad.wasm"),
        wasmd_text::encode(
            r#"(module (func $bad unreachable) (start $bad) (func (export "_start")))"#,
        )
        .unwrap(),
    )
    .unwrap();
    fs::write(&project.manifest, format!(
        "services:\n  api:\n    source: ./web.wasm\n    depends_on: [bad]\n  bad:\n    source: ./bad.wasm\n{policy}  standalone:\n    source: ./web.wasm\n    ports: ['127.0.0.1:{web}:8080']\n"
    )).unwrap();
    let output = project.detach();
    assert!(!output.status.success());
    assert_eq!(project.statuses(&[]), serde_json::json!({}));
    assert_eq!(
        project.statuses(&["--all"]),
        serde_json::json!({"api":"stopped", "bad":"failed", "standalone":"stopped"})
    );
    assert!(!project.state_dir().join("service-api.log").exists());
    assert!(!reachable(web));
}

#[test]
fn down_cancels_a_deployment_while_its_artifacts_are_being_prepared() {
    let dir = tempfile::tempdir().unwrap();
    let web = port();
    let project = Project::new(dir.path(), "preparing", &[web]);
    let source = "https://github.com/example/project/releases/download/v1/web.wasm";
    let yaml = fs::read_to_string(&project.manifest)
        .unwrap()
        .replace("./web.wasm", source);
    fs::write(&project.manifest, yaml).unwrap();
    let cache = project
        .config
        .join("cache")
        .join("github")
        .join(hex::encode(Sha256::digest(source)));
    fs::create_dir_all(&cache).unwrap();
    let lock = fs::File::create(cache.join("lock")).unwrap();
    fs4::FileExt::lock(&lock).unwrap();
    let mut launch = project
        .compose("up")
        .arg("-d")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let state = project.state_dir().join("control.json");
    wait_for(|| state.exists());
    success(&project.compose("down").output().unwrap());
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(status) = launch.try_wait().unwrap() {
            assert!(!status.success());
            break;
        }
        assert!(
            Instant::now() < deadline,
            "launcher kept waiting after down"
        );
        thread::sleep(Duration::from_millis(25));
    }
    assert!(!state.exists() && !reachable(web));
}
