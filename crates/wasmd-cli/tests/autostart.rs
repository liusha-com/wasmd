//! Restore detached HTTP services using an isolated registry and no system startup hooks.
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs, io,
    net::{SocketAddr, TcpListener},
    process::{Command, Output},
    thread,
    time::{Duration, Instant},
};

struct Fixture(tempfile::TempDir);

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("boot")).unwrap();
        fs::write(
            dir.path().join("web.wasm"),
            include_bytes!("../../../examples/compose/echo.wasm"),
        )
        .unwrap();
        Self(dir)
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_wasmd"));
        command
            .current_dir(self.0.path())
            .env("WASMD_CONFIG", self.0.path().join("home"))
            .args(args);
        command
    }

    fn run(&self, args: &[&str]) -> String {
        success(&mut self.command(args))
    }

    fn status(&self) -> Value {
        let text = self.run(&["--json", "autostart", "status"]);
        assert!(!text.contains("private-env") && !text.contains("private-arg"));
        serde_json::from_str(&text).unwrap()
    }

    fn compose_services(&self) -> BTreeMap<String, Value> {
        let report: Value =
            serde_json::from_str(&self.run(&["compose", "ps", "--all", "--json"])).unwrap();
        report["instances"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| (row["name"].as_str().unwrap().to_owned(), row.clone()))
            .collect()
    }

    fn wait_for_jobs(&self, job: &str) {
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            let services = self.compose_services();
            if services
                .get(job)
                .is_some_and(|row| row["status"] == "exited")
                && services.values().all(|row| {
                    row["status"] == "exited"
                        || (row["status"] == "running" && row["ports"].is_string())
                })
            {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "expected {job} to finish: {services:?}"
            );
            thread::sleep(Duration::from_millis(25));
        }
    }

    fn simulate_reboot(&self, shutdown: &[&str]) {
        // Preserve the registry while shutting down only this fixture's processes.
        let registry = self.0.path().join("home/autostart");
        let saved = self.0.path().join("saved");
        fs::rename(&registry, &saved).unwrap();
        self.run(shutdown);
        assert!(self.run(&["ps", "-q"]).is_empty());
        if registry.exists() {
            fs::rename(&registry, self.0.path().join("unused")).unwrap();
        }
        fs::rename(saved, registry).unwrap();
    }

    fn restore(&self, started: u32, running: u32) {
        let mut command = self.command(&["--json", "autostart", "restore"]);
        // A scheduled task does not inherit the user's interactive environment.
        #[cfg(windows)]
        command
            .env_remove("WASMD_CONFIG")
            .arg("--config")
            .arg(self.0.path().join("home"));
        let text = success(command.current_dir(self.0.path().join("boot")));
        let report: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(report["started"], started, "{report}");
        assert_eq!(report["running"], running, "{report}");
        assert_eq!(report["failed"], 0, "{report}");
    }
}

fn bounded_output(command: &mut Command) -> io::Result<Output> {
    // A detached child can outlive the CLI. Collect output without waiting for
    // EOF on an inherited pipe if the launch regresses.
    let stdout = tempfile::NamedTempFile::new()?;
    let stderr = tempfile::NamedTempFile::new()?;
    let mut child = command
        .stdout(stdout.reopen()?)
        .stderr(stderr.reopen()?)
        .spawn()?;
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(Output {
                status,
                stdout: fs::read(stdout.path())?,
                stderr: fs::read(stderr.path())?,
            });
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!("{command:?}"),
            ));
        }
        thread::sleep(Duration::from_millis(20));
    }
}

fn success(command: &mut Command) -> String {
    let output = bounded_output(command).unwrap();
    assert!(
        output.status.success(),
        "{command:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

impl Drop for Fixture {
    fn drop(&mut self) {
        if self.0.path().join("home/daemon").is_dir() {
            let _ = bounded_output(&mut self.command(&["daemon", "stop"]));
        }
        if self.0.path().join("wasmd.yaml").exists() {
            let _ = self.command(&["compose", "down"]).output();
        }
        if let Ok(output) = self.command(&["ps", "-q"]).output() {
            for id in String::from_utf8_lossy(&output.stdout).lines() {
                let _ = self.command(&["rm", "-f", id]).output();
            }
        }
    }
}

#[test]
fn restore_reuses_the_launch_directory_and_stop_forgets_the_new_instance() {
    let fixture = Fixture::new();
    fixture.run(&["autostart", "enable", "--external"]);
    let original = fixture.run(&[
        "run",
        "-d",
        "-p",
        "127.0.0.1:0:8080",
        "-e",
        "TOKEN=private-env",
        "./web.wasm",
        "--",
        "private-arg",
    ]);
    let status = fixture.status();
    assert_eq!(status["enabled"], true);
    assert_eq!(status["external"], true);
    assert_eq!(status["entries"].as_array().unwrap().len(), 1);
    let text = fixture.run(&["autostart", "status"]);
    assert!(!text.contains("private-env") && !text.contains("private-arg"));
    fixture.simulate_reboot(&["stop", &original]);
    fixture.restore(1, 0);
    let restored = fixture.run(&["ps", "-q"]);
    assert_ne!(restored, original);
    fixture.restore(0, 1);
    assert_eq!(fixture.run(&["ps", "-q"]), restored);
    fixture.run(&["stop", &restored]);
    assert_eq!(fixture.status()["entries"], json!([]));
    fixture.restore(0, 0);
}

#[test]
fn compose_restores_only_remaining_services_and_down_forgets_the_project() {
    let fixture = Fixture::new();
    fs::write(
        fixture.0.path().join("job.wasm"),
        include_bytes!("../../../examples/hello.wasm"),
    )
    .unwrap();
    fs::write(
        fixture.0.path().join("wasmd.yaml"),
        r"name: demo
services:
  api: {source: ./web.wasm, expose: [8080]}
  worker: {source: ./web.wasm, expose: [8081], depends_on: [api, job]}
  job: {source: ./job.wasm}
",
    )
    .unwrap();
    fixture.run(&["autostart", "enable", "--external"]);
    fixture.run(&["compose", "up", "-d"]);
    fixture.run(&["stop", "demo/api"]);
    assert_eq!(
        fixture.status()["entries"][0]["services"],
        json!(["worker"])
    );
    fixture.simulate_reboot(&["compose", "down"]);
    fixture.restore(1, 0);
    let rows: Value =
        serde_json::from_str(&fixture.run(&["compose", "ps", "--all", "--json"])).unwrap();
    assert_eq!(rows["instances"].as_array().unwrap().len(), 1);
    assert_eq!(rows["instances"][0]["name"], "worker");
    assert_eq!(rows["instances"][0]["status"], "running");
    fixture.restore(0, 1);
    fixture.run(&["compose", "down"]);
    assert_eq!(fixture.status()["entries"], json!([]));
}

#[test]
fn reapplying_compose_refreshes_the_boot_list_and_keeps_completed_jobs() {
    let fixture = Fixture::new();
    fs::write(
        fixture.0.path().join("job.wasm"),
        include_bytes!("../../../examples/hello.wasm"),
    )
    .unwrap();
    let manifest = fixture.0.path().join("wasmd.yaml");
    let apply = |name: &str| {
        fs::write(
            &manifest,
            format!("services:\n  job: {{source: job.wasm}}\n  {name}: {{source: web.wasm, expose: [8080], depends_on: [job]}}\n"),
        ).unwrap();
        let output = fixture.run(&["compose", "up", "-d", "--json"]);
        let response: Value = serde_json::from_str(&output).unwrap();
        assert_eq!(fixture.status()["entries"][0]["services"], json!([name]));
        response["result"].clone()
    };
    let job = || {
        let output = fixture.run(&["compose", "ps", "--all", "--json"]);
        let response: Value = serde_json::from_str(&output).unwrap();
        let instances = response["instances"].as_array().unwrap();
        assert_eq!(instances.len(), 2);
        instances.iter().find(|row| row["name"] == "job").unwrap()["id"].clone()
    };
    fixture.run(&["autostart", "enable", "--external"]);
    assert_eq!(apply("old"), "started");
    let first_job = job();
    assert_eq!(apply("new"), "updated");
    assert_eq!(job(), first_job);
    assert_eq!(apply("new"), "unchanged");
    fixture.simulate_reboot(&["compose", "down"]);
    fixture.restore(1, 0);
    let rows: Value =
        serde_json::from_str(&fixture.run(&["compose", "ps", "--all", "--json"])).unwrap();
    assert_eq!(rows["instances"].as_array().unwrap().len(), 1);
    assert_eq!(rows["instances"][0]["name"], "new");
}

#[test]
fn explicit_up_after_restore_preserves_http_and_runs_only_new_jobs() {
    let fixture = Fixture::new();
    let root = fixture.0.path();
    fs::write(
        root.join("job.wasm"),
        include_bytes!("../../../examples/hello.wasm"),
    )
    .unwrap();
    let manifest = root.join("wasmd.yaml");
    let initial = "services:\n  init: {source: job.wasm}\n  api: {source: web.wasm, expose: [8080], depends_on: [init]}\n";
    fs::write(&manifest, initial).unwrap();
    fixture.run(&["autostart", "enable", "--external"]);
    fixture.run(&["compose", "up", "-d"]);
    fixture.wait_for_jobs("init");

    // A reboot preserves the last project snapshot on disk. Use down to reap the
    // fixture's processes and put back the files that down intentionally clears.
    let mut projects = fs::read_dir(root.join("home/deployments")).unwrap();
    let project = projects.next().unwrap().unwrap().path();
    assert!(projects.next().is_none());
    let snapshot = project.join("services.json");
    let saved = fs::read(&snapshot).unwrap();
    // This guest writes the same greeting once on each invocation.
    let executions = |name: &str| {
        fs::read_to_string(project.join(format!("service-{name}.log")))
            .unwrap()
            .matches("Hello, world from Rust on Wasmd!")
            .count()
    };
    assert_eq!(executions("init"), 1);
    fixture.simulate_reboot(&["compose", "down"]);
    fs::write(snapshot, saved).unwrap();
    fixture.restore(1, 0);
    let restored = fixture.compose_services().remove("api").unwrap();
    assert_eq!(restored["status"], "running");
    assert!(restored["pid"].is_u64() && restored["id"].is_string());
    assert_eq!(executions("init"), 1);

    fs::write(
        &manifest,
        format!(
            "{initial}  migrate: {{source: job.wasm, network_mode: none, depends_on: [init]}}\n"
        ),
    )
    .unwrap();
    for expected in ["updated", "unchanged"] {
        let result: Value =
            serde_json::from_str(&fixture.run(&["compose", "up", "-d", "--json"])).unwrap();
        assert_eq!(result["result"], expected);
        fixture.wait_for_jobs("migrate");
        let api = &fixture.compose_services()["api"];
        assert_eq!(api["id"], restored["id"]);
        assert_eq!(api["pid"], restored["pid"]);
        assert_eq!(api["status"], "running");
        assert_eq!(executions("init"), 1);
        assert_eq!(executions("migrate"), 1);
        let status = fixture.status();
        assert_eq!(status["entries"].as_array().unwrap().len(), 1);
        assert_eq!(status["entries"][0]["services"], json!(["api"]));
    }
}

#[test]
fn registration_is_opt_in_and_disable_leaves_the_service_running() {
    let fixture = Fixture::new();
    let launch = ["run", "-d", "-p", "127.0.0.1:0:8080", "./web.wasm"];
    let first = fixture.run(&launch);
    let status = fixture.status();
    assert_eq!(status["enabled"], false);
    assert_eq!(status["entries"], json!([]));
    fixture.run(&["rm", "-f", &first]);
    fixture.run(&["autostart", "enable", "--external"]);
    let failed = fixture
        .command(&["run", "-d", "./missing.wasm"])
        .output()
        .unwrap();
    assert!(!failed.status.success());
    assert_eq!(fixture.status()["entries"], json!([]));
    let second = fixture.run(&launch);
    assert_eq!(fixture.status()["entries"].as_array().unwrap().len(), 1);
    fixture.run(&["autostart", "disable"]);
    let status = fixture.status();
    assert_eq!(status["enabled"], false);
    assert_eq!(status["entries"], json!([]));
    assert_eq!(fixture.run(&["ps", "-q"]), second);
}

#[test]
fn invalid_state_blocks_restore_but_still_allows_shutdown() {
    let fixture = Fixture::new();
    fixture.run(&["autostart", "enable", "--external"]);
    let id = fixture.run(&["run", "-d", "-p", "127.0.0.1:0:80", "web.wasm"]);
    fs::write(fixture.0.path().join("home/autostart/state.json"), b"{").unwrap();
    for args in [&["autostart", "restore"][..], &["stop", &id]] {
        let output = fixture.command(args).output().unwrap();
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains("invalid autostart"));
    }
    assert!(fixture.run(&["ps", "-q"]).is_empty());
}

#[test]
fn a_missing_module_does_not_block_other_services_or_duplicate_them_on_retry() {
    let fixture = Fixture::new();
    fixture.run(&["autostart", "enable", "--external"]);
    let module = fixture.0.path().join("web.wasm");
    let second = fixture.0.path().join("other.wasm");
    fs::copy(&module, &second).unwrap();
    let first_id = fixture.run(&["run", "-d", "-p", "127.0.0.1:0:80", "web.wasm"]);
    let second_id = fixture.run(&["run", "-d", "-p", "127.0.0.1:0:80", "other.wasm"]);
    fixture.simulate_reboot(&["stop", &first_id, &second_id]);
    fs::remove_file(&module).unwrap();
    let output = fixture
        .command(&["--json", "autostart", "restore"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(8));
    let error: Value = serde_json::from_slice(&output.stderr).unwrap();
    assert_eq!(error["code"], "WASMD_CLI_RESTORE");
    assert!(error["message"].as_str().unwrap().contains("web.wasm"));
    let healthy = fixture.run(&["ps", "-q"]);
    assert_eq!(healthy.lines().count(), 1);
    fs::copy(second, module).unwrap();
    fixture.restore(1, 1);
    let ids = fixture.run(&["ps", "-q"]);
    assert_eq!(ids.lines().count(), 2);
    assert!(ids.lines().any(|id| id == healthy));
    fixture.run(&["rm", "-f", &healthy]);
    assert_eq!(fixture.status()["entries"].as_array().unwrap().len(), 1);
}

fn daemon_command(fixture: &Fixture, listen: &str) -> Command {
    fixture.command(&[
        "daemon",
        "-d",
        "--module-dir",
        ".",
        "--listen",
        listen,
        "--token-file",
        "token",
        "--json",
    ])
}

fn daemon_status(fixture: &Fixture) -> Value {
    serde_json::from_str(&fixture.run(&["daemon", "status", "--json"])).unwrap()
}

fn write_token(fixture: &Fixture, token: &str) {
    let path = fixture.0.path().join("token");
    fs::write(&path, token).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
    }
}

fn daemon_api(
    status: &Value,
    method: reqwest::Method,
    path: &str,
    token: &str,
) -> reqwest::blocking::RequestBuilder {
    let address: SocketAddr = status["address"].as_str().unwrap().parse().unwrap();
    assert!(address.ip().is_loopback() && address.port() > 0);
    reqwest::blocking::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap()
        .request(method, format!("http://{address}/v1/{path}"))
        .bearer_auth(token)
}

fn assert_healthy(status: &Value, token: &str) {
    let response = daemon_api(status, reqwest::Method::GET, "health", token)
        .send()
        .unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(response.json::<Value>().unwrap()["status"], "ok");
}

#[test]
fn detached_daemon_restores_relative_paths_and_rotated_credentials() {
    let fixture = Fixture::new();
    fixture.run(&["autostart", "enable", "--external"]);
    let token = fixture.0.path().join("token");
    let old = "a".repeat(64);
    let new = "b".repeat(64);
    write_token(&fixture, &old);
    let busy = TcpListener::bind("127.0.0.1:0").unwrap();
    let rejected = bounded_output(&mut daemon_command(
        &fixture,
        &busy.local_addr().unwrap().to_string(),
    ))
    .unwrap();
    assert!(!rejected.status.success());
    assert_eq!(fixture.status()["entries"], json!([]));
    drop(busy);

    let first: Value =
        serde_json::from_str(&success(&mut daemon_command(&fixture, "127.0.0.1:0"))).unwrap();
    assert_eq!(first["command"], "daemon");
    assert_eq!(first["status"], "running");
    assert!(first["pid"].as_u64().is_some_and(|pid| pid > 0));
    assert_eq!(daemon_status(&fixture)["pid"], first["pid"]);
    assert_healthy(&first, &old);
    let status = fixture.status();
    assert_eq!(status["entries"].as_array().unwrap().len(), 1);
    assert_eq!(status["entries"][0]["kind"], "daemon");
    let summary = status.to_string().replace('\\', "/");
    assert!(
        !summary.contains(&old) && !summary.contains("\"token\"") && !summary.contains("/token\"")
    );
    assert!(
        !fs::read_to_string(fixture.0.path().join("home/autostart/state.json"))
            .unwrap()
            .contains(&old)
    );

    fixture.simulate_reboot(&["daemon", "stop"]);
    fs::remove_file(token).unwrap();
    let failed = bounded_output(
        fixture
            .command(&["autostart", "restore", "--json"])
            .current_dir(fixture.0.path().join("boot")),
    )
    .unwrap();
    assert_eq!(failed.status.code(), Some(8));
    write_token(&fixture, &new);
    fixture.restore(1, 0);
    let restored = daemon_status(&fixture);
    assert_healthy(&restored, &new);
    assert_eq!(
        daemon_api(&restored, reqwest::Method::GET, "health", &old)
            .send()
            .unwrap()
            .status(),
        401
    );
    // Only the original module directory contains this file.
    let staged = daemon_api(&restored, reqwest::Method::PUT, "workloads/path-test", &new)
        .json(&json!({"source":"web.wasm"}))
        .send()
        .unwrap();
    assert_eq!(staged.status(), 201);
    fixture.restore(0, 1);
    assert_eq!(daemon_status(&fixture)["pid"], restored["pid"]);
}

#[test]
fn daemon_stop_forgets_only_the_daemon_and_disable_preserves_running_processes() {
    let fixture = Fixture::new();
    fixture.run(&["autostart", "enable", "--external"]);
    let secret = "a".repeat(64);
    write_token(&fixture, &secret);
    let service = fixture.run(&["run", "-d", "-p", "127.0.0.1:0:80", "./web.wasm"]);
    success(&mut daemon_command(&fixture, "127.0.0.1:0"));
    assert_eq!(fixture.status()["entries"].as_array().unwrap().len(), 2);
    fixture.run(&["daemon", "stop"]);
    let status = fixture.status();
    assert_eq!(status["entries"].as_array().unwrap().len(), 1);
    assert_eq!(status["entries"][0]["kind"], "run");
    assert_eq!(fixture.run(&["ps", "-q"]), service);
    success(&mut daemon_command(&fixture, "127.0.0.1:0"));
    fixture.run(&["autostart", "disable"]);
    assert_eq!(fixture.status()["entries"], json!([]));
    assert_healthy(&daemon_status(&fixture), &secret);
    assert_eq!(fixture.run(&["ps", "-q"]), service);
}

#[cfg(unix)]
#[test]
fn boot_restores_the_private_socket_and_leaves_api_guests_to_the_agent() {
    let fixture = Fixture::new();
    fixture.run(&["autostart", "enable", "--external"]);
    fixture.run(&["daemon", "--detach", "--module-dir", "."]);
    fixture.simulate_reboot(&["daemon", "stop"]);
    let socket = fixture.0.path().join("home/daemon/wasmd.sock");
    assert!(!socket.exists());
    fixture.restore(1, 0);
    let client = reqwest::blocking::Client::builder()
        .unix_socket(socket.as_path())
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap();
    let url = "http://localhost/v1/workloads/agent-web";
    let created = client
        .put(url)
        .json(&json!({"source":"web.wasm","ports":["127.0.0.1:0:8080"]}))
        .send()
        .unwrap();
    assert_eq!(created.status(), 201);
    let started: Value = client
        .post(format!("{url}/start"))
        .send()
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .unwrap();
    let address = started["endpoint"]["address"].as_str().unwrap();
    assert_eq!(fixture.status()["entries"].as_array().unwrap().len(), 1);
    fixture.restore(0, 1);
    fixture.run(&["daemon", "stop"]);
    assert!(!socket.exists());
    assert_eq!(daemon_status(&fixture)["status"], "stopped");
    assert_eq!(fixture.status()["entries"], json!([]));
    let response = reqwest::blocking::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap()
        .post(format!("http://{address}/echo"))
        .body("still running")
        .send()
        .unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(response.text().unwrap(), "still running");
}
