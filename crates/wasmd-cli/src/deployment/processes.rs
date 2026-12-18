//! Project-scoped service supervision. Only the process owning a child handle stops it.
mod reapply;

use super::manifest::Plan;
use crate::instances::{Action, Instance, Shutdown, control};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs,
    io::{self, Read as _, Seek as _, Write as _},
    net::{Ipv4Addr, SocketAddr, SocketAddrV4, TcpListener, TcpStream},
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus, Stdio},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

const CHILD_GUARD: &str = "_WASMD_DEPLOY_GUARD";
const START_TIMEOUT: Duration = Duration::from_secs(120);
const CONTROL_TIMEOUT: Duration = Duration::from_secs(10);
const TICK: Duration = Duration::from_millis(25);
const COOKIE_BYTES: usize = 32;
const ERROR_BYTES: usize = 64;

pub(crate) fn is_child() -> bool {
    env::var_os(CHILD_GUARD).is_some()
}

fn cookie() -> Result<String, String> {
    let mut bytes = [0; COOKIE_BYTES];
    getrandom::fill(&mut bytes).map_err(|e| format!("cannot create deployment token: {e}"))?;
    Ok(hex::encode(bytes))
}

fn manifest_path(path: &Path) -> Result<PathBuf, String> {
    match fs::canonicalize(path) {
        Ok(path) => Ok(path),
        Err(e) if e.kind() == io::ErrorKind::NotFound && path.file_name().is_some() => {
            // A regular manifest may have been removed since up. Its parent still
            // identifies the project for down.
            let absolute = std::path::absolute(path).map_err(|e| e.to_string())?;
            let parent = absolute
                .parent()
                .ok_or_else(|| "missing manifest directory".to_owned())?;
            fs::canonicalize(parent)
                .map(|dir| dir.join(absolute.file_name().expect("manifest file name")))
                .map_err(|e| format!("cannot locate deployment {}: {e}", path.display()))
        }
        Err(e) => Err(format!("cannot locate deployment {}: {e}", path.display())),
    }
}

pub(crate) fn project_key(path: &Path) -> std::ffi::OsString {
    hex::encode(Sha256::digest(path.as_os_str().as_encoded_bytes())).into()
}

pub(crate) fn project_dir(manifest: &Path) -> Result<PathBuf, String> {
    let key = project_key(&manifest_path(manifest)?);
    Ok(crate::config_dir()
        .map_err(|e| e.message)?
        .join("deployments")
        .join(key))
}

fn create_project(dir: &Path) -> Result<(), String> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder
        .create(dir)
        .map_err(|e| format!("cannot create {}: {e}", dir.display()))
}

fn try_lock(dir: &Path) -> Result<Option<fs::File>, String> {
    try_lock_file(&dir.join("lock"))
}

// Prevent a new up between the supervisor releasing the project lock
// and down receiving its ACK and clearing the old service records.
fn startup_guard(dir: &Path) -> Result<fs::File, String> {
    try_lock_file(&dir.join("startup.lock"))?
        .ok_or_else(|| "deployment startup or shutdown in progress".into())
}

pub(crate) fn try_lock_file(path: &Path) -> Result<Option<fs::File>, String> {
    let file = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path)
        .map_err(|e| format!("cannot open project lock: {e}"))?;
    match fs4::FileExt::try_lock(&file) {
        Ok(()) => Ok(Some(file)),
        Err(fs4::TryLockError::WouldBlock) => Ok(None),
        Err(e) => Err(format!("cannot lock deployment: {e}")),
    }
}

#[derive(Serialize, Deserialize)]
struct Endpoint {
    port: u16,
    token: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    control: Option<control::Control>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reapply: Option<reapply::Credentials>,
}

impl Endpoint {
    fn connect(&self) -> io::Result<TcpStream> {
        self.connect_with(&self.token)
    }

    fn connect_with(&self, token: &str) -> io::Result<TcpStream> {
        let addr = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, self.port));
        let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(1))?;
        stream.set_read_timeout(Some(CONTROL_TIMEOUT))?;
        stream.set_write_timeout(Some(CONTROL_TIMEOUT))?;
        stream.write_all(token.as_bytes())?;
        Ok(stream)
    }
}

// One guard per guest process. The child reads shutdown requests and may
// write a final CLI error code in the opposite direction before exiting.
static SERVICE_GUARD: OnceLock<TcpStream> = OnceLock::new();
static REPORTING_FAILURE: AtomicBool = AtomicBool::new(false);

pub(crate) fn report_failure(code: &'static str) {
    if let Some(mut guard) = SERVICE_GUARD.get() {
        REPORTING_FAILURE.store(true, Ordering::Release);
        // Arbitrary messages and guest stderr may contain secrets. Only
        // the fixed diagnostic code belongs in the public instance record.
        let mut record = [0; ERROR_BYTES];
        if let Some(bytes) = record.get_mut(..code.len()) {
            bytes.copy_from_slice(code.as_bytes());
            let _ = guard.write_all(&record);
            let _ = guard.shutdown(std::net::Shutdown::Write);
        }
    }
}

/// Called by the run command once the guest is ready or the HTTP socket is bound.
pub(crate) fn service_ready(shutdown: Shutdown) -> Result<(), String> {
    let Some(value) = env::var_os(CHILD_GUARD) else {
        return Ok(());
    };
    let endpoint: Endpoint = serde_json::from_str(&value.to_string_lossy())
        .map_err(|e| format!("invalid deployment endpoint: {e}"))?;
    let mut stream = endpoint
        .connect()
        .map_err(|e| format!("deployment supervisor unavailable: {e}"))?;
    let mut ack = [0];
    stream
        .read_exact(&mut ack)
        .map_err(|e| format!("deployment startup interrupted: {e}"))?;
    if ack != [1] {
        return Err("deployment supervisor rejected service startup".into());
    }
    stream.set_read_timeout(None).map_err(|e| e.to_string())?;
    let mut stream = SERVICE_GUARD.get_or_init(|| stream);
    // The Wasm guest cannot outlive a supervisor that crashes or is forcibly killed.
    thread::Builder::new()
        .name("wasmd-service-guard".into())
        .spawn(move || {
            let mut shutdown = shutdown;
            loop {
                match stream.read(&mut [0]) {
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                    Ok(1) if shutdown.is_some() => {
                        if let Some(stop) = shutdown.take() {
                            stop();
                        }
                    }
                    // Socket teardown during process exit can wake this thread
                    // on Windows. Let main finish logging and return the real
                    // failure instead of racing it with a successful exit.
                    _ if REPORTING_FAILURE.load(Ordering::Acquire) => return,
                    _ => std::process::exit(0),
                }
            }
        })
        .map_err(|e| format!("cannot start service guard: {e}"))?;
    Ok(())
}

struct Service {
    name: String,
    child: Child,
    token: String,
    guard: Option<TcpStream>,
    finished: bool,
    readers: Vec<thread::JoinHandle<io::Result<()>>>,
    started: Instant,
}

impl Service {
    fn stop(&mut self, grace: Duration) -> Result<(), String> {
        if self.finished || grace.is_zero() {
            return Ok(());
        }
        if let Some(guard) = &mut self.guard {
            if guard.write_all(&[1]).is_ok() {
                let start = Instant::now();
                while start.elapsed() < grace {
                    if self.child.try_wait().map_err(|e| e.to_string())?.is_some() {
                        self.finished = true;
                        break;
                    }
                    thread::sleep(TICK);
                }
            }
        }
        Ok(())
    }

    fn terminate(&mut self) {
        if !self.finished {
            self.guard.take();
            let _ = self.child.kill();
            let _ = self.child.wait();
            self.finished = true;
        }
    }

    // Report each exit once. A log reader or startup failure is a supervisor
    // error, not a guest exit that a service policy can isolate.
    fn poll(&mut self) -> Result<Option<ExitStatus>, String> {
        let mut index = 0;
        while index < self.readers.len() {
            if self.readers[index].is_finished() {
                self.readers
                    .swap_remove(index)
                    .join()
                    .map_err(|_| "service log reader panicked".to_owned())?
                    .map_err(|err| format!("cannot capture output for {}: {err}", self.name))?;
            } else {
                index += 1;
            }
        }
        if self.finished {
            return Ok(None);
        }
        if let Some(status) = self.child.try_wait().map_err(|e| e.to_string())? {
            self.finished = true;
            return Ok(Some(status));
        }
        if self.guard.is_none() && self.started.elapsed() >= START_TIMEOUT {
            return Err(format!(
                "timed out waiting for service {} to start",
                self.name
            ));
        }
        Ok(None)
    }

    fn failure_reason(guard: Option<TcpStream>, status: ExitStatus) -> String {
        // try_wait has already reaped the child. An external kill, signal or
        // failure before readiness can leave no diagnostic on the socket.
        if let Some(mut guard) = guard {
            let mut record = [0; ERROR_BYTES];
            if guard.read_exact(&mut record).is_ok() {
                let code = std::str::from_utf8(&record)
                    .unwrap_or_default()
                    .trim_end_matches('\0');
                if code.starts_with("WASMD_")
                    && code
                        .bytes()
                        .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
                {
                    return code.to_owned();
                }
            }
        }
        status.to_string()
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        self.terminate();
    }
}

struct Project {
    state: PathBuf,
    _lock: fs::File,
}

impl Drop for Project {
    fn drop(&mut self) {
        // Remove the endpoint while still holding the project lock.
        let _ = fs::remove_file(&self.state);
    }
}

fn log_file(path: &Path) -> Result<fs::File, String> {
    fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|e| format!("cannot open {}: {e}", path.display()))
}

pub(crate) fn service_log(dir: &Path, name: &str) -> PathBuf {
    // The prefix also permits service names such as "aux" on Windows.
    dir.join(format!("service-{name}.log"))
}

pub(super) fn logged_services(dir: &Path) -> Result<BTreeSet<String>, String> {
    let mut names = BTreeSet::new();
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(names),
        Err(err) => return Err(err.to_string()),
    };
    for entry in entries {
        let entry = entry.map_err(|err| err.to_string())?;
        let file = entry.file_name();
        if let Some(name) = file
            .to_str()
            .and_then(|s| s.strip_prefix("service-"))
            .and_then(|s| s.strip_suffix(".log"))
            .filter(|s| super::manifest::valid_name(s))
        {
            if entry.file_type().map_err(|e| e.to_string())?.is_file() {
                names.insert(name.to_owned());
            }
        }
    }
    Ok(names)
}

fn detach_console(command: &mut Command) {
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(command, 0);
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(command, 0x0800_0000); // CREATE_NO_WINDOW
}

pub(crate) fn spawn_detached(command: &mut Command) -> io::Result<Child> {
    detach_console(command);
    #[cfg(windows)]
    {
        // A daemon may launch several supervisors concurrently. Replace the
        // process-wide standard handles only once, before the first spawn.
        static STDIO: OnceLock<Result<(), String>> = OnceLock::new();
        STDIO
            .get_or_init(isolate_stdio)
            .clone()
            .map_err(io::Error::other)?;
    }
    command.spawn()
}

#[cfg(windows)]
fn isolate_stdio() -> Result<(), String> {
    use filedescriptor::{FileDescriptor, StdioDescriptor};
    use std::os::windows::io::{AsRawHandle as _, IntoRawHandle as _};
    // CreateProcess can inherit the caller's original standard handles in
    // addition to the explicit child Stdio handles. Replace the three originals
    // with non-inheritable duplicates before creating any long-lived children.
    let mut originals = Vec::<FileDescriptor>::new();
    for descriptor in [
        StdioDescriptor::Stdin,
        StdioDescriptor::Stdout,
        StdioDescriptor::Stderr,
    ] {
        // A scheduled task can start with no console or standard handles.
        let handle = match descriptor {
            StdioDescriptor::Stdin => io::stdin().as_raw_handle(),
            StdioDescriptor::Stdout => io::stdout().as_raw_handle(),
            StdioDescriptor::Stderr => io::stderr().as_raw_handle(),
        };
        if handle.is_null() || handle as usize == usize::MAX {
            continue;
        }
        let prior = match descriptor {
            StdioDescriptor::Stdin => FileDescriptor::redirect_stdio(&io::stdin(), descriptor),
            StdioDescriptor::Stdout => FileDescriptor::redirect_stdio(&io::stdout(), descriptor),
            StdioDescriptor::Stderr => FileDescriptor::redirect_stdio(&io::stderr(), descriptor),
        }
        .map_err(|e| format!("cannot isolate deployment stdio: {e}"))?;
        if originals
            .iter()
            .any(|f| f.as_raw_handle() == prior.as_raw_handle())
        {
            // Multiple standard streams can refer to the same Windows handle.
            let _ = prior.into_raw_handle();
        } else {
            originals.push(prior);
        }
    }
    Ok(())
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Outcome {
    Started,
    Updated,
    Unchanged,
}

pub(crate) fn detach(
    manifest: &Path,
    selected: Option<&BTreeSet<String>>,
) -> Result<(Outcome, Vec<String>), String> {
    let dir = project_dir(manifest)?;
    create_project(&dir)?;
    if selected.is_none() && try_lock(&dir)?.is_none() {
        if let Some(result) = reapply::send(manifest, &dir)? {
            crate::autostart::remember_project(manifest, &dir).map_err(|e| {
                format!(
                    "deployment applied but could not update autostart: {}",
                    e.message
                )
            })?;
            return Ok(result);
        }
    }
    launch_supervisor(manifest, &dir, selected, selected.is_none())
}

// The node agent owns retries and boot policy. Never reapply a workload
// or enroll it in the user's Compose autostart registry.
pub(crate) fn start_workload(manifest: &Path) -> Result<(), String> {
    let dir = project_dir(manifest)?;
    create_project(&dir)?;
    launch_supervisor(manifest, &dir, None, false).map(|_| ())
}

fn launch_supervisor(
    manifest: &Path,
    dir: &Path,
    selected: Option<&BTreeSet<String>>,
    remember: bool,
) -> Result<(Outcome, Vec<String>), String> {
    let log_path = dir.join("supervisor.log");
    let log = log_file(&log_path)?;
    let offset = log.metadata().map_err(|e| e.to_string())?.len();
    let mut command = Command::new(env::current_exe().map_err(|e| e.to_string())?);
    if let Some(services) = selected {
        command
            .env(
                super::RESTORING,
                serde_json::to_string(services).map_err(|e| e.to_string())?,
            )
            .env("WASMD_CONFIG", crate::config_dir().map_err(|e| e.message)?);
    } else {
        command.env_remove(super::RESTORING);
    }
    command
        .args(["__supervise", "--file"])
        .arg(manifest_path(manifest)?)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(log);
    let mut child = spawn_detached(&mut command)
        .map_err(|e| format!("cannot start deployment supervisor: {e}"))?;
    let result = confirm_start(&mut child, manifest, dir, remember, &log_path, offset);
    // A long-lived Unix parent must reap detached supervisors, including
    // those that exit after a cancelled startup.
    #[cfg(unix)]
    if selected.is_none() && !remember {
        thread::spawn(move || {
            let _ = child.wait();
        });
    }
    result
}

fn confirm_start(
    child: &mut Child,
    manifest: &Path,
    dir: &Path,
    remember: bool,
    log_path: &Path,
    offset: u64,
) -> Result<(Outcome, Vec<String>), String> {
    let output = child.stdout.take().expect("piped supervisor stdout");
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut output = io::BufReader::new(output);
        for message in [b"START\n", b"READY\n"] {
            let mut bytes = [0; 6];
            let matched = output.read_exact(&mut bytes).is_ok() && bytes == *message;
            if tx.send(matched).is_err() || !matched {
                break;
            }
        }
    });
    // Preparation has its own per-source timeouts. A project may download
    // several assets sequentially before the services enter their startup phase.
    let started = rx.recv_timeout(CONTROL_TIMEOUT);
    match started {
        Ok(true) if rx.recv() == Ok(true) => {
            // READY follows the first saved snapshot. A one-shot project can
            // exit and be replaced as soon as the launcher acknowledges it.
            let ids = instance_ids(dir)?;
            if remember {
                crate::autostart::remember_project(manifest, dir).map_err(|e| e.message)?;
            }
            child
                .stdin
                .take()
                .expect("piped supervisor stdin")
                .write_all(b"ACK\n")
                .map_err(|e| format!("cannot confirm deployment startup: {e}"))?;
            Ok((Outcome::Started, ids))
        }
        result => {
            // Closing the pipe cancels any startup still in progress.
            drop(child.stdin.take());
            if matches!(result, Err(mpsc::RecvTimeoutError::Timeout)) {
                return Err(format!(
                    "timed out starting deployment; see {}",
                    log_path.display()
                ));
            }
            let _ = child.wait();
            let mut detail = String::new();
            if let Ok(mut reader) = fs::File::open(log_path) {
                let _ = reader.seek(io::SeekFrom::Start(offset));
                let _ = reader.take(4096).read_to_string(&mut detail);
            }
            let detail = detail.trim();
            if detail.is_empty() {
                Err("deployment startup was interrupted".into())
            } else {
                Err(format!("deployment failed to start: {detail}"))
            }
        }
    }
}

pub(super) struct ServiceSpec {
    pub instance: Instance,
    pub command: Command,
    pub isolate_on_failure: bool,
    pub depends_on: Vec<String>,
    pub config_hash: [u8; 32],
    pub routes_hash: [u8; 32],
}

type Services = Vec<ServiceSpec>;

impl ServiceSpec {
    // Across supervisor lifetimes we retain the job identity, never a digest
    // of secret environment values. Explicit rm/down clears the completion.
    fn completed_in(&self, states: &Statuses) -> bool {
        states.get(&self.instance.name).is_some_and(|prior| {
            prior.status == "exited"
                && prior.project == self.instance.project
                && prior.module == self.instance.module
        })
    }
}

pub(super) fn up(manifest: &Path, redirect_stdout: bool) -> Result<(), String> {
    run(manifest, None, false, redirect_stdout)
}

pub(super) fn supervise(manifest: &Path, selected: Option<BTreeSet<String>>) -> Result<(), String> {
    #[cfg(windows)]
    isolate_stdio()?;
    run(manifest, selected, true, false)
}

#[derive(Default)]
struct Console {
    stdout: Mutex<Option<String>>,
    stderr: Mutex<Option<String>>,
}

impl Console {
    fn display(&self, name: &str, source: &str, bytes: &[u8], to_stderr: bool) -> io::Result<()> {
        let (mut stdout, mut stderr) = (io::stdout(), io::stderr());
        let (partial, sink): (_, &mut dyn io::Write) = if to_stderr {
            (&self.stderr, &mut stderr)
        } else {
            (&self.stdout, &mut stdout)
        };
        let mut partial = partial
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if bytes.is_empty() {
            if partial.as_deref() == Some(source) {
                writeln!(sink)?;
                *partial = None;
            }
            return sink.flush();
        }
        if partial.as_deref().is_some_and(|last| last != source) {
            writeln!(sink)?;
            *partial = None;
        }
        for piece in bytes.split_inclusive(|b| *b == b'\n') {
            if partial.is_none() {
                write!(sink, "{name} | ")?;
                *partial = Some(source.to_owned());
            }
            sink.write_all(piece)?;
            if piece.ends_with(b"\n") {
                *partial = None;
            }
        }
        sink.flush()
    }
}

fn forward_log(
    mut input: impl io::Read + Send + 'static,
    mut log: fs::File,
    console: Arc<Console>,
    name: String,
    stream: &str,
    to_stderr: bool,
) -> io::Result<thread::JoinHandle<io::Result<()>>> {
    let source = format!("{name}/{stream}");
    thread::Builder::new()
        .name(format!("wasmd-log-{source}"))
        .spawn(move || {
            let mut buffer = [0; 8192];
            let mut visible = true;
            loop {
                let len = match input.read(&mut buffer) {
                    Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                    result => result?,
                };
                let bytes = &buffer[..len];
                log.write_all(bytes)?;
                if visible {
                    visible = console.display(&name, &source, bytes, to_stderr).is_ok();
                }
                if len == 0 {
                    return Ok(());
                }
            }
        })
}

fn spawn_service(
    spec: &mut ServiceSpec,
    dir: &Path,
    port: u16,
    console: Option<&Arc<Console>>,
    redirect_stdout: bool,
) -> Result<Service, String> {
    let command = &mut spec.command;
    let name = spec.instance.name.clone();
    let endpoint = Endpoint {
        port,
        token: cookie()?,
        control: None,
        reapply: None,
    };
    command.env(
        CHILD_GUARD,
        serde_json::to_string(&endpoint).map_err(|e| e.to_string())?,
    );
    super::network::unregister(dir, &name);
    let log = log_file(&service_log(dir, &name))?;
    if console.is_some() {
        command.stdout(Stdio::piped()).stderr(Stdio::piped());
    } else {
        command
            .stdin(Stdio::null())
            .stdout(log.try_clone().map_err(|e| e.to_string())?)
            .stderr(log.try_clone().map_err(|e| e.to_string())?);
        detach_console(command);
    }
    let child = command
        .spawn()
        .map_err(|e| format!("cannot start service {name}: {e}"))?;
    // The supervisor retains the command for rollback. Only the child needs
    // the log handles between launches.
    command.stdout(Stdio::null()).stderr(Stdio::null());
    let mut service = Service {
        name,
        child,
        token: endpoint.token,
        guard: None,
        finished: false,
        readers: Vec::new(),
        started: Instant::now(),
    };
    if let Some(console) = console {
        let stdout = service.child.stdout.take().expect("piped stdout");
        let stderr = service.child.stderr.take().expect("piped stderr");
        service.readers.push(
            forward_log(
                stdout,
                log.try_clone().map_err(|e| e.to_string())?,
                Arc::clone(console),
                service.name.clone(),
                "stdout",
                redirect_stdout,
            )
            .map_err(|e| e.to_string())?,
        );
        service.readers.push(
            forward_log(
                stderr,
                log,
                Arc::clone(console),
                service.name.clone(),
                "stderr",
                true,
            )
            .map_err(|e| e.to_string())?,
        );
    }
    Ok(service)
}

enum Request {
    Stop(TcpStream),
    Reapply(TcpStream),
    Manage(TcpStream, control::Request),
}

fn accept_control(
    listener: &TcpListener,
    endpoint: &Endpoint,
    group: &mut ServiceGroup,
) -> Result<Option<Request>, String> {
    let mut stream = match listener.accept() {
        Ok((stream, _)) => stream,
        Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(None),
        Err(e) => return Err(format!("deployment control socket failed: {e}")),
    };
    // On Windows the accepted socket inherits the listener's nonblocking mode.
    // The token and the subsequent authenticated payload can arrive separately.
    stream
        .set_nonblocking(false)
        .and_then(|()| stream.set_read_timeout(Some(Duration::from_millis(250))))
        .map_err(|e| e.to_string())?;
    let mut received = [0; COOKIE_BYTES * 2];
    if stream.read_exact(&mut received).is_ok() {
        if received == endpoint.token.as_bytes() {
            return Ok(Some(Request::Stop(stream)));
        }
        if endpoint
            .reapply
            .as_ref()
            .is_some_and(|auth| auth.matches(&received))
        {
            return Ok(Some(Request::Reapply(stream)));
        }
        if endpoint
            .control
            .as_ref()
            .is_some_and(|c| c.matches(&received))
        {
            if let Ok(request) = control::read(&stream) {
                return Ok(Some(Request::Manage(stream, request)));
            }
            return Ok(None);
        }
        if let Some(service) = group
            .active
            .iter_mut()
            .find(|s| !s.finished && s.guard.is_none() && s.token.as_bytes() == received)
        {
            stream
                .write_all(&[1])
                .map_err(|e| format!("cannot acknowledge {}: {e}", service.name))?;
            service.guard = Some(stream);
        }
    }
    Ok(None)
}

fn launcher_handshake(detached: bool) -> Result<Option<mpsc::Receiver<bool>>, String> {
    if !detached {
        return Ok(None);
    }
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut ack = [0; 4];
        let _ = tx.send(io::stdin().read_exact(&mut ack).is_ok() && ack == *b"ACK\n");
    });
    io::stdout()
        .lock()
        .write_all(b"START\n")
        .map_err(|e| e.to_string())?;
    Ok(Some(rx))
}

type Statuses = BTreeMap<String, Instance>;

// Older supervisors persisted only a service-to-state map.
#[derive(Deserialize)]
#[serde(untagged)]
enum Snapshot {
    Instances(Statuses),
    Legacy(BTreeMap<String, String>),
}

pub(crate) fn is_running(manifest: &Path) -> Result<bool, String> {
    let dir = project_dir(manifest)?;
    Ok(dir.exists() && try_lock(&dir)?.is_none())
}

pub(super) fn status(manifest: &Path) -> Result<BTreeMap<String, String>, String> {
    Ok(read_states(&project_dir(manifest)?)?
        .into_iter()
        .map(|(name, item)| (name, item.status))
        .collect())
}

pub(crate) fn instances(dir: &Path) -> Result<Statuses, String> {
    let mut rows = read_states(dir)?;
    for (name, item) in &mut rows {
        if item.status == "running" && super::manifest::valid_name(name) {
            // A damaged port record must not hide a service from ps, stop or rm.
            item.ports = super::network::binding(dir, name).unwrap_or_else(|e| {
                eprintln!(
                    "wasmd: cannot read ports for {name} ({}): {}",
                    item.id, e.message
                );
                None
            });
        }
    }
    Ok(rows)
}

fn instance_ids(dir: &Path) -> Result<Vec<String>, String> {
    Ok(read_states(dir)?.into_values().map(|row| row.id).collect())
}

pub(crate) fn read_states(dir: &Path) -> Result<Statuses, String> {
    // Close the snapshot before parsing it so concurrent ps calls hold the
    // destination open for as little time as possible on Windows.
    let bytes = match fs::read(dir.join("services.json")) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Statuses::new()),
        Err(err) => return Err(err.to_string()),
    };
    let snapshot: Snapshot = serde_json::from_slice(&bytes)
        .map_err(|err| format!("invalid deployment status: {err}"))?;
    let mut states = match snapshot {
        Snapshot::Instances(items) => items,
        Snapshot::Legacy(items) => {
            let key = dir.file_name().unwrap_or_default().to_string_lossy();
            items
                .into_iter()
                .map(|(name, status)| {
                    let mut item =
                        Instance::service(&key, key.get(..12).unwrap_or(&key), &name, "-");
                    item.status = status;
                    (name, item)
                })
                .collect()
        }
    };
    if !dir.join("control.json").exists() || try_lock(dir)?.is_some() {
        mark_stopped(&mut states);
    }
    Ok(states)
}

fn mark_stopped(states: &mut Statuses) {
    for item in states.values_mut() {
        if matches!(item.status.as_str(), "pending" | "starting" | "running") {
            "stopped".clone_into(&mut item.status);
        }
        item.pid = None;
    }
}

fn save_states(dir: &Path, states: &Statuses) -> Result<(), String> {
    let mut file = tempfile::NamedTempFile::new_in(dir).map_err(|err| err.to_string())?;
    serde_json::to_writer(file.as_file_mut(), states).map_err(|err| err.to_string())?;
    let path = dir.join("services.json");
    let start = Instant::now();
    loop {
        match file.persist(&path) {
            Ok(_) => return Ok(()),
            // Windows can deny replacement while a concurrent reader holds
            // the old snapshot. Retry the same atomic write, never truncate it.
            Err(err)
                if cfg!(windows)
                    && matches!(err.error.raw_os_error(), Some(5 | 32 | 33))
                    && start.elapsed() < Duration::from_secs(2) =>
            {
                file = err.file;
                thread::sleep(TICK);
            }
            Err(err) => return Err(format!("cannot save deployment status: {err}")),
        }
    }
}

fn find_target(states: &Statuses, id: &str, action: Action) -> Result<String, String> {
    let (name, instance) = states
        .iter()
        .find(|(_, item)| item.id == id)
        .ok_or_else(|| format!("no such instance: {id}"))?;
    action.check(instance)?;
    Ok(name.clone())
}

// The live supervisor owns its state file. Only edit it directly while
// holding the idle project's lock. A previous target may have just caused
// the last service to exit, so allow the supervisor to finish its final save.
pub(crate) fn manage(dir: &Path, id: &str, action: Action) -> Result<(), String> {
    let _startup = startup_guard(dir)?;
    let endpoint = dir.join("control.json");
    let start = Instant::now();
    loop {
        if let Some(_lock) = try_lock(dir)? {
            let mut states = read_states(dir)?;
            mark_stopped(&mut states);
            let name = find_target(&states, id, action)?;
            if !matches!(action, Action::Stop(_)) {
                states.remove(&name);
                save_states(dir, &states)?;
            }
            return Ok(());
        }
        if endpoint.exists() {
            match control::send(&endpoint, id, action) {
                Ok(()) => return Ok(()),
                Err(error) if endpoint.exists() => return Err(error),
                Err(_) => {}
            }
        }
        if start.elapsed() >= CONTROL_TIMEOUT {
            return Err("deployment busy, retry the command".into());
        }
        thread::sleep(TICK);
    }
}

struct ServiceGroup {
    dir: PathBuf,
    manifest: PathBuf,
    generation: String,
    specs: BTreeMap<String, ServiceSpec>,
    pending: Vec<String>,
    active: Vec<Service>,
    states: Statuses,
    dirty: bool,
    console: Option<Arc<Console>>,
    redirect_stdout: bool,
}

impl ServiceGroup {
    fn start(&mut self, specs: Services, restoring: bool) {
        // A retry after the last live service failed must not replay a migration.
        // During boot the plan contains only selected HTTP handlers. Keep other
        // completed records for a later explicit up without launching them.
        if !restoring {
            let names: BTreeSet<_> = specs.iter().map(|s| &s.instance.name).collect();
            self.states.retain(|name, _| names.contains(name));
        }
        self.prepared(specs);
    }

    fn prepared(&mut self, specs: Services) {
        for spec in specs {
            let name = spec.instance.name.clone();
            if !spec.completed_in(&self.states) {
                self.pending.push(name.clone());
                // Preserve the combined history for compose logs, but start
                // global logs at this instance's first byte, even on reapply.
                let mut item = spec.instance.clone();
                item.log_start = fs::metadata(service_log(&self.dir, &name))
                    .ok()
                    .map(|metadata| metadata.len());
                self.states.insert(name.clone(), item);
            }
            self.specs.insert(name, spec);
        }
        self.dirty = true;
    }

    fn ready(&self) -> bool {
        self.pending.is_empty() && self.active.iter().all(|s| s.guard.is_some() || s.finished)
    }

    fn record(&mut self, name: &str, state: &str, pid: Option<u32>) {
        let item = self.states.get_mut(name).expect("prepared service");
        state.clone_into(&mut item.status);
        item.pid = pid;
        self.dirty = true;
    }

    fn save(&mut self) -> Result<(), String> {
        if self.dirty {
            save_states(&self.dir, &self.states)?;
            self.dirty = false;
        }
        Ok(())
    }

    fn manage(&mut self, id: &str, action: Action) -> Result<(), String> {
        let name = find_target(&self.states, id, action)?;
        if matches!(action, Action::Stop(_))
            && matches!(self.states[&name].status.as_str(), "exited" | "failed")
        {
            return Ok(());
        }
        if self
            .pending
            .iter()
            .any(|s| self.specs[s].depends_on.contains(&name))
        {
            return Err(format!(
                "cannot stop {name} while its dependents are starting"
            ));
        }
        self.pending.retain(|s| *s != name);
        if let Some(index) = self.active.iter().position(|s| s.name == name) {
            let service = &mut self.active[index];
            if let Action::Stop(seconds) = action {
                service.stop(Duration::from_secs(u64::from(seconds)))?;
            }
            service.terminate();
            self.active.remove(index);
            super::network::unregister(&self.dir, &name);
        }
        self.specs.remove(&name);
        if matches!(action, Action::Stop(_)) {
            if matches!(
                self.states[&name].status.as_str(),
                "running" | "starting" | "pending"
            ) {
                self.record(&name, "stopped", None);
            }
        } else {
            self.states.remove(&name);
            self.dirty = true;
        }
        self.save()
    }

    fn poll_services(&mut self) -> Result<(), String> {
        let mut fatal = None;
        for service in &mut self.active {
            let ready = service.guard.is_some();
            let stored = self
                .states
                .get_mut(&service.name)
                .expect("prepared service");
            match service.poll() {
                Ok(Some(status)) => {
                    let guard = service.guard.take();
                    super::network::unregister(&self.dir, &service.name);
                    stored.pid = None;
                    self.dirty = true;
                    if status.success() {
                        "exited".clone_into(&mut stored.status);
                        continue;
                    }
                    "failed".clone_into(&mut stored.status);
                    stored.exit_code = status.code();
                    stored.reason = Some(Service::failure_reason(guard, status));
                    let log = service_log(&self.dir, &service.name);
                    let message = format!(
                        "service {} exited with {status}; see {}",
                        service.name,
                        log.display()
                    );
                    if ready && self.specs[&service.name].isolate_on_failure {
                        eprintln!("wasmd: {message}");
                    } else {
                        fatal.get_or_insert(message);
                    }
                }
                Ok(None) if ready && stored.status == "starting" => {
                    "running".clone_into(&mut stored.status);
                    self.dirty = true;
                }
                // An unrelated service may have failed during an update. Its
                // default stop policy still applies after the rollback.
                Ok(None)
                    if stored.status == "failed"
                        && !self.specs[&service.name].isolate_on_failure =>
                {
                    fatal.get_or_insert_with(|| stored.reason.clone().unwrap_or_default());
                }
                Ok(None) => {}
                Err(err) => {
                    "failed".clone_into(&mut stored.status);
                    stored.reason = Some(err.clone());
                    self.dirty = true;
                    return Err(err);
                }
            }
        }
        fatal.map_or(Ok(()), Err)
    }

    fn progress(&mut self, port: u16) -> Result<(), String> {
        self.poll_services()?;
        let mut index = 0;
        while index < self.pending.len() {
            if self.specs[&self.pending[index]]
                .depends_on
                .iter()
                .any(|dependency| {
                    !self
                        .states
                        .get(dependency)
                        .is_some_and(|item| matches!(item.status.as_str(), "running" | "exited"))
                })
            {
                index += 1;
                continue;
            }
            let name = self.pending.remove(index);
            let spec = self.specs.get_mut(&name).expect("pending service");
            match spawn_service(
                spec,
                &self.dir,
                port,
                self.console.as_ref(),
                self.redirect_stdout,
            ) {
                Ok(service) => {
                    self.record(&name, "starting", Some(service.child.id()));
                    self.active.push(service);
                }
                Err(err) => {
                    self.record(&name, "failed", None);
                    self.states.get_mut(&name).unwrap().reason = Some(err.clone());
                    return Err(err);
                }
            }
        }
        if !self.pending.is_empty() && self.active.iter().all(|s| s.finished || s.guard.is_some()) {
            return Err("deployment has unresolved service dependencies".into());
        }
        self.save()
    }

    fn stop(&mut self) -> Result<(), String> {
        for service in self.active.iter_mut().rev() {
            service.terminate();
            super::network::unregister(&self.dir, &service.name);
        }
        // A foreground caller may have stopped reading its output pipe. Drain
        // ordinary trailing output without holding the project lock indefinitely.
        let started = Instant::now();
        while self
            .active
            .iter()
            .flat_map(|s| &s.readers)
            .any(|r| !r.is_finished())
            && started.elapsed() < Duration::from_secs(1)
        {
            thread::sleep(TICK);
        }
        self.active.clear();
        mark_stopped(&mut self.states);
        self.dirty = true;
        self.save()
    }
}

fn run(
    manifest: &Path,
    selected: Option<BTreeSet<String>>,
    detached: bool,
    redirect_stdout: bool,
) -> Result<(), String> {
    let dir = project_dir(manifest)?;
    create_project(&dir)?;
    let startup = startup_guard(&dir)?;
    let project = Project {
        _lock: try_lock(&dir)?
            .ok_or_else(|| format!("deployment {} is already running", manifest.display()))?,
        state: dir.join("control.json"),
    };
    drop(startup);
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).map_err(|e| e.to_string())?;
    listener.set_nonblocking(true).map_err(|e| e.to_string())?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let endpoint = Endpoint {
        port,
        token: cookie()?,
        control: Some(control::Control::new(port).map_err(|e| e.to_string())?),
        reapply: detached.then(reapply::Credentials::new).transpose()?,
    };
    let mut state = tempfile::NamedTempFile::new_in(&dir).map_err(|e| e.to_string())?;
    serde_json::to_writer(state.as_file_mut(), &endpoint).map_err(|e| e.to_string())?;
    state
        .persist(&project.state)
        .map_err(|e| format!("cannot publish deployment state: {e}"))?;
    let interrupted = Arc::new(AtomicBool::new(false));
    let signal = Arc::clone(&interrupted);
    ctrlc::set_handler(move || signal.store(true, Ordering::Release))
        .map_err(|e| format!("cannot handle deployment shutdown: {e}"))?;
    let restoring = selected.is_some();
    let mut states = if detached {
        read_states(&dir)?
    } else {
        Statuses::new()
    };
    let retry = states.values().any(|row| row.status == "failed");
    states.retain(|_, row| {
        (restoring || retry) && matches!(row.status.as_str(), "failed" | "exited")
    });
    let mut group = ServiceGroup {
        dir,
        manifest: manifest.to_owned(),
        generation: cookie()?,
        specs: BTreeMap::new(),
        active: Vec::new(),
        pending: Vec::new(),
        states,
        dirty: true,
        console: (!detached).then(|| Arc::new(Console::default())),
        redirect_stdout,
    };
    group.save()?;
    let parent = launcher_handshake(detached)?;
    let (sender, preparation) = mpsc::channel();
    let path = group.manifest.clone();
    let generation = group.generation.clone();
    thread::spawn(move || {
        let specs = Plan::load(&path, selected.as_ref())
            .and_then(|plan| plan.commands(&path, &generation))
            .map(|mut specs| {
                if let Some(selected) = selected {
                    for spec in &mut specs {
                        // Filter only the boot launch graph. Fingerprint the full
                        // manifest so an explicit up keeps unchanged HTTP PIDs.
                        spec.depends_on.retain(|name| selected.contains(name));
                        spec.command.env(super::RESTORING, "1");
                    }
                }
                specs
            })
            .map_err(|err| err.message);
        let _ = sender.send(specs);
    });
    let result = drive(
        &listener,
        &endpoint,
        &mut group,
        &interrupted,
        parent,
        &preparation,
        restoring,
    );
    let cleanup = group.stop();
    drop(project);
    let (stop, announced) = result?;
    cleanup?;
    if let Some(mut stream) = stop {
        let _ = stream.write_all(&[1]);
    }
    if detached && !announced {
        return Err("deployment stopped during startup".into());
    }
    Ok(())
}

fn drive(
    listener: &TcpListener,
    endpoint: &Endpoint,
    group: &mut ServiceGroup,
    interrupted: &AtomicBool,
    mut parent: Option<mpsc::Receiver<bool>>,
    preparation: &mpsc::Receiver<Result<Services, String>>,
    restoring: bool,
) -> Result<(Option<TcpStream>, bool), String> {
    let detached = parent.is_some();
    let mut prepared = false;
    let mut announced = None;
    let stop = loop {
        if interrupted.load(Ordering::Acquire) {
            break None;
        }
        if let Some(receiver) = &parent {
            match receiver.try_recv() {
                Ok(true) if announced.is_some() => parent = None,
                Err(mpsc::TryRecvError::Empty) => {}
                _ => return Err("deployment startup cancelled".into()),
            }
        }
        match accept_control(listener, endpoint, group)? {
            Some(Request::Stop(stream)) => break Some(stream),
            Some(Request::Manage(mut stream, request)) => {
                let result = group.manage(&request.id, request.action);
                control::reply(&mut stream, &result);
            }
            Some(Request::Reapply(stream)) if announced.is_some() && parent.is_none() => {
                reapply::serve(stream, listener, endpoint, group);
            }
            Some(Request::Reapply(_)) | None => {}
        }
        if !prepared {
            match preparation.try_recv() {
                Ok(result) => {
                    group.start(result?, restoring);
                    prepared = true;
                }
                Err(mpsc::TryRecvError::Empty) => {
                    thread::sleep(TICK);
                    continue;
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    return Err("deployment preparation stopped unexpectedly".into());
                }
            }
        }
        group.progress(endpoint.port)?;
        if announced.is_none() && group.ready() {
            if detached {
                io::stdout()
                    .lock()
                    .write_all(b"READY\n")
                    .map_err(|e| format!("deployment startup cancelled: {e}"))?;
            } else if !group.redirect_stdout {
                for (name, item) in &group.states {
                    eprintln!("{name} | instance {}", item.id);
                }
            }
            announced = Some(Instant::now());
        }
        if parent.is_some() && announced.is_some_and(|ready| ready.elapsed() >= START_TIMEOUT) {
            return Err("timed out confirming deployment startup".into());
        }
        if parent.is_none()
            && group.pending.is_empty()
            && group
                .active
                .iter()
                .all(|s| s.finished && s.readers.is_empty())
        {
            break None;
        }
        thread::sleep(TICK);
    };
    Ok((stop, announced.is_some()))
}

// Only discard runtime state under the project lock. A crashed supervisor
// can leave endpoint files behind, even when its manifest no longer exists.
fn clear_services(dir: &Path) -> Result<(), String> {
    for entry in fs::read_dir(dir).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let file = entry.file_name();
        let Some(name) = file.to_str() else { continue };
        if matches!(name, "control.json" | "services.json")
            || name
                .strip_prefix("endpoint-")
                .and_then(|s| s.strip_suffix(".json"))
                .is_some_and(super::manifest::valid_name)
        {
            fs::remove_file(entry.path())
                .map_err(|e| format!("cannot clear deployment record {name}: {e}"))?;
        }
    }
    Ok(())
}

pub(crate) fn down(
    manifest: &Path,
    remove: bool,
) -> Result<(Vec<String>, crate::volumes::Cleanup), String> {
    let dir = project_dir(manifest)?;
    if !dir.exists() {
        return Ok(Default::default());
    }
    let _startup = startup_guard(&dir)?;
    let state = dir.join("control.json");
    let start = Instant::now();
    let _project_lock = loop {
        if let Some(lock) = try_lock(&dir)? {
            break lock;
        }
        if let Ok(file) = fs::File::open(&state) {
            if let Ok(endpoint) = serde_json::from_reader::<_, Endpoint>(file) {
                if let Ok(mut stream) = endpoint.connect() {
                    let mut ack = [0];
                    if stream.read_exact(&mut ack).is_ok() && ack == [1] {
                        // A concurrent ps may be reading the final status.
                        // Retry the project lock before discarding it.
                        continue;
                    }
                }
            }
        }
        if start.elapsed() >= CONTROL_TIMEOUT {
            return Err(format!(
                "cannot contact deployment supervisor for {}",
                manifest.display()
            ));
        }
        thread::sleep(TICK);
    };
    // The final snapshot covers exactly the records down will remove.
    // A corrupt snapshot must not prevent cleanup.
    let ids = instance_ids(&dir).unwrap_or_else(|error| {
        eprintln!("wasmd: cannot report removed instance IDs: {error}");
        Vec::new()
    });
    clear_services(&dir)?;
    let cleanup = if remove {
        crate::volumes::remove_unused(&dir).map_err(|e| e.message)?
    } else {
        crate::volumes::Cleanup::default()
    };
    Ok((ids, cleanup))
}
