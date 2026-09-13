//! Configures a Core feature profile and inspects cache compatibility metadata.

use wasmd::{Config, Engine, ExecutionBackend, WasmFeature, WasmFeatures};

fn main() -> wasmd::Result<()> {
    let features = WasmFeatures::CORE_3.without(WasmFeature::RelaxedSimd);
    let config = Config::new()
        .with_wasm_features(features)
        .with_execution_backend(ExecutionBackend::Interpreter);
    let engine = Engine::new(&config);

    let module = engine.compile_text(
        "(module (func (export \"extend\") (param i32) (result i32) local.get 0 i32.extend8_s))",
    )?;

    let required = module
        .required_features()
        .iter()
        .map(WasmFeature::as_str)
        .collect::<Vec<_>>()
        .join(", ");
    let backend = module.backend_metadata();
    println!("required features: {required}");
    println!(
        "backend: {} (id {}, version {})",
        backend.backend().as_str(),
        backend.backend().id(),
        backend.version()
    );
    println!("metering version: {}", module.metering_version());

    let cache = module.serialize();
    let restored = engine.deserialize(&cache)?;
    assert_eq!(restored.required_features(), module.required_features());
    Ok(())
}
