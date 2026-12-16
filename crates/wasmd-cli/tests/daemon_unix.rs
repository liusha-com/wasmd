//! Verify the node API's default Unix socket across daemon restarts.
#![cfg(unix)]

use std::{
    fs,
    os::unix::{
        fs::{DirBuilderExt, FileTypeExt, MetadataExt},
        net::UnixListener,
        process::ExitStatusExt,
    },
    path::Path,
    process::{Child, Command, ExitStatus, Stdio},
    thread,
    time::{Duration, Instant},
};

const DEADLINE: Duration = Duration::from_secs(10);
const POLL: Duration = Duration::from_millis(25);

struct Daemon(Child);

impl Daemon {
    fn start(root: &Path) -> Self {
        Self(
            Command::new(env!("CARGO_BIN_EXE_wasmd"))
                .current_dir(root)
                .env("WASMD_CONFIG", root.join("config"))
                .args(["daemon", "--module-dir", "."])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .spawn()
                .unwrap(),
        )
    }

    fn healthy(&mut self, socket: &Path) {
        let client = reqwest::blocking::Client::builder()
            .unix_socket(socket)
            .no_proxy()
            .timeout(Duration::from_secs(2))
            .build()
            .unwrap();
        let until = Instant::now() + DEADLINE;
        loop {
            assert!(self.0.try_wait().unwrap().is_none(), "daemon exited early");
            match client.get("http://localhost/v1/health").send() {
                Ok(response) => {
                    assert_eq!(response.status(), 200);
                    assert_eq!(
                        response.json::<serde_json::Value>().unwrap()["status"],
                        "ok"
                    );
                    return;
                }
                Err(error) => assert!(Instant::now() < until, "Unix socket health check: {error}"),
            }
            thread::sleep(POLL);
        }
    }

    fn wait(&mut self) -> ExitStatus {
        let until = Instant::now() + DEADLINE;
        loop {
            if let Some(status) = self.0.try_wait().unwrap() {
                return status;
            }
            assert!(Instant::now() < until, "daemon did not exit");
            thread::sleep(POLL);
        }
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn default_socket_recovers_after_sigkill_and_is_removed_on_sigterm() {
    let root = tempfile::tempdir_in("/tmp").unwrap();
    let socket = root.path().join("config/daemon/wasmd.sock");
    let mut daemon = Daemon::start(root.path());
    daemon.healthy(&socket);
    let metadata = fs::symlink_metadata(&socket).unwrap();
    assert!(metadata.file_type().is_socket());
    assert_eq!(metadata.mode() & 0o777, 0o600);
    assert_eq!(
        fs::metadata(socket.parent().unwrap()).unwrap().mode() & 0o077,
        0
    );

    daemon.0.kill().unwrap();
    assert_eq!(daemon.wait().signal(), Some(9));
    assert!(
        fs::symlink_metadata(&socket)
            .unwrap()
            .file_type()
            .is_socket()
    );

    let mut restarted = Daemon::start(root.path());
    restarted.healthy(&socket);
    assert!(
        Command::new("kill")
            .arg("-TERM")
            .arg(restarted.0.id().to_string())
            .status()
            .unwrap()
            .success()
    );
    assert!(restarted.wait().success());
    assert!(!socket.try_exists().unwrap());
}

#[test]
fn startup_preserves_other_files_and_active_listeners() {
    let root = tempfile::tempdir_in("/tmp").unwrap();
    let directory = root.path().join("config/daemon");
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&directory)
        .unwrap();
    let socket = directory.join("wasmd.sock");

    fs::write(&socket, b"existing file").unwrap();
    assert!(!Daemon::start(root.path()).wait().success());
    assert_eq!(fs::read(&socket).unwrap(), b"existing file");

    fs::remove_file(&socket).unwrap();
    let _listener = UnixListener::bind(&socket).unwrap();
    let inode = fs::symlink_metadata(&socket).unwrap().ino();
    assert!(!Daemon::start(root.path()).wait().success());
    assert_eq!(fs::symlink_metadata(socket).unwrap().ino(), inode);
}
