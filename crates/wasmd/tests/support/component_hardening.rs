//! Bounded structured inputs shared by deterministic tests and `ASan` libFuzzer.
use std::fmt::Write as _;
use wasmd::{
    CanonicalAbiConfig, CanonicalValue as V, ComponentLinker, Config, Engine, ExecutionBackend,
};

pub const MAP: &str = include_str!("../fixtures/map-fuzz-echo.wat");

pub fn map(data: &[u8], backend: ExecutionBackend) {
    let engine = Engine::new(
        &Config::new()
            .with_execution_backend(backend)
            .with_canonical_abi_config(CanonicalAbiConfig {
                max_list_elements: 32,
                max_string_bytes: 256,
                ..CanonicalAbiConfig::default()
            }),
    );
    let bytes = wasmd_text::encode(MAP).unwrap();
    let component = engine.compile_component(&bytes).unwrap();
    let mut store = engine.new_store();
    store.set_fuel(100_000);
    let instance = engine
        .instantiate_component(&component, &ComponentLinker::new(), &mut store)
        .unwrap();
    // Repeated keys and Unicode are intentional. Compare the ordered pairs,
    // including duplicates, rather than collecting into a host dictionary.
    let pairs: Vec<_> = data
        .chunks(8)
        .take(32)
        .map(|chunk| {
            (
                V::String(format!("\u{952e}{}🌍", chunk[0] % 4)),
                V::List(chunk.iter().copied().map(V::U8).collect()),
            )
        })
        .collect();
    let value = V::Map(pairs);
    for _ in 0..3 {
        assert_eq!(
            instance
                .invoke(&mut store, "echo", std::slice::from_ref(&value))
                .unwrap(),
            Some(value.clone())
        );
    }
    let too_many = V::Map(vec![(V::String("x".into()), V::List(vec![])); 33]);
    assert!(instance.invoke(&mut store, "echo", &[too_many]).is_err());
    assert_eq!(
        instance
            .invoke(&mut store, "echo", &[V::Map(vec![])])
            .unwrap(),
        Some(V::Map(vec![]))
    );
    // Mutate valid binary scaffolding as well as generating valid executions.
    let mut mutated = bytes;
    for chunk in data.chunks_exact(3).take(64) {
        let index = usize::from(u16::from_le_bytes([chunk[0], chunk[1]])) % mutated.len();
        mutated[index] ^= chunk[2];
    }
    let _ = engine.compile_component(&mutated);
}

pub fn annotations(data: &[u8], backend: ExecutionBackend) {
    let mut suffix = String::new();
    for byte in data.iter().take(64) {
        write!(suffix, "{byte:02x}").unwrap();
    }
    let id = format!("https://ungranted.invalid/{suffix}");
    let source = format!(
        r#"(component
      (type $api (instance (export "value" (func (result u32)))))
      (import "left" (implements "test:counter/api") (external-id "{id}") (instance $l (type $api)))
      (import "right" (implements "test:counter/api") (external-id "other:{suffix}") (instance $r (type $api)))
      (export "left" (instance $l)) (export "right" (instance $r)))"#
    );
    let engine = Engine::new(&Config::new().with_execution_backend(backend));
    let bytes = wasmd_text::encode(&source).unwrap();
    let original = engine.compile_component(&bytes).unwrap();
    let component = engine.deserialize_component(&original.serialize()).unwrap();
    assert_eq!(component.imports(), original.imports());
    assert_eq!(
        component
            .select_import_by_external_id(&id)
            .unwrap()
            .name
            .name,
        "left"
    );
    assert!(component.select_import_by_external_id("missing").is_err());
    let mut store = engine.new_store();
    assert!(
        engine
            .instantiate_component(&component, &ComponentLinker::new(), &mut store)
            .is_err()
    );
    let mut linker = ComponentLinker::new();
    for (name, number) in [("left", 17), ("right", 29)] {
        linker.define_instance_func(name, "value", move |_, _| Ok(Some(V::U32(number))));
    }
    let instance = engine
        .instantiate_component(&component, &linker, &mut store)
        .unwrap();
    for (name, number) in [("right", 29), ("left", 17)] {
        assert_eq!(
            instance
                .get_instance(name)
                .unwrap()
                .invoke(&mut store, "value", &[])
                .unwrap(),
            Some(V::U32(number))
        );
    }
    let duplicate = source.replace(&format!("other:{suffix}"), &id);
    let duplicate = engine
        .compile_component(wasmd_text::encode(&duplicate).unwrap())
        .unwrap();
    assert!(duplicate.select_import_by_external_id(&id).is_err());
    let mut mutated = bytes;
    for chunk in data.chunks_exact(3).take(64) {
        let index = usize::from(u16::from_le_bytes([chunk[0], chunk[1]])) % mutated.len();
        mutated[index] ^= chunk[2];
    }
    let _ = engine.compile_component(&mutated);
}
