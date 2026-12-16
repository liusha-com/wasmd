//! A single run interface for command guests and HTTP services.
use crate::{CliError, parse_positive_u32, parse_positive_u64, parse_positive_usize};
use std::{
    ffi::{OsStr, OsString},
    io::{self, BufRead, Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};
use wasmd::RuntimeConfig;

const HELP: &str = "\
Usage: wasmd run [OPTIONS] MODULE [OPTIONS] [-- PROGRAM_ARGS...]

Run a command to completion or serve a WASI HTTP or Wasmd SDK component automatically.
MODULE can be a local file or a NAME:VERSION published with 'wasmd module publish'.

  -d, --detach                   Run an HTTP service in the background and print its ID
  -p, --publish [IP:]HOST:GUEST  Publish HTTP (default 0.0.0.0:8080) or select Core HTTP
  -v, --volume SOURCE:/path      Mount a named volume or host directory
  -e, --env KEY=VALUE            Set a guest environment variable
      --inherit-env [GUEST=]HOST Pass one host environment variable
      --allow-http AUTHORITY     Allow outgoing HTTP from a service (repeatable)
      --allow-tcp HOST:PORT      Allow DNS and outbound TCP to this endpoint (repeatable)
      --allow-dns NAME           Allow address, TXT and MongoDB SRV lookups (SDK or Core)
      --allow-tls HOST:PORT      Allow DNS and verified TLS (SDK or Core, repeatable)
      --tls-ca PATH              Use this PEM CA bundle instead of system roots
      --async                    Enable async execution (automatic for Wasmd network imports)
      --invoke NAME              Run a specific export instead of auto-detection
      --arg TYPE:VALUE           Pass a typed argument to an export
      --cpus COUNT               Process CPU quota in cores, e.g. 1.5 (default: unlimited)
  -m, --memory SIZE              Process memory limit, e.g. 512m (default: unlimited)
      --fuel N                   Instruction budget per command or HTTP request
      --timeout-ms N             Execution deadline per command or HTTP request
      --max-memory-pages N       Maximum pages per linear memory
      --json                     Use machine-readable output
  -h, --help                     Show this help
      --help-all                 Include advanced options";

const ADVANCED: &str = "\
Runtime limits:
  --max-table-elements N     Per-table element limit
  --max-call-depth N         Wasm call depth limit
  --max-value-stack N        Operand stack value limit
  --max-gc-objects N         Live GC object limit

Command execution:
  --wasi                     Enable WASI Preview 1 explicitly for Core modules
  --wasi-02                  Link stable WASI 0.2 component imports
  --wasi-03                  Link stable WASI 0.3.0 through 0.3.3 host imports
  --dir GUEST=HOST           Preopen one host directory
  --deterministic SEED:CLOCK Deterministic random and clock sources
  --wasi-arg VALUE           Pass a guest argument (also supported by HTTP)

Command diagnostics:
  --backtrace                Core failure trace (numeric coordinates by default)
  --metrics PATH             Write a new bounded run snapshot JSON (never overwrite)
  --metrics-events N         Lifetime event budget, 0..10000000 (default: 100000)
  --debug-names              Opt in to untrusted function/source labels
  --backtrace-frames N       Retained inner frames, 0..1024 (default: 128)
  --diagnostic-bytes N       Diagnostic JSON bytes, 512..1048576 (default: 65536)
  --coredump PATH            Create a redacted partial Wasm dump (never overwrite)
  --coredump-bytes N         Dump byte ceiling, 0..16777216 (default: 65536)

HTTP tuning:
  --max-body-bytes N         Maximum HTTP request/response body
  --max-header-bytes N       Maximum aggregate HTTP header bytes
  --workers N                HTTP workers 1..256 (async reactor: 1, others: on demand)
  --queue-capacity N         Cap queued requests at 1..65536 (default: unlimited, full: 503)
  --lifecycle MODE           fresh (default), pool, snapshot, or persistent
                             wasmd_http_poll uses persistent mode automatically
  --pool-max-instances N     Live Core reservations, including Component internals (128)
  --pool-max-bytes N         Aggregate defined memory/table growth capacity (1 GiB)
  --pool-idle-memory-bytes N Scrubbed idle linear-memory capacity (64 MiB)
  --snapshot-max-bytes N     Aggregate logical image payload (64 MiB)
  --snapshot-max-entries N   Cached module identities, including fallbacks (128)
  --lifecycle-metrics on|off Per-completed-request JSON counters to stderr (off)

HTTP services get a persistent /data volume by default. The HTTP deadline covers
guest initialization and execution, excluding host HTTP I/O.";

pub(crate) fn is_flag(option: &str) -> bool {
    matches!(
        option,
        "-h" | "--help"
            | "--help-all"
            | "--async"
            | "--wasi"
            | "--wasi-02"
            | "--wasi-03"
            | "--backtrace"
            | "--debug-names"
    )
}

#[derive(Default)]
pub(crate) struct NetworkOptions {
    tcp: Vec<String>,
    dns: Vec<String>,
    tls: Vec<String>,
    ca: Option<PathBuf>,
    pub(crate) asynchronous: bool,
}

impl NetworkOptions {
    pub(crate) fn is_async(&self, module: &wasmd::Module) -> bool {
        self.asynchronous
            || module
                .core()
                .imports
                .iter()
                .any(|i| i.module == wasmd::NETWORK_MODULE)
    }

    pub(crate) fn core(&self, mut builder: wasmd::WasiCtxBuilder) -> wasmd::WasiCtxBuilder {
        for name in &self.dns {
            builder = builder.allow_dns(name);
        }
        for endpoint in &self.tcp {
            builder = builder.allow_tcp(endpoint);
        }
        for endpoint in &self.tls {
            builder = builder.allow_tls(endpoint);
        }
        if let Some(path) = &self.ca {
            builder = builder.tls_ca_file(path);
        }
        builder
    }

    pub(crate) fn component(
        &self,
        mut builder: wasmd_wasi_02::Wasi02CtxBuilder,
        sdk_network: bool,
    ) -> Result<wasmd_wasi_02::Wasi02CtxBuilder, CliError> {
        if !sdk_network && (!self.tls.is_empty() || !self.dns.is_empty()) {
            return Err(CliError::usage(
                "--allow-tls and --allow-dns require Wasmd SDK network imports or a Core wasmd_net_v1 guest",
            ));
        }
        for endpoint in &self.tcp {
            builder = builder.allow_tcp_to(endpoint);
        }
        Ok(builder)
    }
}

#[derive(Default)]
pub(crate) struct Options {
    pub(crate) network: NetworkOptions,
    pub(crate) module: PathBuf,
    pub(crate) detach: bool,
    pub(crate) arguments: Vec<String>,
    pub(crate) environment: Vec<(String, String)>,
    pub(crate) mounts: Vec<(String, PathBuf)>,
    pub(crate) fuel: Option<u64>,
    pub(crate) timeout_ms: Option<u64>,
    pub(crate) invoke: Option<String>,
    pub(crate) publish: Option<(String, u16)>,
    // Only mode-specific flags reach the command and server parsers.
    pub(crate) extra: Vec<OsString>,
    limits: crate::limits::Limits,
    runtime: RuntimeConfig,
    call_depth: Option<u32>,
    help: Option<String>,
}

impl Options {
    pub(crate) fn parse(args: &[OsString]) -> Result<Self, CliError> {
        let mut options = Self::default();
        let mut module = None;
        let mut args = args.iter();
        while let Some(arg) = args.next() {
            let option = arg.to_string_lossy();
            if option == "--" || !option.starts_with('-') {
                if option != "--" {
                    if module.is_none() {
                        module = Some(PathBuf::from(arg));
                        continue;
                    }
                    options.arguments.push(option.into_owned());
                }
                options
                    .arguments
                    .extend(args.map(|s| s.to_string_lossy().into_owned()));
                break;
            }
            match option.as_ref() {
                "-d" | "--detach" => options.detach = true,
                "--async" => options.network.asynchronous = true,
                "-h" | "--help" | "--help-all" => {
                    options.help = Some(if option == "--help-all" {
                        format!("{HELP}\n\n{ADVANCED}")
                    } else {
                        HELP.to_owned()
                    });
                    return Ok(options);
                }
                "--listen" | "--data" => {
                    return Err(CliError::usage(
                        "use -p HOST_PORT:GUEST_PORT and -v NAME:/data instead of --listen/--data",
                    ));
                }
                flag if is_flag(flag) => options.extra.push(arg.clone()),
                flag => {
                    let value = args
                        .next()
                        .ok_or_else(|| CliError::usage(format!("missing value for {flag}")))?;
                    options.pair(flag, value)?;
                }
            }
        }
        options.module = module.ok_or_else(|| CliError::usage(HELP))?;
        if options.network.ca.is_some() && options.network.tls.is_empty() {
            return Err(CliError::usage("--tls-ca requires --allow-tls"));
        }
        if options.invoke.is_some() && options.publish.is_some() {
            return Err(CliError::usage(
                "--invoke cannot be combined with --publish",
            ));
        }
        Ok(options)
    }

    fn pair(&mut self, flag: &str, raw: &OsStr) -> Result<(), CliError> {
        let value = raw.to_string_lossy();
        match flag {
            "-p" | "--publish" => {
                if self.publish.is_some() {
                    return Err(CliError::usage(
                        "an HTTP component supports one published port",
                    ));
                }
                self.publish = Some(crate::server::parse_publish(&value)?);
            }
            "-v" | "--volume" => self.mounts.push(crate::volumes::parse(&value)?),
            "--allow-tcp" => self.network.tcp.push(value.into_owned()),
            "--allow-dns" => self.network.dns.push(value.into_owned()),
            "--allow-tls" => self.network.tls.push(value.into_owned()),
            "--tls-ca" => self.network.ca = Some(PathBuf::from(raw)),
            "-e" | "--env" | "--inherit-env" => self
                .environment
                .push(crate::environment_entry(flag, &value)?),
            "--invoke" => self.invoke = Some(value.into_owned()),
            "--wasi-arg" => self.arguments.push(value.into_owned()),
            "--cpus" => self.limits.cpu_millis = Some(crate::limits::parse_cpus(&value)?),
            "-m" | "--memory" | "--mem-limit" => {
                self.limits.memory_bytes = Some(crate::limits::parse_memory(&value)?);
            }
            "--fuel" => {
                self.fuel = Some(
                    value
                        .parse()
                        .map_err(|_| CliError::usage("fuel must be an unsigned integer"))?,
                );
            }
            "--timeout-ms" => self.timeout_ms = Some(parse_positive_u64("timeout-ms", &value)?),
            "--max-memory-pages" => {
                self.runtime.max_memory_pages = parse_positive_u32("max-memory-pages", &value)?;
            }
            "--max-call-depth" => {
                self.call_depth = Some(parse_positive_u32("max-call-depth", &value)?);
            }
            "--max-table-elements" => {
                self.runtime.max_table_elements = parse_positive_u32("max-table-elements", &value)?;
            }
            "--max-value-stack" => {
                self.runtime.max_value_stack = parse_positive_usize("max-value-stack", &value)?;
            }
            "--max-gc-objects" => {
                self.runtime.max_gc_objects = parse_positive_usize("max-gc-objects", &value)?;
            }
            _ => self.extra.extend([OsString::from(flag), raw.to_owned()]),
        }
        Ok(())
    }

    // Preserve the different defaults for a one-shot command and a long-lived service.
    pub(crate) fn runtime(&self, http: bool) -> RuntimeConfig {
        let mut config = self.runtime;
        config.max_call_depth =
            self.call_depth
                .unwrap_or(if http { 4096 } else { config.max_call_depth });
        config
    }
}

pub(crate) fn run(arguments: &[OsString], child: bool) -> Result<String, CliError> {
    let options = Options::parse(arguments)?;
    if let Some(help) = options.help {
        return Ok(help);
    }
    if child && !options.detach {
        return Err(CliError::usage("missing --detach"));
    }
    if options.detach && !child {
        return detach(arguments, None, |id| {
            crate::autostart::remember_run(&options.module, arguments, id)
        });
    }
    // Apply the quota in the guest process, never in a launcher or supervisor.
    options.limits.apply()?;
    let detected = detect_http(&options);
    if options.publish.is_some() || detected.is_some() {
        crate::server::run_service(options, detected)
    } else if options.detach {
        Err(CliError::usage("--detach requires an HTTP service"))
    } else if crate::deployment::is_child()
        && std::env::var_os(crate::deployment::RESTORING).is_some()
    {
        Err(CliError::input(
            "expected an HTTP service during boot restore",
        ))
    } else {
        crate::run_command(options)
    }
}

fn startup_error(error: &io::Error) -> CliError {
    CliError::input(format!("cannot start background service: {error}"))
}

pub(crate) fn detach(
    arguments: &[OsString],
    directory: Option<&Path>,
    ready: impl FnOnce(&str) -> Result<(), CliError>,
) -> Result<String, CliError> {
    let mut command = Command::new(std::env::current_exe().map_err(|e| startup_error(&e))?);
    if let Some(directory) = directory {
        command.current_dir(directory).env(
            "WASMD_CONFIG",
            std::path::absolute(crate::config_dir()?).map_err(|e| startup_error(&e))?,
        );
    }
    command.args(["--json", "__serve"]).args(arguments);
    let (id, pid) = start_child(command, ready)?;
    Ok(
        serde_json::json!({"ok":true,"command":"run","detached":true,"id":id,"pid":pid})
            .to_string(),
    )
}

// Both the node API and standalone HTTP guests bind before registration.
// Closing the acknowledgement pipe aborts a launch if registration fails.
pub(crate) fn start_child(
    mut command: Command,
    ready: impl FnOnce(&str) -> Result<(), CliError>,
) -> Result<(String, u32), CliError> {
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = crate::deployment::processes::spawn_detached(&mut command)
        .map_err(|e| startup_error(&e))?;
    let mut line = String::new();
    let mut reader = io::BufReader::new(child.stdout.take().expect("piped stdout"));
    reader.read_line(&mut line).map_err(|e| startup_error(&e))?;
    let reply: serde_json::Value = serde_json::from_str(&line)
        .map_err(|_| CliError::input("background service startup interrupted"))?;
    if let Some(message) = reply["error"].as_str() {
        let _ = child.wait();
        return Err(if reply["kind"] == "usage" {
            CliError::usage(message)
        } else {
            CliError::input(message)
        });
    }
    let id = reply["id"]
        .as_str()
        .ok_or_else(|| CliError::input("missing instance ID"))?;
    // The child exits on EOF if we cannot commit its startup record.
    ready(id)?;
    child
        .stdin
        .take()
        .expect("piped stdin")
        .write_all(&[1])
        .map_err(|e| startup_error(&e))?;
    Ok((id.to_owned(), child.id()))
}

// Abort startup if the launcher disappeared before receiving the instance ID.
pub(crate) fn detached_ready(id: &str) -> Result<(), CliError> {
    writeln!(io::stdout(), "{}", serde_json::json!({"id":id})).map_err(|e| startup_error(&e))?;
    let mut ack = [0];
    io::stdin()
        .read_exact(&mut ack)
        .map_err(|e| startup_error(&e))?;
    if ack != [1] {
        return Err(CliError::input("background service startup cancelled"));
    }
    Ok(())
}

// Explicit publication also supports the Core Preview 1 exchange-directory
// protocol. Only a component handler can select HTTP without a port mapping.
fn detect_http(options: &Options) -> Option<(wasmd::Engine, wasmd::Component)> {
    if options.publish.is_some() || options.invoke.is_some() {
        return None;
    }
    // Keep the normal command diagnostics if decoding or compilation fails.
    let bytes = crate::encode_path(&options.module).ok()?;
    if !wasmd::is_component_binary(&bytes) {
        return None;
    }
    let engine = crate::server::service_engine(options.runtime(true));
    let component = engine.compile_component(&bytes).ok()?;
    (has_http_handler(&component) || crate::sdk::handler(&component).is_some())
        .then_some((engine, component))
}

pub(crate) fn has_http_handler(component: &wasmd::Component) -> bool {
    component.exports().iter().any(|export| {
        export.kind == wasmd::ComponentExternalKind::Instance
            && wasmd_wasi_02::WASI_HTTP_INCOMING_HANDLER_EXPORTS
                .contains(&export.name.name.as_str())
    }) || wasmd_wasi_03::handler_export_name(component).is_some()
}

#[cfg(test)]
mod tests {
    use super::{Options, detect_http};
    use std::ffi::OsString;

    #[test]
    fn process_quotas_are_optional_and_independent_of_guest_memory() {
        let options = Options::parse(&[OsString::from("web.wasm")]).unwrap();
        assert_eq!(options.limits.cpu_millis, None);
        assert_eq!(options.limits.memory_bytes, None);
        assert_eq!(
            options.runtime(true).max_memory_pages,
            wasmd::RuntimeConfig::default().max_memory_pages
        );
        let args = [
            "web.wasm",
            "--cpus",
            "0.75",
            "--memory",
            "1g",
            "--max-memory-pages",
            "42",
        ]
        .map(OsString::from);
        let options = Options::parse(&args).unwrap();
        assert_eq!(options.limits.cpu_millis, Some(750));
        assert_eq!(options.limits.memory_bytes, Some(1 << 30));
        assert_eq!(options.runtime(true).max_memory_pages, 42);
    }

    #[test]
    fn detects_http_components_without_publish_flag() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples");
        let options = |name: &str| Options::parse(&[root.join(name).into_os_string()]).unwrap();
        let mut service = options("component/wasi02-http-no-response.wat");
        assert!(detect_http(&service).is_some());
        assert!(detect_http(&options("server.wasm")).is_some());
        service.invoke = Some("run".into());
        assert!(detect_http(&service).is_none());
        assert!(detect_http(&options("add.wat")).is_none());
        assert!(detect_http(&options("component/wasi031-command.wat")).is_none());
    }

    #[test]
    fn invocation_and_publication_are_mutually_exclusive() {
        let args = ["--invoke", "main", "test.wasm", "-p", "8080:8080"].map(OsString::from);
        assert!(Options::parse(&args).is_err_and(|e| e.message.contains("--invoke")));
    }
}
