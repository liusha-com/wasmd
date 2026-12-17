use super::*;
use flate2::{Compression, write::GzEncoder};
use std::net::TcpListener;

fn reply(listener: &TcpListener, path: &str, status: u16, body: &[u8]) {
    use std::io::BufRead as _;
    let (mut stream, _) = listener.accept().unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let mut lines = std::io::BufReader::new(&stream).lines();
    assert_eq!(
        lines.next().unwrap().unwrap(),
        format!("GET {path} HTTP/1.1")
    );
    for line in lines {
        if line.unwrap().is_empty() {
            break;
        }
    }
    write!(
        stream,
        "HTTP/1.1 {status} Test\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )
    .unwrap();
    stream.write_all(body).unwrap();
}

fn archive(entries: &[(&str, tar::EntryType)]) -> Vec<u8> {
    let mut builder = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::default()));
    for (name, kind) in entries {
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(*kind);
        header.set_mode(0o755);
        if kind.is_file() {
            header.set_size(4);
            header.set_cksum();
            builder
                .append_data(&mut header, name, b"test".as_slice())
                .unwrap();
        } else {
            header.set_size(0);
            header.set_link_name("outside").unwrap();
            header.set_cksum();
            builder.append_data(&mut header, name, io::empty()).unwrap();
        }
    }
    builder.into_inner().unwrap().finish().unwrap()
}

#[test]
fn only_newer_stable_semver_releases_qualify() {
    let mut release = Release {
        tag_name: "v0.10.0".into(),
        draft: false,
        prerelease: false,
    };
    let version = stable_version(&release).unwrap();
    assert!(
        version
            .cmp_precedence(&Version::parse("0.9.0").unwrap())
            .is_gt()
    );
    assert!(
        version
            .cmp_precedence(&Version::parse("0.10.0+local").unwrap())
            .is_eq()
    );
    assert!(
        version
            .cmp_precedence(&Version::parse("1.0.0").unwrap())
            .is_lt()
    );
    release.draft = true;
    assert!(stable_version(&release).is_err());
    release.draft = false;
    release.prerelease = true;
    assert!(stable_version(&release).is_err());
    release.prerelease = false;
    for tag in ["v0.11.0-rc.1", "../../evil", "1.0.0", "vgarbage"] {
        release.tag_name = tag.into();
        assert!(stable_version(&release).is_err());
    }
}

#[test]
fn linux_upgrades_use_the_static_archives_regardless_of_host_libc() {
    for (arch, expected) in [
        ("x86_64", "x86_64-unknown-linux-musl"),
        ("aarch64", "aarch64-unknown-linux-musl"),
    ] {
        assert_eq!(release_target("linux", arch).unwrap(), expected);
    }
    for (os, arch) in [
        ("windows", "x86_64"),
        ("macos", "aarch64"),
        ("linux", "riscv64"),
    ] {
        let failed = release_target(os, arch).unwrap_err();
        assert!(failed.message.contains(&format!("{os}/{arch}")));
    }
}

#[test]
fn checksum_is_exact_unique_and_valid() {
    let hash = "a".repeat(64);
    let line = format!("{hash}  wasmd.tar.gz\n");
    assert_eq!(checksum(&line, "wasmd.tar.gz").unwrap(), hash);
    assert!(checksum(&line.repeat(2), "wasmd.tar.gz").is_err());
    assert!(checksum(&line, "other.tar.gz").is_err());
    assert!(checksum("bad  wasmd.tar.gz", "wasmd.tar.gz").is_err());
}

#[test]
fn archive_rejects_missing_duplicate_and_link_binaries_without_unpacking_paths() {
    for entries in [
        vec![("other", tar::EntryType::Regular)],
        vec![("wasmd", tar::EntryType::Symlink)],
        vec![
            ("wasmd", tar::EntryType::Regular),
            ("./wasmd", tar::EntryType::Regular),
        ],
    ] {
        let dir = tempfile::tempdir().unwrap();
        assert!(extract(&archive(&entries), &dir.path().join("candidate")).is_err());
        assert!(!dir.path().join("other").exists());
    }
    let dir = tempfile::tempdir().unwrap();
    let binary = dir.path().join("candidate");
    extract(
        &archive(&[
            ("other", tar::EntryType::Regular),
            ("./wasmd", tar::EntryType::Regular),
        ]),
        &binary,
    )
    .unwrap();
    assert_eq!(fs::read(binary).unwrap(), b"test");
    assert!(!dir.path().join("other").exists());
}

#[test]
fn prepares_both_linux_archives_from_the_release_checksum_manifest() {
    let archive = archive(&[("wasmd", tar::EntryType::Regular)]);
    let size = archive.len();
    let hash = hex::encode(Sha256::digest(&archive));
    let manifest = format!(
        "{hash}  wasmd-x86_64-unknown-linux-musl.tar.gz\n{hash}  wasmd-aarch64-unknown-linux-musl.tar.gz\n"
    );
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", server.local_addr().unwrap());
    let worker = std::thread::spawn(move || {
        for arch in ["x86_64", "aarch64"] {
            for (name, body) in [
                ("SHA256SUMS".to_owned(), manifest.as_bytes()),
                (
                    format!("wasmd-{arch}-unknown-linux-musl.tar.gz"),
                    archive.as_slice(),
                ),
            ] {
                reply(&server, &format!("/v0.2.0/{name}"), 200, body);
            }
        }
    });
    let client = Client::builder().no_proxy().build().unwrap();
    let dir = tempfile::tempdir().unwrap();
    for (arch, json) in [("x86_64", false), ("aarch64", true)] {
        let binary = dir.path().join(arch);
        let target = release_target("linux", arch).unwrap();
        let mut log = Vec::new();
        let mut progress = Progress::new(&mut log, false, json);
        prepare(&client, &base, "v0.2.0", target, &binary, &mut progress).unwrap();
        assert_eq!(fs::read(binary).unwrap(), b"test");
        if json {
            assert!(log.is_empty());
        } else {
            let log = String::from_utf8(log).unwrap();
            assert!(log.contains("Fetching Wasmd v0.2.0 checksums"));
            assert!(log.contains(&format!("Downloading wasmd-{target}.tar.gz")));
            assert!(log.contains(&format!("100%  {size}/{size} bytes")));
            assert!(log.contains("Verifying archive SHA-256"));
            assert!(log.contains("Extracting Wasmd"));
            assert!(!log.contains(&base));
            assert!(!log.contains('\r'));
        }
    }
    worker.join().unwrap();
}

#[test]
fn corrupted_download_does_not_create_a_candidate() {
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", server.local_addr().unwrap());
    let worker = std::thread::spawn(move || {
        for (path, body) in [
            (
                "/v0.2.0/SHA256SUMS",
                format!("{}  wasmd-test.tar.gz", "0".repeat(64)),
            ),
            ("/v0.2.0/wasmd-test.tar.gz", "corrupt".into()),
        ] {
            reply(&server, path, 200, body.as_bytes());
        }
    });
    let dir = tempfile::tempdir().unwrap();
    let binary = dir.path().join("candidate");
    let mut log = Vec::new();
    let mut progress = Progress::new(&mut log, true, false);
    let client = Client::builder().no_proxy().build().unwrap();
    let err = prepare(&client, &base, "v0.2.0", "test", &binary, &mut progress).unwrap_err();
    assert!(err.message.contains("SHA-256 mismatch"));
    let log = String::from_utf8(log).unwrap();
    assert!(log.contains("\r[====================] 100%  7/7 bytes\n"));
    assert!(log.contains("Verifying archive SHA-256"));
    assert!(!log.contains("Extracting"));
    assert!(!binary.exists());
    worker.join().unwrap();
}

#[test]
fn download_reports_partial_and_final_bytes_with_or_without_a_length() {
    for (terminal, total) in [(true, Some(8)), (false, None)] {
        let mut body = b"ab".as_slice().chain(b"cdefgh".as_slice());
        let mut bytes = Vec::new();
        let mut log = Vec::new();
        Progress::new(&mut log, terminal, false)
            .read_archive(&mut body, total, &mut bytes)
            .unwrap();
        assert_eq!(bytes, b"abcdefgh");
        let log = String::from_utf8(log).unwrap();
        if terminal {
            assert!(log.contains("25%  2/8 bytes\r"));
            assert!(log.ends_with("100%  8/8 bytes\n"));
        } else {
            assert_eq!(log, "2 bytes\n8 bytes\n");
        }
    }
}

#[test]
fn download_errors_hide_signed_urls_and_enforce_the_size_limit() {
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!(
        "http://{}/archive?signature=secret",
        server.local_addr().unwrap()
    );
    let worker = std::thread::spawn(move || {
        for status in [403, 200] {
            reply(&server, "/archive?signature=secret", status, b"too long");
        }
    });
    let client = Client::builder().no_proxy().build().unwrap();
    let mut log = Vec::new();
    let mut progress = Progress::new(&mut log, false, false);
    let err = download(&client, &url, 4, Some(&mut progress)).unwrap_err();
    assert!(err.message.contains("403"));
    assert!(!err.message.contains("secret"));
    let err = download(&client, &url, 4, Some(&mut progress)).unwrap_err();
    assert!(err.message.contains("size limit"));
    assert!(!String::from_utf8(log).unwrap().contains("secret"));
    worker.join().unwrap();
}

#[test]
fn replaces_a_running_executable_in_an_isolated_directory() {
    let dir = tempfile::tempdir().unwrap();
    let runner = dir.path().join("runner.exe");
    let replacement = dir.path().join("replacement.exe");
    fs::copy(std::env::current_exe().unwrap(), &runner).unwrap();
    fs::copy(&runner, &replacement).unwrap();
    // An executable overlay distinguishes the replacement without changing its code.
    fs::OpenOptions::new()
        .append(true)
        .open(&replacement)
        .unwrap()
        .write_all(b"upgrade-test")
        .unwrap();
    let status = Command::new(&runner)
        .args([
            "--exact",
            "upgrade::tests::replace_running_copy",
            "--ignored",
        ])
        .env("WASMD_TEST_REPLACEMENT", &replacement)
        .status()
        .unwrap();
    assert!(status.success());
    assert_eq!(fs::read(&runner).unwrap(), fs::read(&replacement).unwrap());
}

#[test]
#[ignore = "subprocess helper; run only on an isolated executable copy"]
fn replace_running_copy() {
    let path = std::env::var_os("WASMD_TEST_REPLACEMENT").expect("isolated replacement path");
    self_replace::self_replace(path).unwrap();
}
