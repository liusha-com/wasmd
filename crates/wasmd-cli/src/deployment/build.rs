//! Explicit Cargo builds for trusted local projects. Resolving or restoring a
//! deployment never invokes a compiler.
use super::{Mode, Options, manifest, source};
use crate::CliError;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
    fs::{self, File},
    io::Read as _,
    path::{Component, Path, PathBuf},
    process::{Command, Stdio},
    time::Instant,
};
use tempfile::NamedTempFile;

const HELP: &str = "\
Usage: wasmd build [-f FILE] [--target TARGET] [SERVICE...] [--json]

Build Rust services from wasmd.yaml in release mode.
--target overrides build.target for the selected services.
Targets: wasm32-wasip3 (default), wasm32-wasip2.
Without a manifest, build a single Cargo target into dist/.
Only build trusted projects. Cargo can execute native build scripts.";

const DEFAULT_TARGET: &str = "wasm32-wasip3";

fn validate_target(target: &str) -> Result<(), CliError> {
    match target {
        DEFAULT_TARGET | "wasm32-wasip2" => Ok(()),
        _ => Err(CliError::usage(format!(
            "unsupported build target {target:?}, expected wasm32-wasip3 or wasm32-wasip2"
        ))),
    }
}

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub(super) struct Settings {
    #[serde(skip_serializing_if = "Option::is_none")]
    context: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    target: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    bin: Option<String>,
    lib: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    default_features: Option<bool>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    features: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    locked: Option<bool>,
}

impl Settings {
    fn target(&self) -> &str {
        self.target.as_deref().unwrap_or(DEFAULT_TARGET)
    }

    pub(super) fn prepare(
        &mut self,
        source: &str,
        expand: impl Fn(&str) -> Result<String, CliError>,
    ) -> Result<(), CliError> {
        for value in self
            .context
            .iter_mut()
            .chain(&mut self.target)
            .chain(&mut self.bin)
            .chain(&mut self.features)
        {
            *value = expand(value)?;
        }
        validate_target(self.target())?;
        if self.lib && self.bin.is_some() {
            return Err(CliError::usage(
                "build.lib and build.bin are mutually exclusive",
            ));
        }
        if self
            .bin
            .as_deref()
            .is_some_and(|bin| !manifest::valid_name(bin))
            || self
                .features
                .iter()
                .any(|name| name.is_empty() || name.starts_with('-') || name.contains([',', ' ']))
        {
            return Err(CliError::usage("invalid Cargo binary or feature name"));
        }
        if source.contains("://")
            || crate::modules::is_reference(source)
            || Path::new(source)
                .components()
                .any(|part| !matches!(part, Component::Normal(_) | Component::CurDir))
        {
            return Err(CliError::usage(
                "build requires a local .wasm source within the project directory",
            ));
        }
        Ok(())
    }

    fn matches_target(&self, target: &serde_json::Value) -> bool {
        // Building a binary can also emit the package's cdylib, compiled
        // with the binary's features. Never publish that as the command.
        let kind = |name: &str| {
            target["kind"]
                .as_array()
                .is_some_and(|kinds| kinds.iter().any(|k| k == name))
        };
        if let Some(bin) = &self.bin {
            kind("bin") && target["name"].as_str() == Some(bin.as_str())
        } else {
            !self.lib || kind("cdylib")
        }
    }

    fn cargo(&self, base: &Path, json: bool) -> Result<PathBuf, CliError> {
        let context = base.join(self.context.as_deref().unwrap_or("."));
        let path = context.join("Cargo.toml");
        let manifest = path
            .canonicalize()
            .map_err(|err| CliError::input(format!("{}: {err}", path.display())))?;
        let mut cargo = Command::new("cargo");
        cargo.current_dir(&context).args([
            "build",
            "--release",
            "--target",
            self.target(),
            "--message-format=json-render-diagnostics",
        ]);
        if self
            .locked
            .unwrap_or_else(|| context.join("Cargo.lock").is_file())
        {
            cargo.arg("--locked");
        }
        if self.lib {
            cargo.arg("--lib");
        } else if let Some(bin) = &self.bin {
            cargo.arg("--bin").arg(bin);
        }
        if self.default_features == Some(false) {
            cargo.arg("--no-default-features");
        }
        if !self.features.is_empty() {
            cargo.arg("--features").arg(self.features.join(","));
        }
        // json-render-diagnostics reserves stdout for artifact discovery.
        // Let Cargo stream diagnostics and its native progress bar directly
        // to the terminal, except when the caller needs a single JSON error.
        if !json {
            cargo.stderr(Stdio::inherit());
        }
        let output = cargo.output().map_err(|err| {
            CliError::input(format!("cannot run cargo in {}: {err}", context.display()))
        })?;
        if !output.status.success() {
            let mut message = format!(
                "cargo build failed for {} ({})",
                self.target(),
                output.status
            );
            let diagnostics = String::from_utf8_lossy(&output.stderr);
            if !diagnostics.trim().is_empty() {
                message.push('\n');
                message.push_str(diagnostics.trim());
            }
            return Err(CliError::input(message));
        }
        // Cargo is the authority on artifact names and locations, including
        // custom target directories and libraries whose name differs from the package.
        let mut artifacts = BTreeSet::new();
        for line in output.stdout.split(|byte| *byte == b'\n') {
            let Ok(message) = serde_json::from_slice::<serde_json::Value>(line) else {
                continue;
            };
            if message["reason"] != "compiler-artifact"
                || message["profile"]["test"] == true
                || !self.matches_target(&message["target"])
            {
                continue;
            }
            let Some(origin) = message["manifest_path"].as_str() else {
                continue;
            };
            if fs::canonicalize(origin).as_ref().ok() != Some(&manifest) {
                continue;
            }
            for item in message["filenames"].as_array().into_iter().flatten() {
                if let Some(file) = item.as_str().filter(|s| {
                    Path::new(s)
                        .extension()
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("wasm"))
                }) {
                    artifacts.insert(PathBuf::from(file));
                }
            }
        }
        if artifacts.len() != 1 {
            return Err(CliError::input(format!(
                "expected one Wasm artifact from {}, found {}. Select build.bin or a cdylib with build.lib",
                manifest.display(),
                artifacts.len()
            )));
        }
        Ok(artifacts.pop_first().expect("one artifact"))
    }
}

#[derive(Serialize)]
pub(super) struct Artifact {
    service: String,
    path: PathBuf,
    sha256: String,
}

struct Staged {
    temp: NamedTempFile,
    info: Artifact,
}

fn stage(
    base: &Path,
    output: &Path,
    input: &Path,
    service: String,
    target: &str,
    expected: Option<&str>,
) -> Result<Staged, CliError> {
    let parent = output.parent().expect("Wasm output has a parent");
    // Check each ancestor before creating the next, including symlinks.
    let mut dir = base.to_path_buf();
    for component in parent
        .strip_prefix(base)
        .map_err(|err| CliError::input(err.to_string()))?
    {
        dir.push(component);
        if !dir.exists() {
            fs::create_dir(&dir)
                .map_err(|err| CliError::input(format!("{}: {err}", dir.display())))?;
        }
        if !dir.canonicalize().map_err(io_error)?.starts_with(base) {
            return Err(CliError::usage(
                "build output escapes the project directory",
            ));
        }
    }
    let mut file = File::open(input).map_err(io_error)?;
    let mut header = [0; 8];
    file.read_exact(&mut header).map_err(io_error)?;
    if !wasmd::is_component_binary(&header) {
        return Err(CliError::input(format!(
            "service {service}: expected a {target} component. Check Cargo's linker configuration"
        )));
    }
    let mut temp = NamedTempFile::new_in(parent).map_err(io_error)?;
    let digest = source::copy_wasm(header.as_slice().chain(file), temp.as_file_mut(), u64::MAX)?;
    if let Some(expected) = expected {
        if source::normalize_digest(expected)? != digest {
            return Err(CliError::input(format!(
                "service {service}: built Wasm SHA-256 mismatch (got {digest})"
            )));
        }
    }
    Ok(Staged {
        temp,
        info: Artifact {
            service,
            path: output.to_owned(),
            sha256: digest,
        },
    })
}

fn io_error(err: impl std::fmt::Display) -> CliError {
    CliError::input(format!("cannot stage Wasm artifact: {err}"))
}

impl Staged {
    fn publish(self) -> Result<Artifact, CliError> {
        self.temp.persist(&self.info.path).map_err(|err| {
            CliError::input(format!(
                "cannot publish {}: {err}",
                self.info.path.display()
            ))
        })?;
        Ok(self.info)
    }
}

struct Progress {
    json: bool,
    current: usize,
    total: usize,
    started: Instant,
}

impl Progress {
    fn new(services: usize, json: bool) -> Self {
        Self {
            json,
            current: 0,
            // Compile and stage each service, then publish all artifacts together.
            total: services * 2 + 1,
            started: Instant::now(),
        }
    }

    fn step<T>(
        &mut self,
        label: impl std::fmt::Display,
        run: impl FnOnce() -> Result<T, CliError>,
    ) -> Result<T, CliError> {
        if self.json {
            return run();
        }
        self.current += 1;
        let step = format!("[{}/{}]", self.current, self.total);
        eprintln!("{step} {label}");
        let start = Instant::now();
        let result = run();
        let status = if result.is_ok() { "DONE" } else { "ERROR" };
        eprintln!("{step} {status} {:.2}s", start.elapsed().as_secs_f64());
        result
    }

    fn publish(mut self, staged: Vec<Staged>) -> Result<Vec<Artifact>, CliError> {
        if staged.is_empty() {
            return Ok(Vec::new());
        }
        let artifacts = self.step("Publishing Wasm artifacts", || {
            staged.into_iter().map(Staged::publish).collect()
        })?;
        if !self.json {
            eprintln!(
                "[+] Build complete in {:.2}s",
                self.started.elapsed().as_secs_f64()
            );
        }
        Ok(artifacts)
    }
}

pub(super) fn compile(
    path: &Path,
    services: BTreeMap<String, manifest::Service>,
    selected: &[String],
    json: bool,
) -> Result<Vec<Artifact>, CliError> {
    let base = path.parent().expect("absolute manifest");
    for name in selected {
        if services.get(name).is_none_or(|s| s.build.is_none()) {
            return Err(CliError::usage(format!(
                "no build configured for service {name}"
            )));
        }
    }
    let mut outputs = BTreeSet::new();
    let mut plans = Vec::new();
    for (name, service) in services {
        if !selected.is_empty() && !selected.contains(&name) {
            continue;
        }
        let Some(build) = service.build else { continue };
        let output = base.join(&service.source);
        if !outputs.insert(output.clone()) {
            return Err(CliError::usage(format!(
                "multiple builds target {}",
                output.display()
            )));
        }
        plans.push((name, build, output, service.sha256));
    }
    // Capture each artifact immediately because a second Cargo invocation
    // with different features may overwrite the first output in target/.
    let mut progress = Progress::new(plans.len(), json);
    let mut staged = Vec::with_capacity(plans.len());
    for (name, settings, output, pin) in plans {
        let target = settings.target();
        let input = progress
            .step(
                format_args!("Building {name} for {target} (release)"),
                || settings.cargo(base, json),
            )
            .map_err(|mut error| {
                error.message = format!("service {name}: {}", error.message);
                error
            })?;
        staged.push(progress.step(
            format_args!("Validating and staging {}", output.display()),
            || stage(base, &output, &input, name, target, pin.as_deref()),
        )?);
    }
    progress.publish(staged)
}

pub(crate) fn command(arguments: &[OsString], json: bool) -> Result<String, CliError> {
    let mut flags = Vec::new();
    let mut target = None;
    let mut selected = Vec::new();
    let mut args = arguments.iter();
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--help" | "-h") => return Ok(HELP.into()),
            Some("-f" | "--file") => {
                flags.push(arg.clone());
                flags.push(args.next().ok_or_else(|| CliError::usage(HELP))?.clone());
            }
            Some("--target") if target.is_none() => {
                let value = args
                    .next()
                    .and_then(|arg| arg.to_str())
                    .ok_or_else(|| CliError::usage(HELP))?;
                validate_target(value)?;
                target = Some(value.to_owned());
            }
            Some(name) if manifest::valid_name(name) => selected.push(name.to_owned()),
            _ => return Err(CliError::usage(HELP)),
        }
    }
    let options = Options::parse(&flags, Mode::FileOnly)?;
    let artifacts = if flags.is_empty()
        && selected.is_empty()
        && !options.file.try_exists().map_err(io_error)?
    {
        let base = fs::canonicalize(".").map_err(io_error)?;
        let mut progress = Progress::new(1, json);
        let settings = Settings {
            target,
            ..Settings::default()
        };
        let input = progress.step(
            format_args!("Building Cargo project for {} (release)", settings.target()),
            || settings.cargo(&base, json),
        )?;
        let name = input
            .file_stem()
            .expect("Cargo artifact")
            .to_string_lossy()
            .into_owned();
        let output = base
            .join("dist")
            .join(input.file_name().expect("Cargo artifact"));
        let staged = progress.step(
            format_args!("Validating and staging {}", output.display()),
            || stage(&base, &output, &input, name, settings.target(), None),
        )?;
        progress.publish(vec![staged])?
    } else {
        let path = options.manifest()?;
        let mut services = manifest::builds(&path, false)?;
        if let Some(target) = target {
            for settings in services.values_mut().filter_map(|s| s.build.as_mut()) {
                settings.target = Some(target.clone());
            }
        }
        let output = compile(&path, services, &selected, json)?;
        if output.is_empty() {
            return Err(CliError::usage(
                "manifest contains no services with a build section",
            ));
        }
        output
    };
    Ok(serde_json::json!({"command":"build","artifacts":artifacts}).to_string())
}
