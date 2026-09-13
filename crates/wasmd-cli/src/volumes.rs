//! Managed persistent directories exposed only through explicit WASI preopens.
use crate::CliError;
use sha2::{Digest as _, Sha256};
use std::{ffi::OsString, fs, path::PathBuf};

fn root() -> Result<PathBuf, CliError> {
    Ok(crate::registry::config_path()?
        .parent()
        .expect("config parent")
        .join("volumes"))
}

pub(crate) fn named(name: &str) -> Result<PathBuf, CliError> {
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
    Ok(root()?.join(name).join("_data"))
}

pub(crate) fn default_mount(identity: &str) -> Result<(String, PathBuf), CliError> {
    let name = format!(
        "run-{}",
        &hex::encode(Sha256::digest(identity.as_bytes()))[..24]
    );
    Ok(("/data".to_owned(), named(&name)?))
}

pub(crate) fn parse(value: &str) -> Result<(String, PathBuf), CliError> {
    // Split from the right so Windows drive letters remain part of the source.
    let (source, target) = value
        .rsplit_once(':')
        .ok_or_else(|| CliError::usage("--volume requires NAME:/path or HOST_PATH:/path"))?;
    if !target.starts_with('/')
        || target == "/"
        || target.split('/').any(|part| matches!(part, "." | ".."))
        || target.contains('\\')
    {
        return Err(CliError::usage(
            "volume target must be an absolute guest directory without . or ..",
        ));
    }
    let host = if source.contains(['/', '\\', ':']) || source.starts_with('.') {
        PathBuf::from(source)
    } else {
        named(source)?
    };
    Ok((target.trim_end_matches('/').to_owned(), host))
}

pub(crate) fn create(mounts: &[(String, PathBuf)]) -> Result<(), CliError> {
    for (index, (guest, host)) in mounts.iter().enumerate() {
        if mounts[..index]
            .iter()
            .any(|(previous, _)| previous == guest)
        {
            return Err(CliError::usage(format!("duplicate volume target {guest}")));
        }
        fs::create_dir_all(host)
            .map_err(|error| CliError::input(format!("{}: {error}", host.display())))?;
    }
    Ok(())
}

pub(crate) fn command(args: &[OsString]) -> Result<String, CliError> {
    match args {
        [action, name] if action == "create" || action == "inspect" => {
            let name = name.to_string_lossy();
            let path = named(&name)?;
            if action == "create" {
                create(&[("/data".to_owned(), path.clone())])?;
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
        _ => Err(CliError::usage(
            "usage: wasmd volume create <NAME> | inspect <NAME> | ls",
        )),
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
