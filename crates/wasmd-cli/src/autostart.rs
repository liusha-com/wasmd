//! Opt-in boot registration. Only the launcher commits a record, after the
//! listener is ready and before acknowledging the detached child.
#[cfg(target_os = "linux")]
#[path = "autostart/linux.rs"]
mod platform;
#[cfg(windows)]
#[path = "autostart/windows.rs"]
mod platform;

use crate::{CliError, config_dir, daemon, deployment::processes, instances, launch};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    collections::BTreeSet,
    env,
    ffi::OsString,
    fs, io,
    path::{Path, PathBuf},
};

#[cfg(windows)]
pub(crate) static BOOT_CONFIG: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

const EXIT_PARTIAL_RESTORE: i32 = 8;
const HELP: &str = "\
Usage: wasmd autostart COMMAND [--json]

  enable             Install a boot hook and remember detached HTTP services and the API daemon
  enable --external  Only record services. Arrange to run 'wasmd autostart restore' at boot
  status             Show registration and the saved services
  restore            Start missing services without duplicating live ones
  disable            Remove the hook and clear the list, leaving current services running

Enable before run -d, compose up -d or daemon -d. Stop, rm and compose down
remove service entries. Daemon stop removes only the daemon entry.
Standalone arguments, including literal -e values, are saved in the private
configuration directory. Compose rereads the manifest and its env files.";

#[cfg(any(target_os = "linux", windows))]
fn key(config: &Path) -> String {
    use sha2::{Digest as _, Sha256};
    hex::encode(&Sha256::digest(config.as_os_str().as_encoded_bytes())[..8])
}

#[cfg(not(any(target_os = "linux", windows)))]
mod platform {
    use super::{CliError, Path};
    pub(super) fn enable(_: &Path, _: &Path) -> Result<(), CliError> {
        Err(CliError::input(
            "no native boot hook, use enable --external",
        ))
    }
    pub(super) fn disable(_: &Path) -> Result<(), CliError> {
        Err(CliError::input("no native boot hook"))
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
enum Entry {
    Daemon(daemon::Settings),
    Run {
        id: String,
        module: String,
        directory: PathBuf,
        #[serde(deserialize_with = "saved_arguments")]
        arguments: Vec<OsString>,
    },
    Compose {
        manifest: PathBuf,
        services: BTreeSet<String>,
    },
}

// Only private boot records can contain retired switches. Reuse CLI argument
// boundaries so matching option values and guest arguments survive unchanged.
fn saved_arguments<'de, D: serde::Deserializer<'de>>(de: D) -> Result<Vec<OsString>, D::Error> {
    let saved = Vec::<OsString>::deserialize(de)?;
    let input = std::iter::once(OsString::from("run")).chain(saved);
    let (mut args, _) = crate::cli_arguments(input, |option| {
        !matches!(option, "--workers" | "--queue-capacity" | "--fuel")
    });
    args.remove(0);
    Ok(args)
}

impl Entry {
    fn summary(&self) -> serde_json::Value {
        match self {
            Self::Daemon(settings) => settings.summary(),
            Self::Run { id, module, .. } => json!({"kind":"run","id":id,"module":module}),
            Self::Compose { manifest, services } => {
                json!({"kind":"compose","file":manifest,"services":services})
            }
        }
    }

    fn label(&self) -> String {
        match self {
            Self::Daemon(settings) => format!("daemon {}", settings.address()),
            Self::Run { id, module, .. } => format!("run {id} {module}"),
            Self::Compose { manifest, services } => format!(
                "compose {} ({})",
                manifest.display(),
                services.iter().cloned().collect::<Vec<_>>().join(", ")
            ),
        }
    }
}

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct State {
    external: bool,
    entries: Vec<Entry>,
}

impl State {
    fn status(&self, enabled: bool, json: bool) -> String {
        if json {
            return json!({
                "command":"autostart",
                "enabled":enabled,
                "external":self.external,
                "entries":self.entries.iter().map(Entry::summary).collect::<Vec<_>>()
            })
            .to_string();
        }
        let mode = if !enabled {
            "disabled"
        } else if self.external {
            "enabled (external boot manager)"
        } else {
            "enabled"
        };
        let mut lines = vec![format!("Autostart {mode}")];
        lines.extend(self.entries.iter().map(Entry::label));
        lines.join("\n")
    }
}

fn storage_error(error: impl std::fmt::Display) -> CliError {
    CliError::input(format!("cannot access autostart state: {error}"))
}

// Keep the lock in a separate file. Replacing state.json must never release it.
pub(crate) struct Registry {
    _lock: fs::File,
    file: PathBuf,
    state: State,
}

impl Registry {
    pub(crate) fn active() -> Result<Option<Self>, CliError> {
        Self::open(false)
    }

    fn open(create: bool) -> Result<Option<Self>, CliError> {
        let dir = config_dir()?.join("autostart");
        let file = dir.join("state.json");
        if create {
            let mut builder = fs::DirBuilder::new();
            builder.recursive(true);
            #[cfg(unix)]
            std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
            builder.create(&dir).map_err(storage_error)?;
        } else if !file.try_exists().map_err(storage_error)? {
            return Ok(None);
        }
        let lock = fs::File::options()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(dir.join("lock"))
            .map_err(storage_error)?;
        fs4::FileExt::lock(&lock).map_err(storage_error)?;
        let state = match fs::File::open(&file) {
            Ok(f) => serde_json::from_reader(f)
                .map_err(|_| CliError::input("invalid autostart/state.json"))?,
            Err(e) if e.kind() == io::ErrorKind::NotFound && create => State::default(),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(storage_error(e)),
        };
        Ok(Some(Self {
            _lock: lock,
            file,
            state,
        }))
    }

    fn save(&self) -> Result<(), CliError> {
        let tmp = tempfile::NamedTempFile::new_in(self.file.parent().expect("registry directory"))
            .map_err(storage_error)?;
        serde_json::to_writer(tmp.as_file(), &self.state).map_err(storage_error)?;
        tmp.as_file().sync_all().map_err(storage_error)?;
        tmp.persist(&self.file)
            .map_err(|e| storage_error(e.error))?;
        Ok(())
    }

    pub(crate) fn remember_daemon(&mut self, settings: &daemon::Settings) -> Result<(), CliError> {
        self.state
            .entries
            .retain(|entry| !matches!(entry, Entry::Daemon(_)));
        self.state
            .entries
            .insert(0, Entry::Daemon(settings.clone()));
        self.save()
    }

    pub(crate) fn forget_daemon(&mut self) -> Result<(), CliError> {
        let before = self.state.entries.len();
        self.state
            .entries
            .retain(|entry| !matches!(entry, Entry::Daemon(_)));
        if self.state.entries.len() != before {
            self.save()?;
        }
        Ok(())
    }

    pub(crate) fn forget_run(&mut self, id: &str) -> Result<(), CliError> {
        let before = self.state.entries.len();
        self.state
            .entries
            .retain(|entry| !matches!(entry, Entry::Run { id: saved, .. } if saved == id));
        if self.state.entries.len() != before {
            self.save()?;
        }
        Ok(())
    }

    pub(crate) fn forget_project(
        &mut self,
        dir: &Path,
        service: Option<&str>,
    ) -> Result<(), CliError> {
        let mut changed = false;
        self.state.entries.retain_mut(|entry| {
            if let Entry::Compose { manifest, services } = entry {
                if processes::project_key(manifest).as_os_str()
                    == dir.file_name().unwrap_or_default()
                {
                    if let Some(name) = service {
                        changed |= services.remove(name);
                        return !services.is_empty();
                    }
                    changed = true;
                    return false;
                }
            }
            true
        });
        if changed {
            self.save()?;
        }
        Ok(())
    }
}

fn live(id: &str) -> Result<bool, CliError> {
    if id.len() != 12 || !id.bytes().all(|c| c.is_ascii_hexdigit()) {
        return Err(CliError::input("invalid autostart instance ID"));
    }
    let path = config_dir()?.join("instances").join(format!("{id}.json"));
    match instances::standalone(&path) {
        Ok(item) => Ok(item.status == "running"),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(storage_error(e)),
    }
}

pub(crate) fn remember_run(module: &Path, args: &[OsString], id: &str) -> Result<(), CliError> {
    let Some(mut registry) = Registry::active()? else {
        return Ok(());
    };
    let directory = env::current_dir().map_err(storage_error)?;
    let entry = Entry::Run {
        id: id.to_owned(),
        module: crate::instances::module_name(module),
        directory: directory.clone(),
        arguments: args.to_vec(),
    };
    // A manual relaunch after a crash supersedes the previous instance. Two
    // live runs may legitimately use identical arguments with ephemeral ports.
    for old in &mut registry.state.entries {
        if let Entry::Run {
            id,
            directory: cwd,
            arguments,
            ..
        } = old
        {
            if *cwd == directory && arguments == args && !live(id)? {
                *old = entry;
                return registry.save();
            }
        }
    }
    registry.state.entries.push(entry);
    registry.save()
}

pub(crate) fn remember_project(manifest: &Path, dir: &Path) -> Result<(), CliError> {
    let Some(mut registry) = Registry::active()? else {
        return Ok(());
    };
    let services: BTreeSet<_> = processes::instances(dir)
        .map_err(CliError::input)?
        .into_iter()
        .filter_map(|(name, item)| item.ports.map(|_| name))
        .collect();
    registry.state.entries.retain(
        |entry| !matches!(entry, Entry::Compose {manifest: saved, ..} if saved == manifest),
    );
    if !services.is_empty() {
        registry.state.entries.push(Entry::Compose {
            manifest: manifest.to_owned(),
            services,
        });
    }
    registry.save()
}

impl Registry {
    fn restore_one(&mut self, index: usize) -> Result<bool, CliError> {
        match self.state.entries[index].clone() {
            Entry::Daemon(settings) => {
                if daemon::running()? {
                    return Ok(false);
                }
                // Restore already holds the registry lock. The child only
                // binds the listener and acknowledges startup.
                settings.detach(|| Ok(()))?;
            }
            Entry::Run {
                id,
                directory,
                arguments,
                ..
            } => {
                if live(&id)? {
                    return Ok(false);
                }
                launch::detach(&arguments, Some(&directory), |new_id| {
                    if let Entry::Run { id, .. } = &mut self.state.entries[index] {
                        new_id.clone_into(id);
                    }
                    self.save()
                })?;
            }
            Entry::Compose { manifest, services } => {
                if processes::is_running(&manifest).map_err(CliError::input)? {
                    return Ok(false);
                }
                processes::detach(&manifest, Some(&services)).map_err(CliError::input)?;
            }
        }
        Ok(true)
    }

    fn restore(&mut self, json: bool) -> Result<String, CliError> {
        let mut started = 0;
        let mut running = 0;
        let mut failed = Vec::new();
        for index in 0..self.state.entries.len() {
            match self.restore_one(index) {
                Ok(true) => started += 1,
                Ok(false) => running += 1,
                // Child errors can contain expanded configuration or guest data.
                Err(_) => failed.push(self.state.entries[index].label()),
            }
        }
        let summary = format!(
            "Autostart started {started}, already running {running}, failed {}",
            failed.len()
        );
        if !failed.is_empty() {
            return Err(CliError::new(
                "WASMD_CLI_RESTORE",
                "autostart",
                format!("{summary}: {}", failed.join(", ")),
                EXIT_PARTIAL_RESTORE,
            ));
        }
        Ok(if json {
            json!({"command":"autostart restore","started":started,"running":running,"failed":0})
                .to_string()
        } else {
            summary
        })
    }
}

fn enable(external: bool, json: bool) -> Result<String, CliError> {
    let mut registry = Registry::open(true)?.expect("created registry");
    let enabled = registry.file.try_exists().map_err(storage_error)?;
    let installed = enabled && !registry.state.external;
    // Derive the same hook name through symlinks and relative config paths.
    let config = config_dir()?.canonicalize().map_err(storage_error)?;
    if external {
        if installed {
            return Err(CliError::usage(
                "disable the installed boot hook before using --external",
            ));
        }
    } else {
        platform::enable(&config, &env::current_exe().map_err(storage_error)?)?;
    }
    registry.state.external = external;
    if let Err(error) = registry.save() {
        if !external && !installed {
            let _ = platform::disable(&config);
        }
        return Err(error);
    }
    let mut output = registry.state.status(true, json);
    if !json {
        output.push_str("\nFuture detached HTTP services and the API daemon will be saved. Standalone arguments include literal -e values.");
    }
    Ok(output)
}

pub(crate) fn command(args: &[OsString], json: bool) -> Result<String, CliError> {
    match args {
        [action] if action == "--help" || action == "-h" || action == "help" => {
            return Ok(HELP.into());
        }
        [action] if action == "enable" => return enable(false, json),
        [action, flag] if action == "enable" && flag == "--external" => return enable(true, json),
        [action] if action == "restore" || action == "status" || action == "disable" => {}
        #[cfg(windows)]
        [action, flag, path]
            if action == "restore" && flag == "--config" && Path::new(path).is_absolute() =>
        {
            BOOT_CONFIG
                .set(PathBuf::from(path))
                .map_err(|_| CliError::input("boot configuration already set"))?;
        }
        _ => return Err(CliError::usage(HELP)),
    }
    let Some(mut registry) = Registry::active()? else {
        if args[0] == "restore" {
            return Err(CliError::input("autostart is disabled"));
        }
        return Ok(State::default().status(false, json));
    };
    if args[0] == "restore" {
        return registry.restore(json);
    }
    if args[0] == "disable" {
        if !registry.state.external {
            platform::disable(&config_dir()?.canonicalize().map_err(storage_error)?)?;
        }
        fs::remove_file(&registry.file).map_err(storage_error)?;
        return Ok(State::default().status(false, json));
    }
    Ok(registry.state.status(true, json))
}

#[test]
fn restored_arguments_preserve_values_and_guest_options() {
    fn args(text: &str) -> Vec<OsString> {
        text.split_whitespace().map(OsString::from).collect()
    }
    for (saved, expected) in [
        (
            "-d --workers 2 --wasi-arg --workers app.wasm --queue-capacity 4 -- --workers 3",
            "-d --wasi-arg --workers app.wasm -- --workers 3",
        ),
        (
            "-d app.wasm --cpus 1 guest --queue-capacity 4",
            "-d app.wasm --cpus 1 guest --queue-capacity 4",
        ),
        (
            "-d app.wasm --fuel 9 --timeout-ms 500 --wasi-arg --fuel -- --fuel 10",
            "-d app.wasm --timeout-ms 500 --wasi-arg --fuel -- --fuel 10",
        ),
    ] {
        let entry = Entry::Run {
            id: "test".into(),
            module: "app.wasm".into(),
            directory: PathBuf::from("."),
            arguments: args(saved),
        };
        let json = serde_json::to_vec(&entry).unwrap();
        let Entry::Run { arguments, .. } = serde_json::from_slice::<Entry>(&json).unwrap() else {
            unreachable!()
        };
        assert_eq!(arguments, args(expected));
    }
}
