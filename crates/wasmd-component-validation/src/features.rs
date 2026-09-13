//! Frozen outer validation profile for the locked Component Model reference suite.
//!
//! Preserve the pre-M28 profile, including its experimental reference features.
//! This is not a WASI support declaration; embedded Core modules and execution
//! still pass their own capability checks. Never derive it from `all`/`default`:
//! adding a parser feature must require an explicit review here.

use wasmparser::WasmFeatures as F;

pub(super) fn reference_profile() -> F {
    F::MUTABLE_GLOBAL
        | F::SATURATING_FLOAT_TO_INT
        | F::SIGN_EXTENSION
        | F::REFERENCE_TYPES
        | F::MULTI_VALUE
        | F::BULK_MEMORY
        | F::SIMD
        | F::RELAXED_SIMD
        | F::THREADS
        | F::SHARED_EVERYTHING_THREADS
        | F::TAIL_CALL
        | F::FLOATS
        | F::MULTI_MEMORY
        | F::EXCEPTIONS
        | F::MEMORY64
        | F::EXTENDED_CONST
        | F::COMPONENT_MODEL
        | F::FUNCTION_REFERENCES
        | F::MEMORY_CONTROL
        | F::GC
        | F::CUSTOM_PAGE_SIZES
        | F::LEGACY_EXCEPTIONS
        | F::GC_TYPES
        | F::STACK_SWITCHING
        | F::WIDE_ARITHMETIC
        | F::CM_VALUES
        | F::CM_ASYNC
        | F::CM_ASYNC_STACKFUL
        | F::CM_MORE_ASYNC_BUILTINS
        | F::CM_THREADING
        | F::CM_ERROR_CONTEXT
        | F::CM_FIXED_LENGTH_LISTS
        | F::CM_GC
        | F::CUSTOM_DESCRIPTORS
        | F::COMPACT_IMPORTS
        | F::CM_MAP
        | F::CM64
        | F::CM_IMPLEMENTS
        | F::CM_CANON_NAMES
}

#[cfg(test)]
mod tests {
    use super::{F, reference_profile};

    #[test]
    fn m28_profile_preserves_locked_bits_without_enabling_nested_names() {
        // Literal snapshot of wasmparser 0.254.0, not a moving `all()` assertion.
        assert_eq!(reference_profile().bits(), ((1_u64 << 42) - 1) & !(1 << 22));
        assert!(reference_profile().contains(F::CM_MAP));
        assert!(!reference_profile().contains(F::CM_NESTED_NAMES));
    }
}
