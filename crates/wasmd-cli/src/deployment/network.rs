//! Per-project HTTP service discovery. Each listener publishes its actual bound
//! address before it reports readiness, including ephemeral ports assigned by the OS.
use super::{
    DIRECTORY,
    manifest::{Service, unique_map, valid_name},
};
use crate::CliError;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    env, fs,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    path::{Path, PathBuf},
    process::Command,
};
use wasmd_wasi_02::Wasi02CtxBuilder;

#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Network {
    #[serde(default)]
    pub internal: bool,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Attachment {
    #[serde(default)]
    pub aliases: Vec<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(untagged)]
pub(super) enum Membership {
    List(Vec<String>),
    Map(#[serde(deserialize_with = "unique_map")] BTreeMap<String, Option<Attachment>>),
}

impl Membership {
    fn entries(&self) -> Vec<(&str, &[String])> {
        match self {
            Self::List(names) => names.iter().map(|n| (n.as_str(), &[][..])).collect(),
            Self::Map(entries) => entries
                .iter()
                .map(|(name, settings)| {
                    (
                        name.as_str(),
                        settings.as_ref().map_or(&[][..], |s| s.aliases.as_slice()),
                    )
                })
                .collect(),
        }
    }
}

type Routes = BTreeMap<String, String>;
type Networks = BTreeMap<String, Option<Network>>;

fn port_number(value: &str) -> Result<u16, CliError> {
    value
        .strip_suffix("/tcp")
        .unwrap_or(value)
        .parse::<u16>()
        .ok()
        .filter(|port| *port != 0)
        .ok_or_else(|| CliError::usage("expected a TCP port in 1..65535"))
}

pub(super) fn guest_port(service: &Service) -> Result<u16, CliError> {
    if service.ports.len() > 1 || service.expose.len() > 1 {
        return Err(CliError::usage(
            "each Wasm HTTP handler supports one guest port and one host binding",
        ));
    }
    let exposed = service.expose.first().map(|s| port_number(s)).transpose()?;
    let Some(publish) = service.ports.first() else {
        return Ok(exposed.unwrap_or(8080));
    };
    let (_, guest) = crate::server::parse_publish(publish)?;
    if exposed.is_some_and(|port| port != guest) {
        return Err(CliError::usage(
            "expose and ports must refer to the same guest port",
        ));
    }
    Ok(guest)
}

fn validate_service(service: &Service, definitions: &Networks) -> Result<(), CliError> {
    let socket_grants = !service.allow_tcp.is_empty()
        || !service.allow_tls.is_empty()
        || !service.allow_dns.is_empty();
    let outbound = socket_grants || !service.allow_http.is_empty();
    if let Some(mode) = &service.network_mode {
        if mode != "none"
            || service.networks.is_some()
            || !service.ports.is_empty()
            || !service.expose.is_empty()
            || outbound
        {
            return Err(CliError::usage(
                "network_mode: none requires a command without networks, ports, expose or outbound grants",
            ));
        }
        return Ok(());
    }
    let memberships = service.memberships();
    if memberships.is_empty() {
        return Err(CliError::usage(
            "use network_mode: none to disable networking",
        ));
    }
    let mut internal_only = true;
    for (network, aliases) in memberships {
        if network != "default" && !definitions.contains_key(network) {
            return Err(CliError::usage(format!("undefined network {network:?}")));
        }
        internal_only &= definitions
            .get(network)
            .and_then(Option::as_ref)
            .is_some_and(|n| n.internal);
        if let Some(alias) = aliases.iter().find(|alias| !valid_name(alias)) {
            return Err(CliError::usage(format!("invalid network alias {alias:?}")));
        }
    }
    if internal_only && outbound {
        return Err(CliError::usage(
            "services attached only to internal networks cannot grant external network access",
        ));
    }
    if socket_grants {
        // Check the same syntax as run without resolving names or opening a CA file.
        let mut builder = wasmd::WasiCtx::builder();
        for endpoint in &service.allow_tcp {
            builder = builder.allow_tcp(endpoint);
        }
        for endpoint in &service.allow_tls {
            builder = builder.allow_tls(endpoint);
        }
        for name in &service.allow_dns {
            builder = builder.allow_dns(name);
        }
        builder
            .build()
            .map_err(|e| CliError::usage(e.to_string()))?;
    }
    Ok(())
}

impl Service {
    fn memberships(&self) -> Vec<(&str, &[String])> {
        if self.network_mode.is_some() {
            return Vec::new();
        }
        self.networks
            .as_ref()
            .map_or_else(|| vec![("default", &[][..])], Membership::entries)
    }
}

pub(super) fn routes(
    services: &BTreeMap<String, Service>,
    definitions: &Networks,
) -> Result<BTreeMap<String, Routes>, CliError> {
    for name in definitions.keys() {
        if !valid_name(name) {
            return Err(CliError::usage(format!("invalid network name {name:?}")));
        }
    }
    let mut networks = BTreeMap::<&str, Routes>::new();
    for (name, service) in services {
        validate_service(service, definitions)
            .map_err(|err| CliError::usage(format!("service {name}: {}", err.message)))?;
        let port = guest_port(service)?;
        for (network, aliases) in service.memberships() {
            let routes = networks.entry(network).or_default();
            for alias in std::iter::once(name).chain(aliases) {
                let key = format!("{}:{port}", alias.to_ascii_lowercase());
                add_route(routes, &key, name)?;
            }
        }
    }
    let mut result = BTreeMap::new();
    for (name, service) in services {
        let mut peers = Routes::new();
        for (network, _) in service.memberships() {
            for (key, target) in &networks[network] {
                add_route(&mut peers, key, target)?;
            }
        }
        result.insert(name.clone(), peers);
    }
    Ok(result)
}

fn add_route(routes: &mut Routes, key: &str, name: &str) -> Result<(), CliError> {
    if routes
        .insert(key.to_owned(), name.to_owned())
        .is_some_and(|prior| prior != name)
    {
        return Err(CliError::usage(format!("ambiguous service address {key}")));
    }
    Ok(())
}

const DISCOVERY: &str = "_WASMD_COMPOSE_DISCOVERY";

#[derive(Serialize, Deserialize)]
struct Discovery {
    generation: String,
    service: String,
    peers: Routes,
    guest: u16,
    published: bool,
    allow_http: Vec<String>,
}

pub(super) fn configure(
    command: &mut Command,
    dir: &Path,
    generation: &str,
    name: &str,
    service: &Service,
    peers: Routes,
) -> Result<(), CliError> {
    let info = Discovery {
        generation: generation.to_owned(),
        service: name.to_owned(),
        peers,
        guest: guest_port(service)?,
        published: !service.ports.is_empty(),
        allow_http: service.allow_http.clone(),
    };
    command
        .env(DIRECTORY, dir)
        .env(DISCOVERY, serde_json::to_string(&info).map_err(io_error)?);
    Ok(())
}

fn io_error(e: impl std::fmt::Display) -> CliError {
    CliError::input(format!("Compose service discovery: {e}"))
}

fn discovery() -> Result<Option<(PathBuf, Discovery)>, CliError> {
    if !super::is_child() {
        return Ok(None);
    }
    let Some(directory) = env::var_os(DIRECTORY) else {
        return Ok(None);
    };
    let encoded = env::var(DISCOVERY).map_err(io_error)?;
    let info: Discovery = serde_json::from_str(&encoded).map_err(io_error)?;
    Ok(Some((PathBuf::from(directory), info)))
}

fn record_path(dir: &Path, service: &str) -> PathBuf {
    dir.join(format!("endpoint-{service}.json"))
}

#[derive(Serialize, Deserialize)]
struct Endpoint {
    generation: String,
    address: SocketAddr,
    guest: u16,
    published: Option<SocketAddr>,
}

pub(super) fn unregister(dir: &Path, name: &str) {
    let _ = fs::remove_file(record_path(dir, name));
}

fn read_endpoint(dir: &Path, name: &str) -> Result<Option<Endpoint>, CliError> {
    match fs::File::open(record_path(dir, name)) {
        Ok(file) => serde_json::from_reader(file).map(Some).map_err(io_error),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(io_error(err)),
    }
}

pub(super) fn binding(dir: &Path, name: &str) -> Result<Option<String>, CliError> {
    Ok(read_endpoint(dir, name)?.map(|endpoint| {
        let port = endpoint.guest;
        match endpoint.published {
            Some(address) => format!("{address}->{port}/tcp"),
            None => format!("{port}/tcp (internal)"),
        }
    }))
}

pub(crate) fn workload_endpoint(
    dir: &Path,
    name: &str,
) -> Result<Option<serde_json::Value>, CliError> {
    Ok(read_endpoint(dir, name)?.map(|endpoint| {
        serde_json::json!({
            "address": endpoint.address,
            "guest_port": endpoint.guest,
            "published": endpoint.published,
        })
    }))
}

pub(crate) fn register(mut address: SocketAddr, public: SocketAddr) -> Result<(), CliError> {
    let Some((dir, info)) = discovery()? else {
        return Ok(());
    };
    if info.peers.is_empty() {
        return Err(CliError::usage(
            "network_mode: none cannot run an HTTP service",
        ));
    }
    if address.ip().is_unspecified() {
        address.set_ip(if address.is_ipv4() {
            IpAddr::V4(Ipv4Addr::LOCALHOST)
        } else {
            IpAddr::V6(Ipv6Addr::LOCALHOST)
        });
    }
    let file = tempfile::NamedTempFile::new_in(&dir).map_err(io_error)?;
    let endpoint = Endpoint {
        generation: info.generation,
        address,
        guest: info.guest,
        published: info.published.then_some(public),
    };
    serde_json::to_writer(file.as_file(), &endpoint).map_err(io_error)?;
    file.persist(record_path(&dir, &info.service))
        .map_err(io_error)?;
    Ok(())
}

pub(crate) fn apply_routes(mut builder: Wasi02CtxBuilder) -> Result<Wasi02CtxBuilder, CliError> {
    let Some((dir, info)) = discovery()? else {
        return Ok(builder);
    };
    // An outgoing grant also applies to command components. It must not
    // select the HTTP server execution mode as a CLI publish option would.
    for authority in info.allow_http {
        builder = builder.allow_http_to(authority);
    }
    // Requests can arrive while independent peers are starting. Ignore absent
    // and older records, never forwarding to a previous deployment's port.
    for (authority, service) in info.peers {
        if let Some(endpoint) = read_endpoint(&dir, &service)? {
            if endpoint.generation == info.generation {
                builder = builder.http_route(authority, endpoint.address);
            }
        }
    }
    Ok(builder)
}
