//! ABI 1.1 opt-in configuration, callbacks and memory-copy acceptance.
use super::*;
use std::cell::Cell;
thread_local! {
    static CALLS: Cell<u32> = const { Cell::new(0) };
    static REENTRY: Cell<u32> = const { Cell::new(0) };
}
unsafe extern "C" fn host(
    context: u64,
    args: *const CValue,
    nargs: usize,
    results: *mut CValue,
    nresults: usize,
) -> u32 {
    CALLS.with(|v| v.set(v.get() + 1));
    REENTRY.with(|v| v.set(wasmd_v1_handle_delete(context)));
    if nargs != 1 || nresults != 1 {
        return 1;
    }
    if context == 99 {
        return 999;
    }
    // SAFETY: typed host registration guarantees one initialized argument/output.
    unsafe {
        let mut v = args.read();
        if context == 98 {
            v.reserved = 1;
        } else {
            v.bits = v.bits.wrapping_add(1);
        }
        results.write(v);
    }
    0
}
fn prepare(source: &str, backend: u32, pages: u32) -> (Handles, u64, u64) {
    let bytes = wasmd::Engine::default()
        .compile_text(source)
        .unwrap()
        .bytes()
        .to_vec();
    let (mut e, mut m, mut s) = (0, 0, 0);
    // SAFETY: valid disjoint scalars and owned binary input.
    unsafe {
        ok(wasmd_v1_engine_new_limits(
            backend, pages, 128, 65536, &raw mut e,
        ));
        ok(wasmd_v1_module_compile(
            e,
            bytes.as_ptr(),
            bytes.len(),
            &raw mut m,
        ));
        ok(wasmd_v1_store_new(e, 10000, &raw mut s));
    }
    (Handles(vec![e, m, s]), m, s)
}
fn register(store: u64, context: u64) -> u32 {
    let param = 2u32;
    let result = 2u32;
    // SAFETY: copied names/tags; static callback and integer token survive Store.
    unsafe {
        wasmd_v1_store_define_host(
            store,
            b"h".as_ptr(),
            1,
            b"f".as_ptr(),
            1,
            &raw const param,
            1,
            &raw const result,
            1,
            Some(host),
            context,
        )
    }
}

#[test]
fn host_imports_are_explicit_typed_store_owned_and_non_reentrant() {
    for backend in backends() {
        CALLS.with(|v| v.set(0));
        let (mut handles, module, store) = prepare(
            "(module
            (import \"h\" \"f\" (func $f (param i64) (result i64)))
            (func (export \"run\") (param i64) (result i64) local.get 0 call $f))",
            backend,
            1,
        );
        ok(register(store, store));
        assert_eq!(register(store, store), Status::Argument as u32);
        let mut instance = 0;
        // SAFETY: valid scalar output; registered static callback stays alive.
        unsafe {
            assert_eq!(
                wasmd_v1_instance_new(module, store, &raw mut instance),
                Status::Link as u32
            );
            ok(wasmd_v1_instance_new_linked(
                module,
                store,
                &raw mut instance,
            ));
        }
        handles.0.push(instance);
        let arg = CValue {
            tag: 2,
            reserved: 0,
            bits: 41,
        };
        assert_eq!(
            invoke(instance, store, "run", &[arg], 0).0,
            Status::Buffer as u32
        );
        CALLS.with(|v| assert_eq!(v.get(), 0));
        let (status, _, out) = invoke(instance, store, "run", &[arg], 1);
        ok(status);
        assert_eq!(out[0].bits, 42);
        CALLS.with(|v| assert_eq!(v.get(), 1));
        REENTRY.with(|v| assert_eq!(v.get(), Status::Busy as u32));
        let engine = handles.0[0];
        ok(wasmd_v1_handle_delete(module));
        ok(wasmd_v1_handle_delete(engine));
        handles.0.retain(|v| *v != module && *v != engine);
        // Store destruction ends callback usability; retained Instance cannot call it.
        ok(wasmd_v1_handle_delete(store));
        handles.0.retain(|v| *v != store);
        assert_eq!(
            invoke(instance, store, "run", &[arg], 1).0,
            Status::Handle as u32
        );
        CALLS.with(|v| assert_eq!(v.get(), 1));
    }
}

#[test]
fn callback_errors_bad_results_and_start_failures_are_contained() {
    for backend in backends() {
        for context in [98, 99] {
            let (mut handles, module, store) = prepare(
                "(module (import \"h\" \"f\" (func $f (param i64) (result i64)))
                (func (export \"run\") (result i64) i64.const 1 call $f))",
                backend,
                1,
            );
            ok(register(store, context));
            let mut instance = 0;
            // SAFETY: valid scalar and static callback.
            unsafe {
                ok(wasmd_v1_instance_new_linked(
                    module,
                    store,
                    &raw mut instance,
                ));
            }
            handles.0.push(instance);
            assert_eq!(
                invoke(instance, store, "run", &[], 1).0,
                Status::Trap as u32
            );
        }
        CALLS.with(|v| v.set(0));
        let (_handles, module, store) = prepare(
            "(module (import \"h\" \"f\" (func $f (param i64) (result i64)))
            (func $start i64.const 1 call $f drop) (start $start))",
            backend,
            1,
        );
        ok(register(store, 99));
        let mut instance = 0;
        // SAFETY: callback may be invoked during start; static lifetime remains valid.
        unsafe {
            assert_eq!(
                wasmd_v1_instance_new_linked(module, store, &raw mut instance),
                Status::Link as u32
            );
        }
        CALLS.with(|v| assert_eq!(v.get(), 1));
        ok(wasmd_v1_store_set_fuel(store, 0));
        // SAFETY: same initialized inputs.
        unsafe {
            assert_eq!(
                wasmd_v1_instance_new_linked(module, store, &raw mut instance),
                Status::Link as u32
            );
        }
        CALLS.with(|v| assert_eq!(v.get(), 1));
    }
}

#[test]
fn signature_queries_are_pure_and_write_arrays_only_on_success() {
    let (_handles, store, instance) = setup(
        "(module
        (func (export \"f\") (param i32 i64) (result f32 f64) unreachable)
        (func (export \"void\") unreachable)
        (func (export \"ref\") (result funcref) ref.null func))",
        0,
    );
    let (mut plen, mut rlen) = (0, 0);
    let (mut p, mut r) = ([99u32; 2], [99u32; 2]);
    // SAFETY: disjoint output arrays/scalars; null arrays only when length is zero.
    unsafe {
        assert_eq!(
            wasmd_v1_instance_signature(
                instance,
                store,
                b"f".as_ptr(),
                1,
                p.as_mut_ptr(),
                2,
                &raw mut plen,
                r.as_mut_ptr(),
                1,
                &raw mut rlen
            ),
            Status::Buffer as u32
        );
        assert_eq!((plen, rlen), (2, 2));
        assert_eq!(p, [99; 2]);
        assert_eq!(r, [99; 2]);
        ok(wasmd_v1_instance_signature(
            instance,
            store,
            b"f".as_ptr(),
            1,
            p.as_mut_ptr(),
            2,
            &raw mut plen,
            r.as_mut_ptr(),
            2,
            &raw mut rlen,
        ));
        assert_eq!(p, [1, 2]);
        assert_eq!(r, [3, 4]);
        ok(wasmd_v1_instance_signature(
            instance,
            store,
            b"void".as_ptr(),
            4,
            null_mut(),
            0,
            &raw mut plen,
            null_mut(),
            0,
            &raw mut rlen,
        ));
        assert_eq!((plen, rlen), (0, 0));
        assert_eq!(
            wasmd_v1_instance_signature(
                instance,
                store,
                b"ref".as_ptr(),
                3,
                p.as_mut_ptr(),
                2,
                &raw mut plen,
                r.as_mut_ptr(),
                2,
                &raw mut rlen
            ),
            Status::Unsupported as u32
        );
    }
}

#[test]
#[allow(clippy::too_many_lines)] // One sequential lifecycle verifies pre/post-growth state.
fn memory_copy_growth_and_limits_preserve_contents_on_failure() {
    for backend in backends() {
        let (mut handles, module, store) =
            prepare("(module (memory (export \"m\") 1 4))", backend, 2);
        let mut instance = 0;
        let mut pages = 0;
        let input = [1u8, 2, 3, 4];
        let mut out = [99u8; 4];
        // SAFETY: all arrays/scalars are live, sized and disjoint, offsets are values.
        unsafe {
            ok(wasmd_v1_instance_new(module, store, &raw mut instance));
            handles.0.push(instance);
            ok(wasmd_v1_memory_size(
                instance,
                store,
                b"m".as_ptr(),
                1,
                &raw mut pages,
            ));
            assert_eq!(pages, 1);
            ok(wasmd_v1_memory_write(
                instance,
                store,
                b"m".as_ptr(),
                1,
                65532,
                input.as_ptr(),
                4,
            ));
            assert_eq!(
                wasmd_v1_memory_write(instance, store, b"m".as_ptr(), 1, 65534, input.as_ptr(), 4),
                Status::Trap as u32
            );
            assert_eq!(
                wasmd_v1_memory_read(
                    instance,
                    store,
                    b"m".as_ptr(),
                    1,
                    u64::MAX,
                    out.as_mut_ptr(),
                    4
                ),
                Status::Trap as u32
            );
            assert_eq!(out, [99; 4]);
            ok(wasmd_v1_memory_read(
                instance,
                store,
                b"m".as_ptr(),
                1,
                65532,
                out.as_mut_ptr(),
                4,
            ));
            assert_eq!(out, input);
            ok(wasmd_v1_memory_grow(
                instance,
                store,
                b"m".as_ptr(),
                1,
                1,
                &raw mut pages,
            ));
            assert_eq!(pages, 1);
            ok(wasmd_v1_memory_read(
                instance,
                store,
                b"m".as_ptr(),
                1,
                65536,
                out.as_mut_ptr(),
                4,
            ));
            assert_eq!(out, [0; 4]);
            assert_eq!(
                wasmd_v1_memory_grow(instance, store, b"m".as_ptr(), 1, 1, &raw mut pages),
                Status::Limit as u32
            );
            assert_eq!(
                wasmd_v1_memory_grow(instance, store, b"m".as_ptr(), 1, u64::MAX, &raw mut pages),
                Status::Limit as u32
            );
            ok(wasmd_v1_memory_size(
                instance,
                store,
                b"m".as_ptr(),
                1,
                &raw mut pages,
            ));
            assert_eq!(pages, 2);
            ok(wasmd_v1_memory_read(
                instance,
                store,
                b"m".as_ptr(),
                1,
                131_072,
                null_mut(),
                0,
            ));
            assert_eq!(
                wasmd_v1_memory_read(instance, store, b"m".as_ptr(), 1, 131_073, null_mut(), 0),
                Status::Trap as u32
            );
            assert_eq!(
                wasmd_v1_memory_read(
                    instance,
                    store,
                    b"m".as_ptr(),
                    1,
                    0,
                    null_mut(),
                    api::MAX_BYTES + 1
                ),
                Status::Limit as u32
            );
            assert_eq!(
                wasmd_v1_memory_size(instance, module, b"m".as_ptr(), 1, &raw mut pages),
                Status::Handle as u32
            );
        }
    }
}

#[test]
fn configuration_and_registration_reject_invalid_or_unbounded_input() {
    let mut engine = 0;
    // SAFETY: valid scalar; invalid configuration values carry no memory risk.
    unsafe {
        for (pages, depth, stack) in [
            (257, 1, 1),
            (1, 0, 1),
            (1, 129, 1),
            (1, 1, 0),
            (1, 1, 65537),
        ] {
            assert_eq!(
                wasmd_v1_engine_new_limits(0, pages, depth, stack, &raw mut engine),
                Status::Argument as u32
            );
        }
    }
    let (_handles, module, store) = prepare("(module (memory 1))", 0, 0);
    let mut instance = 0;
    // SAFETY: structurally invalid null/over-limit arrays rejected before dereference.
    unsafe {
        assert_eq!(
            wasmd_v1_instance_new(module, store, &raw mut instance),
            Status::Link as u32
        );
        assert_eq!(
            wasmd_v1_store_define_host(store, null(), 0, null(), 0, null(), 0, null(), 0, None, 0),
            Status::Argument as u32
        );
        assert_eq!(
            wasmd_v1_store_define_host(
                store,
                null(),
                0,
                null(),
                0,
                null(),
                257,
                null(),
                0,
                Some(host),
                0
            ),
            Status::Limit as u32
        );
        let bad = 99;
        assert_eq!(
            wasmd_v1_store_define_host(
                store,
                null(),
                0,
                null(),
                0,
                &raw const bad,
                1,
                null(),
                0,
                Some(host),
                0
            ),
            Status::Unsupported as u32
        );
        for index in 0..64u32 {
            let name = index.to_string();
            ok(wasmd_v1_store_define_host(
                store,
                null(),
                0,
                name.as_ptr(),
                name.len(),
                null(),
                0,
                null(),
                0,
                Some(host),
                0,
            ));
        }
        assert_eq!(register(store, 0), Status::Limit as u32);
    }
}

#[test]
fn explicit_stack_depth_and_import_signature_are_enforced() {
    for backend in backends() {
        for (depth, stack, source) in [
            (1, 65536, "(module (func $f (export \"run\") call $f))"),
            (
                128,
                1,
                "(module (func (export \"run\") (result i32) i32.const 1 i32.const 2 i32.add))",
            ),
        ] {
            let bytes = wasmd::Engine::default()
                .compile_text(source)
                .unwrap()
                .bytes()
                .to_vec();
            let (mut e, mut m, mut s, mut i) = (0, 0, 0, 0);
            // SAFETY: valid scalars and owned binary; limits must propagate to both backends.
            unsafe {
                ok(wasmd_v1_engine_new_limits(
                    backend, 1, depth, stack, &raw mut e,
                ));
                ok(wasmd_v1_module_compile(
                    e,
                    bytes.as_ptr(),
                    bytes.len(),
                    &raw mut m,
                ));
                ok(wasmd_v1_store_new(e, 10000, &raw mut s));
                ok(wasmd_v1_instance_new(m, s, &raw mut i));
            }
            let _handles = Handles(vec![e, m, s, i]);
            assert_eq!(invoke(i, s, "run", &[], 1).0, Status::Trap as u32);
        }
        let (_handles, module, store) = prepare(
            "(module (import \"h\" \"f\" (func (param i32) (result i32))))",
            backend,
            1,
        );
        ok(register(store, 0));
        let mut instance = 0;
        // SAFETY: copied valid output; linker must reject i64/i32 mismatch before callback.
        unsafe {
            assert_eq!(
                wasmd_v1_instance_new_linked(module, store, &raw mut instance),
                Status::Link as u32
            );
        }
    }
}
