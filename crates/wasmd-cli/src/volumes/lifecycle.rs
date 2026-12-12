//! A volume belongs to the deployment that first created its directory.
//! Keep the owner outside the guest preopen and the lock outside the removable
//! directory, so deleting and recreating a volume cannot split its lock.
use super::{root, validate_name};
use crate::{CliError, deployment};
use std::{
    collections::BTreeMap,
    env, fs,
    io::{self, Write},
    path::{Component, Path, PathBuf},
};

const OWNER: &str = ".wasmd-owner";
const ALL_VOLUMES: &str = ".all";
pub(crate) const RULES: &str = "_WASMD_VOLUME_RULES";

#[derive(Clone, Copy, serde::Serialize, serde::Deserialize)]
pub(crate) enum Rule {
    Managed,
    External,
}

pub(crate) type Rules = BTreeMap<String, Rule>;

fn compose_context() -> Result<Option<(PathBuf, Rules)>, CliError> {
    if !deployment::is_child() {
        return Ok(None);
    }
    let Some(dir) = env::var_os(deployment::DIRECTORY) else {
        return Ok(None);
    };
    let rules = env::var(RULES).map_err(|e| CliError::input(e.to_string()))?;
    let rules = serde_json::from_str(&rules).map_err(|e| CliError::input(e.to_string()))?;
    Ok(Some((dir.into(), rules)))
}

fn lock_file(name: &str) -> Result<fs::File, CliError> {
    if name != ALL_VOLUMES {
        validate_name(name)?;
    }
    let locks = crate::config_dir()?.join("volume-locks");
    fs::create_dir_all(&locks)
        .and_then(|()| {
            fs::OpenOptions::new()
                .create(true)
                .truncate(false)
                .read(true)
                .write(true)
                .open(locks.join(name))
        })
        .map_err(|e| CliError::input(format!("cannot open lock for volume {name}: {e}")))
}

fn lease(name: &str) -> Result<fs::File, CliError> {
    let file = lock_file(name)?;
    fs4::FileExt::lock_shared(&file)
        .map_err(|e| CliError::input(format!("cannot lock volume {name}: {e}")))?;
    Ok(file)
}

// Either the bind or the managed root may be created after this check. Resolve
// existing links and preserve missing components, including paths through "..".
fn mount_location(path: &Path) -> io::Result<PathBuf> {
    match path.canonicalize() {
        Ok(path) => return Ok(path),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let mut resolved = PathBuf::new();
    for part in std::path::absolute(path)?.components() {
        match part {
            Component::ParentDir => {
                resolved.pop();
            }
            Component::Normal(name) => {
                resolved.push(name);
                match resolved.canonicalize() {
                    Ok(path) => resolved = path,
                    Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                    Err(e) => return Err(e),
                }
            }
            _ => resolved.push(part.as_os_str()),
        }
    }
    Ok(resolved)
}

// An explicit bind or --dir may point into or enclose named volumes.
pub(crate) fn bind_lease(path: &Path) -> Result<Option<fs::File>, CliError> {
    let Some(root) = root().ok().and_then(|p| mount_location(&p).ok()) else {
        return Ok(None);
    };
    let path = mount_location(path).map_err(|e| CliError::input(e.to_string()))?;
    if root.starts_with(&path) {
        return lease(ALL_VOLUMES).map(Some);
    }
    let Some(name) = path
        .strip_prefix(root)
        .ok()
        .and_then(|p| p.iter().next())
        .and_then(|name| name.to_str())
        .filter(|name| validate_name(name).is_ok())
    else {
        return Ok(None);
    };
    lease(name).map(Some)
}

// Include the volume name so moving a volume aside also retires its marker.
fn owner_id(project: &Path, dir: &Path) -> String {
    format!(
        "{}/{}",
        project
            .file_name()
            .expect("deployment hash")
            .to_string_lossy(),
        dir.file_name().expect("volume name").to_string_lossy()
    )
}

fn create_directory(path: &Path) -> io::Result<bool> {
    match fs::create_dir(path) {
        Ok(()) => Ok(true),
        Err(e)
            if e.kind() == io::ErrorKind::AlreadyExists
                && metadata(path)?.is_some_and(|m| m.is_dir()) =>
        {
            Ok(false)
        }
        Err(e) => Err(e),
    }
}

fn create_named(
    dir: &Path,
    data: &Path,
    owner: Option<&Path>,
    rule: Option<Rule>,
) -> io::Result<()> {
    if matches!(rule, Some(Rule::External)) && !data.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "external volume does not exist",
        ));
    }
    fs::create_dir_all(dir.parent().expect("volume root"))?;
    let fresh = create_directory(dir)?;
    create_directory(data)?;
    if let Some(owner) = owner {
        let marker = dir.join(OWNER);
        match rule {
            Some(Rule::Managed) if fresh => {
                fs::File::create_new(marker)?.write_all(owner_id(owner, dir).as_bytes())?;
            }
            // A later up may explicitly switch this project to external storage.
            Some(Rule::External) | None if owned_by(dir, owner)? => {
                if let Err(e) = fs::remove_file(marker) {
                    if e.kind() != io::ErrorKind::NotFound {
                        return Err(e);
                    }
                }
            }
            _ => {}
        }
    }
    Ok(())
}

/// Keep the returned files alive until the guest and its preopens have closed.
pub(crate) fn create(
    mounts: &[(String, PathBuf)],
    automatic_data: bool,
) -> Result<Vec<fs::File>, CliError> {
    let context = compose_context()?;
    let mut leases = Vec::new();
    for (index, (guest, host)) in mounts.iter().enumerate() {
        if mounts[..index]
            .iter()
            .any(|(previous, _)| previous == guest)
        {
            return Err(CliError::usage(format!("duplicate volume target {guest}")));
        }
        let error = |e: io::Error| CliError::input(format!("{}: {e}", host.display()));
        if host.ends_with("_data") && host.parent().and_then(Path::parent) == Some(&root()?) {
            let dir = host.parent().expect("volume directory");
            let name = dir
                .file_name()
                .and_then(|s| s.to_str())
                .ok_or_else(|| CliError::input("invalid volume name"))?;
            leases.push(lease(name)?);
            let owner = context.as_ref().map(|(dir, _)| dir.as_path());
            let rule = if automatic_data && guest == "/data" {
                Some(Rule::Managed)
            } else {
                context
                    .as_ref()
                    .and_then(|(_, rules)| rules.get(guest).copied())
            };
            create_named(dir, host, owner, rule).map_err(error)?;
        } else {
            leases.extend(bind_lease(host)?);
            fs::create_dir_all(host).map_err(error)?;
        }
    }
    Ok(leases)
}

// Do not follow a replacement symlink or a Windows junction during cleanup.
fn metadata(path: &Path) -> io::Result<Option<fs::Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            #[cfg(windows)]
            if std::os::windows::fs::MetadataExt::file_attributes(&meta) & 0x400 != 0 {
                return Ok(None);
            }
            Ok(Some(meta))
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn owned_by(dir: &Path, project: &Path) -> io::Result<bool> {
    if !metadata(dir)?.is_some_and(|m| m.is_dir()) {
        return Ok(false);
    }
    let marker = dir.join(OWNER);
    let key = owner_id(project, dir);
    if !metadata(&marker)?.is_some_and(|m| m.is_file() && m.len() == key.len() as u64) {
        return Ok(false);
    }
    match fs::read(marker) {
        Ok(value) => Ok(value == key.as_bytes()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

#[derive(Default)]
pub(crate) struct Cleanup {
    pub(super) candidates: Vec<String>,
    pub(crate) removed: Vec<String>,
    pub(crate) in_use: Vec<String>,
}

// A bind mount is still a directory to remove_dir_all, even if it exposes
// unrelated host data. Linux mountinfo also lists mounts on the same device.
#[cfg(target_os = "linux")]
fn contains_mount(dir: &Path) -> io::Result<bool> {
    use std::os::unix::ffi::OsStrExt;
    let mut prefix = Vec::new();
    for &byte in dir.canonicalize()?.as_os_str().as_bytes() {
        match byte {
            b' ' => prefix.extend_from_slice(br"\040"),
            b'\t' => prefix.extend_from_slice(br"\011"),
            b'\n' => prefix.extend_from_slice(br"\012"),
            b'\\' => prefix.extend_from_slice(br"\134"),
            _ => prefix.push(byte),
        }
    }
    let mounts = fs::read("/proc/self/mountinfo")?;
    Ok(mounts
        .split(|b| *b == b'\n')
        .filter_map(|line| line.split(|b| *b == b' ').nth(4))
        .any(|mount| {
            mount
                .strip_prefix(prefix.as_slice())
                .is_some_and(|rest| rest.is_empty() || rest.starts_with(b"/"))
        }))
}

#[derive(Clone, Copy)]
pub(super) enum Scope<'a> {
    Project(&'a Path),
    Automatic,
    All,
    Names(&'a std::collections::BTreeSet<String>),
}

impl Scope<'_> {
    fn includes(self, name: &str, dir: &Path) -> io::Result<bool> {
        Ok(match self {
            Self::Project(project) => owned_by(dir, project)?,
            // Older releases left no marker on implicit HTTP data volumes.
            Self::Automatic => name.strip_prefix("run-").is_some_and(|suffix| {
                suffix.len() == 24
                    && suffix
                        .bytes()
                        .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
            }),
            Self::All => true,
            Self::Names(names) => names.contains(name),
        })
    }
}

/// Called with the project lock held, including after a previous plain down.
pub(crate) fn remove_unused(project: &Path) -> Result<Cleanup, CliError> {
    clean(Scope::Project(project), false)
}

// Acquire every named target before an explicit multi-volume rm. A missing or
// busy name must not leave an earlier volume deleted. Previews never create locks.
fn reserve(name: &str, preview: bool, locks: &mut Vec<fs::File>) -> Result<bool, CliError> {
    let lock = if preview {
        let path = crate::config_dir()?.join("volume-locks").join(name);
        match fs::File::open(path) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(true),
            Err(e) => {
                return Err(CliError::input(format!(
                    "cannot inspect lock for volume {name}: {e}"
                )));
            }
        }
    } else {
        lock_file(name)?
    };
    match fs4::FileExt::try_lock(&lock) {
        Ok(()) => {}
        Err(fs4::TryLockError::WouldBlock) => return Ok(false),
        Err(e) => return Err(CliError::input(format!("cannot lock volume {name}: {e}"))),
    }
    if !preview {
        locks.push(lock);
    }
    Ok(true)
}

fn check_layout(dir: &Path) -> io::Result<bool> {
    if !metadata(dir)?.is_some_and(|m| m.is_dir())
        || !metadata(&dir.join("_data"))?.is_some_and(|m| m.is_dir())
    {
        return Ok(false);
    }
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_name() != OWNER && entry.file_name() != "_data" {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("unexpected entry {}", entry.path().display()),
            ));
        }
    }
    Ok(true)
}

pub(super) fn clean(scope: Scope<'_>, preview: bool) -> Result<Cleanup, CliError> {
    let mut cleanup = Cleanup::default();
    let root = root()?;
    let error = |e: io::Error| CliError::input(format!("{}: {e}", root.display()));
    if !metadata(&root).map_err(error)?.is_some_and(|m| m.is_dir()) {
        if let Scope::Names(names) = scope {
            return Err(CliError::input(format!(
                "volume {} does not exist",
                names.first().expect("nonempty names")
            )));
        }
        return Ok(cleanup);
    }
    let mut locks = Vec::new();
    let root_free = reserve(ALL_VOLUMES, preview, &mut locks)?;
    for entry in fs::read_dir(&root).map_err(error)? {
        let entry = entry.map_err(error)?;
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        let dir = entry.path();
        let error = |e: io::Error| CliError::input(format!("cannot clean volume {name}: {e}"));
        if validate_name(&name).is_err()
            || !scope.includes(&name, &dir).map_err(error)?
            || !metadata(&dir).map_err(error)?.is_some_and(|m| m.is_dir())
        {
            continue;
        }
        if !root_free || !reserve(&name, preview, &mut locks)? {
            cleanup.in_use.push(name);
            continue;
        }
        if !scope.includes(&name, &dir).map_err(error)? || !check_layout(&dir).map_err(error)? {
            continue;
        }
        #[cfg(target_os = "linux")]
        if contains_mount(&dir).map_err(error)? {
            cleanup.in_use.push(name);
            continue;
        }
        cleanup.candidates.push(name);
    }
    cleanup.candidates.sort();
    cleanup.in_use.sort();
    if let Scope::Names(names) = scope {
        if let Some(name) = cleanup.in_use.first() {
            return Err(CliError::input(format!("volume {name} is in use")));
        }
        if let Some(name) = names
            .iter()
            .find(|n| cleanup.candidates.binary_search(n).is_err())
        {
            return Err(CliError::input(format!(
                "volume {name} does not exist or is not a regular volume"
            )));
        }
    }
    if !preview {
        for name in cleanup.candidates.drain(..) {
            let dir = root.join(&name);
            // Keep the volume directory itself as the traversal root to avoid
            // following a substituted link. Never delete a host path from YAML.
            fs::remove_dir_all(&dir)
                .map_err(|e| CliError::input(format!("cannot remove volume {name}: {e}")))?;
            cleanup.removed.push(name);
        }
    }
    Ok(cleanup)
}
