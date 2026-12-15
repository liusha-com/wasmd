//! Verified upgrades from the official release repository.
use std::{
    ffi::OsString,
    fs,
    io::{self, IsTerminal, Read, Write},
    path::Path,
    process::Command,
    time::Duration,
};

use flate2::read::GzDecoder;
use reqwest::blocking::Client;
use semver::Version;
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};

use crate::CliError;

mod progress;
use progress::Progress;

const API: &str = "https://api.github.com/repos/liusha-com/wasmd/releases/latest";
const DOWNLOADS: &str = "https://github.com/liusha-com/wasmd/releases/download";
const MAX_ARCHIVE: u64 = 256 * 1024 * 1024;
const MAX_BINARY: u64 = 128 * 1024 * 1024;

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    draft: bool,
    prerelease: bool,
}

fn error(message: impl std::fmt::Display) -> CliError {
    CliError::new(
        "WASMD_CLI_UPGRADE",
        "upgrade",
        message.to_string(),
        crate::EXIT_INPUT,
    )
}

pub(crate) fn command(arguments: &[OsString], json_output: bool) -> Result<String, CliError> {
    if !arguments.is_empty() {
        return Err(CliError::usage("usage: wasmd upgrade [--json]"));
    }
    let target = release_target(std::env::consts::OS, std::env::consts::ARCH)?;
    let mut stderr = io::stderr();
    let terminal = stderr.is_terminal();
    let mut progress = Progress::new(&mut stderr, terminal, json_output);
    progress.step("Checking for the latest stable Wasmd release...");
    let client = Client::builder()
        .https_only(true)
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(600))
        .user_agent(concat!("wasmd/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(error)?;
    let release: Release =
        serde_json::from_slice(&download(&client, API, 1024 * 1024, None)?).map_err(error)?;
    let current = Version::parse(env!("CARGO_PKG_VERSION")).map_err(error)?;
    let latest = stable_version(&release)?;
    if latest.cmp_precedence(&current).is_le() {
        return Ok(json!({"ok":true,"command":"upgrade","updated":false,
            "current_version":current.to_string(),"latest_version":latest.to_string()})
        .to_string());
    }
    let destination = std::env::current_exe().map_err(error)?;
    // Check permissions before downloading. All temporary content is RAII-owned.
    let parent = destination
        .parent()
        .ok_or_else(|| error("Cannot locate the executable directory."))?;
    let work = tempfile::Builder::new().prefix(".wasmd-upgrade-").tempdir_in(parent)
        .map_err(|e| error(format!("Cannot write to {}: {e}. Run from an account with write access to the installation directory.", parent.display())))?;
    let binary = work.path().join("wasmd");
    prepare(
        &client,
        DOWNLOADS,
        &release.tag_name,
        target,
        &binary,
        &mut progress,
    )?;
    progress.step(format_args!("Verifying Wasmd v{latest} executable..."));
    verify_binary(&binary, &latest)?;
    progress.step(format_args!("Installing Wasmd v{latest}..."));
    self_replace::self_replace(&binary)
        .map_err(|e| error(format!("Cannot replace {}: {e}", destination.display())))?;
    Ok(
        json!({"ok":true,"command":"upgrade","updated":true,"path":destination,
        "current_version":current.to_string(),"latest_version":latest.to_string()})
        .to_string(),
    )
}

fn stable_version(release: &Release) -> Result<Version, CliError> {
    let version = release
        .tag_name
        .strip_prefix('v')
        .ok_or_else(|| error("Release tag must start with v."))?;
    let version = Version::parse(version).map_err(error)?;
    if release.draft || release.prerelease || !version.pre.is_empty() {
        return Err(error("GitHub did not return a stable, published release."));
    }
    Ok(version)
}

fn release_target(os: &str, arch: &str) -> Result<&'static str, CliError> {
    // The statically linked musl executable also runs on GNU/Linux.
    match (os, arch) {
        ("linux", "x86_64") => Ok("x86_64-unknown-linux-musl"),
        ("linux", "aarch64") => Ok("aarch64-unknown-linux-musl"),
        _ => Err(error(format!(
            "No official upgrade archive for {os}/{arch}. Official binaries support Linux x86_64 and aarch64. Update this installation from source."
        ))),
    }
}

fn download(
    client: &Client,
    url: &str,
    limit: u64,
    progress: Option<&mut Progress<'_>>,
) -> Result<Vec<u8>, CliError> {
    let response = client
        .get(url)
        .send()
        .and_then(reqwest::blocking::Response::error_for_status)
        // The final URL of a release asset can include temporary credentials.
        .map_err(|err| error(err.without_url()))?;
    let total = response.content_length();
    let mut body = response.take(limit + 1);
    let mut bytes = Vec::new();
    if let Some(progress) = progress {
        progress
            .read_archive(&mut body, total, &mut bytes)
            .map_err(error)?;
    } else {
        body.read_to_end(&mut bytes).map_err(error)?;
    }
    if bytes.len() as u64 > limit {
        return Err(error("Release download exceeds its size limit."));
    }
    Ok(bytes)
}

fn checksum(manifest: &str, archive: &str) -> Result<String, CliError> {
    let mut found = None;
    for line in manifest.lines() {
        let fields = line.split_whitespace().collect::<Vec<_>>();
        if fields
            .get(1)
            .is_some_and(|name| name.trim_start_matches('*') == archive)
        {
            if fields.len() != 2
                || fields[0].len() != 64
                || !fields[0].bytes().all(|b| b.is_ascii_hexdigit())
                || found.is_some()
            {
                return Err(error("Invalid or duplicate release checksum."));
            }
            found = Some(fields[0].to_ascii_lowercase());
        }
    }
    found.ok_or_else(|| error("Missing release checksum."))
}

fn prepare(
    client: &Client,
    base: &str,
    tag: &str,
    target: &str,
    binary: &Path,
    progress: &mut Progress<'_>,
) -> Result<(), CliError> {
    let name = format!("wasmd-{target}.tar.gz");
    progress.step(format_args!("Fetching Wasmd {tag} checksums..."));
    let manifest = download(
        client,
        &format!("{base}/{tag}/SHA256SUMS"),
        1024 * 1024,
        None,
    )?;
    let expected = checksum(std::str::from_utf8(&manifest).map_err(error)?, &name)?;
    progress.step(format_args!("Downloading {name}..."));
    let archive = download(
        client,
        &format!("{base}/{tag}/{name}"),
        MAX_ARCHIVE,
        Some(progress),
    )?;
    progress.step("Verifying archive SHA-256...");
    if hex::encode(Sha256::digest(&archive)) != expected {
        return Err(error(
            "Release SHA-256 mismatch; installed binary is unchanged.",
        ));
    }
    progress.step("Extracting Wasmd...");
    extract(&archive, binary)
}

fn extract(bytes: &[u8], binary: &Path) -> Result<(), CliError> {
    let mut archive = tar::Archive::new(GzDecoder::new(bytes).take(MAX_ARCHIVE));
    let mut found = false;
    for entry in archive.entries().map_err(error)? {
        let mut entry = entry.map_err(error)?;
        let path = entry.path_bytes();
        if !matches!(path.as_ref(), b"wasmd" | b"./wasmd") {
            continue;
        }
        if found || !entry.header().entry_type().is_file() || entry.size() > MAX_BINARY {
            return Err(error(
                "Invalid, duplicate, or oversized binary in release archive.",
            ));
        }
        // Never unpack archive paths, links, or permissions.
        let mut output = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(binary)
            .map_err(error)?;
        io::copy(&mut entry, &mut output).map_err(error)?;
        output.flush().map_err(error)?;
        found = true;
    }
    if !found {
        return Err(error("Release archive contains no CLI binary."));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(binary, fs::Permissions::from_mode(0o755)).map_err(error)?;
    }
    Ok(())
}

fn verify_binary(path: &Path, version: &Version) -> Result<(), CliError> {
    let output = Command::new(path)
        .arg("--version")
        .output()
        .map_err(error)?;
    if !output.status.success()
        || String::from_utf8_lossy(&output.stdout).trim() != format!("wasmd {version}")
    {
        return Err(error(
            "Downloaded binary cannot run or has the wrong version; installed binary is unchanged.",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests;
