//! HTTP host for WASI command services.

mod async_http;
mod deadline;
mod dispatch;
mod reactor;

use std::{
    collections::BTreeMap,
    fs,
    io::{BufReader, Read as _},
    net::TcpListener,
    path::{Component, Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

use deadline::RequestTimer;
use serde::{Deserialize, Serialize};
use serde_json::json;
use tiny_http::{Header, Response, Server, StatusCode};
use wasmd::{
    ComponentLinker, Config, Engine, InstanceAllocator, Linker, PoolConfig, PoolReuseConfig,
    PoolStore, SnapshotCacheConfig, Store, Trap, WasiCtx, add_wasi_to_linker,
};
use wasmd_wasi_02::{
    IncomingHttpRequest, Wasi02Ctx, add_to_linker as add_wasi_02_to_linker, handle_incoming,
};
use wasmd_wasi_03::{add_to_linker as add_wasi_03_to_linker, handle_incoming_03};

use crate::{CliError, EXIT_INPUT, EXIT_TRAP};

struct ServeOptions {
    network: crate::launch::NetworkOptions,
    module: PathBuf,
    listen: String,
    guest_port: u16,
    mounts: Vec<(String, PathBuf)>,
    environment: Vec<(String, String)>,
    arguments: Vec<String>,
    max_body_bytes: u64,
    max_header_bytes: u64,
    fuel: u64,
    timeout_ms: u64,
    allowed_http_authorities: Vec<String>,
    lifecycle: Lifecycle,
    allocator: Option<InstanceAllocator>,
    workers: Option<usize>,
    queue_capacity: Option<usize>,
    lifecycle_metrics: bool,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum Lifecycle {
    #[default]
    Fresh,
    Pool,
    Snapshot,
    Persistent,
}

impl Lifecycle {
    pub(crate) fn parse(value: &str) -> Result<Self, CliError> {
        match value {
            "fresh" => Ok(Self::Fresh),
            "pool" => Ok(Self::Pool),
            "snapshot" => Ok(Self::Snapshot),
            "persistent" => Ok(Self::Persistent),
            _ => Err(CliError::usage(
                "--lifecycle requires fresh, pool, snapshot or persistent",
            )),
        }
    }

    fn uses_allocator(self) -> bool {
        matches!(self, Self::Pool | Self::Snapshot)
    }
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
    fn core_context(&self, exchange: Option<&Path>) -> Result<Arc<WasiCtx>, CliError> {
        let mut builder = self
            .network
            .core(WasiCtx::builder())
            .arg(self.module.to_string_lossy().as_bytes());
        if let Some(exchange) = exchange {
            builder = builder.preopened_dir(exchange, "/exchange");
        }
        if crate::deployment::is_child() {
            builder = builder.inherit_output();
        }
        for argument in &self.arguments {
            builder = builder.arg(argument.as_bytes());
        }
        for (guest, host) in &self.mounts {
            builder = builder.preopened_dir(host, guest);
        }
        for (key, value) in &self.environment {
            builder = builder.env(key, value);
        }
        builder
            .build()
            .map(Arc::new)
            .map_err(|error| CliError::input(format!("cannot build WASI context: {error}")))
    }

    fn component_context(&self, sdk_network: bool) -> Result<Arc<Wasi02Ctx>, CliError> {
        let mut builder = Wasi02Ctx::builder()
            .argument(self.module.to_string_lossy())
            .stdin_bytes(Vec::new())
            .capture_stdout()
            .capture_stderr()
            .max_stream_bytes(self.max_body_bytes)
            .max_http_header_bytes(self.max_header_bytes)
            .wall_clock()
            .monotonic_clock()
            .http_timeout(Duration::from_millis(self.timeout_ms));
        for argument in &self.arguments {
            builder = builder.argument(argument);
        }
        for (guest, host) in &self.mounts {
            builder = builder.preopened_dir(host, guest);
        }
        for (key, value) in &self.environment {
            builder = builder.environment(key, value);
        }
        for authority in &self.allowed_http_authorities {
            builder = builder.allow_http_to(authority);
        }
        builder = self.network.component(builder, sdk_network)?;
        builder = crate::deployment::network::apply_routes(builder)?;
        if crate::deployment::is_child() {
            builder = builder.inherit_output();
        }
        Ok(Arc::new(builder.build().map_err(|error| {
            CliError::input(format!("cannot build WASI context: {error}"))
        })?))
    }

    fn new_store(&self, engine: &Engine) -> RequestStore {
        self.allocator.as_ref().map_or_else(
            || RequestStore::Fresh(engine.new_store()),
            |allocator| RequestStore::Pooled(engine.new_allocator_store(allocator)),
        )
    }
}

enum ServiceArtifact {
    Core(wasmd::Module),
    Reactor(reactor::Artifact),
    AsyncReactor(reactor::Artifact),
    Component(Box<wasmd::Component>),
}

#[derive(Serialize)]
struct GuestRequest {
    method: String,
    path: String,
    query: String,
    headers: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    body_file: Option<&'static str>,
}

#[derive(Deserialize)]
struct GuestResponse {
    status: u16,
    #[serde(default)]
    headers: BTreeMap<String, String>,
    #[serde(default)]
    body_file: Option<String>,
}

fn server_shutdown(
    server: &Arc<Server>,
    private: Option<&Arc<Server>>,
) -> Arc<dyn Fn() + Send + Sync> {
    let public = Arc::downgrade(server);
    let internal = private.map(Arc::downgrade);
    Arc::new(move || {
        // Stop accepting requests while the worker queue drains.
        if let Some(server) = public.upgrade() {
            server.unblock();
        }
        if let Some(server) = internal.as_ref().and_then(std::sync::Weak::upgrade) {
            server.unblock();
        }
    })
}

pub(crate) fn service_engine(runtime: wasmd::RuntimeConfig) -> Engine {
    Engine::new(
        &Config::new()
            .with_decoder_config(crate::cli_decoder_config())
            .with_runtime_config(runtime),
    )
}

impl ServiceArtifact {
    fn from_component(component: wasmd::Component) -> Result<Self, CliError> {
        if let Some(handler) = crate::sdk::handler(&component) {
            let guest = reactor::Artifact::Component(Box::new(component));
            return Ok(if handler == crate::sdk::POLL {
                Self::AsyncReactor(guest)
            } else {
                Self::Reactor(guest)
            });
        }
        if !crate::launch::has_http_handler(&component) {
            return Err(CliError::usage(
                "--publish requires a WASI HTTP handler or Wasmd SDK handler for component binaries",
            ));
        }
        Ok(Self::Component(Box::new(component)))
    }
}

fn published_artifact(engine: &Engine, module: &Path) -> Result<ServiceArtifact, CliError> {
    let bytes = crate::encode_path(module)?;
    let compile_error = |error: wasmd::Error| {
        CliError::new(
            "WASMD_CLI_COMPILE",
            "compile",
            error.to_string(),
            EXIT_INPUT,
        )
    };
    if wasmd::is_component_binary(&bytes) {
        let component = engine.compile_component(&bytes).map_err(compile_error)?;
        ServiceArtifact::from_component(component)
    } else {
        let module = engine.compile(bytes).map_err(compile_error)?;
        let exports = &module.core().exports;
        if exports.iter().any(|e| e.name == reactor::POLL) {
            if !reactor::valid_poll(&module) {
                return Err(CliError::usage(
                    "wasmd_http_poll must have signature (i32, i32) -> i32",
                ));
            }
            if exports.iter().any(|e| e.name == "_initialize")
                && !has_core_entrypoint(&module, "_initialize", true)
            {
                return Err(CliError::usage("_initialize must have signature () -> ()"));
            }
            return Ok(ServiceArtifact::AsyncReactor(reactor::Artifact::Core(
                module,
            )));
        }
        if module
            .core()
            .exports
            .iter()
            .any(|export| export.name == reactor::HANDLE)
        {
            for name in [reactor::HANDLE, "_initialize"] {
                if module
                    .core()
                    .exports
                    .iter()
                    .any(|export| export.name == name)
                    && !has_core_entrypoint(&module, name, true)
                {
                    return Err(CliError::usage(format!(
                        "{name} must have signature () -> ()"
                    )));
                }
            }
            return Ok(ServiceArtifact::Reactor(reactor::Artifact::Core(module)));
        }
        if !has_core_entrypoint(&module, "_start", false) {
            return Err(CliError::usage(
                "--publish requires a Core HTTP module to export wasmd_http_poll, wasmd_http_handle or a zero-argument _start function",
            ));
        }
        Ok(ServiceArtifact::Core(module))
    }
}

fn has_core_entrypoint(module: &wasmd::Module, name: &str, void: bool) -> bool {
    entrypoint_type(module, name)
        .is_some_and(|ty| ty.parameters.is_empty() && (!void || ty.results.is_empty()))
}

fn entrypoint_type<'a>(module: &'a wasmd::Module, name: &str) -> Option<&'a wasmd::FunctionType> {
    let core = module.core();
    let start = core.exports.iter().find(|export| export.name == name)?;
    let wasmd::ExportDescription::Function(index) = start.description else {
        return None;
    };
    let imports = core
        .imports
        .iter()
        .filter_map(|import| match import.description {
            wasmd::ImportDescription::Function(ty) => Some(ty),
            _ => None,
        });
    imports
        .chain(core.functions.iter().map(|function| function.type_index))
        .nth(index.as_u32() as usize)
        .and_then(|ty| core.types[ty.as_u32() as usize].as_function())
}

pub(crate) fn run_service(
    run: crate::launch::Options,
    detected: Option<(Engine, wasmd::Component)>,
) -> Result<String, CliError> {
    let detached = run.detach;
    let runtime = run.runtime(true);
    let lifecycle_set = run.extra.chunks(2).any(|pair| pair[0] == "--lifecycle");
    let mut options = parse_options(run)?;
    // Keep the exact component that selected HTTP mode, including its engine.
    let (engine, artifact) = if let Some((engine, component)) = detected {
        (engine, ServiceArtifact::from_component(component)?)
    } else {
        let engine = service_engine(runtime);
        let artifact = published_artifact(&engine, &options.module)?;
        (engine, artifact)
    };
    if matches!(artifact, ServiceArtifact::AsyncReactor(_)) {
        if lifecycle_set && options.lifecycle != Lifecycle::Persistent {
            return Err(CliError::usage(
                "wasmd-http-poll or wasmd_http_poll requires --lifecycle persistent",
            ));
        }
        options.lifecycle = Lifecycle::Persistent;
    } else if options.lifecycle == Lifecycle::Persistent
        && !matches!(artifact, ServiceArtifact::Reactor(_))
    {
        return Err(CliError::usage(
            "--lifecycle persistent requires an SDK export (wasmd-http-handle or wasmd-http-poll) or a Core export (wasmd_http_handle or wasmd_http_poll)",
        ));
    }
    // Reject unusable grants before publishing a listener or reporting readiness.
    match &artifact {
        ServiceArtifact::Core(_)
        | ServiceArtifact::Reactor(_)
        | ServiceArtifact::AsyncReactor(_) => {
            options
                .network
                .core(WasiCtx::builder())
                .build()
                .map_err(|e| CliError::input(e.to_string()))?;
        }
        ServiceArtifact::Component(_) => {
            options
                .network
                .component(Wasi02Ctx::builder(), false)?
                .build()
                .map_err(|e| CliError::input(e.to_string()))?;
        }
    }
    let automatic_data = !options.mounts.iter().any(|(guest, _)| guest == "/data");
    if automatic_data {
        // Compose snapshots build outputs by digest. Keep /data keyed by
        // the original module path, so recompilation preserves its contents.
        let path = if crate::deployment::is_child() {
            std::env::var_os(crate::deployment::BUILD_SOURCE).map(std::path::PathBuf::from)
        } else {
            None
        }
        .unwrap_or_else(|| options.module.clone());
        // A published reference identifies its own default data volume, even
        // if a file with the same spelling is present in the working directory.
        let identity = if path.to_str().is_some_and(crate::modules::is_reference) {
            path
        } else {
            fs::canonicalize(&path).unwrap_or(path)
        };
        options
            .mounts
            .push(crate::volumes::default_mount(&identity.to_string_lossy())?);
    }
    let listeners = Listeners::bind(&options.listen)?;
    let _volume_leases = crate::volumes::create(&options.mounts, automatic_data)?;
    if let ServiceArtifact::Reactor(module) | ServiceArtifact::AsyncReactor(module) = &artifact {
        reactor::check_imports(&engine, module, &options)?;
    }
    if let ServiceArtifact::AsyncReactor(module) = &artifact {
        async_http::serve(&engine, module, options, detached, listeners)?;
        return Ok(json!({"ok":true,"command":"run"}).to_string());
    }
    let wrap = |socket| {
        Server::from_listener(socket, None)
            .map(Arc::new)
            .map_err(|err| CliError::input(err.to_string()))
    };
    let server = wrap(listeners.public)?;
    let private = listeners.private.map(wrap).transpose()?;
    let public = server.server_addr().to_ip().expect("TCP listener");
    let internal = private
        .as_ref()
        .map_or(public, |s| s.server_addr().to_ip().expect("TCP listener"));
    let shutdown = Some(server_shutdown(&server, private.as_ref()));
    let _instance = announce(&options, detached, public, internal, shutdown)?;
    dispatch::serve_requests(&engine, &artifact, &options, &server, private);
    // Close the listener before the instance lease is released.
    drop(server);
    Ok(json!({"ok":true,"command":"run"}).to_string())
}

struct Listeners {
    public: TcpListener,
    private: Option<TcpListener>,
}

impl Listeners {
    fn bind(address: &str) -> Result<Self, CliError> {
        let bind = |address| {
            TcpListener::bind(address)
                .map_err(|error| CliError::input(format!("cannot listen on {address}: {error}")))
        };
        let public = bind(address)?;
        let ip = public
            .local_addr()
            .map_err(|e| CliError::input(e.to_string()))?
            .ip();
        // A LAN-specific binding cannot be reached over loopback. Both
        // listeners deliver to the same service and the same worker queue.
        let private = if crate::deployment::is_child() && !ip.is_loopback() && !ip.is_unspecified()
        {
            Some(bind("127.0.0.1:0")?)
        } else {
            None
        };
        Ok(Self { public, private })
    }
}

fn announce(
    options: &ServeOptions,
    detached: bool,
    public: std::net::SocketAddr,
    internal: std::net::SocketAddr,
    shutdown: crate::instances::Shutdown,
) -> Result<Option<fs::File>, CliError> {
    crate::deployment::network::register(internal, public)?;
    let ports = Some(format!("{public}->{}/tcp", options.guest_port));
    let instance = if detached {
        let (lease, id) = crate::instances::register(&options.module, ports, shutdown.clone())?;
        crate::launch::detached_ready(&id)?;
        Some((lease, id))
    } else {
        crate::instances::track(&options.module, ports, shutdown.clone())
    };
    crate::deployment::processes::service_ready(shutdown).map_err(CliError::input)?;
    let label = instance
        .as_ref()
        .map_or_else(String::new, |(_, id)| format!(" (instance {id})"));
    eprintln!(
        "Wasmd serving {} on http://{} with WASI data {}{label}",
        options.module.display(),
        public,
        options
            .mounts
            .iter()
            .find(|(guest, _)| guest == "/data")
            .expect("data mount")
            .1
            .display()
    );
    Ok(instance.map(|(lease, _)| lease))
}

fn respond_request(
    engine: &Engine,
    artifact: &ServiceArtifact,
    options: &ServeOptions,
    worker: &mut reactor::Worker,
    mut request: tiny_http::Request,
) {
    let started = Instant::now();
    let response = handle_request(engine, artifact, options, worker, &mut request)
        .unwrap_or_else(|error| request_error(&error));
    let status = response.status;
    let mut outgoing =
        Response::from_data(response.body).with_status_code(StatusCode(response.status));
    for (name, value) in response.headers {
        if let Ok(header) = Header::from_bytes(name.as_bytes(), value) {
            outgoing.add_header(header);
        }
    }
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
                "status":status, "elapsed_us":started.elapsed().as_micros(), "reactor":worker.metrics(),
                "pool":{"in_use":pool.in_use,"reserved_bytes":pool.reserved_bytes,"peak_in_use":pool.peak_in_use,
                    "peak_reserved_bytes":pool.peak_reserved_bytes,"admitted":pool.admitted,"rejected":pool.rejected,
                    "failed":pool.failed,"idle_memory_bytes":pool.idle_memory_bytes,"reuse_hits":pool.reuse_hits,"reuse_misses":pool.reuse_misses},
                "snapshots":{"hits":snapshots.hits,"captures":snapshots.captures,"fallbacks":snapshots.fallbacks,"entries":snapshots.entries,"bytes":snapshots.bytes}})
        );
    }
    let _ = request.respond(outgoing);
}

struct GuestResponseData {
    status: u16,
    headers: Vec<(String, Vec<u8>)>,
    body: Vec<u8>,
}

fn request_error(error: &CliError) -> GuestResponseData {
    request_error_with_context(error, None)
}

fn request_error_with_context(
    error: &CliError,
    execution: Option<serde_json::Value>,
) -> GuestResponseData {
    let (status, message) = match error.code {
        "WASMD_SERVE_CAPACITY" => (503, "service capacity exhausted"),
        "WASMD_SERVE_LINK" => (500, "guest initialization failed"),
        "WASMD_SERVE_TRAP"
            if error
                .message
                .ends_with("wasi:http handler returned HTTP-request-denied") =>
        {
            (500, "HTTP-request-denied")
        }
        "WASMD_SERVE_TRAP" => (500, "guest failed to handle the request"),
        _ => (500, "service could not complete the request"),
    };
    let mut event = json!({"event":"wasmd.serve.error", "code":error.code,
        "message":error.message, "guest_stderr":error.stderr});
    if let Some(execution) = execution {
        event["execution"] = execution;
    }
    eprintln!("{event}");
    GuestResponseData {
        status,
        headers: vec![("content-type".to_owned(), b"application/json".to_vec())],
        body: json!({"error":{"code":error.code,"message":message}})
            .to_string()
            .into_bytes(),
    }
}

fn guest_error(error: &impl std::fmt::Display, stderr: &[u8]) -> CliError {
    const MAX_LOG_BYTES: usize = 4096;
    let mut result = CliError::new("WASMD_SERVE_TRAP", "serve", error.to_string(), EXIT_TRAP);
    if !stderr.is_empty() {
        let mut message =
            String::from_utf8_lossy(&stderr[..stderr.len().min(MAX_LOG_BYTES)]).into_owned();
        if stderr.len() > MAX_LOG_BYTES {
            message.push_str(" [truncated]");
        }
        result.stderr = Some(message);
    }
    result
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

    let context = options.component_context(false)?;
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
    let timer = RequestTimer::start(&store, options.timeout_ms)?;
    let run = |store: &mut Store| {
        let instance = engine
            .instantiate_component(component, &linker, store)
            .map_err(|error| link_error(store, &error))?;
        Ok::<_, CliError>(if wasi_03 {
            handle_incoming_03(&instance, store, &context, incoming)
        } else {
            handle_incoming(&instance, store, &context, incoming)
        })
    };
    let invocation = if options.network.asynchronous {
        store.with_async_support(run)?
    } else {
        run(&mut store)?
    };
    drop(timer);
    let response = invocation
        .map_err(|error| guest_error(&error, &context.stderr_bytes().unwrap_or_default()))?;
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
    worker: &mut reactor::Worker,
    request: &mut tiny_http::Request,
) -> Result<GuestResponseData, CliError> {
    if let ServiceArtifact::Component(component) = artifact {
        return handle_component_request(engine, component, options, request);
    }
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
        body_file: matches!(artifact, ServiceArtifact::Core(_)).then_some("/exchange/request.body"),
    };
    let head = serde_json::to_vec(&envelope)
        .map_err(|error| CliError::input(format!("cannot encode request: {error}")))?;
    if let ServiceArtifact::Reactor(module) = artifact {
        return worker.handle(engine, module, options, head, body);
    }
    let ServiceArtifact::Core(module) = artifact else {
        unreachable!()
    };
    let exchange = tempfile::Builder::new()
        .prefix("wasmd-service-")
        .tempdir()
        .map_err(|error| CliError::input(format!("cannot create request exchange: {error}")))?;
    fs::write(exchange.path().join("request.body"), &body)
        .map_err(|error| CliError::input(format!("cannot stage request body: {error}")))?;
    fs::write(exchange.path().join("request.json"), head)
        .map_err(|error| CliError::input(format!("cannot stage request: {error}")))?;
    handle_request_in_exchange(engine, module, options, exchange.path())
}

fn handle_request_in_exchange(
    engine: &Engine,
    module: &wasmd::Module,
    options: &ServeOptions,
    exchange: &Path,
) -> Result<GuestResponseData, CliError> {
    let context = options.core_context(Some(exchange))?;
    let mut linker = Linker::new();
    let asynchronous = options.network.is_async(module);
    if asynchronous {
        wasmd::add_wasi_to_linker_async(&mut linker, &context);
    } else {
        add_wasi_to_linker(&mut linker, &context);
    }
    let mut store = options.new_store(engine);
    store.set_fuel(options.fuel);
    let timer = RequestTimer::start(&store, options.timeout_ms)?;
    let run = |store: &mut Store| {
        let instance = engine
            .instantiate(module, &linker, store)
            .map_err(|error| link_error(store, &error))?;
        Ok::<_, CliError>(instance.invoke(store, "_start", &[]))
    };
    let invocation = if asynchronous {
        store.with_async_support(run)?
    } else {
        run(&mut store)?
    };
    drop(timer);
    match invocation {
        Ok(_) | Err(Trap::ProcessExit(0)) => {}
        Err(error) => return Err(guest_error(&error, &context.stderr())),
    }
    let envelope = fs::File::open(exchange.join("response.json"))
        .map_err(|error| CliError::input(format!("guest produced no response: {error}")))?;
    let response: GuestResponse = serde_json::from_reader(BufReader::new(envelope))
        .map_err(|error| CliError::input(format!("guest response is invalid: {error}")))?;
    let body = if let Some(file) = response.body_file {
        let file = Path::new(&file);
        if file.components().count() != 1
            || !matches!(file.components().next(), Some(Component::Normal(_)))
        {
            return Err(CliError::input("guest response body path is invalid"));
        }
        let mut bytes = Vec::new();
        fs::File::open(exchange.join(file))
            .and_then(|body| {
                body.take(options.max_body_bytes.saturating_add(1))
                    .read_to_end(&mut bytes)
            })
            .map_err(|error| {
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

pub(crate) fn is_service_option(flag: &str) -> bool {
    matches!(
        flag,
        "--workers"
            | "--queue-capacity"
            | "--max-body-bytes"
            | "--max-header-bytes"
            | "--lifecycle"
            | "--lifecycle-metrics"
            | "--pool-max-instances"
            | "--pool-max-bytes"
            | "--pool-idle-memory-bytes"
            | "--snapshot-max-bytes"
            | "--snapshot-max-entries"
            | "--allow-http"
    )
}

fn parse_options(run: crate::launch::Options) -> Result<ServeOptions, CliError> {
    if run.fuel == Some(0) {
        return Err(CliError::usage("--fuel must be a positive integer"));
    }
    let (listen, guest_port) = run.publish.unwrap_or_else(|| {
        if crate::deployment::is_child() {
            ("127.0.0.1:0".to_owned(), 8080)
        } else {
            ("0.0.0.0:8080".to_owned(), 8080)
        }
    });
    let mut options = ServeOptions {
        network: run.network,
        module: run.module,
        listen,
        guest_port,
        mounts: run.mounts,
        environment: run.environment,
        arguments: run.arguments,
        max_body_bytes: 512 * 1024 * 1024,
        max_header_bytes: 64 * 1024,
        fuel: run.fuel.unwrap_or(100_000_000),
        timeout_ms: run.timeout_ms.unwrap_or(30_000),
        allowed_http_authorities: Vec::new(),
        lifecycle: Lifecycle::Fresh,
        allocator: None,
        workers: None,
        queue_capacity: None,
        lifecycle_metrics: false,
    };
    apply_http_options(&mut options, &run.extra)?;
    Ok(options)
}

fn apply_http_options(
    options: &mut ServeOptions,
    flags: &[std::ffi::OsString],
) -> Result<(), CliError> {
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
    for pair in flags.chunks(2) {
        let option = pair[0].to_string_lossy();
        let value = pair
            .get(1)
            .ok_or_else(|| CliError::usage(format!("unsupported HTTP option {option:?}")))?
            .to_string_lossy();
        match option.as_ref() {
            "--lifecycle" => options.lifecycle = Lifecycle::parse(&value)?,
            "--workers" => options.workers = Some(parse_workers(&value)?),
            "--queue-capacity" => options.queue_capacity = Some(parse_queue_capacity(&value)?),
            "--lifecycle-metrics" => {
                options.lifecycle_metrics = match value.as_ref() {
                    "on" => true,
                    "off" => false,
                    _ => return Err(CliError::usage("--lifecycle-metrics requires on or off")),
                };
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
            "--max-body-bytes" => {
                options.max_body_bytes = parse_positive(&option, &value)?;
            }
            "--max-header-bytes" => {
                options.max_header_bytes = parse_positive(&option, &value)?;
            }
            "--allow-http" => options.allowed_http_authorities.push(value.into_owned()),
            _ => {
                return Err(CliError::usage(format!(
                    "unknown run service option {option:?}"
                )));
            }
        }
    }
    if pool_option && !options.lifecycle.uses_allocator() {
        return Err(CliError::usage(
            "pool budgets require --lifecycle pool or snapshot",
        ));
    }
    if snapshot_option && options.lifecycle != Lifecycle::Snapshot {
        return Err(CliError::usage(
            "snapshot budgets require --lifecycle snapshot",
        ));
    }
    if options.lifecycle.uses_allocator() {
        options.allocator = Some(
            InstanceAllocator::new(
                pool,
                reuse,
                (options.lifecycle == Lifecycle::Snapshot).then_some(snapshots),
            )
            .map_err(|error| CliError::usage(error.to_string()))?,
        );
    }
    Ok(())
}

pub(crate) fn parse_publish(value: &str) -> Result<(String, u16), CliError> {
    let value = value.strip_suffix("/tcp").unwrap_or(value);
    let (host, guest) = value
        .rsplit_once(':')
        .ok_or_else(|| CliError::usage("--publish requires [HOST_IP:]HOST_PORT:GUEST_PORT"))?;
    let guest = guest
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
    Ok((std::net::SocketAddr::new(address, port).to_string(), guest))
}

fn parse_bytes(name: &str, value: &str) -> Result<u64, CliError> {
    value
        .parse()
        .map_err(|_| CliError::usage(format!("{name} must be a nonnegative byte count")))
}

pub(crate) fn parse_workers(value: &str) -> Result<usize, CliError> {
    parse_count("--workers", value, 256)
}

pub(crate) fn parse_queue_capacity(value: &str) -> Result<usize, CliError> {
    parse_count("--queue-capacity", value, 65_536)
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
    fn published_core_checks_the_entrypoint_before_opening_a_listener() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("core.wat");
        let engine = wasmd::Engine::default();
        for source in [
            "(module (func (export \"add\")))",
            "(module (memory (export \"_start\") 1))",
            "(module (func (export \"_start\") (param i32)))",
        ] {
            std::fs::write(&path, source).unwrap();
            let error = super::published_artifact(&engine, &path).err().unwrap();
            assert_eq!(error.code, "WASMD_CLI_USAGE");
            assert!(error.message.contains("_start"));
        }
        std::fs::write(&path, r#"(module (import "wasi_snapshot_preview1" "sched_yield" (func $run (result i32))) (export "_start" (func $run)))"#).unwrap();
        assert!(super::published_artifact(&engine, &path).is_ok());
        for (source, name) in [
            (
                r#"(module (func (export "wasmd_http_handle") (param i32)))"#,
                "wasmd_http_handle",
            ),
            (
                r#"(module (func (export "wasmd_http_handle")) (func (export "_initialize") (result i32) i32.const 1))"#,
                "_initialize",
            ),
            (
                r#"(module (func (export "wasmd_http_poll") (param i64 i32) (result i32) i32.const 0))"#,
                "wasmd_http_poll",
            ),
            (
                r#"(module (func (export "wasmd_http_poll") (param i32 i32) (result i32) i32.const 0) (func (export "_initialize") (param i32)))"#,
                "_initialize",
            ),
        ] {
            std::fs::write(&path, source).unwrap();
            let error = super::published_artifact(&engine, &path).err().unwrap();
            assert!(error.message.contains(name));
        }
    }

    #[test]
    fn publish_defaults_and_host_mapping() {
        assert_eq!(
            super::parse_publish("9090:8080").unwrap(),
            ("0.0.0.0:9090".into(), 8080)
        );
        assert_eq!(
            super::parse_publish("127.0.0.1:9090:8080/tcp").unwrap().0,
            "127.0.0.1:9090"
        );
        assert_eq!(
            super::parse_publish("[::1]:9090:8080").unwrap().0,
            "[::1]:9090"
        );
        let options = parse_options(&[OsString::from("http.wasm")]).unwrap();
        assert_eq!(options.listen, "0.0.0.0:8080");
        assert!(options.mounts.is_empty());
    }
    use super::ingress_limit_response;
    use std::ffi::OsString;

    fn parse_options(args: &[OsString]) -> Result<super::ServeOptions, crate::CliError> {
        super::parse_options(crate::launch::Options::parse(args)?)
    }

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
    fn serve_options_collect_explicit_http_authorities_and_guest_arguments() {
        let arguments = [
            OsString::from("service.wasm"),
            OsString::from("--allow-http"),
            OsString::from("api.example.com:443"),
            OsString::from("--allow-http"),
            OsString::from("127.0.0.1:8081"),
            OsString::from("--"),
            OsString::from("--allow-http"),
            OsString::from("--json"),
        ];
        let options = parse_options(&arguments).unwrap();
        assert_eq!(
            options.allowed_http_authorities,
            ["api.example.com:443", "127.0.0.1:8081"]
        );
        assert_eq!(options.arguments, ["--allow-http", "--json"]);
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
