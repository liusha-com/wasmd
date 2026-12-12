//! The only unsafe boundary in the native backend.
//!
//! Invariants:
//! - `address` comes only from `JITModule::get_finalized_function`;
//! - the owning `JITModule` remains alive for the entire call;
//! - generated or explicitly trusted cached code uses the host calling convention and one of
//!   the exact signatures below;
//! - arity is validated before entering this module.
//! - the final callable owner releases executable memory only after all calls have returned.

#![allow(unsafe_code)]

use crate::NativeError;

/// Owns executable allocations, including partial compilations that return an error.
pub(crate) struct JitMemory(Option<cranelift_jit::JITModule>);

impl JitMemory {
    pub(crate) fn new(module: cranelift_jit::JITModule) -> Self {
        Self(Some(module))
    }
}
impl std::ops::Deref for JitMemory {
    type Target = cranelift_jit::JITModule;
    fn deref(&self) -> &Self::Target {
        self.0.as_ref().expect("live JIT memory")
    }
}
impl std::ops::DerefMut for JitMemory {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.0.as_mut().expect("live JIT memory")
    }
}
impl Drop for JitMemory {
    fn drop(&mut self) {
        if let Some(module) = self.0.take() {
            // SAFETY: The owner is retained by JitFunction for all calls. It is dropped only
            // after the final callable owner is released (or before any address is exposed).
            // No raw executable address is part of the public API.
            unsafe {
                module.free_memory();
            }
        }
    }
}

/// Explicit trust in a compiler's signing key for executable native artifacts.
/// Signature verification authenticates code; it cannot prove machine-code safety.
#[derive(Clone)]
pub struct NativeCacheTrust {
    pub(crate) public_key: [u8; 32],
}

impl NativeCacheTrust {
    /// Authorizes loading native artifacts signed by this compiler key.
    ///
    /// # Safety
    /// Every artifact signed by this key must be produced by the matching Wasmd compiler,
    /// contain only its relocation-free checkpointed code, and correctly implement its bound
    /// source and ABI. The key must not be used to sign arbitrary or attacker-supplied code.
    /// Compromise of the signing key invalidates this trust assumption.
    #[must_use]
    pub unsafe fn new(public_key: [u8; 32]) -> Self {
        Self { public_key }
    }
}

struct Checkpoint<'a> {
    callback: &'a mut dyn FnMut() -> bool,
    panicked: bool,
}

type MeteredEntry = extern "C" fn(
    i64,
    i64,
    i64,
    i64,
    *mut core::ffi::c_void,
    extern "C" fn(*mut core::ffi::c_void) -> i32,
    *mut i64,
) -> i32;

extern "C" fn checkpoint(context: *mut core::ffi::c_void) -> i32 {
    // SAFETY: invoke_metered passes a live, exclusive Checkpoint for this synchronous call.
    let state = unsafe { &mut *context.cast::<Checkpoint<'_>>() };
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| (state.callback)())) {
        Ok(true) => 0,
        Ok(false) => 1,
        Err(_) => {
            state.panicked = true;
            1
        }
    }
}

pub(crate) fn invoke_metered(
    address: usize,
    arguments: &[i64],
    callback: &mut dyn FnMut() -> bool,
) -> Result<Option<i64>, NativeError> {
    let mut args = [0_i64; 4];
    args.get_mut(..arguments.len())
        .ok_or_else(|| NativeError::new("native arity"))?
        .copy_from_slice(arguments);
    let mut state = Checkpoint {
        callback,
        panicked: false,
    };
    let mut result = 0_i64;
    // SAFETY: address comes from metered code generation or authenticated compiler-trusted
    // loading. Both use this fixed host ABI. JIT memory, context, and result live for the call;
    // the callback catches unwinding and code retains none of these host pointers.
    let status = unsafe {
        let entry: MeteredEntry = std::mem::transmute(address);
        entry(
            args[0],
            args[1],
            args[2],
            args[3],
            std::ptr::from_mut(&mut state).cast(),
            checkpoint,
            &raw mut result,
        )
    };
    if state.panicked {
        return Err(NativeError::new("native checkpoint panicked"));
    }
    match status {
        0 => Ok(Some(result)),
        1 => Ok(None),
        _ => Err(NativeError::new("invalid native checkpoint status")),
    }
}

pub(crate) fn invoke(address: usize, arguments: &[i64]) -> Result<i64, NativeError> {
    if address == 0 {
        return Err(NativeError::new("native function address is null"));
    }
    // SAFETY: The module-level invariants bind this finalized address to the exact arity-specific
    // host ABI signature, and the JIT allocation owner is retained by the caller.
    let result = unsafe {
        match arguments {
            [] => std::mem::transmute::<usize, extern "C" fn() -> i64>(address)(),
            [a] => std::mem::transmute::<usize, extern "C" fn(i64) -> i64>(address)(*a),
            [a, b] => std::mem::transmute::<usize, extern "C" fn(i64, i64) -> i64>(address)(*a, *b),
            [a, b, c] => {
                std::mem::transmute::<usize, extern "C" fn(i64, i64, i64) -> i64>(address)(
                    *a, *b, *c,
                )
            }
            [a, b, c, d] => std::mem::transmute::<usize, extern "C" fn(i64, i64, i64, i64) -> i64>(
                address,
            )(*a, *b, *c, *d),
            _ => return Err(NativeError::new("unsupported native argument count")),
        }
    };
    Ok(result)
}

#[cfg(test)]
pub(crate) fn test_trust(public_key: [u8; 32]) -> NativeCacheTrust {
    // SAFETY: Unit tests generate this ephemeral key and sign only compiler-produced code.
    unsafe { NativeCacheTrust::new(public_key) }
}

#[cfg(test)]
mod acceptance;

#[cfg(test)]
fn test_embedding_trust(public_key: [u8; 32]) -> wasmd::cranelift::NativeCacheTrust {
    // SAFETY: Acceptance tests use ephemeral keys only for matching compiler-produced artifacts.
    unsafe { wasmd::cranelift::NativeCacheTrust::new(public_key) }
}

#[cfg(test)]
mod cache_embedding_tests {
    #[test]
    fn embedding_round_trips_native_code_with_source_binding_and_store_metering() {
        use wasmd::{Config, Engine, ExecutionBackend, Linker, Trap, Value};
        let config = Config::new().with_execution_backend(ExecutionBackend::Cranelift);
        let first = Engine::new(&config);
        let module = first.compile_text(r#"(module
            (func (export "add") (param i32 i32) (result i32) local.get 0 local.get 1 i32.add)
            (func (export "mixed") (result i32) (local i32) i32.const 40 local.set 0 local.get 0 i32.const 2 i32.add))"#).unwrap();
        let (_, secret) = wasmd::cranelift::CacheSigningKey::generate().unwrap();
        let key = wasmd::cranelift::CacheSigningKey::from_pkcs8(&secret).unwrap();
        // SAFETY: This isolated identity signs only the artifact produced above by Wasmd.
        let trust = unsafe { wasmd::cranelift::NativeCacheTrust::new(key.public_key()) };
        let artifact = module.serialize_native(&key).unwrap();
        let second = Engine::new(&config);
        let restored = second
            .deserialize_native(&artifact, module.bytes(), &trust)
            .unwrap();
        assert_eq!(restored.backend_coverage(), module.backend_coverage());
        let mut store = second.new_store();
        let instance = second
            .instantiate(&restored, &Linker::new(), &mut store)
            .unwrap();
        for fuel in 0..8 {
            store.set_fuel(fuel);
            let result = instance.invoke(&mut store, "add", &[Value::I32(19), Value::I32(23)]);
            if fuel < 4 {
                assert_eq!(result, Err(Trap::OutOfFuel));
            } else {
                assert_eq!(result, Ok(vec![Value::I32(42)]));
            }
            assert_eq!(store.fuel(), Some(fuel.saturating_sub(4)));
        }
        store.set_fuel(100);
        assert_eq!(
            instance.invoke(&mut store, "mixed", &[]),
            Ok(vec![Value::I32(42)])
        );
        let other = first.compile_text("(module)").unwrap();
        assert!(
            second
                .deserialize_native(&artifact, other.bytes(), &trust)
                .is_err()
        );
        assert!(
            Engine::default()
                .deserialize_native(&artifact, module.bytes(), &trust)
                .is_err()
        );
    }
}
