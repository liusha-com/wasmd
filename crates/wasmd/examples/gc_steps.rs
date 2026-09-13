//! Schedule bounded graph work separately from potentially unbounded destruction.
use wasmd::{Config, Engine, GcStepStatus, GcWorkBudget, Linker};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let engine = Engine::new(&Config::new());
    let module = engine.compile_text(
        r#"(module
        (type $n (struct (field (mut (ref null $n)))))
        (func (export "cycle") (local $n (ref $n))
            struct.new_default $n local.tee $n local.get $n struct.set $n 0))"#,
    )?;
    let mut store = engine.new_store();
    let instance = engine.instantiate(&module, &Linker::new(), &mut store)?;
    for _ in 0..5 {
        instance.invoke(&mut store, "cycle", &[])?;
    }
    let budget = GcWorkBudget {
        max_slots: 2,
        max_objects: 2,
        max_values: 4,
    };
    loop {
        let report = store.collect_gc_step(budget)?;
        println!(
            "{:?}: slots={} candidates={} visits={} detached={}",
            report.status,
            report.scanned_slots,
            report.candidate_objects,
            report.visited_values,
            report.detached_objects
        );
        // Deliberate unbounded phase: schedule this where host destructors are acceptable.
        store.release_gc_pending();
        match report.status {
            GcStepStatus::Progress => (),
            GcStepStatus::PassComplete | GcStepStatus::Idle => break,
            _ => {
                return Err(
                    format!("caller must adjust scheduling/budget: {:?}", report.status).into(),
                );
            }
        }
    }
    let stats = store.gc_stats();
    println!(
        "live={} steps={} releases={} full_collections={}",
        stats.live_objects, stats.steps, stats.release_calls, stats.collections
    );
    assert_eq!(stats.live_objects, 0);
    Ok(())
}
