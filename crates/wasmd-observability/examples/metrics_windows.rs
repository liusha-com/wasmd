//! Application-owned bounded collection windows; no automatic reset or background task.
use wasmd::{Config, Engine, Linker, ObservedArtifact, ObservedOperation, ObservedOutcome};
use wasmd_observability::Metrics;
fn main() -> Result<(), Box<dyn std::error::Error>> {
    for window in 0..2 {
        let metrics = Metrics::new(3);
        let engine = Engine::new(&Config::new().with_observer(Some(metrics.observer())));
        let module =
            engine.compile_text("(module (func (export \"run\") (result i32) i32.const 42))")?;
        let mut store = engine.new_store();
        let instance = engine.instantiate(&module, &Linker::new(), &mut store)?;
        for _ in 0..2 {
            assert_eq!(
                instance.invoke(&mut store, "run", &[])?,
                [wasmd::Value::I32(42)]
            );
        }
        // Sampling/export happens on this application's control path, after guest calls.
        let snapshot = metrics.snapshot();
        let calls = snapshot
            .series(
                ObservedOperation::Call,
                ObservedArtifact::Core,
                ObservedOutcome::Success,
            )
            .unwrap()
            .events;
        assert_eq!(calls, 1);
        assert_eq!(snapshot.delivery.suppressed, 1);
        println!(
            "window={window} calls={calls} suppressed={}",
            snapshot.delivery.suppressed
        );
        // The next iteration explicitly constructs a fresh Engine/collector scope.
        // Do not reuse a Meter identity for independent windows without a reset policy.
    }
    Ok(())
}
