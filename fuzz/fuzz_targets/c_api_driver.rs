//! Shared by deterministic corpus replay and libFuzzer. Never fabricate pointers.
#![allow(unsafe_code)]
use wasmd_c_api::{CValue, Status, *};

pub fn exercise(data: &[u8]) {
    #[cfg(feature = "cranelift")]
    let backend = u32::from(data.first().copied().unwrap_or(0) & 1);
    #[cfg(not(feature = "cranelift"))]
    let backend = 0;
    exercise_backend(data, backend);
}

pub fn exercise_backend(data: &[u8], backend: u32) {
    // Core numeric identity plus exported memory m (1..2 pages).
    let wasm = [
        0, 97, 115, 109, 1, 0, 0, 0, 1, 6, 1, 96, 1, 126, 1, 126, 3, 2, 1, 0, 5, 4, 1, 1, 1, 2, 7,
        10, 2, 2, 105, 100, 0, 0, 1, 109, 2, 0, 10, 6, 1, 4, 0, 32, 0, 11,
    ];
    let (mut engine, mut module, mut store, mut instance) = (0, 0, 0, 0);
    let data = &data[..data.len().min(4096)];
    // SAFETY: every buffer is live, aligned, owned, disjoint and sized to allocation.
    // Fuzz bytes control values/valid capacities only, never addresses or lifetimes.
    unsafe {
        assert_eq!(wasmd_v1_engine_new(backend, &raw mut engine), 0);
        let mut candidate = 0;
        let status = wasmd_v1_module_compile(engine, data.as_ptr(), data.len(), &raw mut candidate);
        assert!(status == 0 || status == Status::Compile as u32);
        if status == 0 {
            assert_eq!(wasmd_v1_handle_delete(candidate), 0);
        }
        assert_eq!(
            wasmd_v1_module_compile(engine, wasm.as_ptr(), wasm.len(), &raw mut module),
            0
        );
        assert_eq!(wasmd_v1_store_new(engine, 10000, &raw mut store), 0);
        assert_eq!(wasmd_v1_instance_new(module, store, &raw mut instance), 0);
        for chunk in data.chunks(8).take(128) {
            let mut bits = [0u8; 8];
            bits[..chunk.len()].copy_from_slice(chunk);
            copy_memory(instance, store, &bits);
            let arg = CValue {
                tag: 2,
                reserved: 0,
                bits: u64::from_le_bytes(bits),
            };
            let mut result = CValue::default();
            let mut len = 0;
            let capacity = usize::from(chunk[0] & 1);
            let status = wasmd_v1_instance_call(
                instance,
                store,
                b"id".as_ptr(),
                2,
                &raw const arg,
                1,
                &raw mut result,
                capacity,
                &raw mut len,
            );
            assert_eq!(len, 1);
            if capacity == 0 {
                assert_eq!(status, Status::Buffer as u32);
                assert_eq!(result, CValue::default());
            } else {
                assert_eq!(status, 0);
                assert_eq!(result, arg);
            }
        }
    }
    let order = match data.first().copied().unwrap_or(0) % 3 {
        0 => [module, engine, instance, store],
        1 => [store, module, engine, instance],
        _ => [engine, instance, store, module],
    };
    for id in order {
        assert_eq!(wasmd_v1_handle_delete(id), 0);
    }
    assert_eq!(wasmd_v1_handle_delete(instance), Status::Handle as u32);
    host_sequence(data, backend);
}

unsafe extern "C" fn host(
    context: u64,
    args: *const CValue,
    nargs: usize,
    results: *mut CValue,
    nresults: usize,
) -> u32 {
    if nargs != 1 || nresults != 1 {
        return 1;
    }
    if context == 1 {
        return 1;
    }
    if context == 3 {
        let mut engine = 0;
        // SAFETY: independent live scalar. Reentry must be rejected before creation.
        if unsafe { wasmd_v1_engine_new(0, &raw mut engine) } != Status::Busy as u32 {
            return 1;
        }
    }
    // SAFETY: the fixed host signature and native caller provide one live value each.
    let mut value = unsafe { args.read() };
    value.bits = value.bits.wrapping_add(1);
    if context == 2 {
        value.reserved = 1;
    }
    unsafe { results.write(value) };
    0
}

const HOST_WASM: &[u8] = &[
    0, 97, 115, 109, 1, 0, 0, 0, 1, 6, 1, 96, 1, 126, 1, 126, 2, 7, 1, 1, 104, 1, 102, 0, 0, 3, 2,
    1, 0, 5, 4, 1, 1, 1, 2, 7, 11, 2, 3, 114, 117, 110, 0, 1, 1, 109, 2, 0, 10, 8, 1, 6, 0, 32, 0,
    16, 0, 11,
];

fn host_sequence(data: &[u8], backend: u32) {
    let wasm = HOST_WASM;
    let mode = u64::from(data.first().copied().unwrap_or(0) % 4);
    let (mut engine, mut module, mut store, mut instance) = (0, 0, 0, 0);
    // SAFETY: fixed signatures, owned disjoint scalar/array buffers; static callback
    // stays callable after every Store lifetime. Input bytes never choose a pointer.
    unsafe {
        assert_eq!(wasmd_v1_engine_new(backend, &raw mut engine), 0);
        assert_eq!(
            wasmd_v1_module_compile(engine, wasm.as_ptr(), wasm.len(), &raw mut module),
            0
        );
        assert_eq!(wasmd_v1_store_new(engine, 1000, &raw mut store), 0);
        let tag = 2;
        assert_eq!(
            wasmd_v1_store_define_host(
                store,
                b"h".as_ptr(),
                1,
                b"f".as_ptr(),
                1,
                &raw const tag,
                1,
                &raw const tag,
                1,
                Some(host),
                mode
            ),
            0
        );
        assert_eq!(
            wasmd_v1_instance_new(module, store, &raw mut instance),
            Status::Link as u32
        );
        assert_eq!(
            wasmd_v1_instance_new_linked(module, store, &raw mut instance),
            0
        );
        let (mut param, mut result, mut plen, mut rlen) = (0, 0, 0, 0);
        assert_eq!(
            wasmd_v1_instance_signature(
                instance,
                store,
                b"run".as_ptr(),
                3,
                &raw mut param,
                1,
                &raw mut plen,
                &raw mut result,
                1,
                &raw mut rlen
            ),
            0
        );
        assert_eq!((param, result, plen, rlen), (2, 2, 1, 1));
        let input = CValue {
            tag: 2,
            reserved: 0,
            bits: u64::from(data.last().copied().unwrap_or(0)),
        };
        let mut output = CValue::default();
        let status = wasmd_v1_instance_call(
            instance,
            store,
            b"run".as_ptr(),
            3,
            &raw const input,
            1,
            &raw mut output,
            1,
            &raw mut rlen,
        );
        if mode == 1 || mode == 2 {
            assert_eq!(status, Status::Trap as u32);
        } else {
            assert_eq!(status, 0);
            assert_eq!(output.bits, input.bits + 1);
        }
        let growth = mode % 3;
        let mut previous = 0;
        assert_eq!(
            wasmd_v1_memory_grow(instance, store, b"m".as_ptr(), 1, growth, &raw mut previous),
            if growth > 1 { Status::Limit as u32 } else { 0 }
        );
        assert_eq!(wasmd_v1_handle_delete(store), 0);
        assert_eq!(
            wasmd_v1_instance_call(
                instance,
                store,
                b"run".as_ptr(),
                3,
                &raw const input,
                1,
                &raw mut output,
                1,
                &raw mut rlen
            ),
            Status::Handle as u32
        );
    }
    for id in [engine, module, instance] {
        assert_eq!(wasmd_v1_handle_delete(id), 0);
    }
}

fn copy_memory(instance: u64, store: u64, bytes: &[u8; 8]) {
    let offset = 65524 + u64::from(bytes[0] % 16);
    let expected = if offset + 8 <= 65536 {
        0
    } else {
        Status::Trap as u32
    };
    let mut output = [99u8; 8];
    // SAFETY: owned 8-byte arrays and fixed readable name; offset never becomes a pointer.
    unsafe {
        assert_eq!(
            wasmd_v1_memory_write(instance, store, b"m".as_ptr(), 1, offset, bytes.as_ptr(), 8),
            expected
        );
        assert_eq!(
            wasmd_v1_memory_read(
                instance,
                store,
                b"m".as_ptr(),
                1,
                offset,
                output.as_mut_ptr(),
                8
            ),
            expected
        );
    }
    assert_eq!(output, if expected == 0 { *bytes } else { [99; 8] });
}
