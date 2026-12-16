//! Local node runtime API. A workload ID identifies one immutable execution
//! attempt. Scheduling, placement and retries belong to the node agent.
mod background;
mod transport;
mod workload;

pub(crate) use background::running;

use crate::{CliError, autostart, config_dir};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    ffi::OsString,
    fs,
    io::Read as _,
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::Mutex,
};

const HELP: &str = "\
Usage: wasmd daemon [-d|--detach] --module-dir DIR [--socket PATH | --listen IP:PORT] [--token-file FILE]
       wasmd daemon status [--json]
       wasmd daemon stop [--json]

Serve the v1 node runtime API in the foreground by default.
  -d, --detach       Run in the background and register if autostart is enabled
  --module-dir DIR   Read pre-staged .wasm artifacts below this directory
  --socket PATH      Unix socket (default on Unix: WASMD_CONFIG/daemon/wasmd.sock)
  --listen IP:PORT   Loopback TCP only (default on Windows: 127.0.0.1:7808)
  --token-file FILE  Bearer token, 32-256 printable non-space ASCII bytes
                     Required for TCP. Optional for private Unix sockets.

Enable autostart before launching with -d. Only the daemon is registered.
Status shows the live listener. Stop also cancels daemon boot registration
and leaves supervised workloads running. See docs/runtime-api.md.";

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Endpoint {
    Tcp(SocketAddr),
    #[cfg(unix)]
    Unix(PathBuf),
}

// Keep only launch inputs. Resolve relative paths in the caller's directory,
// but follow the token file path again on every boot to support rotation.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Settings {
    module_dir: PathBuf,
    endpoint: Endpoint,
    token_file: Option<PathBuf>,
}

fn absolute(path: impl AsRef<Path>) -> Result<PathBuf, CliError> {
    std::path::absolute(path).map_err(|e| CliError::input(e.to_string()))
}

fn read_token(path: &Path) -> Result<String, CliError> {
    // A FIFO without a writer would stall the entire boot restore.
    if !path.is_file() {
        return Err(CliError::input("--token-file requires a regular file"));
    }
    let mut token = String::new();
    fs::File::open(path)
        .and_then(|file| file.take(259).read_to_string(&mut token))
        .map_err(|e| CliError::input(format!("cannot read token file: {e}")))?;
    let token = token.strip_suffix('\n').unwrap_or(&token);
    let token = token.strip_suffix('\r').unwrap_or(token);
    if !(32..=256).contains(&token.len()) || !token.bytes().all(|c| c.is_ascii_graphic()) {
        return Err(CliError::usage(
            "expected 32-256 non-space ASCII bytes in the token file",
        ));
    }
    Ok(token.to_owned())
}

pub(super) fn command(args: &[OsString], json: bool) -> Result<String, CliError> {
    match args {
        [arg] if arg == "--help" || arg == "-h" || arg == "help" => return Ok(HELP.to_owned()),
        [arg] if arg == "status" => return background::status(json),
        [arg] if arg == "stop" => return background::stop(json),
        _ => {}
    }
    let (settings, detach) = parse(args)?;
    if !detach {
        return settings.serve(false);
    }
    let mut registry = autostart::Registry::active()?;
    settings.detach(|| {
        if let Some(registry) = &mut registry {
            registry.remember_daemon(&settings)?;
        }
        Ok(())
    })?;
    background::status(json)
}

pub(super) fn child(args: &[OsString]) -> Result<String, CliError> {
    let (settings, _) = parse(args)?;
    settings.serve(true)
}

fn parse(args: &[OsString]) -> Result<(Settings, bool), CliError> {
    let mut modules = None;
    let mut endpoint = None;
    let mut token_file = None;
    let mut detach = false;
    let mut args = args.iter();
    while let Some(flag) = args.next() {
        if !detach && (flag == "-d" || flag == "--detach") {
            detach = true;
            continue;
        }
        let value = args
            .next()
            .filter(|v| !v.is_empty())
            .ok_or_else(|| CliError::usage(HELP))?;
        match flag.to_str() {
            Some("--module-dir") if modules.is_none() => {
                modules = Some(absolute(value)?);
            }
            Some("--token-file") if token_file.is_none() => token_file = Some(absolute(value)?),
            Some("--listen") if endpoint.is_none() => {
                let address = value
                    .to_string_lossy()
                    .parse::<SocketAddr>()
                    .map_err(|_| CliError::usage("--listen requires a loopback IP:PORT"))?;
                endpoint = Some(Endpoint::Tcp(address));
            }
            #[cfg(unix)]
            Some("--socket") if endpoint.is_none() => {
                endpoint = Some(Endpoint::Unix(absolute(value)?));
            }
            _ => return Err(CliError::usage(HELP)),
        }
    }
    let module_dir = modules.ok_or_else(|| CliError::usage(HELP))?;
    #[cfg(unix)]
    let endpoint = endpoint.unwrap_or(Endpoint::Unix(absolute(
        config_dir()?.join("daemon/wasmd.sock"),
    )?));
    #[cfg(not(unix))]
    let endpoint = endpoint.unwrap_or(Endpoint::Tcp(([127, 0, 0, 1], 7808).into()));
    if matches!(&endpoint, Endpoint::Tcp(addr) if !addr.ip().is_loopback() || token_file.is_none())
    {
        return Err(CliError::usage(
            "TCP requires a loopback address and --token-file",
        ));
    }
    Ok((
        Settings {
            module_dir,
            endpoint,
            token_file,
        },
        detach,
    ))
}

impl Settings {
    fn serve(&self, detached: bool) -> Result<String, CliError> {
        let token = self.token_file.as_deref().map(read_token).transpose()?;
        let modules = self
            .module_dir
            .canonicalize()
            .map_err(|e| CliError::input(format!("cannot open module directory: {e}")))?;
        if !modules.is_dir() {
            return Err(CliError::usage("--module-dir must be a directory"));
        }
        let root = config_dir()?.join("daemon");
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder
            .create(&root)
            .map_err(|e| CliError::input(e.to_string()))?;
        #[cfg(unix)]
        if std::os::unix::fs::PermissionsExt::mode(
            &root
                .metadata()
                .map_err(|e| CliError::input(e.to_string()))?
                .permissions(),
        ) & 0o077
            != 0
        {
            return Err(CliError::input(
                "the daemon directory must be private (mode 0700)",
            ));
        }
        let _lease = crate::deployment::processes::try_lock_file(&root.join("lock"))
            .map_err(CliError::input)?
            .ok_or_else(|| CliError::input("a wasmd daemon is already using this configuration"))?;
        let runtime = Runtime {
            root: root
                .canonicalize()
                .map_err(|e| CliError::input(e.to_string()))?,
            modules,
            locks: std::array::from_fn(|_| Mutex::new(())),
        };
        transport::serve(runtime, &self.endpoint, token, detached)?;
        Ok(String::new())
    }
}

struct Runtime {
    root: PathBuf,
    modules: PathBuf,
    // Only operations on the same shard serialize. A slow start must not
    // hold a global lifecycle lock or block node health checks.
    locks: [Mutex<()>; 64],
}

struct Error(u16, &'static str, &'static str);

type ResultApi<T> = Result<T, Error>;

impl From<std::io::Error> for Error {
    fn from(error: std::io::Error) -> Self {
        eprintln!("wasmd daemon: state I/O: {error}");
        Self(500, "state_error", "cannot access workload state")
    }
}

fn valid_id(id: &str) -> bool {
    (1..=63).contains(&id.len())
        && !id.starts_with('-')
        && !id.ends_with('-')
        && id
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
}

impl Runtime {
    fn handle(&self, method: &str, path: &str, body: &[u8]) -> (u16, Value) {
        self.route(method, path, body)
            .unwrap_or_else(|Error(status, code, message)| {
                (status, json!({"error":{"code":code,"message":message}}))
            })
    }

    fn route(&self, method: &str, path: &str, body: &[u8]) -> ResultApi<(u16, Value)> {
        if method != "PUT" && !body.is_empty() {
            return Err(Error(400, "unexpected_body", "this endpoint takes no body"));
        }
        let path = path.split('/').collect::<Vec<_>>();
        let not_found = Error(404, "not_found", "unknown runtime endpoint");
        let result = match (method, path.as_slice()) {
            ("GET", ["", "v1", "version"]) => json!({
                "runtime":"wasmd","version":env!("CARGO_PKG_VERSION"),"api_version":"v1"
            }),
            ("GET", ["", "v1", "health"]) => json!({"status":"ok"}),
            ("GET", ["", "v1", "workloads"]) => self.list()?,
            (_, ["", "v1", "workloads", id, tail @ ..]) if valid_id(id) => {
                let workload = self.workload(id);
                let _guard = workload.lock()?;
                match (method, tail) {
                    ("PUT", []) => return workload.create(&self.modules, body),
                    ("GET", []) => workload.status()?,
                    ("DELETE", []) => workload.remove()?,
                    ("GET", ["logs"]) => workload.logs()?,
                    ("POST", ["start"]) => workload.start()?,
                    ("POST", ["stop"]) => workload.stop()?,
                    (_, [] | ["start" | "stop" | "logs"]) => {
                        return Err(Error(
                            405,
                            "method_not_allowed",
                            "unsupported workload method",
                        ));
                    }
                    _ => return Err(not_found),
                }
            }
            _ => return Err(not_found),
        };
        Ok((200, result))
    }
}
