//! Optional metadata remains independent of cache and executable semantics.
use wasmd::{Config, DebugMetadataConfig, Engine, ExecutionBackend, Linker, Value};

#[test]
fn names_producers_cache_and_execution_agree_across_backends() {
    let mut backends = vec![ExecutionBackend::Interpreter];
    #[cfg(feature = "cranelift")]
    backends.push(ExecutionBackend::Cranelift);
    for backend in backends.drain(..) {
        let engine = Engine::new(&Config::new().with_execution_backend(backend));
        let module = engine
            .compile_text(
                r#"(module $demo
            (@producers (language "Rust" "1.85") (processed-by "custom-tool" ""))
            (func $answer (export "run") (param $input i32) (result i32) local.get $input))"#,
            )
            .unwrap();
        let metadata = module
            .debug_metadata(DebugMetadataConfig::default())
            .unwrap();
        assert_eq!(metadata.module_name.as_deref(), Some("demo"));
        assert_eq!(metadata.names[&1][0].name, "answer");
        assert_eq!(metadata.names[&2][0].name, "input");
        assert_eq!(metadata.producers["language"]["Rust"], "1.85");
        let restored = engine.deserialize(&module.serialize()).unwrap();
        assert_eq!(
            restored
                .debug_metadata(DebugMetadataConfig::default())
                .unwrap(),
            metadata
        );
        let mut store = engine.new_store();
        let instance = engine
            .instantiate(&restored, &Linker::new(), &mut store)
            .unwrap();
        assert_eq!(
            instance
                .invoke(&mut store, "run", &[Value::I32(42)])
                .unwrap(),
            vec![Value::I32(42)]
        );
    }
}

#[test]
fn malformed_metadata_and_metadata_limits_never_reject_valid_execution() {
    let engine = Engine::default();
    let module = engine
        .compile_text(
            r#"(module (@custom "name" "\00\01\ff")
        (func (export "run") (result i32) i32.const 7))"#,
        )
        .unwrap();
    assert_eq!(
        module
            .debug_metadata(DebugMetadataConfig::default())
            .unwrap_err()
            .code,
        "invalid_encoding"
    );
    let restored = engine.deserialize(&module.serialize()).unwrap();
    assert!(
        restored
            .debug_metadata(DebugMetadataConfig::default())
            .is_err()
    );
    let mut store = engine.new_store();
    let instance = engine
        .instantiate(&restored, &Linker::new(), &mut store)
        .unwrap();
    assert_eq!(
        instance.invoke(&mut store, "run", &[]).unwrap(),
        vec![Value::I32(7)]
    );
    let empty = engine.compile_text("(module)").unwrap();
    assert_eq!(
        empty
            .debug_metadata(DebugMetadataConfig::default())
            .unwrap(),
        wasmd::DebugMetadata::default()
    );
}
