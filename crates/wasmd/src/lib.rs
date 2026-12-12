//! Stable embedding API for the `Wasmd` WebAssembly runtime.

#![forbid(unsafe_code)]

mod backend;
mod cache;
mod component_runtime;
mod debug;
mod error;
mod source_map;

/// Optional Cranelift JIT/AOT compiler primitives.
#[cfg(feature = "cranelift")]
pub mod cranelift {
    pub use wasmd_cranelift::{
        AotObject, BACKEND_ID, BACKEND_VERSION, CRANELIFT_VERSION, CacheSigningKey, JitFunction,
        NativeCacheTrust, NativeError, NativeFunction, NativeOp, WasmIntegerType, WasmJitCoverage,
        WasmJitFunction, WasmJitModule, compile_aot, compile_jit, compile_wasm_module,
    };
}

use std::sync::Arc;

pub use backend::{BackendCoverage, BackendMetadata, ExecutionBackend};
pub use component_runtime::{
    ComponentAsyncCall, ComponentAsyncOutcome, ComponentAsyncStartError, ComponentCall,
    ComponentExecutionError, ComponentExecutionErrorKind, ComponentExtern, ComponentFunc,
    ComponentFutureStatus, ComponentFutureTable, ComponentHostContext, ComponentInstance,
    ComponentLinker, ComponentReadableFuture, ComponentReadableStream, ComponentResourceHandle,
    ComponentResourceTable, ComponentStreamTable, ComponentWorldBinding, ComponentWorldBindingItem,
};
pub use debug::{DebugMetadata, DebugMetadataConfig, DebugMetadataError, DebugName};
pub use error::{Error, ErrorKind, Result};
pub use source_map::{DwarfSourceMap, SourceFile, SourceLocation, SourceMapConfig, SourceMapError};
pub use wasmd_binary::{
    DecoderConfig, ExecutionLocationConfig, ExecutionLocationError, ExecutionLocations,
    FunctionLocations,
};
pub use wasmd_canonical_abi::{
    CanonicalAbi, CanonicalAbiConfig, CanonicalAbiError, CanonicalAbiErrorKind,
    CanonicalCallDirection, CanonicalCoreType, CanonicalFunctionPlan, CanonicalLayout,
    CanonicalMemory, CanonicalStringEncoding, CanonicalValue, MAX_ELEMENT_SIZE,
    MAX_FLAT_ASYNC_PARAMS, MAX_FLAT_PARAMS, MAX_FLAT_RESULTS,
};
pub use wasmd_component_binary::{
    ComponentDecodeError, ComponentDecodeErrorKind, ComponentDecoderConfig, is_component_binary,
};
pub use wasmd_component_types::{
    ComponentDefinitionCounts, ComponentExport, ComponentExternName, ComponentExternalKind,
    ComponentImport, ComponentPrimitiveType, ComponentSection, ComponentSectionId, ComponentStart,
    ComponentTypeBounds, ComponentTypeDefinitionKind, ComponentTypeRef, ComponentValueType,
    ValidatedComponentMetadata,
};
pub use wasmd_component_validation::{
    ComponentValidationConfig, ComponentValidationError, ComponentValidationErrorKind,
};
pub use wasmd_runtime::{
    AsyncCall, AsyncConfig, AsyncExecutor, AsyncExecutorMetrics, AsyncOutcome, BacktraceConfig,
    BacktraceFrame, BacktraceFrameKind, BacktraceOrigin, Caller, CancellationHandle,
    CoreContinuation, CoreLocation, EpochHandle, ExceptionReference, Extern, ExternReference,
    FunctionHandle as Func, GcKind, GcReference, GcStats, GcStepReport, GcStepStatus, GcWorkBudget,
    GlobalHandle as Global, Instance, InstanceAllocator, InstanceLease, InstancePool, InstancePre,
    Linker, METERING_VERSION, MemoryHandle as Memory, PoolConfig, PoolError, PoolMetrics,
    PoolReuseConfig, PoolStore, PreparedModule, RuntimeConfig, SnapshotCacheConfig,
    SnapshotCacheMetrics, Store, TableHandle as Table, TagHandle as Tag, Trap, Value,
    WasmBacktrace,
};
pub use wasmd_runtime::{
    GcObservation, ObservedArtifact, ObservedOperation, ObservedOutcome, ObservedPoolStatus,
    ObservedTrap, Observer, ObserverHandle, ObserverStats, PoolObservation, ResourceObservation,
    RuntimeEvent,
};
pub use wasmd_types::{
    ExportDescription, FunctionType, GlobalType, ImportDescription, MemoryType, NumberType,
    ReferenceType, TableType, ValueType, WasmFeature, WasmFeatures,
};
pub use wasmd_wasi::{
    AuditEvent, NETWORK_MODULE, WasiCtx, WasiCtxBuilder, WasiDirPerms, WasiFilePerms, WasiLimits,
    WasiSocketPerms, add_to_linker as add_wasi_to_linker,
    add_to_linker_async as add_wasi_to_linker_async,
};
pub use wasmd_wit::{
    WitCase, WitConfig, WitDocument, WitError, WitErrorKind, WitField, WitFunction,
    WitFunctionKind, WitInterface, WitNamedType, WitPackage, WitParameter, WitType,
    WitTypeDefinition, WitTypeDefinitionKind, WitTypeId, WitTypeOwner, WitWorld, WitWorldItem,
    WitWorldItemKind, parse_wit_packages, parse_wit_packages_with_features,
};

use wasmd_binary::decode_module_with_config;
pub use wasmd_runtime::{InstanceSnapshot, SnapshotConfig, SnapshotError};
use wasmd_validation::ValidatedModule;

/// Compilation and runtime resource configuration.
#[derive(Clone, Debug, Default)]
pub struct Config {
    observer: Option<ObserverHandle>,
    execution_locations: Option<ExecutionLocationConfig>,
    decoder: DecoderConfig,
    component_decoder: ComponentDecoderConfig,
    component_validation: ComponentValidationConfig,
    wit: WitConfig,
    canonical_abi: CanonicalAbiConfig,
    runtime: RuntimeConfig,
    backend: ExecutionBackend,
}

impl Config {
    /// Observes Engine compile/instantiate boundaries and supplies new Stores with
    /// the same finite-budget handle for Core call/host/trap/fuel events. Default off.
    /// Direct low-level module constructors are not compile/instantiate boundaries.
    #[must_use]
    pub fn with_observer(mut self, observer: Option<ObserverHandle>) -> Self {
        self.observer = observer;
        self
    }

    /// Returns the optional shared observer handle.
    #[must_use]
    pub fn observer(&self) -> Option<&ObserverHandle> {
        self.observer.as_ref()
    }

    /// Enables bounded Core instruction positions, or disables collection with `None`.
    /// Disabled by default. Budget exhaustion is diagnostic-only, never a compile error.
    #[must_use]
    pub const fn with_execution_locations(
        mut self,
        config: Option<ExecutionLocationConfig>,
    ) -> Self {
        self.execution_locations = config;
        self
    }

    /// Returns the optional Core instruction-position budget.
    #[must_use]
    pub const fn execution_location_config(&self) -> Option<ExecutionLocationConfig> {
        self.execution_locations
    }

    /// Creates the default Core 3.0 interpreter configuration.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Replaces binary decoder limits.
    #[must_use]
    pub const fn with_decoder_config(mut self, decoder: DecoderConfig) -> Self {
        self.decoder = decoder;
        self.component_decoder.core = decoder;
        self
    }

    /// Replaces Component Model structural decoder limits.
    #[must_use]
    pub const fn with_component_decoder_config(
        mut self,
        component_decoder: ComponentDecoderConfig,
    ) -> Self {
        self.component_decoder = component_decoder;
        self
    }

    /// Replaces Component Model validation and owned-metadata limits.
    #[must_use]
    pub const fn with_component_validation_config(
        mut self,
        component_validation: ComponentValidationConfig,
    ) -> Self {
        self.component_validation = component_validation;
        self
    }

    /// Replaces WIT source and resolved-graph resource limits.
    #[must_use]
    pub const fn with_wit_config(mut self, wit: WitConfig) -> Self {
        self.wit = wit;
        self
    }

    /// Replaces Canonical ABI memory, encoding, and host-value limits.
    #[must_use]
    pub const fn with_canonical_abi_config(mut self, canonical_abi: CanonicalAbiConfig) -> Self {
        self.canonical_abi = canonical_abi;
        self
    }

    /// Replaces runtime resource limits.
    #[must_use]
    pub const fn with_runtime_config(mut self, runtime: RuntimeConfig) -> Self {
        self.runtime = runtime;
        self
    }

    /// Selects the implementation used to execute validated modules.
    #[must_use]
    pub const fn with_execution_backend(mut self, backend: ExecutionBackend) -> Self {
        self.backend = backend;
        self
    }

    /// Selects the WebAssembly Core proposals accepted by this engine.
    #[must_use]
    pub const fn with_wasm_features(mut self, features: WasmFeatures) -> Self {
        self.decoder.features = features;
        self.component_decoder.core.features = features;
        self
    }

    /// Returns the decoder limits.
    #[must_use]
    pub const fn decoder_config(&self) -> DecoderConfig {
        self.decoder
    }

    /// Returns the Component Model structural decoder limits.
    #[must_use]
    pub const fn component_decoder_config(&self) -> ComponentDecoderConfig {
        self.component_decoder
    }

    /// Returns the Component Model validation and owned-metadata limits.
    #[must_use]
    pub const fn component_validation_config(&self) -> ComponentValidationConfig {
        self.component_validation
    }

    /// Returns WIT source and resolved-graph resource limits.
    #[must_use]
    pub const fn wit_config(&self) -> WitConfig {
        self.wit
    }

    /// Returns Canonical ABI memory, encoding, and host-value limits.
    #[must_use]
    pub const fn canonical_abi_config(&self) -> CanonicalAbiConfig {
        self.canonical_abi
    }

    /// Returns the runtime limits used for new stores.
    #[must_use]
    pub const fn runtime_config(&self) -> RuntimeConfig {
        self.runtime
    }

    /// Returns the WebAssembly Core feature profile selected for this engine.
    #[must_use]
    pub const fn wasm_features(&self) -> WasmFeatures {
        self.decoder.features
    }

    /// Returns the selected execution backend.
    #[must_use]
    pub const fn execution_backend(&self) -> ExecutionBackend {
        self.backend
    }
}

#[derive(Debug)]
struct EngineInner {
    config: Config,
    epoch: EpochHandle,
    #[cfg(feature = "cranelift")]
    native_instructions: std::sync::OnceLock<Result<wasmd_runtime::NativeInstructions>>,
}

/// Shareable compilation engine.
#[derive(Clone, Debug)]
pub struct Engine(Arc<EngineInner>);

impl Default for Engine {
    fn default() -> Self {
        Self::new(&Config::default())
    }
}

impl Engine {
    /// Creates an engine with explicit configuration.
    #[must_use]
    pub fn new(config: &Config) -> Self {
        Self(Arc::new(EngineInner {
            config: config.clone(),
            epoch: EpochHandle::default(),
            #[cfg(feature = "cranelift")]
            native_instructions: std::sync::OnceLock::new(),
        }))
    }

    /// Returns this engine's immutable configuration.
    #[must_use]
    pub fn config(&self) -> &Config {
        &self.0.config
    }

    /// Returns the execution backend selected for this engine.
    #[must_use]
    pub fn execution_backend(&self) -> ExecutionBackend {
        self.0.config.execution_backend()
    }

    /// Returns immutable backend capability and compatibility metadata.
    #[must_use]
    pub fn backend_metadata(&self) -> BackendMetadata {
        self.execution_backend().metadata()
    }

    /// Returns the deterministic execution-metering compatibility version.
    #[must_use]
    pub const fn metering_version(&self) -> u32 {
        METERING_VERSION
    }

    fn cache_compatibility(&self) -> cache::Compatibility {
        cache::Compatibility::new(
            self.config().wasm_features(),
            self.backend_metadata(),
            self.metering_version(),
        )
    }

    /// Creates independent mutable execution state using this engine's policy.
    #[must_use]
    pub fn new_store(&self) -> Store {
        let mut store = Store::with_epoch(self.0.config.runtime_config(), self.0.epoch.clone());
        store.set_observer(self.config().observer().cloned());
        store
    }

    /// Creates fresh mutable execution state backed by a pool's bounded GC tracking arena cache.
    #[must_use]
    pub fn new_pool_store(&self, pool: &InstancePool) -> PoolStore {
        let mut store = pool.new_store(self.0.config.runtime_config(), self.0.epoch.clone());
        store.set_observer(self.config().observer().cloned());
        store
    }

    /// Creates a fresh Store with automatic, shared Core/Component instance admission.
    #[must_use]
    pub fn new_allocator_store(&self, allocator: &InstanceAllocator) -> PoolStore {
        let mut store = allocator.new_store(self.0.config.runtime_config(), self.0.epoch.clone());
        store.set_observer(self.config().observer().cloned());
        store
    }

    /// Advances the shared execution epoch and returns its new value.
    #[must_use]
    pub fn increment_epoch(&self) -> u64 {
        self.0.epoch.increment()
    }

    /// Compiles and validates a binary Core module.
    ///
    /// # Errors
    ///
    /// Returns a decode or validation error for malformed or invalid input.
    pub fn compile(&self, bytes: impl AsRef<[u8]>) -> Result<Module> {
        self.observe(ObservedOperation::Compile, ObservedArtifact::Core, || {
            Module::new(self, bytes)
        })
    }

    /// Decodes and type-validates a binary WebAssembly component.
    ///
    /// This validates kind-specific index spaces, imports, exports, aliases,
    /// instances, resources, canonical definitions, starts, embedded Core
    /// modules, and nested components. Use [`Engine::instantiate_component`] to execute it.
    ///
    /// # Errors
    ///
    /// Returns a component decoding or type-validation error.
    pub fn compile_component(&self, bytes: impl AsRef<[u8]>) -> Result<Component> {
        self.observe(
            ObservedOperation::Compile,
            ObservedArtifact::Component,
            || Component::new(self, bytes),
        )
    }

    /// Parses and resolves one in-memory WIT package.
    ///
    /// # Errors
    ///
    /// Returns a WIT syntax, resolution, or resource-limit error.
    pub fn parse_wit(
        &self,
        source_name: impl AsRef<std::path::Path>,
        source: &str,
    ) -> Result<WitDocument> {
        wasmd_wit::parse_wit(source_name, source, self.config().wit_config())
            .map_err(|error| Error::wit(&error))
    }

    /// Loads a WIT file or package directory, including its `deps/` graph.
    ///
    /// # Errors
    ///
    /// Returns a WIT I/O, syntax, dependency-resolution, or resource-limit error.
    pub fn load_wit(&self, path: impl AsRef<std::path::Path>) -> Result<WitDocument> {
        wasmd_wit::load_wit(path, self.config().wit_config()).map_err(|error| Error::wit(&error))
    }

    /// Creates a Canonical ABI planner over a resolved WIT package graph.
    #[must_use]
    pub fn canonical_abi<'a>(&self, document: &'a WitDocument) -> CanonicalAbi<'a> {
        CanonicalAbi::new(document, self.config().canonical_abi_config())
    }

    /// Compiles and validates a textual Core module.
    ///
    /// # Errors
    ///
    /// Returns a text, decode, or validation error.
    pub fn compile_text(&self, source: &str) -> Result<Module> {
        self.observe(ObservedOperation::Compile, ObservedArtifact::Core, || {
            let bytes = wasmd_text::encode(source).map_err(|error| Error::text(&error))?;
            Module::new(self, bytes)
        })
    }

    /// Loads a versioned portable cache after verifying target and integrity.
    ///
    /// Cache format versions are intentionally not forward- or backward-compatible.
    /// Retain the original Wasm bytes and regenerate the cache after a format change.
    ///
    /// # Errors
    ///
    /// Returns a cache error for corruption/incompatibility, or a compile error
    /// if the embedded Wasm no longer validates.
    pub fn deserialize(&self, cache: &[u8]) -> Result<Module> {
        let bytes = cache::decode(cache, self.cache_compatibility())?;
        self.compile(bytes)
    }

    /// Loads compiler-signed machine code for the supplied original Wasm and trusted identity.
    /// Cached functions are installed without code generation; fixed hybrid kernels may be
    /// initialized once on this Engine. Ordinary source caches remain a separate API.
    ///
    /// # Errors
    /// Rejects wrong backends, signatures, sources, versions, CPU features, or invalid Wasm.
    #[cfg(feature = "cranelift")]
    pub fn deserialize_native(
        &self,
        cache: &[u8],
        wasm: &[u8],
        trust: &cranelift::NativeCacheTrust,
    ) -> Result<Module> {
        if self.execution_backend() != ExecutionBackend::Cranelift {
            return Err(Error::cache("native cache requires Cranelift backend"));
        }
        let (decoded, execution_locations) = decode_core(self, wasm)?;
        let validated = ValidatedModule::new_with_features(decoded, self.config().wasm_features())
            .map_err(|error| Error::validation(&error))?;
        let required_features = validated.required_features();
        let prepared =
            PreparedModule::new(validated).map_err(|error| Error::backend(error.to_string()))?;
        let compiled = wasmd_cranelift::load_signed_module(
            cache,
            prepared.module(),
            wasm,
            self.config().wasm_features().bits(),
            self.metering_version(),
            trust,
        )
        .map_err(|error| Error::cache(error.to_string()))?;
        let (prepared, coverage) = install_native_backend(self, prepared, compiled)?;
        Ok(Module {
            execution_locations,
            bytes: Arc::from(wasm),
            prepared,
            coverage,
            required_features,
            backend: self.backend_metadata(),
            enabled_features: self.config().wasm_features(),
            metering_version: self.metering_version(),
        })
    }

    /// Restores and revalidates a component from a checksummed component cache.
    ///
    /// Core module caches and component caches have distinct magic values and cannot be
    /// substituted for each other.
    ///
    /// # Errors
    ///
    /// Returns a cache error for corruption/incompatibility, or a component validation
    /// error if the embedded bytes no longer satisfy the locked Component Model baseline.
    pub fn deserialize_component(&self, cache: &[u8]) -> Result<Component> {
        let bytes = cache::decode_component(cache, self.cache_compatibility())?;
        self.compile_component(bytes)
    }

    /// Instantiates a compiled module using the provided linker and store.
    ///
    /// # Errors
    ///
    /// Returns a linking, resource, initializer, or start-function error.
    pub fn instantiate(
        &self,
        module: &Module,
        linker: &Linker,
        store: &mut Store,
    ) -> Result<Instance> {
        self.observe(
            ObservedOperation::Instantiate,
            ObservedArtifact::Core,
            || {
                Instance::instantiate_prepared(module.prepared.clone(), linker, store)
                    .map_err(|error| Error::instantiate(&error))
            },
        )
    }

    /// Resolves a Core module's imports once without allocating guest state or executing start.
    /// The returned plan retains compiled code and bound imports, independently of later Linker
    /// changes. Call `InstancePre::instantiate` with a Store for each fresh instance.
    /// Imported mutable resources are shared; they are not cloned into isolated snapshots.
    ///
    /// # Errors
    /// Returns an instantiation error for missing or incompatible imports.
    pub fn preinstantiate(&self, module: &Module, linker: &Linker) -> Result<InstancePre> {
        InstancePre::new(module.prepared.clone(), linker)
            .map_err(|error| Error::instantiate(&error))
    }

    /// Instantiates a validated WebAssembly component and wires its Core instances.
    ///
    /// # Errors
    ///
    /// Returns a component linking, Canonical ABI, resource, or Core instantiation error.
    pub fn instantiate_component(
        &self,
        component: &Component,
        linker: &ComponentLinker,
        store: &mut Store,
    ) -> core::result::Result<ComponentInstance, ComponentExecutionError> {
        self.observe(
            ObservedOperation::Instantiate,
            ObservedArtifact::Component,
            || ComponentInstance::instantiate(self, component, linker, store),
        )
    }

    fn observe<T, E>(
        &self,
        operation: ObservedOperation,
        artifact: ObservedArtifact,
        run: impl FnOnce() -> core::result::Result<T, E>,
    ) -> core::result::Result<T, E> {
        match self.config().observer() {
            Some(observer) => observer.observe(operation, artifact, run),
            None => run(),
        }
    }

    /// Verifies that a component's public interface implements one resolved WIT world.
    ///
    /// # Errors
    ///
    /// Returns a structured link error for a missing world item, external-kind mismatch,
    /// ambiguous annotation fallback, extra undeclared import, or incompatible
    /// bare-function signature. Exact external names take precedence over
    /// unique `implements` matches; external-id never selects a world item.
    pub fn bind_component_world(
        &self,
        component: &Component,
        document: &WitDocument,
        world: &str,
    ) -> core::result::Result<ComponentWorldBinding, ComponentExecutionError> {
        component_runtime::bind_component_world(component, document, world)
    }
}

/// A decoded and type-validated, shareable WebAssembly component.
#[derive(Clone, Debug)]
pub struct Component {
    bytes: Arc<[u8]>,
    decoded: wasmd_component_types::Component,
    metadata: ValidatedComponentMetadata,
    nested: Vec<Component>,
    core_modules: Vec<Module>,
    backend: BackendMetadata,
    enabled_features: WasmFeatures,
    metering_version: u32,
}

impl Component {
    /// Decodes a component with an engine's configured resource limits.
    ///
    /// # Errors
    ///
    /// Returns a structured component decoding or type-validation error.
    pub fn new(engine: &Engine, bytes: impl AsRef<[u8]>) -> Result<Self> {
        let bytes: Arc<[u8]> = Arc::from(bytes.as_ref());
        let decoded = wasmd_component_binary::decode_component_with_config(
            &bytes,
            engine.config().component_decoder_config(),
        )
        .map_err(|error| Error::component_decode(&error))?;
        let metadata = wasmd_component_validation::validate_component(
            &bytes,
            &decoded,
            engine.config().component_validation_config(),
        )
        .map_err(|error| Error::component_validation(&error))?;
        Self::from_validated_parts(engine, bytes, decoded, metadata)
    }

    fn from_validated_parts(
        engine: &Engine,
        bytes: Arc<[u8]>,
        decoded: wasmd_component_types::Component,
        metadata: ValidatedComponentMetadata,
    ) -> Result<Self> {
        let mut nested = Vec::new();
        let mut core_modules = Vec::new();
        for section in &decoded.sections {
            if section.id == ComponentSectionId::CoreModule {
                let end = section
                    .payload_offset
                    .checked_add(section.size)
                    .ok_or_else(|| {
                        Error::component_validation_message("Core module range overflow")
                    })?;
                let core_bytes = bytes.get(section.payload_offset..end).ok_or_else(|| {
                    Error::component_validation_message("Core module range outside component")
                })?;
                core_modules.push(Module::new(engine, core_bytes)?);
                continue;
            }
            if section.id != wasmd_component_types::ComponentSectionId::Component {
                continue;
            }
            let end = section
                .payload_offset
                .checked_add(section.size)
                .ok_or_else(|| {
                    Error::component_validation_message("nested component range overflow")
                })?;
            let nested_bytes = bytes.get(section.payload_offset..end).ok_or_else(|| {
                Error::component_validation_message("nested component range is outside its parent")
            })?;
            let nested_bytes: Arc<[u8]> = Arc::from(nested_bytes);
            let nested_decoded = wasmd_component_binary::decode_component_with_config(
                &nested_bytes,
                engine.config().component_decoder_config(),
            )
            .map_err(|error| Error::component_decode(&error))?;
            let nested_metadata = wasmd_component_validation::extract_component_metadata(
                &nested_bytes,
                &nested_decoded,
                engine.config().component_validation_config(),
            )
            .map_err(|error| Error::component_validation(&error))?;
            nested.push(Self::from_validated_parts(
                engine,
                nested_bytes,
                nested_decoded,
                nested_metadata,
            )?);
        }
        let component = Self {
            bytes,
            decoded,
            metadata,
            nested,
            core_modules,
            backend: engine.backend_metadata(),
            enabled_features: engine.config().wasm_features(),
            metering_version: engine.metering_version(),
        };
        component.enforce_aggregate_limits(engine.config().component_validation_config())?;
        Ok(component)
    }

    fn enforce_aggregate_limits(&self, config: ComponentValidationConfig) -> Result<()> {
        let definitions = self.aggregate_definitions();
        let imports = self.aggregate_imports();
        let exports = self.aggregate_exports();
        if definitions > config.max_definitions {
            return Err(Error::component_validation_message(format!(
                "aggregate nested component definition count {definitions} exceeds limit {}",
                config.max_definitions
            )));
        }
        if imports > config.max_imports {
            return Err(Error::component_validation_message(format!(
                "aggregate nested component import count {imports} exceeds limit {}",
                config.max_imports
            )));
        }
        if exports > config.max_exports {
            return Err(Error::component_validation_message(format!(
                "aggregate nested component export count {exports} exceeds limit {}",
                config.max_exports
            )));
        }
        Ok(())
    }

    fn aggregate_definitions(&self) -> usize {
        let counts = self.metadata.counts;
        counts
            .core_modules
            .saturating_add(counts.core_instances)
            .saturating_add(counts.core_types)
            .saturating_add(counts.components)
            .saturating_add(counts.instances)
            .saturating_add(counts.aliases)
            .saturating_add(counts.types)
            .saturating_add(counts.canonical_functions)
            .saturating_add(counts.imports)
            .saturating_add(counts.exports)
            .saturating_add(usize::from(self.metadata.start.is_some()))
            .saturating_add(
                self.nested
                    .iter()
                    .map(Self::aggregate_definitions)
                    .fold(0usize, usize::saturating_add),
            )
    }

    fn aggregate_imports(&self) -> usize {
        self.metadata.imports.len().saturating_add(
            self.nested
                .iter()
                .map(Self::aggregate_imports)
                .fold(0usize, usize::saturating_add),
        )
    }

    fn aggregate_exports(&self) -> usize {
        self.metadata.exports.len().saturating_add(
            self.nested
                .iter()
                .map(Self::aggregate_exports)
                .fold(0usize, usize::saturating_add),
        )
    }

    /// Returns the original binary representation.
    #[must_use]
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// Returns the structurally decoded specification-level component.
    #[must_use]
    pub const fn decoded(&self) -> &wasmd_component_types::Component {
        &self.decoded
    }

    /// Returns validated top-level type and public-interface metadata.
    #[must_use]
    pub const fn metadata(&self) -> &ValidatedComponentMetadata {
        &self.metadata
    }

    /// Returns coverage of all embedded Core definitions, including nested components.
    /// Imported modules and dynamic instantiation counts are not included.
    #[must_use]
    pub fn backend_coverage(&self) -> BackendCoverage {
        self.core_modules
            .iter()
            .map(Module::backend_coverage)
            .chain(self.nested.iter().map(Self::backend_coverage))
            .fold(BackendCoverage::new(0, 0), BackendCoverage::combine)
    }

    /// Returns the backend selected while preparing this component's Core modules.
    #[must_use]
    pub const fn backend_metadata(&self) -> BackendMetadata {
        self.backend
    }

    /// Returns the component's fully decoded and validated imports.
    #[must_use]
    pub fn imports(&self) -> &[ComponentImport] {
        &self.metadata.imports
    }

    /// Returns the component's fully decoded and validated exports.
    #[must_use]
    pub fn exports(&self) -> &[ComponentExport] {
        &self.metadata.exports
    }

    /// Creates a portable, checksummed cache containing the validated component bytes.
    ///
    /// The component cache has an artifact-specific magic and is bound to the runtime,
    /// Core feature profile, backend identity/version, target and metering version.
    #[must_use]
    pub fn serialize(&self) -> Vec<u8> {
        cache::encode_component(
            &self.bytes,
            cache::Compatibility::new(self.enabled_features, self.backend, self.metering_version),
        )
    }
}

/// A decoded and validated, shareable Core module.
#[derive(Clone, Debug)]
pub struct Module {
    execution_locations: CollectedLocations,
    bytes: Arc<[u8]>,
    prepared: PreparedModule,
    backend: BackendMetadata,
    enabled_features: WasmFeatures,
    required_features: WasmFeatures,
    metering_version: u32,
    coverage: BackendCoverage,
}

type CollectedLocations =
    Option<std::result::Result<Arc<ExecutionLocations>, ExecutionLocationError>>;

fn decode_core(engine: &Engine, bytes: &[u8]) -> Result<(wasmd_types::Module, CollectedLocations)> {
    let config = engine.config().decoder_config();
    if let Some(locations) = engine.config().execution_location_config() {
        let (module, map) = wasmd_binary::decode_module_with_locations(bytes, config, locations)
            .map_err(|error| Error::decode(&error))?;
        Ok((module, Some(map.map(Arc::new))))
    } else {
        let module =
            decode_module_with_config(bytes, config).map_err(|error| Error::decode(&error))?;
        Ok((module, None))
    }
}

impl Module {
    /// Returns the complete optional byte map, or the independent budget diagnostic.
    /// Maps are rebuilt from original bytes on cache load using the receiving Engine's policy.
    #[must_use]
    pub fn execution_locations(
        &self,
    ) -> Option<std::result::Result<&ExecutionLocations, ExecutionLocationError>> {
        self.execution_locations
            .as_ref()
            .map(|result| result.as_deref().map_err(|error| *error))
    }

    /// Tests whether a coordinate belongs to this compiled module's portable code.
    /// Works for function-only locations and even when byte mapping is disabled.
    /// Clones share identity; independently compiled or deserialized modules do not.
    #[must_use]
    pub fn contains_location(&self, location: &CoreLocation) -> bool {
        location.is_from(&self.prepared)
    }

    /// Resolves a live portable instruction coordinate belonging to this compiled module.
    /// Returns `None` for other module identities, disabled/over-budget maps, function-only
    /// locations, or absent instruction indices. Never treats a native PC as a Wasm offset.
    #[must_use]
    pub fn instruction_offset(&self, location: &CoreLocation) -> Option<usize> {
        if !self.contains_location(location) {
            return None;
        }
        self.execution_locations()?.ok()?.instruction_offset(
            u32::try_from(location.function_index()).ok()?,
            location.instruction_index()?,
        )
    }

    /// Compiles a signed, relocation-free native artifact bound to this module and policy.
    /// Signing is explicit and keys are never persisted by the runtime.
    ///
    /// # Errors
    /// Rejects interpreter modules, compilation failures, and oversized native artifacts.
    #[cfg(feature = "cranelift")]
    pub fn serialize_native(&self, key: &cranelift::CacheSigningKey) -> Result<Vec<u8>> {
        if self.execution_backend() != ExecutionBackend::Cranelift {
            return Err(Error::cache("native cache requires Cranelift backend"));
        }
        wasmd_cranelift::compile_signed_module(
            self.core(),
            self.bytes(),
            self.enabled_features.bits(),
            self.metering_version,
            key,
        )
        .map_err(|error| Error::cache(error.to_string()))
    }
    /// Decodes and validates a binary module with an engine's limits.
    ///
    /// # Errors
    ///
    /// Returns a structured decode or validation error.
    pub fn new(engine: &Engine, bytes: impl AsRef<[u8]>) -> Result<Self> {
        let bytes: Arc<[u8]> = Arc::from(bytes.as_ref());
        let (decoded, execution_locations) = decode_core(engine, &bytes)?;
        let validated =
            ValidatedModule::new_with_features(decoded, engine.config().wasm_features())
                .map_err(|error| Error::validation(&error))?;
        let required_features = validated.required_features();
        let prepared = PreparedModule::new(validated)
            .map_err(|error| Error::validation_message(error.to_string()))?;
        #[cfg(feature = "cranelift")]
        let (prepared, coverage) = prepare_backend(engine, prepared)?;
        #[cfg(not(feature = "cranelift"))]
        let coverage = BackendCoverage::new(prepared.module().functions.len(), 0)
            .with_runtime_atomics(prepared.runtime_atomic_sites());
        Ok(Self {
            bytes,
            execution_locations,
            prepared,
            backend: engine.backend_metadata(),
            enabled_features: engine.config().wasm_features(),
            required_features,
            metering_version: engine.metering_version(),
            coverage,
        })
    }

    /// Returns the original binary representation.
    #[must_use]
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// Returns the validated specification-level syntax tree for inspection.
    #[must_use]
    pub fn core(&self) -> &wasmd_types::Module {
        self.prepared.module()
    }

    /// Returns the backend for which this module was compiled.
    #[must_use]
    pub const fn execution_backend(&self) -> ExecutionBackend {
        self.backend.backend()
    }

    /// Returns the module's backend capability and compatibility metadata.
    #[must_use]
    pub const fn backend_metadata(&self) -> BackendMetadata {
        self.backend
    }

    /// Returns the engine feature profile enabled while compiling this module.
    #[must_use]
    pub const fn wasm_features(&self) -> WasmFeatures {
        self.enabled_features
    }

    /// Returns the engine feature profile enabled while compiling this module.
    #[must_use]
    pub const fn enabled_features(&self) -> WasmFeatures {
        self.enabled_features
    }

    /// Returns the minimal represented Core proposal set used by this module.
    #[must_use]
    pub const fn required_features(&self) -> WasmFeatures {
        self.required_features
    }

    /// Returns the execution-metering compatibility version for this module.
    #[must_use]
    pub const fn metering_version(&self) -> u32 {
        self.metering_version
    }

    /// Returns exact per-function native-code and interpreter-fallback coverage.
    #[must_use]
    pub const fn backend_coverage(&self) -> BackendCoverage {
        self.coverage
    }

    /// Creates a portable, checksummed cache containing validated Wasm bytes.
    ///
    /// The cache is bound to the runtime version, exact feature profile, backend
    /// identity/version, and metering version. It is an optimization artifact,
    /// not a distributable replacement for the original Wasm module.
    #[must_use]
    pub fn serialize(&self) -> Vec<u8> {
        cache::encode(
            &self.bytes,
            cache::Compatibility::new(self.enabled_features, self.backend, self.metering_version),
        )
    }
}

#[cfg(feature = "cranelift")]
fn prepare_backend(
    engine: &Engine,
    prepared: PreparedModule,
) -> Result<(PreparedModule, BackendCoverage)> {
    let total_functions = prepared.module().functions.len();
    if engine.execution_backend() != ExecutionBackend::Cranelift {
        let coverage = BackendCoverage::new(total_functions, 0)
            .with_runtime_atomics(prepared.runtime_atomic_sites());
        return Ok((prepared, coverage));
    }
    let compiled = wasmd_cranelift::compile_wasm_module(prepared.module())
        .map_err(|error| Error::backend(error.to_string()))?;
    install_native_backend(engine, prepared, compiled)
}

#[cfg(feature = "cranelift")]
fn install_native_backend(
    engine: &Engine,
    prepared: PreparedModule,
    compiled: wasmd_cranelift::WasmJitModule,
) -> Result<(PreparedModule, BackendCoverage)> {
    let total_functions = prepared.module().functions.len();
    let native_count = compiled.coverage().native_functions();
    let native_functions: Vec<_> = compiled
        .into_functions()
        .into_iter()
        .map(|function| function.map(native_adapter))
        .collect();
    let instructions = engine
        .0
        .native_instructions
        .get_or_init(compile_native_instructions)
        .clone()?;
    let prepared = prepared.with_native_instructions(instructions);
    let counts = prepared.native_instruction_counts();
    let hybrid = counts
        .iter()
        .zip(&native_functions)
        .filter(|(count, native)| **count > 0 && native.is_none())
        .count();
    let sites = counts.iter().sum();
    let atomic_sites = prepared.runtime_atomic_sites();
    let prepared = prepared
        .with_native_functions(native_functions)
        .map_err(|error| Error::backend(error.to_string()))?;
    Ok((
        prepared,
        BackendCoverage::new(total_functions, native_count)
            .with_hybrid(hybrid, sites)
            .with_runtime_atomics(atomic_sites),
    ))
}

#[cfg(feature = "cranelift")]
fn compile_native_instructions() -> Result<wasmd_runtime::NativeInstructions> {
    use wasmd_cranelift::{
        NativeFunction, NativeOp, WasmIntegerType, WasmJitFunction, compile_jit,
    };
    let mut entries = Vec::new();
    for (base, integer_type) in [(0x6a, WasmIntegerType::I32), (0x7c, WasmIntegerType::I64)] {
        for (offset, operation) in [
            (0, NativeOp::Add),
            (1, NativeOp::Subtract),
            (2, NativeOp::Multiply),
        ] {
            let opcode = base + offset;
            let function = compile_jit(&NativeFunction {
                name: format!("wasmd_instruction_{opcode}"),
                parameters: 2,
                operations: vec![NativeOp::Parameter(0), NativeOp::Parameter(1), operation],
            })
            .map_err(|error| Error::backend(error.to_string()))?;
            entries.push((
                opcode,
                native_adapter(WasmJitFunction {
                    defined_index: 0,
                    integer_type,
                    function: Arc::new(function),
                }),
            ));
        }
    }
    wasmd_runtime::NativeInstructions::new(entries)
        .map_err(|error| Error::backend(error.to_string()))
}

#[cfg(feature = "cranelift")]
fn native_adapter(function: wasmd_cranelift::WasmJitFunction) -> wasmd_runtime::NativeFunction {
    if function.function.is_metered() {
        wasmd_runtime::NativeFunction::new_metered(move |store, arguments| {
            native_call(&function, arguments, Some(store))
        })
    } else {
        wasmd_runtime::NativeFunction::new(move |arguments| native_call(&function, arguments, None))
    }
}

#[cfg(feature = "cranelift")]
fn native_call(
    function: &wasmd_cranelift::WasmJitFunction,
    arguments: &[Value],
    store: Option<&mut Store>,
) -> core::result::Result<Vec<Value>, Trap> {
    use wasmd_cranelift::WasmIntegerType;
    let native_arguments = arguments
        .iter()
        .map(|value| match (function.integer_type, value) {
            (WasmIntegerType::I32, Value::I32(bits)) => Ok(i64::from(*bits)),
            (WasmIntegerType::I64, Value::I64(bits)) => Ok(i64::from_ne_bytes(bits.to_ne_bytes())),
            _ => Err(Trap::Host("native argument type mismatch".into())),
        })
        .collect::<core::result::Result<Vec<_>, _>>()?;
    let result = if let Some(store) = store {
        let mut trap = None;
        let value = function
            .function
            .call_metered(&native_arguments, &mut || match store.native_checkpoint() {
                Ok(()) => true,
                Err(error) => {
                    trap = Some(error);
                    false
                }
            })
            .map_err(|error| Trap::Host(format!("native execution failed: {error}")))?;
        if let Some(trap) = trap {
            return Err(trap);
        }
        value.ok_or_else(|| Trap::Host("native checkpoint stopped without trap".into()))?
    } else {
        function
            .function
            .call(&native_arguments)
            .map_err(|error| Trap::Host(format!("native execution failed: {error}")))?
    };
    let value = match function.integer_type {
        WasmIntegerType::I32 => {
            let bytes = result.to_le_bytes();
            Value::I32(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
        }
        WasmIntegerType::I64 => Value::I64(u64::from_ne_bytes(result.to_ne_bytes())),
    };
    Ok(vec![value])
}

#[cfg(test)]
mod tests {
    use super::{
        Config, Engine, ErrorKind, ExecutionBackend, Linker, METERING_VERSION, Module, Trap, Value,
        WasmFeature, WasmFeatures,
    };

    fn assert_send_sync<T: Send + Sync>() {}

    #[test]
    fn config_reports_the_locked_core_three_feature_profile() {
        let config = Config::new();
        assert_eq!(config.wasm_features().iter().count(), 14);
        assert_eq!(config.wasm_features().bits(), 0x3fff);
        assert!(!config.wasm_features().contains(WasmFeature::SharedMemory));
        assert!(config.wasm_features().contains(WasmFeature::Gc));
        assert!(config.wasm_features().contains(WasmFeature::RelaxedSimd));
    }

    #[test]
    fn engine_applies_the_selected_feature_profile_to_compilation() {
        let features = WasmFeatures::CORE_3.without(WasmFeature::Simd);
        let engine = Engine::new(&Config::new().with_wasm_features(features));
        assert_eq!(engine.config().decoder_config().features, features);
        let error = engine
            .compile_text("(module (func (param v128)))")
            .unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Validation);
        assert!(error.message().contains("feature simd is disabled"));
    }

    #[test]
    fn interpreter_backend_metadata_flows_from_config_to_module() {
        let config = Config::new().with_execution_backend(ExecutionBackend::Interpreter);
        assert_eq!(config.execution_backend(), ExecutionBackend::Interpreter);
        let engine = Engine::new(&config);
        let metadata = engine.backend_metadata();
        assert_eq!(engine.execution_backend(), ExecutionBackend::Interpreter);
        assert_eq!(metadata.backend(), ExecutionBackend::Interpreter);
        assert_eq!(metadata.version(), 2);
        assert!(metadata.is_portable());
        assert!(!metadata.produces_native_code());

        let module = engine.compile_text("(module)").unwrap();
        assert_eq!(module.execution_backend(), ExecutionBackend::Interpreter);
        assert_eq!(module.backend_metadata(), metadata);
        assert_eq!(module.backend_coverage().native_functions(), 0);
        assert_eq!(module.wasm_features(), WasmFeatures::CORE_3);
        assert_eq!(module.metering_version(), METERING_VERSION);
        let restored = engine.deserialize(&module.serialize()).unwrap();
        assert_eq!(restored.backend_metadata(), metadata);
    }

    #[cfg(feature = "cranelift")]
    #[test]
    fn cranelift_executes_eligible_functions_and_reports_fallback() {
        let engine =
            Engine::new(&Config::new().with_execution_backend(ExecutionBackend::Cranelift));
        let module = engine
            .compile_text(
                r#"(module
                    (func (export "native") (param i32 i32) (result i32)
                        local.get 0 local.get 1 i32.mul i32.const 7 i32.add)
                    (func (export "wide") (param i64) (result i64)
                        local.get 0 i64.const -1 i64.mul)
                    (func (export "fallback") (result i32)
                        i32.const 1 drop i32.const 9))"#,
            )
            .unwrap();
        assert_eq!(module.execution_backend(), ExecutionBackend::Cranelift);
        assert_eq!(module.backend_coverage().total_functions(), 3);
        assert_eq!(module.backend_coverage().native_functions(), 2);
        assert_eq!(module.backend_coverage().interpreted_functions(), 1);

        let mut store = engine.new_store();
        let instance = engine
            .instantiate(&module, &Linker::new(), &mut store)
            .unwrap();
        assert_eq!(
            instance.invoke(&mut store, "native", &[Value::I32(u32::MAX), Value::I32(2)]),
            Ok(vec![Value::I32(5)])
        );
        assert_eq!(
            instance.invoke(&mut store, "wide", &[Value::I64(7)]),
            Ok(vec![Value::I64(u64::from_ne_bytes((-7_i64).to_ne_bytes()))])
        );
        assert_eq!(
            instance.invoke(&mut store, "fallback", &[]),
            Ok(vec![Value::I32(9)])
        );
    }

    #[cfg(feature = "cranelift")]
    #[test]
    fn cranelift_preserves_fuel_and_cooperative_execution_contracts() {
        use std::num::NonZeroU64;

        let engine =
            Engine::new(&Config::new().with_execution_backend(ExecutionBackend::Cranelift));
        let module = engine
            .compile_text(
                "(module (func (export \"add\") (param i32 i32) (result i32) local.get 0 local.get 1 i32.add))",
            )
            .unwrap();

        let mut exhausted = engine.new_store();
        exhausted.set_fuel(3);
        let exhausted_instance = engine
            .instantiate(&module, &Linker::new(), &mut exhausted)
            .unwrap();
        assert_eq!(
            exhausted_instance.invoke(&mut exhausted, "add", &[Value::I32(20), Value::I32(22)]),
            Err(Trap::OutOfFuel)
        );
        assert_eq!(exhausted.fuel(), Some(0));

        let mut exact = engine.new_store();
        exact.set_fuel(4);
        let exact_instance = engine
            .instantiate(&module, &Linker::new(), &mut exact)
            .unwrap();
        assert_eq!(
            exact_instance.invoke(&mut exact, "add", &[Value::I32(20), Value::I32(22)]),
            Ok(vec![Value::I32(42)])
        );
        assert_eq!(exact.fuel(), Some(0));

        let mut cooperative = engine.new_store();
        cooperative.set_cooperative_yield_interval(NonZeroU64::new(1));
        let cooperative_instance = engine
            .instantiate(&module, &Linker::new(), &mut cooperative)
            .unwrap();
        assert_eq!(
            cooperative_instance.invoke(&mut cooperative, "add", &[Value::I32(20), Value::I32(22)]),
            Ok(vec![Value::I32(42)])
        );
        assert!(cooperative.cooperative_yield_count() >= 4);
    }

    #[cfg(feature = "cranelift")]
    #[test]
    fn cranelift_prepares_component_core_modules() {
        let engine =
            Engine::new(&Config::new().with_execution_backend(ExecutionBackend::Cranelift));
        let component = engine
            .compile_component(
                wasmd_text::encode("(component (core module (func (result i32) i32.const 42)))")
                    .unwrap(),
            )
            .unwrap();
        assert_eq!(component.backend_coverage().native_functions(), 1);
        assert_eq!(component.backend_metadata(), engine.backend_metadata());
    }

    #[test]
    fn component_api_validates_types_and_applies_embedded_core_policy() {
        let bytes = wasmd_text::encode(
            "(component (core module (func (param i32) (result i32) local.get 0 i32.extend8_s)) (component))",
        )
        .unwrap();
        let engine = Engine::default();
        let component = engine.compile_component(&bytes).unwrap();
        assert_eq!(component.bytes(), bytes);
        assert_eq!(
            component
                .decoded()
                .section_count(super::ComponentSectionId::CoreModule),
            1
        );
        assert_eq!(component.decoded().nested_component_count(), 1);

        let interface = wasmd_text::encode(
            r#"(component
                (type $f (func (param "value" string) (result u32)))
                (import "run" (func $run (type $f)))
                (export "run" (func $run)))"#,
        )
        .unwrap();
        let component = engine.compile_component(interface).unwrap();
        assert_eq!(component.imports()[0].name.name, "run");
        assert_eq!(
            component.exports()[0].kind,
            super::ComponentExternalKind::Func
        );
        assert_eq!(component.metadata().counts.types, 1);

        let invalid = wasmd_text::encode(r#"(component (import "f" (func (type 1))))"#).unwrap();
        let error = engine.compile_component(invalid).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::ComponentValidation);

        let restricted = Config::new()
            .with_wasm_features(WasmFeatures::CORE_3.without(WasmFeature::SignExtension));
        let error = Engine::new(&restricted)
            .compile_component(bytes)
            .unwrap_err();
        assert_eq!(error.kind(), ErrorKind::ComponentDecode);
    }

    #[test]
    fn component_cache_round_trips_and_is_artifact_typed() {
        assert_send_sync::<super::Component>();
        let engine = Engine::default();
        let component = engine
            .compile_component(wasmd_text::encode("(component)").unwrap())
            .unwrap();
        let cache = component.serialize();
        let restored = engine.deserialize_component(&cache).unwrap();
        assert_eq!(restored.bytes(), component.bytes());
        assert_eq!(
            engine.deserialize(&cache).unwrap_err().message(),
            "invalid cache magic"
        );

        let module_cache = engine.compile_text("(module)").unwrap().serialize();
        assert_eq!(
            engine
                .deserialize_component(&module_cache)
                .unwrap_err()
                .message(),
            "invalid cache magic"
        );

        let mut tampered = cache;
        tampered[14] ^= 1;
        assert_eq!(
            engine.deserialize_component(&tampered).unwrap_err().kind(),
            ErrorKind::Cache
        );
    }

    #[test]
    fn nested_components_cannot_bypass_aggregate_metadata_limits() {
        let config =
            Config::new().with_component_validation_config(super::ComponentValidationConfig {
                max_definitions: 1,
                ..super::ComponentValidationConfig::default()
            });
        let bytes = wasmd_text::encode("(component (component (type (func))))").unwrap();
        let error = Engine::new(&config).compile_component(bytes).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::ComponentValidation);
        assert!(error.message().contains("aggregate nested component"));
    }

    #[test]
    fn engine_resolves_wit_packages_worlds_and_type_arena() {
        let document = Engine::default()
            .parse_wit(
                "service.wit",
                r"package acme:service@1.0.0;
                    interface api {
                        record request { body: list<u8> }
                        handle: func(request: request) -> result<string, string>;
                    }
                    world base { import api; }
                    world service { include base; export run: func(); }",
            )
            .unwrap();
        assert_eq!(document.root_package, "acme:service@1.0.0");
        assert_eq!(
            document.root().unwrap().interfaces[0].functions[0].name,
            "handle"
        );
        assert_eq!(document.root().unwrap().worlds[1].imports.len(), 1);
        assert!(
            document
                .types
                .iter()
                .any(|ty| matches!(ty.kind, super::WitTypeDefinitionKind::Record(_)))
        );
        let function = &document.root().unwrap().interfaces[0].functions[0];
        let plan = Engine::default()
            .canonical_abi(&document)
            .function_plan(function, super::CanonicalCallDirection::Lift)
            .unwrap();
        assert_eq!(
            plan.params,
            [super::CanonicalCoreType::I32, super::CanonicalCoreType::I32]
        );
        assert_eq!(plan.results, [super::CanonicalCoreType::I32]);
        assert!(plan.indirect_result);
        assert!(plan.requires_memory);
        assert!(plan.requires_realloc);
        assert!(plan.post_return_recommended);

        let error = Engine::default()
            .parse_wit("invalid.wit", "package invalid")
            .unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Wit);
    }

    #[test]
    fn cache_profile_must_match_the_loading_engine() {
        let restricted = WasmFeatures::CORE_3.without(WasmFeature::Simd);
        let restricted_engine = Engine::new(&Config::new().with_wasm_features(restricted));
        let module = restricted_engine.compile_text("(module)").unwrap();
        assert_eq!(module.wasm_features(), restricted);
        let cache = module.serialize();
        assert!(restricted_engine.deserialize(&cache).is_ok());

        let error = Engine::default().deserialize(&cache).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Cache);
        assert_eq!(error.message(), "feature profile mismatch");
    }

    #[test]
    fn stable_api_compiles_runs_and_round_trips_cache() {
        assert_send_sync::<Engine>();
        assert_send_sync::<Module>();
        let engine = Engine::new(&Config::new());
        let module = engine
            .compile_text("(module (func (export \"answer\") (result i32) i32.const 42))")
            .unwrap();
        let cached = module.serialize();
        let module = engine.deserialize(&cached).unwrap();
        let mut store = engine.new_store();
        let instance = engine
            .instantiate(&module, &Linker::new(), &mut store)
            .unwrap();
        assert_eq!(
            instance.invoke(&mut store, "answer", &[]),
            Ok(vec![Value::I32(42)])
        );
    }

    #[test]
    fn cache_rejects_tampering() {
        let engine = Engine::default();
        let module = engine.compile_text("(module)").unwrap();
        let mut cache = module.serialize();
        cache[10] ^= 1;
        assert!(engine.deserialize(&cache).is_err());
    }

    #[test]
    fn cancellation_is_shared_and_resettable() {
        let engine = Engine::default();
        let module = engine
            .compile_text("(module (func (export \"work\") (loop br 0)))")
            .unwrap();
        let mut store = engine.new_store();
        let cancellation = store.cancellation_handle();
        cancellation.cancel();
        let instance = engine
            .instantiate(&module, &Linker::new(), &mut store)
            .unwrap();
        assert_eq!(
            instance.invoke(&mut store, "work", &[]),
            Err(Trap::Cancelled)
        );
        store.reset_cancellation();
        store.set_fuel(1);
        assert_eq!(
            instance.invoke(&mut store, "work", &[]),
            Err(Trap::OutOfFuel)
        );
    }

    #[test]
    fn engine_epoch_interrupts_at_store_deadline() {
        let engine = Engine::default();
        let module = engine
            .compile_text("(module (func (export \"work\") (loop br 0)))")
            .unwrap();
        let mut store = engine.new_store();
        store.set_epoch_deadline(1);
        let instance = engine
            .instantiate(&module, &Linker::new(), &mut store)
            .unwrap();
        assert_eq!(engine.increment_epoch(), 1);
        assert_eq!(
            instance.invoke(&mut store, "work", &[]),
            Err(Trap::EpochDeadlineReached)
        );
        store.clear_epoch_deadline();
        store.set_fuel(1);
        assert_eq!(
            instance.invoke(&mut store, "work", &[]),
            Err(Trap::OutOfFuel)
        );
    }
}
