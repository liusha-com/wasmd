//! README discovery and transport coverage for package overviews.
use std::{fs, path::PathBuf, process::Command, time::Duration};

struct Fixture(PathBuf);
impl Fixture {
    fn new(name: &str) -> Self {
        let root =
            std::env::temp_dir().join(format!("wasmd-overview-{name}-{}", std::process::id()));
        fs::create_dir_all(root.join("repo/artifacts")).unwrap();
        fs::create_dir_all(root.join("cwd")).unwrap();
        // Git worktrees have a .git file, rather than a directory.
        fs::write(root.join("repo/.git"), "gitdir: somewhere").unwrap();
        fs::write(root.join("repo/artifacts/app.wasm"), b"\0asm\x01\0\0\0").unwrap();
        fs::write(root.join("cwd/README.md"), "Wrong working directory").unwrap();
        Self(root)
    }
    fn command(&self, registry: &str) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_wasmd"));
        cmd.current_dir(self.0.join("cwd"))
            .env("WASMD_CONFIG", self.0.join("config"))
            .env("WASMD_REGISTRY_TOKEN", "test-overview-token")
            .args([
                "push",
                "../repo/artifacts/app.wasm",
                "test/app:1.0.0",
                "--registry",
                registry,
            ]);
        cmd
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        if self.0.parent() == Some(std::env::temp_dir().as_path()) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
}

#[test]
fn push_sends_repository_readme_and_respects_overrides_and_absence() {
    let fixture = Fixture::new("transport");
    fs::write(
        fixture.0.join("repo/readme.md"),
        "# Repository\n\n\u{4e2d}\u{6587} **Wasm**.",
    )
    .unwrap();
    fs::write(
        fixture.0.join("repo/artifacts/README.md"),
        "Artifact folder, not repository",
    )
    .unwrap();
    fs::write(fixture.0.join("cwd/custom.md"), "# Custom").unwrap();
    for (args, expected) in [
        (vec![], Some("# Repository\n\n\u{4e2d}\u{6587} **Wasm**.")),
        (vec!["--readme", "custom.md"], Some("# Custom")),
        (vec!["--no-readme"], None),
        (vec![], None),
    ] {
        if expected.is_none() && args.is_empty() {
            fs::remove_file(fixture.0.join("repo/readme.md")).unwrap();
        }
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let url = format!("http://{}", server.server_addr());
        let worker = std::thread::spawn(move || {
            let mut blob = server
                .recv_timeout(Duration::from_secs(15))
                .unwrap()
                .unwrap();
            assert_eq!(blob.method().as_str(), "PUT");
            let mut bytes = Vec::new();
            blob.as_reader().read_to_end(&mut bytes).unwrap();
            assert_eq!(bytes, b"\0asm\x01\0\0\0");
            blob.respond(tiny_http::Response::from_string("{}"))
                .unwrap();
            let mut publication = server
                .recv_timeout(Duration::from_secs(15))
                .unwrap()
                .unwrap();
            assert_eq!(publication.url(), "/v1/packages/test/app/versions");
            let manifest: serde_json::Value =
                serde_json::from_reader(publication.as_reader()).unwrap();
            assert_eq!(
                manifest.get("overview").and_then(serde_json::Value::as_str),
                expected
            );
            publication
                .respond(tiny_http::Response::from_string("{\"record\":{}}"))
                .unwrap();
        });
        let output = fixture.command(&url).args(args).output().unwrap();
        worker.join().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[test]
fn invalid_readmes_fail_before_any_upload() {
    let fixture = Fixture::new("invalid");
    let path = fixture.0.join("repo/README.md");
    for bytes in [vec![b'x'; 65537], vec![0xff, 0xfe]] {
        fs::write(&path, bytes).unwrap();
        let output = fixture.command("http://127.0.0.1:1").output().unwrap();
        assert!(!output.status.success());
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(
            error.contains("64 KiB") || error.contains("UTF-8"),
            "{error}"
        );
    }
    for args in [
        vec!["--readme", "missing.md"],
        vec!["--readme", "x", "--no-readme"],
    ] {
        let output = fixture
            .command("http://127.0.0.1:1")
            .args(args)
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert!(!String::from_utf8_lossy(&output.stderr).contains("connection"));
    }
}

#[test]
fn standalone_wasm_uses_adjacent_readme() {
    let fixture = Fixture::new("standalone");
    fs::remove_file(fixture.0.join("repo/.git")).unwrap();
    // Invalid text proves the adjacent file was found before any request was made.
    fs::write(fixture.0.join("repo/artifacts/README.md"), [0xff]).unwrap();
    let output = fixture.command("http://127.0.0.1:1").output().unwrap();
    assert!(String::from_utf8_lossy(&output.stderr).contains("UTF-8"));
}
