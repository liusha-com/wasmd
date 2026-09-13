//! WASI 0.3 component-host integration tests.

use std::{fs, path::PathBuf, sync::Arc};

use wasmd::{AsyncExecutor, CanonicalValue, ComponentLinker, Engine};
use wasmd_wasi_03::{
    WASI_03_ASYNC_TRANSFER_FAMILIES, WASI_03_INTERFACE_FAMILIES, WASI_03_OPERATIONAL_FAMILIES,
    WASI_03_REVISION, WASI_03_VERSION, Wasi03Ctx, add_to_linker, command_export_name,
};

#[test]
fn locked_inventory_matches_the_ratified_host_contract() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../spec/wasi-03-inventory.json");
    let inventory: serde_json::Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    assert_eq!(inventory["schema"], "wasmd.wasi-03-inventory/v1");
    assert_eq!(inventory["version"], WASI_03_VERSION);
    assert_eq!(inventory["revision"], WASI_03_REVISION);
    assert_eq!(
        inventory["interface_families"],
        serde_json::json!(WASI_03_INTERFACE_FAMILIES)
    );
    assert_eq!(
        inventory["operational_families"],
        serde_json::json!(WASI_03_OPERATIONAL_FAMILIES)
    );
    assert_eq!(
        inventory["async_transfer_families"],
        serde_json::json!(WASI_03_ASYNC_TRANSFER_FAMILIES)
    );
    assert_eq!(inventory["default_capabilities"]["tcp"], false);
}

#[test]
fn discovers_the_ratified_async_command_export() {
    let engine = Engine::default();
    let bytes = wasmd_text::encode(
        r#"(component
            (type $run (func async (result (result))))
            (type $run-instance (instance (export "run" (func (type $run)))))
            (import "command" (instance $command (type $run-instance)))
            (export "wasi:cli/run@0.3.0" (instance $command)))"#,
    )
    .unwrap();
    let component = engine.compile_component(bytes).unwrap();
    assert_eq!(command_export_name(&component), Some("wasi:cli/run@0.3.0"));
}

#[test]
fn environment_uses_the_ratified_initial_cwd_name() {
    let engine = Engine::default();
    let bytes = wasmd_text::encode(
        r#"(component
            (import "wasi:cli/environment@0.3.0" (instance $environment
                (export "get-environment" (func (result (list (tuple string string)))))
                (export "get-arguments" (func (result (list string))))
                (export "get-initial-cwd" (func (result (option string))))))
            (alias export $environment "get-environment" (func $environment))
            (alias export $environment "get-arguments" (func $arguments))
            (alias export $environment "get-initial-cwd" (func $cwd))
            (export "environment" (func $environment))
            (export "arguments" (func $arguments))
            (export "cwd" (func $cwd)))"#,
    )
    .unwrap();
    let component = engine.compile_component(bytes).unwrap();
    let context = Arc::new(
        Wasi03Ctx::builder()
            .argument("app.wasm")
            .environment("MODE", "p3")
            .initial_cwd("/workspace")
            .build()
            .unwrap(),
    );
    let mut linker = ComponentLinker::new();
    add_to_linker(&mut linker, &context);
    let mut store = engine.new_store();
    let instance = engine
        .instantiate_component(&component, &linker, &mut store)
        .unwrap();
    assert_eq!(
        instance.invoke(&mut store, "arguments", &[]).unwrap(),
        Some(CanonicalValue::List(vec![CanonicalValue::String(
            "app.wasm".into()
        )]))
    );
    assert_eq!(
        instance.invoke(&mut store, "environment", &[]).unwrap(),
        Some(CanonicalValue::List(vec![CanonicalValue::Tuple(vec![
            CanonicalValue::String("MODE".into()),
            CanonicalValue::String("p3".into())
        ])]))
    );
    assert_eq!(
        instance.invoke(&mut store, "cwd", &[]).unwrap(),
        Some(CanonicalValue::Option(Some(Box::new(
            CanonicalValue::String("/workspace".into())
        ))))
    );
}

#[test]
fn deterministic_clocks_and_randomness_keep_capability_boundaries() {
    let engine = Engine::default();
    let bytes = wasmd_text::encode(
        r#"(component
            (import "wasi:clocks/monotonic-clock@0.3.0" (instance $monotonic
                (export "now" (func (result u64)))
                (export "get-resolution" (func (result u64)))))
            (import "wasi:random/insecure-seed@0.3.0" (instance $seed
                (export "get-insecure-seed" (func (result (tuple u64 u64))))))
            (alias export $monotonic "now" (func $monotonic-now))
            (alias export $seed "get-insecure-seed" (func $seed-value))
            (export "monotonic-now" (func $monotonic-now))
            (export "seed" (func $seed-value)))"#,
    )
    .unwrap();
    let component = engine.compile_component(bytes).unwrap();
    let context = Arc::new(
        Wasi03Ctx::builder()
            .deterministic(7)
            .deterministic_clock(1_500_000_123)
            .build()
            .unwrap(),
    );
    let mut linker = ComponentLinker::new();
    add_to_linker(&mut linker, &context);
    let mut store = engine.new_store();
    let instance = engine
        .instantiate_component(&component, &linker, &mut store)
        .unwrap();
    assert_eq!(
        instance.invoke(&mut store, "monotonic-now", &[]).unwrap(),
        Some(CanonicalValue::U64(1_500_000_123))
    );
    let first = instance.invoke(&mut store, "seed", &[]).unwrap();
    let second = instance.invoke(&mut store, "seed", &[]).unwrap();
    assert_ne!(first, second);
}

#[test]
fn monotonic_wait_is_an_async_component_import() {
    let engine = Engine::default();
    let bytes = wasmd_text::encode(
        r#"(component
            (import "wasi:clocks/monotonic-clock@0.3.0" (instance $clock
                (export "wait-for" (func async (param "how-long" u64)))))
            (alias export $clock "wait-for" (func $wait))
            (export "wait" (func $wait)))"#,
    )
    .unwrap();
    let component = engine.compile_component(bytes).unwrap();
    let context = Arc::new(
        Wasi03Ctx::builder()
            .deterministic_clock(42)
            .build()
            .unwrap(),
    );
    let mut linker = ComponentLinker::new();
    add_to_linker(&mut linker, &context);
    let mut store = engine.new_store();
    let instance = engine
        .instantiate_component(&component, &linker, &mut store)
        .unwrap();
    let outcome = instance
        .invoke_async(
            &AsyncExecutor::default(),
            store,
            "wait",
            vec![CanonicalValue::U64(0)],
        )
        .unwrap()
        .wait();
    assert_eq!(outcome.result(), &Ok(None));
}

#[test]
fn filesystem_preopens_are_empty_without_an_explicit_grant() {
    let engine = Engine::default();
    let bytes = wasmd_text::encode(
        r#"(component
            (import "wasi:filesystem/types@0.3.0" (instance $types
                (export "descriptor" (type $descriptor (sub resource)))))
            (alias export $types "descriptor" (type $descriptor))
            (import "wasi:filesystem/preopens@0.3.0" (instance $preopens
                (export "get-directories" (func
                    (result (list (tuple (own $descriptor) string)))))))
            (alias export $preopens "get-directories" (func $directories))
            (export "directories" (func $directories)))"#,
    )
    .unwrap();
    let component = engine.compile_component(bytes).unwrap();
    let context = Arc::new(Wasi03Ctx::builder().build().unwrap());
    let mut linker = ComponentLinker::new();
    add_to_linker(&mut linker, &context);
    let mut store = engine.new_store();
    let instance = engine
        .instantiate_component(&component, &linker, &mut store)
        .unwrap();
    assert_eq!(
        instance.invoke(&mut store, "directories", &[]).unwrap(),
        Some(CanonicalValue::List(Vec::new()))
    );
}

#[test]
fn deterministic_mode_omits_secure_random() {
    let engine = Engine::default();
    let bytes = wasmd_text::encode(
        r#"(component
            (import "wasi:random/random@0.3.0" (instance
                (export "get-random-u64" (func (result u64))))))"#,
    )
    .unwrap();
    let component = engine.compile_component(bytes).unwrap();
    let context = Arc::new(Wasi03Ctx::builder().deterministic(1).build().unwrap());
    let mut linker = ComponentLinker::new();
    add_to_linker(&mut linker, &context);
    let mut store = engine.new_store();
    let error = engine
        .instantiate_component(&component, &linker, &mut store)
        .unwrap_err();
    assert_eq!(error.kind(), wasmd::ComponentExecutionErrorKind::Link);
}

#[test]
fn http_03_fields_use_the_ratified_copy_all_operation() {
    let engine = Engine::default();
    let bytes = wasmd_text::encode(
        r#"(component
            (import "wasi:http/types@0.3.0" (instance $types
                (export "fields" (type $fields (sub resource)))
                (export "[constructor]fields" (func (result (own $fields))))
                (export "[method]fields.copy-all" (func
                    (param "self" (borrow $fields))
                    (result (list (tuple string (list u8))))))))
            (alias export $types "[constructor]fields" (func $new))
            (alias export $types "[method]fields.copy-all" (func $copy-all))
            (export "new" (func $new))
            (export "copy-all" (func $copy-all)))"#,
    )
    .unwrap();
    let component = engine.compile_component(bytes).unwrap();
    let context = Arc::new(Wasi03Ctx::builder().build().unwrap());
    let mut linker = ComponentLinker::new();
    add_to_linker(&mut linker, &context);
    let mut store = engine.new_store();
    let instance = engine
        .instantiate_component(&component, &linker, &mut store)
        .unwrap();
    let fields = instance.invoke(&mut store, "new", &[]).unwrap().unwrap();
    assert_eq!(
        instance.invoke(&mut store, "copy-all", &[fields]).unwrap(),
        Some(CanonicalValue::List(Vec::new()))
    );
}
