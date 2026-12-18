//! WASI 0.2 component-host integration tests.

use std::{fs, path::PathBuf};
use std::{sync::Arc, time::Duration};

use wasmd::{CanonicalValue, ComponentLinker, Engine};
use wasmd_wasi_02::{
    WASI_02_INTERFACE_FAMILIES, WASI_02_SUPPORTED_VERSIONS, WASI_HTTP_INCOMING_HANDLER_EXPORTS,
    Wasi02Ctx, add_to_linker, command_export_name,
};

#[test]
fn locked_wasi_inventory_matches_the_public_host_contract() {
    let inventory_path =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../spec/wasi-02-inventory.json");
    let inventory: serde_json::Value =
        serde_json::from_slice(&fs::read(inventory_path).unwrap()).unwrap();
    assert_eq!(inventory["schema"], "wasmd.wasi-02-inventory/v1");
    assert_eq!(
        inventory["supported_versions"],
        serde_json::json!(WASI_02_SUPPORTED_VERSIONS)
    );
    assert_eq!(
        inventory["interface_families"],
        serde_json::json!(WASI_02_INTERFACE_FAMILIES)
    );
    assert_eq!(
        inventory["incoming_handler_exports"],
        serde_json::json!(WASI_HTTP_INCOMING_HANDLER_EXPORTS)
    );
    assert_eq!(inventory["default_capabilities"]["outgoing_http"], false);
    assert_eq!(inventory["default_capabilities"]["tcp"], false);
    assert_eq!(inventory["default_capabilities"]["udp"], false);
}

#[test]
fn rust_188_command_links_environment_and_is_discovered() {
    // The wasm32-wasip2 adapter in the pinned toolchain uses WASI 0.2.3.
    let bytes = wasmd_text::encode(
        r#"(component
            (import "wasi:cli/environment@0.2.3" (instance $env
                (export "get-arguments" (func (result (list string))))))
            (core module $m (func (export "run") (result i32) i32.const 0))
            (core instance $i (instantiate $m))
            (alias core export $i "run" (core func $run))
            (type $result (result))
            (type $command (func (result $result)))
            (func $entry (type $command) (canon lift (core func $run)))
            (instance $cli (export "run" (func $entry)))
            (export "wasi:cli/run@0.2.3" (instance $cli)))"#,
    )
    .unwrap();
    let engine = Engine::default();
    let component = engine.compile_component(bytes).unwrap();
    let command = command_export_name(&component).unwrap();
    assert_eq!(command, "wasi:cli/run@0.2.3");
    let mut linker = ComponentLinker::new();
    let context = Arc::new(Wasi02Ctx::builder().build().unwrap());
    add_to_linker(&mut linker, &context);
    let mut store = engine.new_store();
    let instance = engine
        .instantiate_component(&component, &linker, &mut store)
        .unwrap();
    let result = instance
        .get_instance(command)
        .unwrap()
        .invoke(&mut store, "run", &[])
        .unwrap();
    assert_eq!(
        result,
        Some(CanonicalValue::Result {
            ok: true,
            payload: None,
        })
    );
}

fn environment_component() -> Vec<u8> {
    wasmd_text::encode(
        r#"(component
            (import "wasi:cli/environment@0.2.9" (instance $environment
                (export "get-environment"
                    (func (result (list (tuple string string)))))
                (export "get-arguments" (func (result (list string))))
                (export "initial-cwd" (func (result (option string))))))
            (alias export $environment "get-environment" (func $get-environment))
            (alias export $environment "get-arguments" (func $get-arguments))
            (alias export $environment "initial-cwd" (func $initial-cwd))
            (export "get-environment" (func $get-environment))
            (export "get-arguments" (func $get-arguments))
            (export "initial-cwd" (func $initial-cwd)))"#,
    )
    .unwrap()
}

#[test]
fn environment_is_explicit_and_component_native() {
    let engine = Engine::default();
    let component = engine.compile_component(environment_component()).unwrap();
    let context = Arc::new(
        Wasi02Ctx::builder()
            .argument("app.wasm")
            .argument("serve")
            .environment("MODE", "test")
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
        instance.invoke(&mut store, "get-arguments", &[]).unwrap(),
        Some(CanonicalValue::List(vec![
            CanonicalValue::String("app.wasm".into()),
            CanonicalValue::String("serve".into()),
        ]))
    );
    assert_eq!(
        instance.invoke(&mut store, "get-environment", &[]).unwrap(),
        Some(CanonicalValue::List(vec![CanonicalValue::Tuple(vec![
            CanonicalValue::String("MODE".into()),
            CanonicalValue::String("test".into()),
        ])]))
    );
    assert_eq!(
        instance.invoke(&mut store, "initial-cwd", &[]).unwrap(),
        Some(CanonicalValue::Option(Some(Box::new(
            CanonicalValue::String("/workspace".into())
        ))))
    );
}

#[test]
fn deterministic_context_omits_secure_random_and_bounds_insecure_requests() {
    let engine = Engine::default();
    let bytes = wasmd_text::encode(
        r#"(component
            (import "wasi:random/insecure@0.2.12" (instance $random
                (export "get-insecure-random-bytes"
                    (func (param "len" u64) (result (list u8))))))
            (alias export $random "get-insecure-random-bytes" (func $bytes))
            (export "bytes" (func $bytes)))"#,
    )
    .unwrap();
    let component = engine.compile_component(bytes).unwrap();
    let context = Arc::new(
        Wasi02Ctx::builder()
            .deterministic(7)
            .max_random_bytes(8)
            .build()
            .unwrap(),
    );
    let mut linker = ComponentLinker::new();
    add_to_linker(&mut linker, &context);
    let mut store = engine.new_store();
    let instance = engine
        .instantiate_component(&component, &linker, &mut store)
        .unwrap();
    let first = instance
        .invoke(&mut store, "bytes", &[CanonicalValue::U64(8)])
        .unwrap();

    let replay = Arc::new(
        Wasi02Ctx::builder()
            .deterministic(7)
            .max_random_bytes(8)
            .build()
            .unwrap(),
    );
    let mut replay_linker = ComponentLinker::new();
    add_to_linker(&mut replay_linker, &replay);
    let replay_instance = engine
        .instantiate_component(&component, &replay_linker, &mut store)
        .unwrap();
    assert_eq!(
        first,
        replay_instance
            .invoke(&mut store, "bytes", &[CanonicalValue::U64(8)])
            .unwrap()
    );
    assert!(
        instance
            .invoke(&mut store, "bytes", &[CanonicalValue::U64(9)])
            .is_err()
    );

    let secure_component = engine
        .compile_component(
            wasmd_text::encode(
                r#"(component
                    (import "wasi:random/random@0.2.12" (instance $random
                        (export "get-random-u64" (func (result u64)))))
                    (alias export $random "get-random-u64" (func $random-u64))
                    (export "random-u64" (func $random-u64)))"#,
            )
            .unwrap(),
        )
        .unwrap();
    assert!(
        engine
            .instantiate_component(&secure_component, &linker, &mut store)
            .is_err(),
        "deterministic contexts must not link wasi:random/random"
    );

    let secure_context = Arc::new(Wasi02Ctx::builder().build().unwrap());
    let mut secure_linker = ComponentLinker::new();
    add_to_linker(&mut secure_linker, &secure_context);
    assert!(
        engine
            .instantiate_component(&secure_component, &secure_linker, &mut store)
            .is_ok(),
        "non-deterministic contexts should expose wasi:random/random"
    );
}

#[test]
fn builder_rejects_ambient_or_malformed_capabilities() {
    assert!(
        Wasi02Ctx::builder()
            .environment("", "value")
            .build()
            .is_err()
    );
    assert!(
        Wasi02Ctx::builder()
            .initial_cwd("relative")
            .build()
            .is_err()
    );
    assert!(Wasi02Ctx::builder().max_random_bytes(0).build().is_err());
    assert!(Wasi02Ctx::builder().max_stream_bytes(0).build().is_err());
    assert!(Wasi02Ctx::builder().write_permit(0).build().is_err());
    assert!(
        Wasi02Ctx::builder()
            .max_http_header_bytes(0)
            .build()
            .is_err()
    );
    assert!(
        Wasi02Ctx::builder()
            .http_timeout(Duration::ZERO)
            .build()
            .is_err()
    );
    assert!(
        Wasi02Ctx::builder()
            .stdin_bytes(vec![0; 2])
            .max_stream_bytes(1)
            .build()
            .is_err()
    );
    assert!(
        Wasi02Ctx::builder()
            .preopened_dir(".", "relative")
            .build()
            .is_err()
    );
    assert!(
        Wasi02Ctx::builder()
            .preopened_dir(".", "/workspace")
            .preopened_dir(".", "/workspace/nested")
            .build()
            .is_err()
    );
}

#[test]
fn stdin_stream_reads_and_reports_closed() {
    let engine = Engine::default();
    let component = engine
        .compile_component(
            wasmd_text::encode(
                r#"(component
                    (import "wasi:io/streams@0.2.12" (instance $streams
                        (export "input-stream" (type $input-stream (sub resource)))
                        (export "[method]input-stream.read"
                            (func (param "self" (borrow $input-stream)) (param "len" u64)
                                (result (list u8))))))
                    (alias export $streams "input-stream" (type $input-stream))
                    (alias export $streams "[method]input-stream.read" (func $read))
                    (import "wasi:cli/stdin@0.2.12" (instance $stdin
                        (export "get-stdin" (func (result (own $input-stream))))))
                    (alias export $stdin "get-stdin" (func $get-stdin))
                    (export "get-stdin" (func $get-stdin))
                    (export "read" (func $read)))"#,
            )
            .unwrap(),
        )
        .unwrap();
    let context = Arc::new(
        Wasi02Ctx::builder()
            .stdin_bytes(b"hello".to_vec())
            .build()
            .unwrap(),
    );
    let mut linker = ComponentLinker::new();
    add_to_linker(&mut linker, &context);
    let mut store = engine.new_store();
    let instance = engine
        .instantiate_component(&component, &linker, &mut store)
        .unwrap();
    let Some(CanonicalValue::Own(stdin)) = instance.invoke(&mut store, "get-stdin", &[]).unwrap()
    else {
        panic!("get-stdin did not return a resource");
    };
    assert_eq!(
        instance
            .invoke(
                &mut store,
                "read",
                &[CanonicalValue::Borrow(stdin), CanonicalValue::U64(5)],
            )
            .unwrap(),
        Some(CanonicalValue::Result {
            ok: true,
            payload: Some(Box::new(CanonicalValue::List(
                b"hello".iter().copied().map(CanonicalValue::U8).collect(),
            ))),
        })
    );
}

#[test]
fn stdout_obeys_write_permits_and_capture_limits() {
    let engine = Engine::default();
    let component = engine
        .compile_component(
            wasmd_text::encode(
                r#"(component
                    (import "wasi:io/streams@0.2.12" (instance $streams
                        (export "output-stream" (type $output-stream (sub resource)))
                        (export "[method]output-stream.check-write"
                            (func (param "self" (borrow $output-stream)) (result (result u64))))
                        (export "[method]output-stream.write"
                            (func (param "self" (borrow $output-stream))
                                (param "contents" (list u8)) (result (result))))))
                    (alias export $streams "output-stream" (type $output-stream))
                    (alias export $streams "[method]output-stream.check-write" (func $check-write))
                    (alias export $streams "[method]output-stream.write" (func $write))
                    (import "wasi:cli/stdout@0.2.12" (instance $stdout
                        (export "get-stdout" (func (result (own $output-stream))))))
                    (alias export $stdout "get-stdout" (func $get-stdout))
                    (export "get-stdout" (func $get-stdout))
                    (export "check-write" (func $check-write))
                    (export "write" (func $write)))"#,
            )
            .unwrap(),
        )
        .unwrap();
    let mirrored = Arc::new(std::sync::Mutex::new(Vec::<u8>::new()));
    let sink = Arc::clone(&mirrored);
    let context = Arc::new(
        Wasi02Ctx::builder()
            .capture_stdout()
            .tee_output(move |bytes| sink.lock().unwrap().extend_from_slice(bytes))
            .write_permit(4)
            .max_stream_bytes(8)
            .build()
            .unwrap(),
    );
    let mut linker = ComponentLinker::new();
    add_to_linker(&mut linker, &context);
    let mut store = engine.new_store();
    let instance = engine
        .instantiate_component(&component, &linker, &mut store)
        .unwrap();

    let Some(CanonicalValue::Own(check_handle)) =
        instance.invoke(&mut store, "get-stdout", &[]).unwrap()
    else {
        panic!("get-stdout did not return a resource");
    };
    assert_eq!(
        instance
            .invoke(
                &mut store,
                "check-write",
                &[CanonicalValue::Borrow(check_handle)],
            )
            .unwrap(),
        Some(CanonicalValue::Result {
            ok: true,
            payload: Some(Box::new(CanonicalValue::U64(4))),
        })
    );
    let Some(CanonicalValue::Own(write_handle)) =
        instance.invoke(&mut store, "get-stdout", &[]).unwrap()
    else {
        panic!("get-stdout did not return a resource");
    };
    instance
        .invoke(
            &mut store,
            "write",
            &[
                CanonicalValue::Borrow(write_handle),
                CanonicalValue::List(b"wasm".iter().copied().map(CanonicalValue::U8).collect()),
            ],
        )
        .unwrap();
    assert_eq!(context.stdout_bytes().as_deref(), Some(b"wasm".as_slice()));
    context.clear_output();
    assert_eq!(context.stdout_bytes(), Some(Vec::new()));

    let Some(CanonicalValue::Own(unpermitted)) =
        instance.invoke(&mut store, "get-stdout", &[]).unwrap()
    else {
        panic!("get-stdout did not return a resource");
    };
    assert!(
        instance
            .invoke(
                &mut store,
                "write",
                &[
                    CanonicalValue::Borrow(unpermitted),
                    CanonicalValue::List(vec![CanonicalValue::U8(b'!')]),
                ],
            )
            .is_err(),
        "write without a fresh check-write permit must trap"
    );
    assert_eq!(mirrored.lock().unwrap().as_slice(), b"wasm");
}

#[test]
fn splice_moves_bytes_between_standard_stream_resources() {
    let engine = Engine::default();
    let component = engine
        .compile_component(
            wasmd_text::encode(
                r#"(component
                    (import "wasi:io/streams@0.2.12" (instance $streams
                        (export "input-stream" (type $input-stream (sub resource)))
                        (export "output-stream" (type $output-stream (sub resource)))
                        (export "[method]output-stream.blocking-splice"
                            (func (param "self" (borrow $output-stream))
                                (param "src" (borrow $input-stream)) (param "len" u64)
                                (result (result u64))))))
                    (alias export $streams "input-stream" (type $input-stream))
                    (alias export $streams "output-stream" (type $output-stream))
                    (alias export $streams "[method]output-stream.blocking-splice" (func $splice))
                    (import "wasi:cli/stdin@0.2.12" (instance $stdin
                        (export "get-stdin" (func (result (own $input-stream))))))
                    (import "wasi:cli/stdout@0.2.12" (instance $stdout
                        (export "get-stdout" (func (result (own $output-stream))))))
                    (alias export $stdin "get-stdin" (func $get-stdin))
                    (alias export $stdout "get-stdout" (func $get-stdout))
                    (export "get-stdin" (func $get-stdin))
                    (export "get-stdout" (func $get-stdout))
                    (export "splice" (func $splice)))"#,
            )
            .unwrap(),
        )
        .unwrap();
    let context = Arc::new(
        Wasi02Ctx::builder()
            .stdin_bytes(b"component-io".to_vec())
            .capture_stdout()
            .build()
            .unwrap(),
    );
    let mut linker = ComponentLinker::new();
    add_to_linker(&mut linker, &context);
    let mut store = engine.new_store();
    let instance = engine
        .instantiate_component(&component, &linker, &mut store)
        .unwrap();
    let Some(CanonicalValue::Own(stdin)) = instance.invoke(&mut store, "get-stdin", &[]).unwrap()
    else {
        panic!("get-stdin did not return a resource");
    };
    let Some(CanonicalValue::Own(stdout)) = instance.invoke(&mut store, "get-stdout", &[]).unwrap()
    else {
        panic!("get-stdout did not return a resource");
    };
    assert_eq!(
        instance
            .invoke(
                &mut store,
                "splice",
                &[
                    CanonicalValue::Borrow(stdout),
                    CanonicalValue::Borrow(stdin),
                    CanonicalValue::U64(12),
                ],
            )
            .unwrap(),
        Some(CanonicalValue::Result {
            ok: true,
            payload: Some(Box::new(CanonicalValue::U64(12))),
        })
    );
    assert_eq!(
        context.stdout_bytes().as_deref(),
        Some(b"component-io".as_slice())
    );
}

#[test]
fn stream_subscription_produces_a_ready_pollable() {
    let engine = Engine::default();
    let component = engine
        .compile_component(
            wasmd_text::encode(
                r#"(component
                    (import "wasi:io/streams@0.2.12" (instance $streams
                        (export "input-stream" (type $input-stream (sub resource)))
                        (export "pollable" (type $pollable (sub resource)))
                        (export "[method]input-stream.subscribe"
                            (func (param "self" (borrow $input-stream))
                                (result (own $pollable))))))
                    (alias export $streams "input-stream" (type $input-stream))
                    (alias export $streams "pollable" (type $pollable))
                    (alias export $streams "[method]input-stream.subscribe" (func $subscribe))
                    (import "wasi:io/poll@0.2.12" (instance $poll
                        (export "pollable" (type $pollable-in (eq $pollable)))
                        (export "[method]pollable.ready"
                            (func (param "self" (borrow $pollable-in)) (result bool)))))
                    (alias export $poll "[method]pollable.ready" (func $ready))
                    (import "wasi:cli/stdin@0.2.12" (instance $stdin
                        (export "get-stdin" (func (result (own $input-stream))))))
                    (alias export $stdin "get-stdin" (func $get-stdin))
                    (export "get-stdin" (func $get-stdin))
                    (export "subscribe" (func $subscribe))
                    (export "ready" (func $ready)))"#,
            )
            .unwrap(),
        )
        .unwrap();
    let context = Arc::new(
        Wasi02Ctx::builder()
            .stdin_bytes(b"ready".to_vec())
            .build()
            .unwrap(),
    );
    let mut linker = ComponentLinker::new();
    add_to_linker(&mut linker, &context);
    let mut store = engine.new_store();
    let instance = engine
        .instantiate_component(&component, &linker, &mut store)
        .unwrap();
    let Some(CanonicalValue::Own(stdin)) = instance.invoke(&mut store, "get-stdin", &[]).unwrap()
    else {
        panic!("get-stdin did not return a resource");
    };
    let Some(CanonicalValue::Own(pollable)) = instance
        .invoke(&mut store, "subscribe", &[CanonicalValue::Borrow(stdin)])
        .unwrap()
    else {
        panic!("subscribe did not return a pollable");
    };
    assert_eq!(
        instance
            .invoke(&mut store, "ready", &[CanonicalValue::Borrow(pollable)],)
            .unwrap(),
        Some(CanonicalValue::Bool(true))
    );
}

#[test]
fn deterministic_monotonic_clock_exposes_time_and_resolution() {
    let engine = Engine::default();
    let component = engine
        .compile_component(
            wasmd_text::encode(
                r#"(component
                    (import "wasi:clocks/monotonic-clock@0.2.12" (instance $mono
                        (export "now" (func (result u64)))
                        (export "resolution" (func (result u64)))))
                    (alias export $mono "now" (func $mono-now))
                    (alias export $mono "resolution" (func $mono-resolution))
                    (export "mono-now" (func $mono-now))
                    (export "mono-resolution" (func $mono-resolution)))"#,
            )
            .unwrap(),
        )
        .unwrap();
    let context = Arc::new(
        Wasi02Ctx::builder()
            .deterministic_clock(1_500_000_007)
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
        instance.invoke(&mut store, "mono-now", &[]).unwrap(),
        Some(CanonicalValue::U64(1_500_000_007))
    );
    assert_eq!(
        instance.invoke(&mut store, "mono-resolution", &[]).unwrap(),
        Some(CanonicalValue::U64(1))
    );
}

#[test]
fn component_exit_preserves_the_requested_process_status() {
    let engine = Engine::default();
    let component = engine
        .compile_component(
            wasmd_text::encode(
                r#"(component
                    (import "wasi:cli/exit@0.2.12" (instance $exit
                        (export "exit-with-code" (func (param "status-code" u8)))))
                    (alias export $exit "exit-with-code" (func $exit-with-code))
                    (export "exit-with-code" (func $exit-with-code)))"#,
            )
            .unwrap(),
        )
        .unwrap();
    let context = Arc::new(Wasi02Ctx::builder().build().unwrap());
    let mut linker = ComponentLinker::new();
    add_to_linker(&mut linker, &context);
    let mut store = engine.new_store();
    let instance = engine
        .instantiate_component(&component, &linker, &mut store)
        .unwrap();
    let error = instance
        .invoke(&mut store, "exit-with-code", &[CanonicalValue::U8(23)])
        .unwrap_err();
    assert_eq!(
        error.kind(),
        wasmd::ComponentExecutionErrorKind::ProcessExit
    );
    assert_eq!(error.process_exit_status(), Some(23));
}

#[test]
#[allow(clippy::too_many_lines)]
fn preopened_directory_reads_files_and_rejects_escape() {
    let root = temporary_directory("filesystem");
    fs::write(root.join("hello.txt"), b"hello component").unwrap();
    let engine = Engine::default();
    let component = engine
        .compile_component(
            wasmd_text::encode(
                r#"(component
                    (import "wasi:filesystem/types@0.2.12" (instance $types
                        (export "descriptor" (type $descriptor (sub resource)))
                        (export "[method]descriptor.open-at"
                            (func (param "self" (borrow $descriptor))
                                (param "path-flags" (list string)) (param "path" string)
                                (param "open-flags" (list string)) (param "flags" (list string))
                                (result (result (own $descriptor)))))
                        (export "[method]descriptor.read"
                            (func (param "self" (borrow $descriptor)) (param "length" u64)
                                (param "offset" u64) (result (result (tuple (list u8) bool)))))))
                    (alias export $types "descriptor" (type $descriptor))
                    (alias export $types "[method]descriptor.open-at" (func $open-at))
                    (alias export $types "[method]descriptor.read" (func $read))
                    (import "wasi:filesystem/preopens@0.2.12" (instance $preopens
                        (export "get-directories"
                            (func (result (list (tuple (own $descriptor) string)))))))
                    (alias export $preopens "get-directories" (func $get-directories))
                    (export "get-directories" (func $get-directories))
                    (export "open-at" (func $open-at))
                    (export "read" (func $read)))"#,
            )
            .unwrap(),
        )
        .unwrap();
    let context = Arc::new(
        Wasi02Ctx::builder()
            .preopened_dir_read_only(&root, "/workspace")
            .build()
            .unwrap(),
    );
    let mut linker = ComponentLinker::new();
    add_to_linker(&mut linker, &context);
    let mut store = engine.new_store();
    let instance = engine
        .instantiate_component(&component, &linker, &mut store)
        .unwrap();

    let Some(CanonicalValue::List(mut directories)) =
        instance.invoke(&mut store, "get-directories", &[]).unwrap()
    else {
        panic!("get-directories did not return a list");
    };
    let CanonicalValue::Tuple(directory) = directories.remove(0) else {
        panic!("preopen entry was not a tuple");
    };
    let [
        CanonicalValue::Own(root_handle),
        CanonicalValue::String(guest),
    ] = directory.as_slice()
    else {
        panic!("preopen entry had the wrong shape");
    };
    assert_eq!(guest, "/workspace");
    let opened = instance
        .invoke(
            &mut store,
            "open-at",
            &[
                CanonicalValue::Borrow(*root_handle),
                CanonicalValue::Flags(Vec::new()),
                CanonicalValue::String("hello.txt".into()),
                CanonicalValue::Flags(Vec::new()),
                CanonicalValue::Flags(vec!["read".into()]),
            ],
        )
        .unwrap();
    let Some(CanonicalValue::Result {
        ok: true,
        payload: Some(file),
    }) = opened
    else {
        panic!("open-at did not return a file descriptor");
    };
    let CanonicalValue::Own(file_handle) = *file else {
        panic!("open-at payload was not an owned descriptor");
    };
    assert_eq!(
        instance
            .invoke(
                &mut store,
                "read",
                &[
                    CanonicalValue::Borrow(file_handle),
                    CanonicalValue::U64(64),
                    CanonicalValue::U64(0),
                ],
            )
            .unwrap(),
        Some(CanonicalValue::Result {
            ok: true,
            payload: Some(Box::new(CanonicalValue::Tuple(vec![
                CanonicalValue::List(
                    b"hello component"
                        .iter()
                        .copied()
                        .map(CanonicalValue::U8)
                        .collect(),
                ),
                CanonicalValue::Bool(true),
            ]))),
        })
    );

    let Some(CanonicalValue::List(mut directories)) =
        instance.invoke(&mut store, "get-directories", &[]).unwrap()
    else {
        panic!("get-directories did not return a list");
    };
    let CanonicalValue::Tuple(directory) = directories.remove(0) else {
        panic!("preopen entry was not a tuple");
    };
    let CanonicalValue::Own(escape_root) = directory[0] else {
        panic!("preopen entry did not contain a descriptor");
    };
    let escaped = instance
        .invoke(
            &mut store,
            "open-at",
            &[
                CanonicalValue::Borrow(escape_root),
                CanonicalValue::Flags(Vec::new()),
                CanonicalValue::String("../outside.txt".into()),
                CanonicalValue::Flags(Vec::new()),
                CanonicalValue::Flags(vec!["read".into()]),
            ],
        )
        .unwrap();
    assert_eq!(
        escaped,
        Some(CanonicalValue::Result {
            ok: false,
            payload: Some(Box::new(CanonicalValue::Enum("not-permitted".into()))),
        })
    );
    drop(instance);
    drop(linker);
    drop(context);
    drop(store);
    fs::remove_dir_all(root).unwrap();
}

fn temporary_directory(label: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "wasmd-wasi-02-{label}-{}-{}",
        std::process::id(),
        std::thread::current().name().unwrap_or("test")
    ));
    if path.exists() {
        fs::remove_dir_all(&path).unwrap();
    }
    fs::create_dir_all(&path).unwrap();
    path
}
