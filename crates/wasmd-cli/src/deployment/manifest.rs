use super::{
    network,
    processes::{self, ServiceSpec},
    source, storage,
};
use crate::CliError;
use serde::{Deserialize, Deserializer, Serialize, de};
use sha2::{Digest as _, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

type Variables = BTreeMap<String, String>;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    name: Option<String>,
    #[serde(deserialize_with = "unique_map")]
    services: BTreeMap<String, Service>,
    #[serde(default, deserialize_with = "unique_map")]
    volumes: BTreeMap<String, Option<storage::Volume>>,
    #[serde(default, deserialize_with = "unique_map")]
    networks: BTreeMap<String, Option<network::Network>>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Service {
    pub source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub build: Option<super::build::Settings>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ports: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub expose: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub networks: Option<network::Membership>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub network_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    depends_on: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    on_failure: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    volumes: Vec<String>,
    #[serde(
        default,
        deserialize_with = "environment",
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    environment: Variables,
    #[serde(default, skip_serializing_if = "EnvFiles::is_empty")]
    env_file: EnvFiles,
    #[serde(default, alias = "command", skip_serializing_if = "Vec::is_empty")]
    args: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allow_http: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allow_tcp: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allow_tls: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allow_dns: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tls_ca: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    lifecycle: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cpus: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    mem_limit: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    workers: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    queue_capacity: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    fuel: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    timeout_ms: Option<String>,
}

fn environment<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Variables, D::Error> {
    struct Env;
    impl<'de> de::Visitor<'de> for Env {
        type Value = Variables;

        fn expecting(&self, fmt: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            fmt.write_str("a mapping or list of KEY=VALUE entries")
        }

        fn visit_map<A: de::MapAccess<'de>>(self, map: A) -> Result<Variables, A::Error> {
            unique_map(de::value::MapAccessDeserializer::new(map))
        }

        fn visit_seq<A: de::SeqAccess<'de>>(self, mut seq: A) -> Result<Variables, A::Error> {
            let mut result = Variables::new();
            while let Some(entry) = seq.next_element::<String>()? {
                let (key, value) = entry
                    .split_once('=')
                    .ok_or_else(|| de::Error::custom("environment entries require KEY=VALUE"))?;
                if result.insert(key.to_owned(), value.to_owned()).is_some() {
                    return Err(de::Error::custom(format!(
                        "duplicate environment key {key}"
                    )));
                }
            }
            Ok(result)
        }
    }
    deserializer.deserialize_any(Env)
}

#[derive(Default, Deserialize, Serialize)]
#[serde(untagged)]
enum EnvFiles {
    #[default]
    None,
    One(String),
    Many(Vec<String>),
}

impl EnvFiles {
    fn is_empty(&self) -> bool {
        self.paths().is_empty()
    }

    fn paths(&self) -> &[String] {
        match self {
            Self::None => &[],
            Self::One(path) => std::slice::from_ref(path),
            Self::Many(paths) => paths,
        }
    }
}

pub(super) fn unique_map<'de, D, V>(deserializer: D) -> Result<BTreeMap<String, V>, D::Error>
where
    D: Deserializer<'de>,
    V: Deserialize<'de>,
{
    struct Visitor<V>(std::marker::PhantomData<V>);
    impl<'de, V: Deserialize<'de>> de::Visitor<'de> for Visitor<V> {
        type Value = BTreeMap<String, V>;

        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("a mapping with unique names")
        }

        fn visit_map<A: de::MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let mut values = BTreeMap::new();
            while let Some((key, value)) = map.next_entry::<String, V>()? {
                match values.entry(key) {
                    std::collections::btree_map::Entry::Vacant(entry) => {
                        entry.insert(value);
                    }
                    std::collections::btree_map::Entry::Occupied(entry) => {
                        return Err(de::Error::custom(format!("duplicate name {}", entry.key())));
                    }
                }
            }
            Ok(values)
        }
    }
    deserializer.deserialize_map(Visitor(std::marker::PhantomData))
}

fn dotenv(path: &Path, optional: bool) -> Result<Variables, CliError> {
    let file = match fs::File::open(path) {
        Ok(file) => file,
        Err(err) if optional && err.kind() == std::io::ErrorKind::NotFound => {
            return Ok(Variables::new());
        }
        Err(err) => return Err(CliError::input(format!("{}: {err}", path.display()))),
    };
    dotenvy::from_read_iter(file)
        .collect::<Result<_, _>>()
        .map_err(|_| {
            CliError::input(format!(
                "could not parse environment file {}",
                path.display()
            ))
        })
}

fn valid_key(key: &str) -> bool {
    key.as_bytes()
        .first()
        .is_some_and(|c| *c == b'_' || c.is_ascii_alphabetic())
        && key.bytes().all(|c| c == b'_' || c.is_ascii_alphanumeric())
}

// Expand scalar values after YAML parsing so substituted data cannot add YAML fields.
fn expand(value: &str, vars: &Variables) -> Result<String, CliError> {
    let mut output = String::new();
    let mut rest = value;
    while let Some((literal, tail)) = rest.split_once('$') {
        output.push_str(literal);
        if let Some(tail) = tail.strip_prefix('$') {
            output.push('$');
            rest = tail;
        } else if let Some(expression) = tail.strip_prefix('{') {
            let (expression, tail) = expression
                .split_once('}')
                .ok_or_else(|| CliError::usage("unterminated variable in deployment manifest"))?;
            let (name, default) = expression
                .split_once(":-")
                .map_or((expression, None), |(k, v)| (k, Some(v)));
            if !valid_key(name) {
                return Err(CliError::usage(
                    "invalid variable name in deployment manifest",
                ));
            }
            let found = env::var(name).ok().or_else(|| vars.get(name).cloned());
            let text = found
                .as_deref()
                .filter(|v| !v.is_empty() || default.is_none())
                .or(default)
                .ok_or_else(|| CliError::usage(format!("deployment variable {name} is not set")))?;
            output.push_str(text);
            rest = tail;
        } else {
            output.push('$');
            rest = tail;
        }
    }
    output.push_str(rest);
    Ok(output)
}

pub(super) fn valid_name(name: &str) -> bool {
    name.as_bytes()
        .first()
        .is_some_and(u8::is_ascii_alphanumeric)
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_.-".contains(&c))
}

fn default_project(base: &Path) -> String {
    use sha2::{Digest as _, Sha256};
    let directory = base.file_name().unwrap_or_default().to_string_lossy();
    let name: String = directory
        .to_ascii_lowercase()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
        .skip_while(|c| !c.is_ascii_alphanumeric())
        .collect();
    if name.is_empty() || !directory.is_ascii() {
        let digest = hex::encode(Sha256::digest(base.as_os_str().as_encoded_bytes()));
        format!("wasmd-{}", &digest[..12])
    } else {
        name
    }
}

fn validate_dependencies(services: &BTreeMap<String, Service>) -> Result<(), CliError> {
    let mut pending: BTreeSet<_> = services.keys().collect();
    for (name, service) in services {
        for peer in &service.depends_on {
            if !services.contains_key(peer) {
                return Err(CliError::usage(format!(
                    "service {name} depends on undefined service {peer}"
                )));
            }
        }
    }
    while !pending.is_empty() {
        let ready: Vec<_> = pending
            .iter()
            .copied()
            .filter(|s| {
                services[*s]
                    .depends_on
                    .iter()
                    .all(|peer| !pending.contains(peer))
            })
            .collect();
        if ready.is_empty() {
            return Err(CliError::usage(format!(
                "depends_on cycle in services {pending:?}"
            )));
        }
        for service in ready {
            pending.remove(service);
        }
    }
    Ok(())
}

struct Project {
    manifest: Manifest,
    rules: BTreeMap<String, crate::volumes::Rules>,
    routes: BTreeMap<String, BTreeMap<String, String>>,
}

fn read_manifest(path: &Path) -> Result<Manifest, CliError> {
    let file = fs::File::open(path)
        .map_err(|err| CliError::input(format!("{}: {err}", path.display())))?;
    let manifest: Manifest = yaml_serde::from_reader(file)
        .map_err(|err| CliError::input(format!("{}: {err}", path.display())))?;
    if manifest.services.is_empty() {
        return Err(CliError::usage(
            "deployment must define at least one service",
        ));
    }
    Ok(manifest)
}

pub(super) fn builds(path: &Path, deploy: bool) -> Result<BTreeMap<String, Service>, CliError> {
    if deploy {
        return Ok(Project::load(path)?.manifest.services);
    }
    // Compiling a release must not require production credentials or env_file.
    let mut manifest = read_manifest(path)?;
    let base = path.parent().expect("absolute manifest");
    let vars = dotenv(&base.join(".env"), true)?;
    for (name, service) in &mut manifest.services {
        if !valid_name(name) {
            return Err(CliError::usage(format!("invalid service name {name:?}")));
        }
        if service.build.is_some() {
            service.prepare_source(&vars)?;
        }
    }
    Ok(manifest.services)
}

impl Project {
    fn load(path: &Path) -> Result<Self, CliError> {
        let base = path
            .parent()
            .ok_or_else(|| CliError::input("deployment manifest has no parent directory"))?;
        let mut manifest = read_manifest(path)?;
        let vars = dotenv(&base.join(".env"), true)?;
        let project = manifest
            .name
            .as_ref()
            .map_or_else(|| Ok(default_project(base)), |name| expand(name, &vars))?;
        if !valid_name(&project) {
            return Err(CliError::usage("invalid Compose project name"));
        }
        for volume in manifest.volumes.values_mut().flatten() {
            if let Some(name) = &mut volume.name {
                *name = expand(name, &vars)?;
            }
        }
        storage::validate(&project, &manifest.volumes)?;
        let mut rules = BTreeMap::new();
        let mut names = BTreeSet::new();
        for (name, service) in &mut manifest.services {
            if !valid_name(name) || !names.insert(name.to_ascii_lowercase()) {
                return Err(CliError::usage(format!(
                    "invalid or ambiguous deployment service name {name:?}"
                )));
            }
            let mounts = service
                .prepare(base, &vars, &project, &manifest.volumes)
                .map_err(|mut err| {
                    err.message = format!("service {name}: {}", err.message);
                    err
                })?;
            rules.insert(name.clone(), mounts);
        }
        manifest.name = Some(project);
        validate_dependencies(&manifest.services)?;
        let routes = network::routes(&manifest.services, &manifest.networks)?;
        Ok(Self {
            manifest,
            rules,
            routes,
        })
    }
}

pub(crate) fn config(path: &Path, names_only: bool, json: bool) -> Result<String, CliError> {
    let mut manifest = Project::load(path)?.manifest;
    if names_only {
        let names: Vec<_> = manifest.services.keys().cloned().collect();
        return Ok(if json {
            serde_json::json!({"command":"config","services":names}).to_string()
        } else {
            names.join("\n")
        });
    }
    for service in manifest.services.values_mut() {
        for value in service.environment.values_mut() {
            "<redacted>".clone_into(value);
        }
    }
    if json {
        return Ok(serde_json::json!({"command":"config","config":manifest}).to_string());
    }
    yaml_serde::to_string(&manifest).map_err(|err| CliError::input(err.to_string()))
}

// Resolve configuration and artifacts in the invoking process. A running
// supervisor has an older environment and must never interpolate these again.
#[derive(Deserialize, Serialize)]
pub(super) struct Plan {
    project: String,
    services: BTreeMap<String, Definition>,
}

#[derive(Deserialize, Serialize)]
struct Definition {
    service: Service,
    rules: crate::volumes::Rules,
    peers: BTreeMap<String, String>,
    artifact: PathBuf,
}

impl Plan {
    pub(super) fn load(path: &Path, selected: Option<&BTreeSet<String>>) -> Result<Self, CliError> {
        let mut project = Project::load(path)?;
        if let Some(selected) = selected {
            let services = &mut project.manifest.services;
            services.retain(|name, _| selected.contains(name));
            if services.is_empty() || services.len() != selected.len() {
                return Err(CliError::input(
                    "autostart service missing from the manifest",
                ));
            }
        }
        let base = path.parent().expect("validated project directory");
        let cache = std::path::absolute(crate::config_dir()?)
            .map_err(|err| CliError::input(err.to_string()))?
            .join("cache")
            .join("github");
        let mut services = BTreeMap::new();
        for (name, service) in project.manifest.services {
            let artifact =
                source::resolve(&service.source, service.sha256.as_deref(), base, &cache).map_err(
                    |mut err| {
                        err.message = format!("service {name}: {}", err.message);
                        err
                    },
                )?;
            // A new build can overwrite the same source name. Keep the old
            // binary available for rollback, even after a failed replacement.
            let artifact = if service.build.is_some() && service.sha256.is_none() {
                source::snapshot_build(&artifact, &cache)?
            } else {
                artifact
            };
            let peers = project.routes.remove(&name).expect("validated routes");
            let rules = project.rules.remove(&name).expect("validated mounts");
            services.insert(
                name,
                Definition {
                    service,
                    rules,
                    peers,
                    artifact,
                },
            );
        }
        Ok(Self {
            project: project.manifest.name.expect("validated project"),
            services,
        })
    }

    pub(super) fn commands(
        self,
        path: &Path,
        generation: &str,
    ) -> Result<Vec<ServiceSpec>, CliError> {
        let base = path.parent().expect("validated project directory");
        let dir = std::path::absolute(processes::project_dir(path).map_err(CliError::input)?)
            .map_err(|err| CliError::input(err.to_string()))?;
        let config = std::path::absolute(crate::config_dir()?)
            .map_err(|err| CliError::input(err.to_string()))?;
        let exe = env::current_exe().map_err(|err| CliError::input(err.to_string()))?;
        let revision = hex::encode(
            getrandom::u64()
                .map_err(|error| CliError::input(error.to_string()))?
                .to_ne_bytes(),
        );
        if self.services.is_empty() {
            return Err(CliError::usage("empty deployment plan"));
        }
        self.services
            .into_iter()
            .map(|(name, definition)| {
                if !valid_name(&name) {
                    return Err(CliError::usage("invalid deployment service name"));
                }
                let Definition {
                    mut service,
                    rules,
                    peers,
                    artifact,
                } = definition;
                // A supervisor policy change alone must never replay a completed command.
                let isolate_on_failure = service.on_failure.take().as_deref() == Some("isolate");
                // Compare the effective settings, including secret values, only in memory.
                // Peer changes matter for live HTTP routing but must not replay completed jobs.
                // Build flags only affect a running guest through the output bytes.
                let built = service.build.take().is_some();
                let digest = built
                    .then(|| artifact.file_stem().and_then(|s| s.to_str()))
                    .flatten();
                let config_hash = Sha256::digest(
                    serde_json::to_vec(&(&self.project, &service, &rules, digest))
                        .map_err(|e| CliError::input(e.to_string()))?,
                )
                .into();
                let routes_hash = Sha256::digest(
                    serde_json::to_vec(&peers).map_err(|e| CliError::input(e.to_string()))?,
                )
                .into();
                // Run a published version by its original name. The child
                // verifies the exact bytes it executes, including on rollback.
                let module = if crate::modules::is_reference(&service.source) {
                    Path::new(&service.source)
                } else {
                    &artifact
                };
                let mut command = service.command(base, &config, &exe, module, &rules)?;
                if built {
                    command.env(super::BUILD_SOURCE, base.join(&service.source));
                }
                network::configure(&mut command, &dir, generation, &name, &service, peers)?;
                Ok(ServiceSpec {
                    instance: crate::instances::Instance::service(
                        &revision,
                        &self.project,
                        &name,
                        &service.source,
                    ),
                    command,
                    isolate_on_failure,
                    depends_on: service.depends_on,
                    config_hash,
                    routes_hash,
                })
            })
            .collect()
    }
}

impl Service {
    fn prepare_source(&mut self, vars: &Variables) -> Result<(), CliError> {
        self.source = expand(&self.source, vars)?;
        if let Some(sha) = &mut self.sha256 {
            *sha = expand(sha, vars)?;
        }
        source::validate(&self.source, self.sha256.as_deref())?;
        if let Some(build) = &mut self.build {
            build.prepare(&self.source, |value| expand(value, vars))?;
        }
        Ok(())
    }

    fn prepare(
        &mut self,
        base: &Path,
        vars: &Variables,
        project: &str,
        volumes: &BTreeMap<String, Option<storage::Volume>>,
    ) -> Result<crate::volumes::Rules, CliError> {
        self.prepare_source(vars)?;
        for value in self
            .ports
            .iter_mut()
            .chain(&mut self.expose)
            .chain(&mut self.volumes)
            .chain(&mut self.args)
            .chain(&mut self.allow_http)
            .chain(&mut self.allow_tcp)
            .chain(&mut self.allow_tls)
            .chain(&mut self.allow_dns)
            .chain(&mut self.tls_ca)
            .chain(&mut self.lifecycle)
            .chain(&mut self.on_failure)
            .chain(&mut self.cpus)
            .chain(&mut self.mem_limit)
            .chain(&mut self.workers)
            .chain(&mut self.queue_capacity)
            .chain(&mut self.depends_on)
        {
            *value = expand(value, vars)?;
        }
        self.validate_runtime_options()?;
        if let Some(path) = &self.tls_ca {
            if self.allow_tls.is_empty() {
                return Err(CliError::usage("tls_ca requires allow_tls"));
            }
            if path.trim().is_empty() || path.contains('\0') {
                return Err(CliError::usage("tls_ca requires a PEM file path"));
            }
        }
        for value in &mut self.ports {
            if !value.contains(':') {
                *value = format!("0:{value}");
            }
        }
        if let Some(networks) = &mut self.networks {
            match networks {
                network::Membership::List(names) => {
                    for name in names {
                        *name = expand(name, vars)?;
                    }
                }
                network::Membership::Map(entries) => {
                    for attachment in entries.values_mut().flatten() {
                        for alias in &mut attachment.aliases {
                            *alias = expand(alias, vars)?;
                        }
                    }
                }
            }
        }
        let (mounts, rules) = storage::mounts(project, volumes, &self.volumes)?;
        self.volumes = mounts;
        for (flag, value) in [
            ("fuel", &mut self.fuel),
            ("timeout_ms", &mut self.timeout_ms),
        ] {
            if let Some(value) = value {
                *value = expand(value, vars)?;
                let number = value
                    .parse::<u64>()
                    .map_err(|_| CliError::usage(format!("invalid number for {flag}")))?;
                if flag == "timeout_ms" && number == 0 {
                    return Err(CliError::usage(format!("invalid number for {flag}")));
                }
            }
        }
        let mut environment = Variables::new();
        for file in self.env_file.paths() {
            environment.extend(dotenv(&base.join(expand(file, vars)?), false)?);
        }
        self.env_file = EnvFiles::None;
        for (key, value) in &self.environment {
            environment.insert(key.clone(), expand(value, vars)?);
        }
        if let Some(key) = environment.keys().find(|key| !valid_key(key)) {
            return Err(CliError::usage(format!(
                "invalid guest environment key {key:?}"
            )));
        }
        self.environment = environment;
        Ok(rules)
    }

    fn validate_runtime_options(&self) -> Result<(), CliError> {
        if let Some(value) = &self.lifecycle {
            crate::server::Lifecycle::parse(value)?;
        }
        if !matches!(self.on_failure.as_deref(), None | Some("stop" | "isolate")) {
            return Err(CliError::usage("on_failure must be stop or isolate"));
        }
        if let Some(value) = &self.cpus {
            crate::limits::parse_cpus(value)?;
        }
        if let Some(value) = &self.mem_limit {
            crate::limits::parse_memory(value)?;
        }
        if let Some(value) = &self.workers {
            crate::server::parse_workers(value)?;
        }
        if let Some(value) = &self.queue_capacity {
            crate::server::parse_queue_capacity(value)?;
        }
        Ok(())
    }

    fn command(
        &self,
        base: &Path,
        config: &Path,
        exe: &Path,
        path: &Path,
        rules: &crate::volumes::Rules,
    ) -> Result<Command, CliError> {
        let mut command = Command::new(exe);
        command
            .current_dir(base)
            .env_remove(super::RESTORING)
            .env("WASMD_CONFIG", config)
            .env(
                crate::volumes::RULES,
                serde_json::to_string(rules).map_err(|e| CliError::input(e.to_string()))?,
            )
            .arg("run")
            .arg(path);
        if self.ports.is_empty() && !self.expose.is_empty() {
            command
                .arg("-p")
                .arg(format!("127.0.0.1:0:{}", network::guest_port(self)?));
        }
        for (flag, values) in [
            ("-p", &self.ports),
            ("-v", &self.volumes),
            ("--allow-tcp", &self.allow_tcp),
            ("--allow-tls", &self.allow_tls),
            ("--allow-dns", &self.allow_dns),
        ] {
            for value in values {
                command.arg(flag).arg(value);
            }
        }
        // The child runs in the manifest directory, including for compose -f.
        for (flag, value) in [
            ("--tls-ca", &self.tls_ca),
            ("--lifecycle", &self.lifecycle),
            ("--cpus", &self.cpus),
            ("--memory", &self.mem_limit),
            ("--workers", &self.workers),
            ("--queue-capacity", &self.queue_capacity),
            ("--fuel", &self.fuel),
            ("--timeout-ms", &self.timeout_ms),
        ] {
            if let Some(value) = value {
                command.arg(flag).arg(value);
            }
        }
        for (i, (key, value)) in self.environment.iter().enumerate() {
            let private_key = format!("WASMD_DEPLOY_VALUE_{i}");
            command
                .arg("--inherit-env")
                .arg(format!("{key}={private_key}"))
                .env(private_key, value);
        }
        if !self.args.is_empty() {
            command.arg("--").args(&self.args);
        }
        Ok(command)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;

    #[test]
    fn expansion_uses_project_values_defaults_and_escaped_dollars() {
        const NAME: &str = "WASMD_TEST_UNSET_MANIFEST_KEY";
        let vars = Variables::from([(NAME.to_owned(), "a: b # data".to_owned())]);
        assert_eq!(
            expand("${WASMD_TEST_UNSET_MANIFEST_KEY}", &vars).unwrap(),
            "a: b # data"
        );
        assert_eq!(
            expand(
                "${WASMD_TEST_UNSET_MANIFEST_KEY:-fallback}",
                &Variables::new()
            )
            .unwrap(),
            "fallback"
        );
        assert_eq!(
            expand("$$${WASMD_TEST_UNSET_MANIFEST_KEY:-7}", &Variables::new()).unwrap(),
            "$7"
        );
        assert_eq!(expand("$${LITERAL}-$5", &vars).unwrap(), "${LITERAL}-$5");
        assert!(expand("${WASMD_TEST_UNSET_MANIFEST_KEY}", &Variables::new()).is_err());
        assert!(expand("${1invalid}", &vars).is_err());
        assert!(expand("${unfinished", &vars).is_err());
    }

    #[test]
    fn project_env_is_for_interpolation_and_service_env_is_explicit() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        fs::write(dir.join("component.wasm"), b"\0asm\x01\0\0\0").unwrap();
        fs::write(
            dir.join(".env"),
            "WASMD_TEST_FILE=component.wasm\nWASMD_TEST_PRIVATE=hidden-project-value\n",
        )
        .unwrap();
        fs::write(
            dir.join("first.env"),
            "DB_PASSWORD=first\nPATH=guest-path\n",
        )
        .unwrap();
        fs::write(dir.join("second.env"), "DB_PASSWORD=second\nMODE=old\n").unwrap();
        let path = dir.join("wasmd.yaml");
        fs::write(
            &path,
            r#"services:
  worker:
    source: "${WASMD_TEST_FILE}"
    cpus: "${WASMD_TEST_CPU:-0.75}"
    mem_limit: 1GiB
    fuel: 900
    timeout_ms: "${WASMD_TEST_TIMEOUT_MS:-750}"
    env_file: [first.env, second.env]
    environment:
      MODE: "new"
    args: ["--json"]
"#,
        )
        .unwrap();
        let mut services = Plan::load(&path, None)
            .unwrap()
            .commands(&path, "generation")
            .unwrap();
        let ServiceSpec {
            instance,
            command: cmd,
            ..
        } = services.pop().unwrap();
        assert_eq!(instance.name, "worker");
        assert_eq!(cmd.get_current_dir(), Some(dir));
        let args: Vec<_> = cmd.get_args().collect();
        for (flag, value) in [("--cpus", "0.75"), ("--memory", "1GiB")] {
            assert!(
                args.windows(2)
                    .any(|pair| pair == [OsStr::new(flag), OsStr::new(value)])
            );
        }
        assert!(!args.contains(&OsStr::new("--workers")));
        assert!(!args.contains(&OsStr::new("--queue-capacity")));
        assert!(
            args.windows(2)
                .any(|pair| pair == [OsStr::new("--fuel"), OsStr::new("900")])
        );
        assert!(
            args.windows(2)
                .any(|pair| pair == [OsStr::new("--timeout-ms"), OsStr::new("750")])
        );
        assert!(args.ends_with(&[OsStr::new("--"), OsStr::new("--json")]));
        let envs: BTreeMap<_, _> = cmd.get_envs().collect();
        for (key, expected) in [
            ("DB_PASSWORD", "second"),
            ("MODE", "new"),
            ("PATH", "guest-path"),
        ] {
            let (_, mapping) = args
                .windows(2)
                .filter(|pair| pair[0] == "--inherit-env")
                .filter_map(|pair| pair[1].to_str().unwrap().split_once('='))
                .find(|(name, _)| *name == key)
                .unwrap();
            assert_eq!(envs[OsStr::new(mapping)], Some(OsStr::new(expected)));
            assert!(!args.contains(&OsStr::new(expected)));
        }
        assert!(!envs.contains_key(OsStr::new("PATH")));
        assert!(
            !envs
                .values()
                .any(|v| *v == Some(OsStr::new("hidden-project-value")))
        );
    }

    #[test]
    fn invalid_manifests_reject_unknown_fields_duplicate_services_and_duplicate_env_keys() {
        for input in [
            "services: {web: {source: a.wasm, image: db}}",
            "services: {web: {source: a.wasm}, web: {source: b.wasm}}",
            "services: {web: {source: a.wasm, environment: {A: x, A: y}}}",
            "services: {web: {ports: ['123:80']}}",
        ] {
            assert!(yaml_serde::from_str::<Manifest>(input).is_err(), "{input}");
        }
    }
}
