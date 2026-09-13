//! Runner for the official WebAssembly Core `*.wast` conformance suite.

#![forbid(unsafe_code)]

pub mod component;
pub mod threads;

use std::{
    collections::{BTreeMap, HashMap},
    fmt::Write as _,
    fs,
    path::{Path, PathBuf},
};
use wasmd::{Config, Engine, ExecutionBackend};
use wasmd_runtime::{
    Extern, ExternReference, GcKind, GlobalHandle, Instance, Linker, MemoryHandle, RuntimeConfig,
    Store, TableHandle, Trap, Value,
};
use wasmd_types::{
    FunctionType, GlobalType, IndexType, Limits, MemoryType, Mutability, NumberType, ReferenceType,
    TableType, ValueType,
};
use wast::core::{NanPattern, V128Pattern, WastArgCore, WastRetCore};
use wast::parser::{self, ParseBuffer};
use wast::token::Index;
use wast::{QuoteWatTest, Wast, WastArg, WastDirective, WastExecute, WastInvoke, WastRet, Wat};

/// The outcome of one WAST directive.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CaseResult {
    /// One-based source line.
    pub line: usize,
    /// Stable directive category.
    pub directive: &'static str,
    /// Failure text, or `None` when the directive passed.
    pub failure: Option<String>,
}

/// Results for one WAST file.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FileReport {
    /// Input path.
    pub path: PathBuf,
    /// Directive results in source order.
    pub cases: Vec<CaseResult>,
}

impl FileReport {
    /// Returns the number of passing directives.
    #[must_use]
    pub fn passed(&self) -> usize {
        self.cases
            .iter()
            .filter(|case| case.failure.is_none())
            .count()
    }
    /// Returns the number of directives explicitly deferred to a later profile.
    #[must_use]
    pub fn deferred(&self) -> usize {
        self.cases
            .iter()
            .filter(|case| {
                case.failure
                    .as_deref()
                    .is_some_and(|failure| failure.starts_with("[deferred "))
            })
            .count()
    }
    /// Returns directives whose locked fixture contradicts the normative prose.
    #[must_use]
    pub fn disputed(&self) -> usize {
        self.cases
            .iter()
            .filter(|case| {
                case.failure
                    .as_deref()
                    .is_some_and(|failure| failure.starts_with("[disputed normative-prose]"))
            })
            .count()
    }
    /// Returns the number of failing directives.
    #[must_use]
    pub fn failed(&self) -> usize {
        self.cases.len() - self.passed() - self.deferred() - self.disputed()
    }
}

/// Aggregated conformance report. The harness deliberately has no skip state.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SuiteReport {
    /// Per-file reports.
    pub files: Vec<FileReport>,
}

impl SuiteReport {
    /// Number of WAST files.
    #[must_use]
    pub fn file_count(&self) -> usize {
        self.files.len()
    }
    /// Number of passing directives.
    #[must_use]
    pub fn passed(&self) -> usize {
        self.files.iter().map(FileReport::passed).sum()
    }
    /// Number of failing directives.
    #[must_use]
    pub fn failed(&self) -> usize {
        self.files.iter().map(FileReport::failed).sum()
    }
    /// Number of directives explicitly assigned to a later milestone.
    #[must_use]
    pub fn deferred(&self) -> usize {
        self.files.iter().map(FileReport::deferred).sum()
    }
    /// Number of exact, revision-pinned fixture/prose conflicts.
    #[must_use]
    pub fn disputed(&self) -> usize {
        self.files.iter().map(FileReport::disputed).sum()
    }
    /// Produces a Markdown report grouped by file and assertion kind.
    #[must_use]
    pub fn markdown(&self) -> String {
        self.markdown_named("Core")
    }

    /// Produces a Markdown report with a caller-selected suite name.
    #[must_use]
    pub fn markdown_named(&self, suite: &str) -> String {
        let mut text = String::new();
        let _ = writeln!(text, "# wasmd {suite} conformance report\n");
        let _ = writeln!(
            text,
            "- Files: {}\n- Passed directives: {}\n- Failed directives: {}\n- Disputed directives: {}\n- Deferred directives: {}\n- Skipped directives: 0\n",
            self.file_count(),
            self.passed(),
            self.failed(),
            self.disputed(),
            self.deferred()
        );
        let _ = writeln!(
            text,
            "| File | Passed | Failed | Disputed | Deferred |\n|---|---:|---:|---:|---:|"
        );
        for file in &self.files {
            let _ = writeln!(
                text,
                "| {} | {} | {} | {} | {} |",
                file.path.display(),
                file.passed(),
                file.failed(),
                file.disputed(),
                file.deferred()
            );
        }
        let mut directives = BTreeMap::<&str, (usize, usize)>::new();
        let mut features = BTreeMap::<&str, (usize, usize)>::new();
        for file in &self.files {
            let feature = feature_name(&file.path);
            let entry = features.entry(feature).or_default();
            entry.0 += file.passed();
            entry.1 += file.failed();
            for case in &file.cases {
                if case.failure.as_deref().is_some_and(|failure| {
                    failure.starts_with("[deferred ")
                        || failure.starts_with("[disputed normative-prose]")
                }) {
                    continue;
                }
                let entry = directives.entry(case.directive).or_default();
                if case.failure.is_none() {
                    entry.0 += 1;
                } else {
                    entry.1 += 1;
                }
            }
        }
        let _ = writeln!(
            text,
            "\n## By feature\n\n| Feature | Passed | Failed |\n|---|---:|---:|"
        );
        for (feature, (passed, failed)) in features {
            let _ = writeln!(text, "| {feature} | {passed} | {failed} |");
        }
        let _ = writeln!(
            text,
            "\n## By directive\n\n| Directive | Passed | Failed |\n|---|---:|---:|"
        );
        for (directive, (passed, failed)) in directives {
            let _ = writeln!(text, "| `{directive}` | {passed} | {failed} |");
        }
        write_cases(
            &mut text,
            &self.files,
            "Normative prose disputes",
            |error| error.starts_with("[disputed normative-prose]"),
        );
        write_cases(&mut text, &self.files, "Failures", |error| {
            !error.starts_with("[deferred ") && !error.starts_with("[disputed normative-prose]")
        });
        text
    }
}

fn write_cases(
    text: &mut String,
    files: &[FileReport],
    title: &str,
    select: impl Fn(&str) -> bool,
) {
    let select = &select;
    let cases = files.iter().flat_map(move |file| {
        file.cases.iter().filter_map(move |case| {
            case.failure
                .as_deref()
                .filter(|error| select(error))
                .map(|error| (file, case, error))
        })
    });
    let mut wrote_header = false;
    for (file, case, error) in cases {
        if !wrote_header {
            let _ = writeln!(text, "\n## {title}\n");
            wrote_header = true;
        }
        let _ = writeln!(
            text,
            "- `{}`:{} `{}`: {}",
            file.path.display(),
            case.line,
            case.directive,
            error
        );
    }
}

fn feature_name(path: &Path) -> &'static str {
    for component in path
        .components()
        .filter_map(|part| part.as_os_str().to_str())
    {
        match component {
            "bulk-memory" => return "bulk-memory",
            "exceptions" => return "exceptions",
            "gc" => return "gc/function-references",
            "memory64" => return "memory64",
            "multi-memory" => return "multi-memory",
            "relaxed-simd" => return "relaxed-simd",
            "simd" => return "simd",
            _ => {}
        }
    }
    "core"
}

/// Runs all `.wast` files recursively below `root` in lexical path order.
///
/// # Errors
///
/// Returns an error when the root cannot be traversed or a script cannot be executed.
pub fn run_suite(root: impl AsRef<Path>) -> Result<SuiteReport, String> {
    run_suite_with_backend(root, ExecutionBackend::Interpreter).map(|(report, _)| report)
}

/// Static definition coverage accumulated across modules compiled by a Core suite.
/// Counts compilation events, not unique sources or executed instructions.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CoreBackendCoverage {
    /// Whole-function native definitions (subject to Store-policy fallback).
    pub native: usize,
    /// Definitions mixing native arithmetic and interpreter instructions.
    pub hybrid: usize,
    /// Definitions with no native instructions.
    pub interpreted: usize,
    /// Available native arithmetic instruction sites.
    pub native_sites: usize,
}

impl CoreBackendCoverage {
    fn add(&mut self, other: &Self) {
        self.native += other.native;
        self.hybrid += other.hybrid;
        self.interpreted += other.interpreted;
        self.native_sites += other.native_sites;
    }
}

/// Runs Core conformance through the selected embedding backend, including fallback.
///
/// # Errors
/// Returns filesystem, parsing, worker or backend initialization errors.
pub fn run_suite_with_backend(
    root: impl AsRef<Path>,
    backend: ExecutionBackend,
) -> Result<(SuiteReport, CoreBackendCoverage), String> {
    let mut paths = Vec::new();
    collect_wast(root.as_ref(), &mut paths)?;
    paths.sort();
    let mut files = Vec::new();
    let mut coverage = CoreBackendCoverage::default();
    for path in paths {
        let (report, counts) = run_file_with_backend(&path, backend)
            .map_err(|error| format!("{}: {error}", path.display()))?;
        coverage.add(&counts);
        files.push(report);
    }
    Ok((SuiteReport { files }, coverage))
}

fn collect_wast(path: &Path, output: &mut Vec<PathBuf>) -> Result<(), String> {
    if path.is_file() {
        if path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("wast"))
        {
            output.push(path.to_owned());
        }
        return Ok(());
    }
    for entry in fs::read_dir(path).map_err(|error| format!("{}: {error}", path.display()))? {
        collect_wast(&entry.map_err(|error| error.to_string())?.path(), output)?;
    }
    Ok(())
}

/// Runs one WAST script. Parse errors are returned because no directive can be recovered.
///
/// # Errors
///
/// Returns an error when the file cannot be read, parsed, or its worker thread fails.
pub fn run_file(path: impl AsRef<Path>) -> Result<FileReport, String> {
    run_file_with_backend(path.as_ref(), ExecutionBackend::Interpreter).map(|(report, _)| report)
}

fn run_file_with_backend(
    path: &Path,
    backend: ExecutionBackend,
) -> Result<(FileReport, CoreBackendCoverage), String> {
    let path = path.to_owned();
    std::thread::Builder::new()
        .name("wasmd-wast".into())
        .stack_size(64 * 1024 * 1024)
        .spawn(move || run_file_on_worker(&path, backend))
        .map_err(|error| format!("failed to create WAST worker: {error}"))?
        .join()
        .map_err(|_| "WAST worker panicked".to_owned())?
}

fn run_file_on_worker(
    path: &Path,
    backend: ExecutionBackend,
) -> Result<(FileReport, CoreBackendCoverage), String> {
    let source =
        fs::read_to_string(path).map_err(|error| format!("{}: {error}", path.display()))?;
    let mut lexer = wast::lexer::Lexer::new(&source);
    lexer.allow_confusing_unicode(true);
    let buffer = ParseBuffer::new_with_lexer(lexer).map_err(|error| error.to_string())?;
    let Wast { directives } =
        parser::parse::<Wast<'_>>(&buffer).map_err(|error| error.to_string())?;
    let mut runner = Runner::new(backend)?;
    let mut cases = Vec::with_capacity(directives.len());
    for directive in directives {
        let line = directive.span().linecol_in(&source).0 + 1;
        let kind = directive_kind(&directive);
        if std::env::var_os("WASMD_SPEC_TRACE").is_some() {
            eprintln!("{}:{line} {kind}", path.display());
        }
        cases.push(CaseResult {
            line,
            directive: kind,
            failure: runner.run(directive).err(),
        });
    }
    Ok((
        FileReport {
            path: path.to_owned(),
            cases,
        },
        runner.coverage,
    ))
}

fn directive_kind(d: &WastDirective<'_>) -> &'static str {
    match d {
        WastDirective::Module(_) => "module",
        WastDirective::ModuleDefinition(_) => "module_definition",
        WastDirective::ModuleInstance { .. } => "module_instance",
        WastDirective::AssertMalformed { .. } => "assert_malformed",
        WastDirective::AssertInvalid { .. } => "assert_invalid",
        WastDirective::AssertInvalidCustom { .. } => "assert_invalid_custom",
        WastDirective::Register { .. } => "register",
        WastDirective::Invoke(_) => "invoke",
        WastDirective::AssertTrap { .. } => "assert_trap",
        WastDirective::AssertReturn { .. } => "assert_return",
        WastDirective::AssertExhaustion { .. } => "assert_exhaustion",
        WastDirective::AssertUnlinkable { .. } => "assert_unlinkable",
        WastDirective::AssertException { .. } => "assert_exception",
        WastDirective::AssertSuspension { .. } => "assert_suspension",
        WastDirective::Thread(_) => "thread",
        WastDirective::Wait { .. } => "wait",
        WastDirective::AssertMalformedCustom { .. } => "assert_malformed_custom",
    }
}

struct Runner {
    engine: Engine,
    coverage: CoreBackendCoverage,
    store: Store,
    linker: Linker,
    current: Option<Instance>,
    named: HashMap<String, Instance>,
    definitions: HashMap<String, Vec<u8>>,
    current_definition: Option<Vec<u8>>,
    registrations: Vec<Instance>,
    instances: Vec<Instance>,
    thread_context: Option<threads::ThreadContext>,
}

impl Runner {
    fn new(backend: ExecutionBackend) -> Result<Self, String> {
        Self::with_features(backend, wasmd::WasmFeatures::CORE_3)
    }

    fn with_features(
        backend: ExecutionBackend,
        features: wasmd::WasmFeatures,
    ) -> Result<Self, String> {
        // Keep the historical bounded guest-call policy for exhaustion assertions.
        // Core calls now use explicit frames; decoding/validation still use the
        // worker's native stack for recursively structured input.
        let engine = Engine::new(
            &Config::new()
                .with_execution_backend(backend)
                .with_wasm_features(features)
                .with_runtime_config(RuntimeConfig {
                    max_call_depth: 256,
                    ..RuntimeConfig::default()
                }),
        );
        let store = engine.new_store();
        let mut linker = Linker::new();
        install_spectest(&mut linker, &store)?;
        Ok(Self {
            engine,
            coverage: CoreBackendCoverage::default(),
            store,
            linker,
            current: None,
            named: HashMap::new(),
            definitions: HashMap::new(),
            current_definition: None,
            registrations: Vec::new(),
            instances: Vec::new(),
            thread_context: None,
        })
    }

    #[allow(clippy::too_many_lines)]
    fn run(&mut self, directive: WastDirective<'_>) -> Result<(), String> {
        match directive {
            WastDirective::Module(mut module) => {
                let name = module.name().map(|id| id.name().to_owned());
                let trace = std::env::var_os("WASMD_SPEC_TRACE").is_some();
                if trace {
                    eprintln!("  encode");
                }
                let bytes = module.encode().map_err(|error| error.to_string())?;
                if trace {
                    eprintln!("  instantiate {} bytes", bytes.len());
                }
                let instance = self.instantiate(&bytes)?;
                if let Some(name) = name {
                    self.named.insert(name, instance.clone());
                }
                self.instances.push(instance.clone());
                self.current = Some(instance);
                Ok(())
            }
            WastDirective::ModuleDefinition(mut module) => {
                let name = module.name().map(|id| id.name().to_owned());
                let bytes = module.encode().map_err(|error| error.to_string())?;
                if let Some(name) = name {
                    self.definitions.insert(name, bytes.clone());
                }
                self.current_definition = Some(bytes);
                Ok(())
            }
            WastDirective::ModuleInstance {
                instance, module, ..
            } => {
                let bytes = match module {
                    Some(module) => self
                        .definitions
                        .get(module.name())
                        .cloned()
                        .ok_or_else(|| format!("unknown module definition ${}", module.name()))?,
                    None => self
                        .current_definition
                        .clone()
                        .ok_or("no current module definition")?,
                };
                let value = self.instantiate(&bytes)?;
                if let Some(name) = instance {
                    self.named.insert(name.name().to_owned(), value.clone());
                }
                self.instances.push(value.clone());
                self.current = Some(value);
                Ok(())
            }
            WastDirective::Register { name, module, .. } => {
                let instance = self.select(module)?.clone();
                for (export, value) in instance.exports() {
                    self.linker.define(name, export, value);
                }
                self.registrations.push(instance);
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
                for (index, (actual, expected)) in actual.iter().zip(&results).enumerate() {
                    if !matches_ret(actual, expected, self.current.as_ref()) {
                        return Err(format!(
                            "result {index}: expected {expected:?}, got {actual:?}"
                        ));
                    }
                }
                Ok(())
            }
            WastDirective::AssertTrap { exec, message, .. } => {
                if self.thread_context.is_some() {
                    self.assert_threads_trap(exec, message)
                } else {
                    self.execute(exec)
                        .map_or(Ok(()), |_| Err("expected a trap".into()))
                }
            }
            WastDirective::AssertExhaustion { call, .. } => match self.invoke(&call) {
                Err(error) if error.contains("exhaust") || error.contains("stack") => Ok(()),
                Err(error) => Err(format!("expected exhaustion, got {error}")),
                Ok(_) => Err("expected exhaustion".into()),
            },
            WastDirective::AssertException { exec, .. } => match self.execute_trap(exec) {
                Some(Trap::UncaughtException(_)) => Ok(()),
                Some(trap) => Err(format!("expected exception, got {trap}")),
                None => Err("expected exception".into()),
            },
            WastDirective::AssertMalformed { mut module, .. }
            | WastDirective::AssertMalformedCustom { mut module, .. } => match module.to_test() {
                Err(_) => Ok(()),
                Ok(QuoteWatTest::Text(text)) => {
                    malformed_text(&text, &self.engine.config().decoder_config())
                }
                Ok(QuoteWatTest::Binary(bytes)) => wasmd_binary::decode_module_with_config(
                    &bytes,
                    self.engine.config().decoder_config(),
                )
                .map_or(Ok(()), |_| Err("module decoded successfully".into())),
            },
            WastDirective::AssertInvalid { mut module, .. }
            | WastDirective::AssertInvalidCustom { mut module, .. } => {
                let bytes = module
                    .encode()
                    .map_err(|error| format!("invalid module failed text encoding: {error}"))?;
                let decoded = wasmd_binary::decode_module_with_config(
                    &bytes,
                    self.engine.config().decoder_config(),
                )
                .map_err(|error| format!("invalid module was malformed: {error}"))?;
                wasmd_validation::validate_module_with_features(
                    &decoded,
                    self.engine.config().wasm_features(),
                )
                .map_or(Ok(()), |()| Err("module validated successfully".into()))
            }
            WastDirective::AssertUnlinkable { mut module, .. } => {
                let bytes = module.encode().map_err(|error| error.to_string())?;
                let compiled = self.compile(&bytes)?;
                self.engine
                    .instantiate(&compiled, &self.linker, &mut self.store)
                    .map_or(Ok(()), |_| Err("module linked successfully".into()))
            }
            WastDirective::Thread(thread) => self.spawn_script_thread(&thread),
            WastDirective::Wait { thread, .. } => self.join_script_thread(thread.name()),
            WastDirective::AssertSuspension { .. } => {
                Err("threads/stack-switching directive is outside Core profile".into())
            }
        }
    }

    fn instantiate(&mut self, bytes: &[u8]) -> Result<Instance, String> {
        let trace = std::env::var_os("WASMD_SPEC_TRACE").is_some();
        if trace {
            eprintln!("    decode");
        }
        let module = self.compile(bytes)?;
        if trace {
            eprintln!("    runtime");
        }
        let instance = self
            .engine
            .instantiate(&module, &self.linker, &mut self.store)
            .map_err(|error| error.to_string())?;
        self.instances.push(instance.clone());
        Ok(instance)
    }
    fn compile(&mut self, bytes: &[u8]) -> Result<wasmd::Module, String> {
        let module = self
            .engine
            .compile(bytes)
            .map_err(|error| error.to_string())?;
        let coverage = module.backend_coverage();
        self.coverage.add(&CoreBackendCoverage {
            native: coverage.native_functions(),
            hybrid: coverage.hybrid_functions(),
            interpreted: coverage.interpreted_functions(),
            native_sites: coverage.native_instruction_sites(),
        });
        Ok(module)
    }
    fn select(&self, name: Option<wast::token::Id<'_>>) -> Result<&Instance, String> {
        match name {
            Some(id) => self
                .named
                .get(id.name())
                .ok_or_else(|| format!("unknown module ${}", id.name())),
            None => self
                .current
                .as_ref()
                .ok_or_else(|| "no current module".into()),
        }
    }
    fn invoke(&mut self, invoke: &WastInvoke<'_>) -> Result<Vec<Value>, String> {
        let instance = self.select(invoke.module)?.clone();
        let arguments = invoke
            .args
            .iter()
            .map(arg_value)
            .collect::<Result<Vec<_>, _>>()?;
        instance
            .invoke(&mut self.store, invoke.name, &arguments)
            .map_err(|error| error.to_string())
    }
    fn execute(&mut self, exec: WastExecute<'_>) -> Result<Vec<Value>, String> {
        match exec {
            WastExecute::Invoke(invoke) => self.invoke(&invoke),
            WastExecute::Get { module, global, .. } => match self.select(module)?.export(global) {
                Some(Extern::Global(value)) => value
                    .get()
                    .map(|value| vec![value])
                    .map_err(|error| error.to_string()),
                _ => Err(format!("missing global export {global:?}")),
            },
            WastExecute::Wat(mut wat) => {
                let bytes = wat.encode().map_err(|error| error.to_string())?;
                self.instantiate(&bytes).map(|_| Vec::new())
            }
        }
    }
    fn execute_trap(&mut self, exec: WastExecute<'_>) -> Option<Trap> {
        let WastExecute::Invoke(invoke) = exec else {
            return None;
        };
        let instance = self.select(invoke.module).ok()?.clone();
        let arguments = invoke
            .args
            .iter()
            .map(arg_value)
            .collect::<Result<Vec<_>, _>>()
            .ok()?;
        instance
            .invoke(&mut self.store, invoke.name, &arguments)
            .err()
    }
}

fn malformed_text(text: &[u8], config: &wasmd_binary::DecoderConfig) -> Result<(), String> {
    let Ok(source) = std::str::from_utf8(text) else {
        return Ok(());
    };
    let mut lexer = wast::lexer::Lexer::new(source);
    lexer.allow_confusing_unicode(true);
    let Ok(buffer) = ParseBuffer::new_with_lexer(lexer) else {
        return Ok(());
    };
    let Ok(mut wat) = parser::parse::<Wat<'_>>(&buffer) else {
        return Ok(());
    };
    let Ok(bytes) = wat.encode() else {
        return Ok(());
    };
    wasmd_binary::decode_module_with_config(&bytes, *config).map_or(Ok(()), |_| {
        Err("quoted module parsed and decoded successfully".into())
    })
}

fn arg_value(argument: &WastArg<'_>) -> Result<Value, String> {
    let WastArg::Core(argument) = argument else {
        return Err("component argument in Core suite".into());
    };
    Ok(match argument {
        WastArgCore::I32(value) => Value::from_i32(*value),
        WastArgCore::I64(value) => Value::from_i64(*value),
        WastArgCore::F32(value) => Value::F32(value.bits),
        WastArgCore::F64(value) => Value::F64(value.bits),
        WastArgCore::V128(value) => Value::V128(value.to_le_bytes()),
        WastArgCore::RefExtern(value) => Value::ExternRef(Some(ExternReference::new(*value))),
        WastArgCore::RefHost(value) => Value::AnyExternRef(Some(ExternReference::new(*value))),
        WastArgCore::RefNull(heap) => null_for_heap(heap),
    })
}

fn null_for_heap(heap: &wast::core::HeapType<'_>) -> Value {
    let name = format!("{heap:?}");
    if name.contains("Extern") {
        Value::ExternRef(None)
    } else if name.contains("Func") {
        Value::FuncRef(None)
    } else if name.contains("Exn") {
        Value::ExnRef(None)
    } else {
        Value::GcRef(None)
    }
}

fn matches_ret(actual: &Value, expected: &WastRet<'_>, instance: Option<&Instance>) -> bool {
    let WastRet::Core(expected) = expected else {
        return false;
    };
    matches_ret_core(actual, expected, instance)
}

fn matches_ret_core(
    actual: &Value,
    expected: &WastRetCore<'_>,
    instance: Option<&Instance>,
) -> bool {
    match expected {
        WastRetCore::I32(value) => actual == &Value::from_i32(*value),
        WastRetCore::I64(value) => actual == &Value::from_i64(*value),
        WastRetCore::F32(pattern) => {
            matches!(actual, Value::F32(bits) if matches_f32(*bits, *pattern))
        }
        WastRetCore::F64(pattern) => {
            matches!(actual, Value::F64(bits) if matches_f64(*bits, pattern))
        }
        WastRetCore::V128(pattern) => {
            matches!(actual, Value::V128(bytes) if matches_v128(bytes, pattern))
        }
        WastRetCore::RefNull(_) => actual.is_null_reference(),
        WastRetCore::RefExtern(value) => {
            matches!(actual, Value::ExternRef(Some(reference)) | Value::AnyExternRef(Some(reference)) if value.is_none_or(|value| reference.downcast_ref::<u32>() == Some(&value)))
        }
        WastRetCore::RefHost(value) => {
            matches!(actual, Value::ExternRef(Some(reference)) | Value::AnyExternRef(Some(reference)) if reference.downcast_ref::<u32>() == Some(value))
        }
        WastRetCore::RefFunc(index) => match (actual, index) {
            (Value::FuncRef(Some(_)), None | Some(Index::Id(_))) => true,
            (Value::FuncRef(Some(actual)), Some(Index::Num(index, _))) => {
                instance
                    .and_then(|instance| instance.function(*index))
                    .as_ref()
                    == Some(actual)
            }
            _ => false,
        },
        WastRetCore::RefAny | WastRetCore::RefEq => {
            !actual.is_null_reference()
                && matches!(
                    actual,
                    Value::GcRef(_) | Value::I31(_) | Value::AnyExternRef(_)
                )
        }
        WastRetCore::RefArray => {
            matches!(actual, Value::GcRef(Some(reference)) if reference.kind() == GcKind::Array)
        }
        WastRetCore::RefStruct => {
            matches!(actual, Value::GcRef(Some(reference)) if reference.kind() == GcKind::Struct)
        }
        WastRetCore::RefI31 | WastRetCore::RefI31Shared => matches!(actual, Value::I31(_)),
        WastRetCore::Either(cases) => cases
            .iter()
            .any(|case| matches_ret_core(actual, case, instance)),
    }
}

fn matches_f32(bits: u32, pattern: NanPattern<wast::token::F32>) -> bool {
    match pattern {
        NanPattern::Value(value) => bits == value.bits,
        NanPattern::CanonicalNan => bits & 0x7fff_ffff == 0x7fc0_0000,
        NanPattern::ArithmeticNan => bits & 0x7fc0_0000 == 0x7fc0_0000,
    }
}
fn matches_f64(bits: u64, pattern: &NanPattern<wast::token::F64>) -> bool {
    match pattern {
        NanPattern::Value(value) => bits == value.bits,
        NanPattern::CanonicalNan => bits & 0x7fff_ffff_ffff_ffff == 0x7ff8_0000_0000_0000,
        NanPattern::ArithmeticNan => bits & 0x7ff8_0000_0000_0000 == 0x7ff8_0000_0000_0000,
    }
}
fn matches_v128(actual: &[u8; 16], pattern: &V128Pattern) -> bool {
    match pattern {
        V128Pattern::I8x16(values) => actual == &values.map(|value| value.to_ne_bytes()[0]),
        V128Pattern::I16x8(values) => actual
            .chunks_exact(2)
            .zip(values)
            .all(|(bytes, value)| bytes == value.to_le_bytes()),
        V128Pattern::I32x4(values) => actual
            .chunks_exact(4)
            .zip(values)
            .all(|(bytes, value)| bytes == value.to_le_bytes()),
        V128Pattern::I64x2(values) => actual
            .chunks_exact(8)
            .zip(values)
            .all(|(bytes, value)| bytes == value.to_le_bytes()),
        V128Pattern::F32x4(values) => actual.chunks_exact(4).zip(values).all(|(bytes, value)| {
            matches_f32(u32::from_le_bytes(bytes.try_into().expect("lane")), *value)
        }),
        V128Pattern::F64x2(values) => actual.chunks_exact(8).zip(values).all(|(bytes, value)| {
            matches_f64(u64::from_le_bytes(bytes.try_into().expect("lane")), value)
        }),
    }
}

#[allow(clippy::too_many_lines)]
fn install_spectest(linker: &mut Linker, store: &Store) -> Result<(), String> {
    fn ty(parameters: &[ValueType]) -> FunctionType {
        FunctionType {
            parameters: parameters.to_vec(),
            results: Vec::new(),
        }
    }
    let i32t = ValueType::Number(NumberType::I32);
    let i64t = ValueType::Number(NumberType::I64);
    let f32t = ValueType::Number(NumberType::F32);
    let f64t = ValueType::Number(NumberType::F64);
    for (name, parameters) in [
        ("print", vec![]),
        ("print_i32", vec![i32t]),
        ("print_i64", vec![i64t]),
        ("print_f32", vec![f32t]),
        ("print_f64", vec![f64t]),
        ("print_i32_f32", vec![i32t, f32t]),
        ("print_f64_f64", vec![f64t, f64t]),
    ] {
        linker.define_host_function("spectest", name, ty(&parameters), |_| Ok(Vec::new()));
    }
    let constant = |value_type| GlobalType {
        value_type,
        mutability: Mutability::Constant,
    };
    linker.define(
        "spectest",
        "global_i32",
        Extern::Global(
            GlobalHandle::new(constant(i32t), Value::I32(666)).map_err(|e| e.to_string())?,
        ),
    );
    linker.define(
        "spectest",
        "global_i64",
        Extern::Global(
            GlobalHandle::new(constant(i64t), Value::I64(666)).map_err(|e| e.to_string())?,
        ),
    );
    linker.define(
        "spectest",
        "global_f32",
        Extern::Global(
            GlobalHandle::new(constant(f32t), Value::F32(666.6_f32.to_bits()))
                .map_err(|e| e.to_string())?,
        ),
    );
    linker.define(
        "spectest",
        "global_f64",
        Extern::Global(
            GlobalHandle::new(constant(f64t), Value::F64(666.6_f64.to_bits()))
                .map_err(|e| e.to_string())?,
        ),
    );
    let limits = Limits::new(10, Some(20)).expect("valid spectest limits");
    linker.define(
        "spectest",
        "table",
        Extern::Table(
            TableHandle::new(
                TableType {
                    limits,
                    index_type: IndexType::I32,
                    element_type: ReferenceType::FUNC_REF,
                },
                store,
            )
            .map_err(|e| e.to_string())?,
        ),
    );
    linker.define(
        "spectest",
        "table64",
        Extern::Table(
            TableHandle::new(
                TableType {
                    limits,
                    index_type: IndexType::I64,
                    element_type: ReferenceType::FUNC_REF,
                },
                store,
            )
            .map_err(|e| e.to_string())?,
        ),
    );
    linker.define(
        "spectest",
        "memory",
        Extern::Memory(
            MemoryHandle::new(
                MemoryType {
                    limits: Limits::new(1, Some(2)).expect("valid"),
                    index_type: IndexType::I32,
                    shared: false,
                    page_size_log2: None,
                },
                store,
            )
            .map_err(|e| e.to_string())?,
        ),
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn runs_core_directives_without_skips() {
        let path = std::env::temp_dir().join("wasmd-m8-smoke.wast");
        fs::write(&path, r#"(module $m (func (export "add") (param i32 i32) (result i32) local.get 0 local.get 1 i32.add) (global (export "g") i32 (i32.const 7)))
(assert_return (invoke $m "add" (i32.const 2) (i32.const 3)) (i32.const 5))
(assert_return (get $m "g") (i32.const 7))
(assert_trap (module (func unreachable) (start 0)) "unreachable")
(assert_malformed (module quote "(module (func") "unexpected end")
(assert_invalid (module (func (result i32))) "type mismatch")"#).expect("write smoke script");
        let report = run_file(&path).expect("run smoke script");
        assert_eq!(
            report.failed(),
            0,
            "{}",
            SuiteReport {
                files: vec![report.clone()]
            }
            .markdown()
        );
        assert_eq!(report.disputed(), 0);
        #[cfg(feature = "cranelift")]
        {
            let (native, coverage) = run_file_with_backend(&path, ExecutionBackend::Cranelift)
                .expect("run native smoke script");
            assert_eq!(native, report);
            assert_eq!(coverage.native, 1);
            assert_eq!(coverage.native_sites, 1);
            assert_eq!(coverage.interpreted, 1);
        }
        fs::remove_file(path).ok();
    }
}
