//! Tests use valid owned buffers, plus structurally rejected null/length cases only.
#![allow(unsafe_code)]
use super::*;
use crate::api;
use std::ptr::{null, null_mut};
mod embedding;

struct Handles(Vec<u64>);
impl Drop for Handles {
    fn drop(&mut self) {
        for id in self.0.iter().rev() {
            let _ = wasmd_v1_handle_delete(*id);
        }
    }
}
fn ok(code: u32) {
    assert_eq!(code, Status::Ok as u32, "{}", api::last().message());
}
fn setup(source: &str, backend: u32) -> (Handles, u64, u64) {
    let bytes = wasmd::Engine::default()
        .compile_text(source)
        .unwrap()
        .bytes()
        .to_vec();
    let (mut engine, mut module, mut store, mut instance) = (0, 0, 0, 0);
    // SAFETY: local output scalars and owned byte buffer outlive these calls.
    unsafe {
        ok(wasmd_v1_engine_new(backend, &raw mut engine));
        ok(wasmd_v1_module_compile(
            engine,
            bytes.as_ptr(),
            bytes.len(),
            &raw mut module,
        ));
        ok(wasmd_v1_store_new(engine, 10000, &raw mut store));
        ok(wasmd_v1_instance_new(module, store, &raw mut instance));
    }
    (
        Handles(vec![engine, module, store, instance]),
        store,
        instance,
    )
}
fn invoke(
    instance: u64,
    store: u64,
    name: &str,
    args: &[CValue],
    capacity: usize,
) -> (u32, usize, Vec<CValue>) {
    let mut results = vec![CValue::default(); capacity];
    let mut len = 0;
    // SAFETY: disjoint owned buffers; all lengths match actual allocations.
    let status = unsafe {
        wasmd_v1_instance_call(
            instance,
            store,
            name.as_ptr(),
            name.len(),
            args.as_ptr(),
            args.len(),
            results.as_mut_ptr(),
            results.len(),
            &raw mut len,
        )
    };
    (status, len, results)
}
fn backends() -> Vec<u32> {
    #[cfg(feature = "cranelift")]
    {
        vec![0, 1]
    }
    #[cfg(not(feature = "cranelift"))]
    {
        vec![0]
    }
}
#[test]
fn value_layout_and_numeric_bits_round_trip_on_each_backend() {
    assert_eq!(std::mem::size_of::<CValue>(), 16);
    assert_eq!(std::mem::offset_of!(CValue, bits), 8);
    assert_eq!(wasmd_v1_abi_version(), 0x10001);
    for backend in backends() {
        for (kind, tag, bits) in [
            ("i32", 1, u64::from(u32::MAX)),
            ("i64", 2, u64::MAX),
            ("f32", 3, 0x7fc0_0042),
            ("f64", 4, 0x8000_0000_0000_0000),
        ] {
            let (_handles, store, instance) = setup(
                &format!(
                    "(module (func (export \"id\") (param {kind}) (result {kind}) local.get 0))"
                ),
                backend,
            );
            let arg = CValue {
                tag,
                reserved: 0,
                bits,
            };
            let (code, len, results) = invoke(instance, store, "id", &[arg], 1);
            ok(code);
            assert_eq!(len, 1);
            assert_eq!(results[0], arg);
        }
    }
}
#[test]
fn buffer_query_and_argument_errors_do_not_execute_guest() {
    let (_handles, store, instance) = setup("(module (global $g (mut i32) (i32.const 0))
        (func (export \"next\") (result i32) global.get $g i32.const 1 i32.add global.set $g global.get $g))", 0);
    assert_eq!(
        invoke(instance, store, "next", &[], 0).0,
        Status::Buffer as u32
    );
    assert_eq!(invoke(instance, store, "next", &[], 0).1, 1);
    assert_eq!(
        invoke(instance, store, "next", &[CValue::default()], 1).0,
        Status::Argument as u32
    );
    let (code, len, values) = invoke(instance, store, "next", &[], 1);
    ok(code);
    assert_eq!(len, 1);
    assert_eq!(values[0].bits, 1);
}
#[test]
fn released_parents_are_retained_but_stale_ids_are_not_reused() {
    let (mut handles, store, instance) = setup(
        "(module (func (export \"run\") (result i32) i32.const 42))",
        0,
    );
    let engine = handles.0.remove(0);
    let module = handles.0.remove(0);
    ok(wasmd_v1_handle_delete(module));
    ok(wasmd_v1_handle_delete(engine));
    ok(invoke(instance, store, "run", &[], 1).0);
    assert_eq!(wasmd_v1_handle_delete(module), Status::Handle as u32);
    let mut next = 0;
    // SAFETY: valid local scalar.
    unsafe {
        ok(wasmd_v1_engine_new(0, &raw mut next));
    }
    assert!(next > module && next > engine);
    ok(wasmd_v1_handle_delete(next));
}
#[test]
fn foreign_thread_wrong_kind_and_wrong_owner_fail_without_crossing_threads() {
    let (handles, store, instance) = setup("(module)", 0);
    let other = std::thread::spawn(move || wasmd_v1_store_set_fuel(store, 10))
        .join()
        .unwrap();
    assert_eq!(other, Status::Handle as u32);
    assert_eq!(wasmd_v1_store_set_fuel(instance, 10), Status::Handle as u32);
    let mut foreign_engine = 0;
    let mut foreign_store = 0;
    let mut output = 0;
    // SAFETY: disjoint valid scalar buffers, integer handles need not be valid.
    unsafe {
        ok(wasmd_v1_engine_new(0, &raw mut foreign_engine));
        ok(wasmd_v1_store_new(
            foreign_engine,
            100,
            &raw mut foreign_store,
        ));
        assert_eq!(
            wasmd_v1_instance_new(handles.0[1], foreign_store, &raw mut output),
            Status::Owner as u32
        );
    }
    ok(wasmd_v1_handle_delete(foreign_store));
    ok(wasmd_v1_handle_delete(foreign_engine));
}
#[test]
fn fuel_traps_and_reference_results_are_distinct() {
    for backend in backends() {
        let (_handles, store, instance) = setup("(module (func (export \"loop\") (loop br 0))
            (func (export \"trap\") unreachable) (func (export \"ref\") (result funcref) ref.null func))", backend);
        assert_eq!(
            invoke(instance, store, "ref", &[], 1).0,
            Status::Unsupported as u32
        );
        assert_eq!(
            invoke(instance, store, "trap", &[], 0).0,
            Status::Trap as u32
        );
        ok(wasmd_v1_store_set_fuel(store, 10));
        assert_eq!(
            invoke(instance, store, "loop", &[], 0).0,
            Status::Fuel as u32
        );
        ok(wasmd_v1_store_set_fuel(store, 0));
        assert_eq!(
            invoke(instance, store, "trap", &[], 0).0,
            Status::Fuel as u32
        );
    }
}
#[test]
fn structural_pointer_errors_limits_and_invalid_numeric_tags_are_rejected() {
    let (_handles, store, instance) = setup(
        "(module (func (export \"id\") (param i32) (result i32) local.get 0))",
        0,
    );
    let mut out = 999;
    let mut count = 999;
    // SAFETY: null/over-limit shapes below are rejected before any dereference.
    // No dangling/inaccessible non-null pointer is used as a negative test.
    unsafe {
        assert_eq!(wasmd_v1_engine_new(0, null_mut()), Status::Argument as u32);
        assert_eq!(
            wasmd_v1_module_compile(0, null(), api::MAX_BYTES + 1, &raw mut out),
            Status::Limit as u32
        );
        assert_eq!(out, 0);
        assert_eq!(
            wasmd_v1_instance_call(
                instance,
                store,
                null(),
                1,
                null(),
                0,
                null_mut(),
                0,
                &raw mut count
            ),
            Status::Argument as u32
        );
        assert_eq!(count, 0);
    }
    for arg in [
        CValue {
            tag: 1,
            reserved: 1,
            bits: 0,
        },
        CValue {
            tag: 1,
            reserved: 0,
            bits: u64::MAX,
        },
    ] {
        assert_eq!(
            invoke(instance, store, "id", &[arg], 1).0,
            Status::Argument as u32
        );
    }
    assert_eq!(
        invoke(
            instance,
            store,
            "id",
            &[CValue {
                tag: 99,
                ..CValue::default()
            }],
            1
        )
        .0,
        Status::Unsupported as u32
    );
}
#[test]
fn last_error_copy_is_bounded_static_and_thread_local() {
    assert_eq!(wasmd_v1_handle_delete(u64::MAX), Status::Handle as u32);
    let mut size = 0;
    // SAFETY: zero query and fixed, disjoint local buffers.
    unsafe {
        assert_eq!(
            wasmd_v1_last_error_message(null_mut(), 0, &raw mut size),
            Status::Buffer as u32
        );
        assert!(size > 1 && size <= 256);
        let mut bytes = [0u8; 256];
        ok(wasmd_v1_last_error_message(
            bytes.as_mut_ptr(),
            bytes.len(),
            &raw mut size,
        ));
        assert_eq!(bytes[size - 1], 0);
    }
    assert_eq!(wasmd_v1_last_error_code(), Status::Handle as u32);
    std::thread::spawn(|| {
        assert_eq!(wasmd_v1_last_error_code(), 0);
    })
    .join()
    .unwrap();
    ok(wasmd_v1_handle_delete(0));
    assert_eq!(wasmd_v1_last_error_code(), 0);
}
#[test]
fn panic_payload_destructor_is_contained_and_thread_is_quarantined() {
    std::thread::spawn(|| {
        struct BadPayload;
        impl Drop for BadPayload {
            fn drop(&mut self) {
                panic!("payload drop");
            }
        }
        assert_eq!(
            api::boundary(false, |_| std::panic::panic_any(BadPayload)),
            Status::Panic as u32
        );
        assert_eq!(api::boundary(false, |_| Ok(())), Status::Poisoned as u32);
        ok(wasmd_v1_handle_delete(0)); // cleanup permitted, but does not unquarantine
        assert_eq!(api::boundary(false, |_| Ok(())), Status::Poisoned as u32);
    })
    .join()
    .unwrap();
}
#[test]
fn registry_capacity_and_reentry_are_bounded() {
    std::thread::spawn(|| {
        let mut ids = Handles(Vec::new());
        for _ in 0..api::MAX_HANDLES {
            let mut id = 0;
            // SAFETY: valid local scalar, no foreign buffer aliases.
            unsafe {
                ok(wasmd_v1_engine_new(0, &raw mut id));
            }
            ids.0.push(id);
        }
        let mut out = 0;
        // SAFETY: valid local scalar.
        unsafe {
            assert_eq!(wasmd_v1_engine_new(0, &raw mut out), Status::Limit as u32);
        }
        ok(api::boundary(false, |_| {
            assert_eq!(wasmd_v1_store_set_fuel(0, 1), Status::Busy as u32);
            Ok(())
        }));
    })
    .join()
    .unwrap();
}
#[test]
fn unsupported_backends_compile_errors_and_missing_imports_have_no_implicit_grants() {
    let mut engine = 0;
    let mut module = 0;
    let mut store = 0;
    let mut instance = 0;
    let bytes = wasmd::Engine::default()
        .compile_text(
            "(module (import \"wasi_snapshot_preview1\" \"proc_exit\" (func (param i32))))",
        )
        .unwrap()
        .bytes()
        .to_vec();
    // SAFETY: all scalar outputs and input slices are valid and disjoint.
    unsafe {
        assert_eq!(
            wasmd_v1_engine_new(99, &raw mut engine),
            Status::Unsupported as u32
        );
        #[cfg(not(feature = "cranelift"))]
        assert_eq!(
            wasmd_v1_engine_new(1, &mut engine),
            Status::Unsupported as u32
        );
        ok(wasmd_v1_engine_new(0, &raw mut engine));
        assert_eq!(
            wasmd_v1_module_compile(engine, null(), 0, &raw mut module),
            Status::Compile as u32
        );
        ok(wasmd_v1_module_compile(
            engine,
            bytes.as_ptr(),
            bytes.len(),
            &raw mut module,
        ));
        ok(wasmd_v1_store_new(engine, 100, &raw mut store));
        assert_eq!(
            wasmd_v1_instance_new(module, store, &raw mut instance),
            Status::Link as u32
        );
    }
    drop(Handles(vec![engine, module, store]));
}

#[test]
fn multi_value_void_utf8_and_deleted_store_contracts() {
    for backend in backends() {
        let (mut handles, store, instance) = setup(
            "(module (func (export \"pair\") (result i32 i64) i32.const 7 i64.const 9)
            (func (export \"void\")))",
            backend,
        );
        assert_eq!(
            invoke(instance, store, "pair", &[], 1).0,
            Status::Buffer as u32
        );
        let (status, len, values) = invoke(instance, store, "pair", &[], 2);
        ok(status);
        assert_eq!(len, 2);
        assert_eq!((values[0].tag, values[0].bits), (1, 7));
        assert_eq!((values[1].tag, values[1].bits), (2, 9));
        let mut len = 999;
        let invalid_name = [0xffu8];
        // SAFETY: zero-length null buffers and valid disjoint name/count buffers.
        unsafe {
            ok(wasmd_v1_instance_call(
                instance,
                store,
                b"void".as_ptr(),
                4,
                null(),
                0,
                null_mut(),
                0,
                &raw mut len,
            ));
            assert_eq!(len, 0);
            assert_eq!(
                wasmd_v1_instance_call(
                    instance,
                    store,
                    invalid_name.as_ptr(),
                    1,
                    null(),
                    0,
                    null_mut(),
                    0,
                    &raw mut len
                ),
                Status::Argument as u32
            );
        }
        let mut other_store = 0;
        // SAFETY: valid output scalar; same engine, distinct store identity.
        unsafe {
            ok(wasmd_v1_store_new(handles.0[0], 100, &raw mut other_store));
        }
        assert_eq!(
            invoke(instance, other_store, "void", &[], 0).0,
            Status::Owner as u32
        );
        ok(wasmd_v1_handle_delete(other_store));
        ok(wasmd_v1_handle_delete(store));
        handles.0.retain(|id| *id != store);
        assert_eq!(
            invoke(instance, store, "pair", &[], 2).0,
            Status::Handle as u32
        );
    }
}
