//! M28.1 baseline probes, not a complete WASI 0.3.1 conformance suite.

use wasmd::{CanonicalValue, ComponentLinker, Engine, WitTypeDefinitionKind};
use wasmd_wasi_03::{WASI_03_VERSION, command_export_name};

#[test]
fn upgrade_plan_does_not_promote_the_runtime_contract() {
    let plan: serde_json::Value =
        serde_json::from_str(include_str!("../../../spec/wasi-031-upgrade.json")).unwrap();
    assert_eq!(plan["target_version"], "0.3.1");
    assert_eq!(plan["runtime_version_at_start"], "0.3.0");
    assert_eq!(plan["compatibility_claim"], false);
    // Update this checkpoint deliberately when M28.5 implements versioned hosting.
    assert_eq!(WASI_03_VERSION, "0.3.0");
}

#[test]
fn wit_map_metadata_is_already_available() {
    let document = Engine::default()
        .parse_wit(
            "map-baseline.wit",
            "package probe:upgrade; interface api { type entries = map<string, u32>; }
             world sample { import api; }",
        )
        .unwrap();
    assert!(
        document
            .types
            .iter()
            .any(|definition| matches!(definition.kind, WitTypeDefinitionKind::Map(_, _)))
    );
}

#[test]
fn component_host_map_passthrough_preserves_duplicate_entries() {
    let engine = Engine::default();
    let bytes = wasmd_text::encode(
        r#"(component
            (type $entries (map string u32))
            (import "echo" (func $echo (param "entries" $entries) (result $entries)))
            (export "echo" (func $echo)))"#,
    )
    .unwrap();
    let component = engine.compile_component(bytes).unwrap();
    let mut linker = ComponentLinker::new();
    linker.define_func("echo", |_store, values| Ok(Some(values[0].clone())));
    let mut store = engine.new_store();
    let instance = engine
        .instantiate_component(&component, &linker, &mut store)
        .unwrap();
    let value = CanonicalValue::Map(vec![
        (CanonicalValue::String("key".into()), CanonicalValue::U32(1)),
        (CanonicalValue::String("key".into()), CanonicalValue::U32(2)),
    ]);
    assert_eq!(
        instance
            .invoke(&mut store, "echo", std::slice::from_ref(&value))
            .unwrap(),
        Some(value)
    );
    // No core memory/lift/lower is exercised here; those are M28.3 gates.
}

#[test]
fn annotations_preserve_distinct_explicit_instance_bindings() {
    let engine = Engine::default();
    let bytes = wasmd_text::encode(
        r#"(component
            (type $api (instance (export "value" (func (result u32)))))
            (import "primary" (implements "probe:upgrade/api")
                (external-id "store:primary") (instance $primary (type $api)))
            (import "secondary" (implements "probe:upgrade/api")
                (external-id "store:secondary") (instance $secondary (type $api)))
            (alias export $primary "value" (func $first))
            (alias export $secondary "value" (func $second))
            (export "first" (func $first))
            (export "second" (func $second)))"#,
    )
    .unwrap();
    let component = engine.compile_component(bytes).unwrap();
    for (import, name) in component.imports().iter().zip(["primary", "secondary"]) {
        assert_eq!(import.name.name, name);
        assert_eq!(import.name.implements.as_deref(), Some("probe:upgrade/api"));
        assert_eq!(import.name.external_id, Some(format!("store:{name}")));
    }
    let mut store = engine.new_store();
    assert!(
        engine
            .instantiate_component(&component, &ComponentLinker::new(), &mut store)
            .is_err()
    );
    let mut linker = ComponentLinker::new();
    linker.define_instance_func("primary", "value", |_, _| Ok(Some(CanonicalValue::U32(1))));
    linker.define_instance_func("secondary", "value", |_, _| {
        Ok(Some(CanonicalValue::U32(2)))
    });
    let instance = engine
        .instantiate_component(&component, &linker, &mut store)
        .unwrap();
    assert_eq!(
        instance.invoke(&mut store, "first", &[]).unwrap(),
        Some(CanonicalValue::U32(1))
    );
    assert_eq!(
        instance.invoke(&mut store, "second", &[]).unwrap(),
        Some(CanonicalValue::U32(2))
    );
}

#[test]
fn command_discovery_accepts_only_supported_stable_versions() {
    let engine = Engine::default();
    for (version, discovered) in [
        ("0.3.0", true),
        ("0.3.1", true),
        ("0.3.2", true),
        ("0.3.3", true),
        ("0.3.4", false),
        ("0.4.0", false),
        ("0.3.1-rc.1", false),
    ] {
        let bytes = wasmd_text::encode(&format!(
            r#"(component
                (type $run (func async (result (result))))
                (type $api (instance (export "run" (func (type $run)))))
                (import "command" (instance $command (type $api)))
                (export "wasi:cli/run@{version}" (instance $command)))"#,
        ))
        .unwrap();
        let component = engine.compile_component(bytes).unwrap();
        assert_eq!(command_export_name(&component).is_some(), discovered);
    }
}
