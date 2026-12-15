//! Check volume ownership through the public Compose commands and actual on-disk data.
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Child, Command, Output, Stdio},
    thread,
    time::{Duration, Instant},
};

struct Fixture(tempfile::TempDir);

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let guest =
            wasmd_text::encode(include_str!("../../../benchmarks/governance/http.wat")).unwrap();
        fs::write(root.path().join("web.wasm"), guest).unwrap();
        Self(root)
    }

    fn command(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_wasmd"));
        command
            .current_dir(self.0.path())
            .env("WASMD_CONFIG", self.0.path().join("home"));
        command
    }

    fn volume(&self, name: &str) -> PathBuf {
        self.0.path().join("home/volumes").join(name)
    }

    fn create_volume(&self, name: &str) -> PathBuf {
        success(
            self.command()
                .args(["volume", "create", name])
                .output()
                .unwrap(),
        );
        let data = self.volume(name).join("_data");
        fs::write(data.join("keep"), name).unwrap();
        data
    }
}

struct Project<'a> {
    fixture: &'a Fixture,
    file: &'static str,
}

impl Project<'_> {
    fn configure(&self, name: &str, declarations: &str, mounts: &str) {
        let manifest = format!(
            "name: {name}\nvolumes:\n{declarations}\nservices:\n  web:\n    source: ./web.wasm\n    ports: ['127.0.0.1:0:8080']\n    volumes: {mounts}\n"
        );
        fs::write(self.fixture.0.path().join(self.file), manifest).unwrap();
    }

    fn compose(&self, arguments: &[&str]) -> Output {
        self.fixture
            .command()
            .args(["compose", "-f", self.file])
            .args(arguments)
            .output()
            .unwrap()
    }

    fn cleanup_report(&self) -> serde_json::Value {
        let stdout = success(self.compose(&["down", "--remove", "--json"]));
        serde_json::from_slice(&stdout).unwrap()
    }
}

impl Drop for Project<'_> {
    fn drop(&mut self) {
        let _ = self.compose(&["down"]);
    }
}

fn success(result: Output) -> Vec<u8> {
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    result.stdout
}

fn assert_removed(path: &Path) {
    let error = fs::symlink_metadata(path).unwrap_err();
    assert_eq!(
        error.kind(),
        std::io::ErrorKind::NotFound,
        "{}",
        path.display()
    );
}

#[test]
fn plain_down_preserves_named_and_automatic_volumes_until_explicit_removal() {
    let fixture = Fixture::new();
    let project = Project {
        fixture: &fixture,
        file: "app.yaml",
    };
    project.configure("app", "  store: {}", "['store:/store']");
    success(project.compose(&["up", "-d"]));

    let named = fixture.volume("app_store");
    let managed: Vec<_> = fs::read_dir(named.parent().unwrap())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.join("_data").is_dir())
        .collect();
    assert!(managed.contains(&named));
    assert_eq!(
        managed.len(),
        2,
        "expected store and the service's automatic /data mount: {managed:?}"
    );
    for volume in &managed {
        fs::write(volume.join("_data/keep"), b"persist").unwrap();
    }
    success(project.compose(&["down"]));
    for volume in &managed {
        assert_eq!(fs::read(volume.join("_data/keep")).unwrap(), b"persist");
    }
    for _ in 0..2 {
        success(project.compose(&["down", "--remove"]));
        for volume in &managed {
            assert_removed(volume);
        }
    }
}

#[test]
fn cleanup_uses_the_last_deployment_and_preserves_user_managed_storage() {
    let fixture = Fixture::new();
    let project = Project {
        fixture: &fixture,
        file: "app.yaml",
    };
    let external = fixture.create_volume("external-data");
    let preexisting = fixture.create_volume("app_existing");
    let bind = fixture.0.path().join("bound storage");
    fs::create_dir(&bind).unwrap();
    fs::write(bind.join("keep"), b"bind").unwrap();
    project.configure("app",
        "  old: {}\n  ext: {external: true, name: external-data}\n  existing: {}",
        "['old:/data', 'ext:/external', 'existing:/existing', 'global:/global', './bound storage:/bound']",
    );
    success(project.compose(&["up", "-d"]));
    let old = fixture.volume("app_old");
    fs::write(old.join("_data/keep"), b"old").unwrap();
    let global = fixture.volume("global").join("_data/keep");
    fs::write(&global, b"global").unwrap();

    let replacement = fixture.create_volume("app_replacement");
    project.configure("app", "  replacement: {}", "['replacement:/data']");
    success(project.compose(&["down", "--remove"]));
    assert_removed(&old);
    assert_eq!(fs::read(external.join("keep")).unwrap(), b"external-data");
    assert_eq!(fs::read(preexisting.join("keep")).unwrap(), b"app_existing");
    assert_eq!(fs::read(&global).unwrap(), b"global");
    assert_eq!(fs::read(bind.join("keep")).unwrap(), b"bind");
    assert_eq!(
        fs::read(replacement.join("keep")).unwrap(),
        b"app_replacement"
    );
}

#[test]
fn owner_can_remove_a_custom_named_volume_after_the_other_project_releases_it() {
    let fixture = Fixture::new();
    let owner = Project {
        fixture: &fixture,
        file: "owner.yaml",
    };
    let borrower = Project {
        fixture: &fixture,
        file: "borrower.yaml",
    };
    owner.configure("owner", "  db: {name: shared-db}", "['db:/data']");
    borrower.configure("borrower", "  cache: {name: shared-db}", "['cache:/data']");
    success(owner.compose(&["up", "-d"]));
    let shared = fixture.volume("shared-db");
    fs::write(shared.join("_data/keep"), b"database").unwrap();
    success(borrower.compose(&["up", "-d"]));

    success(owner.compose(&["down", "--remove"]));
    assert_eq!(fs::read(shared.join("_data/keep")).unwrap(), b"database");
    let status = borrower.compose(&["ps"]);
    assert!(String::from_utf8_lossy(&status.stdout).contains("running"));
    success(status);
    success(borrower.compose(&["down", "--remove"]));
    assert_eq!(fs::read(shared.join("_data/keep")).unwrap(), b"database");
    success(owner.compose(&["down", "--remove"]));
    assert_removed(&shared);
}

#[test]
fn a_renamed_volume_or_replacement_directory_is_never_adopted() {
    let fixture = Fixture::new();
    let project = Project {
        fixture: &fixture,
        file: "app.yaml",
    };
    project.configure("app", "  db: {}", "['db:/data']");
    success(project.compose(&["up", "-d"]));
    success(project.compose(&["down"]));
    let original = fixture.volume("app_db");
    let backup = fixture.volume("backup");
    fs::write(original.join("_data/history"), b"previous").unwrap();
    fs::rename(&original, &backup).unwrap();
    let replacement = fixture.create_volume("app_db");

    success(project.compose(&["up", "-d"]));
    let report = project.cleanup_report();
    assert_eq!(report["removed_volumes"], serde_json::json!([]));
    assert_eq!(fs::read(backup.join("_data/history")).unwrap(), b"previous");
    assert_eq!(fs::read(replacement.join("keep")).unwrap(), b"app_db");
}

#[test]
fn changing_a_managed_mount_to_external_releases_ownership() {
    let fixture = Fixture::new();
    let project = Project {
        fixture: &fixture,
        file: "app.yaml",
    };
    project.configure("app", "  db: {}", "['db:/data']");
    success(project.compose(&["up", "-d"]));
    success(project.compose(&["down"]));
    let keep = fixture.volume("app_db").join("_data/keep");
    fs::write(&keep, b"database").unwrap();
    project.configure(
        "app",
        "  db: {name: app_db, external: true}",
        "['db:/data']",
    );
    success(project.compose(&["up", "-d"]));
    success(project.compose(&["down", "--remove"]));
    assert_eq!(fs::read(keep).unwrap(), b"database");
}

#[test]
fn active_bind_protects_named_volumes_created_after_the_service_started() {
    for (bind, covers_all) in [
        ("./home:/data", true),
        ("./home/volumes:/data", true),
        ("./home/volumes/later/_data/files:/data", false),
    ] {
        let fixture = Fixture::new();
        let project = Project {
            fixture: &fixture,
            file: "reader.yaml",
        };
        project.configure("reader", "  declared: {}", &format!("['{bind}']"));
        assert!(!fixture.0.path().join("home/volumes").exists());
        success(project.compose(&["up", "-d"]));
        let data = fixture.create_volume("later");
        let other = fixture.create_volume("other");
        let prune = fixture
            .command()
            .args(["volume", "prune", "--all", "--force", "--json"])
            .output()
            .unwrap();
        let report: serde_json::Value = serde_json::from_slice(&success(prune)).unwrap();
        if covers_all {
            assert_eq!(
                report["in_use_volumes"],
                serde_json::json!(["later", "other"]),
                "{bind}"
            );
            assert_eq!(report["removed_volumes"], serde_json::json!([]));
            assert_eq!(fs::read(other.join("keep")).unwrap(), b"other");
        } else {
            assert_eq!(
                report["in_use_volumes"],
                serde_json::json!(["later"]),
                "{bind}"
            );
            assert_eq!(report["removed_volumes"], serde_json::json!(["other"]));
            assert_removed(&other);
        }
        assert_eq!(fs::read(data.join("keep")).unwrap(), b"later");

        success(project.compose(&["down"]));
        success(
            fixture
                .command()
                .args(["volume", "rm", "later"])
                .output()
                .unwrap(),
        );
        assert_removed(&data);
    }
}

#[test]
fn invalid_remove_options_cannot_stop_a_service_or_delete_data() {
    let fixture = Fixture::new();
    let project = Project {
        fixture: &fixture,
        file: "app.yaml",
    };
    project.configure("app", "  db: {}", "['db:/data']");
    let started = success(project.compose(&["up", "-d"]));
    for args in [
        &["down", "--remove", "--remove"][..],
        &["down", "-d", "--remove"],
        &["up", "--remove"],
        &["config", "--remove"],
        &["ps", "--remove"],
    ] {
        let output = project.compose(args);
        assert_eq!(
            output.status.code(),
            Some(2),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let status = success(project.compose(&["ps"]));
    assert!(String::from_utf8_lossy(&status).contains("running"));
    let down = project.compose(&["down", "--remove"]);
    assert!(String::from_utf8_lossy(&down.stderr).contains("Removed volume app_db"));
    assert_eq!(success(down), started);
    assert_removed(&fixture.volume("app_db"));
}

#[cfg(unix)]
#[test]
fn replacement_symlinks_never_expose_their_targets_to_cleanup() {
    let fixture = Fixture::new();
    let project = Project {
        fixture: &fixture,
        file: "app.yaml",
    };
    project.configure("app", "  db: {}", "['db:/data']");
    success(project.compose(&["up", "-d"]));
    success(project.compose(&["down"]));
    let data = fixture.volume("app_db").join("_data");
    let target = fixture.0.path().join("outside");
    fs::rename(&data, &target).unwrap();
    fs::write(target.join("keep"), b"host").unwrap();
    std::os::unix::fs::symlink(&target, &data).unwrap();

    let report = project.cleanup_report();
    assert_eq!(report["removed_volumes"], serde_json::json!([]));
    assert!(data.is_symlink());
    assert_eq!(fs::read(target.join("keep")).unwrap(), b"host");
}

struct Standalone(Child);

impl Drop for Standalone {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn deleted_manifest_can_release_an_owned_volume_after_a_standalone_run_exits() {
    let fixture = Fixture::new();
    let project = Project {
        fixture: &fixture,
        file: "app.yaml",
    };
    project.configure("app", "  db: {}", "['db:/data']");
    success(project.compose(&["up", "-d"]));
    let volume = fixture.volume("app_db");
    fs::write(volume.join("_data/keep"), b"standalone").unwrap();

    let log = fixture.0.path().join("standalone.log");
    let mut standalone = Standalone(
        fixture
            .command()
            .args([
                "run",
                "./web.wasm",
                "-p",
                "127.0.0.1:0:8080",
                "-v",
                "app_db:/data",
            ])
            .stdout(Stdio::null())
            .stderr(fs::File::create(&log).unwrap())
            .spawn()
            .unwrap(),
    );
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let text = fs::read_to_string(&log).unwrap();
        if text.contains("Wasmd serving") {
            break;
        }
        assert!(
            standalone.0.try_wait().unwrap().is_none() && Instant::now() < deadline,
            "standalone service did not start: {text}"
        );
        thread::sleep(Duration::from_millis(25));
    }
    fs::remove_file(fixture.0.path().join(project.file)).unwrap();
    let busy = project.cleanup_report();
    assert_eq!(busy["in_use_volumes"], serde_json::json!(["app_db"]));
    assert_eq!(busy["removed_volumes"], serde_json::json!([]));
    assert_eq!(fs::read(volume.join("_data/keep")).unwrap(), b"standalone");

    drop(standalone);
    let removed = project.cleanup_report();
    assert_eq!(removed["removed_volumes"], serde_json::json!(["app_db"]));
    assert_eq!(removed["in_use_volumes"], serde_json::json!([]));
    assert_removed(&volume);
}
