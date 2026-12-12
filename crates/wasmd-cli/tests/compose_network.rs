//! Send real HTTP requests through a WASI 0.3.3 relay on two Compose networks.

use std::{
    fs,
    process::{Command, Output},
    time::Duration,
};

const GATEWAY: &[u8] = include_bytes!("../../../examples/compose/gateway.wasm");
const ECHO: &[u8] = include_bytes!("../../../examples/compose/echo.wasm");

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

    fn endpoint(&self, name: &str) -> String {
        let output = self.compose(&["ps", "--json"]);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let status: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        let rows = status["instances"].as_array().unwrap();
        let ports = |service: &str| {
            let row = rows
                .iter()
                .find(|row| row["name"] == service)
                .expect("running service");
            row["ports"].as_str().expect("service port mapping")
        };
        assert_eq!(ports("backend"), "8137/tcp (internal)");
        let mapping = ports(name);
        let address = mapping.strip_suffix("->8080/tcp").unwrap();
        format!("http://{address}")
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = self.compose(&["down"]);
    }
}

#[test]
fn browsers_can_open_the_page_and_echo_through_the_private_network() {
    let project = Project(tempfile::tempdir().unwrap());
    let dir = project.0.path();
    fs::write(dir.join("gateway.wasm"), GATEWAY).unwrap();
    fs::write(dir.join("echo.wasm"), ECHO).unwrap();
    let wrong_port = include_str!("../../../examples/compose/gateway.wat")
        .replace("catalog:8137", "catalog:8138");
    fs::write(
        dir.join("wrong-port.wasm"),
        wasmd_text::encode(&wrong_port).unwrap(),
    )
    .unwrap();
    let demo = include_str!("../../../examples/compose/wasmd.yaml");
    let test_peers = r"  stranger:
    source: ./gateway.wasm
    ports: ['127.0.0.1:0:8080']
    networks: [isolated]
  wrong-port:
    source: ./wrong-port.wasm
    ports: ['127.0.0.1:0:8080']
    networks: [shared]
";
    let yaml = demo
        .replace("\nvolumes:", &format!("\n{test_peers}volumes:"))
        .replace("\nnetworks:", "\nnetworks:\n  isolated: {internal: true}");
    fs::write(dir.join("wasmd.yaml"), yaml).unwrap();
    let up = project.compose(&["up", "-d"]);
    assert!(
        up.status.success(),
        "{}",
        String::from_utf8_lossy(&up.stderr)
    );
    let client = reqwest::blocking::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap();
    let origin = project
        .endpoint("gateway")
        .replace("127.0.0.1", "localhost");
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

    let response = client
        .post(format!("{origin}/echo"))
        .body("echo from an exposed Wasm service")
        .send()
        .unwrap();
    let status = response.status();
    let body = response.text().unwrap();
    assert_eq!(status, 200, "{body}");
    assert_eq!(body, "echo from an exposed Wasm service");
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
            .post(format!("{}/echo", project.endpoint(service)))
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
