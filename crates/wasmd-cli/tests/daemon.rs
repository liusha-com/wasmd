//! Exercise the node API with real guests, loopback sockets and a private instance registry.
use reqwest::{
    Method,
    blocking::{Client, Response},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    net::{SocketAddr, TcpListener, TcpStream},
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

const ECHO: &[u8] = include_bytes!("../../../examples/compose/echo.wasm");
const HELLO: &[u8] = include_bytes!("../../../examples/hello.wasm");
const SECRET: &str = "private-workload-password";
const TOKEN: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

struct Node {
    dir: tempfile::TempDir,
    daemon: Option<Child>,
    url: String,
    http: Client,
}

impl Node {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let modules = dir.path().join("modules");
        fs::create_dir(&modules).unwrap();
        fs::write(modules.join("backend.wasm"), ECHO).unwrap();
        fs::write(modules.join("hello.wasm"), HELLO).unwrap();
        let token = dir.path().join("token");
        fs::write(&token, TOKEN).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&token, fs::Permissions::from_mode(0o600)).unwrap();
        }
        let mut node = Self {
            dir,
            daemon: None,
            url: String::new(),
            http: Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_secs(20))
                .build()
                .unwrap(),
        };
        node.launch();
        node
    }

    fn cli(&self, args: &[&str]) -> Command {
        let mut cli = Command::new(env!("CARGO_BIN_EXE_wasmd"));
        cli.current_dir(self.dir.path())
            .env("WASMD_CONFIG", self.dir.path().join("config"))
            .args(args);
        cli
    }

    fn launch(&mut self) {
        let stderr = self.dir.path().join("daemon.log");
        self.daemon = Some(
            self.cli(&[
                "daemon",
                "--module-dir",
                "modules",
                "--listen",
                "127.0.0.1:0",
                "--token-file",
                "token",
            ])
            .stdout(Stdio::null())
            .stderr(fs::File::create(&stderr).unwrap())
            .spawn()
            .unwrap(),
        );
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            let log = fs::read_to_string(&stderr).unwrap();
            if let Some(addr) = log
                .lines()
                .find_map(|line| line.strip_prefix("Wasmd API listening on "))
            {
                let addr: SocketAddr = addr.parse().unwrap();
                assert!(addr.ip().is_loopback() && addr.port() > 0);
                self.url = format!("http://{addr}/v1");
                return;
            }
            assert!(
                self.daemon.as_mut().unwrap().try_wait().unwrap().is_none()
                    && Instant::now() < deadline,
                "daemon failed to start: {log}"
            );
            thread::sleep(Duration::from_millis(20));
        }
    }

    fn kill(&mut self) {
        if let Some(mut child) = self.daemon.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    fn request(&self, method: Method, path: &str, body: Option<&Value>) -> Response {
        let mut req = self
            .http
            .request(method, format!("{}{path}", self.url))
            .bearer_auth(TOKEN);
        if let Some(body) = body {
            req = req.json(body);
        }
        req.send().unwrap()
    }

    fn api(&self, method: Method, path: &str, body: Option<&Value>, expected: u16) -> Value {
        let response = self.request(method, path, body);
        assert_eq!(response.status().as_u16(), expected, "{path}");
        let text = response.text().unwrap();
        assert!(!text.contains(SECRET), "workload secret returned by {path}");
        if text.is_empty() || expected >= 400 {
            return Value::Null;
        }
        serde_json::from_str(&text).unwrap()
    }

    fn ps(&self) -> Value {
        let result = self.cli(&["ps", "--json"]).output().unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        serde_json::from_slice::<Value>(&result.stdout).unwrap()["instances"].take()
    }
}

impl Drop for Node {
    fn drop(&mut self) {
        self.kill();
        // A failed assertion may leave a workload alive after its daemon exits.
        if let Ok(out) = self.cli(&["ps", "-q"]).output() {
            for id in String::from_utf8_lossy(&out.stdout).lines() {
                let _ = self.cli(&["rm", "-f", id]).output();
            }
        }
    }
}

fn web() -> Value {
    json!({"source":"backend.wasm", "ports":["127.0.0.1:0:8080"], "labels":{"app":"web"},
           "environment":{"PASSWORD":SECRET}})
}

fn echo(node: &Node, addr: SocketAddr) {
    let response = node
        .http
        .post(format!("http://{addr}/echo"))
        .body("workload probe")
        .send()
        .unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(response.text().unwrap(), "workload probe");
}

fn assert_closed(addr: SocketAddr) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while TcpStream::connect_timeout(&addr, Duration::from_millis(200)).is_ok() {
        assert!(Instant::now() < deadline, "guest still listening on {addr}");
        thread::sleep(Duration::from_millis(25));
    }
}

#[test]
fn authenticates_and_rejects_invalid_workload_specs() {
    let node = Node::new();
    let url = format!("{}/workloads/web", node.url);
    for request in [
        node.http.put(&url),
        node.http.put(&url).bearer_auth("wrong"),
    ] {
        assert_eq!(request.json(&web()).send().unwrap().status(), 401);
    }
    let version = node.api(Method::GET, "/version", None, 200);
    assert_eq!(version["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(version["api_version"], "v1");
    assert_eq!(node.api(Method::GET, "/health", None, 200)["status"], "ok");
    node.api(Method::GET, "/version?token=bad", None, 400);
    node.api(
        Method::PUT,
        "/workloads/web",
        Some(&json!({
            "source":"backend.wasm", "args":["a".repeat(65_536)]
        })),
        413,
    );
    node.api(
        Method::PUT,
        "/workloads/web",
        Some(&json!({
            "source":"backend.wasm", "sha256":"0".repeat(64)
        })),
        422,
    );
    for (header, value, expected) in [
        ("content-type", "text/plain", 415),
        ("origin", "https://unrelated.invalid", 403),
    ] {
        let response = node
            .http
            .put(&url)
            .bearer_auth(TOKEN)
            .header(header, value)
            .body("{}")
            .send()
            .unwrap();
        assert_eq!(response.status(), expected);
    }

    fs::write(node.dir.path().join("outside.wasm"), HELLO).unwrap();
    for spec in [
        json!(["backend.wasm"]),
        json!({"source":"../outside.wasm"}),
        json!({"source":"backend:1.0.wasm"}),
        json!({"source":"backend.wasm","unknown":true}),
        json!({"source":"backend.wasm","workers":2}),
        json!({"source":"backend.wasm","queue_capacity":16}),
        json!({"source":"backend.wasm","fuel":900}),
        json!({"source":"backend.wasm","cpus":"0"}),
        json!({"source":"backend.wasm","mem_limit":"-1"}),
        json!({"source":"backend.wasm","build":{"command":"denied"}}),
        json!({"source":"backend.wasm","env_file":"token"}),
        json!({"source":"backend.wasm","volumes":["/:/host"]}),
        json!({"source":"backend.wasm","timeout_ms":0}),
        json!({"source":"backend.wasm","ports":["not a port"]}),
    ] {
        assert!(
            node.request(Method::PUT, "/workloads/web", Some(&spec))
                .status()
                .is_client_error()
        );
    }
    assert_eq!(
        node.api(Method::GET, "/workloads", None, 200)["workloads"],
        json!([])
    );
    node.api(Method::GET, "/workloads/web", None, 404);
}

#[test]
fn daemon_rejects_unsafe_listeners_and_unowned_state() {
    let node = Node::new();
    for flags in [
        &["--listen", "127.0.0.1:0"][..],
        &["--listen", "0.0.0.0:0", "--token-file", "token"][..],
        &["--listen", "127.0.0.1:0", "--token-file", "token"][..],
    ] {
        let rejected = node
            .cli(&["daemon", "--module-dir", "modules"])
            .args(flags)
            .output()
            .unwrap();
        assert!(!rejected.status.success());
        let message = String::from_utf8_lossy(&rejected.stderr);
        assert!(
            message.contains(if flags.len() == 4 && flags[1].starts_with("127.") {
                "already using this configuration"
            } else {
                "TCP requires"
            }),
            "{message}"
        );
    }
    let unowned = node.dir.path().join("config/daemon/w-other");
    fs::create_dir(&unowned).unwrap();
    fs::write(unowned.join("data"), b"untouched").unwrap();
    node.api(Method::DELETE, "/workloads/other", None, 500);
    assert_eq!(fs::read(unowned.join("data")).unwrap(), b"untouched");
}

#[test]
fn private_workloads_with_retired_options_still_start() {
    let node = Node::new();
    let mut spec = web();
    spec["timeout_ms"] = json!(5000);
    node.api(Method::PUT, "/workloads/web", Some(&spec), 201);
    let path = node.dir.path().join("config/daemon/w-web/wasmd.yaml");
    let mut manifest: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let service = &mut manifest["services"]["web"];
    let current = service.clone();
    for field in ["workers", "queue_capacity", "fuel"] {
        assert!(service.get(field).is_none(), "{field}");
    }
    assert_eq!(service["timeout_ms"], "5000");
    service["workers"] = Value::Null;
    service["queue_capacity"] = json!("4");
    service["fuel"] = json!("900");
    fs::write(&path, manifest.to_string()).unwrap();
    assert_eq!(
        node.api(Method::POST, "/workloads/web/start", None, 200)["status"],
        "running"
    );
    let upgraded: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    assert_eq!(upgraded["services"]["web"], current);
    node.api(Method::DELETE, "/workloads/web", None, 200);
}

#[test]
fn http_workload_survives_daemon_restart_and_retries() {
    let mut node = Node::new();
    let path = "/workloads/web";
    let spec = web();
    let created = node.api(Method::PUT, path, Some(&spec), 201);
    assert_eq!(created["status"], "created");
    assert_eq!(created["id"], "web");
    assert_eq!(created["source"], "backend.wasm");
    assert_eq!(created["labels"], spec["labels"]);
    let digest = created["sha256"].as_str().unwrap();
    assert_eq!(
        digest.strip_prefix("sha256:").unwrap_or(digest),
        hex::encode(Sha256::digest(ECHO))
    );
    node.api(Method::PUT, path, Some(&spec), 200);
    // The slot owns its snapshot, even if a node agent replaces the staged artifact.
    fs::write(node.dir.path().join("modules/backend.wasm"), HELLO).unwrap();
    node.api(Method::PUT, path, Some(&spec), 200);
    let mut changed = spec.clone();
    changed["labels"]["app"] = json!("other");
    node.api(Method::PUT, path, Some(&changed), 409);
    let running = node.api(Method::POST, "/workloads/web/start", None, 200);
    assert_eq!(running["status"], "running");
    let pid = running["pid"].as_u64().unwrap();
    assert_eq!(
        node.api(Method::POST, "/workloads/web/start", None, 200)["pid"],
        pid
    );
    let ports = running["ports"].as_str().unwrap();
    let addr: SocketAddr = ports.strip_suffix("->8080/tcp").unwrap().parse().unwrap();
    assert!(addr.ip().is_loopback() && addr.port() > 0);
    assert_eq!(running["endpoint"]["address"], addr.to_string());
    assert_eq!(running["endpoint"]["guest_port"], 8080);
    assert_eq!(running["endpoint"]["published"], addr.to_string());
    let ps = node.ps();
    assert_eq!(ps.as_array().unwrap().len(), 1);
    assert_eq!(ps[0]["pid"], pid);
    assert_eq!(ps[0]["ports"], ports);
    echo(&node, addr);

    node.kill();
    echo(&node, addr);
    node.launch();
    let recovered = node.api(Method::GET, path, None, 200);
    assert_eq!(recovered["pid"], pid);
    assert_eq!(recovered["ports"], ports);
    assert_eq!(recovered["status"], "running");
    assert_eq!(
        node.api(Method::GET, "/workloads", None, 200)["workloads"][0]["id"],
        "web"
    );
    assert_eq!(
        node.api(Method::POST, "/workloads/web/stop", None, 200)["status"],
        "stopped"
    );
    assert_eq!(
        node.api(Method::POST, "/workloads/web/stop", None, 200)["status"],
        "stopped"
    );
    assert_closed(addr);
    assert_eq!(node.ps(), json!([]));
    let volumes = node.dir.path().join("config/volumes");
    let unrelated = volumes.join("other/_data");
    fs::create_dir_all(&unrelated).unwrap();
    fs::write(unrelated.join("keep"), b"unrelated").unwrap();
    assert_eq!(fs::read_dir(&volumes).unwrap().count(), 2);
    node.api(Method::DELETE, path, None, 200);
    node.api(Method::DELETE, path, None, 200);
    node.api(Method::GET, path, None, 404);
    assert_eq!(fs::read_dir(&volumes).unwrap().count(), 1);
    assert_eq!(fs::read(unrelated.join("keep")).unwrap(), b"unrelated");

    fs::write(node.dir.path().join("modules/backend.wasm"), ECHO).unwrap();
    node.api(Method::PUT, path, Some(&spec), 201);
    let live = node.api(Method::POST, "/workloads/web/start", None, 200);
    let addr = live["ports"]
        .as_str()
        .unwrap()
        .strip_suffix("->8080/tcp")
        .unwrap()
        .parse()
        .unwrap();
    node.api(Method::DELETE, path, None, 200);
    assert_closed(addr);
    assert_eq!(node.ps(), json!([]));
    assert_eq!(fs::read_dir(volumes).unwrap().count(), 1);
}

#[test]
fn exited_command_and_failed_start_are_terminal() {
    let mut node = Node::new();
    node.api(
        Method::PUT,
        "/workloads/job",
        Some(
            &json!({"source":"hello.wasm", "sha256":hex::encode(Sha256::digest(HELLO)),
            "environment":{"LITERAL":"${WASMD_MUST_NOT_BE_EXPANDED}"} }),
        ),
        201,
    );
    thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| node.api(Method::POST, "/workloads/job/start", None, 200));
        }
    });
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let job = node.api(Method::GET, "/workloads/job", None, 200);
        if job["status"] == "exited" {
            assert_eq!(job["exit_code"], 0);
            break;
        }
        assert!(Instant::now() < deadline, "unexpected job state: {job}");
        thread::sleep(Duration::from_millis(20));
    }
    node.kill();
    node.launch();
    assert_eq!(
        node.api(Method::POST, "/workloads/job/start", None, 200)["status"],
        "exited"
    );
    let logs = node.api(Method::GET, "/workloads/job/logs", None, 200);
    let output = node
        .cli(&["logs", "node-job/job", "--json"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let line: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(line["name"], "job");
    assert_eq!(line["message"], "Hello, world from Rust on Wasmd!");
    assert_eq!(
        logs["logs"]
            .as_str()
            .unwrap()
            .matches("Hello, world from Rust on Wasmd!")
            .count(),
        1
    );

    let busy = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut spec = web();
    spec["ports"] = json!([format!("{}:8080", busy.local_addr().unwrap())]);
    node.api(Method::PUT, "/workloads/busy", Some(&spec), 201);
    node.api(Method::POST, "/workloads/busy/start", None, 422);
    drop(busy);
    assert_eq!(
        node.api(Method::POST, "/workloads/busy/start", None, 200)["status"],
        "failed"
    );
    assert_eq!(node.ps(), json!([]));
}
