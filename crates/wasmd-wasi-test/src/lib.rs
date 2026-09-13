//! Native runner for the official `WebAssembly/wasi-testsuite` Preview 1 corpus.

#![forbid(unsafe_code)]

use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fmt::Write as _,
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};
use wasmd::{Config, DecoderConfig, Engine, Linker, Trap, WasiCtx, add_wasi_to_linker};

const PREVIEW1_IMPORTS: [&str; 46] = [
    "args_get",
    "args_sizes_get",
    "clock_res_get",
    "clock_time_get",
    "environ_get",
    "environ_sizes_get",
    "fd_advise",
    "fd_allocate",
    "fd_close",
    "fd_datasync",
    "fd_fdstat_get",
    "fd_fdstat_set_flags",
    "fd_fdstat_set_rights",
    "fd_filestat_get",
    "fd_filestat_set_size",
    "fd_filestat_set_times",
    "fd_pread",
    "fd_prestat_dir_name",
    "fd_prestat_get",
    "fd_pwrite",
    "fd_read",
    "fd_readdir",
    "fd_renumber",
    "fd_seek",
    "fd_sync",
    "fd_tell",
    "fd_write",
    "path_create_directory",
    "path_filestat_get",
    "path_filestat_set_times",
    "path_link",
    "path_open",
    "path_readlink",
    "path_remove_directory",
    "path_rename",
    "path_symlink",
    "path_unlink_file",
    "poll_oneoff",
    "proc_exit",
    "proc_raise",
    "random_get",
    "sched_yield",
    "sock_accept",
    "sock_recv",
    "sock_send",
    "sock_shutdown",
];
const INTERNAL_EVIDENCE: [(&str, &str); 6] = [
    ("fd_datasync", "wasmd-wasi::extended_descriptor_operations"),
    ("fd_sync", "wasmd-wasi::extended_descriptor_operations"),
    (
        "proc_raise",
        "wasmd-wasi::proc_raise_validates_ignored_and_trapping_signals",
    ),
    (
        "sock_accept",
        "wasmd-wasi::explicitly_preopened_listener_accepts_and_enforces_open_limit",
    ),
    (
        "sock_recv",
        "wasmd-wasi::explicitly_preopened_stream_supports_recv_send_and_shutdown",
    ),
    (
        "sock_send",
        "wasmd-wasi::explicitly_preopened_stream_supports_recv_send_and_shutdown",
    ),
];
static RUN_ID: AtomicU64 = AtomicU64::new(0);

/// Outcome category for one upstream test module.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CaseStatus {
    /// Module executed and matched every declared expectation.
    Passed,
    /// Module executed but did not match its declared expectations.
    Failed,
    /// Module executed but the host OS denied a capability required by the test.
    HostLimited,
    /// Module requires an ABI import outside Wasmd's declared support profile.
    Unsupported,
}

/// Result for one upstream test module.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct CaseReport {
    /// Upstream suite name.
    pub suite: String,
    /// Wasm file path.
    pub path: PathBuf,
    /// Preview 1 imports declared by this module.
    pub imports: Vec<String>,
    /// Stable outcome category.
    pub status: CaseStatus,
    /// Unsupported imports or mismatch diagnostics.
    pub detail: Option<String>,
}

/// Aggregated Preview 1 conformance report. The harness has no skip state.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct SuiteReport {
    /// Exact upstream revision supplied by the caller.
    pub upstream_revision: String,
    /// Per-module results in lexical path order.
    pub cases: Vec<CaseReport>,
}

impl SuiteReport {
    /// Number of passing modules.
    #[must_use]
    pub fn passed(&self) -> usize {
        self.count(CaseStatus::Passed)
    }

    /// Number of failing modules.
    #[must_use]
    pub fn failed(&self) -> usize {
        self.count(CaseStatus::Failed)
    }

    /// Number of modules outside the declared support profile.
    #[must_use]
    pub fn unsupported(&self) -> usize {
        self.count(CaseStatus::Unsupported)
    }

    /// Number of executed modules blocked by a host OS capability.
    #[must_use]
    pub fn host_limited(&self) -> usize {
        self.count(CaseStatus::HostLimited)
    }

    fn count(&self, status: CaseStatus) -> usize {
        self.cases
            .iter()
            .filter(|case| case.status == status)
            .count()
    }

    /// Renders a human-readable, zero-skip Markdown report.
    #[must_use]
    pub fn markdown(&self) -> String {
        let mut output = String::new();
        let _ = writeln!(output, "# wasmd WASI Preview 1 conformance report\n");
        let _ = writeln!(output, "- Upstream revision: `{}`", self.upstream_revision);
        let _ = writeln!(output, "- Test modules: {}", self.cases.len());
        let _ = writeln!(output, "- Passed: {}", self.passed());
        let _ = writeln!(output, "- Failed: {}", self.failed());
        let _ = writeln!(output, "- Host-limited: {}", self.host_limited());
        let _ = writeln!(output, "- Unsupported profile: {}", self.unsupported());
        let _ = writeln!(output, "- Skipped: 0\n");
        let _ = writeln!(
            output,
            "| Suite | Test | Status | Detail |\n|---|---|---|---|"
        );
        for case in &self.cases {
            let test = case
                .path
                .file_stem()
                .and_then(|name| name.to_str())
                .unwrap_or("?");
            let detail = case
                .detail
                .as_deref()
                .unwrap_or("")
                .replace('|', "\\|")
                .replace('\n', " ");
            let _ = writeln!(
                output,
                "| {} | `{test}` | `{:?}` | {detail} |",
                case.suite.replace('|', "\\|"),
                case.status
            );
        }
        let _ = writeln!(
            output,
            "\n## Per-import matrix\n\n| Import | Profile | Upstream modules | Outcomes |\n|---|---|---:|---|"
        );
        for import in PREVIEW1_IMPORTS {
            let evidence = self
                .cases
                .iter()
                .filter(|case| case.imports.iter().any(|candidate| candidate == import))
                .collect::<Vec<_>>();
            let mut outcomes = BTreeMap::<String, usize>::new();
            for case in &evidence {
                *outcomes.entry(format!("{:?}", case.status)).or_default() += 1;
            }
            let outcomes = if outcomes.is_empty() {
                INTERNAL_EVIDENCE
                    .iter()
                    .find_map(|(candidate, test)| (*candidate == import).then_some(*test))
                    .map_or_else(
                        || "ABI registration only".to_owned(),
                        |test| format!("Internal executable: `{test}`"),
                    )
            } else {
                outcomes
                    .into_iter()
                    .map(|(status, count)| format!("{status}: {count}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            let _ = writeln!(
                output,
                "| `wasi_snapshot_preview1.{import}` | supported | {} | {outcomes} |",
                evidence.len()
            );
        }
        output
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct TestConfig {
    args: Vec<String>,
    env: BTreeMap<String, String>,
    root: Option<PathBuf>,
    exit_code: u32,
    stdout: Option<String>,
    stderr: Option<String>,
}

#[derive(Debug, Deserialize)]
struct Manifest {
    name: String,
    version: Option<String>,
}

/// Runs every official Preview 1 module found recursively below `root`.
///
/// # Errors
///
/// Returns an error when the corpus cannot be traversed or its metadata is invalid.
pub fn run_suite(
    root: impl AsRef<Path>,
    upstream_revision: impl Into<String>,
) -> Result<SuiteReport, String> {
    let mut suites = Vec::new();
    collect_suites(root.as_ref(), &mut suites)?;
    suites.sort_by(|left, right| left.0.cmp(&right.0));
    let engine = Engine::new(&Config::new().with_decoder_config(DecoderConfig {
        max_nesting_depth: 4_096,
        ..DecoderConfig::default()
    }));
    let mut cases = Vec::new();
    for (directory, manifest) in suites {
        let mut modules = fs::read_dir(&directory)
            .map_err(|error| format!("{}: {error}", directory.display()))?
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| {
                path.extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("wasm"))
            })
            .collect::<Vec<_>>();
        modules.sort();
        for module in modules {
            cases.push(run_case(&engine, &manifest.name, &module)?);
        }
    }
    Ok(SuiteReport {
        upstream_revision: upstream_revision.into(),
        cases,
    })
}

fn collect_suites(path: &Path, output: &mut Vec<(PathBuf, Manifest)>) -> Result<(), String> {
    if !path.is_dir() {
        return Err(format!("suite root is not a directory: {}", path.display()));
    }
    let manifest_path = path.join("manifest.json");
    if manifest_path.is_file() {
        let manifest: Manifest = read_json(&manifest_path)?;
        if manifest.version.as_deref() == Some("wasm32-wasip1") {
            output.push((path.to_owned(), manifest));
        }
        return Ok(());
    }
    for entry in fs::read_dir(path).map_err(|error| format!("{}: {error}", path.display()))? {
        let entry = entry.map_err(|error| error.to_string())?;
        if entry
            .file_type()
            .map_err(|error| error.to_string())?
            .is_dir()
        {
            collect_suites(&entry.path(), output)?;
        }
    }
    Ok(())
}

#[allow(clippy::too_many_lines)]
fn run_case(engine: &Engine, suite: &str, path: &Path) -> Result<CaseReport, String> {
    let bytes = fs::read(path).map_err(|error| format!("{}: {error}", path.display()))?;
    let module = engine
        .compile(bytes)
        .map_err(|error| format!("{}: {error}", path.display()))?;
    let imports = module
        .core()
        .imports
        .iter()
        .filter(|import| import.module == "wasi_snapshot_preview1")
        .map(|import| import.name.clone())
        .collect::<Vec<_>>();
    let config_path = path.with_extension("json");
    let config = if config_path.is_file() {
        read_json(&config_path)?
    } else {
        TestConfig::default()
    };
    let mut builder = WasiCtx::builder().arg(path.to_string_lossy().as_bytes());
    for argument in &config.args {
        builder = builder.arg(argument);
    }
    for (key, value) in &config.env {
        builder = builder.env(key, value);
    }
    #[cfg(windows)]
    if suite.contains("Rust") && !config.env.contains_key("ERRNO_MODE_WINDOWS") {
        builder = builder.env("ERRNO_MODE_WINDOWS", "1");
    }
    let scratch = if let Some(relative) = &config.root {
        let source = path
            .parent()
            .ok_or_else(|| format!("{} has no parent", path.display()))?
            .join(relative);
        let destination = std::env::temp_dir().join(format!(
            "wasmd-wasi-test-{}-{}",
            std::process::id(),
            RUN_ID.fetch_add(1, Ordering::Relaxed)
        ));
        copy_tree(&source, &destination)?;
        builder = builder.preopened_dir(&destination, "/");
        Some(destination)
    } else {
        None
    };
    let context = Arc::new(builder.build().map_err(|error| error.to_string())?);
    let mut linker = Linker::new();
    add_wasi_to_linker(&mut linker, &context);
    let mut store = engine.new_store();
    let execution = engine
        .instantiate(&module, &linker, &mut store)
        .map_err(|error| error.to_string())
        .and_then(|instance| {
            instance
                .invoke(&mut store, "_start", &[])
                .map(|_| 0)
                .or_else(|trap| match trap {
                    Trap::ProcessExit(status) => Ok(status),
                    other => Err(other.to_string()),
                })
        });
    if let Some(scratch) = scratch {
        let _ = fs::remove_dir_all(scratch);
    }
    let stdout = String::from_utf8_lossy(&context.stdout()).into_owned();
    let stderr = String::from_utf8_lossy(&context.stderr()).into_owned();
    let mismatch = match execution {
        Err(error) => Some(format!("trap: {error}; stderr: {stderr}")),
        Ok(status) if status != config.exit_code => Some(format!(
            "exit code: expected {}, got {status}; stderr: {stderr}",
            config.exit_code
        )),
        Ok(_)
            if config
                .stdout
                .as_ref()
                .is_some_and(|expected| *expected != stdout) =>
        {
            Some(format!(
                "stdout: expected {:?}, got {stdout:?}",
                config.stdout
            ))
        }
        Ok(_)
            if config
                .stderr
                .as_ref()
                .is_some_and(|expected| *expected != stderr) =>
        {
            Some(format!(
                "stderr: expected {:?}, got {stderr:?}",
                config.stderr
            ))
        }
        Ok(_) => None,
    };
    #[cfg(windows)]
    let status = if mismatch.as_ref().is_some_and(|detail| {
        detail.contains("code: 63")
            && (detail.contains("symlink") || detail.contains("create symlink"))
    }) {
        CaseStatus::HostLimited
    } else if mismatch.is_some() {
        CaseStatus::Failed
    } else {
        CaseStatus::Passed
    };
    #[cfg(not(windows))]
    let status = if mismatch.is_some() {
        CaseStatus::Failed
    } else {
        CaseStatus::Passed
    };
    Ok(CaseReport {
        suite: suite.to_owned(),
        path: path.to_owned(),
        imports,
        status,
        detail: mismatch,
    })
}

fn read_json<T: for<'de> Deserialize<'de>>(path: &Path) -> Result<T, String> {
    let contents =
        fs::read_to_string(path).map_err(|error| format!("{}: {error}", path.display()))?;
    serde_json::from_str(&contents).map_err(|error| format!("{}: {error}", path.display()))
}

fn copy_tree(source: &Path, destination: &Path) -> Result<(), String> {
    fs::create_dir_all(destination)
        .map_err(|error| format!("{}: {error}", destination.display()))?;
    for entry in fs::read_dir(source).map_err(|error| format!("{}: {error}", source.display()))? {
        let entry = entry.map_err(|error| error.to_string())?;
        let target = destination.join(entry.file_name());
        if entry
            .file_type()
            .map_err(|error| error.to_string())?
            .is_dir()
        {
            copy_tree(&entry.path(), &target)?;
        } else {
            fs::copy(entry.path(), &target)
                .map_err(|error| format!("{}: {error}", target.display()))?;
        }
    }
    Ok(())
}
