//! M28.4 annotation scopes, explicit selection, and world binding.
use std::sync::{
    Arc,
    atomic::{AtomicU32, Ordering},
};
use wasmd::{CanonicalValue as V, Component, ComponentLinker, Config, Engine, ExecutionBackend};

const TWO_IMPORTS: &str = r#"(component
    (type $api (instance (export "value" (func (result u32)))))
    (import "primary" (implements "test:stores/api") (external-id "store:primary") (instance $a (type $api)))
    (import "secondary" (implements "test:stores/api") (external-id "store:secondary") (instance $b (type $api)))
    (export "first" (implements "test:stores/api") (external-id "view:first") (instance $a))
    (export "second" (implements "test:stores/api") (external-id "view:second") (instance $b)))"#;

fn engines() -> Vec<Engine> {
    #[allow(unused_mut)]
    let mut backends = vec![ExecutionBackend::Interpreter];
    #[cfg(feature = "cranelift")]
    backends.push(ExecutionBackend::Cranelift);
    backends
        .into_iter()
        .map(|backend| Engine::new(&Config::new().with_execution_backend(backend)))
        .collect()
}

fn compile(engine: &Engine, source: &str) -> Component {
    engine
        .compile_component(wasmd_text::encode(source).unwrap())
        .unwrap()
}

#[test]
fn cache_preserves_annotations_and_two_named_instance_states_remain_independent() {
    for engine in engines() {
        let original = compile(&engine, TWO_IMPORTS);
        let cached = engine.deserialize_component(&original.serialize()).unwrap();
        assert_eq!(original.imports(), cached.imports());
        assert_eq!(original.exports(), cached.exports());
        for component in [original, cached] {
            let mut linker = ComponentLinker::new();
            for (id, seed) in [("store:primary", 10), ("store:secondary", 100)] {
                let selected = component.select_import_by_external_id(id).unwrap();
                assert_eq!(selected.name.implements.as_deref(), Some("test:stores/api"));
                let count = Arc::new(AtomicU32::new(seed));
                linker.define_instance_func(&selected.name.name, "value", move |_, _| {
                    Ok(Some(V::U32(count.fetch_add(1, Ordering::SeqCst))))
                });
            }
            let mut store = engine.new_store();
            let instance = engine
                .instantiate_component(&component, &linker, &mut store)
                .unwrap();
            for (id, expected) in [
                ("view:first", 10),
                ("view:second", 100),
                ("view:first", 11),
                ("view:second", 101),
            ] {
                let export = component.select_export_by_external_id(id).unwrap();
                let Some(wasmd::ComponentExtern::Instance(nested)) =
                    instance.get_export(&export.name.name)
                else {
                    panic!("selected export must be an instance");
                };
                assert_eq!(
                    nested.invoke(&mut store, "value", &[]).unwrap(),
                    Some(V::U32(expected))
                );
            }
        }
    }
}

#[test]
fn external_id_selection_is_exact_unique_and_does_not_bind_or_resolve_urls() {
    let engine = Engine::default();
    let component = compile(
        &engine,
        &TWO_IMPORTS.replace(
            "store:primary",
            "https://invalid.example/\u{79d8}\u{5bc6}?x=1&y=2",
        ),
    );
    let selected = component
        .select_import_by_external_id("https://invalid.example/\u{79d8}\u{5bc6}?x=1&y=2")
        .unwrap();
    assert_eq!(selected.name.name, "primary");
    for missing in [
        "primary",
        "test:stores/api",
        "https://invalid.example/%E7%A7%98%E5%AF%86?x=1&y=2",
        "view:first",
    ] {
        assert!(component.select_import_by_external_id(missing).is_err());
    }
    for name in [
        "test:stores/api",
        "https://invalid.example/\u{79d8}\u{5bc6}?x=1&y=2",
    ] {
        let mut linker = ComponentLinker::new();
        linker.define_instance_func(name, "value", |_, _| {
            panic!("annotation must not authorize a callback")
        });
        assert!(
            engine
                .instantiate_component(&component, &linker, &mut engine.new_store())
                .is_err()
        );
    }
    let duplicate = compile(
        &engine,
        &TWO_IMPORTS
            .replace("store:secondary", "store:primary")
            .replace("view:second", "view:first"),
    );
    assert!(
        duplicate
            .select_import_by_external_id("store:primary")
            .unwrap_err()
            .to_string()
            .contains("ambiguous")
    );
    assert!(
        duplicate
            .select_export_by_external_id("view:first")
            .unwrap_err()
            .to_string()
            .contains("ambiguous")
    );
    let empty = compile(
        &engine,
        r#"(component (import "f" (external-id "") (func)))"#,
    );
    assert_eq!(
        empty.select_import_by_external_id("").unwrap().name.name,
        "f"
    );
}

fn world(engine: &Engine, body: &str) -> wasmd::WitDocument {
    engine.parse_wit("stores.wit", &format!("package test:stores; interface api {{ value: func() -> u32; }} world app {{ {body} }}")).unwrap()
}

#[test]
fn world_binding_rejects_ambiguous_implements_and_records_actual_named_bindings() {
    let engine = Engine::default();
    let component = compile(&engine, TWO_IMPORTS);
    let ambiguous = world(&engine, "import api;");
    assert!(
        engine
            .bind_component_world(&component, &ambiguous, "app")
            .unwrap_err()
            .to_string()
            .contains("ambiguous")
    );
    let named = world(
        &engine,
        "import primary: api; import secondary: api; export first: api; export second: api;",
    );
    let binding = engine
        .bind_component_world(&component, &named, "app")
        .unwrap();
    assert_eq!(
        binding
            .imports
            .iter()
            .map(|b| b.component_name.as_str())
            .collect::<Vec<_>>(),
        ["primary", "secondary"]
    );
    assert_eq!(
        binding
            .exports
            .iter()
            .map(|b| b.component_name.as_str())
            .collect::<Vec<_>>(),
        ["first", "second"]
    );
    let restored = engine
        .deserialize_component(&component.serialize())
        .unwrap();
    assert_eq!(
        binding,
        engine
            .bind_component_world(&restored, &named, "app")
            .unwrap()
    );
}

#[test]
fn unique_fallback_does_not_hide_other_imports_or_reuse_one_external() {
    let engine = Engine::default();
    let component = compile(
        &engine,
        r#"(component
        (import "primary" (implements "test:stores/api") (instance $a (export "value" (func (result u32)))))
        (export "first" (implements "test:stores/api") (instance $a)))"#,
    );
    let wit = world(&engine, "import api; export first: api;");
    let binding = engine
        .bind_component_world(&component, &wit, "app")
        .unwrap();
    assert_eq!(binding.imports[0].name, "test:stores/api");
    assert_eq!(binding.imports[0].component_name, "primary");
    let reuse = world(&engine, "import api; import primary: api;");
    assert!(
        engine
            .bind_component_world(&component, &reuse, "app")
            .unwrap_err()
            .to_string()
            .contains("multiple")
    );
    let component = compile(
        &engine,
        &TWO_IMPORTS
            .replace("\"primary\"", "\"test:stores/api\"")
            .replacen("(implements \"test:stores/api\")", "", 1),
    );
    assert!(
        engine
            .bind_component_world(&component, &world(&engine, "import api;"), "app")
            .unwrap_err()
            .to_string()
            .contains("secondary")
    );
}

#[test]
fn nested_scopes_retain_annotations_and_do_not_leak_into_parent_selection() {
    let engine = Engine::default();
    let source = format!(
        "(component {TWO_IMPORTS} (import \"outer\" (external-id \"store:primary\") (func)))"
    );
    let component = compile(&engine, &source);
    let cached = engine
        .deserialize_component(&component.serialize())
        .unwrap();
    assert_eq!(
        cached
            .select_import_by_external_id("store:primary")
            .unwrap()
            .name
            .name,
        "outer"
    );
    assert!(
        cached
            .select_import_by_external_id("store:secondary")
            .is_err()
    );
}

#[test]
fn malformed_annotations_are_rejected_in_text_encoded_and_raw_binary_inputs() {
    let engine = Engine::default();
    for source in [
        r#"(component (import "f" (implements "test:stores/api") (func)))"#,
        r#"(component (import "a" (implements "plain") (instance)))"#,
        r#"(component (import "test:stores/api" (implements "test:stores/api") (instance)))"#,
        r#"(component (import "a" (implements "test:stores/api") (implements "test:stores/api") (instance)))"#,
        r#"(component (import "a" (external-id "x") (external-id "y") (instance)))"#,
        r#"(component (instance $a) (export "a" (implements "plain") (instance $a)))"#,
    ] {
        if let Ok(bytes) = wasmd_text::encode(source) {
            assert!(engine.compile_component(bytes).is_err(), "{source}");
        }
    }
    let mut bytes =
        wasmd_text::encode(r#"(component (import "f" (external-id "abc") (func)))"#).unwrap();
    let pos = bytes.windows(3).position(|b| b == b"abc").unwrap();
    bytes[pos] = 0xff;
    assert!(engine.compile_component(bytes).is_err());
}

#[test]
fn nested_guest_instances_keep_state_and_annotations_do_not_override_types() {
    let source = r#"(component
        (component $counter
            (core module $m
                (global $n (mut i32) (i32.const 0))
                (func (export "value") (result i32)
                    (global.set $n (i32.add (global.get $n) (i32.const 1)))
                    (global.get $n)))
            (core instance $i (instantiate $m))
            (func $value (result u32) (canon lift (core func $i "value")))
            (export "value" (external-id "inner:value") (func $value)))
        (instance $a (instantiate $counter))
        (instance $b (instantiate $counter))
        (component $consumer
            (import "input" (implements "test:stores/api") (external-id "consumer:input")
                (instance $i (export "value" (func (result u32)))))
            (export "value" (external-id "forwarded:value") (func $i "value")))
        (instance $c (instantiate $consumer (with "input" (instance $a))))
        (export "first" (implements "test:stores/api") (external-id "counter:first") (instance $c))
        (export "second" (implements "test:stores/api") (external-id "counter:second") (instance $b)))"#;
    for engine in engines() {
        let original = compile(&engine, source);
        for component in [
            engine.deserialize_component(&original.serialize()).unwrap(),
            original,
        ] {
            let mut store = engine.new_store();
            let instance = engine
                .instantiate_component(&component, &ComponentLinker::new(), &mut store)
                .unwrap();
            for (id, expected) in [
                ("counter:first", 1),
                ("counter:first", 2),
                ("counter:second", 1),
            ] {
                let selected = component.select_export_by_external_id(id).unwrap();
                assert_eq!(
                    instance
                        .get_instance(&selected.name.name)
                        .unwrap()
                        .invoke(&mut store, "value", &[])
                        .unwrap(),
                    Some(V::U32(expected))
                );
            }
        }
        // Identical annotations cannot make a string-result requirement accept u32.
        let wrong = source.replace(
            "(instance $i (export \"value\" (func (result u32))))",
            "(instance $i (export \"value\" (func (result string))))",
        );
        assert!(
            engine
                .compile_component(wasmd_text::encode(&wrong).unwrap())
                .is_err()
        );
    }
}

#[test]
fn export_implements_ambiguity_requires_an_explicit_name() {
    let engine = Engine::default();
    let component = compile(&engine, TWO_IMPORTS);
    let wit = world(
        &engine,
        "import primary: api; import secondary: api; export api;",
    );
    assert!(
        engine
            .bind_component_world(&component, &wit, "app")
            .unwrap_err()
            .to_string()
            .contains("ambiguous")
    );
}
