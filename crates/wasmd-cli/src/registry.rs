//! Registry client commands for publishing and retrieving Wasm artifacts.

use std::{
    collections::BTreeMap,
    env,
    ffi::OsString,
    fs::{self, File, OpenOptions},
    io::{self, IsTerminal as _, Read as _, Seek as _, Write as _},
    path::{Path, PathBuf},
    time::Duration,
};

use reqwest::{
    Method, StatusCode,
    blocking::{Body, Client, Response},
    header,
};
use semver::Version;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use url::Url;

use crate::{CliError, EXIT_REGISTRY};

const DEFAULT_REGISTRY: &str = "https://hub.wasmd.com";
const CONFIG_DIRECTORY_ENV: &str = "WASMD_CONFIG";
const TOKEN_ENV: &str = "WASMD_REGISTRY_TOKEN";

#[derive(Default, Deserialize, Serialize)]
struct RegistryConfig {
    #[serde(default)]
    auths: BTreeMap<String, RegistryAuth>,
}

#[derive(Deserialize, Serialize)]
struct RegistryAuth {
    token: String,
}

#[derive(Clone, Debug)]
struct PackageReference {
    registry: Option<String>,
    namespace: String,
    name: String,
    version: Option<String>,
}

impl PackageReference {
    fn package(&self) -> String {
        format!("{}/{}", self.namespace, self.name)
    }

    fn display(&self, version: &str) -> String {
        format!("{}:{version}", self.package())
    }
}

#[derive(Debug, Deserialize)]
struct ManifestEnvelope {
    manifest: PackageManifest,
    record: VersionRecord,
}

#[derive(Debug, Deserialize)]
struct VersionRecord {
    version: String,
    manifest_digest: String,
}

#[derive(Debug, Deserialize)]
struct PackageManifest {
    namespace: String,
    name: String,
    version: String,
    artifacts: Vec<Artifact>,
}

#[derive(Debug, Deserialize)]
struct Artifact {
    name: String,
    digest: String,
    size: u64,
    media_type: String,
    kind: String,
}

struct RegistryClient {
    base: String,
    token: Option<String>,
    http: Client,
}

impl RegistryClient {
    fn new(base: String, token: Option<String>) -> Result<Self, CliError> {
        let http = Client::builder()
            .timeout(Duration::from_secs(300))
            .user_agent(concat!("wasmd/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|error| registry_error("cannot initialize HTTP client", error))?;
        Ok(Self { base, token, http })
    }

    fn request(&self, method: Method, path: &str) -> reqwest::blocking::RequestBuilder {
        let request = self.http.request(method, format!("{}{}", self.base, path));
        if let Some(token) = &self.token {
            request.bearer_auth(token)
        } else {
            request
        }
    }

    fn send(request: reqwest::blocking::RequestBuilder) -> Result<Response, CliError> {
        let response = request
            .send()
            .map_err(|error| registry_error("registry request failed", error))?;
        check_response(response)
    }

    fn get_json<T: for<'de> Deserialize<'de>>(&self, path: &str) -> Result<T, CliError> {
        Self::send(self.request(Method::GET, path))?
            .json()
            .map_err(|error| registry_error("registry returned invalid JSON", error))
    }
}

pub(crate) fn login_command(arguments: &[OsString]) -> Result<String, CliError> {
    let mut registry = None;
    let mut token_stdin = false;
    for argument in arguments {
        let value = argument.to_string_lossy();
        match value.as_ref() {
            "--token-stdin" => token_stdin = true,
            option if option.starts_with('-') => {
                return Err(CliError::usage(format!("unknown login option {option:?}")));
            }
            _ if registry.is_none() => registry = Some(value.into_owned()),
            _ => {
                return Err(CliError::usage(
                    "usage: wasmd login [REGISTRY] [--token-stdin]",
                ));
            }
        }
    }
    let registry = normalize_registry(registry.as_deref().unwrap_or(DEFAULT_REGISTRY))?;
    let token = read_login_token(token_stdin)?;
    let client = RegistryClient::new(registry.clone(), Some(token.clone()))?;
    let status: Value = client.get_json("/v1/auth/check")?;
    if status.get("authenticated") != Some(&Value::Bool(true)) {
        return Err(registry_message("registry did not confirm authentication"));
    }

    let mut config = load_config()?;
    config
        .auths
        .insert(registry.clone(), RegistryAuth { token });
    save_config(&config)?;
    Ok(json!({
        "ok": true,
        "command": "login",
        "registry": registry,
        "scopes": status.get("scopes").cloned().unwrap_or_else(|| json!([])),
        "namespace": status.get("namespace").cloned().unwrap_or(Value::Null),
    })
    .to_string())
}

pub(crate) fn logout_command(arguments: &[OsString]) -> Result<String, CliError> {
    let registry = match arguments {
        [] => selected_registry(None, None)?,
        [registry] => normalize_registry(&registry.to_string_lossy())?,
        _ => return Err(CliError::usage("usage: wasmd logout [REGISTRY]")),
    };
    let mut config = load_config()?;
    config.auths.remove(&registry);
    save_config(&config)?;
    Ok(json!({"ok":true,"command":"logout","registry":registry}).to_string())
}

pub(crate) fn namespace_command(arguments: &[OsString]) -> Result<String, CliError> {
    let Some(action) = arguments.first().and_then(|value| value.to_str()) else {
        return Err(CliError::usage(
            "usage: wasmd namespace <create|inspect> <NAME> [OPTIONS]",
        ));
    };
    let mut name = None;
    let mut registry = None;
    let mut description = String::new();
    let mut index = 1;
    while index < arguments.len() {
        let value = arguments[index].to_string_lossy();
        match value.as_ref() {
            "--registry" | "--description" => {
                let target = arguments
                    .get(index + 1)
                    .ok_or_else(|| CliError::usage(format!("missing value for {value}")))?
                    .to_string_lossy()
                    .into_owned();
                if value == "--registry" {
                    registry = Some(target);
                } else {
                    description = target;
                }
                index += 2;
            }
            option if option.starts_with('-') => {
                return Err(CliError::usage(format!(
                    "unknown namespace option {option:?}"
                )));
            }
            _ if name.is_none() => {
                name = Some(value.into_owned());
                index += 1;
            }
            _ => {
                return Err(CliError::usage(
                    "usage: wasmd namespace <create|inspect> <NAME> [OPTIONS]",
                ));
            }
        }
    }
    let name = name.ok_or_else(|| CliError::usage("namespace name is required"))?;
    validate_name("namespace", &name)?;
    if action == "inspect" && !description.is_empty() {
        return Err(CliError::usage(
            "--description is only valid for namespace create",
        ));
    }
    let config = load_config()?;
    let registry = selected_registry(registry.as_deref(), None)?;
    let token = selected_token(&registry, &config);
    let client = RegistryClient::new(registry.clone(), token)?;
    let namespace: Value = match action {
        "create" => {
            if client.token.is_none() {
                return Err(registry_message(format!(
                    "not logged in to {registry}; run `wasmd login {registry}`"
                )));
            }
            RegistryClient::send(
                client
                    .request(Method::POST, "/v1/namespaces")
                    .json(&json!({"name":name,"description":description})),
            )?
            .json()
            .map_err(|error| {
                registry_error("registry returned invalid namespace response", error)
            })?
        }
        "inspect" => client.get_json(&format!("/v1/namespaces/{name}"))?,
        _ => {
            return Err(CliError::usage(
                "namespace action must be create or inspect",
            ));
        }
    };
    Ok(json!({
        "ok": true,
        "command": "namespace",
        "action": action,
        "registry": registry,
        "namespace": name,
        "result": namespace,
    })
    .to_string())
}

pub(crate) fn push_command(arguments: &[OsString]) -> Result<String, CliError> {
    let options = parse_push_options(arguments)?;
    validate_name("artifact", &options.artifact_name)?;
    let reference = parse_reference(&options.reference, true)?;
    let version = reference.version.as_deref().expect("push requires version");
    Version::parse(version)
        .map_err(|error| CliError::usage(format!("version must be SemVer: {error}")))?;
    let config = load_config()?;
    let registry = selected_registry(options.registry.as_deref(), reference.registry.as_deref())?;
    let token = selected_token(&registry, &config).ok_or_else(|| {
        registry_message(format!(
            "not logged in to {registry}; run `wasmd login {registry}`"
        ))
    })?;
    let (digest, size, kind) = inspect_wasm(&options.source)?;
    let overview = push_overview(&options)?;
    let client = RegistryClient::new(registry.clone(), Some(token))?;
    let file = File::open(&options.source)
        .map_err(|error| CliError::input(format!("{}: {error}", options.source.display())))?;
    RegistryClient::send(
        client
            .request(Method::PUT, &format!("/v1/blobs/{digest}"))
            .header(header::CONTENT_TYPE, "application/wasm")
            .header(header::CONTENT_LENGTH, size)
            .body(Body::new(file)),
    )?;
    let mut manifest = json!({
        "schema": "wasmd.package/v0",
        "namespace": reference.namespace,
        "name": reference.name,
        "version": version,
        "description": options.description,
        "license": options.license,
        "repository": options.repository,
        "artifacts": [{
            "name": options.artifact_name,
            "digest": digest,
            "size": size,
            "media_type": "application/wasm",
            "kind": kind,
        }],
        "dependencies": {},
        "annotations": {},
    });
    if let Some(markdown) = overview {
        manifest["overview"] = Value::String(markdown);
    }
    let published: Value = RegistryClient::send(
        client
            .request(
                Method::POST,
                &format!(
                    "/v1/packages/{}/{}/versions",
                    reference.namespace, reference.name
                ),
            )
            .json(&manifest),
    )
    .map_err(|error| {
        if error.message.contains("namespace not found") {
            registry_message(format!(
                "namespace {} does not exist; create it with `wasmd namespace create {} --registry {}` using an admin or namespace:create token",
                reference.namespace, reference.namespace, registry
            ))
        } else {
            error
        }
    })?
    .json()
    .map_err(|error| registry_error("registry returned invalid publish response", error))?;
    Ok(json!({
        "ok": true,
        "command": "push",
        "registry": registry,
        "reference": reference.display(version),
        "digest": digest,
        "size": size,
        "manifest_digest": published.pointer("/record/manifest_digest"),
    })
    .to_string())
}

struct PushOptions {
    source: PathBuf,
    reference: String,
    registry: Option<String>,
    description: String,
    license: Option<String>,
    repository: Option<String>,
    artifact_name: String,
    readme: Option<PathBuf>,
    no_readme: bool,
}

const MAX_OVERVIEW_BYTES: u64 = 64 * 1024;

fn push_overview(options: &PushOptions) -> Result<Option<String>, CliError> {
    if options.no_readme {
        return Ok(None);
    }
    let path = if let Some(path) = &options.readme {
        Some(path.clone())
    } else {
        let source = fs::canonicalize(&options.source)
            .map_err(|error| CliError::input(format!("{}: {error}", options.source.display())))?;
        let directory = source.parent().expect("Wasm file has a parent directory");
        // Worktrees use a .git file. Never search above the artifact's repository.
        let root = directory
            .ancestors()
            .find(|dir| dir.join(".git").exists())
            .unwrap_or(directory);
        ["README.md", "readme.md", "Readme.md"]
            .into_iter()
            .map(|name| root.join(name))
            .find(|path| path.is_file())
    };
    let Some(path) = path else {
        return Ok(None);
    };
    let file = File::open(&path)
        .map_err(|error| CliError::input(format!("{}: {error}", path.display())))?;
    let mut bytes = Vec::new();
    file.take(MAX_OVERVIEW_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| CliError::input(format!("{}: {error}", path.display())))?;
    if bytes.len() as u64 > MAX_OVERVIEW_BYTES {
        return Err(CliError::input(format!(
            "{}: overview exceeds 64 KiB; use --readme with a shorter file or --no-readme",
            path.display()
        )));
    }
    let markdown = String::from_utf8(bytes).map_err(|error| {
        CliError::input(format!("{}: README must be UTF-8: {error}", path.display()))
    })?;
    Ok(Some(markdown.trim_start_matches('\u{feff}').to_owned()))
}

fn parse_push_options(arguments: &[OsString]) -> Result<PushOptions, CliError> {
    let mut positionals = Vec::new();
    let mut registry = None;
    let mut description = String::new();
    let mut license = None;
    let mut repository = None;
    let mut artifact_name = "module".to_owned();
    let mut readme = None;
    let mut no_readme = false;
    let mut index = 0;
    while index < arguments.len() {
        let value = arguments[index].to_string_lossy();
        if value == "--no-readme" {
            no_readme = true;
            index += 1;
            continue;
        }
        if value == "--readme" {
            readme =
                Some(PathBuf::from(arguments.get(index + 1).ok_or_else(
                    || CliError::usage("missing value for --readme"),
                )?));
            index += 2;
            continue;
        }
        if matches!(
            value.as_ref(),
            "--registry" | "--description" | "--license" | "--repository" | "--artifact"
        ) {
            let target = arguments
                .get(index + 1)
                .ok_or_else(|| CliError::usage(format!("missing value for {value}")))?
                .to_string_lossy()
                .into_owned();
            match value.as_ref() {
                "--registry" => registry = Some(target),
                "--description" => description = target,
                "--license" => license = Some(target),
                "--repository" => repository = Some(target),
                "--artifact" => artifact_name = target,
                _ => unreachable!(),
            }
            index += 2;
        } else if value.starts_with('-') {
            return Err(CliError::usage(format!("unknown push option {value:?}")));
        } else {
            positionals.push(arguments[index].clone());
            index += 1;
        }
    }
    let [source, reference] = positionals.as_slice() else {
        return Err(CliError::usage(
            "usage: wasmd push <module.wasm> <namespace/package:version> [OPTIONS]",
        ));
    };
    if no_readme && readme.is_some() {
        return Err(CliError::usage(
            "--readme and --no-readme cannot be used together",
        ));
    }
    Ok(PushOptions {
        source: PathBuf::from(source),
        reference: reference.to_string_lossy().into_owned(),
        registry,
        description,
        license,
        repository,
        artifact_name,
        readme,
        no_readme,
    })
}

pub(crate) fn pull_command(arguments: &[OsString]) -> Result<String, CliError> {
    let options = parse_pull_options(arguments)?;
    let reference = parse_reference(&options.reference, false)?;
    let config = load_config()?;
    let registry = selected_registry(options.registry.as_deref(), reference.registry.as_deref())?;
    let client = RegistryClient::new(registry.clone(), selected_token(&registry, &config))?;
    let envelope: ManifestEnvelope = if let Some(version) = &reference.version {
        client.get_json(&format!(
            "/v1/packages/{}/{}/{version}",
            reference.namespace, reference.name
        ))?
    } else {
        client.get_json(&format!(
            "/v1/packages/{}/{}/resolve?requirement=*",
            reference.namespace, reference.name
        ))?
    };
    validate_manifest_identity(&reference, &envelope)?;
    let artifact = select_artifact(&envelope.manifest.artifacts, options.artifact.as_deref())?;
    let output = cache_artifact(&client, artifact, options.force)?;
    Ok(json!({
        "ok": true,
        "command": "pull",
        "registry": registry,
        "reference": reference.display(&envelope.manifest.version),
        "digest": artifact.digest,
        "manifest_digest": envelope.record.manifest_digest,
        "artifact": artifact.name,
        "kind": artifact.kind,
        "size": artifact.size,
        "output": output,
    })
    .to_string())
}

struct PullOptions {
    reference: String,
    registry: Option<String>,
    artifact: Option<String>,
    force: bool,
}

/// Resolve through the same manifest and integrity checks as `pull`.
pub(crate) fn resolve_run(
    reference: &str,
    registry: Option<&str>,
) -> Result<(PathBuf, String), CliError> {
    let reference = parse_reference(reference, false)?;
    let config = load_config()?;
    let registry = selected_registry(registry, reference.registry.as_deref())?;
    let identity = format!("{}/{}", registry, reference.package());
    let client = RegistryClient::new(registry.clone(), selected_token(&registry, &config))?;
    let route = reference.version.as_ref().map_or_else(
        || {
            format!(
                "/v1/packages/{}/{}/resolve?requirement=*",
                reference.namespace, reference.name
            )
        },
        |version| {
            format!(
                "/v1/packages/{}/{}/{version}",
                reference.namespace, reference.name
            )
        },
    );
    let envelope: ManifestEnvelope = client.get_json(&route)?;
    validate_manifest_identity(&reference, &envelope)?;
    let artifact = select_artifact(&envelope.manifest.artifacts, None)?;
    let path = cache_artifact(&client, artifact, false)?;
    Ok((path, identity))
}

/// Shared content-addressed storage for explicit pulls and package execution.
fn cache_artifact(
    client: &RegistryClient,
    artifact: &Artifact,
    force: bool,
) -> Result<PathBuf, CliError> {
    validate_digest(&artifact.digest)?;
    let directory = config_path()?
        .parent()
        .expect("config parent")
        .join("images");
    fs::create_dir_all(&directory)
        .map_err(|error| registry_error("cannot create image cache", error))?;
    let path = directory.join(format!("{}.wasm", artifact.digest.replace(':', "-")));
    if let Ok(bytes) = fs::read(&path) {
        if !force
            && bytes.len() as u64 == artifact.size
            && format!("sha256:{}", hex::encode(Sha256::digest(&bytes))) == artifact.digest
        {
            return Ok(path);
        }
    }
    eprintln!("Downloading {} ({})", artifact.name, artifact.digest);
    download_artifact(client, artifact, &path, true)?;
    Ok(path)
}

fn parse_pull_options(arguments: &[OsString]) -> Result<PullOptions, CliError> {
    let mut positionals = Vec::new();
    let mut registry = None;
    let mut artifact = None;
    let mut force = false;
    let mut index = 0;
    while index < arguments.len() {
        let value = arguments[index].to_string_lossy();
        match value.as_ref() {
            "--force" => {
                force = true;
                index += 1;
            }
            "--output" | "-o" => {
                return Err(CliError::usage(
                    "pull stores images in the managed image cache; remove -o/--output and run the package by name",
                ));
            }
            "--registry" | "--artifact" => {
                let target = arguments
                    .get(index + 1)
                    .ok_or_else(|| CliError::usage(format!("missing value for {value}")))?
                    .to_string_lossy()
                    .into_owned();
                match value.as_ref() {
                    "--registry" => registry = Some(target),
                    "--artifact" => artifact = Some(target),
                    _ => unreachable!(),
                }
                index += 2;
            }
            option if option.starts_with('-') => {
                return Err(CliError::usage(format!("unknown pull option {option:?}")));
            }
            _ => {
                positionals.push(arguments[index].clone());
                index += 1;
            }
        }
    }
    let [reference] = positionals.as_slice() else {
        return Err(CliError::usage(
            "usage: wasmd pull <namespace/package[:version]> [OPTIONS]",
        ));
    };
    Ok(PullOptions {
        reference: reference.to_string_lossy().into_owned(),
        registry,
        artifact,
        force,
    })
}

fn read_login_token(token_stdin: bool) -> Result<String, CliError> {
    let token = if token_stdin {
        let mut token = String::new();
        io::stdin()
            .read_to_string(&mut token)
            .map_err(|error| CliError::input(format!("cannot read token from stdin: {error}")))?;
        token
    } else if let Ok(token) = env::var(TOKEN_ENV) {
        token
    } else if io::stdin().is_terminal() {
        rpassword::prompt_password("Registry token: ")
            .map_err(|error| CliError::input(format!("cannot read registry token: {error}")))?
    } else {
        return Err(CliError::usage(
            "no interactive terminal; pass --token-stdin or WASMD_REGISTRY_TOKEN",
        ));
    };
    let token = token.trim().to_owned();
    if token.is_empty() {
        return Err(CliError::usage("registry token cannot be empty"));
    }
    Ok(token)
}

fn inspect_wasm(path: &Path) -> Result<(String, u64, &'static str), CliError> {
    let mut file = File::open(path)
        .map_err(|error| CliError::input(format!("{}: {error}", path.display())))?;
    let size = file
        .metadata()
        .map_err(|error| CliError::input(format!("{}: {error}", path.display())))?
        .len();
    let mut header_bytes = [0_u8; 8];
    file.read_exact(&mut header_bytes).map_err(|error| {
        CliError::input(format!("{} is not a Wasm binary: {error}", path.display()))
    })?;
    if &header_bytes[..4] != b"\0asm" {
        return Err(CliError::input(format!(
            "{} is not a WebAssembly binary",
            path.display()
        )));
    }
    let kind = if header_bytes[4..] == [0x0d, 0x00, 0x01, 0x00] {
        "component"
    } else if header_bytes[4..] == [0x01, 0x00, 0x00, 0x00] {
        "core-module"
    } else {
        return Err(CliError::input(format!(
            "{} has an unsupported WebAssembly encoding version",
            path.display()
        )));
    };
    file.rewind()
        .map_err(|error| CliError::input(format!("{}: {error}", path.display())))?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0_u8; 1024 * 1024];
    loop {
        let read = file
            .read(&mut buffer)
            .map_err(|error| CliError::input(format!("{}: {error}", path.display())))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok((
        format!("sha256:{}", hex::encode(hasher.finalize())),
        size,
        kind,
    ))
}

fn download_artifact(
    client: &RegistryClient,
    artifact: &Artifact,
    output: &Path,
    force: bool,
) -> Result<(), CliError> {
    validate_digest(&artifact.digest)?;
    if output.exists() && !force {
        return Err(CliError::input(format!(
            "{} already exists; pass --force to replace it",
            output.display()
        )));
    }
    if let Some(parent) = output
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        fs::create_dir_all(parent)
            .map_err(|error| CliError::input(format!("{}: {error}", parent.display())))?;
    }
    let file_name = output
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or("module.wasm");
    let temporary = output.with_file_name(format!(".{file_name}.part-{}", std::process::id()));
    if let Err(error) = download_to_temporary(client, artifact, &temporary) {
        let _ = fs::remove_file(&temporary);
        return Err(error);
    }
    if output.exists() {
        fs::remove_file(output)
            .map_err(|error| CliError::input(format!("{}: {error}", output.display())))?;
    }
    fs::rename(&temporary, output)
        .map_err(|error| CliError::input(format!("{}: {error}", output.display())))
}

fn download_to_temporary(
    client: &RegistryClient,
    artifact: &Artifact,
    temporary: &Path,
) -> Result<(), CliError> {
    let mut response = RegistryClient::send(
        client.request(Method::GET, &format!("/v1/blobs/{}", artifact.digest)),
    )?;
    let mut file = File::create(temporary)
        .map_err(|error| CliError::input(format!("{}: {error}", temporary.display())))?;
    let mut hasher = Sha256::new();
    let mut size = 0_u64;
    let mut buffer = vec![0_u8; 1024 * 1024];
    loop {
        let read = response
            .read(&mut buffer)
            .map_err(|error| registry_error("blob download failed", error))?;
        if read == 0 {
            break;
        }
        size = size
            .checked_add(
                u64::try_from(read).map_err(|error| registry_error("blob is too large", error))?,
            )
            .ok_or_else(|| registry_message("blob size overflow"))?;
        hasher.update(&buffer[..read]);
        file.write_all(&buffer[..read])
            .map_err(|error| CliError::input(format!("{}: {error}", temporary.display())))?;
    }
    file.flush()
        .and_then(|()| file.sync_all())
        .map_err(|error| CliError::input(format!("{}: {error}", temporary.display())))?;
    let actual = format!("sha256:{}", hex::encode(hasher.finalize()));
    if actual != artifact.digest {
        return Err(integrity_error(format!(
            "download digest mismatch: expected {}, got {actual}",
            artifact.digest
        )));
    }
    if size != artifact.size {
        return Err(integrity_error(format!(
            "download size mismatch: expected {}, got {size}",
            artifact.size
        )));
    }
    Ok(())
}

fn select_artifact<'a>(
    artifacts: &'a [Artifact],
    requested: Option<&str>,
) -> Result<&'a Artifact, CliError> {
    if let Some(requested) = requested {
        return artifacts
            .iter()
            .find(|artifact| artifact.name == requested)
            .ok_or_else(|| registry_message(format!("artifact {requested:?} was not found")));
    }
    artifacts
        .iter()
        .find(|artifact| artifact.name == "module")
        .or_else(|| {
            artifacts.iter().find(|artifact| {
                artifact.media_type == "application/wasm"
                    || matches!(artifact.kind.as_str(), "core-module" | "component")
            })
        })
        .ok_or_else(|| registry_message("package has no runnable Wasm artifact"))
}

fn validate_manifest_identity(
    reference: &PackageReference,
    envelope: &ManifestEnvelope,
) -> Result<(), CliError> {
    if envelope.manifest.namespace != reference.namespace
        || envelope.manifest.name != reference.name
        || envelope.record.version != envelope.manifest.version
        || reference
            .version
            .as_ref()
            .is_some_and(|version| version != &envelope.manifest.version)
    {
        return Err(integrity_error(
            "registry response does not match the requested package reference",
        ));
    }
    Ok(())
}

fn selected_registry(explicit: Option<&str>, reference: Option<&str>) -> Result<String, CliError> {
    if let (Some(explicit), Some(reference)) = (explicit, reference) {
        let explicit = normalize_registry(explicit)?;
        let reference = normalize_registry(reference)?;
        if explicit != reference {
            return Err(CliError::usage(
                "registry in package reference differs from --registry",
            ));
        }
        return Ok(explicit);
    }
    if let Some(registry) = explicit.or(reference) {
        return normalize_registry(registry);
    }
    normalize_registry(DEFAULT_REGISTRY)
}

fn selected_token(registry: &str, config: &RegistryConfig) -> Option<String> {
    env::var(TOKEN_ENV)
        .ok()
        .filter(|token| !token.is_empty())
        .or_else(|| config.auths.get(registry).map(|auth| auth.token.clone()))
}

fn parse_reference(value: &str, require_version: bool) -> Result<PackageReference, CliError> {
    let last_slash = value.rfind('/');
    let version_separator = value
        .rfind(':')
        .filter(|position| last_slash.is_some_and(|slash| *position > slash));
    let (path, version) = version_separator.map_or((value, None), |position| {
        (&value[..position], Some(value[position + 1..].to_owned()))
    });
    if require_version && version.as_deref().is_none_or(str::is_empty) {
        return Err(CliError::usage(
            "push reference must include a semantic version, for example demo/hello:1.0.0",
        ));
    }
    if version.as_deref().is_some_and(str::is_empty) {
        return Err(CliError::usage("package version cannot be empty"));
    }
    let parts = path.split('/').collect::<Vec<_>>();
    let (registry, namespace, name) = match parts.as_slice() {
        [namespace, name] => (None, *namespace, *name),
        [registry, namespace, name] if is_registry_host(registry) => {
            (Some((*registry).to_owned()), *namespace, *name)
        }
        _ => {
            return Err(CliError::usage(
                "package reference must be namespace/package[:version] or registry/namespace/package[:version]",
            ));
        }
    };
    validate_name("namespace", namespace)?;
    validate_name("package", name)?;
    Ok(PackageReference {
        registry,
        namespace: namespace.to_owned(),
        name: name.to_owned(),
        version,
    })
}

fn is_registry_host(value: &str) -> bool {
    value == "localhost" || value.contains('.') || value.contains(':')
}

fn validate_name(kind: &str, value: &str) -> Result<(), CliError> {
    let valid = (1..=64).contains(&value.len())
        && value.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'.' | b'_' | b'-')
        })
        && value
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
        && value
            .as_bytes()
            .last()
            .is_some_and(u8::is_ascii_alphanumeric);
    if valid {
        Ok(())
    } else {
        Err(CliError::usage(format!("invalid {kind} {value:?}")))
    }
}

fn validate_digest(digest: &str) -> Result<(), CliError> {
    let Some(hex) = digest.strip_prefix("sha256:") else {
        return Err(integrity_error("artifact digest must use sha256"));
    };
    if hex.len() != 64
        || !hex
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return Err(integrity_error("artifact digest is malformed"));
    }
    Ok(())
}

fn normalize_registry(value: &str) -> Result<String, CliError> {
    let value = value.trim().trim_end_matches('/');
    let value = if value.contains("://") {
        value.to_owned()
    } else {
        let scheme = if value == "localhost"
            || value.starts_with("localhost:")
            || value.starts_with("127.")
            || value.starts_with("[::1]")
        {
            "http"
        } else {
            "https"
        };
        format!("{scheme}://{value}")
    };
    let url = Url::parse(&value)
        .map_err(|error| CliError::usage(format!("invalid registry URL {value:?}: {error}")))?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || url.path() != "/"
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(CliError::usage(
            "registry must be an HTTP(S) origin without a path, query, or fragment",
        ));
    }
    Ok(value)
}

pub(crate) fn config_path() -> Result<PathBuf, CliError> {
    if let Some(directory) = env::var_os(CONFIG_DIRECTORY_ENV).filter(|value| !value.is_empty()) {
        return Ok(PathBuf::from(directory).join("config.json"));
    }
    env::var_os("USERPROFILE")
        .or_else(|| env::var_os("HOME"))
        .map(|home| PathBuf::from(home).join(".wasmd").join("config.json"))
        .ok_or_else(|| CliError::input("cannot locate the user configuration directory"))
}

fn load_config() -> Result<RegistryConfig, CliError> {
    let path = config_path()?;
    match fs::read(&path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map_err(|error| CliError::input(format!("{}: {error}", path.display()))),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(RegistryConfig::default()),
        Err(error) => Err(CliError::input(format!("{}: {error}", path.display()))),
    }
}

fn save_config(config: &RegistryConfig) -> Result<(), CliError> {
    let path = config_path()?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| CliError::input(format!("{}: {error}", parent.display())))?;
    }
    let bytes = serde_json::to_vec_pretty(config)
        .map_err(|error| CliError::input(format!("cannot serialize config: {error}")))?;
    let mut options = OpenOptions::new();
    options.create(true).truncate(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let mut file = options
        .open(&path)
        .map_err(|error| CliError::input(format!("{}: {error}", path.display())))?;
    file.write_all(&bytes)
        .and_then(|()| file.write_all(b"\n"))
        .and_then(|()| file.sync_all())
        .map_err(|error| CliError::input(format!("{}: {error}", path.display())))
}

fn check_response(response: Response) -> Result<Response, CliError> {
    if response.status().is_success() {
        return Ok(response);
    }
    let status = response.status();
    let body = response.text().unwrap_or_default();
    let message = serde_json::from_str::<Value>(&body)
        .ok()
        .and_then(|value| {
            value
                .pointer("/error/message")
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .unwrap_or_else(|| body.trim().to_owned());
    let message = if message.is_empty() {
        format!("registry returned {status}")
    } else {
        format!("registry returned {status}: {message}")
    };
    Err(CliError::new(
        if status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN {
            "WASMD_CLI_REGISTRY_AUTH"
        } else {
            "WASMD_CLI_REGISTRY"
        },
        "registry",
        message,
        EXIT_REGISTRY,
    ))
}

fn registry_error(context: &str, error: impl std::fmt::Display) -> CliError {
    registry_message(format!("{context}: {error}"))
}

fn registry_message(message: impl Into<String>) -> CliError {
    CliError::new("WASMD_CLI_REGISTRY", "registry", message, EXIT_REGISTRY)
}

fn integrity_error(message: impl Into<String>) -> CliError {
    CliError::new(
        "WASMD_CLI_REGISTRY_INTEGRITY",
        "integrity",
        message,
        EXIT_REGISTRY,
    )
}

#[cfg(test)]
mod tests {
    use super::{
        RegistryConfig, normalize_registry, parse_reference, selected_registry, validate_digest,
    };

    #[test]
    fn unqualified_packages_always_use_the_public_hub() {
        let config: RegistryConfig = serde_json::from_str(
            r#"{"default_registry":"https://old.example","auths":{"https://old.example":{"token":"saved-token"}}}"#,
        ).unwrap();
        assert!(config.auths.contains_key("https://old.example"));
        assert!(
            !serde_json::to_value(config)
                .unwrap()
                .as_object()
                .unwrap()
                .contains_key("default_registry")
        );
        let reference = parse_reference("demo/hello:0.1.0", false).unwrap();
        assert_eq!(
            selected_registry(None, reference.registry.as_deref()).unwrap(),
            "https://hub.wasmd.com"
        );
    }

    #[test]
    fn other_registries_require_an_explicit_origin_and_conflicts_are_rejected() {
        let reference = parse_reference("packages.example/demo/hello:0.1.0", false).unwrap();
        assert_eq!(
            selected_registry(None, reference.registry.as_deref()).unwrap(),
            "https://packages.example"
        );
        assert_eq!(
            selected_registry(Some("localhost:8080"), None).unwrap(),
            "http://localhost:8080"
        );
        assert_eq!(
            selected_registry(
                Some("https://packages.example/"),
                reference.registry.as_deref()
            )
            .unwrap(),
            "https://packages.example"
        );
        assert!(selected_registry(Some("other.example"), reference.registry.as_deref()).is_err());
    }

    #[test]
    fn parses_docker_style_and_native_references() {
        let local = parse_reference("localhost:8080/demo/hello:1.2.3", true).unwrap();
        assert_eq!(local.registry.as_deref(), Some("localhost:8080"));
        assert_eq!(local.namespace, "demo");
        assert_eq!(local.name, "hello");
        assert_eq!(local.version.as_deref(), Some("1.2.3"));

        let native = parse_reference("demo/hello", false).unwrap();
        assert!(native.registry.is_none());
        assert!(native.version.is_none());
        assert_eq!(
            normalize_registry("localhost:8080").unwrap(),
            "http://localhost:8080"
        );
    }

    #[test]
    fn rejects_ambiguous_references_and_bad_digests() {
        assert!(parse_reference("hello:1.0.0", true).is_err());
        assert!(parse_reference("demo/hello", true).is_err());
        assert!(validate_digest("sha256:not-a-digest").is_err());
    }
}
