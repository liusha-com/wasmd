//! M28.8 complete stable command/service import linkage (dummy bodies never run).
use std::sync::Arc;
use wasmd::{ComponentLinker, Engine};
use wasmd_wasi_03::{Wasi03Ctx, add_to_linker};

#[test]
fn complete_stable_world_imports_link_with_explicit_capabilities() {
    {
        let engine = Engine::default();
        for bytes in [
            include_bytes!("../../../examples/interop/m28-8/command-contract.wasm").as_slice(),
            include_bytes!("../../../examples/interop/m28-8/service-contract.wasm").as_slice(),
        ] {
            let component = engine.compile_component(bytes).unwrap();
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
            engine
                .instantiate_component(&component, &linker, &mut engine.new_store())
                .unwrap();
        }
    }
}
