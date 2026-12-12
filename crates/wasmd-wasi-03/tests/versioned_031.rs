//! M28.5 stable 0.3.1 host contracts and capability regression.
use std::sync::Arc;
use wasmd::{AsyncExecutor, CanonicalValue, ComponentLinker, Engine};
use wasmd_wasi_03::{WASI_03_SUPPORTED_VERSIONS, Wasi03Ctx, add_to_linker, command_export_name};

fn compile(engine: &Engine, source: &str) -> wasmd::Component {
    engine
        .compile_component(wasmd_text::encode(source).unwrap())
        .unwrap()
}

#[test]
fn stable_terminal_queries_report_no_terminal_for_captured_streams() {
    for version in WASI_03_SUPPORTED_VERSIONS {
        for (terminal, resource) in [
            ("stdin", "input"),
            ("stdout", "output"),
            ("stderr", "output"),
        ] {
            let engine = Engine::default();
            let component = compile(
                &engine,
                &format!(
                    r#"(component
              (import "wasi:cli/terminal-{resource}@{version}" (instance $r
                (export "terminal-{resource}" (type (sub resource)))))
              (alias export $r "terminal-{resource}" (type $resource))
              (import "wasi:cli/terminal-{terminal}@{version}" (instance $q
                (alias outer 1 $resource (type $r))
                (export "terminal-{resource}" (type (eq $r)))
                (export "get-terminal-{terminal}" (func (result (option (own $r)))))))
              (export "query" (func $q "get-terminal-{terminal}")))"#
                ),
            );
            for granted in [false, true] {
                let builder = Wasi03Ctx::builder();
                let context = Arc::new(if granted {
                    builder
                        .stdin_bytes(vec![])
                        .capture_stdout()
                        .capture_stderr()
                        .build()
                        .unwrap()
                } else {
                    builder.build().unwrap()
                });
                let mut linker = ComponentLinker::new();
                add_to_linker(&mut linker, &context);
                let mut store = engine.new_store();
                let instance = engine
                    .instantiate_component(&component, &linker, &mut store)
                    .unwrap();
                assert_eq!(
                    instance.invoke(&mut store, "query", &[]).unwrap(),
                    Some(CanonicalValue::Option(None))
                );
            }
        }
    }
}

#[test]
fn stable_request_option_getters_preserve_configured_values() {
    for version in WASI_03_SUPPORTED_VERSIONS {
        for name in [
            "connect-timeout",
            "first-byte-timeout",
            "between-bytes-timeout",
        ] {
            let engine = Engine::default();
            let component = compile(
                &engine,
                &format!(
                    r#"(component
              (import "wasi:http/types@{version}" (instance $t
                (export "request-options" (type $r (sub resource)))
                (type $error (variant
                  (case "not-supported") (case "immutable") (case "other" (option string))))
                (export "request-options-error" (type $e (eq $error)))
                (export "[constructor]request-options" (func (result (own $r))))
                (export "[method]request-options.get-{name}" (func (param "self" (borrow $r)) (result (option u64))))
                (export "[method]request-options.set-{name}" (func (param "self" (borrow $r))
                  (param "duration" (option u64)) (result (result (error $e)))))))
              (core module $memory
                (memory (export "memory") 1)
                (func (export "realloc") (param i32 i32 i32 i32) (result i32) i32.const 64))
              (core instance $memory (instantiate $memory))
              (alias core export $memory "memory" (core memory $mem))
              (core func $new (canon lower (func $t "[constructor]request-options")))
              (core func $get (canon lower (func $t "[method]request-options.get-{name}") (memory $mem)))
              (core func $set (canon lower (func $t "[method]request-options.set-{name}")
                (memory $mem) (realloc (func $memory "realloc"))))
              (core instance $host
                (export "new" (func $new)) (export "get" (func $get)) (export "set" (func $set)))
              (core module $guest
                (import "memory" "memory" (memory 1))
                (import "host" "new" (func $new (result i32)))
                (import "host" "get" (func $get (param i32 i32)))
                (import "host" "set" (func $set (param i32 i32 i64 i32)))
                (func (export "new") (result i32) call $new)
                (func (export "get") (param i32) (result i32)
                  local.get 0 i32.const 0 call $get i32.const 0)
                (func (export "set") (param i32 i32 i64) (result i32)
                  local.get 0 local.get 1 local.get 2 i32.const 32 call $set i32.const 32 i32.load8_u))
              (core instance $guest (instantiate $guest
                (with "host" (instance $host)) (with "memory" (instance $memory))))
              (func (export "new") (result u32) (canon lift (core func $guest "new")))
              (func (export "get") (param "handle" u32) (result (option u64))
                (canon lift (core func $guest "get") (memory $mem)))
              (func (export "set") (param "handle" u32) (param "duration" (option u64))
                (result u32)
                (canon lift (core func $guest "set") (memory $mem))))"#
                ),
            );
            let context = Arc::new(Wasi03Ctx::builder().build().unwrap());
            let mut linker = ComponentLinker::new();
            add_to_linker(&mut linker, &context);
            let mut store = engine.new_store();
            let instance = engine
                .instantiate_component(&component, &linker, &mut store)
                .unwrap();
            let handle = instance.invoke(&mut store, "new", &[]).unwrap().unwrap();
            assert_eq!(
                instance
                    .invoke(&mut store, "get", std::slice::from_ref(&handle))
                    .unwrap(),
                Some(CanonicalValue::Option(None))
            );
            for value in [Some(Box::new(CanonicalValue::U64(1234))), None] {
                let value = CanonicalValue::Option(value);
                assert_eq!(
                    instance
                        .invoke(&mut store, "set", &[handle.clone(), value.clone()])
                        .unwrap(),
                    Some(CanonicalValue::U32(0))
                );
                assert_eq!(
                    instance
                        .invoke(&mut store, "get", std::slice::from_ref(&handle))
                        .unwrap(),
                    Some(value)
                );
            }
        }
    }
}

#[test]
fn mixed_versions_share_granted_context_but_not_resource_identity() {
    let engine = Engine::default();
    let imports = WASI_03_SUPPORTED_VERSIONS.iter().enumerate().map(|(i, version)| format!(r#"
        (import "wasi:http/types@{version}" (instance $t{i}
            (export "fields" (type $f (sub resource)))
            (export "[constructor]fields" (func (result (own $f))))
            (export "[method]fields.copy-all" (func (param "self" (borrow $f)) (result (list (tuple string (list u8))))))))
        (export "new-{i}" (func $t{i} "[constructor]fields"))
        (export "copy-{i}" (func $t{i} "[method]fields.copy-all"))
        (import "wasi:cli/environment@{version}" (instance $e{i} (export "get-arguments" (func (result (list string))))))
        (export "args-{i}" (func $e{i} "get-arguments"))
    "#)).collect::<Vec<_>>().join("\n");
    let component = compile(&engine, &format!("(component {imports})"));
    let context = Arc::new(Wasi03Ctx::builder().argument("shared").build().unwrap());
    let mut linker = ComponentLinker::new();
    add_to_linker(&mut linker, &context);
    let mut store = engine.new_store();
    let instance = engine
        .instantiate_component(&component, &linker, &mut store)
        .unwrap();
    for i in 0..WASI_03_SUPPORTED_VERSIONS.len() {
        assert_eq!(
            instance
                .invoke(&mut store, &format!("args-{i}"), &[])
                .unwrap(),
            Some(CanonicalValue::List(vec![CanonicalValue::String(
                "shared".into()
            )]))
        );
        for j in 0..WASI_03_SUPPORTED_VERSIONS.len() {
            let fields = instance
                .invoke(&mut store, &format!("new-{i}"), &[])
                .unwrap()
                .unwrap();
            let copied = instance.invoke(
                &mut store,
                &format!("copy-{j}"),
                std::slice::from_ref(&fields),
            );
            assert_eq!(
                copied.is_ok(),
                i == j,
                "fields from version {i} passed to {j}"
            );
            if i != j {
                assert!(copied.unwrap_err().to_string().contains("nominal"));
                instance
                    .invoke(&mut store, &format!("copy-{i}"), &[fields])
                    .unwrap();
            }
        }
    }
}

#[test]
fn unsupported_versions_and_incompatible_stable_signatures_fail_before_execution() {
    let engine = Engine::default();
    let context = Arc::new(Wasi03Ctx::builder().build().unwrap());
    let mut linker = ComponentLinker::new();
    add_to_linker(&mut linker, &context);
    for version in ["0.3.4", "0.4.0", "0.3.3-rc.1"] {
        let component = compile(
            &engine,
            &format!(
                r#"(component (import "wasi:cli/environment@{version}" (instance (export "get-arguments" (func (result (list string)))))))"#
            ),
        );
        assert!(
            engine
                .instantiate_component(&component, &linker, &mut engine.new_store())
                .is_err()
        );
    }
    for signature in [
        "(result u32)",
        "async (result (list string))",
        "(param \"extra\" u32) (result (list string))",
    ] {
        let component = compile(
            &engine,
            &format!(
                r#"(component (import "wasi:cli/environment@0.3.1" (instance (export "get-arguments" (func {signature})))))"#
            ),
        );
        let error = engine
            .instantiate_component(&component, &linker, &mut engine.new_store())
            .unwrap_err();
        assert!(error.to_string().contains("stable WIT contract"));
    }
    let wrong_resource = compile(
        &engine,
        r#"(component
        (import "wasi:http/types@0.3.1" (instance
            (export "fields" (type $fields (sub resource)))
            (export "response" (type $response (eq $fields)))
            (export "[constructor]fields" (func (result (own $fields)))))))"#,
    );
    assert!(
        engine
            .instantiate_component(&wrong_resource, &linker, &mut engine.new_store())
            .unwrap_err()
            .to_string()
            .contains("stable WIT contract")
    );
}

#[test]
fn stdio_031_uses_real_canonical_streams_and_preserves_grant_boundaries() {
    let engine = Engine::default();
    for grant in [false, true] {
        let component = compile(
            &engine,
            &include_str!("../../../examples/component/wasi-03-stdout.wat")
                .replace("@0.3.0", "@0.3.1"),
        );
        let builder = Wasi03Ctx::builder();
        let context = Arc::new(
            if grant {
                builder.capture_stdout()
            } else {
                builder
            }
            .build()
            .unwrap(),
        );
        let mut linker = ComponentLinker::new();
        add_to_linker(&mut linker, &context);
        let mut store = engine.new_store();
        store.set_fuel(100_000);
        let instance = engine
            .instantiate_component(&component, &linker, &mut store)
            .unwrap();
        let result = instance.invoke(&mut store, "run", &[]);
        if grant {
            assert!(result.is_ok(), "{result:?}");
            assert_eq!(context.stdout_bytes().unwrap(), b"Hello, wasmd!\n");
        } else {
            assert!(result.is_err() || result.unwrap() != Some(CanonicalValue::U32(0)));
            assert!(context.stdout_bytes().is_none());
        }
    }
}

#[test]
fn command_and_service_discovery_rejects_ambiguity_and_annotation_shortcuts() {
    let engine = Engine::default();
    let component = compile(
        &engine,
        r#"(component (instance $i)
        (export "wasi:cli/run@0.3.0" (instance $i))
        (export "wasi:cli/run@0.3.1" (instance $i))
        (export "wasi:http/handler@0.3.0" (instance $i))
        (export "wasi:http/handler@0.3.1" (instance $i)))"#,
    );
    assert!(command_export_name(&component).is_none());
    assert!(wasmd_wasi_03::handler_export_name(&component).is_none());
    let component = compile(
        &engine,
        r#"(component (instance $i)
        (export "command" (implements "wasi:cli/run@0.3.1") (instance $i))
        (export "service" (external-id "wasi:http/handler@0.3.1") (instance $i)))"#,
    );
    assert!(command_export_name(&component).is_none());
    assert!(wasmd_wasi_03::handler_export_name(&component).is_none());
}

#[test]
fn discovers_the_ratified_async_command_export() {
    let engine = Engine::default();
    let bytes = wasmd_text::encode(
        r#"(component
            (type $run (func async (result (result))))
            (type $run-instance (instance (export "run" (func (type $run)))))
            (import "command" (instance $command (type $run-instance)))
            (export "wasi:cli/run@0.3.1" (instance $command)))"#,
    )
    .unwrap();
    let component = engine.compile_component(bytes).unwrap();
    assert_eq!(command_export_name(&component), Some("wasi:cli/run@0.3.1"));
}

#[test]
fn environment_uses_the_ratified_initial_cwd_name() {
    let engine = Engine::default();
    let bytes = wasmd_text::encode(
        r#"(component
            (import "wasi:cli/environment@0.3.1" (instance $environment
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
            (import "wasi:clocks/monotonic-clock@0.3.1" (instance $monotonic
                (export "now" (func (result u64)))
                (export "get-resolution" (func (result u64)))))
            (import "wasi:random/insecure-seed@0.3.1" (instance $seed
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
            (import "wasi:clocks/monotonic-clock@0.3.1" (instance $clock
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
            (import "wasi:filesystem/types@0.3.1" (instance $types
                (export "descriptor" (type $descriptor (sub resource)))))
            (alias export $types "descriptor" (type $descriptor))
            (import "wasi:filesystem/preopens@0.3.1" (instance $preopens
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
            (import "wasi:random/random@0.3.1" (instance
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
            (import "wasi:http/types@0.3.1" (instance $types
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
