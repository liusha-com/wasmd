//! Explicit, in-process metrics; no subscriber/provider or transport is installed.
use wasmd::{Config, Engine, Linker, ObservedArtifact, ObservedOperation, ObservedOutcome};
use wasmd_observability::Metrics;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let metrics = Metrics::new(10_000);
    let engine = Engine::new(&Config::new().with_observer(Some(metrics.observer())));
    let module =
        engine.compile_text("(module (func (export \"run\") (result i32) i32.const 42))")?;
    let mut store = engine.new_store();
    let instance = engine.instantiate(&module, &Linker::new(), &mut store)?;
    println!("result: {:?}", instance.invoke(&mut store, "run", &[])?);
    // Snapshot/export on the application's control path, never from a host callback.
    let snapshot = metrics.snapshot();
    let call = snapshot
        .series(
            ObservedOperation::Call,
            ObservedArtifact::Core,
            ObservedOutcome::Success,
        )
        .expect("known fixed labels");
    println!(
        "calls={} samples={} suppressed={} dropped={}",
        call.events, call.latency.count, snapshot.delivery.suppressed, snapshot.dropped
    );
    #[cfg(feature = "tracing")]
    snapshot.emit_tracing(); // No subscriber: no external output by default.
    #[cfg(feature = "opentelemetry")]
    {
        let meter = opentelemetry::global::meter("wasmd-example");
        wasmd_observability::OpenTelemetryExporter::new(&meter).publish(&snapshot);
        // Default global provider is a no-op; real SDK setup belongs to the application.
    }
    Ok(())
}
