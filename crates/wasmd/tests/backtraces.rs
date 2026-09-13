//! M23.3: bounded, value-free Core trap diagnostics and continuation ownership.
use std::{
    sync::{Arc, Mutex},
    task::Poll,
};
use wasmd::{
    BacktraceConfig, BacktraceFrame, BacktraceFrameKind as Kind, BacktraceOrigin as Origin, Config,
    CoreContinuation, Engine, ExecutionBackend, ExecutionLocationConfig, Extern, Func,
    FunctionType, Linker, Module, RuntimeConfig, Store, Trap, Value, WasmBacktrace, WasmFeatures,
};

#[cfg(feature = "cranelift")]
const BACKENDS: [ExecutionBackend; 2] =
    [ExecutionBackend::Interpreter, ExecutionBackend::Cranelift];
#[cfg(not(feature = "cranelift"))]
const BACKENDS: [ExecutionBackend; 1] = [ExecutionBackend::Interpreter];

fn engine(backend: ExecutionBackend) -> Engine {
    Engine::new(
        &Config::new()
            .with_execution_backend(backend)
            .with_wasm_features(WasmFeatures::ALL)
            .with_execution_locations(Some(ExecutionLocationConfig::default()))
            .with_runtime_config(RuntimeConfig {
                max_call_depth: 2000,
                ..RuntimeConfig::default()
            }),
    )
}

fn store(e: &Engine) -> Store {
    let mut store = e.new_store();
    store.set_backtrace_config(Some(BacktraceConfig::default()));
    store
}

fn signature() -> FunctionType {
    FunctionType {
        parameters: vec![],
        results: vec![],
    }
}

fn sites(trace: &WasmBacktrace, module: &Module) -> Vec<(usize, Option<u8>)> {
    trace
        .frames()
        .iter()
        .filter_map(|frame| frame.location())
        .map(|location| {
            assert!(module.contains_location(location));
            (
                location.function_index(),
                module
                    .instruction_offset(location)
                    .map(|offset| module.bytes()[offset]),
            )
        })
        .collect()
}

#[test]
fn trap_frames_are_innermost_first_and_success_entry_errors_and_clones_clear_stale_results() {
    for backend in BACKENDS {
        let e = engine(backend);
        let m = e
            .compile_text(
                r#"(module (func $leaf nop unreachable)
            (func (export "run") call $leaf) (func (export "ok")))"#,
            )
            .unwrap();
        let mut s = store(&e);
        let i = e.instantiate(&m, &Linker::new(), &mut s).unwrap();
        assert_eq!(i.invoke(&mut s, "run", &[]), Err(Trap::Unreachable));
        let trace = s.last_backtrace().unwrap().clone();
        assert_eq!(trace.origin(), Origin::Trap);
        assert_eq!(sites(&trace, &m), [(0, Some(0)), (1, Some(0x10))]);
        assert!(!trace.truncated());
        assert!(s.clone().last_backtrace().is_none());
        assert_eq!(s.clone().backtrace_config(), s.backtrace_config());
        assert!(s.take_backtrace().is_some());
        assert!(s.last_backtrace().is_none());
        for name in ["ok", "missing"] {
            assert_eq!(i.invoke(&mut s, "run", &[]), Err(Trap::Unreachable));
            let _ = i.invoke(&mut s, name, &[]);
            assert!(s.last_backtrace().is_none());
        }
        assert_eq!(i.invoke(&mut s, "run", &[]), Err(Trap::Unreachable));
        assert!(
            i.function(0)
                .unwrap()
                .call(&mut s, &[Value::I32(0)])
                .is_err()
        );
        assert!(s.last_backtrace().is_none());
        s.set_backtrace_config(None);
        assert_eq!(i.invoke(&mut s, "run", &[]), Err(Trap::Unreachable));
        assert!(s.last_backtrace().is_none());
        assert_eq!(
            trace.frames().len(),
            2,
            "explicit owned snapshot survives subsequent calls"
        );
    }
}

#[test]
fn zero_exact_byte_and_hard_frame_limits_keep_innermost_frames() {
    let e = engine(ExecutionBackend::Interpreter);
    let m = e
        .compile_text(
            r#"(module (func $f (export "run") (param i32)
        local.get 0 i32.eqz if unreachable else local.get 0 i32.const 1 i32.sub call $f end))"#,
        )
        .unwrap();
    let mut s = store(&e);
    let i = e.instantiate(&m, &Linker::new(), &mut s).unwrap();
    for (config, retained) in [
        (
            BacktraceConfig {
                max_frames: 0,
                max_bytes: usize::MAX,
            },
            0,
        ),
        (
            BacktraceConfig {
                max_frames: 100,
                max_bytes: 0,
            },
            0,
        ),
        (
            BacktraceConfig {
                max_frames: 3,
                max_bytes: usize::MAX,
            },
            3,
        ),
        (
            BacktraceConfig {
                max_frames: 100,
                max_bytes: 2 * std::mem::size_of::<BacktraceFrame>(),
            },
            2,
        ),
        (
            BacktraceConfig {
                max_frames: 33,
                max_bytes: usize::MAX,
            },
            33,
        ),
    ] {
        s.set_backtrace_config(Some(config));
        assert_eq!(
            i.invoke(&mut s, "run", &[Value::I32(32)]),
            Err(Trap::Unreachable)
        );
        let trace = s.last_backtrace().unwrap();
        assert_eq!(trace.frames().len(), retained);
        assert_eq!(trace.omitted_frames(), 33 - retained);
        assert!(!trace.allocation_failed());
        if retained > 0 {
            assert_eq!(sites(trace, &m)[0], (0, Some(0)));
        }
    }
    s.set_backtrace_config(Some(BacktraceConfig {
        max_frames: usize::MAX,
        max_bytes: usize::MAX,
    }));
    assert_eq!(
        i.invoke(&mut s, "run", &[Value::I32(1100)]),
        Err(Trap::Unreachable)
    );
    assert_eq!(s.last_backtrace().unwrap().frames().len(), 1024);
    assert_eq!(s.last_backtrace().unwrap().omitted_frames(), 77);
}

#[test]
fn direct_indirect_reference_and_tail_calls_do_not_fabricate_replaced_frames() {
    for backend in BACKENDS {
        let e = engine(backend);
        for (op, length) in [
            ("call $leaf", 3),
            ("i32.const 0 call_indirect (type $t)", 3),
            ("ref.func $leaf call_ref $t", 3),
            ("return_call $leaf", 2),
            ("i32.const 0 return_call_indirect (type $t)", 2),
            ("ref.func $leaf return_call_ref $t", 2),
        ] {
            let m = e
                .compile_text(&format!(
                    r#"(module (type $t (func))
                (table 1 funcref) (elem (i32.const 0) $leaf)
                (func $leaf (type $t) unreachable) (func $middle {op})
                (func (export "run") call $middle))"#
                ))
                .unwrap();
            let mut s = store(&e);
            let i = e.instantiate(&m, &Linker::new(), &mut s).unwrap();
            assert_eq!(i.invoke(&mut s, "run", &[]), Err(Trap::Unreachable));
            let trace = s.last_backtrace().unwrap();
            assert_eq!(trace.frames().len(), length);
            let indices: Vec<_> = sites(trace, &m).iter().map(|site| site.0).collect();
            assert_eq!(
                indices,
                if length == 3 {
                    vec![0, 1, 2]
                } else {
                    vec![0, 2]
                }
            );
        }
    }
}

#[test]
fn host_failure_panic_and_bad_results_have_opaque_host_boundaries() {
    for backend in BACKENDS {
        let e = engine(backend);
        let m = e
            .compile_text(
                r#"(module (import "secret-host" "secret-function" (func $host))
            (func (export "run") call $host))"#,
            )
            .unwrap();
        for mode in 0..3 {
            let mut linker = Linker::new();
            linker.define(
                "secret-host",
                "secret-function",
                Extern::Function(Func::host(signature(), move |_| match mode {
                    0 => Err(Trap::Host("secret-message".into())),
                    1 => panic!("deliberate host panic"),
                    _ => Ok(vec![Value::I32(42)]),
                })),
            );
            let mut s = store(&e);
            let i = e.instantiate(&m, &linker, &mut s).unwrap();
            assert!(i.invoke(&mut s, "run", &[]).is_err());
            let trace = s.last_backtrace().unwrap();
            assert_eq!(trace.frames()[0].kind(), Kind::Host);
            assert!(trace.frames()[0].location().is_none());
            assert_eq!(sites(trace, &m), [(1, Some(0x10))]);
            assert!(!format!("{trace:?}").contains("secret"));
        }
    }
}

#[test]
fn suspension_capture_is_owned_and_does_not_root_guest_values_or_mix_store_polls() {
    for backend in BACKENDS {
        let e = engine(backend);
        let m = e
            .compile_text(
                r#"(module (type $box (struct (field i32)))
            (import "h" "wait" (func $wait))
            (func (result i32) i32.const 42 struct.new $box call $wait struct.get $box 0))"#,
            )
            .unwrap();
        let mut linker = Linker::new();
        linker.define(
            "h",
            "wait",
            Extern::Function(Func::host_resumable(signature(), |_| {
                Box::new(|_| Poll::Pending)
            })),
        );
        let mut s = store(&e);
        let i = e.instantiate(&m, &linker, &mut s).unwrap();
        let mut call = CoreContinuation::new(i.function(1).unwrap(), vec![]).unwrap();
        assert!(call.resume(&mut s).is_pending());
        assert!(call.trap_backtrace().is_none());
        assert!(s.last_backtrace().is_none());
        let live = call.backtrace(BacktraceConfig::default());
        assert_eq!(live.origin(), Origin::Live);
        assert_eq!(live.frames().len(), 2);
        assert_eq!(s.collect_gc(), 1);
        s.cancellation_handle().cancel();
        assert_eq!(call.resume(&mut s), Poll::Ready(Err(Trap::Cancelled)));
        assert_eq!(call.trap_backtrace().unwrap().frames().len(), 2);
        assert!(call.location().is_none());
        assert_eq!(s.collect_gc(), 0, "saved trace must not root the box");
        let trace = call.trap_backtrace().unwrap().clone();
        assert!(matches!(
            call.resume(&mut s),
            Poll::Ready(Err(Trap::Host(_)))
        ));
        assert!(call.trap_backtrace().is_none());
        assert!(s.last_backtrace().is_none());
        assert_eq!(trace.frames().len(), live.frames().len());
        s.reset_cancellation();
        let mut wrong = CoreContinuation::new(i.function(1).unwrap(), vec![]).unwrap();
        assert!(wrong.resume(&mut s).is_pending());
        let mut other = store(&e);
        assert!(matches!(
            wrong.resume(&mut other),
            Poll::Ready(Err(Trap::Host(_)))
        ));
        assert!(wrong.trap_backtrace().is_none());
        assert!(other.last_backtrace().is_none());
        assert_eq!(s.collect_gc(), 0);
    }
}

#[test]
fn reentry_boundaries_are_separate_and_outer_success_discards_handled_inner_traps() {
    for backend in BACKENDS {
        let e = engine(backend);
        let inner = e.compile_text("(module (func unreachable))").unwrap();
        let outer = e
            .compile_text(
                r#"(module (import "h" "reenter" (func $reenter))
            (func (export "run") call $reenter))"#,
            )
            .unwrap();
        let mut s = store(&e);
        let provider = e.instantiate(&inner, &Linker::new(), &mut s).unwrap();
        for propagate in [false, true] {
            let recorded = Arc::new(Mutex::new(None));
            let capture = recorded.clone();
            let provider = provider.clone();
            let mut linker = Linker::new();
            linker.define(
                "h",
                "reenter",
                Extern::Function(Func::host_with_store(signature(), move |store, _| {
                    let result = provider.function(0).unwrap().call(store, &[]);
                    *capture.lock().unwrap() = store.last_backtrace().cloned();
                    if propagate { result } else { Ok(vec![]) }
                })),
            );
            let i = e.instantiate(&outer, &linker, &mut s).unwrap();
            let result = i.invoke(&mut s, "run", &[]);
            assert_eq!(
                sites(recorded.lock().unwrap().as_ref().unwrap(), &inner),
                [(0, Some(0))]
            );
            if propagate {
                assert_eq!(result, Err(Trap::Unreachable));
                let trace = s.last_backtrace().unwrap();
                assert_eq!(trace.frames()[0].kind(), Kind::Host);
                assert_eq!(sites(trace, &outer), [(1, Some(0x10))]);
            } else {
                assert_eq!(result, Ok(vec![]));
                assert!(s.last_backtrace().is_none());
            }
        }
    }
}

#[test]
fn exception_throw_site_survives_unwind_but_caught_exceptions_do_not_publish_traces() {
    for backend in BACKENDS {
        let e = engine(backend);
        let m = e
            .compile_text(
                r#"(module (tag $e)
            (func $throw throw $e) (func (export "uncaught") call $throw)
            (func (export "caught") block try_table (catch_all 0) call $throw end end))"#,
            )
            .unwrap();
        let mut s = store(&e);
        let i = e.instantiate(&m, &Linker::new(), &mut s).unwrap();
        assert!(matches!(
            i.invoke(&mut s, "uncaught", &[]),
            Err(Trap::UncaughtException(_))
        ));
        let trace = s.last_backtrace().unwrap();
        assert_eq!(trace.origin(), Origin::Exception);
        assert_eq!(sites(trace, &m), [(0, Some(0x08)), (1, Some(0x10))]);
        assert_eq!(i.invoke(&mut s, "caught", &[]), Ok(vec![]));
        assert!(s.last_backtrace().is_none());
    }
}

#[test]
fn async_executor_returns_store_trace_and_atomic_wait_capture_uses_wait_prefix() {
    for backend in BACKENDS {
        let e = engine(backend);
        let m = e.compile_text(r#"(module (memory 1 1 shared)
            (func (export "wait") (result i32) i32.const 0 i32.const 0 i64.const -1 memory.atomic.wait32)
            (func (export "trap") unreachable))"#).unwrap();
        let mut s = store(&e);
        let i = e.instantiate(&m, &Linker::new(), &mut s).unwrap();
        let mut call = CoreContinuation::new(i.function(0).unwrap(), vec![]).unwrap();
        for _ in 0..3 {
            assert!(call.resume(&mut s).is_pending());
        }
        s.cancellation_handle().cancel();
        assert_eq!(call.resume(&mut s), Poll::Ready(Err(Trap::Cancelled)));
        assert_eq!(sites(s.last_backtrace().unwrap(), &m), [(0, Some(0xfe))]);
        s.reset_cancellation();
        let outcome = wasmd::AsyncExecutor::default()
            .invoke(s, i, "trap", vec![])
            .wait();
        assert_eq!(outcome.result(), &Err(Trap::Unreachable));
        assert_eq!(
            sites(outcome.store().last_backtrace().unwrap(), &m),
            [(1, Some(0))]
        );
    }
}

#[test]
fn trap_capture_does_not_change_fuel_results_typed_traps_or_native_coverage() {
    for backend in BACKENDS {
        let e = engine(backend);
        let m = e
            .compile_text(
                r#"(module (func $sum (result i32) i32.const 20 i32.const 2 i32.mul)
            (func (export "ok") (result i32) call $sum)
            (func (export "trap") call $sum drop unreachable))"#,
            )
            .unwrap();
        for name in ["ok", "trap"] {
            for fuel in 0..12 {
                let mut outcomes = Vec::new();
                for config in [
                    None,
                    Some(BacktraceConfig::default()),
                    Some(BacktraceConfig {
                        max_frames: 0,
                        max_bytes: 0,
                    }),
                ] {
                    let mut s = e.new_store();
                    let i = e.instantiate(&m, &Linker::new(), &mut s).unwrap();
                    s.set_backtrace_config(config);
                    s.set_fuel(fuel);
                    outcomes.push((i.invoke(&mut s, name, &[]), s.fuel()));
                    if let Some(trace) = s.last_backtrace() {
                        for frame in trace.frames() {
                            if frame.kind() == Kind::Native {
                                assert_eq!(frame.location().unwrap().instruction_index(), None);
                            }
                        }
                    }
                }
                assert_eq!(outcomes[0], outcomes[1]);
                assert_eq!(outcomes[0], outcomes[2]);
            }
        }
    }
}

#[test]
fn imported_wasm_frames_resolve_against_each_defining_module_and_cache_identity() {
    for backend in BACKENDS {
        let e = engine(backend);
        let source = e
            .compile_text(r#"(module (func (export "leaf") unreachable))"#)
            .unwrap();
        let provider = e.deserialize(&source.serialize()).unwrap();
        let consumer = e
            .compile_text(
                r#"(module (import "p" "leaf" (func $leaf))
            (func (export "run") call $leaf))"#,
            )
            .unwrap();
        let mut s = store(&e);
        let pi = e.instantiate(&provider, &Linker::new(), &mut s).unwrap();
        let mut linker = Linker::new();
        linker.define("p", "leaf", Extern::Function(pi.function(0).unwrap()));
        let ci = e.instantiate(&consumer, &linker, &mut s).unwrap();
        assert_eq!(ci.invoke(&mut s, "run", &[]), Err(Trap::Unreachable));
        let trace = s.last_backtrace().unwrap();
        let leaf = trace.frames()[0].location().unwrap();
        let caller = trace.frames()[1].location().unwrap();
        assert!(provider.contains_location(leaf));
        assert!(!source.contains_location(leaf));
        assert!(!consumer.contains_location(leaf));
        assert!(consumer.contains_location(caller));
        assert_eq!(
            provider.bytes()[provider.instruction_offset(leaf).unwrap()],
            0
        );
        assert_eq!(
            consumer.bytes()[consumer.instruction_offset(caller).unwrap()],
            0x10
        );
    }
}

#[test]
fn call_depth_rejection_keeps_call_site_and_entry_fuel_reports_function_only() {
    for backend in BACKENDS {
        let e = Engine::new(
            &Config::new()
                .with_execution_backend(backend)
                .with_execution_locations(Some(ExecutionLocationConfig::default()))
                .with_runtime_config(RuntimeConfig {
                    max_call_depth: 2,
                    ..RuntimeConfig::default()
                }),
        );
        let m = e
            .compile_text(r#"(module (func $f (export "run") call $f))"#)
            .unwrap();
        let mut s = store(&e);
        let i = e.instantiate(&m, &Linker::new(), &mut s).unwrap();
        assert_eq!(i.invoke(&mut s, "run", &[]), Err(Trap::CallStackExhausted));
        assert_eq!(
            sites(s.last_backtrace().unwrap(), &m),
            [(0, Some(0x10)), (0, Some(0x10))]
        );
        s.set_fuel(0);
        assert_eq!(i.invoke(&mut s, "run", &[]), Err(Trap::OutOfFuel));
        assert_eq!(sites(s.last_backtrace().unwrap(), &m), [(0, None)]);
    }
}

#[test]
fn async_job_success_or_panic_does_not_retain_an_unrelated_inner_trap() {
    let e = engine(ExecutionBackend::Interpreter);
    let m = e.compile_text("(module (func unreachable))").unwrap();
    for panic in [false, true] {
        let mut s = store(&e);
        let i = e.instantiate(&m, &Linker::new(), &mut s).unwrap();
        let outcome = wasmd::AsyncExecutor::default()
            .execute(s, move |store| {
                assert_eq!(
                    i.function(0).unwrap().call(store, &[]),
                    Err(Trap::Unreachable)
                );
                assert!(store.last_backtrace().is_some());
                assert!(!panic, "deliberate outer worker panic");
                Ok(())
            })
            .wait();
        assert!(outcome.store().last_backtrace().is_none());
        assert_eq!(outcome.result().is_err(), panic);
    }
}

#[test]
fn return_transfer_trap_does_not_retain_a_completed_native_or_host_callee() {
    for backend in BACKENDS {
        let e = Engine::new(
            &Config::new()
                .with_execution_backend(backend)
                .with_execution_locations(Some(ExecutionLocationConfig::default()))
                .with_runtime_config(RuntimeConfig {
                    max_value_stack: 3,
                    ..RuntimeConfig::default()
                }),
        );
        for host in [false, true] {
            let leaf = if host {
                r#"(import "h" "leaf" (func $leaf (result i32)))"#
            } else {
                "(func $leaf (result i32) i32.const 1)"
            };
            let m = e.compile_text(&format!(r#"(module {leaf}
                (func (export "run") i32.const 1 i32.const 2 i32.const 3 call $leaf drop drop drop drop))"#)).unwrap();
            let mut linker = Linker::new();
            linker.define(
                "h",
                "leaf",
                Extern::Function(Func::host(
                    FunctionType {
                        parameters: vec![],
                        results: vec![wasmd::ValueType::Number(wasmd::NumberType::I32)],
                    },
                    |_| Ok(vec![Value::I32(1)]),
                )),
            );
            let mut s = store(&e);
            let i = e.instantiate(&m, &linker, &mut s).unwrap();
            assert_eq!(i.invoke(&mut s, "run", &[]), Err(Trap::ValueStackExhausted));
            assert_eq!(sites(s.last_backtrace().unwrap(), &m), [(1, Some(0x10))]);
            assert_eq!(s.last_backtrace().unwrap().frames().len(), 1);
        }
    }
}

#[test]
fn async_host_future_suspends_then_reports_its_host_boundary() {
    for backend in BACKENDS {
        let e = engine(backend);
        let m = e
            .compile_text(
                r#"(module (import "h" "future" (func $future))
            (func (export "run") call $future))"#,
            )
            .unwrap();
        let mut linker = Linker::new();
        linker.define(
            "h",
            "future",
            Extern::Function(Func::host_async(signature(), |_| {
                let mut pending = true;
                std::future::poll_fn(move |context| {
                    if std::mem::take(&mut pending) {
                        context.waker().wake_by_ref();
                        Poll::Pending
                    } else {
                        Poll::Ready(Err(Trap::Host("future failed".into())))
                    }
                })
            })),
        );
        let mut s = store(&e);
        let i = e.instantiate(&m, &linker, &mut s).unwrap();
        let outcome = wasmd::AsyncExecutor::default()
            .invoke(s, i, "run", vec![])
            .wait();
        assert_eq!(outcome.result(), &Err(Trap::Host("future failed".into())));
        let trace = outcome.store().last_backtrace().unwrap();
        assert_eq!(trace.frames()[0].kind(), Kind::Host);
        assert_eq!(sites(trace, &m), [(1, Some(0x10))]);
    }
}

#[test]
fn retained_maps_metadata_and_traces_release_cancelled_guest_and_host_state() {
    for backend in BACKENDS {
        for _ in 0..8 {
            let e = engine(backend);
            let m = e
                .compile_text(
                    r#"(module (type $box (struct (field i32)))
                (import "h" "wait" (func $wait))
                (func $run (export "run") i32.const 7 struct.new $box call $wait drop))"#,
                )
                .unwrap();
            let map = m.source_map(wasmd::SourceMapConfig::default()).unwrap();
            let metadata = m
                .debug_metadata(wasmd::DebugMetadataConfig::default())
                .unwrap();
            let marker = Arc::new(());
            let weak = Arc::downgrade(&marker);
            let mut linker = Linker::new();
            linker.define(
                "h",
                "wait",
                Extern::Function(Func::host_resumable(signature(), move |_| {
                    let keep = marker.clone();
                    Box::new(move |_| {
                        std::hint::black_box(&keep);
                        Poll::Pending
                    })
                })),
            );
            let mut s = store(&e);
            let i = e.instantiate(&m, &linker, &mut s).unwrap();
            let mut call = CoreContinuation::new(i.function(1).unwrap(), vec![]).unwrap();
            assert!(call.resume(&mut s).is_pending());
            assert_eq!(s.collect_gc(), 1);
            let live = call.backtrace(BacktraceConfig::default());
            s.cancellation_handle().cancel();
            assert_eq!(call.resume(&mut s), Poll::Ready(Err(Trap::Cancelled)));
            let failed = s.take_backtrace().unwrap();
            assert_eq!(s.collect_gc(), 0);
            drop((call, i, linker, s, m, e));
            assert!(
                weak.upgrade().is_none(),
                "diagnostic objects must not retain host imports"
            );
            assert_eq!(live.frames().len(), 2);
            assert_eq!(failed.frames().len(), 2);
            assert!(!metadata.names[&1].is_empty());
            assert!(map.is_empty()); // Still retains the immutable Module, not execution state.
        }
    }
}
