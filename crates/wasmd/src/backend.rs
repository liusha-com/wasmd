//! Stable execution-backend identity and capability metadata.

/// The implementation used to execute validated WebAssembly instructions.
///
/// The numeric identifier is stable and may be used by cache and diagnostic
/// formats. New backends will be added as new variants without changing the
/// identity of existing variants.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
#[non_exhaustive]
#[repr(u8)]
pub enum ExecutionBackend {
    /// Wasmd's portable, non-native-code interpreter.
    #[default]
    Interpreter = 0,
    /// Cranelift native code with explicit per-function interpreter fallback.
    #[cfg(feature = "cranelift")]
    Cranelift = 1,
}

impl ExecutionBackend {
    /// Returns the stable numeric backend identifier.
    #[must_use]
    pub const fn id(self) -> u8 {
        self as u8
    }

    /// Returns the stable kebab-case backend name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Interpreter => "interpreter",
            #[cfg(feature = "cranelift")]
            Self::Cranelift => "cranelift",
        }
    }

    /// Returns immutable capabilities and compatibility metadata.
    #[must_use]
    pub const fn metadata(self) -> BackendMetadata {
        match self {
            Self::Interpreter => BackendMetadata {
                backend: self,
                version: 2,
                portable: true,
                native_code: false,
            },
            #[cfg(feature = "cranelift")]
            Self::Cranelift => BackendMetadata {
                backend: self,
                version: wasmd_cranelift::BACKEND_VERSION,
                portable: false,
                native_code: true,
            },
        }
    }
}

/// Exact native/interpreter coverage for a compiled Core module.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct BackendCoverage {
    total_functions: usize,
    native_functions: usize,
    hybrid_functions: usize,
    native_instruction_sites: usize,
    runtime_atomic_sites: usize,
}

impl BackendCoverage {
    pub(crate) const fn new(total_functions: usize, native_functions: usize) -> Self {
        Self {
            total_functions,
            native_functions,
            hybrid_functions: 0,
            native_instruction_sites: 0,
            runtime_atomic_sites: 0,
        }
    }

    /// Returns the number of module-defined functions.
    #[must_use]
    pub const fn total_functions(self) -> usize {
        self.total_functions
    }

    /// Returns the number of functions compiled to native code.
    #[must_use]
    pub const fn native_functions(self) -> usize {
        self.native_functions
    }

    /// Returns the number of functions assigned to interpreter fallback.
    #[must_use]
    pub const fn interpreted_functions(self) -> usize {
        self.total_functions - self.native_functions - self.hybrid_functions
    }

    /// Returns functions combining native arithmetic with interpreter-managed state/control.
    #[must_use]
    pub const fn hybrid_functions(self) -> usize {
        self.hybrid_functions
    }

    /// Returns static arithmetic sites with native implementations, including fallback paths
    /// of whole-native functions. This is a compile-time count, not execution telemetry.
    #[must_use]
    pub const fn native_instruction_sites(self) -> usize {
        self.native_instruction_sites
    }

    /// Returns static atomic sites owned by the runtime on every backend.
    /// Includes memory atomics, wait/notify and fence in nested function bodies.
    /// This is not dynamic telemetry or a count of native atomic instructions.
    #[must_use]
    pub const fn runtime_atomic_sites(self) -> usize {
        self.runtime_atomic_sites
    }

    pub(crate) const fn with_runtime_atomics(mut self, sites: usize) -> Self {
        self.runtime_atomic_sites = sites;
        self
    }

    #[cfg(feature = "cranelift")]
    pub(crate) const fn with_hybrid(mut self, functions: usize, sites: usize) -> Self {
        self.hybrid_functions = functions;
        self.native_instruction_sites = sites;
        self
    }

    pub(crate) fn combine(self, other: Self) -> Self {
        Self {
            total_functions: self.total_functions + other.total_functions,
            native_functions: self.native_functions + other.native_functions,
            hybrid_functions: self.hybrid_functions + other.hybrid_functions,
            native_instruction_sites: self.native_instruction_sites
                + other.native_instruction_sites,
            runtime_atomic_sites: self.runtime_atomic_sites + other.runtime_atomic_sites,
        }
    }
}

/// Immutable properties of one execution backend implementation.
///
/// `version` identifies backend compatibility rather than the Wasmd package
/// version. It changes only when backend-owned compiled or cached state becomes
/// incompatible.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct BackendMetadata {
    backend: ExecutionBackend,
    version: u32,
    portable: bool,
    native_code: bool,
}

impl BackendMetadata {
    /// Returns the backend represented by this metadata.
    #[must_use]
    pub const fn backend(self) -> ExecutionBackend {
        self.backend
    }

    /// Returns the backend compatibility version.
    #[must_use]
    pub const fn version(self) -> u32 {
        self.version
    }

    /// Returns whether backend state is independent of a native target.
    #[must_use]
    pub const fn is_portable(self) -> bool {
        self.portable
    }

    /// Returns whether the backend emits executable native machine code.
    #[must_use]
    pub const fn produces_native_code(self) -> bool {
        self.native_code
    }
}

#[cfg(test)]
mod tests {
    use super::ExecutionBackend;

    #[test]
    fn interpreter_identity_and_metadata_are_stable() {
        let backend = ExecutionBackend::Interpreter;
        let metadata = backend.metadata();
        assert_eq!(backend.id(), 0);
        assert_eq!(backend.as_str(), "interpreter");
        assert_eq!(metadata.backend(), backend);
        assert_eq!(metadata.version(), 2);
        assert!(metadata.is_portable());
        assert!(!metadata.produces_native_code());
    }

    #[test]
    fn portable_atomic_site_counts_include_nested_bodies_and_cache_restore() {
        let engine =
            crate::Engine::new(&crate::Config::new().with_wasm_features(crate::WasmFeatures::ALL));
        let module = engine.compile_text("(module (func block atomic.fence end i32.const 0 if atomic.fence else atomic.fence end))").unwrap();
        let coverage = module.backend_coverage();
        assert_eq!(coverage.runtime_atomic_sites(), 3);
        assert_eq!(coverage.native_functions(), 0);
        assert_eq!(coverage.interpreted_functions(), 1);
        assert_eq!(
            engine
                .deserialize(&module.serialize())
                .unwrap()
                .backend_coverage(),
            coverage
        );
    }

    #[cfg(feature = "cranelift")]
    #[test]
    fn cranelift_identity_and_metadata_are_stable() {
        let backend = ExecutionBackend::Cranelift;
        let metadata = backend.metadata();
        assert_eq!(backend.id(), wasmd_cranelift::BACKEND_ID);
        assert_eq!(backend.as_str(), "cranelift");
        assert_eq!(metadata.version(), wasmd_cranelift::BACKEND_VERSION);
        assert!(!metadata.is_portable());
        assert!(metadata.produces_native_code());
    }
}
