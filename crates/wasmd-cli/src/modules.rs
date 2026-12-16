//! Immutable, user-local names for content-addressed WebAssembly binaries.

use std::{
    collections::BTreeMap,
    ffi::{OsStr, OsString},
    fmt::Display,
    fs::{self, File},
    io::{self, Write},
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;

use crate::{
    CliError, Config, Engine, cli_decoder_config, compile_binary, config_dir,
    deployment::source::copy_wasm,
};

const MAX_BYTES: u64 = 256 * 1024 * 1024;
const HELP: &str = "\
Usage:
  wasmd module publish NAME:VERSION FILE [--json]
  wasmd module list [NAME] [--json]
  wasmd module inspect NAME:VERSION [--json]

Publish a binary .wasm file under an immutable local version.
Use the same NAME:VERSION with wasmd run or as a Compose source.
Versions are case-sensitive and require an explicit tag.";

fn valid_name(name: &str) -> bool {
    (1..=63).contains(&name.len())
        && !name.starts_with('-')
        && !name.ends_with('-')
        && name
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
}

pub(crate) fn is_reference(value: &str) -> bool {
    let Some((name, tag)) = value.split_once(':') else {
        return false;
    };
    valid_name(name)
        && (1..=128).contains(&tag.len())
        && !tag.starts_with(['.', '-'])
        && tag
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'.' | b'-'))
}

fn reference(value: &OsStr) -> Result<&str, CliError> {
    value
        .to_str()
        .filter(|s| is_reference(s))
        .ok_or_else(|| CliError::usage("expected NAME:VERSION, for example echo:1.0.0"))
}

fn storage_error(err: impl Display) -> CliError {
    CliError::input(format!("local module registry: {err}"))
}

fn directory() -> Result<PathBuf, CliError> {
    std::path::absolute(config_dir()?.join("registry")).map_err(storage_error)
}

// Keep labels in a case-sensitive map, never as platform-dependent file names.
type Index = BTreeMap<String, Blob>;

#[derive(Serialize, Deserialize, PartialEq)]
struct Blob {
    sha256: String,
    size: u64,
}

#[derive(Serialize)]
struct Published<'a> {
    reference: &'a str,
    name: &'a str,
    version: &'a str,
    #[serde(flatten)]
    blob: &'a Blob,
    path: PathBuf,
}

impl<'a> Published<'a> {
    fn new(dir: &Path, reference: &'a str, blob: &'a Blob) -> Self {
        let (name, version) = reference.split_once(':').expect("validated reference");
        Self {
            reference,
            name,
            version,
            blob,
            path: dir.join(format!("{}.wasm", blob.sha256)),
        }
    }

    fn verify(&self, output: impl Write) -> Result<(), CliError> {
        let input = File::open(&self.path)
            .map_err(|e| CliError::input(format!("cannot read {}: {e}", self.reference)))?;
        let metadata = input.metadata().map_err(storage_error)?;
        if !metadata.is_file()
            || metadata.len() != self.blob.size
            || copy_wasm(input, output, MAX_BYTES)? != self.blob.sha256
        {
            return Err(CliError::input(format!(
                "{} failed SHA-256 verification",
                self.reference
            )));
        }
        Ok(())
    }

    fn render(&self, json: bool) -> Result<String, CliError> {
        if json {
            return serde_json::to_string(self).map_err(storage_error);
        }
        Ok(format!(
            "{}  sha256:{}  {} bytes\n{}",
            self.reference,
            self.blob.sha256,
            self.blob.size,
            self.path.display()
        ))
    }
}

fn index(dir: &Path) -> Result<Index, CliError> {
    let file = match File::open(dir.join("index.json")) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Index::new()),
        Err(e) => return Err(storage_error(e)),
    };
    let entries: Index =
        serde_json::from_reader(io::BufReader::new(file)).map_err(storage_error)?;
    for (key, blob) in &entries {
        if !is_reference(key)
            || !(8..=MAX_BYTES).contains(&blob.size)
            || blob.sha256.len() != 64
            || !blob
                .sha256
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        {
            return Err(storage_error("invalid index.json entry"));
        }
    }
    Ok(entries)
}

fn lookup<'a>(
    dir: &Path,
    entries: &'a Index,
    reference: &'a str,
) -> Result<Published<'a>, CliError> {
    let blob = entries
        .get(reference)
        .ok_or_else(|| CliError::input(format!("unknown local module {reference}")))?;
    Ok(Published::new(dir, reference, blob))
}

pub(crate) fn resolve(reference: &str, expected: Option<&str>) -> Result<PathBuf, CliError> {
    let dir = directory()?;
    let entries = index(&dir)?;
    let version = lookup(&dir, &entries, reference)?;
    if expected.is_some_and(|pin| pin != version.blob.sha256) {
        return Err(CliError::input(format!(
            "Wasm asset SHA-256 mismatch for {reference}"
        )));
    }
    version.verify(io::sink())?;
    Ok(version.path)
}

// Execute only the bytes checked in this call, even if the file is changed later.
pub(crate) fn read(reference: &str) -> Result<Vec<u8>, CliError> {
    let dir = directory()?;
    let entries = index(&dir)?;
    let mut bytes = Vec::new();
    lookup(&dir, &entries, reference)?.verify(&mut bytes)?;
    Ok(bytes)
}

fn install(dir: &Path, path: &Path, data: &[u8]) -> Result<(), CliError> {
    let mut file = NamedTempFile::new_in(dir).map_err(storage_error)?;
    file.write_all(data).map_err(storage_error)?;
    file.as_file().sync_all().map_err(storage_error)?;
    file.persist(path).map_err(|e| storage_error(e.error))?;
    #[cfg(unix)]
    File::open(dir)
        .and_then(|f| f.sync_all())
        .map_err(storage_error)?;
    Ok(())
}

fn publish(reference: &str, path: &Path, json: bool) -> Result<String, CliError> {
    let input =
        File::open(path).map_err(|e| CliError::input(format!("{}: {e}", path.display())))?;
    let metadata = input.metadata().map_err(storage_error)?;
    if !metadata.is_file() || metadata.len() > MAX_BYTES {
        return Err(CliError::input("expected a binary Wasm file up to 256 MiB"));
    }
    let mut bytes = Vec::new();
    let sha256 = copy_wasm(input, &mut bytes, MAX_BYTES)?;
    let engine = Engine::new(&Config::new().with_decoder_config(cli_decoder_config()));
    compile_binary(&engine, &bytes)?;
    let blob = Blob {
        sha256,
        size: bytes.len() as u64,
    };

    let dir = directory()?;
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(&dir).map_err(storage_error)?;
    // Serialize writers across processes, including the check for an existing
    // label. Readers can see either complete index while it is being replaced.
    let lock = File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(dir.join("lock"))
        .map_err(storage_error)?;
    fs4::FileExt::lock(&lock).map_err(storage_error)?;
    let mut entries = index(&dir)?;
    let existing = entries.get(reference);
    if existing.is_some_and(|other| other != &blob) {
        return Err(CliError::input(format!(
            "{reference} already refers to different bytes. Publish a new version."
        )));
    }
    let version = Published::new(&dir, reference, &blob);
    let result = version.render(json)?;
    // Make the verified bytes durable before publishing any reference to them.
    if version.path.try_exists().map_err(storage_error)? {
        version.verify(io::sink())?;
    } else {
        install(&dir, &version.path, &bytes)?;
    }
    if existing.is_none() {
        entries.insert(reference.to_owned(), blob);
        install(
            &dir,
            &dir.join("index.json"),
            &serde_json::to_vec(&entries).map_err(storage_error)?,
        )?;
    }
    Ok(result)
}

fn list(name: Option<&str>, json: bool) -> Result<String, CliError> {
    let dir = directory()?;
    let entries = index(&dir)?;
    let modules: Vec<_> = entries
        .iter()
        .map(|(reference, blob)| Published::new(&dir, reference, blob))
        .filter(|item| name.is_none_or(|n| n == item.name))
        .collect();
    if json {
        #[derive(Serialize)]
        struct Listing<'a> {
            modules: Vec<Published<'a>>,
        }
        return serde_json::to_string(&Listing { modules }).map_err(storage_error);
    }
    let mut rows = vec![format!("{:<32} {:<12} BYTES", "MODULE", "SHA256")];
    for item in modules {
        rows.push(format!(
            "{:<32} {:<12} {}",
            item.reference,
            &item.blob.sha256[..12],
            item.blob.size
        ));
    }
    Ok(rows.join("\n"))
}

pub(crate) fn command(args: &[OsString], json: bool) -> Result<String, CliError> {
    match args {
        [action] if matches!(action.to_str(), Some("--help" | "-h" | "help")) => Ok(HELP.into()),
        [action, label, file] if action == "publish" => {
            publish(reference(label)?, Path::new(file), json)
        }
        [action, label] if action == "inspect" => {
            let dir = directory()?;
            let entries = index(&dir)?;
            let version = lookup(&dir, &entries, reference(label)?)?;
            version.verify(io::sink())?;
            version.render(json)
        }
        [action] if action == "list" || action == "ls" => list(None, json),
        [action, name] if action == "list" || action == "ls" => {
            let name = name
                .to_str()
                .filter(|n| valid_name(n))
                .ok_or_else(|| CliError::usage("expected a module name"))?;
            list(Some(name), json)
        }
        _ => Err(CliError::usage(HELP)),
    }
}
