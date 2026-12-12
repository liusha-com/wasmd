//! Managed persistent directories exposed only through explicit WASI preopens.
mod lifecycle;
use crate::CliError;
use lifecycle::Scope;
pub(crate) use lifecycle::{Cleanup, RULES, Rule, Rules, bind_lease, create, remove_unused};
use sha2::{Digest as _, Sha256};
use std::{
    ffi::OsString,
    fs,
    io::{self, IsTerminal, Write},
    path::PathBuf,
};

fn root() -> Result<PathBuf, CliError> {
    Ok(crate::config_dir()?.join("volumes"))
}

pub(crate) fn named(name: &str) -> Result<PathBuf, CliError> {
    validate_name(name)?;
    Ok(root()?.join(name).join("_data"))
}

pub(crate) fn validate_name(name: &str) -> Result<(), CliError> {
    if !name
        .as_bytes()
        .first()
        .is_some_and(u8::is_ascii_alphanumeric)
        || !name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_.-".contains(&c))
    {
        return Err(CliError::usage(
            "volume name must start with a letter or digit and contain only letters, digits, _, . or -",
        ));
    }
    Ok(())
}

pub(crate) fn default_mount(identity: &str) -> Result<(String, PathBuf), CliError> {
    let name = format!(
        "run-{}",
        &hex::encode(Sha256::digest(identity.as_bytes()))[..24]
    );
    Ok(("/data".to_owned(), named(&name)?))
}

pub(crate) fn split_mount(value: &str) -> Result<(&str, &str), CliError> {
    // Split from the right so Windows drive letters remain part of the source.
    let (source, target) = value
        .rsplit_once(':')
        .ok_or_else(|| CliError::usage("--volume requires NAME:/path or HOST_PATH:/path"))?;
    if !is_bind_source(source) {
        validate_name(source)?;
    }
    let target = target.trim_end_matches('/');
    if !target.starts_with('/')
        || target.split('/').any(|part| matches!(part, "." | ".."))
        || target.contains('\\')
    {
        return Err(CliError::usage(
            "volume target must be an absolute guest directory without . or ..",
        ));
    }
    Ok((source, target))
}

pub(crate) fn parse(value: &str) -> Result<(String, PathBuf), CliError> {
    let (source, target) = split_mount(value)?;
    let host = if is_bind_source(source) {
        PathBuf::from(source)
    } else {
        named(source)?
    };
    Ok((target.to_owned(), host))
}

fn is_bind_source(source: &str) -> bool {
    source.contains(['/', '\\', ':']) || source.starts_with('.')
}

const HELP: &str = "\
Usage: wasmd volume COMMAND

  ls                              List volumes
  create NAME                     Create a named volume
  inspect NAME                    Show its data directory
  rm NAME [NAME...]               Permanently remove specific unused volumes
  prune [--dry-run] [-a] [-f]      Clean up unused volumes across projects
    --dry-run                     Preview without deleting data
    -a, --all                     Include named volumes, even external ones
    -f, --force                   Skip confirmation, still protect in-use volumes

By default prune matches run- followed by 24 lowercase hex digits, including
older volumes. Check the preview before deleting persistent data.";

fn report(command: &str, result: &Cleanup, dry_run: bool) -> String {
    serde_json::json!({
        "command": command,
        "dry_run": dry_run,
        "candidate_volumes": result.candidates,
        "removed_volumes": result.removed,
        "in_use_volumes": result.in_use,
    })
    .to_string()
}

fn prune(options: &[OsString]) -> Result<String, CliError> {
    let (mut all, mut dry_run, mut force) = (false, false, false);
    for option in options {
        match option.to_str() {
            Some("--all" | "-a") if !all => all = true,
            Some("--dry-run") if !dry_run => dry_run = true,
            Some("--force" | "-f") if !force => force = true,
            _ => {
                return Err(CliError::usage(format!(
                    "unexpected prune option {:?}\n{HELP}",
                    option.to_string_lossy()
                )));
            }
        }
    }
    let scope = if all { Scope::All } else { Scope::Automatic };
    if !dry_run && !force && !io::stdin().is_terminal() {
        return Err(CliError::usage(
            "volume prune requires an interactive terminal, --dry-run for preview, or --force to confirm",
        ));
    }
    let mut result = lifecycle::clean(scope, dry_run || !force)?;
    if !dry_run && !force && !result.candidates.is_empty() {
        eprintln!("Permanently delete these volumes and their data across projects?");
        for name in &result.candidates {
            eprintln!("  {name}");
        }
        eprint!("Continue? [y/N] ");
        let mut answer = String::new();
        io::stderr()
            .flush()
            .and_then(|()| io::stdin().read_line(&mut answer))
            .map_err(|e| CliError::input(format!("cannot read confirmation: {e}")))?;
        if !matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes") {
            return Ok(
                serde_json::json!({"command": "volume prune", "cancelled": true,
                "removed_volumes": [], "in_use_volumes": result.in_use})
                .to_string(),
            );
        }
        // Do not hold locks at the prompt or add volumes that became idle
        // while waiting for input. Recheck the displayed names under lock.
        let confirmed = result.candidates.drain(..).collect();
        result.removed = lifecycle::clean(Scope::Names(&confirmed), false)?.removed;
    }
    Ok(report("volume prune", &result, dry_run))
}

fn remove(names: &[OsString]) -> Result<String, CliError> {
    let mut selected = std::collections::BTreeSet::new();
    for name in names {
        let name = name
            .to_str()
            .ok_or_else(|| CliError::usage("invalid volume name"))?;
        validate_name(name)?;
        selected.insert(name.to_owned());
    }
    let result = lifecycle::clean(Scope::Names(&selected), false)?;
    Ok(report("volume rm", &result, false))
}

pub(crate) fn command(args: &[OsString]) -> Result<String, CliError> {
    match args {
        [action] if matches!(action.to_str(), Some("--help" | "-h" | "help")) => Ok(HELP.into()),
        [action, option] if action == "prune" && (option == "--help" || option == "-h") => {
            Ok(HELP.into())
        }
        [action, options @ ..] if action == "prune" => prune(options),
        [action, names @ ..] if action == "rm" && !names.is_empty() => remove(names),
        [action, name] if action == "create" || action == "inspect" => {
            let name = name.to_string_lossy();
            let path = named(&name)?;
            if action == "create" {
                create(&[("/data".to_owned(), path.clone())], false)?;
            }
            if !path.is_dir() {
                return Err(CliError::input(format!("volume {name} does not exist")));
            }
            Ok(serde_json::json!({"name": name, "mountpoint": path}).to_string())
        }
        [action] if action == "ls" => {
            let mut names = Vec::new();
            let root = root()?;
            if root.exists() {
                for entry in
                    fs::read_dir(root).map_err(|error| CliError::input(error.to_string()))?
                {
                    let entry = entry.map_err(|error| CliError::input(error.to_string()))?;
                    if entry.path().join("_data").is_dir() {
                        names.push(entry.file_name().to_string_lossy().into_owned());
                    }
                }
            }
            names.sort();
            Ok(serde_json::json!({"volumes": names}).to_string())
        }
        _ => Err(CliError::usage(HELP)),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn mounts_validate_names_and_preserve_windows_drive() {
        let (guest, host) = super::parse("D:\\state:/data").unwrap();
        assert_eq!(guest, "/data");
        assert_eq!(host.to_string_lossy(), "D:\\state");
        assert!(super::named("../escape").is_err());
        assert!(super::parse("state:/data/../escape").is_err());
        assert!(super::parse("state:/data:ro").is_err());
        assert_eq!(
            super::default_mount("image").unwrap(),
            super::default_mount("image").unwrap()
        );
    }
}
