//! Explicit Threads WAST profile: real agents, isolated registries and bounded cleanup.
use super::{
    CaseResult, CoreBackendCoverage, FileReport, ParseBuffer, Runner, SuiteReport, WastDirective,
    WastExecute, collect_wast, directive_kind, parser,
};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::Path;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicUsize, Ordering},
    mpsc,
};
use std::thread::JoinHandle;
use std::time::Duration;
use wasmd::{CancellationHandle, ExecutionBackend, Instance, Trap, WasmFeature, WasmFeatures};

/// Upstream revision used by the M21 Threads acceptance gate.
pub const REVISION: &str = "cc535ada1aa21cfaa3cabf3ac73b89acef78a0a0";
/// Byte-exact source manifest (SHA-256, tab, relative filename).
pub const MANIFEST: &str = include_str!("../../../spec/threads-files.sha256");
/// Explicit profile; the default Core suite never enables these extensions implicitly.
pub const FEATURES: WasmFeatures = WasmFeatures::CORE_3
    .with(WasmFeature::SharedMemory)
    .with(WasmFeature::Atomics)
    .with(WasmFeature::AtomicWaitNotify);

type WorkerResult = Result<(Vec<CaseResult>, CoreBackendCoverage), String>;

// Parse explicit script directives even when the first keyword is `thread`/`wait`.
// wast's generic Wast shorthand detection otherwise treats these as module fields.
struct ThreadScript<'a>(Vec<WastDirective<'a>>);
impl<'a> parser::Parse<'a> for ThreadScript<'a> {
    fn parse(parser: parser::Parser<'a>) -> parser::Result<Self> {
        let mut directives = Vec::new();
        while !parser.is_empty() {
            directives.push(parser.parens(parser::Parser::parse)?);
        }
        Ok(Self(directives))
    }
}

struct Control {
    stopped: AtomicBool,
    agents: AtomicUsize,
    cancellations: Mutex<Vec<CancellationHandle>>,
}

impl Control {
    fn cancel(&self) {
        self.stopped.store(true, Ordering::Release);
        let handles = self
            .cancellations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        for cancellation in handles {
            cancellation.cancel();
        }
    }

    fn register(&self, cancellation: CancellationHandle) -> Result<(), String> {
        let mut handles = self
            .cancellations
            .lock()
            .map_err(|_| "agent cancellation lock poisoned")?;
        if self.stopped.load(Ordering::Acquire) {
            cancellation.cancel();
        }
        handles.push(cancellation);
        Ok(())
    }

    fn reserve_agent(&self) -> Result<(), String> {
        if self
            .agents
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |count| {
                (count < 64).then_some(count + 1)
            })
            .is_err()
        {
            return Err("Threads harness agent limit (64) exhausted".into());
        }
        Ok(())
    }
}

pub(super) struct ThreadContext {
    source: Arc<str>,
    path: Vec<usize>,
    index: usize,
    control: Arc<Control>,
    children: HashMap<String, JoinHandle<WorkerResult>>,
    nested: Vec<CaseResult>,
}

impl Drop for ThreadContext {
    fn drop(&mut self) {
        if !self.children.is_empty() {
            self.control.cancel();
            for (_, child) in self.children.drain() {
                let _ = child.join();
            }
        }
    }
}

/// Runs an explicitly selected Threads suite with a per-file cooperative watchdog.
/// All nested directives are reported at their original source lines; none is skipped.
///
/// # Errors
/// Returns I/O, parse, thread creation or watchdog setup errors.
pub fn run_suite(
    root: impl AsRef<Path>,
    backend: ExecutionBackend,
) -> Result<(SuiteReport, CoreBackendCoverage), String> {
    verify_pinned_suite(root.as_ref())?;
    let mut paths = Vec::new();
    collect_wast(root.as_ref(), &mut paths)?;
    paths.sort();
    let mut files = Vec::new();
    let mut coverage = CoreBackendCoverage::default();
    for path in paths {
        let source = std::fs::read_to_string(&path).map_err(|error| error.to_string())?;
        let (cases, counts) = run_source(&source, backend, Duration::from_secs(30))
            .map_err(|error| format!("{}: {error}", path.display()))?;
        coverage.add(&counts);
        files.push(FileReport { path, cases });
    }
    Ok((SuiteReport { files }, coverage))
}

/// Checks the complete upstream Threads directory, rejecting changed, missing or extra WAST files.
///
/// # Errors
/// Returns filesystem errors or exact source-manifest mismatches before executing any guest.
pub fn verify_pinned_suite(root: &Path) -> Result<(), String> {
    let mut paths = Vec::new();
    collect_wast(root, &mut paths)?;
    let expected: HashMap<_, _> = MANIFEST
        .lines()
        .map(|line| {
            let (hash, name) = line
                .split_once('\t')
                .ok_or("invalid built-in Threads manifest")?;
            Ok::<_, String>((name, hash))
        })
        .collect::<Result<_, _>>()?;
    if paths.len() != expected.len() {
        return Err(format!(
            "Threads manifest: expected {} WAST files, found {}",
            expected.len(),
            paths.len()
        ));
    }
    for path in paths {
        let name = path
            .strip_prefix(root)
            .map_err(|error| error.to_string())?
            .to_string_lossy()
            .replace('\\', "/");
        let hash = expected
            .get(name.as_str())
            .ok_or_else(|| format!("unlisted Threads fixture {name}"))?;
        let bytes = std::fs::read(&path).map_err(|error| error.to_string())?;
        if format!("{:x}", Sha256::digest(bytes)) != *hash {
            return Err(format!("Threads fixture hash mismatch: {name}"));
        }
    }
    Ok(())
}

fn run_source(source: &str, backend: ExecutionBackend, timeout: Duration) -> WorkerResult {
    if source.len() > 4 * 1024 * 1024 {
        return Err("Threads harness source limit (4 MiB) exceeded".into());
    }
    let control = Arc::new(Control {
        stopped: AtomicBool::new(false),
        agents: AtomicUsize::new(0),
        cancellations: Mutex::new(Vec::new()),
    });
    control.reserve_agent()?;
    let (done, receiver) = mpsc::channel();
    let watchdog_control = control.clone();
    let watchdog = std::thread::Builder::new()
        .name("wasmd-wast-watchdog".into())
        .spawn(move || {
            if receiver.recv_timeout(timeout).is_err() {
                watchdog_control.cancel();
            }
        })
        .map_err(|error| error.to_string())?;
    let source: Arc<str> = Arc::from(source);
    let worker_control = control.clone();
    let worker = std::thread::Builder::new()
        .name("wasmd-threads-wast".into())
        .stack_size(64 * 1024 * 1024)
        .spawn(move || run_agent(&source, vec![], None, backend, &worker_control));
    let mut result = match worker {
        Ok(worker) => worker
            .join()
            .map_err(|_| "Threads root agent panicked".to_owned())
            .and_then(std::convert::identity),
        Err(error) => Err(error.to_string()),
    };
    let _ = done.send(());
    let _ = watchdog.join();
    // Compilation and assertion bookkeeping can finish after cancellation without
    // executing another guest checkpoint. A stopped cluster must never pass silently.
    if let Ok((cases, _)) = &mut result {
        if control.stopped.load(Ordering::Acquire)
            && cases.iter().all(|case| case.failure.is_none())
        {
            cases.push(CaseResult {
                line: 1,
                directive: "thread_cleanup",
                failure: Some("Threads harness cancelled or exceeded its deadline".into()),
            });
        }
    }
    result
}

fn run_agent(
    source: &Arc<str>,
    path: Vec<usize>,
    shared: Option<(String, Instance)>,
    backend: ExecutionBackend,
    control: &Arc<Control>,
) -> WorkerResult {
    let mut lexer = wast::lexer::Lexer::new(source);
    lexer.allow_confusing_unicode(true);
    let buffer = ParseBuffer::new_with_lexer(lexer).map_err(|error| error.to_string())?;
    let ThreadScript(mut directives) =
        parser::parse::<ThreadScript<'_>>(&buffer).map_err(|error| error.to_string())?;
    for &index in &path {
        let Some(WastDirective::Thread(thread)) = directives.into_iter().nth(index) else {
            return Err("invalid thread directive path".into());
        };
        directives = thread.directives;
    }
    let mut runner = Runner::with_features(backend, FEATURES)?;
    control.register(runner.store.cancellation_handle())?;
    if let Some((name, instance)) = shared {
        runner.named.insert(name, instance);
    }
    runner.thread_context = Some(ThreadContext {
        source: source.clone(),
        path,
        index: 0,
        control: control.clone(),
        children: HashMap::new(),
        nested: Vec::new(),
    });
    let mut cases = Vec::new();
    for (index, directive) in directives.into_iter().enumerate() {
        runner
            .thread_context
            .as_mut()
            .expect("thread context")
            .index = index;
        let line = directive.span().linecol_in(source).0 + 1;
        let kind = directive_kind(&directive);
        let failure = runner.run(directive).err();
        if failure.is_some() {
            control.cancel();
        }
        cases.push(CaseResult {
            line,
            directive: kind,
            failure,
        });
    }
    let context = runner.thread_context.as_mut().expect("thread context");
    if !context.children.is_empty() {
        control.cancel();
        cases.push(CaseResult {
            line: 1,
            directive: "thread_cleanup",
            failure: Some("script exited with unjoined threads".into()),
        });
        for (_, child) in context.children.drain() {
            if let Ok(Ok((nested, coverage))) = child.join() {
                cases.extend(nested);
                runner.coverage.add(&coverage);
            }
        }
    }
    cases.append(&mut context.nested);
    cases.sort_by_key(|case| case.line);
    Ok((cases, runner.coverage))
}

impl Runner {
    pub(super) fn spawn_script_thread(
        &mut self,
        thread: &wast::WastThread<'_>,
    ) -> Result<(), String> {
        let shared = thread.shared_module.map(|name| {
            let instance = self.select(Some(name))?.clone();
            for (_, export) in instance.exports() {
                if !matches!(export, wasmd::Extern::Memory(memory) if memory.is_shared().unwrap_or(false)) {
                    return Err("Threads harness sharing requires shared-memory-only exports".into());
                }
            }
            Ok::<_, String>((name.name().to_owned(), instance))
        }).transpose()?;
        let context = self
            .thread_context
            .as_mut()
            .ok_or("thread directive is outside Core profile")?;
        let name = thread.name.name().to_owned();
        if context.children.contains_key(&name) {
            return Err(format!("duplicate live thread ${name}"));
        }
        context.control.reserve_agent()?;
        let mut path = context.path.clone();
        path.push(context.index);
        let source = context.source.clone();
        let control = context.control.clone();
        let backend = self.engine.execution_backend();
        let worker = std::thread::Builder::new()
            .name(format!("wasmd-wast-{name}"))
            .stack_size(8 * 1024 * 1024)
            .spawn(move || run_agent(&source, path, shared, backend, &control))
            .map_err(|error| error.to_string())?;
        context.children.insert(name, worker);
        Ok(())
    }

    pub(super) fn join_script_thread(&mut self, name: &str) -> Result<(), String> {
        let context = self
            .thread_context
            .as_mut()
            .ok_or("wait directive is outside Core profile")?;
        let worker = context
            .children
            .remove(name)
            .ok_or_else(|| format!("unknown/unjoined thread ${name}"))?;
        let (cases, coverage) = worker
            .join()
            .map_err(|_| format!("thread ${name} panicked"))??;
        context.nested.extend(cases);
        self.coverage.add(&coverage);
        Ok(())
    }

    pub(super) fn assert_threads_trap(
        &mut self,
        exec: WastExecute<'_>,
        expected: &str,
    ) -> Result<(), String> {
        // Check a typed execution trap, never an unknown export/compile/link failure.
        let trap = self
            .execute_trap(exec)
            .ok_or("expected an execution trap")?;
        if matches!(
            trap,
            Trap::Host(_)
                | Trap::Cancelled
                | Trap::EpochDeadlineReached
                | Trap::OutOfFuel
                | Trap::AsyncRequired
        ) {
            return Err(format!(
                "harness/host failure is not a conformance trap: {trap}"
            ));
        }
        if trap.to_string() == expected
            || (trap == Trap::AtomicWaitUnshared && expected == "expected shared memory")
        {
            Ok(())
        } else {
            Err(format!("expected trap {expected:?}, got {trap}"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(source: &str) -> Vec<CaseResult> {
        run_source(
            source,
            ExecutionBackend::Interpreter,
            Duration::from_secs(3),
        )
        .unwrap()
        .0
    }

    #[test]
    fn nested_agents_report_every_assertion_at_original_lines() {
        let cases = run(
            "(thread $a\n (thread $b\n  (module (func (export \"f\") (result i32) i32.const 7))\n  (assert_return (invoke \"f\") (i32.const 7)))\n (wait $b))\n(wait $a)",
        );
        assert_eq!(cases.len(), 6);
        assert!(cases.iter().all(|case| case.failure.is_none()), "{cases:?}");
        assert_eq!(
            cases
                .iter()
                .find(|case| case.directive == "assert_return")
                .unwrap()
                .line,
            4
        );
    }

    #[test]
    fn child_assertion_failure_is_not_hidden_by_successful_join() {
        let cases = run(
            "(thread $a (module (func (export \"f\") (result i32) i32.const 7)) (assert_return (invoke \"f\") (i32.const 8))) (wait $a)",
        );
        assert!(
            cases
                .iter()
                .any(|case| case.directive == "assert_return" && case.failure.is_some())
        );
    }

    #[test]
    fn wrong_traps_and_missing_exports_are_not_passing_assert_trap_cases() {
        for (source, expected_pass) in [
            (
                "(module (func (export \"f\") unreachable)) (assert_trap (invoke \"f\") \"unaligned atomic\")",
                false,
            ),
            (
                "(module) (assert_trap (invoke \"missing\") \"unaligned atomic\")",
                false,
            ),
            (
                "(module (memory 1 1 shared) (func (export \"f\") i32.const 1 i32.atomic.load drop)) (assert_trap (invoke \"f\") \"unaligned atomic\")",
                true,
            ),
        ] {
            let cases = run(source);
            assert_eq!(
                cases.last().unwrap().failure.is_none(),
                expected_pass,
                "{cases:?}"
            );
        }
    }

    #[test]
    fn watchdog_cancels_indefinite_waits_and_joins_children() {
        let source = r#"(thread $a (module (memory 1 1 shared) (func (export "f") i32.const 0 i32.const 0 i64.const -1 memory.atomic.wait32 drop)) (invoke "f")) (wait $a)"#;
        let started = std::time::Instant::now();
        let (cases, _) = run_source(
            source,
            ExecutionBackend::Interpreter,
            Duration::from_millis(25),
        )
        .unwrap();
        assert!(
            cases.iter().any(|case| case
                .failure
                .as_deref()
                .is_some_and(|error| error.contains("cancelled"))),
            "{cases:?}"
        );
        assert!(started.elapsed() < Duration::from_secs(3));
    }

    #[test]
    fn missing_joins_unknown_threads_and_unshared_exports_fail_closed() {
        for source in [
            "(thread $a)",
            "(wait $missing)",
            "(module $m (memory (export \"m\") 1)) (thread $a (shared (module $m))) (wait $a)",
        ] {
            assert!(run(source).iter().any(|case| case.failure.is_some()));
        }
    }

    #[test]
    fn admission_is_bounded_before_os_thread_creation() {
        use std::fmt::Write as _;
        let mut source = String::new();
        for index in 0..65 {
            writeln!(source, "(thread $t{index})").unwrap();
        }
        assert!(run(&source).iter().any(|case| {
            case.failure
                .as_deref()
                .is_some_and(|error| error.contains("agent limit"))
        }));
    }

    #[test]
    fn invalid_shared_modules_use_the_enabled_profile_not_default_decode_rejection() {
        let cases = run(
            "(assert_invalid (module (memory 1 1 shared) (func i32.const 0 i32.atomic.load align=1 drop)) \"atomic alignment must be natural\")",
        );
        assert!(cases.iter().all(|case| case.failure.is_none()), "{cases:?}");
        let cases = run("(assert_invalid (module (memory 1 1 shared)) \"invalid\")");
        assert!(cases[0].failure.is_some());
    }

    #[test]
    fn manifest_and_profile_do_not_change_the_default_core_baseline() {
        assert_eq!(MANIFEST.lines().count(), 13);
        assert!(
            MANIFEST
                .lines()
                .all(|line| line
                    .split_once('\t')
                    .is_some_and(|(hash, name)| hash.len() == 64
                        && hash.bytes().all(|byte| byte.is_ascii_hexdigit())
                        && Path::new(name)
                            .extension()
                            .is_some_and(|extension| extension.eq_ignore_ascii_case("wast"))))
        );
        assert_eq!(WasmFeatures::default().bits(), 0x3fff);
        assert_eq!(FEATURES.bits(), 0x1ffff);
        assert!(verify_pinned_suite(Path::new(env!("CARGO_MANIFEST_DIR"))).is_err());
    }

    #[test]
    fn watchdog_cancellation_cannot_satisfy_an_expected_guest_trap() {
        let source = r#"(module (memory 1 1 shared) (func (export "f") i32.const 0 i32.const 0 i64.const -1 memory.atomic.wait32 drop)) (assert_trap (invoke "f") "execution cancelled")"#;
        let (cases, _) = run_source(
            source,
            ExecutionBackend::Interpreter,
            Duration::from_millis(25),
        )
        .unwrap();
        assert!(cases.last().unwrap().failure.is_some(), "{cases:?}");
    }
}
