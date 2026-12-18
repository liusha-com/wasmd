//! Capability-oriented WASI 0.2 host interfaces for Wasmd components.

#![forbid(unsafe_code)]

mod contract_031;
mod filesystem;
mod http;
mod sockets;
mod stdio_03;

pub use http::{
    HttpFilterAction, HttpFilterRequest, HttpFilterRequestOptions, IncomingHttpRequest,
    OutgoingHttpResponse, handle_filter_request_03, handle_filter_response_03, handle_incoming,
    handle_incoming_03,
};

use std::collections::BTreeMap;
use std::fmt;
use std::io::{Read, Seek, SeekFrom, Write};
use std::net::SocketAddr;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use cap_std::ambient_authority;
use cap_std::fs::{Dir, File, OpenOptions};
use sha2::{Digest, Sha256};
use wasmd::{
    CanonicalValue, Component as WasmdComponent, ComponentExternalKind, ComponentHostContext,
    ComponentLinker, Trap,
};

/// Locked stable WASI interfaces supported by this host layer.
pub const WASI_02_VERSION: &str = "0.2.12";
/// Original stable WASI 0.2 interface version accepted for compatibility.
pub const WASI_02_BASE_VERSION: &str = "0.2.0";
/// WASI version emitted by the Rust 1.88 `wasm32-wasip2` command adapter.
pub const WASI_02_RUST_188_VERSION: &str = "0.2.3";
/// WASI HTTP handler version emitted by the Rust 1.85-compatible `wasip2` crate.
pub const WASI_02_RUST_185_VERSION: &str = "0.2.4";
/// WASI support-library version imported by Rust 1.85's `wasm32-wasip2` standard library.
pub const WASI_02_RUST_STD_VERSION: &str = "0.2.9";
/// Every stable WASI 0.2 interface version registered by [`add_to_linker`].
pub const WASI_02_SUPPORTED_VERSIONS: &[&str] = &[
    WASI_02_BASE_VERSION,
    WASI_02_RUST_188_VERSION,
    WASI_02_RUST_185_VERSION,
    WASI_02_RUST_STD_VERSION,
    WASI_02_VERSION,
];
/// Exact stable WASI 0.3 patch versions registered by [`add_wasi_03_to_linker`].
pub const WASI_03_SUPPORTED_VERSIONS: &[&str] = &["0.3.0", "0.3.1", "0.3.2", "0.3.3"];
/// Imported interface families implemented by the WASI 0.2 host layer.
pub const WASI_02_INTERFACE_FAMILIES: &[&str] = &[
    "wasi:io/error",
    "wasi:io/poll",
    "wasi:io/streams",
    "wasi:cli/environment",
    "wasi:cli/exit",
    "wasi:cli/stdin",
    "wasi:cli/stdout",
    "wasi:cli/stderr",
    "wasi:cli/terminal-input",
    "wasi:cli/terminal-output",
    "wasi:cli/terminal-stdin",
    "wasi:cli/terminal-stdout",
    "wasi:cli/terminal-stderr",
    "wasi:clocks/wall-clock",
    "wasi:clocks/monotonic-clock",
    "wasi:filesystem/types",
    "wasi:filesystem/preopens",
    "wasi:random/random",
    "wasi:random/insecure",
    "wasi:random/insecure-seed",
    "wasi:http/types",
    "wasi:http/outgoing-handler",
    "wasi:sockets/network",
    "wasi:sockets/instance-network",
    "wasi:sockets/ip-name-lookup",
    "wasi:sockets/tcp-create-socket",
    "wasi:sockets/tcp",
    "wasi:sockets/udp",
];
/// Standard incoming-handler export names recognized by `wasmd serve`.
pub const WASI_HTTP_INCOMING_HANDLER_EXPORTS: &[&str] = &[
    "wasi:http/incoming-handler@0.2.0",
    "wasi:http/incoming-handler@0.2.3",
    "wasi:http/incoming-handler@0.2.4",
    "wasi:http/incoming-handler@0.2.9",
    "wasi:http/incoming-handler@0.2.12",
];
/// Fully-qualified stable WIT world implemented by WASI command components.
pub const WASI_COMMAND_WORLD: &str = "wasi:cli/command@0.2.12";

const DEFAULT_MAX_RANDOM_BYTES: u64 = 16 * 1024 * 1024;
const DEFAULT_MAX_STREAM_BYTES: u64 = 16 * 1024 * 1024;
const DEFAULT_WRITE_PERMIT: u64 = 64 * 1024;
const MAX_BLOCKING_WRITE: u64 = 4096;
const DEFAULT_MAX_HTTP_HEADER_BYTES: u64 = 64 * 1024;
const DEFAULT_HTTP_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug)]
struct InputStream {
    bytes: Vec<u8>,
    cursor: usize,
    tcp: Option<Arc<sockets::Connection>>,
}

type OutputCallback = dyn Fn(&[u8]) + Send + Sync;

#[derive(Clone)]
struct OutputTee(Arc<OutputCallback>);

impl fmt::Debug for OutputTee {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("OutputTee")
    }
}

#[derive(Debug)]
struct OutputStream {
    bytes: Vec<u8>,
    permit: u64,
    target: Option<OutputTarget>,
    tee: Option<OutputTee>,
}

#[derive(Clone, Debug)]
enum OutputTarget {
    Stdout,
    Stderr,
    File(FileOutputTarget),
    Tcp(Arc<sockets::Connection>),
    HttpBody(Arc<Mutex<Vec<u8>>>),
}

#[derive(Clone, Debug)]
struct FileOutputTarget {
    file: Arc<Mutex<File>>,
    position: u64,
    append: bool,
}

#[derive(Clone, Debug)]
enum PollSource {
    Input(Arc<Mutex<InputStream>>),
    Output(Arc<Mutex<OutputStream>>),
    Tcp(Arc<Mutex<sockets::Tcp>>),
    Deadline(Instant),
    Deterministic(bool),
}

#[derive(Debug)]
struct Pollable(PollSource);

#[derive(Debug)]
struct IoError {
    message: String,
    filesystem_code: Option<&'static str>,
}

#[derive(Debug)]
enum FsNode {
    Directory(Arc<Dir>),
    File(Arc<Mutex<File>>),
}

#[derive(Debug)]
struct FsDescriptor {
    node: FsNode,
    append: Option<Arc<Mutex<File>>>,
    readable: bool,
    writable: bool,
    mutate_directory: bool,
}

#[derive(Debug)]
struct DirectoryEntryStream {
    entries: Vec<(String, &'static str)>,
    cursor: usize,
}

#[derive(Clone, Debug)]
struct PreopenConfig {
    host: PathBuf,
    guest: String,
    writable: bool,
}

/// WASI 0.2 context construction failure.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Wasi02Error(String);

impl fmt::Display for Wasi02Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for Wasi02Error {}

/// Deny-by-default WASI 0.2 capability context.
#[derive(Debug)]
pub struct Wasi02Ctx {
    arguments: Vec<String>,
    environment: Vec<(String, String)>,
    initial_cwd: Option<String>,
    deterministic: bool,
    insecure_state: Mutex<u64>,
    max_random_bytes: u64,
    max_stream_bytes: u64,
    write_permit: u64,
    stdin: Option<Arc<Mutex<InputStream>>>,
    stdout: Option<Arc<Mutex<OutputStream>>>,
    stderr: Option<Arc<Mutex<OutputStream>>>,
    wall_clock: bool,
    monotonic_clock: bool,
    deterministic_clock_nanos: Option<u64>,
    monotonic_origin: Instant,
    preopens: Vec<(Arc<FsDescriptor>, String)>,
    network: Arc<sockets::Network>,
    http_allowed_authorities: Option<Vec<String>>,
    http_routes: BTreeMap<String, SocketAddr>,
    max_http_header_bytes: u64,
    http_timeout: Duration,
}

impl Wasi02Ctx {
    /// Starts a context builder with no inherited host capabilities.
    #[must_use]
    pub fn builder() -> Wasi02CtxBuilder {
        Wasi02CtxBuilder::default()
    }

    /// Returns the configured guest arguments.
    #[must_use]
    pub fn arguments(&self) -> &[String] {
        &self.arguments
    }

    /// Returns the configured guest environment.
    #[must_use]
    pub fn environment(&self) -> &[(String, String)] {
        &self.environment
    }

    /// Returns the optional guest-visible initial working directory.
    #[must_use]
    pub fn initial_cwd(&self) -> Option<&str> {
        self.initial_cwd.as_deref()
    }

    /// Whether secure-random imports are deliberately omitted.
    #[must_use]
    pub const fn deterministic(&self) -> bool {
        self.deterministic
    }

    /// Returns bytes written to the explicitly configured stdout capture.
    #[must_use]
    pub fn stdout_bytes(&self) -> Option<Vec<u8>> {
        self.stdout
            .as_ref()
            .map(|stream| lock(stream).bytes.clone())
    }

    /// Returns bytes written to the explicitly configured stderr capture.
    #[must_use]
    pub fn stderr_bytes(&self) -> Option<Vec<u8>> {
        self.stderr
            .as_ref()
            .map(|stream| lock(stream).bytes.clone())
    }

    /// Clears captured stdout and stderr between requests on a persistent instance.
    pub fn clear_output(&self) {
        for stream in self.stdout.iter().chain(&self.stderr) {
            lock(stream).bytes.clear();
        }
    }

    fn insecure_u64(&self) -> u64 {
        let mut state = self
            .insecure_state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut value = *state;
        value ^= value << 13;
        value ^= value >> 7;
        value ^= value << 17;
        *state = value;
        value
    }
}

/// Builder for a deny-by-default [`Wasi02Ctx`].
#[derive(Clone, Debug)]
#[allow(clippy::struct_excessive_bools)]
pub struct Wasi02CtxBuilder {
    arguments: Vec<String>,
    environment: Vec<(String, String)>,
    initial_cwd: Option<String>,
    deterministic_seed: Option<u64>,
    max_random_bytes: u64,
    max_stream_bytes: u64,
    write_permit: u64,
    stdin: Option<Vec<u8>>,
    capture_stdout: bool,
    capture_stderr: bool,
    inherit_output: bool,
    output_tee: Option<OutputTee>,
    wall_clock: bool,
    monotonic_clock: bool,
    deterministic_clock_nanos: Option<u64>,
    preopens: Vec<PreopenConfig>,
    tcp_authorities: Vec<String>,
    http_allowed_authorities: Option<Vec<String>>,
    http_routes: Vec<(String, SocketAddr)>,
    max_http_header_bytes: u64,
    http_timeout: Duration,
}

impl Default for Wasi02CtxBuilder {
    fn default() -> Self {
        Self {
            arguments: Vec::new(),
            environment: Vec::new(),
            initial_cwd: None,
            deterministic_seed: None,
            max_random_bytes: DEFAULT_MAX_RANDOM_BYTES,
            max_stream_bytes: DEFAULT_MAX_STREAM_BYTES,
            write_permit: DEFAULT_WRITE_PERMIT,
            stdin: None,
            capture_stdout: false,
            capture_stderr: false,
            inherit_output: false,
            output_tee: None,
            wall_clock: false,
            monotonic_clock: false,
            deterministic_clock_nanos: None,
            preopens: Vec::new(),
            tcp_authorities: Vec::new(),
            http_allowed_authorities: None,
            http_routes: Vec::new(),
            max_http_header_bytes: DEFAULT_MAX_HTTP_HEADER_BYTES,
            http_timeout: DEFAULT_HTTP_TIMEOUT,
        }
    }
}

impl Wasi02CtxBuilder {
    /// Adds one guest argument without inheriting host process arguments.
    #[must_use]
    pub fn argument(mut self, value: impl Into<String>) -> Self {
        self.arguments.push(value.into());
        self
    }

    /// Adds one explicit guest environment entry.
    #[must_use]
    pub fn environment(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.environment.push((key.into(), value.into()));
        self
    }

    /// Sets the guest-visible initial working directory string.
    #[must_use]
    pub fn initial_cwd(mut self, path: impl Into<String>) -> Self {
        self.initial_cwd = Some(path.into());
        self
    }

    /// Enables replayable insecure randomness and omits secure-random imports.
    #[must_use]
    pub const fn deterministic(mut self, seed: u64) -> Self {
        self.deterministic_seed = Some(seed);
        self
    }

    /// Sets the maximum byte count accepted by one random request.
    #[must_use]
    pub const fn max_random_bytes(mut self, limit: u64) -> Self {
        self.max_random_bytes = limit;
        self
    }

    /// Grants stdin as an in-memory byte stream.
    #[must_use]
    pub fn stdin_bytes(mut self, bytes: impl Into<Vec<u8>>) -> Self {
        self.stdin = Some(bytes.into());
        self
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

    /// Grants a bounded in-memory stdout stream.
    #[must_use]
    pub const fn capture_stdout(mut self) -> Self {
        self.capture_stdout = true;
        self
    }

    /// Grants a bounded in-memory stderr stream.
    #[must_use]
    pub const fn capture_stderr(mut self) -> Self {
        self.capture_stderr = true;
        self
    }

    /// Sets the maximum bytes per stream and maximum captured output size.
    #[must_use]
    pub const fn max_stream_bytes(mut self, limit: u64) -> Self {
        self.max_stream_bytes = limit;
        self
    }

    /// Sets the maximum non-blocking write permit returned by `check-write`.
    #[must_use]
    pub const fn write_permit(mut self, limit: u64) -> Self {
        self.write_permit = limit;
        self
    }

    /// Grants access to the host wall clock.
    #[must_use]
    pub const fn wall_clock(mut self) -> Self {
        self.wall_clock = true;
        self
    }

    /// Grants access to the host monotonic clock and timer subscriptions.
    #[must_use]
    pub const fn monotonic_clock(mut self) -> Self {
        self.monotonic_clock = true;
        self
    }

    /// Replaces host clock reads with one deterministic nanosecond timestamp.
    #[must_use]
    pub const fn deterministic_clock(mut self, nanoseconds: u64) -> Self {
        self.wall_clock = true;
        self.monotonic_clock = true;
        self.deterministic_clock_nanos = Some(nanoseconds);
        self
    }

    /// Grants a writable host directory at a normalized absolute guest path.
    #[must_use]
    pub fn preopened_dir(mut self, host: impl Into<PathBuf>, guest: impl Into<String>) -> Self {
        self.preopens.push(PreopenConfig {
            host: host.into(),
            guest: guest.into(),
            writable: true,
        });
        self
    }

    /// Grants a read-only host directory at a normalized absolute guest path.
    #[must_use]
    pub fn preopened_dir_read_only(
        mut self,
        host: impl Into<PathBuf>,
        guest: impl Into<String>,
    ) -> Self {
        self.preopens.push(PreopenConfig {
            host: host.into(),
            guest: guest.into(),
            writable: false,
        });
        self
    }

    /// Grants name lookup and outbound TCP access to one exact `host:port`.
    /// IPv6 literals require brackets. Addresses are resolved and pinned at build time.
    #[must_use]
    pub fn allow_tcp_to(mut self, authority: impl Into<String>) -> Self {
        self.tcp_authorities.push(authority.into());
        self
    }

    /// Grants outgoing HTTP access to every syntactically valid HTTP(S) authority.
    #[must_use]
    pub fn allow_http(mut self) -> Self {
        self.http_allowed_authorities = Some(Vec::new());
        self
    }

    /// Grants outgoing HTTP access to one exact, case-insensitive authority.
    #[must_use]
    pub fn allow_http_to(mut self, authority: impl Into<String>) -> Self {
        self.http_allowed_authorities
            .get_or_insert_with(Vec::new)
            .push(authority.into().to_ascii_lowercase());
        self
    }

    /// Grants HTTP access to one logical service at a specific loopback listener.
    /// An omitted logical port denotes port 80. The logical authority is sent as Host.
    #[must_use]
    pub fn http_route(mut self, authority: impl Into<String>, destination: SocketAddr) -> Self {
        self.http_routes.push((authority.into(), destination));
        self
    }

    /// Sets the aggregate request or response header byte limit.
    #[must_use]
    pub const fn max_http_header_bytes(mut self, limit: u64) -> Self {
        self.max_http_header_bytes = limit;
        self
    }

    /// Sets the default outgoing HTTP transport deadline.
    #[must_use]
    pub const fn http_timeout(mut self, timeout: Duration) -> Self {
        self.http_timeout = timeout;
        self
    }

    /// Validates the explicit capabilities and builds the context.
    ///
    /// # Errors
    ///
    /// Returns an error when an environment key is malformed, the initial guest path is not
    /// absolute and normalized, a TCP authority is invalid or unresolvable, or a limit is zero.
    pub fn build(self) -> Result<Wasi02Ctx, Wasi02Error> {
        for (key, _) in &self.environment {
            if key.is_empty() || key.contains(['=', '\0']) {
                return Err(Wasi02Error(format!(
                    "invalid WASI 0.2 environment key `{key}`"
                )));
            }
        }
        if let Some(path) = &self.initial_cwd {
            if !path.starts_with('/') || path.split('/').any(|part| matches!(part, "." | "..")) {
                return Err(Wasi02Error(
                    "WASI 0.2 initial cwd must be an absolute normalized guest path".into(),
                ));
            }
        }
        if self.max_random_bytes == 0 {
            return Err(Wasi02Error(
                "WASI 0.2 random request limit must be non-zero".into(),
            ));
        }
        if self.max_stream_bytes == 0
            || self.write_permit == 0
            || self.max_http_header_bytes == 0
            || self.http_timeout.is_zero()
        {
            return Err(Wasi02Error(
                "WASI 0.2 stream and HTTP limits must be non-zero".into(),
            ));
        }
        if self.stdin.as_ref().is_some_and(|bytes| {
            u64::try_from(bytes.len()).map_or(true, |len| len > self.max_stream_bytes)
        }) {
            return Err(Wasi02Error(
                "WASI 0.2 stdin exceeds the configured stream limit".into(),
            ));
        }
        let mut guest_paths = Vec::with_capacity(self.preopens.len());
        let mut preopens = Vec::with_capacity(self.preopens.len());
        for preopen in self.preopens {
            validate_guest_preopen(&preopen.guest)?;
            if guest_paths.iter().any(|path: &String| {
                path == &preopen.guest
                    || path
                        .strip_prefix(&preopen.guest)
                        .is_some_and(|rest| rest.starts_with('/'))
                    || preopen
                        .guest
                        .strip_prefix(path)
                        .is_some_and(|rest| rest.starts_with('/'))
            }) {
                return Err(Wasi02Error("WASI 0.2 guest preopen paths overlap".into()));
            }
            let directory = Dir::open_ambient_dir(&preopen.host, ambient_authority())
                .map_err(|error| Wasi02Error(format!("cannot open WASI preopen: {error}")))?;
            guest_paths.push(preopen.guest.clone());
            preopens.push((
                Arc::new(FsDescriptor {
                    node: FsNode::Directory(Arc::new(directory)),
                    append: None,
                    readable: true,
                    writable: preopen.writable,
                    mutate_directory: preopen.writable,
                }),
                preopen.guest,
            ));
        }
        let deterministic = self.deterministic_seed.is_some();
        let stdin = self.stdin.map(InputStream::buffered);
        let output = |destination| {
            Arc::new(Mutex::new(OutputStream {
                bytes: Vec::new(),
                permit: 0,
                target: self.inherit_output.then_some(destination),
                tee: self.output_tee.clone().filter(|_| !self.inherit_output),
            }))
        };
        Ok(Wasi02Ctx {
            arguments: self.arguments,
            environment: self.environment,
            initial_cwd: self.initial_cwd,
            deterministic,
            insecure_state: Mutex::new(self.deterministic_seed.unwrap_or(0x6a09_e667_f3bc_c909)),
            max_random_bytes: self.max_random_bytes,
            max_stream_bytes: self.max_stream_bytes,
            write_permit: self.write_permit.min(self.max_stream_bytes),
            stdin,
            stdout: (self.capture_stdout || self.inherit_output)
                .then(|| output(OutputTarget::Stdout)),
            stderr: (self.capture_stderr || self.inherit_output)
                .then(|| output(OutputTarget::Stderr)),
            wall_clock: self.wall_clock,
            monotonic_clock: self.monotonic_clock,
            deterministic_clock_nanos: self.deterministic_clock_nanos,
            monotonic_origin: Instant::now(),
            preopens,
            network: Arc::new(sockets::Network::build(&self.tcp_authorities)?),
            http_allowed_authorities: self.http_allowed_authorities,
            http_routes: http::build_routes(self.http_routes)?,
            max_http_header_bytes: self.max_http_header_bytes,
            http_timeout: self.http_timeout,
        })
    }
}

/// Adds the implemented stable WASI 0.2 imported instances to a component linker.
pub fn add_to_linker(linker: &mut ComponentLinker, context: &Arc<Wasi02Ctx>) {
    for &version in WASI_02_SUPPORTED_VERSIONS {
        add_io(linker, context, version);
        add_stdio(linker, context, version);
        add_clocks(linker, context, version);
        add_filesystem(linker, context, version);
        http::add_to_linker(linker, context, version);
        sockets::add_to_linker(linker, context, version);
        add_environment(linker, context, version);
        add_exit(linker, version);
        add_insecure_random(linker, context, version);
        if !context.deterministic {
            add_secure_random(linker, context, version);
        }
    }
}

/// Adds the WASI 0.3 base and asynchronous HTTP host interfaces.
///
/// This is exported for the `wasmd-wasi-03` compatibility crate. Applications should normally
/// call that crate's `add_to_linker` entry point instead.
pub fn add_wasi_03_to_linker(linker: &mut ComponentLinker, context: &Arc<Wasi02Ctx>) {
    add_wasi_03_hosts(linker, context, false);
}

/// Links the WASI 0.3 host and enables the experimental `http-filter` WIT
/// declarations for 0.3.3. Network access still requires an explicit grant.
pub fn add_wasi_03_http_filter_to_linker(linker: &mut ComponentLinker, context: &Arc<Wasi02Ctx>) {
    add_wasi_03_hosts(linker, context, true);
}

fn add_wasi_03_hosts(linker: &mut ComponentLinker, context: &Arc<Wasi02Ctx>, http_filter: bool) {
    for &version in WASI_03_SUPPORTED_VERSIONS {
        add_wasi_03_version(linker, context, version);
        contract_031::register(linker, version, http_filter);
    }
}

/// Checks a WASI 0.3 command function before executing guest code.
///
/// # Errors
/// Returns an error for an incompatible stable command signature.
pub fn validate_wasi_03_command(
    function: &wasmd::ComponentFunc,
) -> Result<(), wasmd::ComponentExecutionError> {
    // The stable command signature is identical across these patch releases.
    contract_031::check_entrypoint(function, "wasi:cli/run@0.3.3", "run")
}

fn add_wasi_03_version(linker: &mut ComponentLinker, context: &Arc<Wasi02Ctx>, version: &str) {
    linker.define_instance_namespace(format!("wasi:clocks/types@{version}"));
    add_wasi_03_environment(linker, context, version);
    add_exit(linker, version);
    add_wasi_03_clocks(linker, context, version);
    add_filesystem(linker, context, version);
    add_insecure_random(linker, context, version);
    add_wasi_03_insecure_seed(linker, context, version);
    if !context.deterministic {
        add_secure_random(linker, context, version);
    }
    http::add_wasi_03_to_linker(linker, context, version);
    stdio_03::add_to_linker(linker, context, version);
    sockets::add_wasi_03(linker, context, version);
    add_terminals(linker, version);
}

fn add_wasi_03_environment(linker: &mut ComponentLinker, context: &Arc<Wasi02Ctx>, version: &str) {
    let interface = format!("wasi:cli/environment@{version}");
    let arguments = Arc::clone(context);
    linker.define_instance_func(&interface, "get-arguments", move |_store, values| {
        expect_no_arguments(values)?;
        Ok(Some(CanonicalValue::List(
            arguments
                .arguments
                .iter()
                .cloned()
                .map(CanonicalValue::String)
                .collect(),
        )))
    });
    let environment = Arc::clone(context);
    linker.define_instance_func(&interface, "get-environment", move |_store, values| {
        expect_no_arguments(values)?;
        Ok(Some(CanonicalValue::List(
            environment
                .environment
                .iter()
                .map(|(key, value)| {
                    CanonicalValue::Tuple(vec![
                        CanonicalValue::String(key.clone()),
                        CanonicalValue::String(value.clone()),
                    ])
                })
                .collect(),
        )))
    });
    let cwd = Arc::clone(context);
    linker.define_instance_func(&interface, "get-initial-cwd", move |_store, values| {
        expect_no_arguments(values)?;
        Ok(Some(CanonicalValue::Option(
            cwd.initial_cwd
                .clone()
                .map(CanonicalValue::String)
                .map(Box::new),
        )))
    });
}

fn add_wasi_03_clocks(linker: &mut ComponentLinker, context: &Arc<Wasi02Ctx>, version: &str) {
    if context.wall_clock {
        let now = Arc::clone(context);
        linker.define_instance_func(
            format!("wasi:clocks/system-clock@{version}"),
            "now",
            move |_store, values| {
                expect_no_arguments(values)?;
                let nanos = if let Some(nanos) = now.deterministic_clock_nanos {
                    u128::from(nanos)
                } else {
                    SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .map_err(|_| host_error("host system clock is before the Unix epoch"))?
                        .as_nanos()
                };
                system_instant_value(nanos).map(Some)
            },
        );
        linker.define_instance_func(
            format!("wasi:clocks/system-clock@{version}"),
            "get-resolution",
            |_store, values| {
                expect_no_arguments(values)?;
                Ok(Some(CanonicalValue::U64(1)))
            },
        );
    }
    if context.monotonic_clock {
        let now = Arc::clone(context);
        linker.define_instance_func(
            format!("wasi:clocks/monotonic-clock@{version}"),
            "now",
            move |_store, values| {
                expect_no_arguments(values)?;
                Ok(Some(CanonicalValue::U64(monotonic_now(&now)?)))
            },
        );
        linker.define_instance_func(
            format!("wasi:clocks/monotonic-clock@{version}"),
            "get-resolution",
            |_store, values| {
                expect_no_arguments(values)?;
                Ok(Some(CanonicalValue::U64(1)))
            },
        );
        let until = Arc::clone(context);
        linker.define_instance_func(
            format!("wasi:clocks/monotonic-clock@{version}"),
            "wait-until",
            move |store, values| {
                let [CanonicalValue::U64(when)] = values else {
                    return Err(host_error("monotonic-clock.wait-until expects one u64"));
                };
                wait_until(store, &until, *when)?;
                Ok(None)
            },
        );
        let duration = Arc::clone(context);
        linker.define_instance_func(
            format!("wasi:clocks/monotonic-clock@{version}"),
            "wait-for",
            move |store, values| {
                let [CanonicalValue::U64(nanoseconds)] = values else {
                    return Err(host_error("monotonic-clock.wait-for expects one u64"));
                };
                let deadline = monotonic_now(&duration)?
                    .checked_add(*nanoseconds)
                    .ok_or_else(|| host_error("monotonic clock deadline overflow"))?;
                wait_until(store, &duration, deadline)?;
                Ok(None)
            },
        );
    }
}

fn add_wasi_03_insecure_seed(
    linker: &mut ComponentLinker,
    context: &Arc<Wasi02Ctx>,
    version: &str,
) {
    let seed_context = Arc::clone(context);
    linker.define_instance_func(
        format!("wasi:random/insecure-seed@{version}"),
        "get-insecure-seed",
        move |_store, values| {
            expect_no_arguments(values)?;
            Ok(Some(CanonicalValue::Tuple(vec![
                CanonicalValue::U64(seed_context.insecure_u64()),
                CanonicalValue::U64(seed_context.insecure_u64()),
            ])))
        },
    );
}

/// Finds the standard `wasi:cli/run` instance exported by a command component.
#[must_use]
pub fn command_export_name(component: &WasmdComponent) -> Option<&str> {
    component
        .exports()
        .iter()
        .find(|export| {
            export.kind == ComponentExternalKind::Instance
                && export
                    .name
                    .name
                    .strip_prefix("wasi:cli/run@")
                    .is_some_and(|version| WASI_02_SUPPORTED_VERSIONS.contains(&version))
        })
        .map(|export| export.name.name.as_str())
}

fn add_io(linker: &mut ComponentLinker, context: &Arc<Wasi02Ctx>, version: &str) {
    add_error(linker, version);
    add_poll(linker, version);
    add_streams(linker, context, version);
}

fn add_error(linker: &mut ComponentLinker, version: &str) {
    let interface = format!("wasi:io/error@{version}");
    linker.define_instance_resource_func(
        &interface,
        "[method]error.to-debug-string",
        |_store, host, values| {
            let [value] = values else {
                return Err(host_error("error.to-debug-string expects self"));
            };
            let error = host.resource::<IoError>(value)?;
            Ok(Some(CanonicalValue::String(error.message.clone())))
        },
    );
}

fn add_poll(linker: &mut ComponentLinker, version: &str) {
    let interface = format!("wasi:io/poll@{version}");
    linker.define_instance_resource_func(
        &interface,
        "[method]pollable.ready",
        |_store, host, values| {
            let [value] = values else {
                return Err(host_error("pollable.ready expects self"));
            };
            Ok(Some(CanonicalValue::Bool(pollable_ready(
                &host.resource::<Pollable>(value)?.0,
            )?)))
        },
    );
    linker.define_instance_resource_func(
        &interface,
        "[method]pollable.block",
        |store, host, values| {
            let [value] = values else {
                return Err(host_error("pollable.block expects self"));
            };
            let pollable = host.resource::<Pollable>(value)?;
            pollable_block(store, &pollable.0)?;
            Ok(None)
        },
    );
    linker.define_instance_resource_func(&interface, "poll", |store, host, values| {
        let [CanonicalValue::List(values)] = values else {
            return Err(host_error("poll expects one list of pollables"));
        };
        if values.is_empty() {
            return Err(host_error("poll requires at least one pollable"));
        }
        let pollables = values
            .iter()
            .map(|value| host.resource::<Pollable>(value))
            .collect::<Result<Vec<_>, _>>()?;
        let mut ready = Vec::new();
        loop {
            store.check_interrupt()?;
            for (index, pollable) in pollables.iter().enumerate() {
                if pollable_ready(&pollable.0)? {
                    ready.push(CanonicalValue::U32(
                        u32::try_from(index).map_err(|_| host_error("poll index exceeds u32"))?,
                    ));
                }
            }
            if !ready.is_empty() {
                break;
            }
            let deadline = pollables
                .iter()
                .filter_map(|p| pollable_deadline(&p.0))
                .min()
                .ok_or_else(|| {
                    host_error("poll cannot make progress without an asynchronous source")
                })?;
            std::thread::sleep(deadline.saturating_duration_since(Instant::now()));
        }
        Ok(Some(CanonicalValue::List(ready)))
    });
}

fn add_clocks(linker: &mut ComponentLinker, context: &Arc<Wasi02Ctx>, version: &str) {
    if context.wall_clock {
        let interface = format!("wasi:clocks/wall-clock@{version}");
        let now = Arc::clone(context);
        linker.define_instance_func(&interface, "now", move |_store, values| {
            expect_no_arguments(values)?;
            let nanos = if let Some(nanos) = now.deterministic_clock_nanos {
                u128::from(nanos)
            } else {
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map_err(|_| host_error("host wall clock is before the Unix epoch"))?
                    .as_nanos()
            };
            Ok(Some(datetime_value(nanos)?))
        });
        linker.define_instance_func(&interface, "resolution", |_store, values| {
            expect_no_arguments(values)?;
            Ok(Some(datetime_value(1)?))
        });
    }
    if context.monotonic_clock {
        let interface = format!("wasi:clocks/monotonic-clock@{version}");
        let now = Arc::clone(context);
        linker.define_instance_func(&interface, "now", move |_store, values| {
            expect_no_arguments(values)?;
            Ok(Some(CanonicalValue::U64(monotonic_now(&now)?)))
        });
        linker.define_instance_func(&interface, "resolution", |_store, values| {
            expect_no_arguments(values)?;
            Ok(Some(CanonicalValue::U64(1)))
        });
        let instant_context = Arc::clone(context);
        linker.define_instance_resource_func(
            &interface,
            "subscribe-instant",
            move |_store, host, values| {
                let [CanonicalValue::U64(when)] = values else {
                    return Err(host_error("subscribe-instant expects one u64"));
                };
                let source = clock_poll_source(&instant_context, *when, true)?;
                Ok(Some(host.new_owned_result(Arc::new(Pollable(source)))?))
            },
        );
        let duration_context = Arc::clone(context);
        linker.define_instance_resource_func(
            &interface,
            "subscribe-duration",
            move |_store, host, values| {
                let [CanonicalValue::U64(when)] = values else {
                    return Err(host_error("subscribe-duration expects one u64"));
                };
                let source = clock_poll_source(&duration_context, *when, false)?;
                Ok(Some(host.new_owned_result(Arc::new(Pollable(source)))?))
            },
        );
    }
}

fn add_filesystem(linker: &mut ComponentLinker, context: &Arc<Wasi02Ctx>, version: &str) {
    filesystem::add_to_linker(linker, context, version);
}

#[allow(clippy::too_many_lines)]
fn add_streams(linker: &mut ComponentLinker, context: &Arc<Wasi02Ctx>, version: &str) {
    let interface = format!("wasi:io/streams@{version}");
    for name in ["read", "blocking-read"] {
        let limits = Arc::clone(context);
        linker.define_instance_resource_func(
            &interface,
            format!("[method]input-stream.{name}"),
            move |_store, host, values| {
                input_read(
                    host,
                    values,
                    limits.max_stream_bytes,
                    false,
                    name.starts_with("blocking-"),
                )
            },
        );
    }
    for name in ["skip", "blocking-skip"] {
        let limits = Arc::clone(context);
        linker.define_instance_resource_func(
            &interface,
            format!("[method]input-stream.{name}"),
            move |_store, host, values| {
                input_read(
                    host,
                    values,
                    limits.max_stream_bytes,
                    true,
                    name.starts_with("blocking-"),
                )
            },
        );
    }
    linker.define_instance_resource_func(
        &interface,
        "[method]input-stream.subscribe",
        |_store, host, values| {
            let [value] = values else {
                return Err(host_error("input-stream.subscribe expects self"));
            };
            let input = host.resource::<Mutex<InputStream>>(value)?;
            Ok(Some(host.new_owned_result(Arc::new(Pollable(
                PollSource::Input(input),
            )))?))
        },
    );

    let check_context = Arc::clone(context);
    linker.define_instance_resource_func(
        &interface,
        "[method]output-stream.check-write",
        move |_store, host, values| output_check_write(host, values, &check_context),
    );
    let write_context = Arc::clone(context);
    linker.define_instance_resource_func(
        &interface,
        "[method]output-stream.write",
        move |_store, host, values| output_write(host, values, &write_context, false),
    );
    let blocking_context = Arc::clone(context);
    linker.define_instance_resource_func(
        &interface,
        "[method]output-stream.blocking-write-and-flush",
        move |_store, host, values| output_write(host, values, &blocking_context, true),
    );
    for name in ["flush", "blocking-flush"] {
        linker.define_instance_resource_func(
            &interface,
            format!("[method]output-stream.{name}"),
            move |_store, host, values| {
                let [value] = values else {
                    return Err(host_error("output-stream.flush expects self"));
                };
                let output = host.resource::<Mutex<OutputStream>>(value)?;
                let mut output = lock_result(&output)?;
                output.permit = 0;
                if output.flush_tcp(name == "blocking-flush").is_err() {
                    return Ok(Some(closed()));
                }
                if let Some(OutputTarget::File(target)) = &output.target {
                    lock_result(&target.file)?
                        .sync_all()
                        .map_err(|error| host_error(&error.to_string()))?;
                }
                Ok(Some(ok(None)))
            },
        );
    }
    linker.define_instance_resource_func(
        &interface,
        "[method]output-stream.subscribe",
        |_store, host, values| {
            let [value] = values else {
                return Err(host_error("output-stream.subscribe expects self"));
            };
            let output = host.resource::<Mutex<OutputStream>>(value)?;
            Ok(Some(host.new_owned_result(Arc::new(Pollable(
                PollSource::Output(output),
            )))?))
        },
    );
    let zero_context = Arc::clone(context);
    linker.define_instance_resource_func(
        &interface,
        "[method]output-stream.write-zeroes",
        move |_store, host, values| output_zeroes(host, values, &zero_context, false),
    );
    let blocking_zero_context = Arc::clone(context);
    linker.define_instance_resource_func(
        &interface,
        "[method]output-stream.blocking-write-zeroes-and-flush",
        move |_store, host, values| output_zeroes(host, values, &blocking_zero_context, true),
    );
    for name in ["splice", "blocking-splice"] {
        let splice_context = Arc::clone(context);
        linker.define_instance_resource_func(
            &interface,
            format!("[method]output-stream.{name}"),
            move |_store, host, values| {
                output_splice(host, values, &splice_context, name == "blocking-splice")
            },
        );
    }
}

fn add_stdio(linker: &mut ComponentLinker, context: &Arc<Wasi02Ctx>, version: &str) {
    if let Some(stdin) = &context.stdin {
        let stdin = Arc::clone(stdin);
        linker.define_instance_resource_func(
            format!("wasi:cli/stdin@{version}"),
            "get-stdin",
            move |_store, host, values| {
                expect_no_arguments(values)?;
                Ok(Some(host.new_owned_result(Arc::clone(&stdin))?))
            },
        );
    }
    if let Some(stdout) = &context.stdout {
        let stdout = Arc::clone(stdout);
        linker.define_instance_resource_func(
            format!("wasi:cli/stdout@{version}"),
            "get-stdout",
            move |_store, host, values| {
                expect_no_arguments(values)?;
                Ok(Some(host.new_owned_result(Arc::clone(&stdout))?))
            },
        );
    }
    if let Some(stderr) = &context.stderr {
        let stderr = Arc::clone(stderr);
        linker.define_instance_resource_func(
            format!("wasi:cli/stderr@{version}"),
            "get-stderr",
            move |_store, host, values| {
                expect_no_arguments(values)?;
                Ok(Some(host.new_owned_result(Arc::clone(&stderr))?))
            },
        );
    }

    add_terminals(linker, version);
}

// Captured streams and finite snapshots are not terminal devices.
fn add_terminals(linker: &mut ComponentLinker, version: &str) {
    linker.define_instance_namespace(format!("wasi:cli/terminal-input@{version}"));
    linker.define_instance_namespace(format!("wasi:cli/terminal-output@{version}"));
    for terminal in ["terminal-stdin", "terminal-stdout", "terminal-stderr"] {
        linker.define_instance_func(
            format!("wasi:cli/{terminal}@{version}"),
            format!("get-{terminal}"),
            |_store, values| {
                expect_no_arguments(values)?;
                Ok(Some(CanonicalValue::Option(None)))
            },
        );
    }
}

impl InputStream {
    fn buffered(bytes: Vec<u8>) -> Arc<Mutex<Self>> {
        Arc::new(Mutex::new(Self {
            bytes,
            cursor: 0,
            tcp: None,
        }))
    }

    fn refill(&mut self, requested: usize, blocking: bool) -> bool {
        if self.cursor < self.bytes.len() {
            return true;
        }
        let Some(tcp) = &self.tcp else { return false };
        self.cursor = 0;
        tcp.read(&mut self.bytes, requested, blocking)
            .unwrap_or(false)
    }
}

impl OutputStream {
    fn flush_tcp(&mut self, blocking: bool) -> std::io::Result<bool> {
        match &self.target {
            Some(OutputTarget::Tcp(tcp)) => tcp.flush(&mut self.bytes, blocking),
            _ => Ok(true),
        }
    }
}

fn input_read(
    host: &ComponentHostContext,
    values: &[CanonicalValue],
    limit: u64,
    skip: bool,
    blocking: bool,
) -> Result<Option<CanonicalValue>, wasmd::ComponentExecutionError> {
    let [stream, CanonicalValue::U64(length)] = values else {
        return Err(host_error(
            "input-stream operation expects self and u64 length",
        ));
    };
    if *length > limit {
        return Err(host_error(
            "input-stream request exceeds the configured limit",
        ));
    }
    let input = host.resource::<Mutex<InputStream>>(stream)?;
    let mut input = lock_result(&input)?;
    let requested = usize::try_from(*length)
        .map_err(|_| host_error("input-stream length exceeds host address space"))?;
    if !input.refill(requested, blocking) {
        return Ok(Some(closed()));
    }
    let available = input.bytes.len() - input.cursor;
    let count = requested.min(available);
    let start = input.cursor;
    input.cursor += count;
    if skip {
        Ok(Some(ok(Some(CanonicalValue::U64(count as u64)))))
    } else {
        Ok(Some(ok(Some(CanonicalValue::List(
            input.bytes[start..start + count]
                .iter()
                .copied()
                .map(CanonicalValue::U8)
                .collect(),
        )))))
    }
}

fn output_check_write(
    host: &ComponentHostContext,
    values: &[CanonicalValue],
    context: &Wasi02Ctx,
) -> Result<Option<CanonicalValue>, wasmd::ComponentExecutionError> {
    let [stream] = values else {
        return Err(host_error("output-stream.check-write expects self"));
    };
    let output = host.resource::<Mutex<OutputStream>>(stream)?;
    let mut output = lock_result(&output)?;
    let remaining = if let Some(OutputTarget::Tcp(_)) = &output.target {
        match output.flush_tcp(false) {
            Ok(true) => context.max_stream_bytes,
            Ok(false) => 0,
            Err(_) => return Ok(Some(closed())),
        }
    } else if output.target.is_some() {
        context.max_stream_bytes
    } else {
        let length = u64::try_from(output.bytes.len())
            .map_err(|_| host_error("output-stream length exceeds u64"))?;
        context.max_stream_bytes.saturating_sub(length)
    };
    output.permit = context.write_permit.min(remaining);
    Ok(Some(ok(Some(CanonicalValue::U64(output.permit)))))
}

fn output_write(
    host: &ComponentHostContext,
    values: &[CanonicalValue],
    context: &Wasi02Ctx,
    blocking: bool,
) -> Result<Option<CanonicalValue>, wasmd::ComponentExecutionError> {
    let [stream, CanonicalValue::List(contents)] = values else {
        return Err(host_error("output-stream write expects self and list<u8>"));
    };
    let bytes = canonical_bytes(contents)?;
    let length = u64::try_from(bytes.len()).map_err(|_| host_error("write length exceeds u64"))?;
    if length > context.max_stream_bytes || (blocking && length > MAX_BLOCKING_WRITE) {
        return Err(host_error(
            "output-stream write exceeds the configured limit",
        ));
    }
    let output = host.resource::<Mutex<OutputStream>>(stream)?;
    let mut output = lock_result(&output)?;
    if !blocking && length > output.permit {
        return Err(host_error(
            "output-stream write exceeds its check-write permit",
        ));
    }
    if !write_stream(&mut output, &bytes, context.max_stream_bytes, blocking)? {
        return Ok(Some(closed()));
    }
    if blocking {
        if let Some(OutputTarget::File(target)) = &output.target {
            lock_result(&target.file)?
                .sync_all()
                .map_err(|error| host_error(&error.to_string()))?;
        }
    }
    output.permit = 0;
    mirror_captured(output, &bytes);
    Ok(Some(ok(None)))
}

fn output_zeroes(
    host: &ComponentHostContext,
    values: &[CanonicalValue],
    context: &Wasi02Ctx,
    blocking: bool,
) -> Result<Option<CanonicalValue>, wasmd::ComponentExecutionError> {
    let [stream, CanonicalValue::U64(length)] = values else {
        return Err(host_error(
            "output-stream write-zeroes expects self and u64 length",
        ));
    };
    if *length > context.max_stream_bytes || (blocking && *length > MAX_BLOCKING_WRITE) {
        return Err(host_error(
            "output-stream zero write exceeds the configured limit",
        ));
    }
    let output = host.resource::<Mutex<OutputStream>>(stream)?;
    let mut output = lock_result(&output)?;
    if !blocking && *length > output.permit {
        return Err(host_error("output-stream zero write exceeds its permit"));
    }
    let zeroes = vec![
        0;
        usize::try_from(*length).map_err(|_| host_error(
            "output-stream length exceeds host address space"
        ))?
    ];
    if !write_stream(&mut output, &zeroes, context.max_stream_bytes, blocking)? {
        return Ok(Some(closed()));
    }
    output.permit = 0;
    mirror_captured(output, &zeroes);
    Ok(Some(ok(None)))
}

fn output_splice(
    host: &ComponentHostContext,
    values: &[CanonicalValue],
    context: &Wasi02Ctx,
    blocking: bool,
) -> Result<Option<CanonicalValue>, wasmd::ComponentExecutionError> {
    let [destination, source, CanonicalValue::U64(length)] = values else {
        return Err(host_error(
            "output-stream splice expects self, input-stream and u64 length",
        ));
    };
    if *length > context.max_stream_bytes {
        return Err(host_error(
            "output-stream splice exceeds the configured limit",
        ));
    }
    let input = host.resource::<Mutex<InputStream>>(source)?;
    let output = host.resource::<Mutex<OutputStream>>(destination)?;
    let mut input = lock_result(&input)?;
    let mut output = lock_result(&output)?;
    match output.flush_tcp(blocking) {
        Ok(true) => (),
        Ok(false) => return Ok(Some(ok(Some(CanonicalValue::U64(0))))),
        Err(_) => return Ok(Some(closed())),
    }
    let output_length = if output.target.is_some() {
        0
    } else {
        u64::try_from(output.bytes.len()).unwrap_or(u64::MAX)
    };
    let permit = context
        .write_permit
        .min(context.max_stream_bytes.saturating_sub(output_length));
    let requested = usize::try_from((*length).min(permit)).unwrap_or(usize::MAX);
    if !input.refill(requested, blocking) {
        return Ok(Some(closed()));
    }
    let available = u64::try_from(input.bytes.len() - input.cursor).unwrap_or(u64::MAX);
    let count = (*length).min(permit).min(available);
    let count_usize = usize::try_from(count)
        .map_err(|_| host_error("splice length exceeds host address space"))?;
    let start = input.cursor;
    input.cursor += count_usize;
    if !write_stream(
        &mut output,
        &input.bytes[start..start + count_usize],
        context.max_stream_bytes,
        blocking,
    )? {
        return Ok(Some(closed()));
    }
    output.permit = 0;
    if output.tee.is_some() && count_usize != 0 {
        let bytes = input.bytes[start..start + count_usize].to_vec();
        drop(input);
        mirror_captured(output, &bytes);
    }
    Ok(Some(ok(Some(CanonicalValue::U64(count)))))
}

fn mirror_captured(output: std::sync::MutexGuard<'_, OutputStream>, bytes: &[u8]) {
    let tee = output.tee.clone();
    drop(output);
    if let Some(tee) = tee.filter(|_| !bytes.is_empty()) {
        (tee.0)(bytes);
    }
}

fn write_stream(
    output: &mut OutputStream,
    bytes: &[u8],
    limit: u64,
    blocking: bool,
) -> Result<bool, wasmd::ComponentExecutionError> {
    if let Some(OutputTarget::Tcp(tcp)) = &output.target {
        if blocking && tcp.flush(&mut output.bytes, true).is_err() {
            return Ok(false);
        }
        output.bytes.extend_from_slice(bytes);
        return Ok(tcp.flush(&mut output.bytes, blocking).is_ok());
    }
    write_output_bytes(output, bytes, limit)?;
    Ok(true)
}

fn write_output_bytes(
    output: &mut OutputStream,
    bytes: &[u8],
    limit: u64,
) -> Result<(), wasmd::ComponentExecutionError> {
    if let Some(target) = &mut output.target {
        match target {
            OutputTarget::Tcp(_) => return Err(host_error("TCP requires stream write semantics")),
            OutputTarget::Stdout => {
                let mut out = std::io::stdout().lock();
                out.write_all(bytes)
                    .and_then(|()| out.flush())
                    .map_err(|error| host_error(&error.to_string()))?;
            }
            OutputTarget::Stderr => std::io::stderr()
                .lock()
                .write_all(bytes)
                .map_err(|error| host_error(&error.to_string()))?,
            OutputTarget::File(target) => {
                let mut file = lock_result(&target.file)?;
                if target.append {
                    file.seek(SeekFrom::End(0))
                } else {
                    file.seek(SeekFrom::Start(target.position))
                }
                .map_err(|error| host_error(&error.to_string()))?;
                file.write_all(bytes)
                    .map_err(|error| host_error(&error.to_string()))?;
                target.position = target
                    .position
                    .checked_add(
                        u64::try_from(bytes.len()).map_err(|_| host_error("write overflow"))?,
                    )
                    .ok_or_else(|| host_error("file stream position overflow"))?;
            }
            OutputTarget::HttpBody(body) => {
                let mut body = lock_result(body)?;
                let length = u64::try_from(body.len())
                    .map_err(|_| host_error("HTTP body length exceeds u64"))?;
                let added = u64::try_from(bytes.len())
                    .map_err(|_| host_error("HTTP body write exceeds u64"))?;
                if length.saturating_add(added) > limit {
                    return Err(host_error("HTTP body exceeds configured limit"));
                }
                body.extend_from_slice(bytes);
            }
        }
        return Ok(());
    }
    let total = u64::try_from(output.bytes.len())
        .unwrap_or(u64::MAX)
        .saturating_add(u64::try_from(bytes.len()).unwrap_or(u64::MAX));
    if total > limit {
        return Err(host_error("output-stream capture limit exceeded"));
    }
    output.bytes.extend_from_slice(bytes);
    Ok(())
}

fn pollable_ready(source: &PollSource) -> Result<bool, wasmd::ComponentExecutionError> {
    match source {
        PollSource::Input(input) => {
            let input = lock_result(input)?;
            Ok(input.cursor < input.bytes.len()
                || input.tcp.as_ref().is_none_or(|tcp| tcp.readable()))
        }
        PollSource::Output(output) => Ok(lock_result(output)?.flush_tcp(false).unwrap_or(true)),
        PollSource::Tcp(tcp) => Ok(lock_result(tcp)?.ready()),
        PollSource::Deadline(deadline) => Ok(Instant::now() >= *deadline),
        PollSource::Deterministic(ready) => Ok(*ready),
    }
}

fn pollable_block(
    store: &wasmd::Store,
    source: &PollSource,
) -> Result<(), wasmd::ComponentExecutionError> {
    while !pollable_ready(source)? {
        store.check_interrupt()?;
        let deadline = pollable_deadline(source).ok_or_else(|| {
            host_error("deterministic timer cannot advance without a clock update")
        })?;
        std::thread::sleep(deadline.saturating_duration_since(Instant::now()));
    }
    Ok(())
}

fn pollable_deadline(source: &PollSource) -> Option<Instant> {
    match source {
        PollSource::Deadline(deadline) => Some(*deadline),
        PollSource::Tcp(_) | PollSource::Input(_) | PollSource::Output(_) => {
            Some(Instant::now() + sockets::RETRY)
        }
        PollSource::Deterministic(_) => None,
    }
}

fn datetime_value(nanoseconds: u128) -> Result<CanonicalValue, wasmd::ComponentExecutionError> {
    let seconds = u64::try_from(nanoseconds / 1_000_000_000)
        .map_err(|_| host_error("wall-clock timestamp exceeds WASI datetime"))?;
    let nanoseconds = u32::try_from(nanoseconds % 1_000_000_000)
        .map_err(|_| host_error("wall-clock nanoseconds exceed u32"))?;
    Ok(CanonicalValue::Record(vec![
        ("seconds".into(), CanonicalValue::U64(seconds)),
        ("nanoseconds".into(), CanonicalValue::U32(nanoseconds)),
    ]))
}

fn system_instant_value(
    nanoseconds: u128,
) -> Result<CanonicalValue, wasmd::ComponentExecutionError> {
    let seconds = i64::try_from(nanoseconds / 1_000_000_000)
        .map_err(|_| host_error("system-clock timestamp exceeds WASI instant"))?;
    let nanoseconds = u32::try_from(nanoseconds % 1_000_000_000)
        .map_err(|_| host_error("system-clock nanoseconds exceed u32"))?;
    Ok(CanonicalValue::Record(vec![
        ("seconds".into(), CanonicalValue::S64(seconds)),
        ("nanoseconds".into(), CanonicalValue::U32(nanoseconds)),
    ]))
}

fn monotonic_now(context: &Wasi02Ctx) -> Result<u64, wasmd::ComponentExecutionError> {
    if let Some(nanoseconds) = context.deterministic_clock_nanos {
        return Ok(nanoseconds);
    }
    u64::try_from(context.monotonic_origin.elapsed().as_nanos())
        .map_err(|_| host_error("monotonic clock exceeds WASI instant"))
}

fn wait_until(
    store: &mut wasmd::Store,
    context: &Wasi02Ctx,
    deadline: u64,
) -> Result<(), wasmd::ComponentExecutionError> {
    if let Some(now) = context.deterministic_clock_nanos {
        return if deadline <= now {
            Ok(())
        } else {
            Err(host_error(
                "deterministic monotonic clock cannot advance to the requested deadline",
            ))
        };
    }
    loop {
        if store.cancellation_handle().is_cancelled() {
            return Err(Trap::Cancelled.into());
        }
        let remaining = deadline.saturating_sub(monotonic_now(context)?);
        if remaining == 0 {
            return Ok(());
        }
        std::thread::sleep(Duration::from_nanos(remaining.min(10_000_000)));
    }
}

fn clock_poll_source(
    context: &Wasi02Ctx,
    nanoseconds: u64,
    absolute: bool,
) -> Result<PollSource, wasmd::ComponentExecutionError> {
    if let Some(now) = context.deterministic_clock_nanos {
        return Ok(PollSource::Deterministic(if absolute {
            nanoseconds <= now
        } else {
            nanoseconds == 0
        }));
    }
    let duration = Duration::from_nanos(nanoseconds);
    let deadline = if absolute {
        context.monotonic_origin.checked_add(duration)
    } else {
        Instant::now().checked_add(duration)
    }
    .ok_or_else(|| host_error("monotonic timer deadline overflow"))?;
    Ok(PollSource::Deadline(deadline))
}

fn canonical_bytes(values: &[CanonicalValue]) -> Result<Vec<u8>, wasmd::ComponentExecutionError> {
    values
        .iter()
        .map(|value| match value {
            CanonicalValue::U8(byte) => Ok(*byte),
            _ => Err(host_error("byte list contains a non-u8 value")),
        })
        .collect()
}

fn ok(payload: Option<CanonicalValue>) -> CanonicalValue {
    CanonicalValue::Result {
        ok: true,
        payload: payload.map(Box::new),
    }
}

fn closed() -> CanonicalValue {
    CanonicalValue::Result {
        ok: false,
        payload: Some(Box::new(CanonicalValue::Variant {
            case: "closed".into(),
            payload: None,
        })),
    }
}

fn lock_result<T>(
    mutex: &Mutex<T>,
) -> Result<std::sync::MutexGuard<'_, T>, wasmd::ComponentExecutionError> {
    mutex
        .lock()
        .map_err(|_| host_error("WASI 0.2 I/O resource lock is poisoned"))
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn validate_guest_preopen(path: &str) -> Result<(), Wasi02Error> {
    if path != "/"
        && (!path.starts_with('/')
            || path.ends_with('/')
            || path.contains(['\\', '\0'])
            || path[1..]
                .split('/')
                .any(|part| part.is_empty() || matches!(part, "." | "..")))
    {
        return Err(Wasi02Error(
            "WASI 0.2 guest preopen must be a normalized absolute path".into(),
        ));
    }
    Ok(())
}

fn add_environment(linker: &mut ComponentLinker, context: &Arc<Wasi02Ctx>, version: &str) {
    let interface = format!("wasi:cli/environment@{version}");
    let arguments = Arc::clone(context);
    linker.define_instance_func(&interface, "get-arguments", move |_store, values| {
        expect_no_arguments(values)?;
        Ok(Some(CanonicalValue::List(
            arguments
                .arguments
                .iter()
                .cloned()
                .map(CanonicalValue::String)
                .collect(),
        )))
    });
    let environment = Arc::clone(context);
    linker.define_instance_func(&interface, "get-environment", move |_store, values| {
        expect_no_arguments(values)?;
        Ok(Some(CanonicalValue::List(
            environment
                .environment
                .iter()
                .map(|(key, value)| {
                    CanonicalValue::Tuple(vec![
                        CanonicalValue::String(key.clone()),
                        CanonicalValue::String(value.clone()),
                    ])
                })
                .collect(),
        )))
    });
    let cwd = Arc::clone(context);
    linker.define_instance_func(&interface, "initial-cwd", move |_store, values| {
        expect_no_arguments(values)?;
        Ok(Some(CanonicalValue::Option(
            cwd.initial_cwd
                .clone()
                .map(CanonicalValue::String)
                .map(Box::new),
        )))
    });
}

fn add_exit(linker: &mut ComponentLinker, version: &str) {
    let interface = format!("wasi:cli/exit@{version}");
    linker.define_instance_func(&interface, "exit", |_store, values| match values {
        [CanonicalValue::Result { ok, payload: None }] => {
            Err(Trap::ProcessExit(u32::from(!ok)).into())
        }
        _ => Err(host_error(
            "wasi:cli/exit.exit expects one payload-free result",
        )),
    });
    if version == WASI_02_VERSION || WASI_03_SUPPORTED_VERSIONS.contains(&version) {
        linker.define_instance_func(
            &interface,
            "exit-with-code",
            |_store, values| match values {
                [CanonicalValue::U8(code)] => Err(Trap::ProcessExit(u32::from(*code)).into()),
                _ => Err(host_error("wasi:cli/exit.exit-with-code expects one u8")),
            },
        );
    }
}

fn add_insecure_random(linker: &mut ComponentLinker, context: &Arc<Wasi02Ctx>, version: &str) {
    let interface = format!("wasi:random/insecure@{version}");
    let bytes_context = Arc::clone(context);
    linker.define_instance_func(
        &interface,
        "get-insecure-random-bytes",
        move |_store, values| random_bytes(&bytes_context, values, false),
    );
    let value_context = Arc::clone(context);
    linker.define_instance_func(
        &interface,
        "get-insecure-random-u64",
        move |_store, values| {
            expect_no_arguments(values)?;
            Ok(Some(CanonicalValue::U64(value_context.insecure_u64())))
        },
    );

    let seed_interface = format!("wasi:random/insecure-seed@{version}");
    let seed_context = Arc::clone(context);
    linker.define_instance_func(&seed_interface, "insecure-seed", move |_store, values| {
        expect_no_arguments(values)?;
        Ok(Some(CanonicalValue::Tuple(vec![
            CanonicalValue::U64(seed_context.insecure_u64()),
            CanonicalValue::U64(seed_context.insecure_u64()),
        ])))
    });
}

fn add_secure_random(linker: &mut ComponentLinker, context: &Arc<Wasi02Ctx>, version: &str) {
    let interface = format!("wasi:random/random@{version}");
    let bytes_context = Arc::clone(context);
    linker.define_instance_func(&interface, "get-random-bytes", move |_store, values| {
        random_bytes(&bytes_context, values, true)
    });
    linker.define_instance_func(&interface, "get-random-u64", |_store, values| {
        expect_no_arguments(values)?;
        let mut bytes = [0u8; 8];
        getrandom::fill(&mut bytes).map_err(|error| host_error(&error.to_string()))?;
        Ok(Some(CanonicalValue::U64(u64::from_le_bytes(bytes))))
    });
}

fn random_bytes(
    context: &Wasi02Ctx,
    values: &[CanonicalValue],
    secure: bool,
) -> Result<Option<CanonicalValue>, wasmd::ComponentExecutionError> {
    let [CanonicalValue::U64(length)] = values else {
        return Err(host_error(
            "WASI random byte request expects one u64 length",
        ));
    };
    if *length > context.max_random_bytes {
        return Err(host_error(
            "WASI random byte request exceeds the configured limit",
        ));
    }
    let length = usize::try_from(*length)
        .map_err(|_| host_error("WASI random byte request exceeds host address space"))?;
    let mut bytes = vec![0u8; length];
    if secure {
        getrandom::fill(&mut bytes).map_err(|error| host_error(&error.to_string()))?;
    } else {
        for chunk in bytes.chunks_mut(8) {
            let random = context.insecure_u64().to_le_bytes();
            chunk.copy_from_slice(&random[..chunk.len()]);
        }
    }
    Ok(Some(CanonicalValue::List(
        bytes.into_iter().map(CanonicalValue::U8).collect(),
    )))
}

fn expect_no_arguments(values: &[CanonicalValue]) -> Result<(), wasmd::ComponentExecutionError> {
    if values.is_empty() {
        Ok(())
    } else {
        Err(host_error("WASI function expects no arguments"))
    }
}

fn host_error(message: &str) -> wasmd::ComponentExecutionError {
    Trap::Host(message.to_owned()).into()
}
