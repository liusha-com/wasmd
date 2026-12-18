//! Capability-oriented WASI Preview 1 implementation for `Wasmd`.

#![forbid(unsafe_code)]

mod dns;
mod host;
mod tls;

use cap_std::{
    ambient_authority,
    fs::{Dir, File},
};
use std::{
    collections::HashMap,
    net::{TcpListener, TcpStream},
    ops::{BitOr, BitOrAssign},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use wasmd_runtime::Linker;

/// Import namespace for outbound TCP, TLS and DNS operations in core Wasm.
pub const NETWORK_MODULE: &str = "wasmd_net_v1";

/// Hard limits applied to one WASI context.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WasiLimits {
    /// Maximum simultaneously open guest file descriptors.
    pub max_open_files: usize,
    /// Maximum bytes transferred by one host call.
    pub max_io_bytes: usize,
    /// Maximum guest path length.
    pub max_path_bytes: usize,
    /// Maximum retained audit events.
    pub max_audit_events: usize,
    /// Maximum duration of one blocking `poll_oneoff` call.
    pub max_poll_duration: Duration,
}

impl Default for WasiLimits {
    fn default() -> Self {
        Self {
            max_open_files: 128,
            max_io_bytes: 16 * 1024 * 1024,
            max_path_bytes: 4 * 1024,
            max_audit_events: 4096,
            max_poll_duration: Duration::from_secs(60),
        }
    }
}

/// Directory operations granted to a preopened directory.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct WasiDirPerms(u8);

impl WasiDirPerms {
    /// No directory operation is granted.
    pub const NONE: Self = Self(0);
    /// Directory traversal, listing, metadata, and link-source operations.
    pub const READ: Self = Self(1 << 0);
    /// Directory entry creation, replacement, timestamp, and removal operations.
    pub const MUTATE: Self = Self(1 << 1);
    /// All supported directory operations.
    pub const ALL: Self = Self(Self::READ.0 | Self::MUTATE.0);

    /// Returns whether this set contains every permission in `required`.
    #[must_use]
    pub const fn contains(self, required: Self) -> bool {
        self.0 & required.0 == required.0
    }
}

impl BitOr for WasiDirPerms {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self::Output {
        Self(self.0 | rhs.0)
    }
}

impl BitOrAssign for WasiDirPerms {
    fn bitor_assign(&mut self, rhs: Self) {
        self.0 |= rhs.0;
    }
}

/// File operations inherited by files opened beneath a preopened directory.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct WasiFilePerms(u8);

impl WasiFilePerms {
    /// No file operation is granted.
    pub const NONE: Self = Self(0);
    /// Read, position, metadata, advisory, and polling operations.
    pub const READ: Self = Self(1 << 0);
    /// Write, sync, allocate, resize, timestamp, and flag operations.
    pub const WRITE: Self = Self(1 << 1);
    /// All supported file operations.
    pub const ALL: Self = Self(Self::READ.0 | Self::WRITE.0);

    /// Returns whether this set contains every permission in `required`.
    #[must_use]
    pub const fn contains(self, required: Self) -> bool {
        self.0 & required.0 == required.0
    }
}

/// Operations granted to an explicitly preopened TCP socket.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct WasiSocketPerms(u8);

impl WasiSocketPerms {
    /// No socket operation is granted.
    pub const NONE: Self = Self(0);
    /// Receive bytes from a connected stream.
    pub const RECEIVE: Self = Self(1 << 0);
    /// Send bytes to a connected stream.
    pub const SEND: Self = Self(1 << 1);
    /// Accept connected streams from a listener.
    pub const ACCEPT: Self = Self(1 << 2);
    /// Shut down one or both halves of a connected stream.
    pub const SHUTDOWN: Self = Self(1 << 3);
    /// Every supported socket operation.
    pub const ALL: Self = Self(Self::RECEIVE.0 | Self::SEND.0 | Self::ACCEPT.0 | Self::SHUTDOWN.0);

    /// Returns whether this set contains every permission in `required`.
    #[must_use]
    pub const fn contains(self, required: Self) -> bool {
        self.0 & required.0 == required.0
    }
}

impl BitOr for WasiSocketPerms {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self::Output {
        Self(self.0 | rhs.0)
    }
}

impl BitOrAssign for WasiSocketPerms {
    fn bitor_assign(&mut self, rhs: Self) {
        self.0 |= rhs.0;
    }
}

impl BitOr for WasiFilePerms {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self::Output {
        Self(self.0 | rhs.0)
    }
}

impl BitOrAssign for WasiFilePerms {
    fn bitor_assign(&mut self, rhs: Self) {
        self.0 |= rhs.0;
    }
}

/// Non-sensitive record of a WASI capability operation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AuditEvent {
    /// Stable operation name.
    pub operation: &'static str,
    /// Guest-visible path when applicable.
    pub path: Option<String>,
    /// WASI errno returned by the operation.
    pub errno: u16,
}

#[derive(Debug)]
enum Descriptor {
    Stdio(StdioKind),
    Preopen { directory: Dir, guest: String },
    Directory { directory: Dir },
    File(File),
    TcpListener(host::network::Listener),
    TcpStream(host::network::Stream),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum StdioKind {
    Stdin,
    Stdout,
    Stderr,
}

#[derive(Debug)]
struct DescriptorEntry {
    resource: Descriptor,
    rights_base: u64,
    rights_inheriting: u64,
    fd_flags: u16,
}

impl DescriptorEntry {
    const fn new_stdio(kind: StdioKind) -> Self {
        let rights_base = match kind {
            StdioKind::Stdin => host::stdio_read_rights(),
            StdioKind::Stdout | StdioKind::Stderr => host::stdio_write_rights(),
        };
        Self {
            resource: Descriptor::Stdio(kind),
            rights_base,
            rights_inheriting: 0,
            fd_flags: 0,
        }
    }

    fn new_preopen(
        resource: Descriptor,
        dir_perms: WasiDirPerms,
        file_perms: WasiFilePerms,
    ) -> Self {
        let (rights_base, rights_inheriting) = host::preopen_rights(dir_perms, file_perms);
        Self {
            resource,
            rights_base,
            rights_inheriting,
            fd_flags: 0,
        }
    }

    fn new_socket(resource: Descriptor, permissions: WasiSocketPerms) -> Self {
        let rights_base = host::socket_rights(permissions);
        let rights_inheriting = if matches!(resource, Descriptor::TcpListener(_)) {
            host::socket_rights(
                WasiSocketPerms::RECEIVE | WasiSocketPerms::SEND | WasiSocketPerms::SHUTDOWN,
            )
        } else {
            0
        };
        Self {
            resource,
            rights_base,
            rights_inheriting,
            fd_flags: 0,
        }
    }
}

#[derive(Debug)]
struct WasiState {
    descriptors: HashMap<u32, DescriptorEntry>,
    nonblocking_waker: Option<std::task::Waker>,
    next_fd: u32,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    audit: Vec<AuditEvent>,
    deterministic_rng: Option<u64>,
}

type OutputCallback = dyn Fn(&[u8]) + Send + Sync;

#[derive(Clone)]
struct OutputTee(Arc<OutputCallback>);

impl std::fmt::Debug for OutputTee {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("OutputTee")
    }
}

/// Immutable capabilities plus synchronized per-instance WASI state.
#[derive(Debug)]
pub struct WasiCtx {
    network: host::network::Network,
    inherit_output: bool,
    output_tee: Option<OutputTee>,
    arguments: Vec<Vec<u8>>,
    environment: Vec<Vec<u8>>,
    deterministic_clock_nanos: Option<u64>,
    monotonic_origin: Instant,
    limits: WasiLimits,
    state: Mutex<WasiState>,
}

impl WasiCtx {
    /// Starts a context builder with no inherited host capabilities.
    #[must_use]
    pub fn builder() -> WasiCtxBuilder {
        WasiCtxBuilder::new()
    }

    /// Sets the readiness waker for nonblocking TCP/TLS reads and writes
    /// during one guest turn. Socket operations still return `EAGAIN` and
    /// blocking operations retain their own task's waker.
    ///
    /// Use on a context with one active guest invocation. Clear the waker
    /// after the turn. Already registered socket notifications may still
    /// arrive, so the scheduler must tolerate stale and spurious wakeups.
    pub fn set_nonblocking_waker(&self, waker: Option<std::task::Waker>) {
        if let Ok(mut state) = self.state.lock() {
            let previous = std::mem::replace(&mut state.nonblocking_waker, waker);
            drop(state);
            drop(previous);
        }
    }

    /// Returns captured standard output.
    #[must_use]
    pub fn stdout(&self) -> Vec<u8> {
        self.state
            .lock()
            .map(|state| state.stdout.clone())
            .unwrap_or_default()
    }

    /// Returns captured standard error.
    #[must_use]
    pub fn stderr(&self) -> Vec<u8> {
        self.state
            .lock()
            .map(|state| state.stderr.clone())
            .unwrap_or_default()
    }

    /// Returns retained audit events in call order.
    #[must_use]
    pub fn audit_events(&self) -> Vec<AuditEvent> {
        self.state
            .lock()
            .map(|state| state.audit.clone())
            .unwrap_or_default()
    }

    /// Discards captured output between invocations of a long-lived guest.
    /// Open descriptors, capabilities and the bounded audit log are retained.
    pub fn clear_output(&self) {
        if let Ok(mut state) = self.state.lock() {
            state.stdout.clear();
            state.stderr.clear();
        }
    }
}

/// Builder that grants WASI capabilities explicitly.
#[derive(Clone, Debug)]
pub struct WasiCtxBuilder {
    tcp: Vec<String>,
    dns: Vec<String>,
    tls: Vec<String>,
    tls_ca: Option<PathBuf>,
    inherit_output: bool,
    output_tee: Option<OutputTee>,
    arguments: Vec<Vec<u8>>,
    environment: Vec<Vec<u8>>,
    preopens: Vec<PreopenConfig>,
    sockets: Vec<SocketConfig>,
    deterministic_clock_nanos: Option<u64>,
    deterministic_rng: Option<u64>,
    limits: WasiLimits,
}

#[derive(Clone, Debug)]
struct PreopenConfig {
    host: PathBuf,
    guest: String,
    dir_perms: WasiDirPerms,
    file_perms: WasiFilePerms,
}

#[derive(Clone, Debug)]
struct SocketConfig {
    fd: u32,
    resource: SocketResource,
    permissions: WasiSocketPerms,
}

#[derive(Clone, Debug)]
enum SocketResource {
    Listener(Arc<TcpListener>),
    Stream(Arc<TcpStream>),
}

impl Default for WasiCtxBuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl WasiCtxBuilder {
    /// Creates an empty sandbox: no args, environment, directories, or network.
    #[must_use]
    pub fn new() -> Self {
        Self {
            tcp: Vec::new(),
            dns: Vec::new(),
            tls: Vec::new(),
            tls_ca: None,
            inherit_output: false,
            output_tee: None,
            arguments: Vec::new(),
            environment: Vec::new(),
            preopens: Vec::new(),
            sockets: Vec::new(),
            deterministic_clock_nanos: None,
            deterministic_rng: None,
            limits: WasiLimits::default(),
        }
    }

    /// Streams writes to the host's stdout and stderr, bypassing in-memory capture.
    #[must_use]
    pub const fn inherit_output(mut self) -> Self {
        self.inherit_output = true;
        self
    }

    /// Mirrors captured stdout and stderr bytes to the callback as the guest writes them.
    #[must_use]
    pub fn tee_output(mut self, callback: impl Fn(&[u8]) + Send + Sync + 'static) -> Self {
        self.output_tee = Some(OutputTee(Arc::new(callback)));
        self
    }

    /// Adds one guest argument.
    #[must_use]
    pub fn arg(mut self, argument: impl AsRef<[u8]>) -> Self {
        self.arguments.push(argument.as_ref().to_vec());
        self
    }

    /// Adds one explicit `KEY=VALUE` environment entry.
    #[must_use]
    pub fn env(mut self, key: &str, value: &str) -> Self {
        self.environment.push(format!("{key}={value}").into_bytes());
        self
    }

    /// Explicitly copies host process arguments.
    #[must_use]
    pub fn inherit_args(mut self) -> Self {
        self.arguments.extend(
            std::env::args_os().map(|value| value.to_string_lossy().into_owned().into_bytes()),
        );
        self
    }

    /// Explicitly copies the host process environment.
    #[must_use]
    pub fn inherit_env(mut self) -> Self {
        self.environment
            .extend(std::env::vars_os().map(|(key, value)| {
                format!("{}={}", key.to_string_lossy(), value.to_string_lossy()).into_bytes()
            }));
        self
    }

    /// Grants a host directory at a guest-visible absolute path.
    #[must_use]
    pub fn preopened_dir(mut self, host: impl Into<PathBuf>, guest: impl Into<String>) -> Self {
        self.preopens.push(PreopenConfig {
            host: host.into(),
            guest: guest.into(),
            dir_perms: WasiDirPerms::ALL,
            file_perms: WasiFilePerms::ALL,
        });
        self
    }

    /// Grants a read-only host directory at a guest-visible absolute path.
    #[must_use]
    pub fn preopened_dir_read_only(
        mut self,
        host: impl Into<PathBuf>,
        guest: impl Into<String>,
    ) -> Self {
        self.preopens.push(PreopenConfig {
            host: host.into(),
            guest: guest.into(),
            dir_perms: WasiDirPerms::READ,
            file_perms: WasiFilePerms::READ,
        });
        self
    }

    /// Grants explicit directory and inherited file permissions at a guest path.
    #[must_use]
    pub fn preopened_dir_with_permissions(
        mut self,
        host: impl Into<PathBuf>,
        guest: impl Into<String>,
        dir_perms: WasiDirPerms,
        file_perms: WasiFilePerms,
    ) -> Self {
        self.preopens.push(PreopenConfig {
            host: host.into(),
            guest: guest.into(),
            dir_perms,
            file_perms,
        });
        self
    }

    /// Allows address, TXT and `MongoDB` SRV queries for one name. Returned
    /// endpoints still require independent TCP or TLS grants.
    #[must_use]
    pub fn allow_dns(mut self, name: impl Into<String>) -> Self {
        self.dns.push(name.into());
        self
    }

    /// Allows plaintext TCP and DNS lookup for one exact `HOST:PORT` endpoint.
    /// Use `[IPv6]:PORT` for an IPv6 literal.
    #[must_use]
    pub fn allow_tcp(mut self, authority: impl Into<String>) -> Self {
        self.tcp.push(authority.into());
        self
    }

    /// Allows verified TLS and DNS lookup for one exact `HOST:PORT` endpoint.
    /// This permission does not grant a plaintext TCP connection.
    #[must_use]
    pub fn allow_tls(mut self, authority: impl Into<String>) -> Self {
        self.tls.push(authority.into());
        self
    }

    /// Replaces the system TLS roots with a host-supplied PEM trust bundle.
    #[must_use]
    pub fn tls_ca_file(mut self, path: impl Into<PathBuf>) -> Self {
        self.tls_ca = Some(path.into());
        self
    }

    /// Grants a host-created TCP listener at an explicit guest file descriptor.
    #[must_use]
    pub fn preopened_tcp_listener(self, fd: u32, listener: TcpListener) -> Self {
        self.preopened_tcp_listener_with_permissions(fd, listener, WasiSocketPerms::ACCEPT)
    }

    /// Grants selected operations on a host-created TCP listener.
    #[must_use]
    pub fn preopened_tcp_listener_with_permissions(
        mut self,
        fd: u32,
        listener: TcpListener,
        permissions: WasiSocketPerms,
    ) -> Self {
        self.sockets.push(SocketConfig {
            fd,
            resource: SocketResource::Listener(Arc::new(listener)),
            permissions,
        });
        self
    }

    /// Grants a host-created connected TCP stream at an explicit guest file descriptor.
    #[must_use]
    pub fn preopened_tcp_stream(self, fd: u32, stream: TcpStream) -> Self {
        self.preopened_tcp_stream_with_permissions(
            fd,
            stream,
            WasiSocketPerms::RECEIVE | WasiSocketPerms::SEND | WasiSocketPerms::SHUTDOWN,
        )
    }

    /// Grants selected operations on a host-created connected TCP stream.
    #[must_use]
    pub fn preopened_tcp_stream_with_permissions(
        mut self,
        fd: u32,
        stream: TcpStream,
        permissions: WasiSocketPerms,
    ) -> Self {
        self.sockets.push(SocketConfig {
            fd,
            resource: SocketResource::Stream(Arc::new(stream)),
            permissions,
        });
        self
    }

    /// Enables reproducible clock and random results.
    #[must_use]
    pub const fn deterministic(mut self, seed: u64, clock_nanos: u64) -> Self {
        self.deterministic_rng = Some(seed);
        self.deterministic_clock_nanos = Some(clock_nanos);
        self
    }

    /// Replaces WASI resource limits.
    #[must_use]
    pub const fn limits(mut self, limits: WasiLimits) -> Self {
        self.limits = limits;
        self
    }

    /// Validates preopens and builds the shared context.
    ///
    /// # Errors
    ///
    /// Returns an I/O error for invalid grants, preopens or TLS trust roots.
    pub fn build(self) -> std::io::Result<WasiCtx> {
        validate_preopens(&self.preopens, self.limits)?;
        validate_sockets(&self.sockets, self.preopens.len(), self.limits)?;
        let network =
            host::network::Network::new(&self.tcp, &self.tls, &self.dns, self.tls_ca.as_deref())?;
        let mut descriptors = HashMap::new();
        descriptors.insert(0, DescriptorEntry::new_stdio(StdioKind::Stdin));
        descriptors.insert(1, DescriptorEntry::new_stdio(StdioKind::Stdout));
        descriptors.insert(2, DescriptorEntry::new_stdio(StdioKind::Stderr));
        for socket in self.sockets {
            let resource = match socket.resource {
                SocketResource::Listener(listener) => {
                    Descriptor::TcpListener(host::network::Listener::new(&listener)?)
                }
                SocketResource::Stream(stream) => {
                    Descriptor::TcpStream(host::network::Stream::new(&stream)?)
                }
            };
            descriptors.insert(
                socket.fd,
                DescriptorEntry::new_socket(resource, socket.permissions),
            );
        }
        let mut candidate_fd = 3_u32;
        for preopen in self.preopens {
            let PreopenConfig {
                host,
                guest,
                dir_perms,
                file_perms,
            } = preopen;
            let directory = Dir::open_ambient_dir(&host, ambient_authority())?;
            while descriptors.contains_key(&candidate_fd) {
                candidate_fd = candidate_fd
                    .checked_add(1)
                    .ok_or_else(|| std::io::Error::other("too many descriptors"))?;
            }
            let fd = candidate_fd;
            candidate_fd = candidate_fd
                .checked_add(1)
                .ok_or_else(|| std::io::Error::other("too many descriptors"))?;
            descriptors.insert(
                fd,
                DescriptorEntry::new_preopen(
                    Descriptor::Preopen { directory, guest },
                    dir_perms,
                    file_perms,
                ),
            );
        }
        let next_fd = descriptors
            .keys()
            .max()
            .copied()
            .unwrap_or(2)
            .saturating_add(1);
        Ok(WasiCtx {
            network,
            inherit_output: self.inherit_output,
            output_tee: self.output_tee,
            arguments: self.arguments,
            environment: self.environment,
            deterministic_clock_nanos: self.deterministic_clock_nanos,
            monotonic_origin: Instant::now(),
            limits: self.limits,
            state: Mutex::new(WasiState {
                descriptors,
                nonblocking_waker: None,
                next_fd,
                stdout: Vec::new(),
                stderr: Vec::new(),
                audit: Vec::new(),
                deterministic_rng: self.deterministic_rng,
            }),
        })
    }
}

fn validate_sockets(
    sockets: &[SocketConfig],
    preopen_count: usize,
    limits: WasiLimits,
) -> std::io::Result<()> {
    if sockets.len().saturating_add(preopen_count) > limits.max_open_files {
        return Err(invalid_preopen(
            "preopened resources exceed the open-file limit",
        ));
    }
    let mut fds = std::collections::HashSet::with_capacity(sockets.len());
    for socket in sockets {
        if socket.fd < 3 {
            return Err(invalid_preopen("preopened socket fd must be at least 3"));
        }
        if !fds.insert(socket.fd) {
            return Err(invalid_preopen("preopened socket fds must be unique"));
        }
        match socket.resource {
            SocketResource::Listener(_)
                if socket.permissions.contains(WasiSocketPerms::RECEIVE)
                    || socket.permissions.contains(WasiSocketPerms::SEND)
                    || socket.permissions.contains(WasiSocketPerms::SHUTDOWN) =>
            {
                return Err(invalid_preopen("listener can only accept connections"));
            }
            SocketResource::Stream(_) if socket.permissions.contains(WasiSocketPerms::ACCEPT) => {
                return Err(invalid_preopen("connected stream cannot accept"));
            }
            _ => {}
        }
    }
    Ok(())
}

fn validate_preopens(preopens: &[PreopenConfig], limits: WasiLimits) -> std::io::Result<()> {
    if preopens.len() > limits.max_open_files {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "preopens exceed the open-file limit",
        ));
    }
    let mut components = Vec::with_capacity(preopens.len());
    for preopen in preopens {
        if preopen.guest.len() > limits.max_path_bytes {
            return Err(invalid_preopen("guest preopen path is too long"));
        }
        components.push(guest_preopen_components(&preopen.guest)?);
    }
    for left in 0..components.len() {
        for right in left + 1..components.len() {
            if path_prefix(&components[left], &components[right])
                || path_prefix(&components[right], &components[left])
            {
                return Err(invalid_preopen("guest preopen paths overlap"));
            }
        }
    }
    Ok(())
}

fn guest_preopen_components(path: &str) -> std::io::Result<Vec<&str>> {
    if path == "/" {
        return Ok(Vec::new());
    }
    if !path.starts_with('/') || path.ends_with('/') || path.contains('\\') || path.contains('\0') {
        return Err(invalid_preopen(
            "guest preopen path must be a normalized absolute WASI path",
        ));
    }
    let components = path[1..].split('/').collect::<Vec<_>>();
    if components
        .iter()
        .any(|component| component.is_empty() || matches!(*component, "." | ".."))
    {
        return Err(invalid_preopen(
            "guest preopen path must be a normalized absolute WASI path",
        ));
    }
    Ok(components)
}

fn path_prefix(left: &[&str], right: &[&str]) -> bool {
    left.len() <= right.len() && left.iter().zip(right).all(|(left, right)| left == right)
}

fn invalid_preopen(message: &'static str) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidInput, message)
}

/// Defines supported Preview 1 and sandboxed `wasmd_net_v1` imports.
pub fn add_to_linker(linker: &mut Linker, context: &std::sync::Arc<WasiCtx>) {
    host::add_to_linker(linker, context);
    host::network::add_to_linker(linker, context, false);
}

/// Defines the same imports with asynchronous DNS, connect, polling and socket
/// operations. Drive the instance using the runtime's asynchronous executor.
pub fn add_to_linker_async(linker: &mut Linker, context: &Arc<WasiCtx>) {
    host::add_to_linker(linker, context);
    host::network::add_to_linker(linker, context, true);
}

fn safe_relative(path: &Path) -> bool {
    if path.as_os_str().is_empty() {
        return false;
    }
    let mut depth = 0_usize;
    for component in path.components() {
        match component {
            std::path::Component::Normal(_) => depth += 1,
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir if depth != 0 => depth -= 1,
            _ => return false,
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::{
        WasiCtx, WasiDirPerms, WasiFilePerms, WasiSocketPerms, add_to_linker, host, safe_relative,
    };
    use std::{
        fs,
        io::{Read, Write},
        net::{TcpListener, TcpStream},
        sync::Arc,
        time::Duration,
    };
    use wasmd_binary::decode_module;
    use wasmd_runtime::{Instance, Linker, Store, Trap, Value};
    use wasmd_validation::ValidatedModule;

    #[test]
    fn wasi_relative_paths_accept_current_directory_but_reject_escape() {
        assert!(safe_relative(std::path::Path::new(".")));
        assert!(safe_relative(std::path::Path::new("./child")));
        assert!(safe_relative(std::path::Path::new(
            "dir/nested/../../child"
        )));
        assert!(!safe_relative(std::path::Path::new("")));
        assert!(!safe_relative(std::path::Path::new("../child")));
        assert!(!safe_relative(std::path::Path::new("/child")));
    }

    fn instantiate(source: &str, context: &Arc<WasiCtx>) -> (Instance, Store) {
        let bytes = wasmd_text::encode(source).unwrap();
        let module = ValidatedModule::new(decode_module(&bytes).unwrap()).unwrap();
        let mut linker = Linker::new();
        add_to_linker(&mut linker, context);
        let mut store = Store::default_config();
        let instance = Instance::instantiate(module, &linker, &mut store).unwrap();
        (instance, store)
    }

    fn read_first_byte_module(path: &str) -> String {
        format!(
            r#"(module
              (import "wasi_snapshot_preview1" "path_open" (func $open (param i32 i32 i32 i32 i32 i64 i64 i32 i32) (result i32)))
              (import "wasi_snapshot_preview1" "fd_read" (func $read (param i32 i32 i32 i32) (result i32)))
              (memory 1)
              (data (i32.const 32) "{path}")
              (func (export "open") (result i32)
                i32.const 3 i32.const 0 i32.const 32 i32.const {length} i32.const 0
                i64.const 2 i64.const 0 i32.const 0 i32.const 0 call $open)
              (func (export "read") (result i32)
                i32.const 8 i32.const 64 i32.store
                i32.const 12 i32.const 1 i32.store
                i32.const 0 i32.load i32.const 8 i32.const 1 i32.const 16 call $read drop
                i32.const 64 i32.load8_u))"#,
            length = path.len()
        )
    }

    #[test]
    fn tee_mirrors_only_the_iovecs_captured_before_a_write_fault() {
        let mirrored = Arc::new(std::sync::Mutex::new(Vec::<u8>::new()));
        let sink = Arc::clone(&mirrored);
        let context = Arc::new(
            WasiCtx::builder()
                .tee_output(move |bytes| sink.lock().unwrap().extend_from_slice(bytes))
                .build()
                .unwrap(),
        );
        let source = r#"(module
            (import "wasi_snapshot_preview1" "fd_write" (func $write (param i32 i32 i32 i32) (result i32)))
            (memory 1)
            (data (i32.const 64) "\00\ff")
            (func (export "write") (param $fd i32) (param $count i32) (result i32)
                (i32.store (i32.const 0) (i32.const 64))
                (i32.store (i32.const 4) (i32.const 2))
                (i32.store (i32.const 8) (i32.const 65536))
                (i32.store (i32.const 12) (i32.const 1))
                local.get $fd i32.const 0 local.get $count i32.const 16 call $write))"#;
        let (instance, mut store) = instantiate(source, &context);
        for (fd, count, errno) in [(1, 1, 0), (2, 2, 21)] {
            assert_eq!(
                instance.invoke(&mut store, "write", &[Value::I32(fd), Value::I32(count)]),
                Ok(vec![Value::I32(errno)])
            );
        }
        assert_eq!(context.stdout(), [0, 255]);
        assert_eq!(context.stderr(), [0, 255]);
        assert_eq!(*mirrored.lock().unwrap(), [0, 255, 0, 255]);
    }

    #[cfg(unix)]
    fn symlink_directory(target: &std::path::Path, link: &std::path::Path) -> std::io::Result<()> {
        std::os::unix::fs::symlink(target, link)
    }

    #[cfg(windows)]
    fn symlink_directory(target: &std::path::Path, link: &std::path::Path) -> std::io::Result<()> {
        std::os::windows::fs::symlink_dir(target, link)
    }

    #[test]
    fn args_environment_clock_random_stdio_and_exit_work() {
        let context = Arc::new(
            WasiCtx::builder()
                .arg("app")
                .arg("x")
                .env("A", "B")
                .deterministic(7, 123_456)
                .build()
                .unwrap(),
        );
        let source = r#"(module
          (import "wasi_snapshot_preview1" "args_sizes_get" (func $args (param i32 i32) (result i32)))
          (import "wasi_snapshot_preview1" "environ_sizes_get" (func $env (param i32 i32) (result i32)))
          (import "wasi_snapshot_preview1" "clock_time_get" (func $clock (param i32 i64 i32) (result i32)))
          (import "wasi_snapshot_preview1" "random_get" (func $random (param i32 i32) (result i32)))
          (import "wasi_snapshot_preview1" "fd_write" (func $write (param i32 i32 i32 i32) (result i32)))
          (import "wasi_snapshot_preview1" "proc_exit" (func $exit (param i32)))
          (memory 1)
          (data (i32.const 64) "ok")
          (func (export "probe") (result i32 i32 i64)
            i32.const 0 i32.const 4 call $args drop
            i32.const 8 i32.const 12 call $env drop
            i32.const 0 i64.const 0 i32.const 16 call $clock drop
            i32.const 32 i32.const 4 call $random drop
            i32.const 48 i32.const 64 i32.store
            i32.const 52 i32.const 2 i32.store
            i32.const 1 i32.const 48 i32.const 1 i32.const 40 call $write drop
            i32.const 0 i32.load
            i32.const 8 i32.load
            i32.const 16 i64.load)
          (func (export "exit") i32.const 7 call $exit))"#;
        let (instance, mut store) = instantiate(source, &context);
        assert_eq!(
            instance.invoke(&mut store, "probe", &[]),
            Ok(vec![Value::I32(2), Value::I32(1), Value::I64(123_456)])
        );
        assert_eq!(context.stdout(), b"ok");
        assert_eq!(
            instance.invoke(&mut store, "exit", &[]),
            Err(Trap::ProcessExit(7))
        );
        assert!(
            context
                .audit_events()
                .iter()
                .any(|event| event.operation == "random_get")
        );
    }

    #[test]
    fn preopen_allows_relative_io_and_blocks_escape() {
        let root = std::env::temp_dir().join(format!("wasmd-wasi-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("input.txt"), b"hello").unwrap();
        let context = Arc::new(
            WasiCtx::builder()
                .preopened_dir(&root, "/sandbox")
                .build()
                .unwrap(),
        );
        let source = r#"(module
          (import "wasi_snapshot_preview1" "path_open" (func $open (param i32 i32 i32 i32 i32 i64 i64 i32 i32) (result i32)))
          (import "wasi_snapshot_preview1" "fd_read" (func $read (param i32 i32 i32 i32) (result i32)))
          (memory 1)
          (data (i32.const 32) "input.txt")
          (data (i32.const 48) "../secret")
          (func (export "read") (result i32)
            i32.const 3 i32.const 0 i32.const 32 i32.const 9 i32.const 0 i64.const 2 i64.const 0 i32.const 0 i32.const 0 call $open drop
            i32.const 8 i32.const 64 i32.store
            i32.const 12 i32.const 5 i32.store
            i32.const 0 i32.load i32.const 8 i32.const 1 i32.const 16 call $read drop
            i32.const 64 i32.load8_u)
          (func (export "escape") (result i32)
            i32.const 3 i32.const 0 i32.const 48 i32.const 9 i32.const 0 i64.const 2 i64.const 0 i32.const 0 i32.const 0 call $open))"#;
        let (instance, mut store) = instantiate(source, &context);
        assert_eq!(
            instance.invoke(&mut store, "read", &[]),
            Ok(vec![Value::I32(u32::from(b'h'))])
        );
        assert_eq!(
            instance.invoke(&mut store, "escape", &[]),
            Ok(vec![Value::I32(63)])
        );
        assert!(
            context
                .audit_events()
                .iter()
                .any(|event| event.operation == "path_open")
        );
        drop(instance);
        drop(store);
        drop(context);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn socket_abi_is_linked_but_empty_context_has_no_network_capability() {
        let context = Arc::new(WasiCtx::builder().build().unwrap());
        let source = r#"(module
          (import "wasi_snapshot_preview1" "sock_shutdown" (func $shutdown (param i32 i32) (result i32)))
          (func (export "missing") (result i32) i32.const 3 i32.const 3 call $shutdown)
          (func (export "stdio") (result i32) i32.const 1 i32.const 3 call $shutdown))"#;
        let (instance, mut store) = instantiate(source, &context);
        assert_eq!(
            instance.invoke(&mut store, "missing", &[]),
            Ok(vec![Value::I32(8)])
        );
        assert_eq!(
            instance.invoke(&mut store, "stdio", &[]),
            Ok(vec![Value::I32(57)])
        );
    }

    fn tcp_pair() -> (TcpStream, TcpStream) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (server, _) = listener.accept().unwrap();
        (client, server)
    }

    #[test]
    fn explicitly_preopened_stream_supports_recv_send_and_shutdown() {
        let (mut client, server) = tcp_pair();
        client.write_all(b"ping").unwrap();
        let context = Arc::new(
            WasiCtx::builder()
                .preopened_tcp_stream(3, server)
                .build()
                .unwrap(),
        );
        let source = r#"(module
          (import "wasi_snapshot_preview1" "sock_recv" (func $recv (param i32 i32 i32 i32 i32 i32) (result i32)))
          (import "wasi_snapshot_preview1" "sock_send" (func $send (param i32 i32 i32 i32 i32) (result i32)))
          (import "wasi_snapshot_preview1" "sock_shutdown" (func $shutdown (param i32 i32) (result i32)))
          (memory 1)
          (data (i32.const 64) "pong")
          (func (export "roundtrip") (result i32 i32 i32 i32 i32 i32)
            i32.const 0 i32.const 32 i32.store
            i32.const 4 i32.const 4 i32.store
            i32.const 3 i32.const 0 i32.const 1 i32.const 0 i32.const 8 i32.const 12 call $recv
            i32.const 8 i32.load
            i32.const 32 i32.load
            i32.const 16 i32.const 64 i32.store
            i32.const 20 i32.const 4 i32.store
            i32.const 3 i32.const 16 i32.const 1 i32.const 0 i32.const 24 call $send
            i32.const 24 i32.load
            i32.const 3 i32.const 2 call $shutdown))"#;
        let (instance, mut store) = instantiate(source, &context);
        assert_eq!(
            instance.invoke(&mut store, "roundtrip", &[]),
            Ok(vec![
                Value::I32(0),
                Value::I32(4),
                Value::I32(u32::from_le_bytes(*b"ping")),
                Value::I32(0),
                Value::I32(4),
                Value::I32(0),
            ])
        );
        let mut reply = [0_u8; 4];
        client.read_exact(&mut reply).unwrap();
        assert_eq!(&reply, b"pong");
    }

    #[test]
    fn explicitly_preopened_listener_accepts_and_enforces_open_limit() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let context = Arc::new(
            WasiCtx::builder()
                .preopened_tcp_listener(7, listener)
                .build()
                .unwrap(),
        );
        let connector = std::thread::spawn(move || TcpStream::connect(address).unwrap());
        let source = r#"(module
          (import "wasi_snapshot_preview1" "sock_accept" (func $accept (param i32 i32 i32) (result i32)))
          (memory 1)
          (func (export "accept") (result i32 i32)
            i32.const 7 i32.const 0 i32.const 0 call $accept
            i32.const 0 i32.load))"#;
        let (instance, mut store) = instantiate(source, &context);
        assert_eq!(
            instance.invoke(&mut store, "accept", &[]),
            Ok(vec![Value::I32(0), Value::I32(8)])
        );
        drop(connector.join().unwrap());

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let limits = super::WasiLimits {
            max_open_files: 1,
            ..super::WasiLimits::default()
        };
        let context = Arc::new(
            WasiCtx::builder()
                .preopened_tcp_listener(7, listener)
                .limits(limits)
                .build()
                .unwrap(),
        );
        let connector = std::thread::spawn(move || TcpStream::connect(address).unwrap());
        let (instance, mut store) = instantiate(source, &context);
        assert_eq!(
            instance.invoke(&mut store, "accept", &[]),
            Ok(vec![Value::I32(58), Value::I32(0)])
        );
        drop(connector.join().unwrap());
    }

    #[test]
    fn socket_permissions_and_builder_validation_are_enforced() {
        let (_client, server) = tcp_pair();
        let context = Arc::new(
            WasiCtx::builder()
                .preopened_tcp_stream_with_permissions(3, server, WasiSocketPerms::SEND)
                .build()
                .unwrap(),
        );
        let source = r#"(module
          (import "wasi_snapshot_preview1" "sock_recv" (func $recv (param i32 i32 i32 i32 i32 i32) (result i32)))
          (memory 1)
          (func (export "recv") (result i32)
            i32.const 0 i32.const 32 i32.store
            i32.const 4 i32.const 1 i32.store
            i32.const 3 i32.const 0 i32.const 1 i32.const 0 i32.const 8 i32.const 12 call $recv))"#;
        let (instance, mut store) = instantiate(source, &context);
        assert_eq!(
            instance.invoke(&mut store, "recv", &[]),
            Ok(vec![Value::I32(76)])
        );

        let (mut client, server) = tcp_pair();
        client.write_all(b"x").unwrap();
        let context = Arc::new(
            WasiCtx::builder()
                .preopened_tcp_stream_with_permissions(3, server, WasiSocketPerms::RECEIVE)
                .build()
                .unwrap(),
        );
        let source = r#"(module
          (import "wasi_snapshot_preview1" "sock_recv" (func $recv (param i32 i32 i32 i32 i32 i32) (result i32)))
          (memory 1)
          (func (export "hostile") (result i32)
            i32.const 0 i32.const 65535 i32.store
            i32.const 4 i32.const 2 i32.store
            i32.const 3 i32.const 0 i32.const 1 i32.const 0 i32.const 8 i32.const 12 call $recv)
          (func (export "valid") (result i32 i32)
            i32.const 0 i32.const 32 i32.store
            i32.const 4 i32.const 1 i32.store
            i32.const 3 i32.const 0 i32.const 1 i32.const 0 i32.const 8 i32.const 12 call $recv
            i32.const 32 i32.load8_u))"#;
        let (instance, mut store) = instantiate(source, &context);
        assert_eq!(
            instance.invoke(&mut store, "hostile", &[]),
            Ok(vec![Value::I32(21)])
        );
        assert_eq!(
            instance.invoke(&mut store, "valid", &[]),
            Ok(vec![Value::I32(0), Value::I32(u32::from(b'x'))])
        );

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        assert!(
            WasiCtx::builder()
                .preopened_tcp_listener(2, listener)
                .build()
                .is_err()
        );
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        assert!(
            WasiCtx::builder()
                .preopened_tcp_listener_with_permissions(3, listener, WasiSocketPerms::RECEIVE,)
                .build()
                .is_err()
        );
    }

    #[test]
    fn hostile_guest_ranges_and_oversized_paths_return_errno() {
        let root = std::env::temp_dir().join(format!("wasmd-wasi-hostile-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        let context = Arc::new(
            WasiCtx::builder()
                .preopened_dir(&root, "/sandbox")
                .build()
                .unwrap(),
        );
        let source = r#"(module
          (import "wasi_snapshot_preview1" "random_get" (func $random (param i32 i32) (result i32)))
          (import "wasi_snapshot_preview1" "path_open" (func $open (param i32 i32 i32 i32 i32 i64 i64 i32 i32) (result i32)))
          (memory 1)
          (func (export "probe") (result i32 i32)
            i32.const 65530 i32.const 32 call $random
            i32.const 3 i32.const 0 i32.const 0 i32.const 4097 i32.const 0
            i64.const 0 i64.const 0 i32.const 0 i32.const 0 call $open))"#;
        let (instance, mut store) = instantiate(source, &context);
        assert_eq!(
            instance.invoke(&mut store, "probe", &[]),
            Ok(vec![Value::I32(21), Value::I32(37)])
        );
        drop(instance);
        drop(store);
        drop(context);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn descriptor_rights_are_reported_enforced_and_only_attenuated() {
        let root = std::env::temp_dir().join(format!("wasmd-wasi-rights-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("input.txt"), b"hello").unwrap();
        let context = Arc::new(
            WasiCtx::builder()
                .preopened_dir(&root, "/sandbox")
                .build()
                .unwrap(),
        );
        let source = r#"(module
          (import "wasi_snapshot_preview1" "path_open" (func $open (param i32 i32 i32 i32 i32 i64 i64 i32 i32) (result i32)))
          (import "wasi_snapshot_preview1" "fd_read" (func $read (param i32 i32 i32 i32) (result i32)))
          (import "wasi_snapshot_preview1" "fd_write" (func $write (param i32 i32 i32 i32) (result i32)))
          (import "wasi_snapshot_preview1" "fd_fdstat_get" (func $stat (param i32 i32) (result i32)))
          (import "wasi_snapshot_preview1" "fd_fdstat_set_rights" (func $rights (param i32 i64 i64) (result i32)))
          (memory 1)
          (data (i32.const 32) "input.txt")
          (data (i32.const 64) "x")
          (func (export "open_read") (result i32)
            i32.const 3 i32.const 0 i32.const 32 i32.const 9 i32.const 0
            i64.const 2 i64.const 0 i32.const 0 i32.const 0 call $open)
          (func (export "write_denied") (result i32)
            i32.const 80 i32.const 64 i32.store
            i32.const 84 i32.const 1 i32.store
            i32.const 0 i32.load i32.const 80 i32.const 1 i32.const 96 call $write)
          (func (export "attenuate") (result i32)
            i32.const 0 i32.load i64.const 0 i64.const 0 call $rights)
          (func (export "read_denied") (result i32)
            i32.const 80 i32.const 64 i32.store
            i32.const 84 i32.const 1 i32.store
            i32.const 0 i32.load i32.const 80 i32.const 1 i32.const 96 call $read)
          (func (export "restore_denied") (result i32)
            i32.const 0 i32.load i64.const 2 i64.const 0 call $rights)
          (func (export "overreach") (result i32)
            i32.const 3 i32.const 0 i32.const 32 i32.const 9 i32.const 0
            i64.const -1 i64.const 0 i32.const 0 i32.const 100 call $open)
          (func (export "preopen_rights") (result i64)
            i32.const 3 i32.const 128 call $stat drop
            i32.const 136 i64.load))"#;
        let (instance, mut store) = instantiate(source, &context);
        assert_eq!(
            instance.invoke(&mut store, "preopen_rights", &[]),
            Ok(vec![Value::I64(
                host::preopen_rights(WasiDirPerms::ALL, WasiFilePerms::ALL).0,
            )])
        );
        assert_eq!(
            instance.invoke(&mut store, "open_read", &[]),
            Ok(vec![Value::I32(0)])
        );
        assert_eq!(
            instance.invoke(&mut store, "write_denied", &[]),
            Ok(vec![Value::I32(76)])
        );
        assert_eq!(
            instance.invoke(&mut store, "attenuate", &[]),
            Ok(vec![Value::I32(0)])
        );
        assert_eq!(
            instance.invoke(&mut store, "read_denied", &[]),
            Ok(vec![Value::I32(76)])
        );
        assert_eq!(
            instance.invoke(&mut store, "restore_denied", &[]),
            Ok(vec![Value::I32(76)])
        );
        assert_eq!(
            instance.invoke(&mut store, "overreach", &[]),
            Ok(vec![Value::I32(76)])
        );
        drop(instance);
        drop(store);
        drop(context);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn read_only_preopen_rejects_write_and_directory_mutation() {
        let root = std::env::temp_dir().join(format!("wasmd-wasi-readonly-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("input.txt"), b"hello").unwrap();
        let context = Arc::new(
            WasiCtx::builder()
                .preopened_dir_read_only(&root, "/readonly")
                .build()
                .unwrap(),
        );
        let source = r#"(module
          (import "wasi_snapshot_preview1" "path_open" (func $open (param i32 i32 i32 i32 i32 i64 i64 i32 i32) (result i32)))
          (import "wasi_snapshot_preview1" "path_create_directory" (func $mkdir (param i32 i32 i32) (result i32)))
          (import "wasi_snapshot_preview1" "fd_fdstat_get" (func $stat (param i32 i32) (result i32)))
          (memory 1)
          (data (i32.const 32) "input.txt")
          (data (i32.const 48) "new")
          (func (export "open_read") (result i32)
            i32.const 3 i32.const 0 i32.const 32 i32.const 9 i32.const 0
            i64.const 2 i64.const 0 i32.const 0 i32.const 0 call $open)
          (func (export "open_write") (result i32)
            i32.const 3 i32.const 0 i32.const 32 i32.const 9 i32.const 0
            i64.const 64 i64.const 0 i32.const 0 i32.const 4 call $open)
          (func (export "mkdir") (result i32)
            i32.const 3 i32.const 48 i32.const 3 call $mkdir)
          (func (export "base_rights") (result i64)
            i32.const 3 i32.const 128 call $stat drop
            i32.const 136 i64.load)
          (func (export "inheriting_rights") (result i64)
            i32.const 3 i32.const 128 call $stat drop
            i32.const 144 i64.load))"#;
        let (instance, mut store) = instantiate(source, &context);
        let (base, inheriting) = host::preopen_rights(WasiDirPerms::READ, WasiFilePerms::READ);
        assert_eq!(
            instance.invoke(&mut store, "base_rights", &[]),
            Ok(vec![Value::I64(base)])
        );
        assert_eq!(
            instance.invoke(&mut store, "inheriting_rights", &[]),
            Ok(vec![Value::I64(inheriting)])
        );
        assert_eq!(
            instance.invoke(&mut store, "open_read", &[]),
            Ok(vec![Value::I32(0)])
        );
        assert_eq!(
            instance.invoke(&mut store, "open_write", &[]),
            Ok(vec![Value::I32(76)])
        );
        assert_eq!(
            instance.invoke(&mut store, "mkdir", &[]),
            Ok(vec![Value::I32(76)])
        );
        assert!(!root.join("new").exists());
        drop(instance);
        drop(store);
        drop(context);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn preopen_configuration_rejects_noncanonical_duplicate_and_overlapping_paths() {
        let root = std::env::temp_dir().join(format!(
            "wasmd-wasi-preopen-validation-{}",
            std::process::id()
        ));
        fs::create_dir_all(&root).unwrap();

        for guest in [
            "",
            "relative",
            "/trailing/",
            "/a//b",
            "/a/./b",
            "/a/../b",
            "/a\\b",
        ] {
            let error = WasiCtx::builder()
                .preopened_dir(&root, guest)
                .build()
                .unwrap_err();
            assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput, "{guest}");
        }

        for (left, right) in [("/data", "/data"), ("/data", "/data/cache"), ("/", "/data")] {
            let error = WasiCtx::builder()
                .preopened_dir(&root, left)
                .preopened_dir(&root, right)
                .build()
                .unwrap_err();
            assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
            assert_eq!(error.to_string(), "guest preopen paths overlap");
        }

        let limits = super::WasiLimits {
            max_open_files: 1,
            ..super::WasiLimits::default()
        };
        let error = WasiCtx::builder()
            .limits(limits)
            .preopened_dir(&root, "/one")
            .preopened_dir(&root, "/two")
            .build()
            .unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);

        let limits = super::WasiLimits {
            max_path_bytes: 4,
            ..super::WasiLimits::default()
        };
        let error = WasiCtx::builder()
            .limits(limits)
            .preopened_dir(&root, "/long")
            .build()
            .unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn preopen_handle_remains_bound_after_host_directory_rename() {
        let base =
            std::env::temp_dir().join(format!("wasmd-wasi-handle-rename-{}", std::process::id()));
        let root = base.join("root");
        let moved = base.join("moved");
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("input.txt"), b"safe").unwrap();
        let context = Arc::new(
            WasiCtx::builder()
                .preopened_dir_read_only(&root, "/sandbox")
                .build()
                .unwrap(),
        );

        let renamed = fs::rename(&root, &moved).is_ok();
        if renamed {
            fs::create_dir(&root).unwrap();
            fs::write(root.join("input.txt"), b"replacement").unwrap();
        }

        let source = read_first_byte_module("input.txt");
        let (instance, mut store) = instantiate(&source, &context);
        assert_eq!(
            instance.invoke(&mut store, "open", &[]),
            Ok(vec![Value::I32(0)])
        );
        assert_eq!(
            instance.invoke(&mut store, "read", &[]),
            Ok(vec![Value::I32(u32::from(b's'))])
        );
        drop(instance);
        drop(store);
        drop(context);
        if root.exists() {
            fs::remove_dir_all(&root).unwrap();
        }
        if moved.exists() {
            fs::remove_dir_all(&moved).unwrap();
        }
        fs::remove_dir(base).unwrap();
    }

    #[test]
    fn directory_symlink_cannot_escape_preopen_handle() {
        let base =
            std::env::temp_dir().join(format!("wasmd-wasi-handle-symlink-{}", std::process::id()));
        let root = base.join("root");
        let outside = base.join("outside");
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("secret.txt"), b"secret").unwrap();
        let link = root.join("escape");
        if let Err(error) = symlink_directory(&outside, &link) {
            if error.kind() == std::io::ErrorKind::PermissionDenied
                || error.raw_os_error() == Some(1314)
            {
                fs::remove_dir_all(base).unwrap();
                return;
            }
            panic!("failed to create test symlink: {error}");
        }
        let context = Arc::new(
            WasiCtx::builder()
                .preopened_dir_read_only(&root, "/sandbox")
                .build()
                .unwrap(),
        );
        let source = read_first_byte_module("escape/secret.txt");
        let (instance, mut store) = instantiate(&source, &context);
        let result = instance.invoke(&mut store, "open", &[]).unwrap();
        assert_ne!(result, vec![Value::I32(0)]);
        drop(instance);
        drop(store);
        drop(context);
        fs::remove_dir_all(base).unwrap();
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn extended_descriptor_operations_preserve_offsets_flags_and_directory_cookies() {
        let root = std::env::temp_dir().join(format!("wasmd-wasi-fd-ops-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("data.txt"), b"abcdef").unwrap();
        let mirrored = Arc::new(std::sync::Mutex::new(Vec::<u8>::new()));
        let sink = Arc::clone(&mirrored);
        let context = Arc::new(
            WasiCtx::builder()
                .preopened_dir(&root, "/sandbox")
                .tee_output(move |bytes| sink.lock().unwrap().extend_from_slice(bytes))
                .build()
                .unwrap(),
        );
        let source = r#"(module
          (import "wasi_snapshot_preview1" "path_open" (func $open (param i32 i32 i32 i32 i32 i64 i64 i32 i32) (result i32)))
          (import "wasi_snapshot_preview1" "fd_seek" (func $seek (param i32 i64 i32 i32) (result i32)))
          (import "wasi_snapshot_preview1" "fd_tell" (func $tell (param i32 i32) (result i32)))
          (import "wasi_snapshot_preview1" "fd_pread" (func $pread (param i32 i32 i32 i64 i32) (result i32)))
          (import "wasi_snapshot_preview1" "fd_pwrite" (func $pwrite (param i32 i32 i32 i64 i32) (result i32)))
          (import "wasi_snapshot_preview1" "fd_write" (func $fd_write (param i32 i32 i32 i32) (result i32)))
          (import "wasi_snapshot_preview1" "fd_advise" (func $advise (param i32 i64 i64 i32) (result i32)))
          (import "wasi_snapshot_preview1" "fd_allocate" (func $allocate (param i32 i64 i64) (result i32)))
          (import "wasi_snapshot_preview1" "fd_datasync" (func $datasync (param i32) (result i32)))
          (import "wasi_snapshot_preview1" "fd_fdstat_get" (func $fdstat (param i32 i32) (result i32)))
          (import "wasi_snapshot_preview1" "fd_fdstat_set_flags" (func $set_flags (param i32 i32) (result i32)))
          (import "wasi_snapshot_preview1" "fd_filestat_get" (func $filestat (param i32 i32) (result i32)))
          (import "wasi_snapshot_preview1" "fd_filestat_set_size" (func $set_size (param i32 i64) (result i32)))
          (import "wasi_snapshot_preview1" "fd_filestat_set_times" (func $set_times (param i32 i64 i64 i32) (result i32)))
          (import "wasi_snapshot_preview1" "fd_readdir" (func $readdir (param i32 i32 i32 i64 i32) (result i32)))
          (import "wasi_snapshot_preview1" "fd_renumber" (func $renumber (param i32 i32) (result i32)))
          (memory 1)
          (data (i32.const 32) "data.txt")
          (data (i32.const 64) "XY")
          (data (i32.const 72) "Z")
          (func (export "open") (result i32)
            i32.const 3 i32.const 0 i32.const 32 i32.const 8 i32.const 0
            i64.const 14680575 i64.const 0 i32.const 0 i32.const 0 call $open)
          (func (export "seek_two") (result i32)
            i32.const 0 i32.load i64.const 2 i32.const 0 i32.const 192 call $seek)
          (func (export "pwrite") (result i32)
            i32.const 80 i32.const 64 i32.store
            i32.const 84 i32.const 2 i32.store
            i32.const 0 i32.load i32.const 80 i32.const 1 i64.const 0 i32.const 96 call $pwrite)
          (func (export "pread") (result i32 i32)
            i32.const 80 i32.const 112 i32.store
            i32.const 84 i32.const 2 i32.store
            i32.const 0 i32.load i32.const 80 i32.const 1 i64.const 0 i32.const 100 call $pread
            i32.const 112 i32.load16_u)
          (func (export "tell") (result i32 i64)
            i32.const 0 i32.load i32.const 200 call $tell
            i32.const 200 i64.load)
          (func (export "allocate") (result i32)
            i32.const 0 i32.load i64.const 0 i64.const 10 call $allocate)
          (func (export "set_size") (result i32)
            i32.const 0 i32.load i64.const 6 call $set_size)
          (func (export "size") (result i32 i64)
            i32.const 0 i32.load i32.const 208 call $filestat
            i32.const 240 i64.load)
          (func (export "set_flags") (result i32)
            i32.const 0 i32.load i32.const 1 call $set_flags)
          (func (export "bad_flags") (result i32)
            i32.const 0 i32.load i32.const 32 call $set_flags)
          (func (export "flags") (result i32 i32)
            i32.const 0 i32.load i32.const 288 call $fdstat
            i32.const 290 i32.load16_u)
          (func (export "append") (result i32)
            i32.const 80 i32.const 72 i32.store
            i32.const 84 i32.const 1 i32.store
            i32.const 0 i32.load i32.const 80 i32.const 1 i32.const 96 call $fd_write)
          (func (export "advise") (result i32)
            i32.const 0 i32.load i64.const 0 i64.const 1 i32.const 0 call $advise)
          (func (export "bad_advise") (result i32)
            i32.const 0 i32.load i64.const 0 i64.const 1 i32.const 6 call $advise)
          (func (export "datasync") (result i32)
            i32.const 0 i32.load call $datasync)
          (func (export "set_times") (result i32)
            i32.const 0 i32.load i64.const 0 i64.const 1000000000 i32.const 4 call $set_times)
          (func (export "bad_times") (result i32)
            i32.const 0 i32.load i64.const 0 i64.const 0 i32.const 3 call $set_times)
          (func (export "readdir") (result i32 i32 i32 i32)
            i32.const 3 i32.const 320 i32.const 64 i64.const 0 i32.const 304 call $readdir
            i32.const 304 i32.load
            i32.const 336 i32.load
            i32.const 340 i32.load8_u)
          (func (export "readdir_end") (result i32 i32)
            i32.const 3 i32.const 320 i32.const 64 i64.const 1 i32.const 304 call $readdir
            i32.const 304 i32.load)
          (func (export "readdir_partial") (result i32 i32)
            i32.const 3 i32.const 400 i32.const 10 i64.const 0 i32.const 304 call $readdir
            i32.const 304 i32.load)
          (func (export "renumber") (result i32 i32 i32)
            i32.const 0 i32.load i32.const 10 call $renumber
            i32.const 0 i32.load i32.const 208 call $filestat
            i32.const 10 i32.const 208 call $filestat)
          (func (export "renumber_stderr") (result i32 i32 i32)
            i32.const 2 i32.const 11 call $renumber
            i32.const 2 i32.const 288 call $fdstat
            i32.const 11 i32.const 288 call $fdstat)
          (func (export "renumber_stdout") (result i32 i32)
            i32.const 10 i32.const 1 call $renumber
            i32.const 80 i32.const 72 i32.store
            i32.const 84 i32.const 1 i32.store
            i32.const 1 i32.const 80 i32.const 1 i32.const 96 call $fd_write))"#;
        let (instance, mut store) = instantiate(source, &context);
        for operation in ["open", "seek_two", "pwrite"] {
            assert_eq!(
                instance.invoke(&mut store, operation, &[]),
                Ok(vec![Value::I32(0)]),
                "{operation}"
            );
        }
        assert_eq!(
            instance.invoke(&mut store, "tell", &[]),
            Ok(vec![Value::I32(0), Value::I64(2)])
        );
        assert_eq!(
            instance.invoke(&mut store, "pread", &[]),
            Ok(vec![Value::I32(0), Value::I32(0x5958)])
        );
        assert_eq!(
            instance.invoke(&mut store, "tell", &[]),
            Ok(vec![Value::I32(0), Value::I64(2)])
        );
        assert_eq!(
            instance.invoke(&mut store, "allocate", &[]),
            Ok(vec![Value::I32(0)])
        );
        assert_eq!(
            instance.invoke(&mut store, "size", &[]),
            Ok(vec![Value::I32(0), Value::I64(10)])
        );
        for operation in ["set_size", "set_flags"] {
            assert_eq!(
                instance.invoke(&mut store, operation, &[]),
                Ok(vec![Value::I32(0)]),
                "{operation}"
            );
        }
        assert_eq!(
            instance.invoke(&mut store, "flags", &[]),
            Ok(vec![Value::I32(0), Value::I32(1)])
        );
        assert_eq!(
            instance.invoke(&mut store, "bad_flags", &[]),
            Ok(vec![Value::I32(28)])
        );
        for operation in ["append", "advise", "datasync", "set_times"] {
            assert_eq!(
                instance.invoke(&mut store, operation, &[]),
                Ok(vec![Value::I32(0)]),
                "{operation}"
            );
        }
        assert_eq!(
            instance.invoke(&mut store, "bad_advise", &[]),
            Ok(vec![Value::I32(28)])
        );
        assert_eq!(
            instance.invoke(&mut store, "bad_times", &[]),
            Ok(vec![Value::I32(28)])
        );
        assert_eq!(
            instance.invoke(&mut store, "size", &[]),
            Ok(vec![Value::I32(0), Value::I64(7)])
        );
        assert_eq!(
            instance.invoke(&mut store, "readdir", &[]),
            Ok(vec![
                Value::I32(0),
                Value::I32(64),
                Value::I32(1),
                Value::I32(3),
            ])
        );
        assert_eq!(
            instance.invoke(&mut store, "readdir_end", &[]),
            Ok(vec![Value::I32(0), Value::I32(58)])
        );
        assert_eq!(
            instance.invoke(&mut store, "readdir_partial", &[]),
            Ok(vec![Value::I32(0), Value::I32(10)])
        );
        assert_eq!(
            instance.invoke(&mut store, "renumber_stderr", &[]),
            Ok(vec![Value::I32(8), Value::I32(0), Value::I32(8)])
        );
        assert_eq!(
            instance.invoke(&mut store, "renumber", &[]),
            Ok(vec![Value::I32(8), Value::I32(0), Value::I32(8)])
        );
        assert_eq!(
            instance.invoke(&mut store, "renumber_stdout", &[]),
            Ok(vec![Value::I32(8), Value::I32(0)])
        );
        assert_eq!(context.stdout(), b"Z");
        assert_eq!(mirrored.lock().unwrap().as_slice(), b"Z");
        drop(instance);
        drop(store);
        drop(context);
        assert_eq!(fs::read(root.join("data.txt")).unwrap(), b"XYcdefZ");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn path_links_lookup_flags_and_timestamps_are_capability_relative() {
        let base = std::env::temp_dir().join(format!("wasmd-wasi-path-ops-{}", std::process::id()));
        let root = base.join("root");
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("data.txt"), b"payload").unwrap();
        fs::write(base.join("outside.txt"), b"secret").unwrap();
        let context = Arc::new(
            WasiCtx::builder()
                .preopened_dir(&root, "/sandbox")
                .build()
                .unwrap(),
        );
        let source = r#"(module
          (import "wasi_snapshot_preview1" "path_link" (func $link (param i32 i32 i32 i32 i32 i32 i32) (result i32)))
          (import "wasi_snapshot_preview1" "path_symlink" (func $symlink (param i32 i32 i32 i32 i32) (result i32)))
          (import "wasi_snapshot_preview1" "path_readlink" (func $readlink (param i32 i32 i32 i32 i32 i32) (result i32)))
          (import "wasi_snapshot_preview1" "path_filestat_get" (func $stat (param i32 i32 i32 i32 i32) (result i32)))
          (import "wasi_snapshot_preview1" "path_filestat_set_times" (func $set_times (param i32 i32 i32 i32 i64 i64 i32) (result i32)))
          (memory 1)
          (data (i32.const 32) "data.txt")
          (data (i32.const 48) "hard.txt")
          (data (i32.const 64) "sym.txt")
          (data (i32.const 80) "../outside.txt")
          (data (i32.const 96) "escape")
          (func (export "link") (result i32)
            i32.const 3 i32.const 0 i32.const 32 i32.const 8
            i32.const 3 i32.const 48 i32.const 8 call $link)
          (func (export "bad_link_flags") (result i32)
            i32.const 3 i32.const 2 i32.const 32 i32.const 8
            i32.const 3 i32.const 112 i32.const 3 call $link)
          (func (export "hard_size") (result i32 i64)
            i32.const 3 i32.const 0 i32.const 48 i32.const 8 i32.const 160 call $stat
            i32.const 192 i64.load)
          (func (export "set_hard_times") (result i32)
            i32.const 3 i32.const 0 i32.const 48 i32.const 8
            i64.const 0 i64.const 2000000000 i32.const 4 call $set_times)
          (func (export "hard_mtime") (result i32 i64)
            i32.const 3 i32.const 0 i32.const 48 i32.const 8 i32.const 160 call $stat
            i32.const 208 i64.load)
          (func (export "bad_time_lookup") (result i32)
            i32.const 3 i32.const 2 i32.const 48 i32.const 8
            i64.const 0 i64.const 0 i32.const 8 call $set_times)
          (func (export "bad_time_flags") (result i32)
            i32.const 3 i32.const 0 i32.const 48 i32.const 8
            i64.const 0 i64.const 0 i32.const 3 call $set_times)
          (func (export "symlink") (result i32)
            i32.const 32 i32.const 8 i32.const 3 i32.const 64 i32.const 7 call $symlink)
          (func (export "readlink") (result i32 i32 i64)
            i32.const 3 i32.const 64 i32.const 7 i32.const 256 i32.const 64 i32.const 240 call $readlink
            i32.const 240 i32.load
            i32.const 256 i64.load)
          (func (export "readlink_short") (result i32 i32 i32)
            i32.const 3 i32.const 64 i32.const 7 i32.const 280 i32.const 4 i32.const 240 call $readlink
            i32.const 240 i32.load
            i32.const 280 i32.load)
          (func (export "lstat_symlink") (result i32 i32)
            i32.const 3 i32.const 0 i32.const 64 i32.const 7 i32.const 160 call $stat
            i32.const 176 i32.load8_u)
          (func (export "stat_symlink") (result i32 i32)
            i32.const 3 i32.const 1 i32.const 64 i32.const 7 i32.const 160 call $stat
            i32.const 176 i32.load8_u)
          (func (export "bad_stat_lookup") (result i32)
            i32.const 3 i32.const 2 i32.const 64 i32.const 7 i32.const 160 call $stat)
          (func (export "set_symlink_nofollow") (result i32)
            i32.const 3 i32.const 0 i32.const 64 i32.const 7
            i64.const 0 i64.const 3000000000 i32.const 4 call $set_times)
          (func (export "set_symlink_follow") (result i32)
            i32.const 3 i32.const 1 i32.const 64 i32.const 7
            i64.const 0 i64.const 4000000000 i32.const 4 call $set_times)
          (func (export "escape_symlink") (result i32)
            i32.const 80 i32.const 14 i32.const 3 i32.const 96 i32.const 6 call $symlink)
          (func (export "escape_lstat") (result i32 i32)
            i32.const 3 i32.const 0 i32.const 96 i32.const 6 i32.const 160 call $stat
            i32.const 176 i32.load8_u)
          (func (export "escape_follow") (result i32)
            i32.const 3 i32.const 1 i32.const 96 i32.const 6 i32.const 160 call $stat))"#;
        let (instance, mut store) = instantiate(source, &context);
        assert_eq!(
            instance.invoke(&mut store, "link", &[]),
            Ok(vec![Value::I32(0)])
        );
        assert_eq!(
            instance.invoke(&mut store, "bad_link_flags", &[]),
            Ok(vec![Value::I32(28)])
        );
        assert_eq!(
            instance.invoke(&mut store, "hard_size", &[]),
            Ok(vec![Value::I32(0), Value::I64(7)])
        );
        assert_eq!(
            instance.invoke(&mut store, "set_hard_times", &[]),
            Ok(vec![Value::I32(0)])
        );
        assert_eq!(
            instance.invoke(&mut store, "hard_mtime", &[]),
            Ok(vec![Value::I32(0), Value::I64(2_000_000_000)])
        );
        for operation in ["bad_time_lookup", "bad_time_flags"] {
            assert_eq!(
                instance.invoke(&mut store, operation, &[]),
                Ok(vec![Value::I32(28)]),
                "{operation}"
            );
        }

        let symlink_errno = instance.invoke(&mut store, "symlink", &[]).unwrap();
        if cfg!(windows) && symlink_errno == vec![Value::I32(63)] {
            drop(instance);
            drop(store);
            drop(context);
            assert_eq!(fs::read(root.join("hard.txt")).unwrap(), b"payload");
            fs::remove_dir_all(base).unwrap();
            return;
        }
        assert_eq!(symlink_errno, vec![Value::I32(0)]);
        assert_eq!(
            instance.invoke(&mut store, "readlink", &[]),
            Ok(vec![
                Value::I32(0),
                Value::I32(8),
                Value::I64(0x7478_742e_6174_6164),
            ])
        );
        assert_eq!(
            instance.invoke(&mut store, "readlink_short", &[]),
            Ok(vec![Value::I32(0), Value::I32(4), Value::I32(0x6174_6164)])
        );
        assert_eq!(
            instance.invoke(&mut store, "lstat_symlink", &[]),
            Ok(vec![Value::I32(0), Value::I32(7)])
        );
        assert_eq!(
            instance.invoke(&mut store, "stat_symlink", &[]),
            Ok(vec![Value::I32(0), Value::I32(4)])
        );
        assert_eq!(
            instance.invoke(&mut store, "bad_stat_lookup", &[]),
            Ok(vec![Value::I32(28)])
        );
        for operation in ["set_symlink_nofollow", "set_symlink_follow"] {
            assert_eq!(
                instance.invoke(&mut store, operation, &[]),
                Ok(vec![Value::I32(0)]),
                "{operation}"
            );
        }
        assert_eq!(
            instance.invoke(&mut store, "escape_symlink", &[]),
            Ok(vec![Value::I32(0)])
        );
        assert_eq!(
            instance.invoke(&mut store, "escape_lstat", &[]),
            Ok(vec![Value::I32(0), Value::I32(7)])
        );
        assert_ne!(
            instance.invoke(&mut store, "escape_follow", &[]),
            Ok(vec![Value::I32(0)])
        );
        drop(instance);
        drop(store);
        drop(context);
        assert_eq!(fs::read(root.join("hard.txt")).unwrap(), b"payload");
        fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn path_operations_enforce_source_target_read_and_timestamp_rights() {
        let root =
            std::env::temp_dir().join(format!("wasmd-wasi-path-rights-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("data.txt"), b"payload").unwrap();
        let source = r#"(module
          (import "wasi_snapshot_preview1" "path_link" (func $link (param i32 i32 i32 i32 i32 i32 i32) (result i32)))
          (import "wasi_snapshot_preview1" "path_symlink" (func $symlink (param i32 i32 i32 i32 i32) (result i32)))
          (import "wasi_snapshot_preview1" "path_readlink" (func $readlink (param i32 i32 i32 i32 i32 i32) (result i32)))
          (import "wasi_snapshot_preview1" "path_filestat_set_times" (func $set_times (param i32 i32 i32 i32 i64 i64 i32) (result i32)))
          (memory 1)
          (data (i32.const 32) "data.txt")
          (data (i32.const 48) "new.txt")
          (func (export "link") (result i32)
            i32.const 3 i32.const 0 i32.const 32 i32.const 8
            i32.const 3 i32.const 48 i32.const 7 call $link)
          (func (export "symlink") (result i32)
            i32.const 32 i32.const 8 i32.const 3 i32.const 48 i32.const 7 call $symlink)
          (func (export "readlink") (result i32)
            i32.const 3 i32.const 32 i32.const 8 i32.const 80 i32.const 8 i32.const 72 call $readlink)
          (func (export "set_times") (result i32)
            i32.const 3 i32.const 0 i32.const 32 i32.const 8
            i64.const 0 i64.const 0 i32.const 8 call $set_times))"#;

        let read_only = Arc::new(
            WasiCtx::builder()
                .preopened_dir_read_only(&root, "/sandbox")
                .build()
                .unwrap(),
        );
        let (instance, mut store) = instantiate(source, &read_only);
        for operation in ["link", "symlink", "set_times"] {
            assert_eq!(
                instance.invoke(&mut store, operation, &[]),
                Ok(vec![Value::I32(76)]),
                "{operation}"
            );
        }
        drop(instance);
        drop(store);
        drop(read_only);

        let mutate_only = Arc::new(
            WasiCtx::builder()
                .preopened_dir_with_permissions(
                    &root,
                    "/sandbox",
                    WasiDirPerms::MUTATE,
                    WasiFilePerms::NONE,
                )
                .build()
                .unwrap(),
        );
        let (instance, mut store) = instantiate(source, &mutate_only);
        assert_eq!(
            instance.invoke(&mut store, "readlink", &[]),
            Ok(vec![Value::I32(76)])
        );
        drop(instance);
        drop(store);
        drop(mutate_only);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn poll_oneoff_waits_reports_ready_events_and_validates_subscriptions() {
        let root = std::env::temp_dir().join(format!("wasmd-wasi-poll-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("data.txt"), b"ready").unwrap();
        let context = Arc::new(
            WasiCtx::builder()
                .preopened_dir_read_only(&root, "/sandbox")
                .build()
                .unwrap(),
        );
        let source = r#"(module
          (import "wasi_snapshot_preview1" "poll_oneoff" (func $poll (param i32 i32 i32 i32) (result i32)))
          (import "wasi_snapshot_preview1" "fd_fdstat_set_rights" (func $rights (param i32 i64 i64) (result i32)))
          (import "wasi_snapshot_preview1" "path_open" (func $open (param i32 i32 i32 i32 i32 i64 i64 i32 i32) (result i32)))
          (memory 1)
          (data (i32.const 512) "data.txt")
          (func $clock (param $base i32) (param $userdata i64) (param $id i32) (param $timeout i64) (param $flags i32)
            local.get $base local.get $userdata i64.store
            local.get $base i32.const 8 i32.add i32.const 0 i32.store8
            local.get $base i32.const 16 i32.add local.get $id i32.store
            local.get $base i32.const 24 i32.add local.get $timeout i64.store
            local.get $base i32.const 32 i32.add i64.const 0 i64.store
            local.get $base i32.const 40 i32.add local.get $flags i32.store16)
          (func $fd (param $base i32) (param $userdata i64) (param $type i32) (param $descriptor i32)
            local.get $base local.get $userdata i64.store
            local.get $base i32.const 8 i32.add local.get $type i32.store8
            local.get $base i32.const 16 i32.add local.get $descriptor i32.store)
          (func (export "relative_clock") (result i32 i32 i64 i32 i32)
            i32.const 0 i64.const 4386 i32.const 1 i64.const 2000000 i32.const 0 call $clock
            i32.const 0 i32.const 256 i32.const 1 i32.const 240 call $poll
            i32.const 240 i32.load
            i32.const 256 i64.load
            i32.const 264 i32.load16_u
            i32.const 266 i32.load8_u)
          (func (export "expired_absolute") (result i32 i32 i32)
            i32.const 0 i64.const 1 i32.const 0 i64.const 0 i32.const 1 call $clock
            i32.const 0 i32.const 256 i32.const 1 i32.const 240 call $poll
            i32.const 240 i32.load
            i32.const 264 i32.load16_u)
          (func (export "bad_clock_flags") (result i32 i32 i32)
            i32.const 0 i64.const 2 i32.const 1 i64.const 0 i32.const 2 call $clock
            i32.const 0 i32.const 256 i32.const 1 i32.const 240 call $poll
            i32.const 240 i32.load
            i32.const 264 i32.load16_u)
          (func (export "unsupported_clock") (result i32 i32 i32)
            i32.const 0 i64.const 3 i32.const 2 i64.const 0 i32.const 0 call $clock
            i32.const 0 i32.const 256 i32.const 1 i32.const 240 call $poll
            i32.const 240 i32.load
            i32.const 264 i32.load16_u)
          (func (export "too_long") (result i32 i32 i32)
            i32.const 0 i64.const 4 i32.const 1 i64.const 61000000000 i32.const 0 call $clock
            i32.const 0 i32.const 256 i32.const 1 i32.const 240 call $poll
            i32.const 240 i32.load
            i32.const 264 i32.load16_u)
          (func (export "mixed_ready_fd") (result i32 i32 i64 i32)
            i32.const 0 i64.const 5 i32.const 1 i64.const 10000000000 i32.const 0 call $clock
            i32.const 48 i64.const 6 i32.const 2 i32.const 1 call $fd
            i32.const 0 i32.const 256 i32.const 2 i32.const 240 call $poll
            i32.const 240 i32.load
            i32.const 256 i64.load
            i32.const 266 i32.load8_u)
          (func (export "bad_fd") (result i32 i32 i32 i32)
            i32.const 0 i64.const 7 i32.const 1 i32.const 99 call $fd
            i32.const 0 i32.const 256 i32.const 1 i32.const 240 call $poll
            i32.const 240 i32.load
            i32.const 264 i32.load16_u
            i32.const 266 i32.load8_u)
          (func (export "stdin_eof") (result i32 i32 i32 i32 i64)
            i32.const 0 i64.const 8 i32.const 1 i32.const 0 call $fd
            i32.const 0 i32.const 256 i32.const 1 i32.const 240 call $poll
            i32.const 240 i32.load
            i32.const 280 i32.load16_u
            i32.const 266 i32.load8_u
            i32.const 272 i64.load)
          (func (export "open_file") (result i32)
            i32.const 3 i32.const 0 i32.const 512 i32.const 8 i32.const 0
            i64.const 134217734 i64.const 0 i32.const 0 i32.const 400 call $open)
          (func (export "file_read_ready") (result i32 i32 i32 i64)
            i32.const 0 i64.const 11 i32.const 1 i32.const 400 i32.load call $fd
            i32.const 0 i32.const 256 i32.const 1 i32.const 240 call $poll
            i32.const 240 i32.load
            i32.const 264 i32.load16_u
            i32.const 272 i64.load)
          (func (export "attenuate_stdout") (result i32)
            i32.const 1 i64.const 64 i64.const 0 call $rights)
          (func (export "stdout_denied") (result i32 i32 i32)
            i32.const 0 i64.const 9 i32.const 2 i32.const 1 call $fd
            i32.const 0 i32.const 256 i32.const 1 i32.const 240 call $poll
            i32.const 240 i32.load
            i32.const 264 i32.load16_u)
          (func (export "zero") (result i32)
            i32.const 0 i32.const 256 i32.const 0 i32.const 240 call $poll)
          (func (export "bad_type") (result i32)
            i32.const 8 i32.const 3 i32.store8
            i32.const 0 i32.const 256 i32.const 1 i32.const 240 call $poll)
          (func (export "bad_input") (result i32)
            i32.const 65520 i32.const 256 i32.const 1 i32.const 240 call $poll)
          (func (export "bad_output") (result i32)
            i32.const 0 i64.const 10 i32.const 1 i64.const 0 i32.const 0 call $clock
            i32.const 0 i32.const 65520 i32.const 1 i32.const 240 call $poll))"#;
        let (instance, mut store) = instantiate(source, &context);

        let started = std::time::Instant::now();
        assert_eq!(
            instance.invoke(&mut store, "relative_clock", &[]),
            Ok(vec![
                Value::I32(0),
                Value::I32(1),
                Value::I64(4386),
                Value::I32(0),
                Value::I32(0),
            ])
        );
        assert!(started.elapsed() >= Duration::from_millis(1));
        for (operation, expected_error) in [
            ("expired_absolute", 0),
            ("bad_clock_flags", 28),
            ("unsupported_clock", 58),
            ("too_long", 28),
        ] {
            assert_eq!(
                instance.invoke(&mut store, operation, &[]),
                Ok(vec![
                    Value::I32(0),
                    Value::I32(1),
                    Value::I32(expected_error)
                ]),
                "{operation}"
            );
        }
        let started = std::time::Instant::now();
        assert_eq!(
            instance.invoke(&mut store, "mixed_ready_fd", &[]),
            Ok(vec![
                Value::I32(0),
                Value::I32(1),
                Value::I64(6),
                Value::I32(2),
            ])
        );
        assert!(started.elapsed() < Duration::from_secs(1));
        assert_eq!(
            instance.invoke(&mut store, "bad_fd", &[]),
            Ok(vec![
                Value::I32(0),
                Value::I32(1),
                Value::I32(8),
                Value::I32(1),
            ])
        );
        assert_eq!(
            instance.invoke(&mut store, "stdin_eof", &[]),
            Ok(vec![
                Value::I32(0),
                Value::I32(1),
                Value::I32(1),
                Value::I32(1),
                Value::I64(0),
            ])
        );
        assert_eq!(
            instance.invoke(&mut store, "open_file", &[]),
            Ok(vec![Value::I32(0)])
        );
        assert_eq!(
            instance.invoke(&mut store, "file_read_ready", &[]),
            Ok(vec![
                Value::I32(0),
                Value::I32(1),
                Value::I32(0),
                Value::I64(5),
            ])
        );
        assert_eq!(
            instance.invoke(&mut store, "attenuate_stdout", &[]),
            Ok(vec![Value::I32(0)])
        );
        assert_eq!(
            instance.invoke(&mut store, "stdout_denied", &[]),
            Ok(vec![Value::I32(0), Value::I32(1), Value::I32(76)])
        );
        for operation in ["zero", "bad_type", "bad_input", "bad_output"] {
            assert_eq!(
                instance.invoke(&mut store, operation, &[]),
                Ok(vec![Value::I32(
                    if operation == "zero" || operation == "bad_type" {
                        28
                    } else {
                        21
                    }
                )]),
                "{operation}"
            );
        }

        drop(instance);
        drop(store);
        drop(context);

        let deterministic = Arc::new(WasiCtx::builder().deterministic(7, 123).build().unwrap());
        let (instance, mut store) = instantiate(source, &deterministic);
        let started = std::time::Instant::now();
        assert_eq!(
            instance.invoke(&mut store, "relative_clock", &[]),
            Ok(vec![
                Value::I32(0),
                Value::I32(1),
                Value::I64(4386),
                Value::I32(0),
                Value::I32(0),
            ])
        );
        assert!(started.elapsed() < Duration::from_secs(1));
        drop(instance);
        drop(store);
        drop(deterministic);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn proc_raise_validates_ignored_and_trapping_signals_without_signaling_the_host() {
        let context = Arc::new(WasiCtx::builder().build().unwrap());
        let source = r#"(module
          (import "wasi_snapshot_preview1" "proc_raise" (func $raise (param i32) (result i32)))
          (func (export "none") (result i32) i32.const 0 call $raise)
          (func (export "invalid") (result i32) i32.const 31 call $raise)
          (func (export "pipe") (result i32) i32.const 13 call $raise)
          (func (export "child") (result i32) i32.const 16 call $raise)
          (func (export "continue") (result i32) i32.const 17 call $raise)
          (func (export "term") (result i32) i32.const 15 call $raise)
          (func (export "stop") (result i32) i32.const 18 call $raise))"#;
        let (instance, mut store) = instantiate(source, &context);
        for operation in ["none", "invalid"] {
            assert_eq!(
                instance.invoke(&mut store, operation, &[]),
                Ok(vec![Value::I32(28)]),
                "{operation}"
            );
        }
        for operation in ["pipe", "child", "continue"] {
            assert_eq!(
                instance.invoke(&mut store, operation, &[]),
                Ok(vec![Value::I32(0)]),
                "{operation}"
            );
        }
        assert_eq!(
            instance.invoke(&mut store, "term", &[]),
            Err(Trap::ProcessSignal(15))
        );
        assert_eq!(
            instance.invoke(&mut store, "stop", &[]),
            Err(Trap::ProcessSignal(18))
        );
        assert_eq!(
            instance.invoke(&mut store, "pipe", &[]),
            Ok(vec![Value::I32(0)])
        );
    }
}
