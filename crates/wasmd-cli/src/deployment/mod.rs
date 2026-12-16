//! Deploy local and GitHub Release Wasm artifacts from a project manifest.
mod build;
mod compose;
pub(crate) mod manifest;
pub(crate) mod network;
pub(crate) mod processes;
pub(crate) mod source;
mod storage;

pub(crate) use build::command as build;
pub(crate) use compose::compose;
pub(crate) use processes::is_child;

use crate::CliError;
use std::{ffi::OsString, path::PathBuf};

pub(crate) const BUILD_SOURCE: &str = "_WASMD_BUILD_SOURCE";
pub(crate) const DIRECTORY: &str = "_WASMD_COMPOSE_DIRECTORY";
pub(crate) const RESTORING: &str = "_WASMD_COMPOSE_RESTORE";

#[derive(Clone, Copy)]
enum Mode {
    Up,
    Down,
    Ps,
    FileOnly,
}

struct Options {
    file: PathBuf,
    detach: bool,
    build: bool,
    remove: bool,
    ps: crate::instances::PsOptions,
}

impl Options {
    fn parse(arguments: &[OsString], mode: Mode) -> Result<Self, CliError> {
        let mut arguments = arguments.iter();
        let mut file = None;
        let mut detach = false;
        let mut build = false;
        let mut remove = false;
        let mut ps = crate::instances::PsOptions::default();
        while let Some(arg) = arguments.next() {
            match arg.to_str() {
                Some("-d" | "--detach") if matches!(mode, Mode::Up) && !detach => detach = true,
                Some("--build") if matches!(mode, Mode::Up) && !build => build = true,
                Some("--remove") if matches!(mode, Mode::Down) && !remove => remove = true,

                Some("-f" | "--file") if file.is_none() => {
                    file = Some(PathBuf::from(arguments.next().ok_or_else(|| {
                        CliError::usage("--file requires a path to a deployment manifest")
                    })?));
                }
                _ if matches!(mode, Mode::Ps) => ps.flag(arg)?,
                _ => {
                    return Err(CliError::usage(format!(
                        "unexpected deployment option {:?}",
                        arg.to_string_lossy()
                    )));
                }
            }
        }
        Ok(Self {
            file: file.unwrap_or_else(|| PathBuf::from("wasmd.yaml")),
            detach,
            build,
            remove,
            ps,
        })
    }

    fn manifest(&self) -> Result<PathBuf, CliError> {
        self.file
            .canonicalize()
            .map_err(|err| CliError::input(format!("{}: {err}", self.file.display())))
    }
}

fn up(arguments: &[OsString], json_output: bool) -> Result<String, CliError> {
    let options = Options::parse(arguments, Mode::Up)?;
    let path = options.manifest()?;
    let mut response =
        serde_json::json!({"command": "up", "file": path, "detached": options.detach});
    if options.build {
        let builds = manifest::builds(&path, true)?;
        response["artifacts"] = serde_json::json!(build::compile(&path, builds, &[], json_output)?);
    }
    if options.detach {
        let (outcome, ids) = processes::detach(&path, None).map_err(CliError::input)?;
        response["result"] = serde_json::json!(outcome);
        response["instances"] = serde_json::json!(ids);
        if !json_output {
            if let Ok(dir) = processes::project_dir(&path) {
                eprintln!("Deployment logs: {}", dir.display());
            }
        }
    } else {
        processes::up(&path, json_output).map_err(CliError::input)?;
    }
    Ok(response.to_string())
}

pub(crate) fn supervise(arguments: &[OsString]) -> Result<String, CliError> {
    let path = Options::parse(arguments, Mode::FileOnly)?.manifest()?;
    let services = std::env::var_os(RESTORING)
        .map(|value| serde_json::from_str(&value.to_string_lossy()))
        .transpose()
        .map_err(|_| CliError::input("invalid boot service list"))?;
    processes::supervise(&path, services).map_err(CliError::input)?;
    Ok(String::new())
}

fn down(arguments: &[OsString]) -> Result<String, CliError> {
    let options = Options::parse(arguments, Mode::Down)?;
    // A broken boot record must not prevent an operator from stopping a project.
    let registry = crate::autostart::Registry::active();
    let (ids, cleanup) = processes::down(&options.file, options.remove).map_err(CliError::input)?;
    if let Some(mut registry) = registry? {
        let dir = processes::project_dir(&options.file).map_err(CliError::input)?;
        registry.forget_project(&dir, None)?;
    }
    let mut result = serde_json::json!({"command": "down", "file": options.file, "instances": ids});
    if options.remove {
        result["removed_volumes"] = serde_json::json!(cleanup.removed);
        result["in_use_volumes"] = serde_json::json!(cleanup.in_use);
    }
    Ok(result.to_string())
}
