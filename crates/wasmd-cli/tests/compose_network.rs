//! Send real HTTP requests through a WASI 0.3.3 relay on two Compose networks.

use std::{
    collections::BTreeMap,
    fs,
    process::{Command, Output},
    time::Duration,
};

const GATEWAY: &[u8] = include_bytes!("../../../examples/compose/gateway.wasm");
const ECHO: &[u8] = include_bytes!("../../../examples/compose/echo.wasm");
const DEMO: &str = include_str!("../../../examples/compose/wasmd.yaml");

#[test]
fn example_modules_match_their_sources() {
    for (source, bytes) in [
        (
            include_str!("../../../examples/compose/gateway.wat"),
            GATEWAY,
        ),
        (include_str!("../../../examples/compose/echo.wat"), ECHO),
    ] {
        assert_eq!(wasmd_text::encode(source).unwrap(), bytes);
    }
}

struct Project(tempfile::TempDir);

impl Project {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("gateway.wasm"), GATEWAY).unwrap();
        fs::write(dir.path().join("echo.wasm"), ECHO).unwrap();
        Self(dir)
    }

    fn compose(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_wasmd"))
            .current_dir(self.0.path())
            .env("WASMD_CONFIG", self.0.path().join("home"))
            .env("GATEWAY_PORT", "0")
            .arg("compose")
            .args(args)
            .output()
            .unwrap()
    }

    fn up(&self, yaml: &str) {
        fs::write(self.0.path().join("wasmd.yaml"), yaml).unwrap();
        let up = self.compose(&["up", "-d"]);
        assert!(up.status.success(), "{up:?}");
    }

    fn services(&self) -> BTreeMap<String, serde_json::Value> {
        let output = self.compose(&["ps", "--json"]);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let status: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        let mut services = BTreeMap::new();
        for row in status["instances"].as_array().unwrap() {
            let name = row["name"].as_str().unwrap().to_owned();
            assert!(services.insert(name, row.clone()).is_none(), "{row}");
        }
        assert_eq!(services["backend"]["ports"], "8137/tcp (internal)");
        services
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = self.compose(&["down"]);
    }
}

fn endpoint(service: &serde_json::Value) -> String {
    let mapping = service["ports"].as_str().expect("service port mapping");
    let address = mapping.strip_suffix("->8080/tcp").unwrap();
    format!("http://{address}")
}

fn client() -> reqwest::blocking::Client {
    reqwest::blocking::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap()
}

fn assert_echo(client: &reqwest::blocking::Client, origin: &str, message: &'static str) {
    let response = client
        .post(format!("{origin}/echo"))
        .body(message)
        .send()
        .unwrap();
    let status = response.status();
    let body = response.text().unwrap();
    assert_eq!(status, 200, "{body}");
    assert_eq!(body, message);
}

#[test]
fn gateway_follows_the_recreated_backend_without_restarting() {
    let project = Project::new();
    project.up(DEMO);
    let before = project.services();
    let origin = endpoint(&before["gateway"]);
    let client = client();
    assert_echo(&client, &origin, "before replacement");

    let updated = DEMO.replace(
        "    expose: [8137]",
        "    expose: [8137]\n    environment: {REVISION: second}",
    );
    project.up(&updated);
    let after = project.services();
    assert_ne!(before["backend"]["id"], after["backend"]["id"]);
    assert_eq!(before["gateway"]["id"], after["gateway"]["id"]);
    assert_eq!(origin, endpoint(&after["gateway"]));
    assert_echo(&client, &origin, "after replacement");
}

#[test]
fn browsers_can_open_the_page_and_echo_through_the_private_network() {
    let project = Project::new();
    let dir = project.0.path();
    let wrong_port = include_str!("../../../examples/compose/gateway.wat")
        .replace("catalog:8137", "catalog:8138");
    fs::write(
        dir.join("wrong-port.wasm"),
        wasmd_text::encode(&wrong_port).unwrap(),
    )
    .unwrap();
    let test_peers = r"  stranger:
    source: ./gateway.wasm
    ports: ['127.0.0.1:0:8080']
    networks: [isolated]
  wrong-port:
    source: ./wrong-port.wasm
    ports: ['127.0.0.1:0:8080']
    networks: [shared]
";
    let yaml = DEMO
        .replace("\nvolumes:", &format!("\n{test_peers}volumes:"))
        .replace("\nnetworks:", "\nnetworks:\n  isolated: {internal: true}");
    project.up(&yaml);
    let services = project.services();
    let client = client();
    let origin = endpoint(&services["gateway"]).replace("127.0.0.1", "localhost");
    let home = client.get(format!("{origin}/")).send().unwrap();
    assert_eq!(home.status(), 200);
    assert_eq!(home.headers()["content-type"], "text/html; charset=utf-8");
    let page = home.text().unwrap();
    assert!(page.contains("<h1>Wasmd Echo</h1>") && page.contains("fetch('/echo'"));
    let usage = client.get(format!("{origin}/echo")).send().unwrap();
    assert_eq!(usage.status(), 405);
    assert_eq!(usage.headers()["allow"], "POST");
    assert_eq!(
        client
            .get(format!("{origin}/missing"))
            .send()
            .unwrap()
            .status(),
        404
    );

    assert_echo(&client, &origin, "echo from an exposed Wasm service");
    let bytes = [0, 0xff, b'Z'];
    let spoofed = client
        .post(format!("{origin}/echo?test=binary"))
        .header("host", "elsewhere.invalid")
        .body(bytes.to_vec())
        .send()
        .unwrap();
    assert_eq!(spoofed.status(), 200);
    assert_eq!(spoofed.bytes().unwrap().as_ref(), &bytes);

    for service in ["stranger", "wrong-port"] {
        let denied = client
            .post(format!("{}/echo", endpoint(&services[service])))
            .body("denied")
            .send()
            .unwrap();
        assert_eq!(denied.status(), 500);
        let body = denied.text().unwrap();
        assert!(body.contains("HTTP-request-denied"), "{body}");
    }
    let logs = project.compose(&["logs", "backend", "--tail", "1"]);
    assert_eq!(
        String::from_utf8_lossy(&logs.stdout).trim(),
        "backend | echoed request"
    );
    assert!(project.compose(&["down"]).status.success());
    let history = dir.join("home/volumes/echo-demo_history/_data/requests.log");
    assert_eq!(
        fs::read_to_string(history).unwrap(),
        "echoed request\nechoed request\n"
    );
}
