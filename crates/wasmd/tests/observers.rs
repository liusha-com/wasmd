//! M24.1: bounded observers must not change operation results or retain guest state.
use std::sync::{Arc, Barrier, Mutex};
use wasmd::{
    ComponentLinker, Config, Engine, ExecutionBackend, Linker, Module,
    ObservedArtifact as Artifact, ObservedOperation as Operation, ObservedOutcome as Outcome,
    Observer, ObserverHandle, RuntimeEvent,
};

#[derive(Default)]
struct Recording(Mutex<Vec<RuntimeEvent>>);
impl Observer for Recording {
    fn on_event(&self, event: &RuntimeEvent) {
        self.0.lock().unwrap().push(*event);
    }
}

fn configured(observer: &ObserverHandle) -> Engine {
    Engine::new(&Config::new().with_observer(Some(observer.clone())))
}

fn observe(handle: &ObserverHandle) {
    assert_eq!(
        handle.observe(Operation::Compile, Artifact::Core, || Ok::<_, ()>(42)),
        Ok(42)
    );
}

#[test]
fn default_off_and_explicit_disable_do_not_deliver() {
    assert!(Config::default().observer().is_none());
    let sink = Arc::new(Recording::default());
    let handle = ObserverHandle::new(sink.clone(), 10);
    let engine = Engine::new(
        &Config::new()
            .with_observer(Some(handle.clone()))
            .with_observer(None),
    );
    engine.compile_text("(module)").unwrap();
    assert!(sink.0.lock().unwrap().is_empty());
    assert_eq!(handle.stats().attempted, 0);
}

#[test]
fn core_compile_and_instantiate_success_and_errors_on_each_backend() {
    #[cfg(feature = "cranelift")]
    let backends = [ExecutionBackend::Interpreter, ExecutionBackend::Cranelift];
    #[cfg(not(feature = "cranelift"))]
    let backends = [ExecutionBackend::Interpreter];
    for backend in backends {
        let sink = Arc::new(Recording::default());
        let handle = ObserverHandle::new(sink.clone(), 20);
        let engine = Engine::new(
            &Config::new()
                .with_execution_backend(backend)
                .with_observer(Some(handle)),
        );
        let module = engine.compile_text("(module)").unwrap();
        engine.compile(module.bytes()).unwrap();
        assert!(engine.compile(b"secret-bad-binary").is_err());
        assert!(engine.compile_text("secret-bad-wat").is_err());
        assert!(engine.compile_text("(module (func (result i32)))").is_err());
        engine
            .instantiate(&module, &Linker::new(), &mut engine.new_store())
            .unwrap();
        let imported = engine
            .compile_text("(module (import \"secret-host\" \"secret-func\" (func)))")
            .unwrap();
        let observed = engine
            .instantiate(&imported, &Linker::new(), &mut engine.new_store())
            .unwrap_err();
        let plain = Engine::default()
            .instantiate(&imported, &Linker::new(), &mut engine.new_store())
            .unwrap_err();
        assert_eq!(observed, plain);
        let trap = engine
            .compile_text("(module (func unreachable) (start 0))")
            .unwrap();
        assert!(
            engine
                .instantiate(&trap, &Linker::new(), &mut engine.new_store())
                .is_err()
        );
        let events = sink.0.lock().unwrap();
        assert_eq!(events.len(), 12); // M24.2 adds start Call + Trap.
        let outcomes: Vec<_> = events
            .iter()
            .filter(|e| matches!(e.operation, Operation::Compile | Operation::Instantiate))
            .map(|e| (e.operation, e.outcome))
            .collect();
        assert_eq!(
            outcomes,
            vec![
                (Operation::Compile, Outcome::Success),
                (Operation::Compile, Outcome::Success),
                (Operation::Compile, Outcome::Failure),
                (Operation::Compile, Outcome::Failure),
                (Operation::Compile, Outcome::Failure),
                (Operation::Instantiate, Outcome::Success),
                (Operation::Compile, Outcome::Success),
                (Operation::Instantiate, Outcome::Failure),
                (Operation::Compile, Outcome::Success),
                (Operation::Instantiate, Outcome::Failure),
            ]
        );
        assert!(events.iter().all(|e| e.artifact == Artifact::Core));
        assert!(!format!("{events:?}").contains("secret"));
    }
}

#[test]
fn component_boundaries_do_not_duplicate_embedded_core_compilation() {
    let sink = Arc::new(Recording::default());
    let handle = ObserverHandle::new(sink.clone(), 10);
    let engine = configured(&handle);
    let empty = b"\0asm\x0d\0\x01\0";
    // Component section 1 contains one complete eight-byte empty Core module.
    let embedded = b"\0asm\x0d\0\x01\0\x01\x08\0asm\x01\0\0\0";
    engine.compile_component(embedded).unwrap();
    let component = engine.compile_component(empty).unwrap();
    assert!(
        engine
            .compile_component(b"secret-invalid-component")
            .is_err()
    );
    engine
        .instantiate_component(&component, &ComponentLinker::new(), &mut engine.new_store())
        .unwrap();
    let events = sink.0.lock().unwrap();
    assert_eq!(events.len(), 4);
    assert!(events.iter().all(|e| e.artifact == Artifact::Component));
    assert_eq!(events[2].outcome, Outcome::Failure);
    assert_eq!(events[3].operation, Operation::Instantiate);
}

#[test]
fn component_link_failure_preserves_the_original_error() {
    let sink = Arc::new(Recording::default());
    let handle = ObserverHandle::new(sink.clone(), 10);
    let engine = configured(&handle);
    let bytes = wasmd_text::encode(
        r#"(component (type $f (func)) (import "secret-import" (func (type $f))))"#,
    )
    .unwrap();
    let component = engine.compile_component(bytes).unwrap();
    let error = engine
        .instantiate_component(&component, &ComponentLinker::new(), &mut engine.new_store())
        .unwrap_err();
    let plain = Engine::default()
        .instantiate_component(&component, &ComponentLinker::new(), &mut engine.new_store())
        .unwrap_err();
    assert_eq!(error.to_string(), plain.to_string());
    let events = sink.0.lock().unwrap();
    assert_eq!(events.len(), 2);
    assert_eq!(events[1].operation, Operation::Instantiate);
    assert_eq!(events[1].artifact, Artifact::Component);
    assert_eq!(events[1].outcome, Outcome::Failure);
    assert!(!format!("{events:?}").contains("secret-import"));
}

#[test]
fn portable_cache_reports_recompilation_only_after_cache_validation() {
    let sink = Arc::new(Recording::default());
    let handle = ObserverHandle::new(sink.clone(), 10);
    let engine = configured(&handle);
    let module = Module::new(&engine, b"\0asm\x01\0\0\0").unwrap();
    engine.deserialize(&module.serialize()).unwrap();
    assert!(engine.deserialize(b"bad cache").is_err());
    let component = wasmd::Component::new(&engine, b"\0asm\x0d\0\x01\0").unwrap();
    engine
        .deserialize_component(&component.serialize())
        .unwrap();
    assert!(engine.deserialize_component(b"bad cache").is_err());
    let events = sink.0.lock().unwrap();
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].artifact, Artifact::Core);
    assert_eq!(events[1].artifact, Artifact::Component);
    assert!(
        events
            .iter()
            .all(|e| e.operation == Operation::Compile && e.outcome == Outcome::Success)
    );
}

#[test]
fn direct_constructors_and_preinstantiation_are_outside_engine_boundary() {
    let sink = Arc::new(Recording::default());
    let handle = ObserverHandle::new(sink.clone(), 10);
    let engine = configured(&handle);
    let module = Module::new(&engine, b"\0asm\x01\0\0\0").unwrap();
    let pre = engine.preinstantiate(&module, &Linker::new()).unwrap();
    pre.instantiate(&mut engine.new_store()).unwrap();
    assert_eq!(handle.stats().attempted, 0);
}

#[test]
fn budgets_zero_one_and_clones_are_shared_and_finite() {
    for max in [0, 1, 7] {
        let sink = Arc::new(Recording::default());
        let handle = ObserverHandle::new(sink.clone(), max);
        let engine = configured(&handle);
        let clone = engine.clone();
        for _ in 0..10 {
            engine.compile_text("(module)").unwrap();
            clone.compile_text("(module)").unwrap();
        }
        assert_eq!(handle.stats().attempted, max);
        assert_eq!(handle.stats().suppressed, 20 - max);
        assert_eq!(sink.0.lock().unwrap().len(), max);
    }
}

struct PanicObserver;
impl Observer for PanicObserver {
    fn on_event(&self, _: &RuntimeEvent) {
        panic!("observer panic");
    }
}

#[test]
fn observer_panic_is_quarantined_without_changing_success_or_error() {
    let handle = ObserverHandle::new(Arc::new(PanicObserver), 10);
    let engine = configured(&handle);
    engine.compile_text("(module)").unwrap();
    let error = engine.compile(b"invalid").unwrap_err();
    assert_eq!(error, Engine::default().compile(b"invalid").unwrap_err());
    assert!(handle.stats().panicked);
    assert_eq!(handle.stats().attempted, 1);
    assert_eq!(handle.stats().suppressed, 1);
    let failing = configured(&ObserverHandle::new(Arc::new(PanicObserver), 10));
    assert_eq!(failing.compile(b"invalid").unwrap_err(), error);
}

struct BadPayload;
impl Drop for BadPayload {
    fn drop(&mut self) {
        panic!("payload drop panic");
    }
}
struct PayloadObserver;
impl Observer for PayloadObserver {
    fn on_event(&self, _: &RuntimeEvent) {
        std::panic::panic_any(BadPayload);
    }
}

#[test]
fn panicking_payload_destructor_cannot_replace_result() {
    let handle = ObserverHandle::new(Arc::new(PayloadObserver), 2);
    observe(&handle);
    assert!(handle.stats().panicked);
    observe(&handle);
    assert_eq!(handle.stats().attempted, 1);
}

#[test]
fn runtime_panic_propagates_without_a_fake_completion() {
    let sink = Arc::new(Recording::default());
    let handle = ObserverHandle::new(sink.clone(), 5);
    let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        handle.observe(Operation::Compile, Artifact::Core, || -> Result<(), ()> {
            panic!("runtime panic")
        })
    }));
    assert!(panic.is_err());
    assert_eq!(handle.stats().attempted, 0);
    observe(&handle);
    assert_eq!(handle.stats().attempted, 1);
}

struct Reentrant(Mutex<Option<Engine>>);
impl Observer for Reentrant {
    fn on_event(&self, _: &RuntimeEvent) {
        let engine = self.0.lock().unwrap().as_ref().unwrap().clone();
        engine.compile_text("(module)").unwrap();
    }
}

#[test]
fn same_thread_reentry_runs_operation_but_suppresses_recursive_callback() {
    let sink = Arc::new(Reentrant(Mutex::new(None)));
    let handle = ObserverHandle::new(sink.clone(), 10);
    let engine = configured(&handle);
    *sink.0.lock().unwrap() = Some(engine.clone());
    engine.compile_text("(module)").unwrap();
    assert_eq!(handle.stats().attempted, 1);
    assert_eq!(handle.stats().suppressed, 1);
    // Application-created Engine -> observer -> Engine cycles require application cleanup.
    *sink.0.lock().unwrap() = None;
}

struct Blocking {
    entered: Barrier,
    release: Barrier,
}
impl Observer for Blocking {
    fn on_event(&self, _: &RuntimeEvent) {
        self.entered.wait();
        self.release.wait();
    }
}

#[test]
fn concurrent_delivery_does_not_wait_for_an_active_callback() {
    let sink = Arc::new(Blocking {
        entered: Barrier::new(2),
        release: Barrier::new(2),
    });
    let handle = ObserverHandle::new(sink.clone(), 10);
    let other = handle.clone();
    let thread = std::thread::spawn(move || observe(&other));
    sink.entered.wait();
    observe(&handle);
    sink.release.wait();
    thread.join().unwrap();
    assert_eq!(handle.stats().attempted, 1);
    assert_eq!(handle.stats().suppressed, 1);
}

#[test]
fn concurrent_budget_never_overflows_and_accounts_for_all_normal_operations() {
    let sink = Arc::new(Recording::default());
    let handle = ObserverHandle::new(sink.clone(), 31);
    std::thread::scope(|scope| {
        for _ in 0..8 {
            let handle = &handle;
            scope.spawn(move || {
                for _ in 0..100 {
                    observe(handle);
                }
            });
        }
    });
    let stats = handle.stats();
    assert!(stats.attempted <= 31);
    assert_eq!(stats.attempted + stats.suppressed, 800);
    assert_eq!(stats.attempted, sink.0.lock().unwrap().len());
}

#[test]
fn observer_lifetime_is_owned_by_store_but_not_modules_or_instances() {
    let sink = Arc::new(Recording::default());
    let weak = Arc::downgrade(&sink);
    let handle = ObserverHandle::new(sink, 10);
    let engine = configured(&handle);
    let module = engine.compile_text("(module)").unwrap();
    let mut store = engine.new_store();
    let instance = engine
        .instantiate(&module, &Linker::new(), &mut store)
        .unwrap();
    drop(engine);
    drop(handle);
    assert!(weak.upgrade().is_some());
    drop(store);
    assert!(weak.upgrade().is_none());
    drop((instance, module));
}

#[test]
fn observation_does_not_change_start_call_results_fuel_or_traps() {
    let sink = Arc::new(Recording::default());
    let handle = ObserverHandle::new(sink, 10);
    let source = "(module (func $start nop) (start $start)
        (func (export \"run\") (result i32) i32.const 41 i32.const 1 i32.add)
        (func (export \"trap\") unreachable))";
    let run = |engine: Engine| {
        let module = engine.compile_text(source).unwrap();
        let mut store = engine.new_store();
        store.set_fuel(1000);
        let instance = engine
            .instantiate(&module, &Linker::new(), &mut store)
            .unwrap();
        let values = instance.invoke(&mut store, "run", &[]).unwrap();
        let trap = instance.invoke(&mut store, "trap", &[]).unwrap_err();
        (values, trap, store.fuel())
    };
    assert_eq!(run(configured(&handle)), run(Engine::default()));
    // Compile + Instantiate + three metered Calls + the escaping Trap.
    assert_eq!(handle.stats().attempted, 9);
}
