//! Lifecycle for the single API listener in a Wasmd configuration.
//! The listener is not a guest and never appears in the guest registry.
use super::{Endpoint, Settings, absolute};
use crate::{
    CliError, autostart, config_dir,
    instances::{Action, control},
    launch,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    env, fs, io,
    path::Path,
    process::Command,
    sync::Arc,
    thread,
    time::{Duration, Instant},
};
use tokio::sync::Notify;

const RECORD: &str = "listener.json";

impl Settings {
    pub(crate) fn address(&self) -> String {
        match &self.endpoint {
            Endpoint::Tcp(address) => address.to_string(),
            #[cfg(unix)]
            Endpoint::Unix(path) => path.display().to_string(),
        }
    }

    pub(crate) fn summary(&self) -> Value {
        json!({
            "kind": "daemon",
            "module_dir": self.module_dir,
            "address": self.address(),
            "authenticated": self.token_file.is_some(),
        })
    }

    pub(crate) fn detach(
        &self,
        ready: impl FnOnce() -> Result<(), CliError>,
    ) -> Result<(), CliError> {
        let mut command = Command::new(env::current_exe().map_err(state_error)?);
        // A scheduled Windows restore receives --config in the launcher only.
        command
            .env("WASMD_CONFIG", absolute(config_dir()?)?)
            .args(["--json", "__daemon", "--module-dir"])
            .arg(&self.module_dir);
        match &self.endpoint {
            Endpoint::Tcp(address) => command.arg("--listen").arg(address.to_string()),
            #[cfg(unix)]
            Endpoint::Unix(path) => command.arg("--socket").arg(path),
        };
        if let Some(file) = &self.token_file {
            command.arg("--token-file").arg(file);
        }
        launch::start_child(command, |_| ready())?;
        Ok(())
    }
}

#[derive(Serialize, Deserialize)]
struct Listener {
    id: String,
    pid: u32,
    address: String,
    control: control::Control,
}

// Publish a separate, leased record only after bind. The daemon's singleton
// lock is acquired earlier and on its own cannot prove listener readiness.
pub(super) fn register(
    root: &Path,
    address: &str,
    stop: &Arc<Notify>,
    detached: bool,
) -> io::Result<fs::File> {
    let id = hex::encode(
        getrandom::u64()
            .map_err(|e| io::Error::other(e.to_string()))?
            .to_ne_bytes(),
    );
    let signal = Arc::clone(stop);
    let listener = Listener {
        control: control::Control::standalone(
            id.clone(),
            Some(Arc::new(move || signal.notify_one())),
        )?,
        id,
        pid: std::process::id(),
        address: address.to_owned(),
    };
    let file = tempfile::NamedTempFile::new_in(root)?;
    serde_json::to_writer(file.as_file(), &listener)?;
    fs4::FileExt::lock_shared(file.as_file())?;
    let lease = file.persist(root.join(RECORD)).map_err(|e| e.error)?;
    if detached {
        launch::detached_ready(&listener.id).map_err(|e| io::Error::other(e.message))?;
    } else {
        eprintln!("Wasmd API listening on {address}");
    }
    Ok(lease)
}

fn state_error(err: impl std::fmt::Display) -> CliError {
    CliError::input(format!("cannot access daemon state: {err}"))
}

fn current() -> Result<Option<Listener>, CliError> {
    let path = config_dir()?.join("daemon").join(RECORD);
    let file = match fs::File::options().read(true).write(true).open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(state_error(e)),
    };
    match fs4::FileExt::try_lock(&file) {
        // A stale file after shutdown or a crash is never a live PID.
        Ok(()) => Ok(None),
        Err(fs4::TryLockError::WouldBlock) => {
            serde_json::from_reader(file).map(Some).map_err(state_error)
        }
        Err(e) => Err(state_error(e)),
    }
}

pub(crate) fn running() -> Result<bool, CliError> {
    Ok(current()?.is_some())
}

fn stopped(json: bool) -> String {
    if json {
        json!({"command":"daemon","status":"stopped","pid":null,"address":null}).to_string()
    } else {
        "Wasmd daemon stopped".into()
    }
}

pub(super) fn status(json: bool) -> Result<String, CliError> {
    let Some(listener) = current()? else {
        return Ok(stopped(json));
    };
    Ok(if json {
        json!({"command":"daemon","status":"running","pid":listener.pid,"address":listener.address})
            .to_string()
    } else {
        format!(
            "Wasmd daemon running (PID {}) on {}",
            listener.pid, listener.address
        )
    })
}

pub(super) fn stop(json: bool) -> Result<String, CliError> {
    let registry = autostart::Registry::active();
    if let Some(listener) = current()? {
        let root = config_dir()?.join("daemon");
        // Authenticate against the original listener, never signal a PID
        // from a potentially stale state file.
        control::send(&root.join(RECORD), &listener.id, Action::Stop(5))
            .map_err(CliError::input)?;
        let deadline = Instant::now() + Duration::from_secs(10);
        while crate::deployment::processes::try_lock_file(&root.join("lock"))
            .map_err(CliError::input)?
            .is_none()
        {
            if Instant::now() >= deadline {
                return Err(CliError::input("timed out waiting for daemon shutdown"));
            }
            thread::sleep(Duration::from_millis(25));
        }
    }
    if let Some(mut registry) = registry? {
        registry.forget_daemon()?;
    }
    Ok(stopped(json))
}
