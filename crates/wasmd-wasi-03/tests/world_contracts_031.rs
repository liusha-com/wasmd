//! Link full worlds generated from the official WIT. The guest bodies are dummies.
use std::sync::Arc;
use wasmd::{ComponentLinker, Engine};
use wasmd_wasi_03::{Wasi03Ctx, add_http_filter_to_linker, add_to_linker};

#[test]
fn complete_stable_world_imports_link_with_explicit_capabilities() {
    let engine = Engine::default();
    let context = Arc::new(
        Wasi03Ctx::builder()
            .stdin_bytes(vec![])
            .capture_stdout()
            .capture_stderr()
            .wall_clock()
            .monotonic_clock()
            .build()
            .unwrap(),
    );
    let mut linker = ComponentLinker::new();
    add_to_linker(&mut linker, &context);
    for bytes in [
        include_bytes!("../../../examples/interop/m28-8/command-contract.wasm").as_slice(),
        include_bytes!("../../../examples/interop/m28-8/service-contract.wasm").as_slice(),
        include_bytes!("../../../examples/interop/wasi-033/command.wasm").as_slice(),
        include_bytes!("../../../examples/interop/wasi-033/service.wasm").as_slice(),
    ] {
        let component = engine.compile_component(bytes).unwrap();
        engine
            .instantiate_component(&component, &linker, &mut engine.new_store())
            .unwrap();
    }
    let filter = engine
        .compile_component(include_bytes!(
            "../../../examples/interop/wasi-033/filter.wasm"
        ))
        .unwrap();
    assert!(
        engine
            .instantiate_component(&filter, &linker, &mut engine.new_store())
            .is_err()
    );
    let mut linker = ComponentLinker::new();
    add_http_filter_to_linker(&mut linker, &context);
    engine
        .instantiate_component(&filter, &linker, &mut engine.new_store())
        .unwrap();
}
