//! Exercise global and project-scoped instance discovery with an isolated Wasmd configuration.
use serde_json::Value;
use std::{
    collections::BTreeSet,
    fs,
    net::{SocketAddr, TcpListener, TcpStream},
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

struct Fixture(tempfile::TempDir);

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        fs::write(
            root.path().join("web.wasm"),
            include_bytes!("../../../examples/compose/echo.wasm"),
        )
        .unwrap();
        fs::write(
            root.path().join("job.wasm"),
            wasmd_text::encode("(module (func (export \"_start\")))").unwrap(),
        )
        .unwrap();
        Self(root)
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_wasmd"));
        cmd.current_dir(self.0.path())
            .env("WASMD_CONFIG", self.0.path().join("home"))
            .args(args);
        cmd
    }

    fn instances(&self, flags: &[&str]) -> Vec<Value> {
        instances(self.command(&["ps"]).args(flags))
    }

    fn wait_for(&self, flags: &[&str], ready: impl Fn(&[Value]) -> bool) -> Vec<Value> {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let rows = self.instances(flags);
            if ready(&rows) {
                return rows;
            }
            assert!(Instant::now() < deadline, "unexpected instances: {rows:?}");
            thread::sleep(Duration::from_millis(25));
        }
    }

    fn manage(&self, args: &[&str], expected_ids: &[&str]) {
        let text = stdout(self.command(args).arg("--json"));
        let report: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(report["command"], args[0], "{report}");
        let acted_on = report["instances"].as_array().unwrap();
        let actual: BTreeSet<_> = acted_on.iter().map(|id| id.as_str().unwrap()).collect();
        assert_eq!(acted_on.len(), expected_ids.len(), "{report}");
        assert_eq!(actual, expected_ids.iter().copied().collect(), "{report}");
    }

    fn project(&self, name: &str, service: &str, flags: &[&str]) -> Project<'_> {
        let file = format!("{name}.yaml");
        let yaml = format!("name: {name}\nservices:\n  {service}\n");
        fs::write(self.0.path().join(&file), yaml).unwrap();
        let project = Project(self, file);
        stdout(project.command("up").args(flags));
        project
    }

    fn server(&self) -> Server {
        Server(
            self.command(&["run", "./web.wasm", "-p", "127.0.0.1:0:8080"])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap(),
        )
    }
}

fn stdout(command: &mut Command) -> String {
    let result = command.output().unwrap();
    assert!(
        result.status.success(),
        "{command:?}: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    String::from_utf8(result.stdout).unwrap()
}

struct Project<'a>(&'a Fixture, String);

impl Project<'_> {
    fn command(&self, subcommand: &str) -> Command {
        self.0.command(&["compose", "-f", &self.1, subcommand])
    }

    fn instances(&self, flags: &[&str]) -> Vec<Value> {
        instances(self.command("ps").args(flags))
    }
}

impl Drop for Project<'_> {
    fn drop(&mut self) {
        let _ = self.command("down").output();
    }
}

struct Server(Child);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn ids(rows: &[Value]) -> BTreeSet<&str> {
    rows.iter().map(|row| row["id"].as_str().unwrap()).collect()
}

fn instances(command: &mut Command) -> Vec<Value> {
    let report: Value = serde_json::from_str(&stdout(command.arg("--json"))).unwrap();
    assert_eq!(report["command"], "ps", "{report}");
    assert_eq!(report.as_object().unwrap().len(), 2, "{report}");
    let rows = report["instances"].as_array().unwrap();
    let keys = BTreeSet::from(["id", "name", "module", "pid", "status", "ports"]);
    for row in rows {
        let actual: BTreeSet<_> = row
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(actual, keys, "{row}");
    }
    rows.clone()
}

fn assert_ps_formats(
    ps: impl Fn() -> Command,
    flags: &[&str],
    quiet: &str,
    rows: &[Value],
    qualified_names: &[(Value, &str)],
) {
    let table = stdout(ps().args(flags));
    let mut lines = table.lines();
    assert_eq!(
        lines.next().unwrap().split_whitespace().collect::<Vec<_>>(),
        ["INSTANCE", "ID", "NAME", "MODULE", "PID", "STATUS", "PORTS"]
    );
    for row in rows {
        let name = qualified_names
            .iter()
            .find_map(|(id, name)| (id == &row["id"]).then_some(*name))
            .unwrap_or_else(|| row["name"].as_str().unwrap());
        let pid = row["pid"]
            .as_u64()
            .map_or_else(|| "-".into(), |n| n.to_string());
        assert_eq!(
            lines.next().unwrap().split_whitespace().collect::<Vec<_>>(),
            [
                row["id"].as_str().unwrap(),
                name,
                row["module"].as_str().unwrap(),
                pid.as_str(),
                row["status"].as_str().unwrap(),
                row["ports"].as_str().unwrap_or("-"),
            ]
        );
    }
    assert!(lines.next().is_none(), "unexpected instances in {table}");
    let expected: Vec<_> = rows.iter().map(|row| row["id"].as_str().unwrap()).collect();
    assert_eq!(
        stdout(ps().arg(quiet)).lines().collect::<Vec<_>>(),
        expected
    );
    let json: Value = serde_json::from_str(&stdout(ps().args([quiet, "--json"]))).unwrap();
    assert_eq!(
        json,
        serde_json::json!({"command":"ps", "instances":expected})
    );
}

fn address(row: &Value) -> SocketAddr {
    row["ports"]
        .as_str()
        .unwrap()
        .strip_suffix("->8080/tcp")
        .unwrap()
        .parse()
        .unwrap()
}

fn assert_port_released(address: SocketAddr) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while let Err(error) = TcpListener::bind(address) {
        assert!(Instant::now() < deadline, "{address} still in use: {error}");
        thread::sleep(Duration::from_millis(25));
    }
}

#[test]
fn detached_run_shows_the_original_module_version() {
    let fixture = Fixture::new();
    stdout(&mut fixture.command(&["module", "publish", "w:1.0.0", "web.wasm"]));
    fs::remove_file(fixture.0.path().join("web.wasm")).unwrap();
    let id = stdout(&mut fixture.command(&["run", "-d", "w:1.0.0", "-p", "127.0.0.1:0:8080"]));
    let result = fixture.command(&["ps", "--json"]).output().unwrap();
    fixture.manage(&["stop", id.trim()], &[id.trim()]);
    let report: Value = serde_json::from_slice(&result.stdout).unwrap();
    let row = &report["instances"][0];
    assert_eq!(row["module"], "w:1.0.0");
    assert_eq!(row["name"], "w");
    assert_eq!(row["id"], id.trim());
}

#[test]
fn detached_run_returns_a_live_stoppable_instance() {
    let fixture = Fixture::new();
    let port = "127.0.0.1:0:8080";
    for json in [false, true] {
        let output = if json {
            stdout(&mut fixture.command(&["run", "web.wasm", "--detach", "-p", port, "--json"]))
        } else {
            stdout(&mut fixture.command(&["run", "-d", "-p", port, "web.wasm"]))
        };
        let rows = fixture.instances(&[]);
        let id = rows[0]["id"].as_str().unwrap();
        let addr = address(&rows[0]);
        let connection = TcpStream::connect_timeout(&addr, Duration::from_secs(2));
        let connected = connection.is_ok();
        drop(connection);
        fixture.manage(&["stop", id], &[id]);
        assert!(connected);
        assert_port_released(addr);
        if json {
            let reply: Value = serde_json::from_str(&output).unwrap();
            assert_eq!(reply["detached"], true);
            assert_eq!(reply["id"], id);
            assert_eq!(reply["pid"], rows[0]["pid"]);
        } else {
            assert_eq!(output.trim(), id);
        }
    }
}

#[test]
fn detached_run_reports_startup_failure() {
    let fixture = Fixture::new();
    let occupied = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = format!("{}:8080", occupied.local_addr().unwrap());
    let result = fixture
        .command(&["run", "-d", "web.wasm", "-p", &port])
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("cannot listen"));
    assert!(fixture.instances(&[]).is_empty());
}

#[test]
fn global_ps_distinguishes_concurrent_instances_and_respects_the_config_directory() {
    let fixture = Fixture::new();
    assert!(fixture.instances(&[]).is_empty());
    assert!(fixture.instances(&["--all"]).is_empty());
    assert!(stdout(&mut fixture.command(&["ps", "-q"])).is_empty());

    let web = "api: {source: ./web.wasm, ports: ['127.0.0.1:0:8080']}";
    let alpha = fixture.project("alpha", web, &["-d"]);
    let beta = fixture.project("beta", web, &["-d"]);
    let first = fixture.server();
    let second = fixture.server();
    let running = fixture.wait_for(&[], |rows| {
        rows.len() == 4 && rows.iter().all(|row| row["ports"].is_string())
    });
    assert_eq!(ids(&running).len(), 4);
    assert!(!ids(&running).contains(""));
    let mut service_pids = BTreeSet::new();
    let mut qualified_names = Vec::new();
    for (project, name) in [(&alpha, "alpha/api"), (&beta, "beta/api")] {
        let scoped = project.instances(&[]);
        assert_eq!(scoped.len(), 1, "{scoped:?}");
        assert_eq!(scoped[0]["name"], "api");
        assert!(running.contains(&scoped[0]), "{scoped:?}");
        assert!(service_pids.insert(scoped[0]["pid"].as_u64().unwrap()));
        qualified_names.push((scoped[0]["id"].clone(), name));
        assert_ps_formats(|| project.command("ps"), &[], "-q", &scoped, &[]);
    }
    assert_ps_formats(
        || fixture.command(&["ps"]),
        &[],
        "-q",
        &running,
        &qualified_names,
    );
    let mut standalone = BTreeSet::new();
    let mut addresses = BTreeSet::new();
    for row in &running {
        assert_eq!(row["status"], "running");
        assert!(row["module"].as_str().unwrap().ends_with("web.wasm"));
        let pid = row["pid"].as_u64().unwrap();
        assert!(pid > 0);
        if service_pids.contains(&pid) {
            assert_eq!(row["name"], "api");
        } else {
            assert!(matches!(row["name"].as_str(), Some("web" | "web.wasm")));
            standalone.insert(pid);
        }
        let address = address(row);
        assert!(address.ip().is_loopback() && address.port() != 0);
        TcpStream::connect_timeout(&address, Duration::from_secs(2)).unwrap();
        addresses.insert(address);
    }
    assert_eq!(addresses.len(), 4);
    assert_eq!(
        standalone,
        BTreeSet::from([u64::from(first.0.id()), u64::from(second.0.id())])
    );
    let isolated = stdout(
        fixture
            .command(&["ps", "--all", "-q"])
            .env("WASMD_CONFIG", fixture.0.path().join("other")),
    );
    assert!(isolated.is_empty(), "{isolated}");

    let killed = u64::from(first.0.id());
    drop(first);
    let remaining = fixture.wait_for(&[], |rows| rows.len() == 3);
    assert!(remaining.iter().all(|row| row["pid"] != killed));
}

#[test]
fn default_manifests_isolate_services_managed_from_a_third_directory() {
    let fixture = Fixture::new();
    let root = fixture.0.path();
    let compose = |name: &str, args: &[&str]| {
        stdout(
            fixture
                .command(&["compose"])
                .current_dir(root.join(name))
                .args(args),
        )
    };
    let start = |name: &str| {
        let dir = root.join(name);
        fs::create_dir(&dir).unwrap();
        fs::copy(root.join("web.wasm"), dir.join("web.wasm")).unwrap();
        fs::write(
            dir.join("wasmd.yaml"),
            "services:\n  api: {source: ./web.wasm, ports: ['127.0.0.1:0:8080']}\n",
        )
        .unwrap();
        let project = Project(&fixture, format!("{name}/wasmd.yaml"));
        let output = compose(name, &["up", "-d"]);
        let [row]: [Value; 1] = project.instances(&[]).try_into().unwrap();
        assert_eq!(output, format!("{}\n", row["id"].as_str().unwrap()));
        (project, row)
    };

    let (alpha, api) = start("alpha");
    let (beta, other) = start("beta");
    let first = api["id"].as_str().unwrap();
    let second = other["id"].as_str().unwrap();
    assert_ne!(first, second);
    assert_eq!(compose("alpha", &["ps", "-q"]), format!("{first}\n"));
    assert_eq!(compose("beta", &["ps", "-q"]), format!("{second}\n"));
    assert_eq!(
        ids(&fixture.instances(&[])),
        BTreeSet::from([first, second])
    );

    // The parent directory has no manifest. Global controls still target the selected project.
    assert_eq!(
        stdout(&mut fixture.command(&["stop", "alpha/api"])),
        format!("{first}\n")
    );
    assert_port_released(address(&api));
    assert!(compose("alpha", &["ps", "-q"]).is_empty());
    assert_eq!(compose("alpha", &["ps", "-aq"]), format!("{first}\n"));
    assert_eq!(alpha.instances(&["-a"])[0]["status"], "stopped");
    assert_eq!(
        stdout(&mut fixture.command(&["rm", first])),
        format!("{first}\n")
    );
    assert!(compose("alpha", &["ps", "-aq"]).is_empty());
    let remaining = beta.instances(&[]);
    assert_eq!(remaining.as_slice(), std::slice::from_ref(&other));
    assert_eq!(fixture.instances(&["-a"]), remaining);
    TcpStream::connect_timeout(&address(&other), Duration::from_secs(2)).unwrap();

    assert_eq!(compose("beta", &["down"]), format!("{second}\n"));
    assert_port_released(address(&other));
    assert!(fixture.instances(&["-a"]).is_empty());
}

#[test]
fn direct_invocations_do_not_record_inputs_or_require_writable_state() {
    let fixture = Fixture::new();
    stdout(&mut fixture.command(&["./job.wasm", "--", "private-guest-argument"]));
    let all = fixture.instances(&["-a"]);
    assert_eq!(all.len(), 1);
    assert_eq!(all[0]["module"], "job.wasm");
    assert_eq!(all[0]["status"], "exited");
    let state = fixture.0.path().join("home/instances");
    let entry = fs::read_dir(state).unwrap().next().unwrap().unwrap();
    assert!(
        !fs::read_to_string(entry.path())
            .unwrap()
            .contains("private-guest-argument")
    );

    // Simulate an unavailable configuration directory without changing permissions.
    stdout(
        fixture
            .command(&["./job.wasm"])
            .env("WASMD_CONFIG", fixture.0.path().join("job.wasm")),
    );
    assert!(
        !fixture
            .command(&["ps", "--unknown"])
            .output()
            .unwrap()
            .status
            .success()
    );
}

#[test]
fn all_includes_completed_commands_and_services_until_project_teardown() {
    let fixture = Fixture::new();
    stdout(&mut fixture.command(&["run", "./job.wasm"]));
    let project = fixture.project("batch", "prepare: {source: ./job.wasm}", &[]);
    assert!(fixture.instances(&[]).is_empty());
    assert!(project.instances(&[]).is_empty());
    let exited = fixture.wait_for(&["-a"], |rows| {
        rows.len() == 2 && rows.iter().all(|row| row["status"] == "exited")
    });
    for row in &exited {
        assert!(row["module"].as_str().unwrap().ends_with("job.wasm"));
        assert!(row["ports"].is_null());
    }
    let scoped = project.instances(&["--all"]);
    assert_eq!(scoped.len(), 1, "{scoped:?}");
    let service = &scoped[0];
    assert!(exited.contains(service));
    let command = exited
        .iter()
        .find(|row| row["id"] != service["id"])
        .unwrap();
    assert_eq!(service["name"], "prepare");
    assert_ps_formats(
        || fixture.command(&["ps"]),
        &["-a"],
        "-aq",
        &exited,
        &[(service["id"].clone(), "batch/prepare")],
    );
    assert_ps_formats(|| project.command("ps"), &["-a"], "-aq", &scoped, &[]);
    assert_eq!(ids(&exited), ids(&fixture.instances(&["--all"])));
    stdout(&mut project.command("down"));
    assert!(project.instances(&["--all"]).is_empty());
    let retained = fixture.instances(&["--all"]);
    assert_eq!(retained.len(), 1);
    assert_eq!(retained[0]["id"], command["id"]);
}

#[test]
fn stop_command_targets_a_live_guest_and_validates_all_arguments_first() {
    let fixture = Fixture::new();
    fs::write(
        fixture.0.path().join("spin.wasm"),
        wasmd_text::encode(r#"(module (func (export "_start") (loop $again br $again)))"#).unwrap(),
    )
    .unwrap();
    let _guest = Server(fixture.command(&["./spin.wasm"]).spawn().unwrap());
    let rows = fixture.wait_for(&[], |rows| rows.len() == 1);
    let id = rows[0]["id"].as_str().unwrap();
    for args in [
        &["stop", "-t", "bogus", id][..],
        &["stop", id, "missing"],
        &["rm", "-f", id, "missing"],
        &["stop"],
        &["rm"],
    ] {
        assert!(
            !fixture.command(args).output().unwrap().status.success(),
            "{args:?}"
        );
    }
    assert_eq!(ids(&fixture.instances(&[])), BTreeSet::from([id]));
    let output = stdout(&mut fixture.command(&["stop", "-t", "0", id, "spin"]));
    assert_eq!(output.trim(), id);
    assert!(fixture.instances(&[]).is_empty());
    assert_eq!(fixture.instances(&["-a"])[0]["status"], "exited");
    fixture.manage(&["rm", id], &[id]);
    assert!(fixture.instances(&["-a"]).is_empty());
}

#[test]
fn stop_and_rm_handle_standalone_and_compose_targets_together() {
    let fixture = Fixture::new();
    let project = fixture.project(
        "team",
        "api: {source: ./web.wasm, ports: ['127.0.0.1:0:8080'], volumes: ['history:/data']}\n  worker: {source: ./web.wasm, ports: ['127.0.0.1:0:8080']}\nvolumes:\n  history: {}",
        &["-d"],
    );
    let marker = fixture
        .0
        .path()
        .join("home/volumes/team_history/_data/keep");
    fs::write(&marker, b"history").unwrap();
    let server = fixture.server();
    let rows = fixture.wait_for(&[], |rows| {
        rows.len() == 3 && rows.iter().all(|row| row["ports"].is_string())
    });
    let api = rows.iter().find(|row| row["name"] == "api").unwrap();
    let worker = rows.iter().find(|row| row["name"] == "worker").unwrap();
    let standalone = rows.iter().find(|row| row["pid"] == server.0.id()).unwrap();
    let api_id = api["id"].as_str().unwrap();
    let worker_id = worker["id"].as_str().unwrap();
    let run_id = standalone["id"].as_str().unwrap();
    let run_name = standalone["name"].as_str().unwrap();
    let initial_ids = ids(&rows);
    let prefix = (4..run_id.len())
        .map(|len| &run_id[..len])
        .find(|prefix| {
            initial_ids
                .iter()
                .filter(|id| id.starts_with(*prefix))
                .count()
                == 1
        })
        .unwrap();

    for target in [run_id, "team/api"] {
        assert!(
            !fixture
                .command(&["rm", target])
                .output()
                .unwrap()
                .status
                .success()
        );
    }
    assert_eq!(ids(&fixture.instances(&[])), initial_ids);
    fixture.manage(
        &["stop", "--timeout=3", "team/api", prefix],
        &[api_id, run_id],
    );
    let live = fixture.instances(&[]);
    assert_eq!(ids(&live), BTreeSet::from([worker_id]));
    TcpStream::connect_timeout(&address(worker), Duration::from_secs(2)).unwrap();
    for target in [api, standalone] {
        assert_port_released(address(target));
    }
    let all = fixture.instances(&["-a"]);
    assert_eq!(ids(&all), initial_ids);
    for id in [api_id, run_id] {
        let stopped = all.iter().find(|row| row["id"] == id).unwrap();
        assert!(
            matches!(stopped["status"].as_str(), Some("stopped" | "exited")),
            "{stopped}"
        );
    }
    assert_eq!(project.instances(&[]), live);
    let scoped = project.instances(&["-a"]);
    assert_eq!(ids(&scoped), BTreeSet::from([api_id, worker_id]));
    let stopped_api = scoped.iter().find(|row| row["id"] == api_id).unwrap();
    assert_eq!(stopped_api["status"], "stopped");
    assert!(all.contains(stopped_api));
    fixture.manage(&["rm", api_id, run_name], &[api_id, run_id]);
    assert_eq!(project.instances(&["--all"]), live);
    assert_eq!(ids(&fixture.instances(&["--all"])), ids(&live));
    fixture.manage(&["stop", worker_id], &[worker_id]);
    fixture.manage(&["rm", &worker_id[..worker_id.len() - 1]], &[worker_id]);
    assert!(fixture.instances(&["--all"]).is_empty());
    assert_eq!(fs::read(marker).unwrap(), b"history");
}

#[test]
fn force_rm_releases_live_instances_and_rejects_ambiguous_names() {
    let fixture = Fixture::new();
    let service = "api: {source: ./web.wasm, ports: ['127.0.0.1:0:8080']}";
    let alpha_project = fixture.project("alpha", service, &["-d"]);
    let beta_project = fixture.project("beta", service, &["-d"]);
    let server = fixture.server();
    let rows = fixture.wait_for(&[], |rows| {
        rows.len() == 3 && rows.iter().all(|row| row["ports"].is_string())
    });
    for args in [&["stop", "api"][..], &["rm", "-f", "api"]] {
        assert!(
            !fixture.command(args).output().unwrap().status.success(),
            "{args:?}"
        );
        assert_eq!(ids(&fixture.instances(&[])), ids(&rows));
    }
    let standalone = rows.iter().find(|row| row["pid"] == server.0.id()).unwrap();
    let [alpha]: [Value; 1] = alpha_project.instances(&[]).try_into().unwrap();
    let [beta]: [Value; 1] = beta_project.instances(&[]).try_into().unwrap();
    let run_id = standalone["id"].as_str().unwrap();
    let beta_id = beta["id"].as_str().unwrap();
    fixture.manage(
        &["rm", "--force", run_id, "alpha/api"],
        &[run_id, alpha["id"].as_str().unwrap()],
    );
    assert_port_released(address(standalone));
    assert_port_released(address(&alpha));
    assert_eq!(ids(&fixture.instances(&["-a"])), BTreeSet::from([beta_id]));
    TcpStream::connect_timeout(&address(&beta), Duration::from_secs(2)).unwrap();
    fixture.manage(&["stop", "api"], &[beta_id]);
    fixture.manage(&["rm", "-f", "api"], &[beta_id]);
    assert_port_released(address(&beta));
    assert!(fixture.instances(&["-a"]).is_empty());
}
