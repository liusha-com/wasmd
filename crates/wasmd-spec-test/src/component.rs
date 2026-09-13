//! WebAssembly Component Model reference-test harness with explicit execution profiles.

use super::{CaseResult, FileReport, SuiteReport};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use wasmd::{AsyncExecutor, CanonicalValue, ComponentInstance, ComponentLinker, Engine, Store};
use wast::component::WastVal;
use wast::parser::{self, ParseBuffer};
use wast::{QuoteWatTest, Wast, WastArg, WastDirective, WastExecute, WastInvoke, WastRet, Wat};

/// Locked Component Model reference revision used by M15.
pub const COMPONENT_MODEL_REVISION: &str = "d98a0c4553fba25d707810777a589bf17a068db6";

/// Component reference-test execution profile.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ComponentSuiteProfile {
    /// Stable non-async Component Model directives.
    Synchronous,
    /// Upstream native-async directives under `test/async`.
    Async,
}

/// Runs every non-async, non-upstream-NYI reference test below `root`.
///
/// # Errors
///
/// Returns an I/O or WAST parsing failure. Individual directive failures are retained in
/// the returned report rather than aborting the suite.
pub fn run_component_suite(root: impl AsRef<Path>) -> Result<SuiteReport, String> {
    run_component_suite_profile(root, ComponentSuiteProfile::Synchronous)
}

/// Runs the selected Component Model reference-test profile.
///
/// # Errors
///
/// Returns an I/O or WAST parsing failure. Directive failures remain in the report.
pub fn run_component_suite_profile(
    root: impl AsRef<Path>,
    profile: ComponentSuiteProfile,
) -> Result<SuiteReport, String> {
    run_component_suite_profile_filtered(root, profile, None)
}

/// Runs the selected Component Model reference-test profile, optionally retaining only paths
/// whose normalized relative name contains `filter`.
///
/// # Errors
///
/// Returns an I/O or WAST parsing failure. Directive failures remain in the report.
pub fn run_component_suite_profile_filtered(
    root: impl AsRef<Path>,
    profile: ComponentSuiteProfile,
    filter: Option<&str>,
) -> Result<SuiteReport, String> {
    run_component_suite_with_backend(root, profile, filter, wasmd::ExecutionBackend::Interpreter)
}

/// Runs a Component Model profile with an explicitly selected Core execution backend.
///
/// # Errors
/// Returns source/parse failures; directive failures remain in the report.
pub fn run_component_suite_with_backend(
    root: impl AsRef<Path>,
    profile: ComponentSuiteProfile,
    filter: Option<&str>,
    backend: wasmd::ExecutionBackend,
) -> Result<SuiteReport, String> {
    let root = root.as_ref();
    let nyi = read_nyi(root)?;
    let mut paths = Vec::new();
    collect_wast(root, &nyi, &mut paths)?;
    paths.retain(|path| {
        let async_file = path
            .components()
            .any(|component| component.as_os_str() == "async");
        let selected_profile = async_file == (profile == ComponentSuiteProfile::Async);
        let selected_filter = filter.is_none_or(|filter| {
            path.strip_prefix(root)
                .unwrap_or(path)
                .to_string_lossy()
                .replace('\\', "/")
                .contains(filter)
        });
        selected_profile && selected_filter
    });
    paths.sort();
    if paths.is_empty() {
        return Err("no Component Model tests matched the selected profile/filter".into());
    }
    let mut files = Vec::with_capacity(paths.len());
    for path in paths {
        let source = fs::read_to_string(&path).map_err(|error| error.to_string())?;
        files.push(run_source_with_backend(&path, profile, &source, backend)?);
    }
    Ok(SuiteReport { files })
}

fn read_nyi(root: &Path) -> Result<Vec<PathBuf>, String> {
    let path = root.join("nyi.txt");
    if !path.exists() {
        return Ok(Vec::new());
    }
    let source =
        fs::read_to_string(&path).map_err(|error| format!("{}: {error}", path.display()))?;
    Ok(source
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(|line| root.join(line.trim_start_matches("./")))
        .collect())
}

fn collect_wast(directory: &Path, nyi: &[PathBuf], paths: &mut Vec<PathBuf>) -> Result<(), String> {
    for entry in
        fs::read_dir(directory).map_err(|error| format!("{}: {error}", directory.display()))?
    {
        let path = entry.map_err(|error| error.to_string())?.path();
        if path.is_dir() {
            collect_wast(&path, nyi, paths)?;
        } else if path
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("wast"))
            && !nyi.iter().any(|nyi| nyi == &path)
        {
            paths.push(path);
        }
    }
    Ok(())
}

#[cfg(test)]
fn run_source(
    path: &Path,
    profile: ComponentSuiteProfile,
    source: &str,
) -> Result<FileReport, String> {
    run_source_with_backend(path, profile, source, wasmd::ExecutionBackend::Interpreter)
}

fn run_source_with_backend(
    path: &Path,
    profile: ComponentSuiteProfile,
    source: &str,
    backend: wasmd::ExecutionBackend,
) -> Result<FileReport, String> {
    let mut lexer = wast::lexer::Lexer::new(source);
    lexer.allow_confusing_unicode(true);
    let buffer = ParseBuffer::new_with_lexer(lexer).map_err(|error| error.to_string())?;
    let Wast { directives } =
        parser::parse::<Wast<'_>>(&buffer).map_err(|error| error.to_string())?;
    let mut runner = ComponentRunner::new(profile, backend);
    let mut cases = Vec::with_capacity(directives.len());
    let mut deferred_context = false;
    let mut timed_out_context = false;
    let async_file = path
        .components()
        .any(|component| component.as_os_str() == "async");
    let locked_dispute_source = normative_source_matches(path, source);
    for directive in directives {
        let line = directive.span().linecol_in(source).0 + 1;
        let kind = directive_kind(&directive);
        if async_file && profile == ComponentSuiteProfile::Synchronous {
            cases.push(CaseResult {
                line,
                directive: kind,
                failure: Some("[deferred M17 async/GC] upstream async profile".into()),
            });
            continue;
        }
        let boundary = matches!(
            kind,
            "component" | "component_definition" | "component_instance"
        );
        if (deferred_context || timed_out_context) && !boundary {
            cases.push(CaseResult {
                line,
                directive: kind,
                failure: Some(if timed_out_context {
                    "depends on an async directive that exceeded the runner deadline".into()
                } else {
                    "[deferred M17 async/GC] depends on a deferred component".into()
                }),
            });
            continue;
        }
        let failure = runner.run(directive).err();
        timed_out_context = failure
            .as_deref()
            .is_some_and(|failure| failure.contains("runner deadline"));
        let deferred = profile == ComponentSuiteProfile::Synchronous
            && failure.as_deref().is_some_and(is_async_profile_error);
        deferred_context = if boundary { deferred } else { deferred_context };
        let failure = failure.map(|failure| {
            if profile == ComponentSuiteProfile::Async {
                if let Some(reason) = normative_dispute(path, line, &failure, locked_dispute_source)
                {
                    return format!("[disputed normative-prose] {reason}: {failure}");
                }
            }
            if deferred {
                format!("[deferred M17 async/GC] {failure}")
            } else {
                failure
            }
        });
        cases.push(CaseResult {
            line,
            directive: kind,
            failure,
        });
    }
    Ok(FileReport {
        path: path.to_owned(),
        cases,
    })
}

/// Exact conflicts accepted for the locked M17.8 revision. Matching both the
/// path/line and observed normative behavior prevents a changed failure from
/// being silently reclassified after an upstream or runtime change.
fn normative_dispute(
    path: &Path,
    line: usize,
    failure: &str,
    locked_source: bool,
) -> Option<&'static str> {
    if !locked_source {
        return None;
    }
    let file = path.file_name()?.to_str()?;
    let normalized = path.to_string_lossy().replace('\\', "/");
    let expected_suffix = format!("/test/async/{file}");
    if normalized != format!("test/async/{file}") && !normalized.ends_with(&expected_suffix) {
        return None;
    }
    let memory_option = failure.contains("task.return memory or string encoding");
    let poisoned_cascade = failure.contains("cannot enter component instance");
    if file == "big-interleaving-test.wast" {
        const DIRECT: &[usize] = &[863, 934, 1417, 1469, 1603];
        const CASCADE: &[usize] = &[
            873, 884, 896, 906, 946, 964, 1024, 1058, 1104, 1132, 1160, 1206, 1256, 1288, 1344,
            1392, 1427, 1481, 1491, 1504, 1520, 1533, 1544, 1555, 1568, 1584, 1614, 1633, 1644,
        ];
        if DIRECT.contains(&line) && memory_option {
            return Some("task.return option identity follows CanonicalABI canon_task_return");
        }
        if CASCADE.contains(&line) && poisoned_cascade {
            return Some(
                "dependent assertion follows a normative task.return trap and instance poisoning",
            );
        }
    }
    if file == "cross-abi-calls.wast" && [491, 495].contains(&line) && memory_option {
        return Some("task.return option identity follows CanonicalABI canon_task_return");
    }
    if file == "cancel-stream.wast" && line == 202 && failure.contains("unreachable") {
        return Some("a pending COMPLETED event takes precedence over cancellation");
    }
    if file == "dont-block-start.wast" && line == 24 && failure.contains("unreachable") {
        return Some("an immediately executable async callee traps before it blocks");
    }
    if file == "trap-if-block-and-sync.wast"
        && [
            287, 289, 291, 293, 295, 315, 317, 319, 321, 323, 325, 327, 329, 331,
        ]
        .contains(&line)
        && (failure.contains("unreachable")
            || failure.contains("deadlock detected")
            || failure.contains("unknown handle index"))
    {
        return Some("ready work and argument guards precede an actual synchronous block");
    }
    if file == "trap-on-reenter.wast"
        && [65, 86, 110].contains(&line)
        && (failure.contains("unreachable") || failure.contains("expected a trap"))
    {
        return Some("parent/child donut reentry follows ComponentInstance.entering_set");
    }
    None
}

fn normative_source_matches(path: &Path, source: &str) -> bool {
    let Some(file) = path.file_name().and_then(|file| file.to_str()) else {
        return false;
    };
    let expected = match file {
        "big-interleaving-test.wast" => {
            "63a0002de42ee9c92c779904935da2530860f4f2e7ccc9970233769d5e6fa98b"
        }
        "cancel-stream.wast" => "dc263e6e4d922073d8c8bbcd5bf3d4abca72417fb2d1c0a0da9ad696b7cc4d15",
        "cross-abi-calls.wast" => {
            "32a9b35490c7f3ca8191ddd9d812810d9d0b70d67b50b97e10f75a72bfd8b85e"
        }
        "dont-block-start.wast" => {
            "1307825cd82ecb3f3cf3dd3d7eaee7ae6143cd28bc62bb867eb0332510f8a91f"
        }
        "trap-if-block-and-sync.wast" => {
            "1285ae51f57649b42ae7d73f12ab75f1d31e4f655f0c9a8f11b94bea3d2af685"
        }
        "trap-on-reenter.wast" => {
            "8c6f080b113256ec7a682ccea7591b245830b8722925c617b0cca5e48fd1fc92"
        }
        _ => return false,
    };
    // Git checkouts may materialize CRLF on Windows. Hash the canonical LF
    // source so the locked policy is portable without accepting content edits.
    let canonical = source.replace("\r\n", "\n");
    format!("{:x}", Sha256::digest(canonical.as_bytes())) == expected
}

fn is_async_profile_error(error: &str) -> bool {
    error.contains("outside synchronous")
        || error.contains("TaskReturn")
        || error.contains("ContextGet")
        || error.contains("Backpressure")
        || error.contains("async/GC")
}

fn directive_kind(directive: &WastDirective<'_>) -> &'static str {
    match directive {
        WastDirective::Module(_) => "component",
        WastDirective::ModuleDefinition(_) => "component_definition",
        WastDirective::ModuleInstance { .. } => "component_instance",
        WastDirective::AssertMalformed { .. } | WastDirective::AssertMalformedCustom { .. } => {
            "assert_malformed"
        }
        WastDirective::AssertInvalid { .. } | WastDirective::AssertInvalidCustom { .. } => {
            "assert_invalid"
        }
        WastDirective::Invoke(_) => "invoke",
        WastDirective::AssertReturn { .. } => "assert_return",
        WastDirective::AssertTrap { .. } => "assert_trap",
        WastDirective::AssertUnlinkable { .. } => "assert_unlinkable",
        WastDirective::Register { .. } => "register",
        WastDirective::AssertExhaustion { .. } => "assert_exhaustion",
        WastDirective::AssertException { .. } => "assert_exception",
        WastDirective::AssertSuspension { .. } => "assert_suspension",
        WastDirective::Thread(_) => "thread",
        WastDirective::Wait { .. } => "wait",
    }
}

struct ComponentRunner {
    profile: ComponentSuiteProfile,
    engine: Engine,
    executor: AsyncExecutor,
    store: Store,
    current: Option<ComponentInstance>,
    named: HashMap<String, ComponentInstance>,
    definitions: HashMap<String, Vec<u8>>,
    current_definition: Option<Vec<u8>>,
    retained: Vec<ComponentInstance>,
}

impl ComponentRunner {
    fn new(profile: ComponentSuiteProfile, backend: wasmd::ExecutionBackend) -> Self {
        let engine = Engine::new(&wasmd::Config::new().with_execution_backend(backend));
        let store = engine.new_store();
        Self {
            profile,
            engine,
            executor: AsyncExecutor::default(),
            store,
            current: None,
            named: HashMap::new(),
            definitions: HashMap::new(),
            current_definition: None,
            retained: Vec::new(),
        }
    }

    #[allow(clippy::too_many_lines)]
    fn run(&mut self, directive: WastDirective<'_>) -> Result<(), String> {
        match directive {
            WastDirective::Module(mut component) => {
                self.current = None;
                let name = component.name().map(|name| name.name().to_owned());
                let bytes = component.encode().map_err(|error| error.to_string())?;
                let instance = self.instantiate(&bytes)?;
                if let Some(name) = name {
                    self.named.insert(name, instance.clone());
                }
                self.retained.push(instance.clone());
                self.current = Some(instance);
                Ok(())
            }
            WastDirective::ModuleDefinition(mut component) => {
                let name = component.name().map(|name| name.name().to_owned());
                let bytes = component.encode().map_err(|error| error.to_string())?;
                if let Some(name) = name {
                    self.definitions.insert(name, bytes.clone());
                }
                self.current_definition = Some(bytes);
                Ok(())
            }
            WastDirective::ModuleInstance {
                instance, module, ..
            } => {
                self.current = None;
                let bytes = match module {
                    Some(module) => {
                        self.definitions
                            .get(module.name())
                            .cloned()
                            .ok_or_else(|| {
                                format!("unknown component definition ${}", module.name())
                            })?
                    }
                    None => self
                        .current_definition
                        .clone()
                        .ok_or("no current component definition")?,
                };
                let value = self.instantiate(&bytes)?;
                if let Some(name) = instance {
                    self.named.insert(name.name().to_owned(), value.clone());
                }
                self.retained.push(value.clone());
                self.current = Some(value);
                Ok(())
            }
            WastDirective::Invoke(invoke) => self.invoke(&invoke).map(|_| ()),
            WastDirective::AssertReturn { exec, results, .. } => {
                let actual = self.execute(exec)?;
                if actual.len() != results.len() {
                    return Err(format!(
                        "expected {} results, got {}",
                        results.len(),
                        actual.len()
                    ));
                }
                for (actual, expected) in actual.iter().zip(&results) {
                    let WastRet::Component(expected) = expected else {
                        return Err("Core result used in a component assertion".into());
                    };
                    let expected = canonical_value(expected)?;
                    if !canonical_values_equal(actual, &expected) {
                        return Err(format!("expected {expected:?}, got {actual:?}"));
                    }
                }
                Ok(())
            }
            WastDirective::AssertTrap { exec, message, .. } => {
                let result = self.execute(exec);
                match result {
                    Ok(_) => Err("expected a trap".into()),
                    Err(error)
                        if !runner_failure(&error)
                            && (self.profile == ComponentSuiteProfile::Synchronous
                                || error.contains(message)) =>
                    {
                        Ok(())
                    }
                    Err(error) => Err(format!("expected trap {message:?}, got {error}")),
                }
            }
            WastDirective::AssertMalformed { mut module, .. }
            | WastDirective::AssertMalformedCustom { mut module, .. } => match module.to_test() {
                Err(_) => Ok(()),
                Ok(QuoteWatTest::Text(text)) => {
                    let source = std::str::from_utf8(&text).map_err(|error| error.to_string())?;
                    wasmd_text::encode(source)
                        .map_or(Ok(()), |_| Err("component encoded successfully".into()))
                }
                Ok(QuoteWatTest::Binary(bytes)) => self
                    .engine
                    .compile_component(bytes)
                    .map_or(Ok(()), |_| Err("component decoded successfully".into())),
            },
            WastDirective::AssertInvalid { mut module, .. }
            | WastDirective::AssertInvalidCustom { mut module, .. } => {
                let bytes = module
                    .encode()
                    .map_err(|error| format!("invalid component failed text encoding: {error}"))?;
                self.engine
                    .compile_component(bytes)
                    .map_or(Ok(()), |_| Err("component validated successfully".into()))
            }
            WastDirective::AssertUnlinkable { mut module, .. } => {
                let bytes = module.encode().map_err(|error| error.to_string())?;
                match self.instantiate(&bytes) {
                    Ok(_) => Err("component linked successfully".into()),
                    Err(error) if runner_failure(&error) => Err(error),
                    Err(_) => Ok(()),
                }
            }
            WastDirective::Register { .. } => {
                Err("component registration is outside the synchronous profile".into())
            }
            WastDirective::AssertExhaustion { call, message, .. } => match self.invoke(&call) {
                Err(error) if error.contains(message) && !runner_failure(&error) => Ok(()),
                Err(error) => Err(format!("expected exhaustion {message:?}, got {error}")),
                Ok(_) => Err("expected exhaustion".into()),
            },
            WastDirective::AssertException { .. }
            | WastDirective::AssertSuspension { .. }
            | WastDirective::Thread(_)
            | WastDirective::Wait { .. } => {
                Err("directive is outside the synchronous component profile".into())
            }
        }
    }

    fn instantiate(&mut self, bytes: &[u8]) -> Result<ComponentInstance, String> {
        if !wasmd::is_component_binary(bytes) {
            return Err("reference directive is not a component".into());
        }
        let component = self
            .engine
            .compile_component(bytes)
            .map_err(|error| error.to_string())?;
        let engine = self.engine.clone();
        let store = std::mem::take(&mut self.store);
        let call = self.executor.execute(store, move |store| {
            engine
                .instantiate_component(&component, &ComponentLinker::new(), store)
                .map_err(|error| wasmd::Trap::Host(error.to_string()))
        });
        let deadline = Instant::now() + Duration::from_secs(2);
        while !call.is_finished() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(1));
        }
        if !call.is_finished() {
            call.cancel();
            drop(call);
            self.store = self.engine.new_store();
            self.current = None;
            self.named.clear();
            return Err("async component instantiation exceeded the 2s runner deadline".into());
        }
        let (store, result) = call.wait().into_parts();
        self.store = store;
        result.map_err(|error| error.to_string())
    }

    fn select(&self, name: Option<wast::token::Id<'_>>) -> Result<ComponentInstance, String> {
        match name {
            Some(name) => self
                .named
                .get(name.name())
                .cloned()
                .ok_or_else(|| format!("unknown component ${}", name.name())),
            None => self
                .current
                .clone()
                .ok_or("no current component instance".into()),
        }
    }

    fn invoke(&mut self, invoke: &WastInvoke<'_>) -> Result<Vec<CanonicalValue>, String> {
        let instance = self.select(invoke.module)?;
        let arguments = invoke
            .args
            .iter()
            .map(|argument| match argument {
                WastArg::Component(value) => canonical_value(value),
                _ => Err("Core argument used in a component invocation".into()),
            })
            .collect::<Result<Vec<_>, _>>()?;
        let store = std::mem::take(&mut self.store);
        let call = instance
            .invoke_async(&self.executor, store, invoke.name, arguments)
            .map_err(|error| {
                let (store, error) = error.into_parts();
                self.store = store;
                error.to_string()
            })?;
        let deadline = Instant::now() + Duration::from_secs(2);
        while !call.is_finished() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(1));
        }
        if !call.is_finished() {
            call.cancel();
            drop(call);
            // An asynchronous directive owns its Store until it cooperatively observes
            // cancellation. Do not turn a conformance failure into an unbounded runner hang:
            // isolate the abandoned invocation and continue with a clean Store.
            self.store = self.engine.new_store();
            self.current = None;
            self.named.clear();
            return Err("async component directive exceeded the 2s runner deadline".into());
        }
        let (store, result) = call.wait().into_parts();
        self.store = store;
        result
            .map(|value| value.into_iter().collect())
            .map_err(|error| error.to_string())
    }

    fn execute(&mut self, execute: WastExecute<'_>) -> Result<Vec<CanonicalValue>, String> {
        match execute {
            WastExecute::Invoke(invoke) => self.invoke(&invoke),
            WastExecute::Wat(mut wat) => match &mut wat {
                Wat::Component(_) => {
                    let bytes = wat.encode().map_err(|error| error.to_string())?;
                    self.instantiate(&bytes).map(|_| Vec::new())
                }
                Wat::Module(_) => Err("Core module execute used in component suite".into()),
            },
            WastExecute::Get { .. } => Err("Core global get used in component suite".into()),
        }
    }
}

fn runner_failure(error: &str) -> bool {
    error.contains("runner deadline")
        || error.contains("outside synchronous")
        // "unsupported callback code" is a specified guest trap, not an
        // unimplemented runtime feature. Keep all other unsupported failures.
        || (error.contains("unsupported")
            && !error.ends_with("component execution error: unsupported callback code"))
        || error.contains("no current component")
        || error.contains("unknown component")
        || error.contains("missing component")
}

#[cfg(test)]
#[path = "component_tests.rs"]
mod tests;

#[allow(clippy::too_many_lines)]
fn canonical_value(value: &WastVal<'_>) -> Result<CanonicalValue, String> {
    Ok(match value {
        WastVal::Bool(value) => CanonicalValue::Bool(*value),
        WastVal::U8(value) => CanonicalValue::U8(*value),
        WastVal::S8(value) => CanonicalValue::S8(*value),
        WastVal::U16(value) => CanonicalValue::U16(*value),
        WastVal::S16(value) => CanonicalValue::S16(*value),
        WastVal::U32(value) => CanonicalValue::U32(*value),
        WastVal::S32(value) => CanonicalValue::S32(*value),
        WastVal::U64(value) => CanonicalValue::U64(*value),
        WastVal::S64(value) => CanonicalValue::S64(*value),
        WastVal::F32(value) => CanonicalValue::F32(f32::from_bits(value.bits)),
        WastVal::F64(value) => CanonicalValue::F64(f64::from_bits(value.bits)),
        WastVal::Char(value) => CanonicalValue::Char(*value),
        WastVal::String(value) => CanonicalValue::String((*value).to_owned()),
        WastVal::List(values) => CanonicalValue::List(
            values
                .iter()
                .map(canonical_value)
                .collect::<Result<_, _>>()?,
        ),
        WastVal::Record(fields) => CanonicalValue::Record(
            fields
                .iter()
                .map(|(name, value)| Ok(((*name).to_owned(), canonical_value(value)?)))
                .collect::<Result<_, String>>()?,
        ),
        WastVal::Tuple(values) => CanonicalValue::Tuple(
            values
                .iter()
                .map(canonical_value)
                .collect::<Result<_, _>>()?,
        ),
        WastVal::Variant(case, payload) => CanonicalValue::Variant {
            case: (*case).to_owned(),
            payload: payload
                .as_deref()
                .map(canonical_value)
                .transpose()?
                .map(Box::new),
        },
        WastVal::Enum(case) => CanonicalValue::Enum((*case).to_owned()),
        WastVal::Option(payload) => CanonicalValue::Option(
            payload
                .as_deref()
                .map(canonical_value)
                .transpose()?
                .map(Box::new),
        ),
        WastVal::Result(result) => match result {
            Ok(payload) => CanonicalValue::Result {
                ok: true,
                payload: payload
                    .as_deref()
                    .map(canonical_value)
                    .transpose()?
                    .map(Box::new),
            },
            Err(payload) => CanonicalValue::Result {
                ok: false,
                payload: payload
                    .as_deref()
                    .map(canonical_value)
                    .transpose()?
                    .map(Box::new),
            },
        },
        WastVal::Flags(flags) => {
            CanonicalValue::Flags(flags.iter().map(|flag| (*flag).to_owned()).collect())
        }
    })
}

fn canonical_values_equal(left: &CanonicalValue, right: &CanonicalValue) -> bool {
    match (left, right) {
        (CanonicalValue::F32(left), CanonicalValue::F32(right)) => {
            left.to_bits() == right.to_bits()
        }
        (CanonicalValue::F64(left), CanonicalValue::F64(right)) => {
            left.to_bits() == right.to_bits()
        }
        _ => left == right,
    }
}
