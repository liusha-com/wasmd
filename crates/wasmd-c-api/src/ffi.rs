//! The only production module permitted to dereference C pointers/export symbols.
#![allow(unsafe_code)]
use crate::api::{self, CValue, Status};

fn shape<T>(pointer: *const T, length: usize) -> Result<(), Status> {
    if length == 0 {
        return Ok(());
    }
    if pointer.is_null() || (pointer as usize) % std::mem::align_of::<T>() != 0 {
        return Err(Status::Argument);
    }
    Ok(())
}
unsafe fn input<T: Copy>(pointer: *const T, length: usize, limit: usize) -> Result<Vec<T>, Status> {
    if length > limit {
        return Err(Status::Limit);
    }
    shape(pointer, length)?;
    if length == 0 {
        return Ok(Vec::new());
    }
    // SAFETY: caller promises live, initialized readable memory for length elements;
    // shape rejects null/misalignment and each call site's fixed limit fits isize.
    Ok(unsafe { std::slice::from_raw_parts(pointer, length) }.to_vec())
}
unsafe fn put<T: Copy>(pointer: *mut T, value: T) {
    // SAFETY: call sites validated shape, caller guarantees writable nonaliased storage.
    unsafe {
        pointer.write(value);
    }
}

/// Packed ABI major/minor (1.1), independent of runtime release version.
#[unsafe(no_mangle)]
pub extern "C" fn wasmd_v1_abi_version() -> u32 {
    0x0001_0001
}

/// Create an engine: backend 0=interpreter, 1=explicit optional Cranelift.
/// # Safety
/// `out` must be writable/aligned for one u64 and not overlap any live input buffer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wasmd_v1_engine_new(backend: u32, out: *mut u64) -> u32 {
    api::boundary(false, |state| {
        shape(out, 1)?;
        // SAFETY: out contract and shape check; initialize before object creation.
        unsafe {
            put(out, 0);
            put(out, state.engine(backend)?);
        }
        Ok(())
    })
}
/// Compile a binary Core module, at most 16 MiB; input is copied, never retained.
/// # Safety
/// `bytes` is readable for len bytes (null allowed at zero). `out` is writable u64.
/// All used buffers must remain valid and not overlap or be concurrently modified.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wasmd_v1_module_compile(
    engine: u64,
    bytes: *const u8,
    len: usize,
    out: *mut u64,
) -> u32 {
    api::boundary(false, |state| {
        shape(out, 1)?;
        // SAFETY: declared C input/output contracts; bounds and shape checked by input.
        unsafe {
            put(out, 0);
            let bytes = input(bytes, len, api::MAX_BYTES)?;
            put(out, state.compile(engine, &bytes)?);
        }
        Ok(())
    })
}
/// Create a Store with finite fuel (zero permitted); retains its engine internally.
/// # Safety
/// `out` must be writable/aligned for one u64, not aliased or concurrently accessed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wasmd_v1_store_new(engine: u64, fuel: u64, out: *mut u64) -> u32 {
    api::boundary(false, |state| {
        shape(out, 1)?;
        // SAFETY: out contract validated for shape, live writable memory is caller-owned.
        unsafe {
            put(out, 0);
            put(out, state.store(engine, fuel)?);
        }
        Ok(())
    })
}
/// Replace remaining fuel explicitly. Never disables metering.
#[unsafe(no_mangle)]
pub extern "C" fn wasmd_v1_store_set_fuel(store: u64, fuel: u64) -> u32 {
    api::boundary(false, |state| state.fuel(store, fuel))
}
/// Instantiate with an empty linker: no implicit host/WASI permissions.
/// # Safety
/// `out` must be writable/aligned for one u64, not aliased or concurrently accessed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wasmd_v1_instance_new(module: u64, store: u64, out: *mut u64) -> u32 {
    api::boundary(false, |state| {
        shape(out, 1)?;
        // SAFETY: out contract and shape; capacity checked before running guest start.
        unsafe {
            put(out, 0);
            put(out, state.instantiate(module, store)?);
        }
        Ok(())
    })
}
/// Invoke a numeric export. Name is UTF-8 (not NUL terminated), at most 4096 bytes.
/// At most 256 arguments/results. A short output buffer reports required arity and
/// does NOT execute guest code; all signature/type checks occur before invocation.
/// # Safety
/// All nonempty buffers must be live, initialized/aligned as appropriate and have
/// their declared capacities. `result_len` is writable usize. No used ranges may
/// overlap, and foreign code may not access them concurrently during this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wasmd_v1_instance_call(
    instance: u64,
    store: u64,
    name: *const u8,
    name_len: usize,
    args: *const CValue,
    nargs: usize,
    results: *mut CValue,
    capacity: usize,
    result_len: *mut usize,
) -> u32 {
    api::boundary(false, |state| {
        shape(result_len, 1)?;
        // SAFETY: result_len contract; data buffers are copied before use.
        unsafe {
            put(result_len, 0);
        }
        if capacity > api::MAX_VALUES {
            return Err(Status::Limit);
        }
        shape(results, capacity)?;
        // SAFETY: caller guarantees readable arrays, input validates shape and bounds.
        let name = unsafe { input(name, name_len, 4096)? };
        let args = unsafe { input(args, nargs, api::MAX_VALUES)? };
        let name = std::str::from_utf8(&name).map_err(|_| Status::Argument)?;
        let required = state.signature(instance, store, name, &args)?;
        if required > capacity {
            // SAFETY: previously validated result_len; no guest side effects occurred.
            unsafe {
                put(result_len, required);
            }
            return Err(Status::Buffer);
        }
        let values = state.invoke(instance, store, name, &args)?;
        if values.len() != required {
            return Err(Status::Trap);
        }
        // SAFETY: caller output capacity >= validated result arity, no overlap with
        // library-owned staged values; avoid even zero-length copies to null buffers.
        unsafe {
            if !values.is_empty() {
                std::ptr::copy_nonoverlapping(values.as_ptr(), results, values.len());
            }
            put(result_len, values.len());
        }
        Ok(())
    })
}
/// Release any owned handle on its creating thread. Zero is an idempotent no-op;
/// nonzero double release is an error. Rust allocation never crosses to C `free()`.
#[unsafe(no_mangle)]
pub extern "C" fn wasmd_v1_handle_delete(handle: u64) -> u32 {
    api::boundary(true, |state| state.release(handle))
}
/// Last regular operation status for this thread; queries do not overwrite it.
#[unsafe(no_mangle)]
pub extern "C" fn wasmd_v1_last_error_code() -> u32 {
    api::last() as u32
}
/// Copy a static diagnostic (no guest names/data), including a terminating NUL.
/// `written` always receives required bytes on valid pointers; capacity zero queries
/// the size with BUFFER status. Does not change last-error state.
/// # Safety
/// `written` must be writable/aligned usize. `buffer` is writable for capacity bytes
/// (null permitted for zero); used ranges cannot overlap or be accessed concurrently.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wasmd_v1_last_error_message(
    buffer: *mut u8,
    capacity: usize,
    written: *mut usize,
) -> u32 {
    if shape(written, 1).is_err() {
        return Status::Argument as u32;
    }
    let message = api::last().message().as_bytes();
    // SAFETY: written contract checked for null/alignment.
    unsafe {
        put(written, message.len() + 1);
    }
    if capacity > 256 {
        return Status::Limit as u32;
    }
    if shape(buffer, capacity).is_err() {
        return Status::Argument as u32;
    }
    if capacity < message.len() + 1 {
        return Status::Buffer as u32;
    }
    // SAFETY: caller writable capacity sufficient, static source cannot alias output.
    unsafe {
        std::ptr::copy_nonoverlapping(message.as_ptr(), buffer, message.len());
        put(buffer.add(message.len()), 0);
    }
    Status::Ok as u32
}

unsafe fn name(pointer: *const u8, len: usize) -> Result<String, Status> {
    // SAFETY: inherited readable buffer contract, length bounded before dereference.
    String::from_utf8(unsafe { input(pointer, len, 4096)? }).map_err(|_| Status::Argument)
}
unsafe fn output<T: Copy>(pointer: *mut T, values: &[T]) {
    if !values.is_empty() {
        // SAFETY: caller checked shape/capacity; staged Rust values cannot alias output.
        unsafe {
            std::ptr::copy_nonoverlapping(values.as_ptr(), pointer, values.len());
        }
    }
}

/// Create an engine with stricter limits: pages 0..256, depth 1..128, stack 1..65536.
/// # Safety
/// `out` is a valid aligned writable u64; all buffers obey the common header contract.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wasmd_v1_engine_new_limits(
    backend: u32,
    pages: u32,
    depth: u32,
    stack: u32,
    out: *mut u64,
) -> u32 {
    api::boundary(false, |state| {
        shape(out, 1)?;
        let id = state.engine_limits(backend, pages, depth, stack)?;
        // SAFETY: checked output shape and caller-owned writable scalar.
        unsafe {
            put(out, id);
        }
        Ok(())
    })
}

/// Query numeric tags without executing guest code; BUFFER sets both required counts.
/// Neither tag array is modified unless both capacities suffice (each <=256).
/// # Safety
/// Name is readable UTF-8; arrays/counts are writable, aligned, sized, disjoint and
/// not concurrently accessed. Null arrays allowed only for zero capacity.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wasmd_v1_instance_signature(
    instance: u64,
    store: u64,
    export: *const u8,
    export_len: usize,
    params: *mut u32,
    params_capacity: usize,
    params_len: *mut usize,
    results: *mut u32,
    results_capacity: usize,
    results_len: *mut usize,
) -> u32 {
    api::boundary(false, |state| {
        shape(params_len, 1)?;
        shape(results_len, 1)?;
        if params_capacity > api::MAX_VALUES || results_capacity > api::MAX_VALUES {
            return Err(Status::Limit);
        }
        shape(params, params_capacity)?;
        shape(results, results_capacity)?;
        // SAFETY: caller guarantees the readable input and disjoint writable outputs.
        unsafe {
            let (p, r) = state.types(instance, store, &name(export, export_len)?)?;
            put(params_len, p.len());
            put(results_len, r.len());
            if p.len() > params_capacity || r.len() > results_capacity {
                return Err(Status::Buffer);
            }
            output(params, &p);
            output(results, &r);
        }
        Ok(())
    })
}

/// Synchronous foreign callback. Zero means success, any other code means host trap.
/// Context is an application-owned token, not memory owned or dereferenced by wasmd.
/// # Safety
/// Must never unwind/longjmp or retain argument/result pointers. Write exactly the
/// declared typed results on success. Callback code/context must remain usable on
/// this OS thread until successful Store deletion; no finalizer is invoked.
pub type HostCallback = unsafe extern "C" fn(u64, *const CValue, usize, *mut CValue, usize) -> u32;

/// Register one numeric import on a Store (max 64, duplicate names rejected).
/// Only `instance_new_linked` uses this registry; the legacy constructor stays empty.
/// # Safety
/// Input names/tag arrays obey the common buffer contract. Callback must obey
/// `HostCallback`'s lifetime contract after success, including start-function calls.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wasmd_v1_store_define_host(
    store: u64,
    namespace: *const u8,
    namespace_len: usize,
    import: *const u8,
    import_len: usize,
    params: *const u32,
    params_len: usize,
    results: *const u32,
    results_len: usize,
    callback: Option<HostCallback>,
    context: u64,
) -> u32 {
    api::boundary(false, |state| {
        let callback = callback.ok_or(Status::Argument)?;
        // SAFETY: input contracts; copying bounded names and tag arrays, never retaining pointers.
        let (namespace, import, params, results) = unsafe {
            (
                name(namespace, namespace_len)?,
                name(import, import_len)?,
                input(params, params_len, api::MAX_VALUES)?,
                input(results, results_len, api::MAX_VALUES)?,
            )
        };
        state.host_slot(store, &namespace, &import)?;
        let ty = api::function_type(&params, &results)?;
        let thread = std::thread::current().id();
        let func = wasmd::Func::host(ty, move |args| {
            let trap = || wasmd::Trap::Host("C host callback failed".into());
            if std::thread::current().id() != thread {
                return Err(trap());
            }
            let args = args
                .iter()
                .map(CValue::encode)
                .collect::<Result<Vec<_>, _>>()
                .map_err(|_| trap())?;
            let mut out = vec![CValue::default(); results.len()];
            // SAFETY: registration caller guarantees callback validity/lifetime and no
            // foreign unwind. Scratch arrays are fully initialized and live only here.
            let status = unsafe {
                callback(
                    context,
                    args.as_ptr(),
                    args.len(),
                    out.as_mut_ptr(),
                    out.len(),
                )
            };
            if status != 0 {
                return Err(trap());
            }
            out.iter()
                .zip(&results)
                .map(|(v, tag)| {
                    if v.tag != *tag {
                        return Err(trap());
                    }
                    v.decode().map_err(|_| trap())
                })
                .collect()
        });
        state.define_host(store, namespace, import, func)
    })
}

/// Instantiate using only the explicitly registered imports of this Store.
/// # Safety
/// `out` is a valid writable u64. Registered callbacks remain valid per their contract.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wasmd_v1_instance_new_linked(
    module: u64,
    store: u64,
    out: *mut u64,
) -> u32 {
    api::boundary(false, |state| {
        shape(out, 1)?;
        let id = state.instantiate_linked(module, store, true)?;
        // SAFETY: caller-owned writable scalar with validated shape.
        unsafe {
            put(out, id);
        }
        Ok(())
    })
}

/// Return exported memory size in 64 KiB pages, never a pointer.
/// # Safety
/// Readable UTF-8 name and disjoint writable u64 obey the common buffer contract.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wasmd_v1_memory_size(
    instance: u64,
    store: u64,
    export: *const u8,
    export_len: usize,
    pages: *mut u64,
) -> u32 {
    api::boundary(false, |state| {
        shape(pages, 1)?;
        // SAFETY: validated scalar shape; name input bounded/copied before lookup.
        unsafe {
            put(
                pages,
                state
                    .memory(instance, store, &name(export, export_len)?)?
                    .size()
                    .map_err(|_| Status::Trap)?,
            );
        }
        Ok(())
    })
}
/// Copy at most 16 MiB from exported memory; failed reads leave output unchanged.
/// # Safety
/// Name and writable destination obey the common sized/disjoint buffer contract.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wasmd_v1_memory_read(
    instance: u64,
    store: u64,
    export: *const u8,
    export_len: usize,
    offset: u64,
    buffer: *mut u8,
    len: usize,
) -> u32 {
    api::boundary(false, |state| {
        if len > api::MAX_BYTES {
            return Err(Status::Limit);
        }
        shape(buffer, len)?;
        // SAFETY: valid bounded name input, copied before memory lookup.
        let memory = state.memory(instance, store, &unsafe { name(export, export_len)? })?;
        let mut bytes = vec![0; len];
        memory
            .read(
                usize::try_from(offset).map_err(|_| Status::Argument)?,
                &mut bytes,
            )
            .map_err(|_| Status::Trap)?;
        // SAFETY: staged read succeeded, caller guarantees sufficient writable output.
        unsafe {
            output(buffer, &bytes);
        }
        Ok(())
    })
}
/// Copy at most 16 MiB to exported memory. Invalid ranges do not partially write.
/// # Safety
/// Name and byte source obey the common readable/disjoint buffer contract.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wasmd_v1_memory_write(
    instance: u64,
    store: u64,
    export: *const u8,
    export_len: usize,
    offset: u64,
    buffer: *const u8,
    len: usize,
) -> u32 {
    api::boundary(false, |state| {
        // SAFETY: input copying validates shape and limits before dereferencing.
        let (export, bytes) = unsafe {
            (
                name(export, export_len)?,
                input(buffer, len, api::MAX_BYTES)?,
            )
        };
        state
            .memory(instance, store, &export)?
            .write(
                usize::try_from(offset).map_err(|_| Status::Argument)?,
                &bytes,
            )
            .map_err(|_| Status::Trap)
    })
}
/// Grow exported memory within its original Store policy; LIMIT on growth failure.
/// On success returns previous page count. Host operation does not consume guest fuel.
/// # Safety
/// Readable name and disjoint writable u64 obey the common buffer contract.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wasmd_v1_memory_grow(
    instance: u64,
    store: u64,
    export: *const u8,
    export_len: usize,
    delta: u64,
    previous: *mut u64,
) -> u32 {
    api::boundary(false, |state| {
        shape(previous, 1)?;
        // SAFETY: bounded copied name and validated writable scalar.
        unsafe {
            let old = state
                .memory(instance, store, &name(export, export_len)?)?
                .grow(delta)
                .map_err(|_| Status::Trap)?
                .ok_or(Status::Limit)?;
            put(previous, old);
        }
        Ok(())
    })
}
