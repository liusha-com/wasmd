//! M28.3: real canonical memory boundaries, on each enabled execution backend.
use wasmd::{
    CanonicalAbiConfig, CanonicalValue as V, ComponentLinker, Config, Engine, ExecutionBackend,
};

fn engines(config: CanonicalAbiConfig) -> Vec<Engine> {
    #[allow(unused_mut)]
    let mut backends = vec![ExecutionBackend::Interpreter];
    #[cfg(feature = "cranelift")]
    backends.push(ExecutionBackend::Cranelift);
    backends
        .into_iter()
        .map(|backend| {
            Engine::new(
                &Config::new()
                    .with_execution_backend(backend)
                    .with_canonical_abi_config(config),
            )
        })
        .collect()
}

// Export a canonical echo backed by an actual Core memory. A relay calls an
// imported component echo through canon lower (including indirect result area).
fn echo_component(wide: bool, ty: &str, relay: bool, encoding: &str) -> String {
    let p = if wide { "i64" } else { "i32" };
    let width = if wide { 8 } else { 4 };
    let memory = if wide { "i64 1" } else { "1" };
    let import = if relay {
        format!(
            r#"
        (import "echo" (func $echo (param "x" {ty}) (result {ty})))
        (core func $lower (canon lower (func $echo)
            (memory (core memory $a "memory")) (realloc (core func $a "realloc")) string-encoding={encoding}))"#
        )
    } else {
        String::new()
    };
    let core_import = if relay {
        format!(r#"(import "" "echo" (func $echo (param {p} {p} {p})))"#)
    } else {
        String::new()
    };
    let body = if relay {
        format!("local.get 0 local.get 1 {p}.const 0 call $echo")
    } else {
        format!("{p}.const 0 local.get 0 {p}.store {p}.const {width} local.get 1 {p}.store")
    };
    let binding = if relay {
        r#"(export "echo" (func $lower))"#
    } else {
        ""
    };
    format!(
        r#"(component
        (core module $A
            (memory (export "memory") {memory})
            (global $heap (mut {p}) ({p}.const 1024))
            (global $calls (mut i32) (i32.const 0))
            (func (export "realloc") (param {p} {p} {p} {p}) (result {p}) (local $ptr {p})
                global.get $calls i32.const 1 i32.add global.set $calls
                global.get $heap local.get 2 {p}.const 1 {p}.sub {p}.add
                {p}.const 0 local.get 2 {p}.sub {p}.and local.tee $ptr
                local.get 3 {p}.add global.set $heap local.get $ptr)
            (func (export "calls") (result i32) global.get $calls))
        (core instance $a (instantiate $A))
        {import}
        (core module $M
            (import "" "memory" (memory {memory})) {core_import}
            (global $posts (mut i32) (i32.const 0))
            (func (export "echo") (param {p} {p}) (result {p}) {body} {p}.const 0)
            (func (export "post") (param {p}) global.get $posts i32.const 1 i32.add global.set $posts)
            (func (export "posts") (result i32) global.get $posts))
        (core instance $m (instantiate $M (with "" (instance
            (export "memory" (memory $a "memory")) {binding}))))
        (func (export "echo") (param "x" {ty}) (result {ty})
            (canon lift (core func $m "echo") (memory (core memory $a "memory"))
                (realloc (core func $a "realloc")) (post-return (core func $m "post")) string-encoding={encoding}))
        (func (export "posts") (result u32) (canon lift (core func $m "posts")))
        (func (export "calls") (result u32) (canon lift (core func $a "calls"))))"#
    )
}

fn sample() -> V {
    V::Map(vec![
        (
            V::String("\u{91cd}\u{590d}🌍".into()),
            V::Map(vec![(V::U32(7), V::List(vec![V::U8(0), V::U8(255)]))]),
        ),
        (V::String("\u{91cd}\u{590d}🌍".into()), V::Map(vec![])),
        (
            V::String("a".into()),
            V::Map(vec![(V::U32(7), V::List(vec![]))]),
        ),
    ])
}

#[test]
fn host_guest_and_guest_host_preserve_nested_maps_duplicates_and_post_return() {
    let ty = "(map string (map u32 (list u8)))";
    for engine in engines(CanonicalAbiConfig::default()) {
        for wide in [false, true] {
            for encoding in ["utf8", "utf16", "latin1+utf16"] {
                for relay in [false, true] {
                    let source = echo_component(wide, ty, relay, encoding);
                    let component = engine
                        .compile_component(wasmd_text::encode(&source).unwrap())
                        .unwrap();
                    let mut linker = ComponentLinker::new();
                    linker.define_func("echo", |_, values| Ok(Some(values[0].clone())));
                    let mut store = engine.new_store();
                    let instance = engine
                        .instantiate_component(&component, &linker, &mut store)
                        .unwrap();
                    for (index, input) in
                        [V::Map(vec![]), sample(), sample()].into_iter().enumerate()
                    {
                        let result = instance
                            .invoke(&mut store, "echo", std::slice::from_ref(&input))
                            .unwrap();
                        assert_eq!(
                            result,
                            Some(input),
                            "wide={wide}, relay={relay}, encoding={encoding}"
                        );
                        assert_eq!(
                            instance.invoke(&mut store, "posts", &[]).unwrap(),
                            Some(V::U32(u32::try_from(index + 1).unwrap()))
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn guest_to_guest_reallocates_between_distinct_memories_and_widths() {
    let ty = "(map string (map u32 (list u8)))";
    for engine in engines(CanonicalAbiConfig::default()) {
        for wide in [false, true] {
            let producer = echo_component(wide, ty, false, "utf16").replacen(
                "(component",
                "(component $producer",
                1,
            );
            let consumer = echo_component(!wide, ty, true, "utf8").replacen(
                "(component",
                "(component $consumer",
                1,
            );
            let source = format!(
                r#"(component {producer} {consumer}
                (instance $p (instantiate $producer))
                (alias export $p "echo" (func $echo))
                (instance $c (instantiate $consumer (with "echo" (func $echo))))
                (alias export $c "echo" (func $run)) (export "run" (func $run)))"#
            );
            let component = engine
                .compile_component(wasmd_text::encode(&source).unwrap())
                .unwrap();
            let mut store = engine.new_store();
            let instance = engine
                .instantiate_component(&component, &ComponentLinker::new(), &mut store)
                .unwrap();
            assert_eq!(
                instance.invoke(&mut store, "run", &[sample()]).unwrap(),
                Some(sample())
            );
        }
    }
}

fn raw_map(wide: bool, pointer: u64, length: u64, ty: &str, data: &str) -> String {
    let p = if wide { "i64" } else { "i32" };
    let width = if wide { 8 } else { 4 };
    let memory = if wide { "i64 1" } else { "1" };
    format!(
        r#"(component (core module $M (memory (export "memory") {memory})
        {data}
        (func (export "read") (result {p})
            {p}.const 0 {p}.const {pointer} {p}.store
            {p}.const {width} {p}.const {length} {p}.store {p}.const 0))
        (core instance $m (instantiate $M))
        (func (export "read") (result {ty})
            (canon lift (core func $m "read") (memory (core memory $m "memory")))))"#
    )
}

#[test]
fn empty_alignment_oob_byte_limit_and_integer_overflow_fail_before_materialization() {
    let config = CanonicalAbiConfig {
        max_list_elements: u64::MAX,
        ..CanonicalAbiConfig::default()
    };
    for engine in engines(config) {
        for wide in [false, true] {
            let mut cases = vec![
                (65536, 0, None),
                (65537, 0, Some("unaligned")),
                (65544, 0, Some("out of bounds")),
                (1, 0, Some("unaligned")),
                (65528, 1, Some("out of bounds")),
                (0, 1 << 24, Some("maximum byte length")),
                (0, u64::from(u32::MAX), Some("maximum byte length")),
            ];
            if wide {
                cases.extend([
                    (u64::MAX - 7, 1, Some("out of bounds")),
                    (0, 1 << 60, Some("byte length exceeds")),
                ]);
            }
            for (pointer, length, expected) in cases {
                let source = raw_map(wide, pointer, length, "(map u8 u64)", "");
                let component = engine
                    .compile_component(wasmd_text::encode(&source).unwrap())
                    .unwrap();
                let mut store = engine.new_store();
                let instance = engine
                    .instantiate_component(&component, &ComponentLinker::new(), &mut store)
                    .unwrap();
                let result = instance.invoke(&mut store, "read", &[]);
                if let Some(message) = expected {
                    assert!(
                        result.unwrap_err().to_string().contains(message),
                        "wide={wide} ptr={pointer} len={length}"
                    );
                } else {
                    assert_eq!(result.unwrap(), Some(V::Map(vec![])));
                }
            }
        }
    }
}

#[test]
fn nested_list_range_and_invalid_string_are_checked_inside_map_values() {
    for engine in engines(CanonicalAbiConfig::default()) {
        for (ty, data, message) in [
            (
                "(map u32 (list u8))",
                r#"(data (i32.const 128) "\01\00\00\00\ff\ff\00\00\02\00\00\00")"#,
                "out of bounds",
            ),
            (
                "(map u32 string)",
                r#"(data (i32.const 128) "\01\00\00\00\00\01\00\00\01\00\00\00") (data (i32.const 256) "\ff")"#,
                "UTF-8",
            ),
        ] {
            let source = raw_map(false, 128, 1, ty, data);
            let component = engine
                .compile_component(wasmd_text::encode(&source).unwrap())
                .unwrap();
            let mut store = engine.new_store();
            let instance = engine
                .instantiate_component(&component, &ComponentLinker::new(), &mut store)
                .unwrap();
            assert!(
                instance
                    .invoke(&mut store, "read", &[])
                    .unwrap_err()
                    .to_string()
                    .contains(message)
            );
        }
    }
}

#[test]
fn element_and_nested_budgets_reject_before_guest_realloc() {
    let config = CanonicalAbiConfig {
        max_list_elements: 2,
        max_string_bytes: 4,
        ..CanonicalAbiConfig::default()
    };
    for engine in engines(config) {
        for wide in [false, true] {
            let source = echo_component(wide, "(map string (list u8))", false, "utf8");
            let component = engine
                .compile_component(wasmd_text::encode(&source).unwrap())
                .unwrap();
            let mut store = engine.new_store();
            let instance = engine
                .instantiate_component(&component, &ComponentLinker::new(), &mut store)
                .unwrap();
            for input in [
                V::Map(vec![(V::String("a".into()), V::List(vec![])); 3]),
                V::Map(vec![(V::String("a".into()), V::List(vec![V::U8(1); 3]))]),
                V::Map(vec![(V::String("large".into()), V::List(vec![]))]),
            ] {
                assert!(instance.invoke(&mut store, "echo", &[input]).is_err());
                assert_eq!(
                    instance.invoke(&mut store, "calls", &[]).unwrap(),
                    Some(V::U32(0))
                );
                assert_eq!(
                    instance.invoke(&mut store, "posts", &[]).unwrap(),
                    Some(V::U32(0))
                );
            }
        }
    }
}

#[test]
fn realloc_trap_and_host_failure_release_call_state_without_post_return() {
    for engine in engines(CanonicalAbiConfig::default()) {
        for wide in [false, true] {
            let source = echo_component(wide, "(map string u32)", false, "utf8")
                .replace("global.get $heap local.get 2", "global.get $calls i32.const 2 i32.eq if unreachable end global.get $heap local.get 2");
            let component = engine
                .compile_component(wasmd_text::encode(&source).unwrap())
                .unwrap();
            let mut store = engine.new_store();
            let instance = engine
                .instantiate_component(&component, &ComponentLinker::new(), &mut store)
                .unwrap();
            let input = V::Map(vec![(V::String("x".into()), V::U32(7))]);
            assert!(
                instance
                    .invoke(&mut store, "echo", &[input])
                    .unwrap_err()
                    .to_string()
                    .contains("unreachable")
            );
            assert_eq!(
                instance.invoke(&mut store, "posts", &[]).unwrap(),
                Some(V::U32(0))
            );
            assert_eq!(
                instance
                    .invoke(&mut store, "echo", &[V::Map(vec![])])
                    .unwrap(),
                Some(V::Map(vec![]))
            );
        }
        let source = echo_component(false, "(map string u32)", true, "utf8");
        let component = engine
            .compile_component(wasmd_text::encode(&source).unwrap())
            .unwrap();
        let mut linker = ComponentLinker::new();
        linker.define_func("echo", |_, _| Ok(Some(V::Bool(false))));
        let mut store = engine.new_store();
        let instance = engine
            .instantiate_component(&component, &linker, &mut store)
            .unwrap();
        for _ in 0..2 {
            assert!(
                instance
                    .invoke(&mut store, "echo", &[V::Map(vec![])])
                    .is_err()
            );
            // A trap crossing a lowered host import poisons the guest instance.
            // Reentry must fail closed rather than resuming partially written memory.
            assert!(
                instance
                    .invoke(&mut store, "posts", &[])
                    .unwrap_err()
                    .to_string()
                    .contains("cannot enter")
            );
        }
    }
}

fn async_map_component(kind: &str) -> String {
    let extra_param = if kind == "stream" { "i32" } else { "" };
    let extra_arg = if kind == "stream" { "i32.const 1" } else { "" };
    let completed = if kind == "stream" { 16 } else { 0 };
    format!(
        r#"(component
        (component $Reader
            (type $map (map string (list u8))) (type $end ({kind} $map))
            (core module $Memory (memory (export "memory") 1)
                (global $heap (mut i32) (i32.const 1024))
                (func (export "realloc") (param i32 i32 i32 i32) (result i32) (local $p i32)
                    global.get $heap local.get 2 i32.const 1 i32.sub i32.add
                    i32.const 0 local.get 2 i32.sub i32.and local.tee $p
                    local.get 3 i32.add global.set $heap local.get $p))
            (core instance $mem (instantiate $Memory))
            (canon {kind}.read $end async (memory (core memory $mem "memory"))
                (realloc (core func $mem "realloc")) (core func $read))
            (canon {kind}.drop-readable $end (core func $drop))
            (core module $M
                (import "" "read" (func $read (param i32 i32 {extra_param}) (result i32)))
                (import "" "drop" (func $drop (param i32)))
                (func (export "read") (param i32) (result i32)
                    local.get 0 i32.const 128 {extra_arg} call $read
                    i32.const {completed} i32.ne if unreachable end
                    local.get 0 call $drop i32.const 128))
            (core instance $m (instantiate $M (with "" (instance
                (export "read" (func $read)) (export "drop" (func $drop))))))
            (func (export "read") (param "end" $end) (result $map)
                (canon lift (core func $m "read") (memory (core memory $mem "memory")))))
        (instance $reader (instantiate $Reader))
        (type $map (map string (list u8))) (type $end ({kind} $map))
        (core module $Memory (memory (export "memory") 1)
            (global $heap (mut i32) (i32.const 1024))
            (func (export "realloc") (param i32 i32 i32 i32) (result i32) (local $p i32)
                global.get $heap local.get 2 i32.const 1 i32.sub i32.add
                i32.const 0 local.get 2 i32.sub i32.and local.tee $p
                local.get 3 i32.add global.set $heap local.get $p))
        (core instance $mem (instantiate $Memory))
        (canon {kind}.new $end (core func $new))
        (canon {kind}.write $end async (memory (core memory $mem "memory")) (core func $write))
        (core func $read (canon lower (func $reader "read") (memory (core memory $mem "memory"))
            (realloc (core func $mem "realloc"))))
        (canon {kind}.cancel-write $end (core func $cancel))
        (canon {kind}.drop-readable $end (core func $drop-r))
        (canon {kind}.drop-writable $end (core func $drop-w))
        (core module $M
            (import "" "memory" (memory 1))
            (import "" "new" (func $new (result i64)))
            (import "" "write" (func $write (param i32 i32 {extra_param}) (result i32)))
            (import "" "read" (func $read (param i32 i32)))
            (import "" "cancel" (func $cancel (param i32) (result i32)))
            (import "" "drop-r" (func $drop-r (param i32)))
            (import "" "drop-w" (func $drop-w (param i32)))
            (func (export "run") (param $ptr i32) (param $len i32) (param $cancelled i32) (result i32)
                (local $pair i64) (local $r i32) (local $w i32)
                call $new local.tee $pair i32.wrap_i64 local.set $r
                local.get $pair i64.const 32 i64.shr_u i32.wrap_i64 local.set $w
                i32.const 64 local.get $ptr i32.store
                i32.const 68 local.get $len i32.store
                local.get $cancelled if
                    i32.const 64 i32.const -1 i32.store
                    i32.const 68 i32.const -1 i32.store
                end
                local.get $w i32.const 64 {extra_arg} call $write
                i32.const -1 i32.ne if unreachable end
                local.get $cancelled if
                    local.get $w call $cancel drop
                    i32.const 128 i32.const 0 i32.store
                    i32.const 132 i32.const 0 i32.store
                    local.get $r call $drop-r
                    local.get $w i32.const 64 {extra_arg} call $write
                    i32.const 1 i32.ne if unreachable end
                else
                    local.get $r i32.const 128 call $read
                    local.get $w call $cancel drop
                end
                local.get $w call $drop-w i32.const 128))
        (core instance $m (instantiate $M (with "" (instance
            (export "memory" (memory $mem "memory")) (export "new" (func $new))
            (export "write" (func $write)) (export "read" (func $read))
            (export "cancel" (func $cancel)) (export "drop-r" (func $drop-r)) (export "drop-w" (func $drop-w))))))
        (func (export "run") (param "value" $map) (param "cancelled" bool) (result $map)
            (canon lift (core func $m "run") (memory (core memory $mem "memory"))
                (realloc (core func $mem "realloc")))))"#
    )
}

#[test]
fn future_and_stream_maps_rendezvous_cancel_without_loading_and_reclaim_endpoints() {
    let input = V::Map(vec![
        (V::String("key".into()), V::List(vec![V::U8(7)])),
        (V::String("key".into()), V::List(vec![V::U8(42)])),
    ]);
    for engine in engines(CanonicalAbiConfig::default()) {
        for kind in ["future", "stream"] {
            let component = engine
                .compile_component(wasmd_text::encode(&async_map_component(kind)).unwrap())
                .unwrap();
            let mut store = engine.new_store();
            store.set_fuel(100_000);
            let instance = engine
                .instantiate_component(&component, &ComponentLinker::new(), &mut store)
                .unwrap();
            for cancelled in [false, true, false, true] {
                assert_eq!(
                    instance
                        .invoke(&mut store, "run", &[input.clone(), V::Bool(cancelled)])
                        .unwrap(),
                    Some(if cancelled {
                        V::Map(vec![])
                    } else {
                        input.clone()
                    })
                );
                assert_eq!(instance.futures().live_handle_count().unwrap(), 0);
                assert_eq!(instance.streams().live_handle_count().unwrap(), 0);
            }
        }
    }
}

#[test]
fn owned_resource_in_map_future_moves_once_and_is_destroyed_by_consumer() {
    for engine in engines(CanonicalAbiConfig::default()) {
        let component = engine
            .compile_component(
                wasmd_text::encode(include_str!("fixtures/map-resource-future.wat")).unwrap(),
            )
            .unwrap();
        let mut store = engine.new_store();
        store.set_fuel(100_000);
        let instance = engine
            .instantiate_component(&component, &ComponentLinker::new(), &mut store)
            .unwrap();
        assert_eq!(
            instance.invoke(&mut store, "run", &[]).unwrap(),
            Some(V::U32(42))
        );
        assert_eq!(instance.futures().live_handle_count().unwrap(), 0);
        assert!(
            instance
                .invoke(&mut store, "old", &[])
                .unwrap_err()
                .to_string()
                .contains("unknown")
        );
    }
}

#[test]
fn primitive_map_keys_and_pair_padding_roundtrip_on_both_memory_widths() {
    for engine in engines(CanonicalAbiConfig::default()) {
        for wide in [false, true] {
            for (key, value) in [
                ("bool", V::Bool(true)),
                ("u8", V::U8(255)),
                ("s8", V::S8(-128)),
                ("u16", V::U16(65535)),
                ("s16", V::S16(-32768)),
                ("u32", V::U32(u32::MAX)),
                ("s32", V::S32(i32::MIN)),
                ("u64", V::U64(u64::MAX)),
                ("s64", V::S64(i64::MIN)),
                ("char", V::Char('🌍')),
                ("string", V::String(String::new())),
            ] {
                let source = echo_component(wide, &format!("(map {key} u64)"), false, "utf8");
                let component = engine
                    .compile_component(wasmd_text::encode(&source).unwrap())
                    .unwrap();
                let mut store = engine.new_store();
                let instance = engine
                    .instantiate_component(&component, &ComponentLinker::new(), &mut store)
                    .unwrap();
                let map = V::Map(vec![(value, V::U64(u64::MAX))]);
                assert_eq!(
                    instance
                        .invoke(&mut store, "echo", std::slice::from_ref(&map))
                        .unwrap(),
                    Some(map)
                );
            }
        }
    }
}

#[test]
fn cancellation_of_active_map_call_finishes_and_releases_executor_state() {
    use std::{sync::mpsc, time::Duration};
    for engine in engines(CanonicalAbiConfig::default()) {
        let source = echo_component(false, "(map string u32)", true, "utf8").replace(
            "call $echo i32.const 0",
            "call $echo (loop $forever br $forever) i32.const 0",
        );
        let component = engine
            .compile_component(wasmd_text::encode(&source).unwrap())
            .unwrap();
        let (sender, receiver) = mpsc::channel();
        let mut linker = ComponentLinker::new();
        linker.define_func("echo", move |_, values| {
            sender.send(()).unwrap();
            Ok(Some(values[0].clone()))
        });
        let instance = engine
            .instantiate_component(&component, &linker, &mut engine.new_store())
            .unwrap();
        let executor = wasmd::AsyncExecutor::default();
        let call = instance
            .invoke_async(
                &executor,
                engine.new_store(),
                "echo",
                vec![V::Map(vec![(V::String("cancel".into()), V::U32(42))])],
            )
            .unwrap();
        receiver.recv_timeout(Duration::from_secs(5)).unwrap();
        call.cancel();
        let outcome = call.wait();
        assert!(
            outcome
                .result()
                .as_ref()
                .unwrap_err()
                .to_string()
                .contains("cancel")
        );
        assert_eq!(instance.futures().live_handle_count().unwrap(), 0);
        assert_eq!(instance.streams().live_handle_count().unwrap(), 0);
        let mut store = engine.new_store();
        let error = instance
            .invoke(&mut store, "echo", &[V::Map(vec![])])
            .unwrap_err();
        assert!(error.to_string().contains("cannot enter"));
    }
}
