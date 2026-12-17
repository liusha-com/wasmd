//! Public Compose entry points, configuration validation and log streaming.
use std::{
    fs,
    path::Path,
    process::{Command, Output},
    thread,
    time::{Duration, Instant},
};

fn compose(dir: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_wasmd"));
    command
        .current_dir(dir)
        .env("WASMD_CONFIG", dir.join("home"))
        .arg("compose")
        .args(args);
    command
}

fn success(output: &Output) -> String {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout.clone()).unwrap()
}

#[test]
fn config_validates_the_graph_without_downloading_or_starting_services() {
    let project = tempfile::tempdir().unwrap();
    let dir = project.path();
    fs::write(dir.join(".env"), "WASMD_DEMO_PORT=8200\n").unwrap();
    fs::write(dir.join("service.env"), "TOKEN=keep-private\n").unwrap();
    fs::write(
        dir.join("demo.yaml"),
        r"
name: shop
services:
  front:
    source: https://github.com/acme/project/releases/download/v1/front.wasm
    ports: ['127.0.0.1:${WASMD_DEMO_PORT}:8080']
    lifecycle: persistent
    on_failure: isolate
    cpus: 1.5
    mem_limit: '${WASMD_TEST_MEMORY:-512m}'
    timeout_ms: 1000
    environment: ['URL=http://payments:8081']
    env_file: service.env
    allow_tcp: ['localhost:${WASMD_DEMO_PORT}', '[::1]:9000']
    allow_tls: ['db.example.org:27017']
    allow_dns: ['${WASMD_TEST_SEED:-cluster.example.org}']
    tls_ca: 'certs/db root.pem'
    networks: [edge, data]
    depends_on: [api]
  api:
    source: ./private/api.wasm
    expose: [8081]
    volumes: ['db:/data']
    networks:
      data:
        aliases: [payments]
volumes:
  db:
networks:
  edge:
  data:
    internal: true
",
    )
    .unwrap();
    let config = success(
        &compose(dir, &["-f", "demo.yaml", "config", "--json"])
            .output()
            .unwrap(),
    );
    assert!(!config.contains("keep-private"));
    let config: serde_json::Value = serde_json::from_str(&config).unwrap();
    let services = &config["config"]["services"];
    assert_eq!(services["api"]["volumes"][0], "shop_db:/data");
    assert_eq!(services["front"]["ports"][0], "127.0.0.1:8200:8080");
    assert_eq!(services["front"]["lifecycle"], "persistent");
    assert_eq!(services["front"]["on_failure"], "isolate");
    assert_eq!(services["front"]["cpus"], "1.5");
    assert_eq!(services["front"]["mem_limit"], "512m");
    assert_eq!(services["front"]["timeout_ms"], "1000");
    for field in [
        "cpus",
        "mem_limit",
        "timeout_ms",
        "workers",
        "queue_capacity",
        "fuel",
    ] {
        assert!(services["api"].get(field).is_none(), "{field}");
    }
    assert_eq!(
        services["front"]["allow_tcp"],
        serde_json::json!(["localhost:8200", "[::1]:9000"])
    );
    assert_eq!(services["front"]["allow_tls"][0], "db.example.org:27017");
    assert_eq!(services["front"]["allow_dns"][0], "cluster.example.org");
    assert_eq!(services["front"]["tls_ca"], "certs/db root.pem");
    for field in ["allow_tcp", "allow_tls", "allow_dns", "tls_ca"] {
        assert!(services["api"].get(field).is_none());
    }
    assert_eq!(
        services["api"]["networks"]["data"]["aliases"][0],
        "payments"
    );
    let names = success(
        &compose(dir, &["-f", "demo.yaml", "config", "--services"])
            .output()
            .unwrap(),
    );
    assert_eq!(names.lines().collect::<Vec<_>>(), ["api", "front"]);
    assert!(!dir.join("home").exists());
}

#[test]
fn invalid_dependencies_or_networks_fail_before_launch() {
    let project = tempfile::tempdir().unwrap();
    let dir = project.path();
    for (yaml, error) in [
        (
            "a: {source: a.wasm, depends_on: [b]}\n  b: {source: b.wasm, depends_on: [a]}",
            "cycle",
        ),
        ("a: {source: a.wasm, depends_on: [b]}", "undefined service"),
        (
            "a: {source: a.wasm, networks: [absent]}",
            "undefined network",
        ),
        (
            "a: {source: a.wasm, network_mode: none, ports: ['8000:80']}",
            "network_mode",
        ),
        (
            "a: {source: a.wasm, networks: [private], allow_http: [localhost]}",
            "internal",
        ),
        (
            "a: {source: a.wasm, network_mode: none, allow_tcp: ['db:27017']}",
            "network_mode",
        ),
        (
            "a: {source: a.wasm, networks: [private], allow_tls: ['db:27017']}",
            "internal",
        ),
        (
            "a: {source: a.wasm, networks: [private], allow_dns: [db]}",
            "internal",
        ),
        ("a: {source: a.wasm, tls_ca: root.pem}", "allow_tls"),
        ("a: {source: a.wasm, lifecycle: keep}", "--lifecycle"),
        ("a: {source: a.wasm, on_failure: restart}", "on_failure"),
        ("a: {source: a.wasm, workers: 2}", "unknown field `workers`"),
        ("a: {source: a.wasm, fuel: 900}", "unknown field `fuel`"),
        ("a: {source: a.wasm, timeout_ms: 0}", "timeout_ms"),
        ("a: {source: a.wasm, timeout_ms: 1.5}", "timeout_ms"),
        ("a: {source: a.wasm, cpus: 0}", "cpus"),
        ("a: {source: a.wasm, cpus: 1.1234}", "cpus"),
        ("a: {source: a.wasm, mem_limit: -1}", "mem_limit"),
        ("a: {source: a.wasm, mem_limit: 512meg}", "mem_limit"),
        (
            "a: {source: a.wasm, queue_capacity: 16}",
            "unknown field `queue_capacity`",
        ),
        (
            "a: {source: a.wasm, allow_tls: ['db:27017'], tls_ca: ''}",
            "tls_ca",
        ),
        ("a: {source: a.wasm, allow_tcp: ['db:0']}", "HOST:PORT"),
        ("a: {source: a.wasm, allow_tls: ['*:443']}", "HOST:PORT"),
        ("a: {source: a.wasm, allow_dns: ['bad..name']}", "DNS name"),
        (
            "a: {source: a.wasm, expose: [80], ports: ['8000:81']}",
            "guest port",
        ),
        (
            "a: {source: a.wasm, networks: {private: {aliases: [b]}}}\n  b: {source: b.wasm, networks: [private]}",
            "ambiguous",
        ),
    ] {
        fs::write(
            dir.join("wasmd.yaml"),
            format!("networks:\n  private: {{internal: true}}\nservices:\n  {yaml}\n"),
        )
        .unwrap();
        let output = compose(dir, &["config"]).output().unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            !output.status.success() && stderr.contains(error),
            "{yaml}: {stderr}"
        );
    }
}

struct Stop<'a>(&'a Path);
impl Drop for Stop<'_> {
    fn drop(&mut self) {
        let _ = compose(self.0, &["down"]).output();
    }
}

#[test]
fn compose_foreground_and_detached_logs_use_the_same_project() {
    let project = tempfile::tempdir().unwrap();
    let dir = project.path();
    let manifest = dir.join("wasmd.yaml");
    fs::write(
        dir.join("hello.wasm"),
        include_bytes!("../../../examples/hello.wasm"),
    )
    .unwrap();
    fs::write(
        &manifest,
        "services:\n  task:\n    source: hello.wasm\n    allow_http: [example.com:443]\n",
    )
    .unwrap();
    let message = "task | Hello, world from Rust on Wasmd!";
    for args in [&[][..], &["up"][..]] {
        let output = compose(dir, args).output().unwrap();
        let text = success(&output);
        assert!(text.contains(message), "{text}");
        let id = success(&compose(dir, &["ps", "-aq"]).output().unwrap());
        assert_eq!(id.trim().len(), 12);
        assert!(
            String::from_utf8_lossy(&output.stderr)
                .contains(&format!("task | instance {}", id.trim()))
        );
    }
    let lines = success(
        &compose(dir, &["logs", "--tail", "1", "task"])
            .output()
            .unwrap(),
    );
    assert_eq!(lines.trim(), message);
    fs::write(&manifest, "services:\n  task:\n    source: hello.wasm\n  server:\n    source: hello.wasm\n    expose: [9000]\n").unwrap();
    let _stop = Stop(dir);
    let up = success(&compose(dir, &["up", "-d", "--json"]).output().unwrap());
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&up).unwrap()["detached"],
        true
    );
    let capture = dir.join("log.out");
    let mut follower = compose(dir, &["logs", "-f", "server", "--json"])
        .stdout(fs::File::create(&capture).unwrap())
        .spawn()
        .unwrap();
    let start = Instant::now();
    while !fs::read_to_string(&capture)
        .unwrap()
        .contains("Wasmd serving")
    {
        assert!(
            start.elapsed() < Duration::from_secs(12),
            "logs -f did not stream"
        );
        thread::sleep(Duration::from_millis(50));
    }
    assert!(follower.try_wait().unwrap().is_none());
    let output = fs::read_to_string(capture).unwrap();
    assert!(!output.contains("Hello, world"));
    let first: serde_json::Value = serde_json::from_str(output.lines().next().unwrap()).unwrap();
    assert_eq!(first["service"], "server");
    success(&compose(dir, &["down"]).output().unwrap());
    let deadline = Instant::now() + Duration::from_secs(10);
    while follower.try_wait().unwrap().is_none() {
        if Instant::now() > deadline {
            let _ = follower.kill();
            panic!("logs -f remained attached after down");
        }
        thread::sleep(Duration::from_millis(50));
    }
    assert!(follower.wait().unwrap().success());
    assert!(
        !compose(dir, &["logs", "unknown"])
            .output()
            .unwrap()
            .status
            .success()
    );
}
