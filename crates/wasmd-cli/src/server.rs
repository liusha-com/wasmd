//! HTTP host for WASI command services.

use std::{
    collections::BTreeMap,
    ffi::OsString,
    fs,
    io::Read as _,
    path::{Component, Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};
use serde_json::json;
use tiny_http::{Header, Response, Server, StatusCode};
use wasmd::{
    ComponentLinker, Config, Engine, InstanceAllocator, Linker, PoolConfig, PoolReuseConfig,
    PoolStore, RuntimeConfig, SnapshotCacheConfig, Store, Trap, WasiCtx, add_wasi_to_linker,
};
use wasmd_wasi_02::{
    IncomingHttpRequest, Wasi02Ctx, add_to_linker as add_wasi_02_to_linker, handle_incoming,
};
use wasmd_wasi_03::{add_to_linker as add_wasi_03_to_linker, handle_incoming_03};

use crate::{CliError, EXIT_INPUT, EXIT_TRAP};

static REQUEST_ID: AtomicU64 = AtomicU64::new(1);

struct ServeOptions {
    module: PathBuf,
    listen: String,
    mounts: Vec<(String, PathBuf)>,
    environment: Vec<(String, String)>,
    max_body_bytes: u64,
    max_header_bytes: u64,
    fuel: u64,
    timeout_ms: u64,
    allowed_http_authorities: Vec<String>,
    lifecycle: Lifecycle,
    allocator: Option<InstanceAllocator>,
    workers: usize,
    queue_capacity: usize,
    lifecycle_metrics: bool,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum Lifecycle {
    #[default]
    Fresh,
    Pool,
    Snapshot,
}

enum RequestStore {
    Fresh(Store),
    Pooled(PoolStore),
}

impl std::ops::Deref for RequestStore {
    type Target = Store;
    fn deref(&self) -> &Store {
        match self {
            Self::Fresh(store) => store,
            Self::Pooled(store) => store,
        }
    }
}

impl std::ops::DerefMut for RequestStore {
    fn deref_mut(&mut self) -> &mut Store {
        match self {
            Self::Fresh(store) => store,
            Self::Pooled(store) => store,
        }
    }
}

impl ServeOptions {
    fn new_store(&self, engine: &Engine) -> RequestStore {
        self.allocator.as_ref().map_or_else(
            || RequestStore::Fresh(engine.new_store()),
            |allocator| RequestStore::Pooled(engine.new_allocator_store(allocator)),
        )
    }
}

// Covers instantiation/start as well as handler execution, and joins on every error path.
struct RequestTimer {
    completed: mpsc::Sender<()>,
    timer: Option<std::thread::JoinHandle<()>>,
}

impl RequestTimer {
    fn start(store: &Store, timeout_ms: u64) -> Self {
        let cancellation = store.cancellation_handle();
        let (completed, receiver) = mpsc::channel();
        let timer = std::thread::spawn(move || {
            if receiver
                .recv_timeout(Duration::from_millis(timeout_ms))
                .is_err()
            {
                cancellation.cancel();
            }
        });
        Self {
            completed,
            timer: Some(timer),
        }
    }
}

impl Drop for RequestTimer {
    fn drop(&mut self) {
        let _ = self.completed.send(());
        if let Some(timer) = self.timer.take() {
            let _ = timer.join();
        }
    }
}

enum ServiceArtifact {
    Core(wasmd::Module),
    Component(Box<wasmd::Component>),
}

#[derive(Serialize)]
struct GuestRequest {
    method: String,
    path: String,
    query: String,
    headers: BTreeMap<String, String>,
    body_file: &'static str,
}

#[derive(Deserialize)]
struct GuestResponse {
    status: u16,
    #[serde(default)]
    headers: BTreeMap<String, String>,
    #[serde(default)]
    body_file: Option<String>,
}

pub(crate) fn run_service(arguments: &[OsString], identity: &str) -> Result<String, CliError> {
    let mut options = parse_options(arguments)?;
    if !options.mounts.iter().any(|(guest, _)| guest == "/data") {
        options
            .mounts
            .push(crate::volumes::default_mount(identity)?);
    }
    crate::volumes::create(&options.mounts)?;
    let runtime = RuntimeConfig {
        max_memory_pages: 4096,
        max_call_depth: 4096,
        max_value_stack: 1_000_000,
        ..RuntimeConfig::default()
    };
    let engine = Engine::new(
        &Config::new()
            .with_decoder_config(crate::cli_decoder_config())
            .with_runtime_config(runtime),
    );
    let bytes = crate::encode_path(&options.module)?;
    let artifact = if wasmd::is_component_binary(&bytes) {
        ServiceArtifact::Component(Box::new(engine.compile_component(&bytes).map_err(
            |error| {
                CliError::new(
                    "WASMD_CLI_COMPILE",
                    "compile",
                    error.to_string(),
                    EXIT_INPUT,
                )
            },
        )?))
    } else {
        ServiceArtifact::Core(engine.compile(bytes).map_err(|error| {
            CliError::new(
                "WASMD_CLI_COMPILE",
                "compile",
                error.to_string(),
                EXIT_INPUT,
            )
        })?)
    };
    let server = Server::http(&options.listen).map_err(|error| {
        CliError::input(format!("cannot listen on {}: {error}", options.listen))
    })?;
    eprintln!(
        "Wasmd serving {} on http://{} with WASI data {}",
        options.module.display(),
        server.server_addr(),
        options
            .mounts
            .iter()
            .find(|(guest, _)| guest == "/data")
            .expect("data mount")
            .1
            .display()
    );
    let (sender, receiver) = mpsc::sync_channel::<tiny_http::Request>(options.queue_capacity);
    let receiver = Mutex::new(receiver);
    std::thread::scope(|scope| {
        for _ in 0..options.workers {
            scope.spawn(|| {
                loop {
                    let request = receiver
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .recv();
                    let Ok(request) = request else { break };
                    respond_request(&engine, &artifact, &options, request);
                }
            });
        }
        for request in server.incoming_requests() {
            match sender.try_send(request) {
                Ok(()) => {}
                Err(
                    mpsc::TrySendError::Full(request) | mpsc::TrySendError::Disconnected(request),
                ) => {
                    let _ = request.respond(Response::from_string(
                        r#"{"error":{"code":"WASMD_SERVE_BUSY","message":"request queue is full"}}"#,
                    ).with_status_code(StatusCode(503)).with_header(
                        Header::from_bytes("content-type", "application/json").expect("static header"),
                    ));
                }
            }
        }
        drop(sender);
    });
    Ok(json!({"ok":true,"command":"run"}).to_string())
}

fn respond_request(
    engine: &Engine,
    artifact: &ServiceArtifact,
    options: &ServeOptions,
    mut request: tiny_http::Request,
) {
    let started = Instant::now();
    let response =
        handle_request(engine, artifact, options, &mut request).unwrap_or_else(|error| {
            let body = json!({"error":{"code":error.code,"message":error.message}})
                .to_string()
                .into_bytes();
            GuestResponseData {
                status: if error.code == "WASMD_SERVE_CAPACITY" {
                    503
                } else {
                    500
                },
                headers: vec![("content-type".to_owned(), b"application/json".to_vec())],
                body,
            }
        });
    let status = response.status;
    let mut outgoing =
        Response::from_data(response.body).with_status_code(StatusCode(response.status));
    for (name, value) in response.headers {
        if let Ok(header) = Header::from_bytes(name.as_bytes(), value) {
            outgoing.add_header(header);
        }
    }
    let _ = request.respond(outgoing);
    if options.lifecycle_metrics {
        let pool = options
            .allocator
            .as_ref()
            .map(InstanceAllocator::metrics)
            .unwrap_or_default();
        let snapshots = options
            .allocator
            .as_ref()
            .map(InstanceAllocator::snapshot_metrics)
            .unwrap_or_default();
        eprintln!(
            "{}",
            json!({"event":"wasmd.serve.lifecycle", "policy":format!("{:?}", options.lifecycle).to_ascii_lowercase(),
                "status":status, "elapsed_us":started.elapsed().as_micros(),
                "pool":{"in_use":pool.in_use,"reserved_bytes":pool.reserved_bytes,"peak_in_use":pool.peak_in_use,
                    "peak_reserved_bytes":pool.peak_reserved_bytes,"admitted":pool.admitted,"rejected":pool.rejected,
                    "failed":pool.failed,"idle_memory_bytes":pool.idle_memory_bytes,"reuse_hits":pool.reuse_hits,"reuse_misses":pool.reuse_misses},
                "snapshots":{"hits":snapshots.hits,"captures":snapshots.captures,"fallbacks":snapshots.fallbacks,"entries":snapshots.entries,"bytes":snapshots.bytes}})
        );
    }
}

struct GuestResponseData {
    status: u16,
    headers: Vec<(String, Vec<u8>)>,
    body: Vec<u8>,
}

#[allow(clippy::too_many_lines)]
fn handle_component_request(
    engine: &Engine,
    component: &wasmd::Component,
    options: &ServeOptions,
    request: &mut tiny_http::Request,
) -> Result<GuestResponseData, CliError> {
    let mut body = Vec::new();
    request
        .as_reader()
        .take(options.max_body_bytes.saturating_add(1))
        .read_to_end(&mut body)
        .map_err(|error| CliError::input(format!("cannot read HTTP body: {error}")))?;
    let headers = request
        .headers()
        .iter()
        .map(|header| {
            (
                header.field.as_str().to_ascii_lowercase().to_string(),
                header.value.as_str().as_bytes().to_vec(),
            )
        })
        .collect::<Vec<_>>();
    if let Some(response) = ingress_limit_response(body.len(), header_bytes(&headers), options) {
        return Ok(response);
    }
    let authority = headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("host"))
        .and_then(|(_, value)| String::from_utf8(value.clone()).ok())
        .or_else(|| Some(options.listen.clone()));
    let incoming = IncomingHttpRequest {
        method: request.method().as_str().to_owned(),
        path_with_query: Some(request.url().to_owned()),
        scheme: Some("http".to_owned()),
        authority,
        headers,
        body,
    };

    let mut builder = Wasi02Ctx::builder()
        .argument(options.module.to_string_lossy())
        .stdin_bytes(Vec::new())
        .capture_stdout()
        .capture_stderr()
        .max_stream_bytes(options.max_body_bytes)
        .max_http_header_bytes(options.max_header_bytes)
        .wall_clock()
        .monotonic_clock()
        .http_timeout(Duration::from_millis(options.timeout_ms));
    for (guest, host) in &options.mounts {
        builder = builder.preopened_dir(host, guest);
    }
    for (key, value) in &options.environment {
        builder = builder.environment(key, value);
    }
    for authority in &options.allowed_http_authorities {
        builder = builder.allow_http_to(authority);
    }
    let context = Arc::new(
        builder
            .build()
            .map_err(|error| CliError::input(format!("cannot build WASI context: {error}")))?,
    );
    let mut linker = ComponentLinker::new();
    let wasi_03 = wasmd_wasi_03::handler_export_name(component).is_some();
    if wasi_03 {
        add_wasi_03_to_linker(&mut linker, &context);
        // Rust reactors can import WASI 0.2 alongside a 0.3 handler. Reuse the
        // same explicit request capabilities for both interface families.
        add_wasi_02_to_linker(&mut linker, &context);
    } else {
        add_wasi_02_to_linker(&mut linker, &context);
    }
    let mut store = options.new_store(engine);
    store.set_fuel(options.fuel);
    let timer = RequestTimer::start(&store, options.timeout_ms);
    let instance = engine
        .instantiate_component(component, &linker, &mut store)
        .map_err(|error| link_error(&store, &error))?;
    let invocation = if wasi_03 {
        handle_incoming_03(&instance, &mut store, &context, incoming)
    } else {
        handle_incoming(&instance, &mut store, &context, incoming)
    };
    drop(timer);
    let response = invocation.map_err(|error| {
        let stderr_bytes = context.stderr_bytes().unwrap_or_default();
        let stderr = String::from_utf8_lossy(&stderr_bytes);
        let message = if stderr.is_empty() {
            error.to_string()
        } else {
            format!("{error}; guest stderr:\n{stderr}")
        };
        CliError::new("WASMD_SERVE_TRAP", "serve", message, EXIT_TRAP)
    })?;
    Ok(GuestResponseData {
        status: response.status,
        headers: response.headers,
        body: response.body,
    })
}

fn handle_request(
    engine: &Engine,
    artifact: &ServiceArtifact,
    options: &ServeOptions,
    request: &mut tiny_http::Request,
) -> Result<GuestResponseData, CliError> {
    if let ServiceArtifact::Component(component) = artifact {
        return handle_component_request(engine, component, options, request);
    }
    let ServiceArtifact::Core(module) = artifact else {
        unreachable!();
    };
    let exchange = std::env::temp_dir().join(format!(
        "wasmd-service-{}-{}",
        std::process::id(),
        REQUEST_ID.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir(&exchange)
        .map_err(|error| CliError::input(format!("{}: {error}", exchange.display())))?;
    let result = handle_request_in_exchange(engine, module, options, request, &exchange);
    let _ = fs::remove_dir_all(&exchange);
    result
}

#[allow(clippy::too_many_lines)]
fn handle_request_in_exchange(
    engine: &Engine,
    module: &wasmd::Module,
    options: &ServeOptions,
    request: &mut tiny_http::Request,
    exchange: &Path,
) -> Result<GuestResponseData, CliError> {
    let mut body = Vec::new();
    request
        .as_reader()
        .take(options.max_body_bytes.saturating_add(1))
        .read_to_end(&mut body)
        .map_err(|error| CliError::input(format!("cannot read HTTP body: {error}")))?;
    let request_header_bytes = request.headers().iter().fold(0_u64, |total, header| {
        total.saturating_add(
            u64::try_from(header.field.as_str().len() + header.value.as_str().len())
                .unwrap_or(u64::MAX),
        )
    });
    if let Some(response) = ingress_limit_response(body.len(), request_header_bytes, options) {
        return Ok(response);
    }
    fs::write(exchange.join("request.body"), &body)
        .map_err(|error| CliError::input(format!("cannot stage request body: {error}")))?;
    let (path, query) = request.url().split_once('?').unwrap_or((request.url(), ""));
    let headers = request
        .headers()
        .iter()
        .map(|header| {
            (
                header.field.as_str().to_ascii_lowercase().to_string(),
                header.value.as_str().to_owned(),
            )
        })
        .collect();
    let envelope = GuestRequest {
        method: request.method().as_str().to_owned(),
        path: path.to_owned(),
        query: query.to_owned(),
        headers,
        body_file: "/exchange/request.body",
    };
    fs::write(
        exchange.join("request.json"),
        serde_json::to_vec(&envelope)
            .map_err(|error| CliError::input(format!("cannot encode request: {error}")))?,
    )
    .map_err(|error| CliError::input(format!("cannot stage request: {error}")))?;

    let mut builder = WasiCtx::builder()
        .arg(options.module.to_string_lossy().as_bytes())
        .preopened_dir(exchange, "/exchange");
    for (guest, host) in &options.mounts {
        builder = builder.preopened_dir(host, guest);
    }
    for (key, value) in &options.environment {
        builder = builder.env(key, value);
    }
    let context = Arc::new(
        builder
            .build()
            .map_err(|error| CliError::input(format!("cannot build WASI context: {error}")))?,
    );
    let mut linker = Linker::new();
    add_wasi_to_linker(&mut linker, &context);
    let mut store = options.new_store(engine);
    store.set_fuel(options.fuel);
    let timer = RequestTimer::start(&store, options.timeout_ms);
    let instance = engine
        .instantiate(module, &linker, &mut store)
        .map_err(|error| link_error(&store, &error))?;
    let invocation = instance.invoke(&mut store, "_start", &[]);
    drop(timer);
    match invocation {
        Ok(_) | Err(Trap::ProcessExit(0)) => {}
        Err(error) => {
            let stderr_bytes = context.stderr();
            let stderr = String::from_utf8_lossy(&stderr_bytes);
            return Err(CliError::new(
                "WASMD_SERVE_TRAP",
                "serve",
                format!("{error}: {stderr}"),
                EXIT_TRAP,
            ));
        }
    }
    let response: GuestResponse = serde_json::from_slice(
        &fs::read(exchange.join("response.json"))
            .map_err(|error| CliError::input(format!("guest produced no response: {error}")))?,
    )
    .map_err(|error| CliError::input(format!("guest response is invalid: {error}")))?;
    let body = if let Some(file) = response.body_file {
        let file = Path::new(&file);
        if file.components().count() != 1
            || !matches!(file.components().next(), Some(Component::Normal(_)))
        {
            return Err(CliError::input("guest response body path is invalid"));
        }
        let bytes = fs::read(exchange.join(file)).map_err(|error| {
            CliError::input(format!("cannot read guest response body: {error}"))
        })?;
        if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > options.max_body_bytes {
            return Err(CliError::input("guest response body is too large"));
        }
        bytes
    } else {
        Vec::new()
    };
    let headers = response
        .headers
        .into_iter()
        .map(|(name, value)| (name, value.into_bytes()))
        .collect::<Vec<_>>();
    if header_bytes(&headers) > options.max_header_bytes {
        return Err(CliError::input("guest response headers are too large"));
    }
    Ok(GuestResponseData {
        status: response.status,
        headers,
        body,
    })
}

fn header_bytes(headers: &[(String, Vec<u8>)]) -> u64 {
    headers.iter().fold(0_u64, |total, (name, value)| {
        total.saturating_add(u64::try_from(name.len() + value.len()).unwrap_or(u64::MAX))
    })
}

fn ingress_limit_response(
    body_bytes: usize,
    header_bytes: u64,
    options: &ServeOptions,
) -> Option<GuestResponseData> {
    if u64::try_from(body_bytes).unwrap_or(u64::MAX) > options.max_body_bytes {
        return Some(GuestResponseData {
            status: 413,
            headers: vec![("content-type".to_owned(), b"application/json".to_vec())],
            body: br#"{"error":{"code":"too_large","message":"request body is too large"}}"#
                .to_vec(),
        });
    }
    (header_bytes > options.max_header_bytes).then(|| GuestResponseData {
        status: 431,
        headers: vec![("content-type".to_owned(), b"application/json".to_vec())],
        body:
            br#"{"error":{"code":"headers_too_large","message":"request headers are too large"}}"#
                .to_vec(),
    })
}

fn link_error(store: &Store, error: &impl std::fmt::Display) -> CliError {
    let code = if store.instance_admission_rejected() {
        "WASMD_SERVE_CAPACITY"
    } else {
        "WASMD_SERVE_LINK"
    };
    CliError::new(code, "serve", error.to_string(), EXIT_TRAP)
}

#[allow(clippy::too_many_lines)]
fn parse_options(arguments: &[OsString]) -> Result<ServeOptions, CliError> {
    let Some(module) = arguments.first() else {
        return Err(CliError::usage(
            "usage: wasmd run <service.wasm> [-p HOST_PORT:GUEST_PORT] [-v NAME:/data] [OPTIONS]",
        ));
    };
    let mut options = ServeOptions {
        module: PathBuf::from(module),
        listen: "0.0.0.0:8080".to_owned(),
        mounts: Vec::new(),
        environment: Vec::new(),
        max_body_bytes: 512 * 1024 * 1024,
        max_header_bytes: 64 * 1024,
        fuel: 100_000_000,
        timeout_ms: 30_000,
        allowed_http_authorities: Vec::new(),
        lifecycle: Lifecycle::Fresh,
        allocator: None,
        workers: 1,
        queue_capacity: 16,
        lifecycle_metrics: false,
    };
    let mut pool = PoolConfig {
        max_instances: 128,
        max_reserved_bytes: 1024 * 1024 * 1024,
    };
    let mut reuse = PoolReuseConfig {
        max_idle_memory_bytes: 64 * 1024 * 1024,
        ..PoolReuseConfig::default()
    };
    let mut snapshots = SnapshotCacheConfig {
        max_entries: 128,
        max_bytes: 64 * 1024 * 1024,
    };
    let mut pool_option = false;
    let mut snapshot_option = false;
    let mut index = 1;
    let mut published = false;
    while index < arguments.len() {
        let option = arguments[index].to_string_lossy();
        let value = arguments
            .get(index + 1)
            .ok_or_else(|| CliError::usage(format!("missing value for {option}")))?
            .to_string_lossy();
        match option.as_ref() {
            "--lifecycle" => {
                options.lifecycle = match value.as_ref() {
                    "fresh" => Lifecycle::Fresh,
                    "pool" => Lifecycle::Pool,
                    "snapshot" => Lifecycle::Snapshot,
                    _ => {
                        return Err(CliError::usage(
                            "--lifecycle requires fresh, pool or snapshot",
                        ));
                    }
                }
            }
            "--workers" => options.workers = parse_count(&option, &value, 256)?,
            "--queue-capacity" => options.queue_capacity = parse_count(&option, &value, 65_536)?,
            "--lifecycle-metrics" => {
                options.lifecycle_metrics = match value.as_ref() {
                    "on" => true,
                    "off" => false,
                    _ => return Err(CliError::usage("--lifecycle-metrics requires on or off")),
                }
            }
            "--pool-max-instances" => {
                pool.max_instances = parse_count(&option, &value, 1_000_000)?;
                pool_option = true;
            }
            "--pool-max-bytes" => {
                pool.max_reserved_bytes = parse_bytes(&option, &value)?;
                pool_option = true;
            }
            "--pool-idle-memory-bytes" => {
                reuse.max_idle_memory_bytes = parse_bytes(&option, &value)?;
                pool_option = true;
            }
            "--snapshot-max-bytes" => {
                snapshots.max_bytes = parse_bytes(&option, &value)?;
                snapshot_option = true;
            }
            "--snapshot-max-entries" => {
                snapshots.max_entries = parse_count(&option, &value, 65_536)?;
                snapshot_option = true;
            }
            "-p" | "--publish" => {
                if published {
                    return Err(CliError::usage(
                        "an HTTP component supports one published port",
                    ));
                }
                options.listen = parse_publish(&value)?;
                published = true;
            }
            "-v" | "--volume" => options.mounts.push(crate::volumes::parse(&value)?),
            "--env" => {
                let (key, value) = value
                    .split_once('=')
                    .ok_or_else(|| CliError::usage("--env requires KEY=VALUE"))?;
                options.environment.push((key.to_owned(), value.to_owned()));
            }
            "--inherit-env" => {
                let inherited = std::env::var(value.as_ref()).map_err(|_| {
                    CliError::usage(format!("host environment variable {value} is not set"))
                })?;
                options.environment.push((value.into_owned(), inherited));
            }
            "--max-body-bytes" => {
                options.max_body_bytes = parse_positive(&option, &value)?;
            }
            "--max-header-bytes" => {
                options.max_header_bytes = parse_positive(&option, &value)?;
            }
            "--fuel" => options.fuel = parse_positive(&option, &value)?,
            "--timeout-ms" => options.timeout_ms = parse_positive(&option, &value)?,
            "--allow-http" => options.allowed_http_authorities.push(value.into_owned()),
            _ => {
                return Err(CliError::usage(format!(
                    "unknown run service option {option:?}"
                )));
            }
        }
        index += 2;
    }
    if pool_option && options.lifecycle == Lifecycle::Fresh {
        return Err(CliError::usage(
            "pool budgets require --lifecycle pool or snapshot",
        ));
    }
    if snapshot_option && options.lifecycle != Lifecycle::Snapshot {
        return Err(CliError::usage(
            "snapshot budgets require --lifecycle snapshot",
        ));
    }
    if options.lifecycle != Lifecycle::Fresh {
        options.allocator = Some(
            InstanceAllocator::new(
                pool,
                reuse,
                (options.lifecycle == Lifecycle::Snapshot).then_some(snapshots),
            )
            .map_err(|error| CliError::usage(error.to_string()))?,
        );
    }
    Ok(options)
}

fn parse_publish(value: &str) -> Result<String, CliError> {
    let value = value.strip_suffix("/tcp").unwrap_or(value);
    let (host, guest) = value
        .rsplit_once(':')
        .ok_or_else(|| CliError::usage("--publish requires [HOST_IP:]HOST_PORT:GUEST_PORT"))?;
    guest
        .parse::<u16>()
        .ok()
        .filter(|port| *port != 0)
        .ok_or_else(|| CliError::usage("guest port must be 1..65535 (TCP only)"))?;
    let (address, port) = host.rsplit_once(':').unwrap_or(("0.0.0.0", host));
    let address = address.trim_start_matches('[').trim_end_matches(']');
    let address = address
        .parse::<std::net::IpAddr>()
        .map_err(|_| CliError::usage("publish address must be an IP address"))?;
    let port = port
        .parse::<u16>()
        .map_err(|_| CliError::usage("host port must be 0..65535"))?;
    // WASI HTTP exports a handler, not a socket: the host dispatches directly to it.
    Ok(std::net::SocketAddr::new(address, port).to_string())
}

fn parse_bytes(name: &str, value: &str) -> Result<u64, CliError> {
    value
        .parse()
        .map_err(|_| CliError::usage(format!("{name} must be a nonnegative byte count")))
}

fn parse_count(name: &str, value: &str, maximum: usize) -> Result<usize, CliError> {
    usize::try_from(parse_positive(name, value)?)
        .ok()
        .filter(|value| *value <= maximum)
        .ok_or_else(|| CliError::usage(format!("{name} must be between 1 and {maximum}")))
}

fn parse_positive(name: &str, value: &str) -> Result<u64, CliError> {
    let value = value
        .parse::<u64>()
        .map_err(|_| CliError::usage(format!("{name} must be a positive integer")))?;
    if value == 0 {
        return Err(CliError::usage(format!(
            "{name} must be a positive integer"
        )));
    }
    Ok(value)
}

#[cfg(test)]
mod tests {
    #[test]
    fn publish_defaults_and_host_mapping() {
        assert_eq!(super::parse_publish("9090:8080").unwrap(), "0.0.0.0:9090");
        assert_eq!(
            super::parse_publish("127.0.0.1:9090:8080/tcp").unwrap(),
            "127.0.0.1:9090"
        );
        assert_eq!(
            super::parse_publish("[::1]:9090:8080").unwrap(),
            "[::1]:9090"
        );
        let options = super::parse_options(&[std::ffi::OsString::from("http.wasm")]).unwrap();
        assert_eq!(options.listen, "0.0.0.0:8080");
        assert!(options.mounts.is_empty());
    }
    use super::{ingress_limit_response, parse_options};
    use std::ffi::OsString;

    #[test]
    fn serve_routes_031_to_the_typed_async_handler() {
        use std::io::Write as _;
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let address = server.server_addr().to_ip().unwrap();
        let sender = std::thread::spawn(move || {
            let mut stream = std::net::TcpStream::connect(address).unwrap();
            stream
                .write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
                .unwrap();
            stream
        });
        let mut request = server
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap()
            .unwrap();
        let engine = wasmd::Engine::default();
        let component = engine
            .compile_component(
                wasmd_text::encode(
                    r#"(component
            (import "wasi:cli/environment@0.2.9" (instance
              (export "get-environment" (func (result (list (tuple string string)))))))
            (core module $m (func (export "handle") unreachable))
            (core instance $i (instantiate $m))
            (func $handle (canon lift (core func $i "handle")))
            (instance $handler (export "handle" (func $handle)))
            (export "wasi:http/handler@0.3.1" (instance $handler)))"#,
                )
                .unwrap(),
            )
            .unwrap();
        let options = parse_options(&[
            OsString::from("service.wat"),
            OsString::from("-v"),
            OsString::from(format!("{}:/data", std::env::temp_dir().display())),
        ])
        .unwrap();
        let error = super::handle_component_request(&engine, &component, &options, &mut request)
            .err()
            .unwrap();
        assert!(
            error.message.contains("stable WIT signature"),
            "{}",
            error.message
        );
        // Signature rejection proves discovery reached the 0.3 handler before guest unreachable.
        drop(sender.join().unwrap());
    }

    #[test]
    fn serve_options_collect_explicit_http_authorities() {
        let arguments = [
            OsString::from("service.wasm"),
            OsString::from("--allow-http"),
            OsString::from("api.example.com:443"),
            OsString::from("--allow-http"),
            OsString::from("127.0.0.1:8081"),
        ];
        let options = parse_options(&arguments).unwrap();
        assert_eq!(
            options.allowed_http_authorities,
            ["api.example.com:443", "127.0.0.1:8081"]
        );
    }

    #[test]
    fn ingress_limits_are_inclusive_and_have_stable_status_codes() {
        let options = parse_options(&[
            OsString::from("service.wasm"),
            OsString::from("--max-body-bytes"),
            OsString::from("4"),
            OsString::from("--max-header-bytes"),
            OsString::from("8"),
        ])
        .unwrap();
        assert!(ingress_limit_response(4, 8, &options).is_none());
        let body = ingress_limit_response(5, 0, &options).unwrap();
        assert_eq!(body.status, 413);
        assert!(String::from_utf8(body.body).unwrap().contains("too_large"));
        let headers = ingress_limit_response(0, 9, &options).unwrap();
        assert_eq!(headers.status, 431);
        assert!(
            String::from_utf8(headers.body)
                .unwrap()
                .contains("headers_too_large")
        );
    }
}
