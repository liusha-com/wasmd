use super::*;
use std::task::Poll;
use wasmd::{CoreContinuation, ExecutionLocationConfig, Extern, Func, FunctionType};

#[test]
fn signed_cache_rebuilds_locations_without_changing_native_coverage_or_identity_rules() {
    let plain = engine(ExecutionBackend::Cranelift);
    let mapped = Engine::new(
        &Config::new()
            .with_execution_backend(ExecutionBackend::Cranelift)
            .with_execution_locations(Some(ExecutionLocationConfig::default())),
    );
    let module = plain
        .compile_text(
            r#"(module (import "h" "wait" (func $wait))
        (func (export "native") (result i32) i32.const 20 i32.const 2 i32.mul)
        (func (export "hybrid") (result i32)
            i32.const 20 i32.const 2 i32.mul call $wait i32.const 2 i32.add))"#,
        )
        .unwrap();
    assert!(module.execution_locations().is_none());
    let cached = restore(&mapped, &module);
    let compiled = mapped.compile(module.bytes()).unwrap();
    assert_eq!(cached.execution_locations(), compiled.execution_locations());
    assert_eq!(cached.backend_coverage(), module.backend_coverage());
    assert_eq!(cached.backend_coverage().native_functions(), 1);
    assert_eq!(cached.backend_coverage().hybrid_functions(), 1);
    let mut linker = Linker::new();
    linker.define(
        "h",
        "wait",
        Extern::Function(Func::host_resumable(
            FunctionType {
                parameters: vec![],
                results: vec![],
            },
            |_| {
                let mut pending = true;
                Box::new(move |_| {
                    if std::mem::take(&mut pending) {
                        Poll::Pending
                    } else {
                        Poll::Ready(Ok(vec![]))
                    }
                })
            },
        )),
    );
    let mut store = mapped.new_store();
    let instance = mapped.instantiate(&cached, &linker, &mut store).unwrap();
    store.set_fuel(100);
    let mut native = CoreContinuation::new(instance.function(1).unwrap(), vec![]).unwrap();
    assert_eq!(native.location().unwrap().instruction_index(), None);
    assert_eq!(
        native.resume(&mut store),
        Poll::Ready(Ok(vec![Value::I32(40)]))
    );
    assert!(native.location().is_none());
    let mut hybrid = CoreContinuation::new(instance.function(2).unwrap(), vec![]).unwrap();
    assert!(hybrid.resume(&mut store).is_pending());
    let location = hybrid.location().unwrap();
    assert_eq!(location.instruction_index(), Some(3));
    assert_eq!(
        cached.bytes()[cached.instruction_offset(&location).unwrap()],
        0x10
    );
    assert!(compiled.instruction_offset(&location).is_none());
    assert_eq!(
        hybrid.resume(&mut store),
        Poll::Ready(Ok(vec![Value::I32(42)]))
    );
    // Native: entry + 3 cells. Hybrid: entry + 6 cells + one host entry.
    assert_eq!(store.fuel(), Some(88));
}

#[test]
fn signed_native_trap_backtraces_are_function_only_and_preserve_metering() {
    use wasmd::{BacktraceConfig, BacktraceFrameKind, Trap};
    let e = Engine::new(
        &Config::new()
            .with_execution_backend(ExecutionBackend::Cranelift)
            .with_execution_locations(Some(ExecutionLocationConfig::default())),
    );
    let m = e
        .compile_text(
            r#"(module (func (export "run") (result i32)
        i32.const 20 i32.const 2 i32.mul))"#,
        )
        .unwrap();
    for module in [&m, &restore(&e, &m)] {
        assert_eq!(module.backend_coverage().native_functions(), 1);
        let mut store = e.new_store();
        let instance = e.instantiate(module, &Linker::new(), &mut store).unwrap();
        store.set_backtrace_config(Some(BacktraceConfig::default()));
        store.set_fuel(1); // Entry succeeds; the metered native function's first cell cannot run.
        assert_eq!(
            instance.invoke(&mut store, "run", &[]),
            Err(Trap::OutOfFuel)
        );
        assert_eq!(store.fuel(), Some(0));
        let trace = store.last_backtrace().unwrap();
        assert_eq!(trace.frames().len(), 1);
        let frame = &trace.frames()[0];
        assert_eq!(frame.kind(), BacktraceFrameKind::Native);
        assert!(module.contains_location(frame.location().unwrap()));
        assert!(
            module
                .instruction_offset(frame.location().unwrap())
                .is_none()
        );
    }
}
