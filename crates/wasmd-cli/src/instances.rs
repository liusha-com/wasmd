//! Global instance discovery and control. Compose supervises each guest, so only
//! standalone commands and HTTP servers need their own lifetime records.
pub(crate) mod control;
pub(crate) mod logs;
pub(crate) mod output;

pub(crate) use output::Lease;

use crate::{CliError, config_dir, deployment};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use std::{
    ffi::{OsStr, OsString},
    fs, io,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

pub(crate) type Shutdown = Option<Arc<dyn Fn() + Send + Sync>>;

const HELP: &str = "\
Usage: wasmd ps [-a|--all] [-q|--quiet] [--json]
       wasmd compose [-f FILE] ps [-a|--all] [-q|--quiet] [--json]

List standalone runs and Compose services across projects. The global table
shows project/service names usable with logs, stop and rm. Compose lists only the
selected manifest's services.
  -a, --all     Include exited, failed and stopped instances
  -q, --quiet   Only display instance IDs";

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Instance {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) project: Option<String>,
    pub(crate) module: String,
    pub(crate) pid: Option<u32>,
    pub(crate) status: String,
    pub(crate) ports: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) exit_code: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) reason: Option<String>,
    // Compose appends several generations to the same service log.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) log_start: Option<u64>,
}

impl Instance {
    pub(crate) fn service(generation: &str, project: &str, name: &str, module: &str) -> Self {
        let hash = Sha256::digest(format!("{generation}/{name}"));
        Self {
            id: hex::encode(&hash[..6]),
            name: name.to_owned(),
            project: Some(project.to_owned()),
            module: module_name(Path::new(module)),
            pid: None,
            status: "pending".into(),
            ports: None,
            exit_code: None,
            reason: None,
            log_start: None,
        }
    }
}

// Instance records never include guest arguments, credentials, environment or absolute paths.
pub(crate) fn module_name(path: &Path) -> String {
    // A single-letter module name looks like a drive prefix on Windows.
    if let Some(reference) = path.to_str().filter(|s| crate::modules::is_reference(s)) {
        return reference.to_owned();
    }
    path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .replace(char::is_control, "?")
}

/// The OS releases the shared lock even on Ctrl+C, a trap or a forced kill.
/// An unlocked record is history only. PIDs can be reused.
pub(crate) fn track(
    path: &Path,
    ports: Option<String>,
    shutdown: Shutdown,
) -> Option<(Lease, String)> {
    if deployment::is_child() {
        return None;
    }
    // A read-only home must not prevent an otherwise valid local invocation.
    match register(path, ports, shutdown) {
        Ok(instance) => Some(instance),
        Err(error) => {
            eprintln!("wasmd: instance will not appear in ps: {}", error.message);
            None
        }
    }
}

pub(crate) fn register(
    path: &Path,
    ports: Option<String>,
    shutdown: Shutdown,
) -> Result<(Lease, String), CliError> {
    #[derive(Serialize)]
    struct Record<'a> {
        #[serde(flatten)]
        instance: &'a Instance,
        control: control::Control,
    }
    let root = config_dir()?.join("instances");
    let error = |e: io::Error| CliError::input(format!("cannot record Wasm instance: {e}"));
    fs::create_dir_all(&root).map_err(error)?;
    let mut bytes = [0; 6];
    getrandom::fill(&mut bytes).map_err(|e| CliError::input(e.to_string()))?;
    let module = module_name(path);
    let instance = Instance {
        id: hex::encode(bytes),
        name: if path.to_str().is_some_and(crate::modules::is_reference) {
            module.split(':').next().unwrap_or_default().to_owned()
        } else {
            path.file_stem()
                .unwrap_or_default()
                .to_string_lossy()
                .replace(char::is_control, "?")
        },
        project: None,
        module,
        pid: Some(std::process::id()),
        status: "running".into(),
        ports,
        exit_code: None,
        reason: None,
        log_start: None,
    };
    let file = tempfile::NamedTempFile::new_in(&root).map_err(error)?;
    let record = Record {
        control: control::Control::standalone(instance.id.clone(), shutdown).map_err(error)?,
        instance: &instance,
    };
    serde_json::to_writer(file.as_file(), &record).map_err(|e| CliError::input(e.to_string()))?;
    fs4::FileExt::lock_shared(file.as_file()).map_err(error)?;
    let lease = file
        .persist_noclobber(root.join(format!("{}.json", instance.id)))
        .map_err(|e| error(e.error))?;
    let log = root.join(format!("{}.log", instance.id));
    Ok((Lease::new(lease, &log), instance.id))
}

pub(crate) fn standalone(path: &Path) -> io::Result<Instance> {
    let file = fs::OpenOptions::new().read(true).write(true).open(path)?;
    let mut instance: Instance = serde_json::from_reader(&file)?;
    if path.file_stem().and_then(|s| s.to_str()) != Some(&instance.id) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "mismatched instance ID",
        ));
    }
    match fs4::FileExt::try_lock(&file) {
        Ok(()) => {
            instance.status = "exited".into();
            instance.ports = None;
            instance.pid = None;
        }
        Err(fs4::TryLockError::WouldBlock) => {}
        Err(e) => return Err(io::Error::other(e.to_string())),
    }
    Ok(instance)
}

fn list() -> Result<Vec<(Instance, Origin)>, CliError> {
    let config = config_dir()?;
    let mut rows = Vec::new();
    for folder in ["deployments", "instances"] {
        let dir = config.join(folder);
        let error = |e: io::Error| CliError::input(format!("{}: {e}", dir.display()));
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(error(e)),
        };
        for entry in entries {
            let entry = entry.map_err(error)?;
            let path = entry.path();
            let kind = entry.file_type().map_err(error)?;
            let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            if folder == "deployments" {
                if !kind.is_dir()
                    || name.len() != 64
                    || !name.bytes().all(|b| b.is_ascii_hexdigit())
                {
                    continue;
                }
                match deployment::processes::instances(&path) {
                    Ok(items) => rows.extend(
                        items
                            .into_values()
                            .map(|item| (item, Origin::Project(path.clone()))),
                    ),
                    Err(e) => eprintln!("wasmd: skipping deployment {name}: {e}"),
                }
            } else if kind.is_file()
                && name
                    .strip_suffix(".json")
                    .is_some_and(|s| s.len() == 12 && s.bytes().all(|b| b.is_ascii_hexdigit()))
            {
                match standalone(&path) {
                    Ok(instance) => rows.push((instance, Origin::Standalone(path))),
                    Err(e) => eprintln!("wasmd: skipping instance {name}: {e}"),
                }
            }
        }
    }
    Ok(rows)
}

#[derive(Default)]
pub(crate) struct PsOptions {
    all: bool,
    quiet: bool,
    help: bool,
}

impl PsOptions {
    pub(crate) fn flag(&mut self, arg: &OsStr) -> Result<(), CliError> {
        match arg.to_str() {
            Some("-a" | "--all") => self.all = true,
            Some("-q" | "--quiet") => self.quiet = true,
            Some("-aq" | "-qa") => {
                self.all = true;
                self.quiet = true;
            }
            Some("-h" | "--help") => self.help = true,
            _ => {
                return Err(CliError::usage(format!(
                    "unexpected ps option {:?}\n{HELP}",
                    arg.to_string_lossy()
                )));
            }
        }
        Ok(())
    }

    pub(crate) fn run(&self, project: Option<&Path>, json: bool) -> Result<String, CliError> {
        if self.help {
            return Ok(HELP.to_owned());
        }
        let rows = match project {
            Some(manifest) => {
                let dir = deployment::processes::project_dir(manifest).map_err(CliError::input)?;
                deployment::processes::instances(&dir)
                    .map_err(CliError::input)?
                    .into_values()
                    .collect()
            }
            None => list()?.into_iter().map(|(row, _)| row).collect(),
        };
        Ok(self.render(rows, json, project.is_none()))
    }

    fn render(&self, mut rows: Vec<Instance>, json: bool, global: bool) -> String {
        rows.retain(|row| self.all || row.status == "running");
        rows.sort_by(|a, b| (&a.name, &a.id).cmp(&(&b.name, &b.id)));
        if self.quiet {
            let ids = rows.into_iter().map(|row| row.id).collect::<Vec<_>>();
            return if json {
                serde_json::json!({"command":"ps","instances":ids}).to_string()
            } else {
                ids.join("\n")
            };
        }
        if json {
            // Project membership is retained in the state files for stop and rm.
            let instances = rows
                .into_iter()
                .map(|row| {
                    let mut result = serde_json::json!({
                        "id": row.id,
                        "name": row.name,
                        "module": row.module,
                        "pid": row.pid,
                        "status": row.status,
                        "ports": row.ports,
                    });
                    if row.status == "failed" {
                        result["exit_code"] = row.exit_code.into();
                        result["reason"] = row.reason.into();
                    }
                    result
                })
                .collect::<Vec<_>>();
            return serde_json::json!({"command":"ps","instances":instances}).to_string();
        }
        let mut lines = vec![format!(
            "{:<12}  {:<16} {:<20} {:<8} {:<10} PORTS",
            "INSTANCE ID", "NAME", "MODULE", "PID", "STATUS"
        )];
        for row in rows {
            let name = match row.project {
                Some(project) if global => format!("{project}/{}", row.name),
                _ => row.name,
            };
            lines.push(format!(
                "{:<12}  {:<16} {:<20} {:<8} {:<10} {}",
                row.id,
                name,
                row.module,
                row.pid.map_or_else(|| "-".into(), |id| id.to_string()),
                row.status,
                row.ports.as_deref().unwrap_or("-")
            ));
        }
        lines.join("\n")
    }
}

pub(crate) fn command(args: &[OsString], json: bool) -> Result<String, CliError> {
    let mut options = PsOptions::default();
    for arg in args {
        options.flag(arg)?;
    }
    options.run(None, json)
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Action {
    Stop(u32),
    Remove,
    ForceRemove,
}

impl Action {
    pub(crate) fn wait_limit(self) -> Duration {
        let seconds = match self {
            Self::Stop(seconds) => u64::from(seconds),
            Self::Remove | Self::ForceRemove => 0,
        };
        Duration::from_secs(seconds + 5)
    }

    pub(crate) fn check(self, instance: &Instance) -> Result<(), String> {
        if self == Self::Remove
            && matches!(instance.status.as_str(), "running" | "starting" | "pending")
        {
            return Err(format!(
                "instance {} is {}, stop it first or use rm -f",
                instance.id, instance.status
            ));
        }
        Ok(())
    }
}

enum Origin {
    Project(PathBuf),
    Standalone(PathBuf),
}

fn resolve<'a>(
    rows: &'a [(Instance, Origin)],
    target: &str,
) -> Result<&'a (Instance, Origin), CliError> {
    if let Some(row) = rows.iter().find(|(item, _)| item.id == target) {
        return Ok(row);
    }
    let named = |item: &Instance| {
        item.name == target
            || target.split_once('/').is_some_and(|(project, name)| {
                item.project.as_deref() == Some(project) && item.name == name
            })
    };
    let use_name = rows.iter().any(|(item, _)| named(item));
    let mut matches = rows.iter().filter(|(item, _)| {
        if use_name {
            named(item)
        } else {
            item.id.starts_with(target)
        }
    });
    let first = matches
        .next()
        .ok_or_else(|| CliError::input(format!("no such instance: {target}")))?;
    if matches.next().is_some() {
        return Err(CliError::input(format!(
            "ambiguous instance {target:?}, specify a unique ID or project/service"
        )));
    }
    Ok(first)
}

fn manage_standalone(path: &Path, id: &str, action: Action) -> Result<(), String> {
    let mut item = standalone(path).map_err(|e| e.to_string())?;
    if item.id != id {
        return Err("instance changed during lookup".into());
    }
    action.check(&item)?;
    if item.status == "running" {
        let reply = control::send(path, id, action);
        let start = std::time::Instant::now();
        loop {
            item = standalone(path).map_err(|e| e.to_string())?;
            if item.status != "running" {
                break;
            }
            reply.as_ref().map_err(Clone::clone)?;
            if start.elapsed() >= action.wait_limit() {
                return Err(format!("timed out stopping instance {id}"));
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    if !matches!(action, Action::Stop(_)) {
        match fs::remove_file(path.with_extension("log")) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("cannot remove instance log {id}: {e}")),
        }
        fs::remove_file(path).map_err(|e| format!("cannot remove instance {id}: {e}"))?;
    }
    Ok(())
}

pub(crate) fn manage(command: &str, args: &[OsString], json: bool) -> Result<String, CliError> {
    let stop = command == "stop";
    let usage = if stop {
        "Usage: wasmd stop [-t|--timeout SECONDS] TARGET [TARGET...]\nStop instances and retain their records. HTTP requests may drain for 10 seconds by default."
    } else {
        "Usage: wasmd rm [-f|--force] TARGET [TARGET...]\nRemove stopped instances. Use --force to stop and remove running instances. Volumes are retained."
    };
    let help = format!("{usage}\nTARGET is an ID, unique ID prefix, name or project/service.");
    let mut args = args.iter();
    let mut force = false;
    let mut timeout = None;
    let mut targets = Vec::new();
    let mut positional = false;
    while let Some(arg) = args.next() {
        let arg = arg
            .to_str()
            .ok_or_else(|| CliError::usage("expected a UTF-8 instance target"))?;
        if positional || !arg.starts_with('-') {
            if arg.is_empty() {
                return Err(CliError::usage(help));
            }
            targets.push(arg);
            continue;
        }
        match arg {
            "--" => positional = true,
            "--help" | "-h" => return Ok(help),
            "-f" | "--force" if !stop => force = true,
            flag if stop
                && timeout.is_none()
                && (matches!(flag, "-t" | "--timeout") || flag.starts_with("--timeout=")) =>
            {
                let value = flag
                    .strip_prefix("--timeout=")
                    .or_else(|| args.next()?.to_str());
                timeout = Some(value.and_then(|s| s.parse::<u32>().ok()).ok_or_else(|| {
                    CliError::usage("--timeout requires a nonnegative number of seconds")
                })?);
            }
            _ => {
                return Err(CliError::usage(format!(
                    "unexpected option {arg:?}\n{help}"
                )));
            }
        }
    }
    if targets.is_empty() {
        return Err(CliError::usage(help));
    }
    let action = if stop {
        Action::Stop(timeout.unwrap_or(10))
    } else if force {
        Action::ForceRemove
    } else {
        Action::Remove
    };
    // Resolve the entire command before touching any service. Never retarget
    // another generation if a project is restarted during the operation.
    let rows = list()?;
    let mut selected = Vec::new();
    let mut ids = Vec::new();
    for target in targets {
        let (item, origin) = resolve(&rows, target)?;
        action.check(item).map_err(CliError::input)?;
        if !ids.contains(&item.id.as_str()) {
            selected.push((item, origin));
            ids.push(item.id.as_str());
        }
    }
    // Serialize with restore, but still allow shutdown if the list is unreadable.
    let mut registry = crate::autostart::Registry::active();
    for (item, origin) in selected {
        match origin {
            Origin::Standalone(path) => manage_standalone(path, &item.id, action),
            Origin::Project(dir) => deployment::processes::manage(dir, &item.id, action),
        }
        .map_err(|e| CliError::input(format!("{}: {e}", item.id)))?;
        if let Ok(Some(registry)) = &mut registry {
            match origin {
                Origin::Standalone(_) => registry.forget_run(&item.id)?,
                Origin::Project(dir) => registry.forget_project(dir, Some(&item.name))?,
            }
        }
    }
    registry?;
    Ok(if json {
        serde_json::json!({"command": command, "instances": ids}).to_string()
    } else {
        ids.join("\n")
    })
}
