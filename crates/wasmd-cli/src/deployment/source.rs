//! Local Wasm files, published module versions and tagged GitHub release assets.

use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use reqwest::{blocking::Client, redirect::Policy};
use sha2::{Digest, Sha256};
use tempfile::NamedTempFile;
use url::Url;

use crate::CliError;

const MAX_ASSET_BYTES: u64 = 256 * 1024 * 1024;
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(120);

pub(super) fn validate(source: &str, sha256: Option<&str>) -> Result<(), CliError> {
    sha256.map(normalize_digest).transpose()?;
    classify(source)?;
    Ok(())
}

enum Source {
    Local,
    Published,
    Release(Url),
}

fn classify(source: &str) -> Result<Source, CliError> {
    if crate::modules::is_reference(source) {
        return Ok(Source::Published);
    }
    if source.contains("://") {
        let url = Url::parse(source).map_err(|_| CliError::input("invalid release asset URL"))?;
        if !is_release_url(&url) || url.query().is_some() {
            return Err(CliError::input(
                "expected https://github.com/OWNER/REPO/releases/download/TAG/ASSET.wasm",
            ));
        }
        return Ok(Source::Release(url));
    }
    let local_drive = matches!(Path::new(source).components().next(),
        Some(std::path::Component::Prefix(prefix)) if matches!(prefix.kind(), std::path::Prefix::VerbatimDisk(_)));
    if ((source.starts_with("//") || source.starts_with(r"\\")) && !local_drive)
        || source.contains('\0')
    {
        return Err(CliError::input(
            "expected a local .wasm path, NAME:VERSION or a GitHub release URL",
        ));
    }
    let path = Path::new(source);
    if !path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("wasm"))
    {
        return Err(CliError::input(
            "local deployment sources must be .wasm files or NAME:VERSION references",
        ));
    }
    Ok(Source::Local)
}

/// Resolves local paths against the directory containing wasmd.yaml.
pub(super) fn resolve(
    source: &str,
    sha256: Option<&str>,
    manifest_dir: &Path,
    cache_dir: &Path,
) -> Result<PathBuf, CliError> {
    let expected = sha256.map(normalize_digest).transpose()?;
    match classify(source)? {
        Source::Published => return crate::modules::resolve(source, expected.as_deref()),
        Source::Release(url) => {
            return cached_release(&url, expected.as_deref(), cache_dir, || {
                download(&release_client()?, &url)
            });
        }
        Source::Local => {}
    }
    let path = manifest_dir.join(source);
    let path = fs::canonicalize(&path)
        .map_err(|err| CliError::input(format!("{}: {err}", path.display())))?;
    let metadata = fs::metadata(&path).map_err(io_error)?;
    if !metadata.is_file() {
        return Err(CliError::input(format!(
            "{} is not a regular file",
            path.display()
        )));
    }
    let mut file = File::open(&path).map_err(io_error)?;
    if let Some(expected) = expected {
        // Snapshot precisely the bytes that passed verification. A later edit
        // to the local source cannot change the pinned service's executable.
        let directory = cache_dir.join("local");
        fs::create_dir_all(&directory).map_err(io_error)?;
        return store_asset(&directory, file, Some(&expected), u64::MAX).map(|(path, _)| path);
    }
    let mut header = [0; 8];
    read_header(&mut file, &mut header)?;
    Ok(path)
}

pub(super) fn snapshot_build(path: &Path, cache: &Path) -> Result<PathBuf, CliError> {
    let directory = cache.join("local");
    fs::create_dir_all(&directory).map_err(io_error)?;
    let file = File::open(path).map_err(io_error)?;
    store_asset(&directory, file, None, u64::MAX).map(|(path, _)| path)
}

pub(crate) fn normalize_digest(raw: &str) -> Result<String, CliError> {
    let digest = raw.strip_prefix("sha256:").unwrap_or(raw);
    if digest.len() != 64 || !digest.bytes().all(|c| c.is_ascii_hexdigit()) {
        return Err(CliError::input(
            "sha256 must be a 64-digit hexadecimal SHA-256 digest",
        ));
    }
    Ok(digest.to_ascii_lowercase())
}

fn safe_https(url: &Url) -> bool {
    url.scheme() == "https"
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none()
}

fn is_release_url(url: &Url) -> bool {
    if !safe_https(url) || url.host_str() != Some("github.com") {
        return false;
    }
    let segments: Vec<_> = url
        .path()
        .strip_prefix('/')
        .unwrap_or("")
        .split('/')
        .collect();
    matches!(segments.as_slice(), [owner, repo, "releases", "download", tag, asset]
        if !owner.is_empty() && !repo.is_empty() && !tag.is_empty()
            && asset.to_ascii_lowercase().ends_with(".wasm"))
}

fn allow_redirect(url: &Url) -> bool {
    is_release_url(url)
        || (safe_https(url)
            && matches!(
                url.host_str(),
                Some(
                    "release-assets.githubusercontent.com"
                        | "github-releases.githubusercontent.com"
                        | "objects.githubusercontent.com"
                )
            ))
}

fn release_client() -> Result<Client, CliError> {
    Client::builder()
        .https_only(true)
        .referer(false)
        .user_agent(concat!("wasmd/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(15))
        .timeout(DOWNLOAD_TIMEOUT)
        .redirect(Policy::custom(|attempt| {
            if attempt.previous().len() <= 5 && allow_redirect(attempt.url()) {
                attempt.follow()
            } else {
                attempt.error("invalid GitHub release asset redirect")
            }
        }))
        .build()
        .map_err(|err| CliError::input(format!("cannot create HTTPS client: {err}")))
}

fn download(client: &Client, url: &Url) -> Result<reqwest::blocking::Response, CliError> {
    let response = client.get(url.clone()).send().map_err(|err| {
        CliError::input(format!(
            "release asset download failed: {}",
            err.without_url()
        ))
    })?;
    if response.status() != reqwest::StatusCode::OK {
        return Err(CliError::input(format!(
            "release asset download returned HTTP {}",
            response.status()
        )));
    }
    if response
        .content_length()
        .is_some_and(|len| len > MAX_ASSET_BYTES)
    {
        return Err(CliError::input("release asset exceeds the download limit"));
    }
    Ok(response)
}

fn cached_release(
    url: &Url,
    expected: Option<&str>,
    cache: &Path,
    fetch: impl FnOnce() -> Result<reqwest::blocking::Response, CliError>,
) -> Result<PathBuf, CliError> {
    let directory = cache.join(hex::encode(Sha256::digest(url.as_str())));
    fs::create_dir_all(&directory).map_err(io_error)?;
    let _lock = lock_cache_entry(&directory)?;
    let reference = directory.join("current.sha256");
    let digest = match expected {
        Some(pin) => Some(pin.to_owned()),
        None => read_reference(&reference)?,
    };
    if let Some(digest) = digest {
        let path = directory.join(format!("{digest}.wasm"));
        match File::open(&path) {
            Ok(file) => {
                if copy_wasm(file, io::sink(), MAX_ASSET_BYTES).is_ok_and(|actual| actual == digest)
                {
                    return Ok(path);
                }
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => return Err(io_error(err)),
        }
    }
    let (path, digest) = store_asset(&directory, fetch()?, expected, MAX_ASSET_BYTES)?;
    let mut temp = NamedTempFile::new_in(&directory).map_err(io_error)?;
    temp.write_all(digest.as_bytes()).map_err(io_error)?;
    temp.persist(reference).map_err(io_error)?;
    Ok(path)
}

fn lock_cache_entry(directory: &Path) -> Result<File, CliError> {
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(directory.join("lock"))
        .map_err(io_error)?;
    let start = Instant::now();
    loop {
        match fs4::FileExt::try_lock(&file) {
            Ok(()) => return Ok(file),
            Err(fs4::TryLockError::WouldBlock)
                if start.elapsed() < DOWNLOAD_TIMEOUT + Duration::from_secs(5) =>
            {
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(err) => {
                return Err(CliError::input(format!(
                    "cannot acquire release cache lock: {err}"
                )));
            }
        }
    }
}

fn read_reference(path: &Path) -> Result<Option<String>, CliError> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(io_error(err)),
    };
    let mut bytes = Vec::new();
    file.take(65).read_to_end(&mut bytes).map_err(io_error)?;
    Ok(std::str::from_utf8(&bytes)
        .ok()
        .and_then(|s| normalize_digest(s).ok()))
}

fn store_asset(
    directory: &Path,
    reader: impl Read,
    expected: Option<&str>,
    limit: u64,
) -> Result<(PathBuf, String), CliError> {
    let mut temp = NamedTempFile::new_in(directory).map_err(io_error)?;
    let digest = copy_wasm(reader, &mut temp, limit)?;
    if expected.is_some_and(|pin| digest != pin) {
        return Err(CliError::input(format!(
            "Wasm asset SHA-256 mismatch (got {digest})"
        )));
    }
    let path = directory.join(format!("{digest}.wasm"));
    temp.persist(&path).map_err(io_error)?;
    Ok((path, digest))
}

pub(crate) fn copy_wasm(
    mut reader: impl Read,
    mut target: impl Write,
    limit: u64,
) -> Result<String, CliError> {
    let mut header = [0; 8];
    read_header(&mut reader, &mut header)?;
    let mut hash = Sha256::new();
    hash.update(header);
    target.write_all(&header).map_err(io_error)?;
    let mut size = 8_u64;
    let mut buf = [0; 8192];
    loop {
        let count = reader.read(&mut buf).map_err(io_error)?;
        if count == 0 {
            return Ok(hex::encode(hash.finalize()));
        }
        size += count as u64;
        if size > limit {
            return Err(CliError::input("Wasm asset exceeds the size limit"));
        }
        hash.update(&buf[..count]);
        target.write_all(&buf[..count]).map_err(io_error)?;
    }
}

fn read_header(reader: &mut impl Read, header: &mut [u8; 8]) -> Result<(), CliError> {
    reader.read_exact(header).map_err(io_error)?;
    if !header.starts_with(b"\0asm") {
        return Err(CliError::input("asset is not a WebAssembly binary"));
    }
    Ok(())
}

fn io_error(err: impl std::fmt::Display) -> CliError {
    CliError::input(format!("Wasm asset: {err}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::BufRead,
        net::TcpListener,
        sync::{Arc, Barrier},
        thread,
    };

    const WASM: &[u8] = b"\0asm\x01\0\0\0";
    const RELEASE: &str = "https://github.com/test/account/releases/download/v1/command.wasm";

    fn mock(status: &str, length: usize, body: &[u8]) -> (Url, thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = Url::parse(&format!("http://{}/asset", listener.local_addr().unwrap())).unwrap();
        let mut response =
            format!("HTTP/1.1 {status}\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n")
                .into_bytes();
        response.extend_from_slice(body);
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut headers = io::BufReader::new(&stream);
            let mut line = String::new();
            loop {
                line.clear();
                if headers.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                    break;
                }
            }
            stream.write_all(&response).unwrap();
        });
        (url, server)
    }

    fn mock_client() -> Client {
        Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap()
    }

    #[test]
    fn resolves_local_wasm_relative_to_manifest_and_snapshots_pinned_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("cache");
        let src = dir.path().join("assets");
        fs::create_dir(&src).unwrap();
        let path = src.join("app.wasm");
        fs::write(&path, WASM).unwrap();
        let actual = resolve("assets/app.wasm", None, dir.path(), &cache).unwrap();
        assert_eq!(actual, fs::canonicalize(&path).unwrap());
        assert_eq!(
            actual,
            resolve(actual.to_str().unwrap(), None, dir.path(), &cache).unwrap()
        );
        assert!(!cache.exists());
        let digest = hex::encode(Sha256::digest(WASM));
        let snapshot = resolve(
            path.to_str().unwrap(),
            Some(&format!("sha256:{digest}")),
            dir.path(),
            &cache,
        )
        .unwrap();
        fs::write(&path, b"new data").unwrap();
        assert_eq!(fs::read(snapshot).unwrap(), WASM);
        assert!(resolve("assets/app.wasm", Some(&digest), dir.path(), &cache).is_err());
        assert!(resolve("assets/app.wat", None, dir.path(), &cache).is_err());
    }

    #[test]
    fn release_urls_and_redirects_are_limited_to_github_assets() {
        assert!(is_release_url(&Url::parse(RELEASE).unwrap()));
        assert!(allow_redirect(
            &Url::parse("https://release-assets.githubusercontent.com/asset?sig=abc").unwrap()
        ));
        for url in [
            "http://github.com/a/b/releases/download/v1/a.wasm",
            "https://user@github.com/a/b/releases/download/v1/a.wasm",
            "https://github.com:444/a/b/releases/download/v1/a.wasm",
            "https://github.com/a/b/blob/v1/a.wasm",
            "https://github.com/a/b/releases/download/v1/a.zip",
            "https://localhost/a.wasm",
            "https://objects.githubusercontent.com.example.com/asset",
            "http://release-assets.githubusercontent.com/asset",
        ] {
            let url = Url::parse(url).unwrap();
            assert!(!is_release_url(&url));
            assert!(!allow_redirect(&url));
        }
        assert!(
            resolve(
                &format!("{RELEASE}?token=a"),
                None,
                Path::new("."),
                Path::new(".")
            )
            .is_err()
        );
    }

    #[test]
    fn concurrent_release_requests_share_one_verified_download_and_repair_corruption() {
        let temp = tempfile::tempdir().unwrap();
        let client = mock_client();
        let asset = Url::parse(RELEASE).unwrap();
        let (url, server) = mock("200 OK", WASM.len(), WASM);
        let barrier = Arc::new(Barrier::new(4));
        let cache = temp.path();
        let paths = thread::scope(|scope| {
            let jobs: Vec<_> = (0..4)
                .map(|_| {
                    scope.spawn(|| {
                        barrier.wait();
                        cached_release(&asset, None, cache, || download(&client, &url)).unwrap()
                    })
                })
                .collect();
            jobs.into_iter()
                .map(|job| job.join().unwrap())
                .collect::<Vec<_>>()
        });
        server.join().unwrap();
        assert!(paths.iter().all(|path| *path == paths[0]));
        assert_eq!(fs::read(&paths[0]).unwrap(), WASM);
        let digest = hex::encode(Sha256::digest(WASM));
        assert_eq!(
            cached_release(&asset, Some(&digest), cache, || panic!("cache miss")).unwrap(),
            paths[0]
        );
        fs::write(&paths[0], b"\0asmBAD!").unwrap();
        let (url, server) = mock("200 OK", WASM.len(), WASM);
        let repaired = cached_release(&asset, None, cache, || download(&client, &url)).unwrap();
        server.join().unwrap();
        assert_eq!(fs::read(repaired).unwrap(), WASM);
    }

    #[test]
    fn failed_downloads_do_not_publish_cache_entries() {
        let cache = tempfile::tempdir().unwrap();
        let client = mock_client();
        let asset = Url::parse(RELEASE).unwrap();
        let bad_pin = "0".repeat(64);
        for (status, len, bytes, pin) in [
            ("404 Not Found", 0, &[][..], None),
            ("200 OK", 100, WASM, None),
            ("200 OK", 8, &b"bad wasm"[..], None),
            ("200 OK", WASM.len(), WASM, Some(bad_pin.as_str())),
            (
                "200 OK",
                usize::try_from(MAX_ASSET_BYTES + 1).unwrap(),
                &[][..],
                None,
            ),
        ] {
            let (url, server) = mock(status, len, bytes);
            assert!(cached_release(&asset, pin, cache.path(), || download(&client, &url)).is_err());
            server.join().unwrap();
            let dir = cache.path().join(hex::encode(Sha256::digest(RELEASE)));
            let files: Vec<_> = fs::read_dir(dir)
                .unwrap()
                .map(|entry| entry.unwrap().file_name())
                .collect();
            assert_eq!(files, ["lock"]);
        }
        assert!(copy_wasm(&b"\0asm\x01\0\0\0abc"[..], io::sink(), 10).is_err());
    }
}
