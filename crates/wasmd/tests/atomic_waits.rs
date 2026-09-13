//! M21.3: wait/notify semantics, lifetime, metering and cooperative scheduling.
use std::sync::{Arc, Barrier, mpsc};
use std::task::Poll;
use std::time::{Duration, Instant};
use wasmd::{
    Config, Engine, ExecutionBackend, Extern, Instance, Linker, Memory, Module, RuntimeConfig,
    Store, Trap, Value, WasmFeature, WasmFeatures,
};
use wasmd_runtime::CoreContinuation;
use wasmd_types::{IndexType, Limits, MemoryType};

#[cfg(feature = "cranelift")]
const BACKENDS: [ExecutionBackend; 2] =
    [ExecutionBackend::Interpreter, ExecutionBackend::Cranelift];
#[cfg(not(feature = "cranelift"))]
const BACKENDS: [ExecutionBackend; 1] = [ExecutionBackend::Interpreter];

struct Fixture {
    engine: Engine,
    module: Module,
    memory: Memory,
    address64: bool,
}

impl Fixture {
    fn new(backend: ExecutionBackend, address64: bool, shared: bool, limit: usize) -> Self {
        let engine = Engine::new(
            &Config::new()
                .with_execution_backend(backend)
                .with_wasm_features(WasmFeatures::ALL),
        );
        let address = if address64 { "i64" } else { "i32" };
        let qualifier = if shared { "shared" } else { "" };
        let memory64 = if address64 { "i64" } else { "" };
        let module = engine
            .compile_text(&format!(
                r#"(module
            (import "h" "m" (memory {memory64} 1 2 {qualifier}))
            (func (export "wait32") (param {address} i32 i64) (result i32)
                local.get 0 local.get 1 local.get 2 memory.atomic.wait32 i32.const 0 i32.add)
            (func (export "wait64") (param {address} i64 i64) (result i32)
                local.get 0 local.get 1 local.get 2 memory.atomic.wait64 i32.const 0 i32.add)
            (func (export "notify") (param {address} i32) (result i32)
                local.get 0 local.get 1 memory.atomic.notify i32.const 0 i32.add)
            (func (export "nested") (param {address} i32 i64) (result i32)
                block (result i32) local.get 0 local.get 1 local.get 2 call 0 end))"#
            ))
            .unwrap();
        #[cfg(feature = "cranelift")]
        if backend == ExecutionBackend::Cranelift {
            assert_eq!(module.backend_coverage().hybrid_functions(), 3);
        }
        let memory = Memory::new(
            MemoryType {
                limits: Limits {
                    min: 1,
                    max: Some(2),
                },
                index_type: if address64 {
                    IndexType::I64
                } else {
                    IndexType::I32
                },
                shared,
                page_size_log2: None,
            },
            &Store::new(RuntimeConfig {
                max_memory_waiters: limit,
                ..RuntimeConfig::default()
            }),
        )
        .unwrap();
        Self {
            engine,
            module,
            memory,
            address64,
        }
    }

    fn agent(&self) -> (Store, Instance) {
        let mut store = self.engine.new_store();
        let mut linker = Linker::new();
        linker.define("h", "m", Extern::Memory(self.memory.clone()));
        let instance = self
            .engine
            .instantiate(&self.module, &linker, &mut store)
            .unwrap();
        (store, instance)
    }

    fn address(&self, value: u64) -> Value {
        if self.address64 {
            Value::I64(value)
        } else {
            Value::I32(u32::try_from(value).unwrap())
        }
    }

    fn wait(
        &self,
        instance: &Instance,
        wide: bool,
        address: u64,
        expected: u64,
        timeout: i64,
    ) -> CoreContinuation {
        CoreContinuation::new(
            instance.function(u32::from(wide)).unwrap(),
            vec![
                self.address(address),
                if wide {
                    Value::I64(expected)
                } else {
                    Value::I32(u32::try_from(expected).unwrap())
                },
                Value::I64(u64::from_le_bytes(timeout.to_le_bytes())),
            ],
        )
        .unwrap()
    }

    fn notify(&self, address: u64, count: u32) -> u32 {
        let (mut store, instance) = self.agent();
        let values = instance
            .invoke(
                &mut store,
                "notify",
                &[self.address(address), Value::I32(count)],
            )
            .unwrap();
        let [Value::I32(value)] = values.as_slice() else {
            panic!("notify result")
        };
        *value
    }
}

fn ready(value: u32) -> Poll<Result<Vec<Value>, Trap>> {
    Poll::Ready(Ok(vec![Value::I32(value)]))
}

#[test]
fn wait_notify_has_an_independent_opt_in_and_cache_identity() {
    let source = "(module (memory 1) (func i32.const 0 i32.const 0 memory.atomic.notify drop))";
    for features in [
        WasmFeatures::CORE_3,
        WasmFeatures::ALL.without(WasmFeature::AtomicWaitNotify),
    ] {
        assert!(
            Engine::new(&Config::new().with_wasm_features(features))
                .compile_text(source)
                .unwrap_err()
                .message()
                .contains("atomic-wait-notify")
        );
    }
    let features = WasmFeatures::EMPTY.with(WasmFeature::AtomicWaitNotify);
    let engine = Engine::new(&Config::new().with_wasm_features(features));
    let module = engine.compile_text(source).unwrap();
    assert_eq!(module.required_features(), features);
    assert!(engine.deserialize(&module.serialize()).is_ok());
    assert!(Engine::default().deserialize(&module.serialize()).is_err());
    assert_eq!(WasmFeatures::default().bits(), 0x3fff);
    assert_eq!(WasmFeature::AtomicWaitNotify as u8, 16);
    let wait = engine.compile_text("(module (memory 1) (func i32.const 0 i64.const 0 i64.const -1 memory.atomic.wait64 drop))").unwrap();
    assert_eq!(wait.required_features(), features); // Sharedness is checked at execution.
}

#[test]
fn validation_checks_wait_notify_stack_alignment_and_memory_indices() {
    let engine = Engine::new(&Config::new().with_wasm_features(WasmFeatures::ALL));
    for source in [
        "(module (func i32.const 0 i32.const 0 memory.atomic.notify drop))",
        "(module (memory 1) (func i32.const 0 i64.const 0 memory.atomic.notify drop))",
        "(module (memory 1) (func i32.const 0 i32.const 0 memory.atomic.notify align=2 drop))",
        "(module (memory 1) (func i32.const 0 i32.const 0 memory.atomic.notify align=8 drop))",
        "(module (memory 1) (func i32.const 0 i32.const 0 i32.const 0 memory.atomic.wait32 drop))",
        "(module (memory 1) (func i32.const 0 i32.const 0 i64.const 0 memory.atomic.wait64 drop))",
        "(module (memory 1) (func i32.const 0 i64.const 0 i64.const 0 memory.atomic.wait64 align=4 drop))",
        "(module (memory 1) (func i32.const 0 i32.const 0 i64.const 0 memory.atomic.wait32 align=2 drop))",
        "(module (memory 1) (func i32.const 0 i32.const 0 i64.const 0 memory.atomic.wait32 align=8 drop))",
        "(module (memory 1) (func i32.const 0 i32.const 0 i64.const 0 memory.atomic.wait32 1 drop))",
        "(module (memory i64 1) (func i32.const 0 i32.const 0 i64.const 0 memory.atomic.wait32 drop))",
        "(module (memory 1) (global i32 (memory.atomic.notify (i32.const 0) (i32.const 0))))",
    ] {
        assert!(engine.compile_text(source).is_err(), "accepted: {source}");
    }
}

#[test]
fn result_codes_widths_sharedness_alignment_and_bounds_on_both_backends() {
    for backend in BACKENDS {
        for address64 in [false, true] {
            for shared in [false, true] {
                let fixture = Fixture::new(backend, address64, shared, 8);
                for wide in [false, true] {
                    let (mut store, instance) = fixture.agent();
                    for (address, expected, timeout, result) in [
                        (
                            0,
                            1,
                            -1,
                            if shared {
                                ready(1)
                            } else {
                                Poll::Ready(Err(Trap::AtomicWaitUnshared))
                            },
                        ),
                        (
                            0,
                            0,
                            0,
                            if shared {
                                ready(2)
                            } else {
                                Poll::Ready(Err(Trap::AtomicWaitUnshared))
                            },
                        ),
                        (1, 0, 0, Poll::Ready(Err(Trap::UnalignedAtomic))),
                        (65537, 0, 0, Poll::Ready(Err(Trap::UnalignedAtomic))),
                        (
                            65536,
                            0,
                            0,
                            Poll::Ready(Err(if shared {
                                Trap::MemoryOutOfBounds
                            } else {
                                Trap::AtomicWaitUnshared
                            })),
                        ),
                    ] {
                        assert_eq!(
                            fixture
                                .wait(&instance, wide, address, expected, timeout)
                                .resume(&mut store),
                            result
                        );
                    }
                }
                assert_eq!(fixture.notify(0, u32::MAX), 0);
                let (mut store, instance) = fixture.agent();
                for (address, trap) in
                    [(1, Trap::UnalignedAtomic), (65536, Trap::MemoryOutOfBounds)]
                {
                    assert_eq!(
                        instance.invoke(
                            &mut store,
                            "notify",
                            &[fixture.address(address), Value::I32(0)]
                        ),
                        Err(trap)
                    );
                }
            }
        }
    }
}

#[test]
fn wait_widths_share_only_the_same_memory_address_and_notify_count() {
    for backend in BACKENDS {
        let fixture = Fixture::new(backend, false, true, 8);
        let mut agents: Vec<_> = (0..4)
            .map(|index| {
                let (mut store, instance) = fixture.agent();
                let mut wait = fixture.wait(
                    &instance,
                    index % 2 == 0,
                    if index == 3 { 8 } else { 0 },
                    0,
                    -1,
                );
                assert!(wait.resume(&mut store).is_pending());
                (store, instance, wait)
            })
            .collect();
        assert_eq!(fixture.notify(0, 0), 0);
        assert_eq!(Fixture::new(backend, false, true, 8).notify(0, u32::MAX), 0);
        assert_eq!(fixture.notify(0, 1), 1);
        let mut completed = 0;
        for (store, _, wait) in &mut agents {
            if let Poll::Ready(result) = wait.resume(store) {
                assert_eq!(result, Ok(vec![Value::I32(0)]));
                completed += 1;
            }
        }
        assert_eq!(completed, 1);
        assert_eq!(fixture.notify(0, u32::MAX), 2);
        assert_eq!(fixture.notify(0, u32::MAX), 0);
        let (store, _, wait) = &mut agents[3];
        assert!(wait.resume(store).is_pending());
        assert_eq!(fixture.notify(8, 1), 1);
        let (store, _, wait) = &mut agents[3];
        assert_eq!(wait.resume(store), ready(0));
    }
}

#[test]
fn dropping_cancelling_and_wrong_store_resume_release_creator_queue_budget() {
    for backend in BACKENDS {
        let fixture = Fixture::new(backend, false, true, 1);
        let (mut store, instance) = fixture.agent();
        for mode in 0..3 {
            let mut first = fixture.wait(&instance, false, 0, 0, -1);
            assert!(first.resume(&mut store).is_pending());
            let (mut other, other_instance) = fixture.agent();
            assert_eq!(
                fixture
                    .wait(&other_instance, false, 8, 0, -1)
                    .resume(&mut other),
                Poll::Ready(Err(Trap::AtomicWaitersExhausted))
            );
            // Mismatch/zero timeout need no queue slot even at capacity.
            assert_eq!(
                fixture
                    .wait(&other_instance, false, 0, 1, -1)
                    .resume(&mut other),
                ready(1)
            );
            assert_eq!(
                fixture
                    .wait(&other_instance, false, 0, 0, 0)
                    .resume(&mut other),
                ready(2)
            );
            match mode {
                0 => drop(first),
                1 => {
                    store.cancellation_handle().cancel();
                    assert_eq!(first.resume(&mut store), Poll::Ready(Err(Trap::Cancelled)));
                    store.reset_cancellation();
                }
                _ => assert!(
                    matches!(first.resume(&mut other), Poll::Ready(Err(Trap::Host(message))) if message.contains("different Store"))
                ),
            }
            assert_eq!(fixture.notify(0, u32::MAX), 0);
            let mut replacement = fixture.wait(&instance, true, 0, 0, -1);
            assert!(replacement.resume(&mut store).is_pending());
            assert_eq!(fixture.notify(0, 1), 1);
            assert_eq!(replacement.resume(&mut store), ready(0));
        }
    }
}

#[test]
fn cooperative_wait_preserves_nested_frames_and_charges_fuel_once() {
    for backend in BACKENDS {
        let fixture = Fixture::new(backend, false, true, 1);
        let (mut store, instance) = fixture.agent();
        store.set_fuel(7);
        let mut wait = fixture.wait(&instance, false, 0, 0, -1);
        assert!(wait.resume(&mut store).is_pending());
        assert_eq!(store.fuel(), Some(2));
        for _ in 0..100 {
            assert!(wait.resume(&mut store).is_pending());
        }
        assert_eq!(store.fuel(), Some(2));
        assert_eq!(fixture.notify(0, 1), 1);
        assert_eq!(wait.resume(&mut store), ready(0));
        assert_eq!(store.fuel(), Some(0));
        store.set_fuel(4);
        assert_eq!(
            fixture.wait(&instance, false, 0, 0, -1).resume(&mut store),
            Poll::Ready(Err(Trap::OutOfFuel))
        );
        assert_eq!(fixture.notify(0, 1), 0);
        store.set_fuel(100);
        let mut nested = CoreContinuation::new(
            instance.function(3).unwrap(),
            vec![Value::I32(0), Value::I32(0), Value::I64(u64::MAX)],
        )
        .unwrap();
        assert!(nested.resume(&mut store).is_pending());
        let mut second = fixture.wait(&instance, false, 0, 0, 0);
        assert_eq!(second.resume(&mut store), ready(2)); // Same scheduler thread remains usable.
        assert_eq!(fixture.notify(0, 1), 1);
        assert_eq!(nested.resume(&mut store), ready(0));
    }
}

#[test]
fn finite_timeout_expires_without_notification_and_reclaims_queue() {
    for backend in BACKENDS {
        let fixture = Fixture::new(backend, false, true, 1);
        let (mut store, instance) = fixture.agent();
        let start = Instant::now();
        assert_eq!(
            instance.invoke(
                &mut store,
                "wait32",
                &[Value::I32(0), Value::I32(0), Value::I64(2_000_000)]
            ),
            Ok(vec![Value::I32(2)])
        );
        assert!(start.elapsed() >= Duration::from_millis(2));
        assert!(start.elapsed() < Duration::from_secs(5));
        assert_eq!(fixture.notify(0, 1), 0);
        let mut next = fixture.wait(&instance, true, 0, 0, -1);
        assert!(next.resume(&mut store).is_pending());
        drop(next);
    }
}

#[test]
fn expired_waiters_are_not_counted_as_notified() {
    let fixture = Fixture::new(ExecutionBackend::Interpreter, false, true, 2);
    let (mut store, instance) = fixture.agent();
    let mut expired = fixture.wait(&instance, false, 0, 0, 20_000_000);
    assert!(expired.resume(&mut store).is_pending());
    let mut live = fixture.wait(&instance, true, 0, 0, -1);
    assert!(live.resume(&mut store).is_pending());
    std::thread::sleep(Duration::from_millis(25));
    assert_eq!(fixture.notify(0, 1), 1);
    assert_eq!(expired.resume(&mut store), ready(2));
    assert_eq!(live.resume(&mut store), ready(0));
}

#[test]
fn cancellation_and_repeated_epoch_wakes_interrupt_synchronous_parking() {
    for backend in BACKENDS {
        for epoch in [false, true] {
            let fixture = Fixture::new(backend, false, true, 1);
            let (mut store, instance) = fixture.agent();
            let cancellation = store.cancellation_handle();
            if epoch {
                store.set_epoch_deadline(3);
            }
            let (started_tx, started_rx) = mpsc::channel();
            let (done_tx, done_rx) = mpsc::channel();
            let worker = std::thread::spawn(move || {
                started_tx.send(()).unwrap();
                done_tx
                    .send(instance.invoke(
                        &mut store,
                        "wait32",
                        &[Value::I32(0), Value::I32(0), Value::I64(u64::MAX)],
                    ))
                    .unwrap();
            });
            started_rx.recv_timeout(Duration::from_secs(5)).unwrap();
            std::thread::sleep(Duration::from_millis(5));
            if epoch {
                for _ in 0..3 {
                    let _ = fixture.engine.increment_epoch();
                    std::thread::sleep(Duration::from_millis(5));
                }
            } else {
                cancellation.cancel();
            }
            let result = done_rx.recv_timeout(Duration::from_secs(5));
            cancellation.cancel(); // Bounded cleanup even if the assertion detects a regression.
            assert_eq!(
                result.unwrap(),
                Err(if epoch {
                    Trap::EpochDeadlineReached
                } else {
                    Trap::Cancelled
                })
            );
            worker.join().unwrap();
            assert_eq!(fixture.notify(0, 1), 0);
        }
    }
}

#[test]
fn compare_enqueue_notify_race_never_loses_a_wakeup() {
    for backend in BACKENDS {
        let fixture = Fixture::new(backend, false, true, 1);
        for _ in 0..100 {
            fixture.memory.write(0, &[0; 4]).unwrap();
            let (mut store, instance) = fixture.agent();
            let cancellation = store.cancellation_handle();
            let barrier = Arc::new(Barrier::new(2));
            let start = barrier.clone();
            let (tx, rx) = mpsc::channel();
            let worker = std::thread::spawn(move || {
                start.wait();
                tx.send(instance.invoke(
                    &mut store,
                    "wait32",
                    &[Value::I32(0), Value::I32(0), Value::I64(u64::MAX)],
                ))
                .unwrap();
            });
            barrier.wait();
            fixture.memory.write(0, &1_u32.to_le_bytes()).unwrap();
            let notified = fixture.notify(0, 1);
            let result = rx.recv_timeout(Duration::from_secs(5));
            cancellation.cancel();
            assert_eq!(
                result.unwrap(),
                Ok(vec![Value::I32(u32::from(notified != 1))])
            );
            worker.join().unwrap();
            assert_eq!(fixture.notify(0, 1), 0);
        }
    }
}

#[test]
fn growth_preserves_wait_identity_and_memory64_effective_addresses_do_not_wrap() {
    for backend in BACKENDS {
        let fixture = Fixture::new(backend, true, true, 2);
        let (mut store, instance) = fixture.agent();
        let mut wait = fixture.wait(&instance, true, 0, 0, -1);
        assert!(wait.resume(&mut store).is_pending());
        assert_eq!(fixture.memory.grow(1), Ok(Some(1)));
        assert_eq!(fixture.notify(0, 1), 1);
        assert_eq!(wait.resume(&mut store), ready(0));
        assert_eq!(
            fixture
                .wait(&instance, true, 65536, 0, 0)
                .resume(&mut store),
            ready(2)
        );
        for (address, expected) in [
            (u64::MAX, Trap::UnalignedAtomic),
            (u64::MAX - 7, Trap::MemoryOutOfBounds),
        ] {
            assert_eq!(
                fixture
                    .wait(&instance, true, address, 0, 0)
                    .resume(&mut store),
                Poll::Ready(Err(expected))
            );
        }
        let module = fixture.engine.compile_text(r#"(module (memory i64 1 1 shared)
            (func (export "wait") (param i64) (result i32) local.get 0 i64.const 0 i64.const 0 memory.atomic.wait64 offset=18446744073709551615)
            (func (export "notify") (param i64) (result i32) local.get 0 i32.const 0 memory.atomic.notify offset=18446744073709551615))"#).unwrap();
        let instance = fixture
            .engine
            .instantiate(&module, &Linker::new(), &mut store)
            .unwrap();
        for name in ["wait", "notify"] {
            assert_eq!(
                instance.invoke(&mut store, name, &[Value::I64(1)]),
                Err(Trap::MemoryOutOfBounds)
            );
            assert_eq!(
                instance.invoke(&mut store, name, &[Value::I64(2)]),
                Err(Trap::UnalignedAtomic)
            );
        }
    }
}

#[test]
fn full_width_expected_values_and_signed_timeout_boundaries() {
    for backend in BACKENDS {
        let fixture = Fixture::new(backend, false, true, 1);
        fixture
            .memory
            .write(0, &0x8000_0001_ffff_ffff_u64.to_le_bytes())
            .unwrap();
        let (mut store, instance) = fixture.agent();
        assert_eq!(
            fixture
                .wait(&instance, true, 0, u64::from(u32::MAX), 0)
                .resume(&mut store),
            ready(1)
        );
        for timeout in [i64::MIN, -1, i64::MAX] {
            let mut wait = fixture.wait(&instance, true, 0, 0x8000_0001_ffff_ffff, timeout);
            assert!(wait.resume(&mut store).is_pending());
            assert_eq!(fixture.notify(0, 1), 1);
            assert_eq!(wait.resume(&mut store), ready(0));
            let mut narrow = fixture.wait(&instance, false, 0, u64::from(u32::MAX), timeout);
            assert!(narrow.resume(&mut store).is_pending());
            assert_eq!(fixture.notify(0, 1), 1);
            assert_eq!(narrow.resume(&mut store), ready(0));
        }
    }
}

#[test]
fn nonzero_memory_indices_offsets_and_multi_memory_feature_gate() {
    for backend in BACKENDS {
        let engine = Engine::new(
            &Config::new()
                .with_execution_backend(backend)
                .with_wasm_features(WasmFeatures::ALL),
        );
        let module = engine.compile_text(r#"(module (memory 1) (memory 1 1 shared)
            (func (export "wait") (result i32) i32.const 0 i64.const 0 i64.const -1 memory.atomic.wait64 1 offset=8)
            (func (export "wrong") (result i32) i32.const 8 i32.const 1 memory.atomic.notify 0)
            (func (export "notify") (result i32) i32.const 4 i32.const 1 memory.atomic.notify 1 offset=4))"#).unwrap();
        let mut store = engine.new_store();
        let instance = engine
            .instantiate(&module, &Linker::new(), &mut store)
            .unwrap();
        let mut wait = CoreContinuation::new(instance.function(0).unwrap(), vec![]).unwrap();
        assert!(wait.resume(&mut store).is_pending());
        assert_eq!(
            instance.invoke(&mut store, "wrong", &[]),
            Ok(vec![Value::I32(0)])
        );
        assert_eq!(
            instance.invoke(&mut store, "notify", &[]),
            Ok(vec![Value::I32(1)])
        );
        assert_eq!(wait.resume(&mut store), ready(0));
    }
    let engine = Engine::new(
        &Config::new().with_wasm_features(WasmFeatures::ALL.without(WasmFeature::MultiMemory)),
    );
    assert!(
        engine
            .compile_text(
                "(module (memory 1) (memory 1) (func i32.const 0 i32.const 0 memory.atomic.notify 1 drop))"
            )
            .is_err()
    );
}

#[test]
fn suspended_wait_holds_pool_reservation_until_terminal_cleanup() {
    let engine = Engine::new(&Config::new().with_wasm_features(WasmFeatures::ALL));
    let module = engine.compile_text("(module (memory 1 2 shared) (func (result i32) i32.const 0 i32.const 0 i64.const -1 memory.atomic.wait32))").unwrap();
    let plan = engine.preinstantiate(&module, &Linker::new()).unwrap();
    let pool = wasmd::InstancePool::new(
        plan,
        wasmd::PoolConfig {
            max_instances: 1,
            max_reserved_bytes: 2 * 65536,
        },
    )
    .unwrap();
    let mut store = engine.new_store();
    let lease = pool.instantiate(&mut store).unwrap();
    let mut call = CoreContinuation::new(lease.instance().function(0).unwrap(), vec![]).unwrap();
    assert!(call.resume(&mut store).is_pending());
    drop(lease);
    assert_eq!(pool.metrics().in_use, 1);
    assert!(pool.instantiate(&mut engine.new_store()).is_err());
    drop(call);
    assert_eq!(pool.metrics().in_use, 0);
    assert_eq!(pool.metrics().reserved_bytes, 0);
    assert!(pool.instantiate(&mut engine.new_store()).is_ok());
}

#[test]
fn dropping_async_call_cancels_parked_wait_and_releases_single_worker() {
    let fixture = Fixture::new(ExecutionBackend::Interpreter, false, true, 1);
    let executor = wasmd::AsyncExecutor::new(wasmd::AsyncConfig {
        worker_threads: std::num::NonZeroUsize::new(1).unwrap(),
        ..wasmd::AsyncConfig::default()
    });
    let (store, instance) = fixture.agent();
    let call = executor.invoke(
        store,
        instance,
        "wait32",
        vec![Value::I32(0), Value::I32(0), Value::I64(u64::MAX)],
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    while executor.metrics().started == 0 && Instant::now() < deadline {
        std::thread::yield_now();
    }
    assert_eq!(executor.metrics().started, 1);
    drop(call);
    let next = executor.execute(fixture.engine.new_store(), |_| Ok(42));
    while !next.is_finished() && Instant::now() < deadline {
        std::thread::yield_now();
    }
    assert!(next.is_finished());
    assert_eq!(next.wait().result(), &Ok(42));
    assert_eq!(fixture.notify(0, 1), 0);
    assert_eq!(executor.metrics().cancelled, 1);
}
