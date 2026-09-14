//! Verified upgrades from the official release repository.
use std::{
    ffi::OsString,
    fs,
    io::{self, Read, Write},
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

pub(crate) fn command(arguments: &[OsString]) -> Result<String, CliError> {
    if !arguments.is_empty() {
        return Err(CliError::usage("usage: wasmd upgrade [--json]"));
    }
    let client = Client::builder()
        .https_only(true)
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(600))
        .user_agent(concat!("wasmd/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(error)?;
    let release: Release =
        serde_json::from_slice(&download(&client, API, 1024 * 1024)?).map_err(error)?;
    let current = Version::parse(env!("CARGO_PKG_VERSION")).map_err(error)?;
    let latest = stable_version(&release)?;
    if latest.cmp_precedence(&current).is_le() {
        return Ok(json!({"ok":true,"command":"upgrade","updated":false,
            "current_version":current.to_string(),"latest_version":latest.to_string()})
        .to_string());
    }
    let target = release_target(
        std::env::consts::OS,
        std::env::consts::ARCH,
        cfg!(target_env = "musl"),
    )?;
    let destination = std::env::current_exe().map_err(error)?;
    // Check permissions before downloading. All temporary content is RAII-owned.
    let parent = destination
        .parent()
        .ok_or_else(|| error("Cannot locate the executable directory."))?;
    let work = tempfile::Builder::new().prefix(".wasmd-upgrade-").tempdir_in(parent)
        .map_err(|e| error(format!("Cannot write to {}: {e}. Use sudo wasmd upgrade on Unix, or run from an account with write access on Windows.", parent.display())))?;
    let binary = work
        .path()
        .join(if cfg!(windows) { "wasmd.exe" } else { "wasmd" });
    prepare(&client, DOWNLOADS, &release.tag_name, target, &binary)?;
    verify_binary(&binary, &latest)?;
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

fn release_target(os: &str, arch: &str, musl: bool) -> Result<&'static str, CliError> {
    match (os, arch, musl) {
        ("windows", "x86_64", _) => Ok("x86_64-pc-windows-msvc"),
        ("macos", "x86_64", _) => Ok("x86_64-apple-darwin"),
        ("macos", "aarch64", _) => Ok("aarch64-apple-darwin"),
        ("linux", "x86_64", false) => Ok("x86_64-unknown-linux-gnu"),
        ("linux", "aarch64", false) => Ok("aarch64-unknown-linux-gnu"),
        ("linux", "x86_64", true) => Ok("x86_64-unknown-linux-musl"),
        ("linux", "aarch64", true) => Ok("aarch64-unknown-linux-musl"),
        _ => Err(error(format!(
            "No official upgrade binary for {os}/{arch}."
        ))),
    }
}

fn download(client: &Client, url: &str, limit: u64) -> Result<Vec<u8>, CliError> {
    let response = client
        .get(url)
        .send()
        .map_err(error)?
        .error_for_status()
        .map_err(error)?;
    let mut bytes = Vec::new();
    response
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(error)?;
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
) -> Result<(), CliError> {
    let name = format!("wasmd-{target}.tar.gz");
    let manifest = download(client, &format!("{base}/{tag}/SHA256SUMS"), 1024 * 1024)?;
    let expected = checksum(std::str::from_utf8(&manifest).map_err(error)?, &name)?;
    let archive = download(client, &format!("{base}/{tag}/{name}"), MAX_ARCHIVE)?;
    if hex::encode(Sha256::digest(&archive)) != expected {
        return Err(error(
            "Release SHA-256 mismatch; installed binary is unchanged.",
        ));
    }
    extract(&archive, binary, target.ends_with("-windows-msvc"))
}

fn extract(bytes: &[u8], binary: &Path, windows: bool) -> Result<(), CliError> {
    let name = if windows { "wasmd.exe" } else { "wasmd" };
    let mut archive = tar::Archive::new(GzDecoder::new(bytes).take(MAX_ARCHIVE));
    let mut found = false;
    for entry in archive.entries().map_err(error)? {
        let mut entry = entry.map_err(error)?;
        let path = entry.path_bytes();
        if path.as_ref() != name.as_bytes() && path.as_ref() != format!("./{name}").as_bytes() {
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
