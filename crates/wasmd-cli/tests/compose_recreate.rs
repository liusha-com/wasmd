//! Reapply a detached Compose project and observe the live guest on its published port.
use std::{
    collections::BTreeMap,
    fs,
    net::{SocketAddr, TcpListener},
    process::{Command, Output},
    time::Duration,
};

// Return the guest's environment so changing only YAML exercises the launch arguments.
const ENV_SERVICE: &str = r#"(module
    (import "wasi_snapshot_preview1" "environ_sizes_get" (func $sizes (param i32 i32) (result i32)))
    (import "wasi_snapshot_preview1" "environ_get" (func $env (param i32 i32) (result i32)))
    (import "wasmd_http_v1" "respond" (func $reply (param i32 i32 i32 i32) (result i32)))
    (memory (export "memory") 1)
    (data (i32.const 0) "{\22status\22:200}")
    (func (export "wasmd_http_handle")
        i32.const 16 i32.const 20 call $sizes if unreachable end
        i32.const 32 i32.const 256 call $env if unreachable end
        i32.const 0 i32.const 14 i32.const 256 i32.const 20 i32.load call $reply drop))"#;

struct Project {
    root: tempfile::TempDir,
    address: SocketAddr,
    client: reqwest::blocking::Client,
}

impl Project {
    fn start() -> Self {
        Self::start_with(|project| project.manifest("first"))
    }

    fn start_with(setup: impl FnOnce(&Self) -> String) -> Self {
        let port = TcpListener::bind("127.0.0.1:0").unwrap();
        let project = Self {
            root: tempfile::tempdir().unwrap(),
            address: port.local_addr().unwrap(),
            client: reqwest::blocking::Client::builder()
                .no_proxy()
                .timeout(Duration::from_secs(10))
                .pool_max_idle_per_host(0)
                .build()
                .unwrap(),
        };
        fs::write(
            project.root.path().join("web.wasm"),
            wasmd_text::encode(ENV_SERVICE).unwrap(),
        )
        .unwrap();
        project.write(&setup(&project));
        drop(port);
        project.up();
        project
    }

    fn manifest(&self, revision: &str) -> String {
        self.manifest_with(&format!("environment: {{REVISION: '{revision}'}}"))
    }

    fn manifest_with(&self, environment: &str) -> String {
        format!(
            "name: reapply
services:
  web:
    source: web.wasm
    ports: ['{}:8080']
    {environment}
    volumes: ['data:/data']
volumes:
  data:
",
            self.address
        )
    }

    fn write(&self, contents: &str) {
        fs::write(self.root.path().join("wasmd.yaml"), contents).unwrap();
    }

    fn compose(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_wasmd"))
            .current_dir(self.root.path())
            .env("WASMD_CONFIG", self.root.path().join("home"))
            .env_remove("WASMD_TEST_REVISION_FILE")
            .arg("compose")
            .args(args)
            .output()
            .unwrap()
    }

    fn up(&self) {
        let output = self.compose(&["up", "-d"]);
        assert!(output.status.success(), "{output:?}");
    }

    fn running_ids(&self) -> BTreeMap<String, String> {
        let output = self.compose(&["ps", "--json"]);
        assert!(output.status.success(), "{output:?}");
        let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        let mut ids = BTreeMap::new();
        for row in report["instances"].as_array().unwrap() {
            let name = row["name"].as_str().unwrap().to_owned();
            let id = row["id"].as_str().unwrap().to_owned();
            assert!(ids.insert(name, id).is_none(), "duplicate service {row}");
        }
        ids
    }

    fn running_id(&self) -> String {
        let ids = self.running_ids();
        assert_eq!(ids.len(), 1, "{ids:?}");
        ids["web"].clone()
    }

    fn assert_revision(&self, revision: &str) {
        let response = self
            .client
            .get(format!("http://{}/", self.address))
            .send()
            .unwrap();
        assert_eq!(response.status(), 200);
        assert_eq!(response.text().unwrap(), format!("REVISION={revision}\0"));
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = self.compose(&["down"]);
    }
}

#[test]
fn published_versions_upgrade_and_roll_back_without_the_source_file() {
    let manifest = |p: &Project, version: &str| {
        p.manifest("unchanged")
            .replace("web.wasm", &format!("web:{version}"))
    };
    let project = Project::start_with(|p| {
        let root = p.root.path();
        for version in ["one", "two"] {
            let guest = format!(
                r#"(module
                (import "wasmd_http_v1" "respond" (func $reply (param i32 i32 i32 i32) (result i32)))
                (memory (export "memory") 1)
                (data (i32.const 0) "{{\22status\22:200}}")
                (data (i32.const 32) "REVISION={version}\00")
                (func (export "wasmd_http_handle")
                    i32.const 0 i32.const 14 i32.const 32 i32.const 13 call $reply drop))"#
            );
            fs::write(root.join("web.wasm"), wasmd_text::encode(&guest).unwrap()).unwrap();
            let published = Command::new(env!("CARGO_BIN_EXE_wasmd"))
                .current_dir(root)
                .env("WASMD_CONFIG", root.join("home"))
                .args(["module", "publish", &format!("web:{version}"), "web.wasm"])
                .output()
                .unwrap();
            assert!(published.status.success(), "{published:?}");
        }
        fs::remove_file(root.join("web.wasm")).unwrap();
        manifest(p, "one")
    });
    project.assert_revision("one");
    let initial = project.running_id();
    project.up();
    assert_eq!(project.running_id(), initial);

    for invalid in [
        "web:missing".into(),
        format!("web:two\n    sha256: '{}'", "0".repeat(64)),
    ] {
        project.write(&manifest(&project, "two").replace("web:two", &invalid));
        assert!(!project.compose(&["up", "-d"]).status.success());
        assert_eq!(project.running_id(), initial);
        project.assert_revision("one");
    }
    project.write(&manifest(&project, "two"));
    project.up();
    assert_ne!(project.running_id(), initial);
    project.assert_revision("two");
    project.write(&manifest(&project, "one"));
    project.up();
    project.assert_revision("one");
    project.write(&manifest(&project, "one\n    build: {}"));
    assert!(!project.compose(&["config"]).status.success());
}

#[test]
fn detached_up_replaces_a_changed_service_on_the_same_port_and_keeps_volume_data() {
    let project = Project::start();
    let id = project.running_id();
    project.assert_revision("first");
    let marker = project
        .root
        .path()
        .join("home/volumes/reapply_data/_data/marker");
    fs::write(&marker, "persistent").unwrap();

    project.write(&format!("# comment only\n{}", project.manifest("first")));
    project.up();
    assert_eq!(project.running_id(), id);
    project.write(&project.manifest("second"));
    project.up();
    project.assert_revision("second");
    assert_eq!(fs::read_to_string(marker).unwrap(), "persistent");
    let replacement = project.running_id();
    assert_ne!(replacement, id);

    project.up();
    assert_eq!(project.running_id(), replacement);
}

#[test]
fn detached_up_keeps_an_unchanged_peer_running() {
    let manifest = |project: &Project, revision: &str| {
        project.manifest(revision).replace(
            "services:\n",
            "services:\n  peer:\n    source: web.wasm\n    ports: ['127.0.0.1:0:8080']\n",
        )
    };
    let project = Project::start_with(|project| manifest(project, "first"));
    let before = project.running_ids();
    project.write(&manifest(&project, "second"));
    let updated = project.compose(&["up", "-d", "--json"]);
    assert!(updated.status.success(), "{updated:?}");
    assert!(updated.stderr.is_empty(), "{updated:?}");
    let report: serde_json::Value = serde_json::from_slice(&updated.stdout).unwrap();
    assert_eq!(report["result"], "updated");
    project.assert_revision("second");
    let after = project.running_ids();
    assert_ne!(before["web"], after["web"]);
    assert_eq!(before["peer"], after["peer"]);
    let ids = serde_json::json!([after["peer"], after["web"]]);
    assert_eq!(report["instances"], ids);
    let down = project.compose(&["down", "--json"]);
    assert!(down.status.success(), "{down:?}");
    let stopped: serde_json::Value = serde_json::from_slice(&down.stdout).unwrap();
    assert_eq!(stopped["instances"], ids);
    assert!(project.running_ids().is_empty());
}

#[test]
fn detached_up_rereads_dotenv_and_service_env_files_without_yaml_changes() {
    let project = Project::start_with(|project| {
        let root = project.root.path();
        fs::write(root.join(".env"), "WASMD_TEST_REVISION_FILE=first.env").unwrap();
        fs::write(root.join("first.env"), "REVISION=first").unwrap();
        fs::write(root.join("second.env"), "REVISION=second").unwrap();
        project.manifest_with("env_file: '${WASMD_TEST_REVISION_FILE}'")
    });
    project.assert_revision("first");
    let root = project.root.path();
    fs::write(root.join(".env"), "WASMD_TEST_REVISION_FILE=second.env").unwrap();
    project.up();
    project.assert_revision("second");
    fs::write(root.join("second.env"), "REVISION=third").unwrap();
    project.up();
    project.assert_revision("third");
}

#[test]
fn occupied_replacement_port_keeps_the_previous_service_available() {
    let project = Project::start();
    let occupied = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = occupied.local_addr().unwrap();
    project.write(
        &project
            .manifest("second")
            .replace(&project.address.to_string(), &address.to_string()),
    );
    let output = project.compose(&["up", "-d"]);
    assert!(!output.status.success(), "{output:?}");
    project.assert_revision("first");
}

#[test]
fn invalid_manifest_or_missing_artifact_leaves_the_previous_service_running() {
    let project = Project::start();
    let id = project.running_id();
    for invalid in [
        "services: [".to_owned(),
        project
            .manifest("second")
            .replace("web.wasm", "missing.wasm"),
    ] {
        project.write(&invalid);
        let output = project.compose(&["up", "-d"]);
        assert!(!output.status.success(), "{output:?}");
        project.assert_revision("first");
        assert_eq!(project.running_id(), id);
    }
}
