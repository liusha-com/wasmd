//! Register a per-config boot task under the current Windows account.

use crate::CliError;
use std::{
    env,
    path::{Path, PathBuf},
    process::Command,
};

// PowerShell only manages Task Scheduler. Paths are data, never script source,
// and the scheduled action starts wasmd directly.
const CONNECT: &str = r"
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.Encoding]::UTF8
$scheduler = New-Object -ComObject Schedule.Service
$scheduler.Connect()
$root = $scheduler.GetFolder('\')
";

const ENABLE: &str = r"
$user = [Security.Principal.WindowsIdentity]::GetCurrent()
if ($user.IsSystem) { throw 'Run wasmd under your own Windows account' }
$task = $scheduler.NewTask(0)
$task.Principal.UserId = $user.Name
$task.Principal.LogonType = 2  # TASK_LOGON_S4U
$task.Principal.RunLevel = 0  # TASK_RUNLEVEL_LUA
$task.Settings.ExecutionTimeLimit = 'PT0S'
$task.Settings.DisallowStartIfOnBatteries = $false
$task.Settings.StopIfGoingOnBatteries = $false
$null = $task.Triggers.Create(8)  # TASK_TRIGGER_BOOT
$action = $task.Actions.Create(0)  # TASK_ACTION_EXEC
$action.Path = $env:_WASMD_EXE
$action.Arguments = $env:_WASMD_ARGS
$createOrUpdate = 6
$null = $root.RegisterTaskDefinition($env:_WASMD_TASK, $task, $createOrUpdate, $user.Name, $null, $task.Principal.LogonType)
";

const DISABLE: &str = r"
try { $root.DeleteTask($env:_WASMD_TASK, 0) }
catch [System.IO.FileNotFoundException] { exit 0 }
";

fn task_path(path: &Path) -> Result<&str, CliError> {
    let value = path
        .to_str()
        .ok_or_else(|| CliError::input("Windows boot tasks require Unicode paths"))?;
    // Task Scheduler expands %NAME% and $(Arg0) in action properties.
    if !path.is_absolute()
        || value.contains('"')
        || value.chars().any(char::is_control)
        || value.matches('%').nth(1).is_some()
        || value.contains("$(")
    {
        return Err(CliError::input(format!(
            "expected an absolute path without quotes or Task Scheduler variables: {value:?}"
        )));
    }
    Ok(value)
}

fn task_command(config: &Path, exe: Option<&Path>) -> Result<Command, CliError> {
    let windows = env::var_os("SystemRoot")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .ok_or_else(|| CliError::input("cannot locate Windows PowerShell without SystemRoot"))?;
    let mut command = Command::new(windows.join(r"System32\WindowsPowerShell\v1.0\powershell.exe"));
    command
        .args(["-NoProfile", "-NonInteractive", "-Command"])
        .env("_WASMD_TASK", format!("wasmd-{}", super::key(config)));
    if let Some(exe) = exe {
        let config = task_path(config)?;
        // Windows command-line parsing consumes backslashes before a closing quote.
        let trailing = &config[config.trim_end_matches('\\').len()..];
        command
            .arg(format!("{CONNECT}{ENABLE}"))
            .env("_WASMD_EXE", task_path(exe)?)
            .env(
                "_WASMD_ARGS",
                format!(r#"autostart restore --config "{config}{trailing}""#),
            );
    } else {
        command.arg(format!("{CONNECT}{DISABLE}"));
    }
    Ok(command)
}

fn update(config: &Path, exe: Option<&Path>) -> Result<(), CliError> {
    let output = task_command(config, exe)?
        .output()
        .map_err(|error| CliError::input(format!("cannot run Windows PowerShell: {error}")))?;
    if !output.status.success() {
        let detail = String::from_utf8_lossy(&output.stderr);
        return Err(CliError::input(format!(
            "cannot update Windows boot task ({}), run wasmd as Administrator: {}",
            output.status,
            detail.trim()
        )));
    }
    Ok(())
}

pub(super) fn enable(config: &Path, exe: &Path) -> Result<(), CliError> {
    update(config, Some(exe))
}

pub(super) fn disable(config: &Path) -> Result<(), CliError> {
    update(config, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn variable<'a>(command: &'a Command, name: &str) -> &'a std::ffi::OsStr {
        command
            .get_envs()
            .find(|(key, _)| *key == name)
            .and_then(|(_, value)| value)
            .unwrap()
    }

    #[test]
    fn boot_task_passes_paths_as_data_and_quotes_trailing_slashes() {
        let config = Path::new(r"C:\服务 & O'Brien\$home\");
        let exe = Path::new(r"C:\Program Files\wasmd.exe");
        let command = task_command(config, Some(exe)).unwrap();
        assert_eq!(variable(&command, "_WASMD_EXE"), exe.as_os_str());
        assert_eq!(
            variable(&command, "_WASMD_ARGS"),
            r#"autostart restore --config "C:\服务 & O'Brien\$home\\""#
        );
        let script = command.get_args().nth(3).unwrap().to_str().unwrap();
        assert!(!script.contains("O'Brien"));
        assert!(script.contains("Triggers.Create(8)"));
        assert!(script.contains("Principal.LogonType = 2"));
        assert!(script.contains("ExecutionTimeLimit = 'PT0S'"));
        let remove = task_command(config, None).unwrap();
        assert_eq!(
            variable(&remove, "_WASMD_TASK"),
            variable(&command, "_WASMD_TASK")
        );
    }

    #[test]
    fn rejects_scheduler_substitutions_and_invalid_paths() {
        for path in [r"C:\%USERNAME%", r"C:\$(Arg0)", r#"C:\a"b"#, "relative"] {
            assert!(task_path(Path::new(path)).is_err());
        }
    }
}
