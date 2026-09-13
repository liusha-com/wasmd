//! M24.2: Core execution boundaries, suspension, privacy, and ownership.
use std::{
    sync::{Arc, Mutex},
    task::Poll,
};
use wasmd::{
    AsyncExecutor, Config, CoreContinuation, Engine, ExecutionBackend, Extern, Func, FunctionType,
    Linker, ObservedOperation as Op, ObservedOutcome as Outcome, ObservedTrap as Reason, Observer,
    ObserverHandle, RuntimeConfig, RuntimeEvent, Store, Trap, Value, WasmFeatures,
};

#[cfg(feature = "cranelift")]
const BACKENDS: [ExecutionBackend; 2] =
    [ExecutionBackend::Interpreter, ExecutionBackend::Cranelift];
#[cfg(not(feature = "cranelift"))]
const BACKENDS: [ExecutionBackend; 1] = [ExecutionBackend::Interpreter];

#[derive(Default)]
struct Recording(Mutex<Vec<RuntimeEvent>>);
impl Observer for Recording {
    fn on_event(&self, event: &RuntimeEvent) {
        self.0.lock().unwrap().push(*event);
    }
}
impl Recording {
    fn take(&self) -> Vec<RuntimeEvent> {
        std::mem::take(&mut *self.0.lock().unwrap())
    }
}
fn signature() -> FunctionType {
    FunctionType {
        parameters: vec![],
        results: vec![],
    }
}
fn engine(backend: ExecutionBackend) -> Engine {
    Engine::new(
        &Config::new()
            .with_execution_backend(backend)
            .with_wasm_features(WasmFeatures::ALL),
    )
}
fn observed_store(engine: &Engine) -> (Store, Arc<Recording>, ObserverHandle) {
    let recording = Arc::new(Recording::default());
    let handle = ObserverHandle::new(recording.clone(), 1000);
    let mut store = engine.new_store();
    store.set_observer(Some(handle.clone()));
    (store, recording, handle)
}
fn ops(events: &[RuntimeEvent]) -> Vec<Op> {
    events.iter().map(|e| e.operation).collect()
}

#[test]
fn one_call_for_internal_and_tail_calls_with_terminal_fuel_snapshot() {
    for backend in BACKENDS {
        let engine = engine(backend);
        let module = engine
            .compile_text(
                "(module
            (func $leaf (result i32) i32.const 42)
            (func $tail (result i32) return_call $leaf)
            (func (export \"run\") (result i32) call $tail))",
            )
            .unwrap();
        let (mut store, sink, _) = observed_store(&engine);
        let instance = engine
            .instantiate(&module, &Linker::new(), &mut store)
            .unwrap();
        store.set_fuel(1000);
        assert_eq!(
            instance.invoke(&mut store, "run", &[]),
            Ok(vec![Value::I32(42)])
        );
        let events = sink.take();
        assert_eq!(ops(&events), [Op::Call, Op::Fuel]);
        assert!(
            events
                .iter()
                .all(|e| e.outcome == Outcome::Success && e.trap.is_none())
        );
        assert_eq!(events[1].fuel_remaining, store.fuel());
        let mut plain = engine.new_store();
        plain.set_fuel(1000);
        assert_eq!(
            instance.invoke(&mut plain, "run", &[]),
            Ok(vec![Value::I32(42)])
        );
        assert_eq!(store.fuel(), plain.fuel());
        store.clear_fuel();
        instance.invoke(&mut store, "run", &[]).unwrap();
        assert_eq!(ops(&sink.take()), [Op::Call]);
    }
}

#[test]
fn fuel_exhaustion_cancel_epoch_and_fault_have_fixed_terminal_labels() {
    for backend in BACKENDS {
        let engine = engine(backend);
        let module = engine
            .compile_text(
                "(module (func (export \"run\") nop) (func (export \"trap\") unreachable))",
            )
            .unwrap();
        let (mut store, sink, _) = observed_store(&engine);
        let instance = engine
            .instantiate(&module, &Linker::new(), &mut store)
            .unwrap();
        for (name, trap, reason) in [
            ("run", Trap::OutOfFuel, Reason::FuelExhausted),
            ("run", Trap::Cancelled, Reason::Cancelled),
            ("run", Trap::EpochDeadlineReached, Reason::EpochDeadline),
            ("trap", Trap::Unreachable, Reason::Fault),
        ] {
            store.set_fuel(if trap == Trap::OutOfFuel { 0 } else { 1000 });
            if trap == Trap::Cancelled {
                store.cancellation_handle().cancel();
            }
            if trap == Trap::EpochDeadlineReached {
                store.set_epoch_deadline(0);
            }
            assert_eq!(instance.invoke(&mut store, name, &[]), Err(trap.clone()));
            let events = sink.take();
            assert_eq!(ops(&events), [Op::Call, Op::Trap, Op::Fuel]);
            assert_eq!(events[0].trap, Some(reason));
            assert_eq!(events[1].trap, Some(reason));
            assert_eq!(events[0].outcome, Outcome::Failure);
            assert_eq!(
                events[2].outcome,
                if trap == Trap::OutOfFuel {
                    Outcome::Failure
                } else {
                    Outcome::Success
                }
            );
            assert_eq!(events[2].fuel_remaining, store.fuel());
            store.reset_cancellation();
            store.clear_epoch_deadline();
        }
    }
}

#[test]
fn resumable_pending_has_one_host_event_and_one_call_on_completion() {
    for backend in BACKENDS {
        let engine = engine(backend);
        let (mut store, sink, _) = observed_store(&engine);
        let function = Func::host_resumable(signature(), |_| {
            let mut remaining = 10;
            Box::new(move |_| {
                if remaining == 0 {
                    Poll::Ready(Ok(vec![]))
                } else {
                    remaining -= 1;
                    Poll::Pending
                }
            })
        });
        let mut call = CoreContinuation::new(function, vec![]).unwrap();
        for _ in 0..10 {
            assert!(call.resume(&mut store).is_pending());
            assert!(sink.take().is_empty());
        }
        assert_eq!(call.resume(&mut store), Poll::Ready(Ok(vec![])));
        let events = sink.take();
        assert_eq!(ops(&events), [Op::HostCall, Op::Call]);
        assert!(events.iter().all(|e| e.outcome == Outcome::Success));
        assert!(matches!(
            call.resume(&mut store),
            Poll::Ready(Err(Trap::Host(_)))
        ));
        assert!(sink.take().is_empty());
    }
}

#[test]
fn pending_cancellation_and_restored_depth_failure_close_host_once() {
    for depth_failure in [false, true] {
        let engine = Engine::default();
        let mut store = Store::new(RuntimeConfig {
            max_call_depth: if depth_failure { 1 } else { 100 },
            ..RuntimeConfig::default()
        });
        let (_, sink, handle) = observed_store(&engine);
        store.set_observer(Some(handle));
        let function = Func::host_resumable(signature(), |_| Box::new(|_| Poll::Pending));
        let pending = Arc::new(Mutex::new(CoreContinuation::new(function, vec![]).unwrap()));
        assert!(pending.lock().unwrap().resume(&mut store).is_pending());
        let trap = if depth_failure {
            let pending = pending.clone();
            let reenter = Func::host_with_store(signature(), move |store, _| {
                match pending.lock().unwrap().resume(store) {
                    Poll::Ready(result) => result,
                    Poll::Pending => panic!("depth rejection must be terminal"),
                }
            });
            reenter.call(&mut store, &[]).unwrap_err()
        } else {
            store.cancellation_handle().cancel();
            match pending.lock().unwrap().resume(&mut store) {
                Poll::Ready(Err(trap)) => trap,
                _ => panic!("cancel must terminate"),
            }
        };
        assert_eq!(
            trap,
            if depth_failure {
                Trap::CallStackExhausted
            } else {
                Trap::Cancelled
            }
        );
        let events = sink.take();
        assert_eq!(
            events
                .iter()
                .filter(|e| e.operation == Op::HostCall)
                .count(),
            if depth_failure { 2 } else { 1 }
        );
        assert!(events.iter().all(|e| e.outcome == Outcome::Failure));
    }
}

#[test]
fn drop_and_foreign_store_do_not_emit_or_retain_observer_or_host_state() {
    for wrong_store in [false, true] {
        let engine = Engine::default();
        let (mut store, sink, handle) = observed_store(&engine);
        let weak_observer = Arc::downgrade(&sink);
        let token = Arc::new(());
        let weak_host = Arc::downgrade(&token);
        let function = Func::host_resumable(signature(), move |_| {
            let token = token.clone();
            Box::new(move |_| {
                let _retained = &token;
                Poll::Pending
            })
        });
        let mut call = CoreContinuation::new(function, vec![]).unwrap();
        assert!(call.resume(&mut store).is_pending());
        store.set_observer(None);
        drop(handle);
        if wrong_store {
            let (mut other, other_sink, _) = observed_store(&engine);
            assert!(matches!(
                call.resume(&mut other),
                Poll::Ready(Err(Trap::Host(_)))
            ));
            assert!(other_sink.take().is_empty());
        }
        drop(call);
        assert!(weak_host.upgrade().is_none());
        assert!(sink.take().is_empty());
        drop(sink);
        assert!(weak_observer.upgrade().is_none());
    }
}

#[test]
fn in_flight_policy_is_pinned_and_store_changes_affect_later_calls() {
    let engine = Engine::default();
    let (mut store, old_sink, _) = observed_store(&engine);
    let (_, new_sink, new_handle) = observed_store(&engine);
    let function = Func::host_resumable(signature(), |_| {
        let mut pending = true;
        Box::new(move |_| {
            if std::mem::take(&mut pending) {
                Poll::Pending
            } else {
                Poll::Ready(Ok(vec![]))
            }
        })
    });
    let mut call = CoreContinuation::new(function.clone(), vec![]).unwrap();
    assert!(call.resume(&mut store).is_pending());
    store.set_observer(Some(new_handle));
    assert_eq!(call.resume(&mut store), Poll::Ready(Ok(vec![])));
    assert_eq!(ops(&old_sink.take()), [Op::HostCall, Op::Call]);
    assert!(new_sink.take().is_empty());
    function.call(&mut store, &[]).unwrap();
    assert_eq!(ops(&new_sink.take()), [Op::HostCall, Op::Call]);
}

#[test]
fn synchronous_host_kinds_errors_panics_and_process_payloads_are_redacted() {
    let engine = Engine::default();
    let (mut store, sink, _) = observed_store(&engine);
    for function in [
        Func::host(signature(), |_| Ok(vec![])),
        Func::host_with_caller(signature(), |_, _| Ok(vec![])),
        Func::host_with_store(signature(), |_, _| Ok(vec![])),
    ] {
        function.call(&mut store, &[]).unwrap();
        assert_eq!(ops(&sink.take()), [Op::HostCall, Op::Call]);
    }
    for (trap, reason) in [
        (Trap::Host("secret-password".into()), Reason::Host),
        (Trap::ProcessExit(123_456), Reason::ProcessExit),
        (Trap::ProcessSignal(97), Reason::ProcessSignal),
    ] {
        let returned = trap.clone();
        let function = Func::host(signature(), move |_| Err(returned.clone()));
        assert_eq!(function.call(&mut store, &[]), Err(trap));
        let events = sink.take();
        assert_eq!(ops(&events), [Op::HostCall, Op::Call, Op::Trap]);
        assert!(events.iter().all(|e| e.trap == Some(reason)));
        assert!(!format!("{events:?}").contains("secret-password"));
        assert!(events.iter().all(|e| e.fuel_remaining.is_none()));
    }
    for function in [
        Func::host(signature(), |_| panic!("secret panic")),
        Func::host(signature(), |_| Ok(vec![Value::I32(1)])),
        Func::host_resumable(signature(), |_| panic!("secret factory")),
        Func::host_resumable(signature(), |_| Box::new(|_| panic!("secret poll"))),
        Func::host_resumable(signature(), |_| {
            Box::new(|_| Poll::Ready(Ok(vec![Value::I32(1)])))
        }),
    ] {
        assert!(function.call(&mut store, &[]).is_err());
        let events = sink.take();
        assert_eq!(ops(&events), [Op::HostCall, Op::Call, Op::Trap]);
        assert!(events.iter().all(|e| e.outcome == Outcome::Failure));
        assert!(!format!("{events:?}").contains("secret"));
    }
}

#[test]
fn nested_host_reentry_and_caught_exceptions_preserve_boundary_counts() {
    for backend in BACKENDS {
        let engine = engine(backend);
        let (mut store, sink, _) = observed_store(&engine);
        let inner = engine.compile_text("(module (func unreachable))").unwrap();
        let inner = engine
            .instantiate(&inner, &Linker::new(), &mut store)
            .unwrap();
        for propagate in [false, true] {
            let inner = inner.clone();
            let host = Func::host_with_store(signature(), move |store, _| {
                let result = inner.function(0).unwrap().call(store, &[]);
                if propagate { result } else { Ok(vec![]) }
            });
            assert_eq!(
                host.call(&mut store, &[]),
                if propagate {
                    Err(Trap::Unreachable)
                } else {
                    Ok(vec![])
                }
            );
            let events = sink.take();
            assert_eq!(
                ops(&events),
                if propagate {
                    vec![Op::Call, Op::Trap, Op::HostCall, Op::Call, Op::Trap]
                } else {
                    vec![Op::Call, Op::Trap, Op::HostCall, Op::Call]
                }
            );
            assert_eq!(
                events[3].outcome,
                if propagate {
                    Outcome::Failure
                } else {
                    Outcome::Success
                }
            );
        }
        let module = engine
            .compile_text(
                "(module (tag $secret)
            (func $throw throw $secret) (func (export \"uncaught\") call $throw)
            (func (export \"caught\") block try_table (catch_all 0) call $throw end end))",
            )
            .unwrap();
        let instance = engine
            .instantiate(&module, &Linker::new(), &mut store)
            .unwrap();
        instance.invoke(&mut store, "caught", &[]).unwrap();
        assert_eq!(ops(&sink.take()), [Op::Call]);
        assert!(matches!(
            instance.invoke(&mut store, "uncaught", &[]),
            Err(Trap::UncaughtException(_))
        ));
        let events = sink.take();
        assert_eq!(ops(&events), [Op::Call, Op::Trap]);
        assert!(events.iter().all(|e| e.trap == Some(Reason::Exception)));
        assert!(!format!("{events:?}").contains("secret"));
    }
}

#[test]
fn async_host_futures_suspend_and_finish_once_including_cancellation() {
    for with_caller in [false, true] {
        for cancelled in [false, true] {
            let engine = Engine::default();
            let (store, sink, _) = observed_store(&engine);
            let (entered_tx, entered_rx) = std::sync::mpsc::channel();
            let entered = Arc::new(Mutex::new(Some(entered_tx)));
            let create = move || {
                let entered = entered.clone();
                let mut polls = 0;
                std::future::poll_fn(move |cx| {
                    if let Some(tx) = entered.lock().unwrap().take() {
                        tx.send(()).unwrap();
                    }
                    polls += 1;
                    if cancelled || polls < 5 {
                        if !cancelled {
                            cx.waker().wake_by_ref();
                        }
                        Poll::Pending
                    } else {
                        Poll::Ready(Ok(vec![]))
                    }
                })
            };
            let function = if with_caller {
                Func::host_async_with_caller(signature(), move |_, _| create())
            } else {
                Func::host_async(signature(), move |_| create())
            };
            let call = AsyncExecutor::default().call(store, function, vec![]);
            entered_rx
                .recv_timeout(std::time::Duration::from_secs(10))
                .unwrap();
            if cancelled {
                call.cancel();
            }
            let outcome = call.wait();
            assert_eq!(
                outcome.result(),
                &if cancelled {
                    Err(Trap::Cancelled)
                } else {
                    Ok(vec![])
                }
            );
            let events = sink.take();
            assert_eq!(
                ops(&events),
                if cancelled {
                    vec![Op::HostCall, Op::Call, Op::Trap]
                } else {
                    vec![Op::HostCall, Op::Call]
                }
            );
            assert!(events.iter().all(|e| e.trap
                == if cancelled {
                    Some(Reason::Cancelled)
                } else {
                    None
                }));
            assert!(outcome.store().observer().is_some());
        }
    }
}

#[test]
fn async_required_and_future_failure_are_not_repeated_per_poll() {
    let engine = Engine::default();
    let (mut store, sink, _) = observed_store(&engine);
    let function = Func::host_async(signature(), |_| {
        let mut pending = true;
        std::future::poll_fn(move |cx| {
            if std::mem::take(&mut pending) {
                cx.waker().wake_by_ref();
                Poll::Pending
            } else {
                Poll::Ready(Err(Trap::Host("private future error".into())))
            }
        })
    });
    assert_eq!(function.call(&mut store, &[]), Err(Trap::AsyncRequired));
    assert!(
        sink.take()
            .iter()
            .all(|e| e.trap == Some(Reason::AsyncRequired))
    );
    let outcome = AsyncExecutor::default()
        .call(store, function, vec![])
        .wait();
    assert_eq!(
        outcome.result(),
        &Err(Trap::Host("private future error".into()))
    );
    let events = sink.take();
    assert_eq!(ops(&events), [Op::HostCall, Op::Call, Op::Trap]);
    assert!(events.iter().all(|e| e.trap == Some(Reason::Host)));
    assert!(!format!("{events:?}").contains("private"));
}

#[test]
fn atomic_wait_pending_and_cancel_have_no_host_event() {
    for backend in BACKENDS {
        let engine = engine(backend);
        let module = engine
            .compile_text(
                "(module (memory 1 1 shared)
            (func (result i32) i32.const 0 i32.const 0 i64.const -1 memory.atomic.wait32))",
            )
            .unwrap();
        let (mut store, sink, _) = observed_store(&engine);
        let instance = engine
            .instantiate(&module, &Linker::new(), &mut store)
            .unwrap();
        let mut call = CoreContinuation::new(instance.function(0).unwrap(), vec![]).unwrap();
        for _ in 0..4 {
            assert!(call.resume(&mut store).is_pending());
        }
        assert!(sink.take().is_empty());
        store.cancellation_handle().cancel();
        assert_eq!(call.resume(&mut store), Poll::Ready(Err(Trap::Cancelled)));
        assert_eq!(ops(&sink.take()), [Op::Call, Op::Trap]);
    }
}

#[test]
fn observer_failure_and_tiny_budgets_preserve_typed_trap_and_fuel() {
    struct PanicObserver;
    impl Observer for PanicObserver {
        fn on_event(&self, _: &RuntimeEvent) {
            panic!("observer failed");
        }
    }
    let engine = Engine::default();
    let function = Func::host(signature(), |_| Err(Trap::ProcessExit(77)));
    for budget in [0, 1, 2, 3, 4] {
        let (mut store, sink, _) = observed_store(&engine);
        let handle = ObserverHandle::new(sink.clone(), budget);
        store.set_observer(Some(handle.clone()));
        store.set_fuel(10);
        assert_eq!(function.call(&mut store, &[]), Err(Trap::ProcessExit(77)));
        assert_eq!(store.fuel(), Some(9));
        assert_eq!(handle.stats().attempted, budget);
        assert_eq!(handle.stats().suppressed, 4 - budget);
        assert_eq!(sink.take().len(), budget);
    }
    let handle = ObserverHandle::new(Arc::new(PanicObserver), 100);
    let mut store = engine.new_store();
    store.set_observer(Some(handle.clone()));
    store.set_fuel(10);
    assert_eq!(function.call(&mut store, &[]), Err(Trap::ProcessExit(77)));
    assert_eq!(store.fuel(), Some(9));
    assert!(handle.stats().panicked);
    assert_eq!(handle.stats().attempted, 1);
    assert_eq!(handle.stats().suppressed, 3);
}

#[test]
fn pending_guest_gc_roots_are_released_even_when_events_are_retained() {
    for backend in BACKENDS {
        let engine = engine(backend);
        let module = engine
            .compile_text(
                "(module (type $box (struct (field i32)))
            (import \"h\" \"wait\" (func $wait))
            (func (result i32) i32.const 42 struct.new $box call $wait struct.get $box 0))",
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
        let (mut store, sink, _) = observed_store(&engine);
        let instance = engine.instantiate(&module, &linker, &mut store).unwrap();
        let mut call = CoreContinuation::new(instance.function(1).unwrap(), vec![]).unwrap();
        assert!(call.resume(&mut store).is_pending());
        assert_eq!(store.collect_gc(), 1);
        store.cancellation_handle().cancel();
        assert_eq!(call.resume(&mut store), Poll::Ready(Err(Trap::Cancelled)));
        let events = sink.take();
        assert_eq!(
            ops(&events),
            [Op::GcCollect, Op::HostCall, Op::Call, Op::Trap]
        );
        assert_eq!(store.collect_gc(), 0);
        assert_eq!(events[1].trap, Some(Reason::Cancelled));
    }
}

#[test]
fn engine_store_pool_allocator_and_clone_share_only_policy_and_budget() {
    let sink = Arc::new(Recording::default());
    let handle = ObserverHandle::new(sink.clone(), 100);
    let engine = Engine::new(&Config::new().with_observer(Some(handle.clone())));
    let module = engine
        .compile_text("(module (func (export \"run\")))")
        .unwrap();
    let pool = wasmd::InstancePool::new(
        engine.preinstantiate(&module, &Linker::new()).unwrap(),
        wasmd::PoolConfig {
            max_instances: 4,
            max_reserved_bytes: 65536,
        },
    )
    .unwrap();
    let allocator = wasmd::InstanceAllocator::new(
        wasmd::PoolConfig {
            max_instances: 4,
            max_reserved_bytes: 65536,
        },
        wasmd::PoolReuseConfig::default(),
        None,
    )
    .unwrap();
    let mut pool_store = engine.new_pool_store(&pool);
    let mut allocator_store = engine.new_allocator_store(&allocator);
    let mut cloned = engine.new_store().clone();
    sink.take();
    assert!(pool_store.observer().is_some());
    assert!(allocator_store.observer().is_some());
    assert!(cloned.observer().is_some());
    let function = Func::host(signature(), |_| Ok(vec![]));
    for store in [&mut *pool_store, &mut *allocator_store, &mut cloned] {
        function.call(store, &[]).unwrap();
    }
    assert_eq!(
        ops(&sink.take()),
        [
            Op::HostCall,
            Op::Call,
            Op::HostCall,
            Op::Call,
            Op::HostCall,
            Op::Call
        ]
    );
    assert_eq!(handle.stats().attempted, 7); // one compile and six execution events
    assert!(Store::default().observer().is_none());
}

#[test]
fn fuel_is_a_terminal_gauge_not_a_consumption_delta_across_refills() {
    let engine = Engine::default();
    let (mut store, sink, _) = observed_store(&engine);
    store.set_fuel(10);
    Func::host_with_store(signature(), |store, _| {
        store.set_fuel(500);
        Ok(vec![])
    })
    .call(&mut store, &[])
    .unwrap();
    let events = sink.take();
    assert_eq!(ops(&events), [Op::HostCall, Op::Call, Op::Fuel]);
    assert_eq!(events[2].fuel_remaining, Some(500));
    Func::host_with_store(signature(), |store, _| {
        store.clear_fuel();
        Ok(vec![])
    })
    .call(&mut store, &[])
    .unwrap();
    assert_eq!(ops(&sink.take()), [Op::HostCall, Op::Call]);
}

#[test]
fn invalid_arguments_and_missing_export_never_started_a_continuation() {
    let engine = Engine::default();
    let (mut store, sink, _) = observed_store(&engine);
    let function = Func::host(signature(), |_| Ok(vec![]));
    assert!(function.call(&mut store, &[Value::I32(1)]).is_err());
    assert!(CoreContinuation::new(function, vec![Value::I32(1)]).is_err());
    let module = engine.compile_text("(module)").unwrap();
    let instance = engine
        .instantiate(&module, &Linker::new(), &mut store)
        .unwrap();
    assert!(
        instance
            .invoke(&mut store, "private-missing-export", &[])
            .is_err()
    );
    assert!(sink.take().is_empty());
}
