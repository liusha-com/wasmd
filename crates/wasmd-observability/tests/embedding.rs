//! Real Engine/Store integration, including interpreter and optional Cranelift.
use wasmd::{
    Config, Engine, ExecutionBackend, FunctionType, GcStepStatus, GcWorkBudget, InstancePool,
    Linker, ObservedArtifact as Artifact, ObservedOperation as Op, ObservedOutcome as Outcome,
    ObservedTrap, PoolConfig, Value,
};
use wasmd_observability::{Metrics, Snapshot};

#[cfg(feature = "cranelift")]
const BACKENDS: [ExecutionBackend; 2] =
    [ExecutionBackend::Interpreter, ExecutionBackend::Cranelift];
#[cfg(not(feature = "cranelift"))]
const BACKENDS: [ExecutionBackend; 1] = [ExecutionBackend::Interpreter];

fn count(snapshot: &Snapshot, op: Op, artifact: Artifact, outcome: Outcome) -> u64 {
    snapshot.series(op, artifact, outcome).unwrap().events
}

#[test]
fn engine_host_trap_and_fuel_on_each_backend() {
    for backend in BACKENDS {
        let metrics = Metrics::new(100);
        let engine = Engine::new(
            &Config::new()
                .with_execution_backend(backend)
                .with_observer(Some(metrics.observer())),
        );
        let module = engine
            .compile_text(
                "(module
            (import \"secret-host\" \"secret-fn\" (func $host))
            (func (export \"secret-ok\") (result i32) call $host i32.const 42)
            (func (export \"secret-trap\") unreachable))",
            )
            .unwrap();
        assert!(engine.compile(b"private-invalid-module").is_err());
        let mut linker = Linker::new();
        linker.define_host_function(
            "secret-host",
            "secret-fn",
            FunctionType {
                parameters: vec![],
                results: vec![],
            },
            |_| Ok(vec![]),
        );
        let mut store = engine.new_store();
        let instance = engine.instantiate(&module, &linker, &mut store).unwrap();
        store.set_fuel(1000);
        assert_eq!(
            instance.invoke(&mut store, "secret-ok", &[]).unwrap(),
            [Value::I32(42)]
        );
        assert!(instance.invoke(&mut store, "secret-trap", &[]).is_err());
        let snapshot = metrics.snapshot();
        for op in [Op::Compile, Op::Instantiate, Op::Call, Op::HostCall] {
            assert_eq!(count(&snapshot, op, Artifact::Core, Outcome::Success), 1);
        }
        assert_eq!(
            count(&snapshot, Op::Compile, Artifact::Core, Outcome::Failure),
            1
        );
        assert_eq!(
            count(&snapshot, Op::Call, Artifact::Core, Outcome::Failure),
            1
        );
        assert_eq!(snapshot.traps(ObservedTrap::Fault), Some(1));
        assert_eq!(snapshot.fuel_remaining, store.fuel());
        assert_eq!(
            count(&snapshot, Op::Fuel, Artifact::Core, Outcome::Success),
            2
        );
        assert_eq!(snapshot.rejected + snapshot.dropped, 0);
        let mut exported = String::new();
        snapshot.visit(|p| {
            use std::fmt::Write;
            write!(exported, "{p:?}").unwrap();
        });
        assert!(!exported.contains("secret") && !exported.contains("private"));
    }
}

#[test]
fn gc_step_reports_and_latest_pool_state_are_not_summed() {
    for backend in BACKENDS {
        let engine = Engine::new(&Config::new().with_execution_backend(backend));
        let module = engine.compile_text("(module)").unwrap();
        let pool = InstancePool::new(
            engine.preinstantiate(&module, &Linker::new()).unwrap(),
            PoolConfig {
                max_instances: 1,
                max_reserved_bytes: 0,
            },
        )
        .unwrap();
        let metrics = Metrics::new(100);
        let mut store = engine.new_pool_store(&pool);
        store.set_observer(Some(metrics.observer()));
        store.collect_gc();
        let report = store.collect_gc_step(GcWorkBudget::default()).unwrap();
        assert_eq!(report.status, GcStepStatus::Idle);
        assert_eq!(metrics.snapshot().gc.unwrap().step, Some(report));
        store.release_gc_pending();
        assert!(metrics.snapshot().gc.unwrap().step.is_none());
        drop(pool.instantiate(&mut store).unwrap());
        for _ in 0..3 {
            pool.observe_state(&metrics.observer());
        }
        let snapshot = metrics.snapshot();
        assert_eq!(snapshot.pool.unwrap().metrics, pool.metrics());
        assert_eq!(snapshot.pool.unwrap().metrics.released, 1);
        assert_eq!(snapshot.pool.unwrap().metrics.admitted, 1);
        assert_eq!(
            count(
                &snapshot,
                Op::PoolState,
                Artifact::Runtime,
                Outcome::Success
            ),
            3
        );
        assert_eq!(
            count(
                &snapshot,
                Op::PoolAdmission,
                Artifact::Runtime,
                Outcome::Success
            ),
            1
        );
        assert_eq!(snapshot.rejected + snapshot.dropped, 0);
        let mut released = Vec::new();
        for _ in 0..2 {
            snapshot.visit(|p| {
                if wasmd_observability::METRIC_DEFINITIONS[p.metric].name
                    == "wasmd.snapshot.pool.released"
                {
                    released.push(p.value);
                }
            });
        }
        assert_eq!(released, [1, 1]);
    }
}

#[test]
fn adapter_is_opt_in_and_owning_handle_retains_no_engine_or_store() {
    let metrics = Metrics::new(100);
    let engine = Engine::default();
    engine.compile_text("(module)").unwrap();
    assert_eq!(metrics.snapshot().delivery.attempted, 0);
    {
        let engine = Engine::new(&Config::new().with_observer(Some(metrics.observer())));
        engine.compile_text("(module)").unwrap();
    }
    assert_eq!(metrics.snapshot().delivery.attempted, 1);
    assert_eq!(
        count(
            &metrics.snapshot(),
            Op::Compile,
            Artifact::Core,
            Outcome::Success
        ),
        1
    );
}
