//! Exercise instance log capture and selection through the public CLI.
use serde_json::{Value, json};
use std::{
    fs,
    path::Path,
    process::{Command, Output},
    thread,
    time::{Duration, Instant},
};

fn run(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_wasmd"))
        .current_dir(dir)
        .env("WASMD_CONFIG", dir.join("config"))
        .args(args)
        .output()
        .unwrap()
}

fn stdout(dir: &Path, args: &[&str]) -> String {
    let output = run(dir, args);
    assert!(
        output.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

fn logs(dir: &Path, targets: &[&str]) -> Vec<Value> {
    let mut args = vec!["logs", "--json"];
    args.extend_from_slice(targets);
    stdout(dir, &args)
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

// Distinct messages make a reader opening another instance's file observable.
fn write_guest(dir: &Path, name: &str) {
    let len = name.len() + " out\n".len();
    let source = format!(
        r#"(module
      (import "wasi_snapshot_preview1" "fd_write" (func $write (param i32 i32 i32 i32) (result i32)))
      (memory (export "memory") 1)
      (data (i32.const 64) "{name} out\0a")
      (data (i32.const 128) "{name} err\0a")
      (func $emit (param $fd i32) (param $ptr i32)
        (i32.store (i32.const 0) (local.get $ptr))
        (i32.store (i32.const 4) (i32.const {len}))
        (drop (call $write (local.get $fd) (i32.const 0) (i32.const 1) (i32.const 8))))
      (func (export "_start")
        (call $emit (i32.const 1) (i32.const 64))
        (call $emit (i32.const 2) (i32.const 128))))"#
    );
    fs::write(
        dir.join(format!("{name}.wasm")),
        wasmd_text::encode(&source).unwrap(),
    )
    .unwrap();
}

fn assert_records(rows: &[Value], id: &str, name: &str, project: Option<&str>, guest: &str) {
    for stream in ["out", "err"] {
        let expected = json!({
            "id": id, "name": name, "project": project, "message": format!("{guest} {stream}")
        });
        assert!(rows.contains(&expected), "missing {expected} in {rows:?}");
    }
}

#[test]
fn exited_command_keeps_both_terminal_streams_and_logs_until_rm() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    write_guest(dir, "task");
    let output = run(dir, &["run", "task.wasm"]);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stdout.as_slice(), b"task out\n");
    assert_eq!(output.stderr.as_slice(), b"task err\n");
    let ps = stdout(dir, &["ps", "-aq"]);
    let id = ps.trim();
    let path = dir.join("config/instances").join(format!("{id}.log"));
    assert!(path.is_file());
    for target in [id, &id[..6], "task"] {
        let rows = logs(dir, &[target]);
        assert_eq!(rows.len(), 2, "{target}: {rows:?}");
        assert_records(&rows, id, "task", None, "task");
    }
    let human = stdout(dir, &["logs"]);
    let prefix = human
        .lines()
        .find_map(|line| line.strip_suffix("task out"))
        .unwrap();
    assert!(prefix.contains("task") || prefix.contains(id), "{human}");
    stdout(dir, &["rm", id]);
    assert!(!path.exists());
    assert!(logs(dir, &[]).is_empty());
}

#[test]
fn tail_handles_empty_lines_long_lines_and_incomplete_utf8() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    assert!(stdout(dir, &["logs", "--follow"]).is_empty());
    write_guest(dir, "task");
    stdout(dir, &["task.wasm"]);
    let id = stdout(dir, &["ps", "-aq"]);
    let path = dir
        .join("config/instances")
        .join(format!("{}.log", id.trim()));
    let long = "x".repeat(9000);
    fs::write(&path, format!("first\r\n\r\n{long}\nlast\n")).unwrap();
    let rows = logs(dir, &["--tail=3"]);
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0]["message"], "");
    assert_eq!(rows[1]["message"], long);
    assert_eq!(rows[2]["message"], "last");
    assert!(logs(dir, &["--tail", "0"]).is_empty());
    fs::write(&path, b"first\nend\xff").unwrap();
    assert_eq!(logs(dir, &["--tail", "1"])[0]["message"], "end\u{fffd}");
    for value in ["-1", "bad"] {
        assert_eq!(run(dir, &["logs", "--tail", value]).status.code(), Some(2));
    }
}

fn project(dir: &Path, name: &str) -> String {
    write_guest(dir, name);
    let file = format!("{name}.yaml");
    fs::write(
        dir.join(&file),
        format!("name: {name}\nservices:\n  job:\n    source: ./{name}.wasm\n"),
    )
    .unwrap();
    stdout(dir, &["compose", "-f", &file, "up"]);
    stdout(dir, &["compose", "-f", &file, "ps", "-aq"])
        .trim()
        .to_owned()
}

#[test]
fn global_logs_distinguish_projects_and_deduplicate_overlapping_targets() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    write_guest(dir, "solo");
    stdout(dir, &["run", "solo.wasm"]);
    let solo = stdout(dir, &["ps", "-aq"]);
    let east = project(dir, "east");
    let west = project(dir, "west");

    let all = logs(dir, &[]);
    assert_eq!(all.len(), 6);
    assert_records(&all, solo.trim(), "solo", None, "solo");
    assert_records(&all, &east, "job", Some("east"), "east");
    assert_records(&all, &west, "job", Some("west"), "west");
    let human = stdout(dir, &["logs"]);
    for (source, message) in [("east/job", "east out"), ("west/job", "west out")] {
        let line = human.lines().find(|line| line.ends_with(message)).unwrap();
        assert!(
            line.strip_suffix(message).unwrap().contains(source),
            "{line}"
        );
    }

    let selected = logs(dir, &["east/job", &east, &west]);
    assert_eq!(selected.len(), 4, "{selected:?}");
    assert_records(&selected, &east, "job", Some("east"), "east");
    assert_records(&selected, &west, "job", Some("west"), "west");
    let tail = logs(dir, &["--tail", "1"]);
    assert_eq!(tail.len(), 3);
    for (target, expected) in [("job", "ambiguous"), ("missing", "no such instance")] {
        let output = run(dir, &["logs", "solo", target]);
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        let error = String::from_utf8(output.stderr).unwrap();
        assert!(
            error.contains(expected) && error.contains(target),
            "{error}"
        );
    }
    let next = project(dir, "east");
    assert_ne!(next, east);
    assert_eq!(logs(dir, &[&next]).len(), 2);
    let history = stdout(dir, &["compose", "-f", "east.yaml", "logs", "job"]);
    assert_eq!(history.matches("east out").count(), 2);
}

struct StopWeb<'a>(&'a Path);

impl Drop for StopWeb<'_> {
    fn drop(&mut self) {
        let _ = run(self.0, &["stop", "web"]);
    }
}

#[test]
fn follow_detached_http_until_stopped() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    fs::write(
        dir.join("web.wasm"),
        include_bytes!("../../../examples/compose/echo.wasm"),
    )
    .unwrap();
    let _stop = StopWeb(dir);
    let id = stdout(dir, &["run", "-d", "web.wasm", "-p", "127.0.0.1:0:8080"]);
    let id = id.trim();
    let ps: Value = serde_json::from_str(&stdout(dir, &["ps", "--json"])).unwrap();
    let instance = &ps["instances"][0];
    assert_eq!(instance["id"], id);
    let (address, _) = instance["ports"]
        .as_str()
        .unwrap()
        .split_once("->")
        .unwrap();
    let url = format!("http://{address}");
    let capture = dir.join("follow.jsonl");
    let mut follower = Command::new(env!("CARGO_BIN_EXE_wasmd"))
        .env("WASMD_CONFIG", dir.join("config"))
        .args(["logs", "-f", "--json", "--tail", "1", id])
        .stdout(fs::File::create(&capture).unwrap())
        .spawn()
        .unwrap();
    let wait_for = |message: &str| {
        let start = Instant::now();
        while !fs::read_to_string(&capture).unwrap().contains(message) {
            assert!(
                start.elapsed() < Duration::from_secs(15),
                "missing {message}"
            );
            thread::sleep(Duration::from_millis(25));
        }
    };
    wait_for("Wasmd serving");
    let response = reqwest::blocking::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap()
        .post(format!("{url}/echo"))
        .body("private request body")
        .send()
        .unwrap();
    assert_eq!(response.status(), 200);
    wait_for("echoed request");
    assert!(follower.try_wait().unwrap().is_none());
    stdout(dir, &["stop", id]);
    let start = Instant::now();
    while follower.try_wait().unwrap().is_none() {
        if start.elapsed() > Duration::from_secs(10) {
            let _ = follower.kill();
            let _ = follower.wait();
            panic!("logs -f did not exit after stop");
        }
        thread::sleep(Duration::from_millis(25));
    }
    assert!(follower.wait().unwrap().success());
    let saved = stdout(dir, &["logs", "--json", id]);
    assert_eq!(fs::read_to_string(capture).unwrap(), saved);
    assert!(!saved.contains("private request body"));
    let rows = logs(dir, &[id]);
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert_eq!(rows[0]["id"], id);
    assert_eq!(rows[0]["name"], "web");
    assert!(rows[0]["project"].is_null());
    assert!(rows[0]["message"].as_str().unwrap().contains(&url));
    assert_eq!(rows[1]["message"], "echoed request");
}
