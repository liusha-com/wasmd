use crate::bytecode::CompiledFunction;
use crate::interpreter::invoke_function;
use crate::pool::Reservation;
use crate::value::GcType;
use crate::{InstantiationError, Store, Trap, Value};
use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, OnceLock, Weak};
use wasmd_types::{
    AbstractHeapType, CompositeType, DataMode, ElementMode, ExportDescription, FieldType, Function,
    FunctionType, GlobalType, HeapType, ImportDescription, IndexType, Instruction, Limits,
    MemoryType, Module, Mutability, ReferenceType, StorageType, SubType, TableType, TypeIndex,
    ValueType, canonical_type_ids,
};
use wasmd_validation::ValidatedModule;

const WASM_PAGE_SIZE: usize = 65_536;

pub(crate) mod atomics;
mod snapshot;
pub use snapshot::{InstanceSnapshot, SnapshotConfig, SnapshotError};

fn standalone_function_type_id(function_type: &FunctionType) -> String {
    canonical_type_ids(
        &[SubType::final_composite(CompositeType::Function(
            function_type.clone(),
        ))],
        &[],
    )
    .pop()
    .expect("one function type has one canonical identity")
}

fn canonical_supertypes(types: &[SubType], ids: &[String], actual: TypeIndex) -> Vec<String> {
    let mut result = Vec::new();
    let mut work = vec![actual];
    let mut seen = std::collections::HashSet::new();
    while let Some(index) = work.pop() {
        if !seen.insert(index.as_u32()) {
            continue;
        }
        if index != actual {
            if let Some(id) = ids.get(usize_index(index.as_u32())) {
                result.push(id.clone());
            }
        }
        if let Some(subtype) = types.get(usize_index(index.as_u32())) {
            work.extend(subtype.supertypes.iter().copied());
        }
    }
    result
}

pub(crate) fn concrete_id(expected: ValueType, ids: &[String]) -> Option<&str> {
    let ValueType::Reference(reference) = expected else {
        return None;
    };
    let HeapType::Concrete(index) = reference.heap_type() else {
        return None;
    };
    ids.get(usize_index(index.as_u32())).map(String::as_str)
}

fn concrete_reference_metadata(
    value_type: ValueType,
    types: &[SubType],
    ids: &[String],
) -> Option<(String, Vec<String>, AbstractHeapType)> {
    let ValueType::Reference(reference) = value_type else {
        return None;
    };
    let HeapType::Concrete(index) = reference.heap_type() else {
        return None;
    };
    let subtype = types.get(usize_index(index.as_u32()))?;
    let base = match subtype.composite_type {
        CompositeType::Function(_) => AbstractHeapType::Func,
        CompositeType::Struct(_) => AbstractHeapType::Struct,
        CompositeType::Array(_) => AbstractHeapType::Array,
    };
    Some((
        ids.get(usize_index(index.as_u32()))?.clone(),
        canonical_supertypes(types, ids, index),
        base,
    ))
}

fn runtime_value_type_matches(
    actual: ValueType,
    actual_concrete: Option<&(String, Vec<String>, AbstractHeapType)>,
    expected: ValueType,
    expected_id: Option<&str>,
    covariant: bool,
) -> bool {
    let (ValueType::Reference(actual_ref), ValueType::Reference(expected_ref)) = (actual, expected)
    else {
        return actual == expected;
    };
    if actual_ref.is_nullable() && !expected_ref.is_nullable() {
        return false;
    }
    if !covariant && actual_ref.is_nullable() != expected_ref.is_nullable() {
        return false;
    }
    match (actual_ref.heap_type(), expected_ref.heap_type()) {
        (HeapType::Concrete(_), HeapType::Concrete(_)) => {
            let Some((actual_id, super_ids, _)) = actual_concrete else {
                return false;
            };
            expected_id.is_some_and(|expected| {
                actual_id == expected || (covariant && super_ids.iter().any(|id| id == expected))
            })
        }
        (HeapType::Concrete(_), HeapType::Abstract(expected)) => {
            let Some((_, _, actual)) = actual_concrete else {
                return false;
            };
            covariant
                && (actual == &expected
                    || match actual {
                        AbstractHeapType::Struct | AbstractHeapType::Array => {
                            matches!(expected, AbstractHeapType::Eq | AbstractHeapType::Any)
                        }
                        _ => false,
                    })
        }
        (HeapType::Abstract(actual), HeapType::Abstract(expected)) => {
            actual == expected
                || (covariant
                    && match actual {
                        AbstractHeapType::None => matches!(
                            expected,
                            AbstractHeapType::I31
                                | AbstractHeapType::Struct
                                | AbstractHeapType::Array
                                | AbstractHeapType::Eq
                                | AbstractHeapType::Any
                        ),
                        AbstractHeapType::NoFunc => expected == AbstractHeapType::Func,
                        AbstractHeapType::NoExn => expected == AbstractHeapType::Exn,
                        AbstractHeapType::NoExtern => expected == AbstractHeapType::Extern,
                        AbstractHeapType::I31
                        | AbstractHeapType::Struct
                        | AbstractHeapType::Array => {
                            matches!(expected, AbstractHeapType::Eq | AbstractHeapType::Any)
                        }
                        AbstractHeapType::Eq => expected == AbstractHeapType::Any,
                        _ => false,
                    })
        }
        _ => false,
    }
}

type HostCallback = dyn Fn(&[Value]) -> Result<Vec<Value>, Trap> + Send + Sync + 'static;
type CallerCallback = dyn Fn(&Caller, &[Value]) -> Result<Vec<Value>, Trap> + Send + Sync + 'static;
type StoreCallback =
    dyn Fn(&mut Store, &[Value]) -> Result<Vec<Value>, Trap> + Send + Sync + 'static;
/// One retained host operation, polled with exclusive access to the active Store.
pub type HostContinuation =
    Box<dyn FnMut(&mut Store) -> std::task::Poll<Result<Vec<Value>, Trap>> + Send + 'static>;
type ResumableCallback = dyn Fn(Vec<Value>) -> HostContinuation + Send + Sync + 'static;
pub(crate) type HostFuture =
    Pin<Box<dyn Future<Output = Result<Vec<Value>, Trap>> + Send + 'static>>;
type AsyncHostCallback = dyn Fn(Vec<Value>) -> HostFuture + Send + Sync + 'static;
type AsyncCallerCallback = dyn Fn(Caller, Vec<Value>) -> HostFuture + Send + Sync + 'static;

#[derive(Clone)]
pub(crate) enum FunctionKind {
    Host(Arc<HostCallback>),
    HostWithCaller(Arc<CallerCallback>),
    HostWithStore(Arc<StoreCallback>),
    HostResumable(Arc<ResumableCallback>),
    HostAsync(Arc<AsyncHostCallback>),
    HostAsyncWithCaller(Arc<AsyncCallerCallback>),
    Defined {
        instance: Weak<InstanceInner>,
        reference_function: Option<Function>,
        bytecode: Arc<CompiledFunction>,
        native: Option<NativeFunction>,
        native_instructions: NativeInstructions,
    },
}

type NativeCallback = dyn Fn(&mut Store, &[Value]) -> Result<Vec<Value>, Trap> + Send + Sync;

/// A prevalidated native implementation for one defined WebAssembly function.
#[derive(Clone)]
pub struct NativeFunction {
    callback: Arc<NativeCallback>,
    pub(crate) metered: bool,
}

impl NativeFunction {
    /// Creates a native implementation whose signature was checked by the backend adapter.
    pub fn new(
        callback: impl Fn(&[Value]) -> Result<Vec<Value>, Trap> + Send + Sync + 'static,
    ) -> Self {
        Self {
            callback: Arc::new(move |_store, arguments| callback(arguments)),
            metered: false,
        }
    }

    /// Installs a backend implementation that calls `Store::native_checkpoint` before each
    /// guest instruction. The entry checkpoint is still owned by the continuation.
    pub fn new_metered(
        callback: impl Fn(&mut Store, &[Value]) -> Result<Vec<Value>, Trap> + Send + Sync + 'static,
    ) -> Self {
        Self {
            callback: Arc::new(callback),
            metered: true,
        }
    }

    pub(crate) fn call(&self, store: &mut Store, arguments: &[Value]) -> Result<Vec<Value>, Trap> {
        (self.callback)(store, arguments)
    }
}

impl core::fmt::Debug for NativeFunction {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter
            .debug_struct("NativeFunction")
            .finish_non_exhaustive()
    }
}

/// Shared native implementations of nontrapping integer arithmetic instructions.
///
/// Callbacks receive two integer operands and must return one same-typed integer.
/// The continuation retains all references, state, and instruction metering.
#[derive(Clone, Debug, Default)]
pub struct NativeInstructions(Arc<std::collections::BTreeMap<u8, NativeFunction>>);

impl NativeInstructions {
    /// Builds an instruction table for wrapping i32/i64 add, subtract, and multiply.
    ///
    /// # Errors
    /// Returns an error for unsupported or duplicate opcodes.
    pub fn new(entries: Vec<(u8, NativeFunction)>) -> Result<Self, InstantiationError> {
        let mut table = std::collections::BTreeMap::new();
        for (opcode, function) in entries {
            if !matches!(opcode, 0x6a..=0x6c | 0x7c..=0x7e)
                || table.insert(opcode, function).is_some()
            {
                return Err(InstantiationError::InvalidValidatedModule(
                    "unsupported or duplicate native instruction opcode".into(),
                ));
            }
        }
        Ok(Self(Arc::new(table)))
    }

    pub(crate) fn get(&self, instruction: &wasmd_types::Instruction) -> Option<&NativeFunction> {
        if let wasmd_types::Instruction::Simple(opcode) = instruction {
            self.0.get(&opcode.byte())
        } else {
            None
        }
    }
}

/// Restricted view of the calling Wasm instance supplied to host functions.
#[derive(Clone, Default)]
pub struct Caller {
    instance: Option<Arc<InstanceInner>>,
}

impl core::fmt::Debug for Caller {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter
            .debug_struct("Caller")
            .field("has_instance", &self.instance.is_some())
            .finish()
    }
}

impl Caller {
    pub(crate) fn from_instance(instance: Option<Arc<InstanceInner>>) -> Self {
        Self { instance }
    }

    /// Returns a memory by module memory index.
    #[must_use]
    pub fn memory(&self, index: u32) -> Option<MemoryHandle> {
        self.instance
            .as_ref()?
            .memories
            .get(usize_index(index))
            .cloned()
    }

    /// Returns a cloned export from the calling instance.
    #[must_use]
    pub fn export(&self, name: &str) -> Option<Extern> {
        self.instance.as_ref()?.exports.get(name).cloned()
    }
}

struct FunctionData {
    function_type: FunctionType,
    type_id: String,
    supertype_ids: Vec<String>,
    kind: FunctionKind,
    reservation: Option<Arc<Reservation>>,
}

/// A callable function handle.
#[derive(Clone)]
pub struct FunctionHandle(Arc<FunctionData>);

impl PartialEq for FunctionHandle {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for FunctionHandle {}

impl core::fmt::Debug for FunctionHandle {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter
            .debug_struct("FunctionHandle")
            .field("function_type", &self.0.function_type)
            .finish_non_exhaustive()
    }
}

impl FunctionHandle {
    pub(crate) fn location(&self, instruction_index: Option<u32>) -> Option<CoreLocation> {
        if let FunctionKind::Defined { bytecode, .. } = self.kind() {
            Some(CoreLocation {
                code: bytecode.clone(),
                instruction_index,
            })
        } else {
            None
        }
    }

    /// Creates a typed host function.
    pub fn host(
        function_type: FunctionType,
        callback: impl Fn(&[Value]) -> Result<Vec<Value>, Trap> + Send + Sync + 'static,
    ) -> Self {
        Self(Arc::new(FunctionData {
            reservation: None,
            type_id: standalone_function_type_id(&function_type),
            supertype_ids: Vec::new(),
            function_type,
            kind: FunctionKind::Host(Arc::new(callback)),
        }))
    }

    /// Creates a typed host function that can access the calling instance.
    pub fn host_with_caller(
        function_type: FunctionType,
        callback: impl Fn(&Caller, &[Value]) -> Result<Vec<Value>, Trap> + Send + Sync + 'static,
    ) -> Self {
        Self(Arc::new(FunctionData {
            reservation: None,
            type_id: standalone_function_type_id(&function_type),
            supertype_ids: Vec::new(),
            function_type,
            kind: FunctionKind::HostWithCaller(Arc::new(callback)),
        }))
    }

    /// Creates a typed host function that can perform nested calls with the active store.
    ///
    /// This is primarily used by Canonical ABI lowering trampolines. The callback executes
    /// inside the current call-depth and fuel accounting scope.
    pub fn host_with_store(
        function_type: FunctionType,
        callback: impl Fn(&mut Store, &[Value]) -> Result<Vec<Value>, Trap> + Send + Sync + 'static,
    ) -> Self {
        Self(Arc::new(FunctionData {
            reservation: None,
            type_id: standalone_function_type_id(&function_type),
            supertype_ids: Vec::new(),
            function_type,
            kind: FunctionKind::HostWithStore(Arc::new(callback)),
        }))
    }

    /// Creates a host function whose operation can suspend a Core continuation.
    ///
    /// The factory runs once per invocation. `Pending` retains its operation and
    /// the entire guest stack without replaying instructions or cloning the Store.
    /// The synchronous call API drives it to completion; a scheduler should use
    /// [`crate::CoreContinuation`] to regain control at each suspension.
    pub fn host_resumable(
        function_type: FunctionType,
        callback: impl Fn(Vec<Value>) -> HostContinuation + Send + Sync + 'static,
    ) -> Self {
        Self(Arc::new(FunctionData {
            reservation: None,
            type_id: standalone_function_type_id(&function_type),
            supertype_ids: Vec::new(),
            function_type,
            kind: FunctionKind::HostResumable(Arc::new(callback)),
        }))
    }

    /// Creates a typed asynchronous host function.
    ///
    /// The callback receives owned arguments because its future may outlive the immediate host
    /// call boundary. Calling this function through the synchronous API returns
    /// [`Trap::AsyncRequired`]. Use [`crate::AsyncExecutor`] to drive it.
    pub fn host_async<F, Fut>(function_type: FunctionType, callback: F) -> Self
    where
        F: Fn(Vec<Value>) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<Vec<Value>, Trap>> + Send + 'static,
    {
        Self(Arc::new(FunctionData {
            reservation: None,
            type_id: standalone_function_type_id(&function_type),
            supertype_ids: Vec::new(),
            function_type,
            kind: FunctionKind::HostAsync(Arc::new(move |arguments| Box::pin(callback(arguments)))),
        }))
    }

    /// Creates a typed asynchronous host function with access to the calling instance.
    ///
    /// `Caller` and arguments are owned so the returned future can suspend safely without
    /// borrowing interpreter stack frames.
    pub fn host_async_with_caller<F, Fut>(function_type: FunctionType, callback: F) -> Self
    where
        F: Fn(Caller, Vec<Value>) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<Vec<Value>, Trap>> + Send + 'static,
    {
        Self(Arc::new(FunctionData {
            reservation: None,
            type_id: standalone_function_type_id(&function_type),
            supertype_ids: Vec::new(),
            function_type,
            kind: FunctionKind::HostAsyncWithCaller(Arc::new(move |caller, arguments| {
                Box::pin(callback(caller, arguments))
            })),
        }))
    }

    /// Returns the function type.
    #[must_use]
    pub fn function_type(&self) -> &FunctionType {
        &self.0.function_type
    }

    /// Returns whether this function requires asynchronous Store execution.
    #[must_use]
    pub fn is_async(&self) -> bool {
        matches!(
            self.kind(),
            FunctionKind::HostAsync(_) | FunctionKind::HostAsyncWithCaller(_)
        )
    }

    pub(crate) fn type_id(&self) -> &str {
        &self.0.type_id
    }

    pub(crate) fn is_subtype_of(&self, expected: &str) -> bool {
        self.type_id() == expected || self.0.supertype_ids.iter().any(|id| id == expected)
    }

    /// Calls the function using the supplied store budget.
    ///
    /// # Errors
    ///
    /// Returns a trap for argument type mismatch, resource exhaustion, host
    /// failure, or WebAssembly execution failure.
    pub fn call(&self, store: &mut Store, arguments: &[Value]) -> Result<Vec<Value>, Trap> {
        invoke_function(self, store, arguments)
    }

    pub(crate) fn kind(&self) -> &FunctionKind {
        &self.0.kind
    }

    pub(crate) fn reservation(&self) -> Option<Arc<Reservation>> {
        self.0.reservation.clone()
    }
}

/// A runtime exception-tag identity and payload signature.
#[derive(Debug)]
struct TagData {
    tag_type: FunctionType,
    type_id: String,
    _reservation: Option<Arc<Reservation>>,
}

#[derive(Clone)]
/// A shared exception-tag handle with canonical type identity.
pub struct TagHandle(Arc<TagData>);

impl TagHandle {
    /// Creates a tag from a parameter-only function type.
    ///
    /// # Errors
    ///
    /// Returns an incompatible-import error when the type has results.
    pub fn new(tag_type: FunctionType) -> Result<Self, InstantiationError> {
        if !tag_type.results.is_empty() {
            return Err(InstantiationError::IncompatibleImport {
                module: "<host>".into(),
                name: "<tag>".into(),
            });
        }
        let type_id = standalone_function_type_id(&tag_type);
        Ok(Self(Arc::new(TagData {
            tag_type,
            type_id,
            _reservation: None,
        })))
    }

    /// Returns the payload signature.
    #[must_use]
    pub fn tag_type(&self) -> &FunctionType {
        &self.0.tag_type
    }

    fn with_type_id(
        tag_type: FunctionType,
        type_id: String,
        reservation: Option<Arc<Reservation>>,
    ) -> Result<Self, InstantiationError> {
        if !tag_type.results.is_empty() {
            return Err(InstantiationError::IncompatibleImport {
                module: "<module>".into(),
                name: "<tag>".into(),
            });
        }
        Ok(Self(Arc::new(TagData {
            tag_type,
            type_id,
            _reservation: reservation,
        })))
    }

    fn type_id(&self) -> &str {
        &self.0.type_id
    }
}

impl PartialEq for TagHandle {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for TagHandle {}

impl core::fmt::Debug for TagHandle {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter
            .debug_struct("TagHandle")
            .field("tag_type", &self.0.tag_type)
            .finish_non_exhaustive()
    }
}

#[derive(Debug)]
struct MemoryData {
    waiters: Vec<Arc<atomics::WaitState>>,
    waiter_limit: usize,
    memory_type: MemoryType,
    bytes: Arc<Vec<u8>>,
    policy_maximum: u64,
    reservation: Option<Arc<Reservation>>,
}

impl Drop for MemoryData {
    fn drop(&mut self) {
        if let Some(reservation) = &self.reservation {
            if let Ok(bytes) = Arc::try_unwrap(std::mem::take(&mut self.bytes)) {
                reservation.recycle_memory(bytes);
            }
        }
    }
}

impl MemoryData {
    // Detach only after bounds/policy validation. Allocation failure leaves the shared image intact.
    fn writable_bytes(&mut self) -> Result<&mut Vec<u8>, Trap> {
        if Arc::get_mut(&mut self.bytes).is_none() {
            let mut copy = self
                .reservation
                .as_ref()
                .and_then(|reservation| reservation.take_memory(self.bytes.len()))
                .unwrap_or_default();
            copy.try_reserve_exact(self.bytes.len())
                .map_err(|_| Trap::Host("snapshot memory detachment allocation failed".into()))?;
            copy.extend_from_slice(&self.bytes);
            self.bytes = Arc::new(copy);
        }
        Ok(Arc::get_mut(&mut self.bytes).expect("exclusive memory backing"))
    }
}

/// A clonable linear-memory capability with synchronized, copying byte access.
///
/// Rust `Send + Sync` applies to both kinds of memory. Guest sharing is a separate
/// type property, reported by [`Self::is_shared`] and checked when linking imports.
/// Clones alias one allocation; growth never leaves a borrowed slice or pointer
/// in host/guest code. Embedders create agents with independent Stores/instances
/// and explicitly pass shared handles. This type does not spawn threads.
#[derive(Clone, Debug)]
pub struct MemoryHandle(Arc<Mutex<MemoryData>>);

impl MemoryHandle {
    /// Returns whether two handles refer to the same mutable memory instance.
    #[must_use]
    pub fn same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    /// Allocates a memory under the store's resource policy.
    ///
    /// # Errors
    ///
    /// Returns an error when the minimum exceeds policy or cannot be allocated.
    pub fn new(memory_type: MemoryType, store: &Store) -> Result<Self, InstantiationError> {
        Self::new_reserved(memory_type, store, None)
    }

    fn new_reserved(
        memory_type: MemoryType,
        store: &Store,
        reservation: Option<Arc<Reservation>>,
    ) -> Result<Self, InstantiationError> {
        let minimum = memory_type.limits.min;
        let address_maximum = match memory_type.index_type {
            wasmd_types::IndexType::I32 => 1_u64 << 16,
            wasmd_types::IndexType::I64 => 1_u64 << 48,
        };
        if memory_type.page_size_log2.is_some()
            || (memory_type.shared && memory_type.limits.max.is_none())
            || minimum > address_maximum
            || memory_type
                .limits
                .max
                .is_some_and(|max| max < minimum || max > address_maximum)
        {
            return Err(InstantiationError::ResourceLimit(
                "invalid memory type".into(),
            ));
        }
        if minimum > u64::from(store.config().max_memory_pages) {
            return Err(InstantiationError::ResourceLimit(
                "memory minimum exceeds store page limit".into(),
            ));
        }
        let byte_length = usize::try_from(minimum)
            .ok()
            .and_then(|pages| pages.checked_mul(WASM_PAGE_SIZE))
            .ok_or_else(|| InstantiationError::ResourceLimit("memory size overflow".into()))?;
        let mut bytes = reservation
            .as_ref()
            .and_then(|reservation| reservation.take_memory(byte_length))
            .unwrap_or_default();
        bytes.clear();
        if bytes.try_reserve_exact(byte_length).is_err() {
            if let Some(reservation) = &reservation {
                reservation.recycle_memory(bytes);
            }
            return Err(InstantiationError::ResourceLimit(
                "memory allocation failed".into(),
            ));
        }
        bytes.resize(byte_length, 0);
        Ok(Self(Arc::new(Mutex::new(MemoryData {
            waiters: Vec::new(),
            waiter_limit: store.config().max_memory_waiters,
            memory_type,
            bytes: Arc::new(bytes),
            policy_maximum: u64::from(store.config().max_memory_pages).min(address_maximum),
            reservation,
        }))))
    }

    /// Returns the current page count.
    ///
    /// # Errors
    ///
    /// Returns a host trap if the shared memory lock is poisoned.
    pub fn size(&self) -> Result<u64, Trap> {
        let memory = self.0.lock().map_err(|_| poisoned())?;
        u64::try_from(memory.bytes.len() / WASM_PAGE_SIZE).map_err(|_| Trap::MemoryOutOfBounds)
    }

    /// Reads bytes from memory.
    ///
    /// # Errors
    ///
    /// Returns a trap for poisoned state or an out-of-bounds range.
    pub fn read(&self, offset: usize, output: &mut [u8]) -> Result<(), Trap> {
        let memory = self.0.lock().map_err(|_| poisoned())?;
        let end = offset
            .checked_add(output.len())
            .ok_or(Trap::MemoryOutOfBounds)?;
        let source = memory
            .bytes
            .get(offset..end)
            .ok_or(Trap::MemoryOutOfBounds)?;
        output.copy_from_slice(source);
        Ok(())
    }

    /// Writes bytes to memory.
    ///
    /// # Errors
    ///
    /// Returns a trap for poisoned state or an out-of-bounds range.
    pub fn write(&self, offset: usize, input: &[u8]) -> Result<(), Trap> {
        let mut memory = self.0.lock().map_err(|_| poisoned())?;
        let end = offset
            .checked_add(input.len())
            .ok_or(Trap::MemoryOutOfBounds)?;
        if end > memory.bytes.len() {
            return Err(Trap::MemoryOutOfBounds);
        }
        if !input.is_empty() {
            // A live instance usually owns its backing. Only shared images need
            // the fallible copy-on-write path and a second uniqueness check.
            let bytes = match Arc::get_mut(&mut memory.bytes) {
                Some(bytes) => bytes,
                None => memory.writable_bytes()?,
            };
            bytes[offset..end].copy_from_slice(input);
        }
        Ok(())
    }

    pub(crate) fn fill(&self, destination: u64, value: u8, length: u64) -> Result<(), Trap> {
        let mut memory = self.0.lock().map_err(|_| poisoned())?;
        let range = checked_range_u64(destination, length, memory.bytes.len())
            .ok_or(Trap::MemoryOutOfBounds)?;
        if !range.is_empty() {
            memory.writable_bytes()?[range].fill(value);
        }
        Ok(())
    }

    pub(crate) fn copy_from(
        &self,
        destination: u64,
        source_memory: &Self,
        source: u64,
        length: u64,
    ) -> Result<(), Trap> {
        let bytes = {
            let source_data = source_memory.0.lock().map_err(|_| poisoned())?;
            let range = checked_range_u64(source, length, source_data.bytes.len())
                .ok_or(Trap::MemoryOutOfBounds)?;
            source_data.bytes[range].to_vec()
        };
        let mut destination_data = self.0.lock().map_err(|_| poisoned())?;
        let range = checked_range_u64(destination, length, destination_data.bytes.len())
            .ok_or(Trap::MemoryOutOfBounds)?;
        if !range.is_empty() {
            destination_data.writable_bytes()?[range].copy_from_slice(&bytes);
        }
        Ok(())
    }

    /// Grows memory, returning its prior page count, or `None` on limit/allocation failure.
    /// Cloned handles observe the same zero-initialized growth. The allocating
    /// Store's policy remains in force even when another agent holds the handle.
    ///
    /// # Errors
    /// Returns a trap for poisoned state or an unrepresentable current size.
    pub fn grow(&self, delta: u64) -> Result<Option<u64>, Trap> {
        let mut memory = self.0.lock().map_err(|_| poisoned())?;
        let old_pages = u64::try_from(memory.bytes.len() / WASM_PAGE_SIZE)
            .map_err(|_| Trap::MemoryOutOfBounds)?;
        let Some(new_pages) = old_pages.checked_add(delta) else {
            return Ok(None);
        };
        let declared_maximum = memory.memory_type.limits.max.unwrap_or(u64::MAX);
        if new_pages > declared_maximum || new_pages > memory.policy_maximum {
            return Ok(None);
        }
        let Some(new_length) = usize::try_from(new_pages)
            .ok()
            .and_then(|pages| pages.checked_mul(WASM_PAGE_SIZE))
        else {
            return Ok(None);
        };
        let additional = new_length - memory.bytes.len();
        if additional == 0 {
            return Ok(Some(old_pages));
        }
        let Ok(bytes) = memory.writable_bytes() else {
            return Ok(None);
        };
        if bytes.try_reserve_exact(additional).is_err() {
            return Ok(None);
        }
        bytes.resize(new_length, 0);
        Ok(Some(old_pages))
    }

    pub(crate) fn memory_type(&self) -> Result<MemoryType, InstantiationError> {
        self.0
            .lock()
            .map(|memory| {
                let mut memory_type = memory.memory_type;
                memory_type.limits.min =
                    u64::try_from(memory.bytes.len() / WASM_PAGE_SIZE).unwrap_or(u64::MAX);
                memory_type
            })
            .map_err(|_| InstantiationError::ResourceLimit("memory lock poisoned".into()))
    }

    /// Returns whether this memory uses 32-bit or 64-bit addresses.
    ///
    /// # Errors
    ///
    /// Returns a host trap if the shared memory lock is poisoned.
    pub fn index_type(&self) -> Result<wasmd_types::IndexType, Trap> {
        self.0
            .lock()
            .map(|memory| memory.memory_type.index_type)
            .map_err(|_| poisoned())
    }

    /// Reports the guest memory's shared type, not whether this Rust handle was cloned.
    ///
    /// # Errors
    /// Returns a host trap when the memory lock is poisoned.
    pub fn is_shared(&self) -> Result<bool, Trap> {
        self.0
            .lock()
            .map(|memory| memory.memory_type.shared)
            .map_err(|_| poisoned())
    }
}

#[derive(Debug)]
struct TableData {
    table_type: TableType,
    concrete_id: Option<String>,
    elements: Vec<Value>,
    policy_maximum: u64,
    reservation: Option<Arc<Reservation>>,
}

impl TableData {
    fn accepts(&self, value: &Value) -> bool {
        value_matches_type(
            value,
            ValueType::Reference(self.table_type.element_type),
            self.concrete_id.as_deref(),
        )
    }
}

impl Drop for TableData {
    fn drop(&mut self) {
        if let Some(reservation) = &self.reservation {
            reservation.recycle_table(std::mem::take(&mut self.elements));
        }
    }
}

/// A shared function-reference table handle.
#[derive(Clone, Debug)]
pub struct TableHandle(Arc<Mutex<TableData>>);

impl TableHandle {
    /// Allocates a table under the store's resource policy.
    ///
    /// # Errors
    ///
    /// Returns an error when its minimum exceeds policy or allocation fails.
    pub fn new(table_type: TableType, store: &Store) -> Result<Self, InstantiationError> {
        Self::new_reserved(table_type, store, None, None)
    }

    fn new_reserved(
        table_type: TableType,
        store: &Store,
        concrete_id: Option<String>,
        reservation: Option<Arc<Reservation>>,
    ) -> Result<Self, InstantiationError> {
        let minimum = u32::try_from(table_type.limits.min).map_err(|_| {
            InstantiationError::ResourceLimit("table minimum does not fit u32".into())
        })?;
        if minimum > store.config().max_table_elements {
            return Err(InstantiationError::ResourceLimit(
                "table minimum exceeds store limit".into(),
            ));
        }
        let length = usize::try_from(minimum)
            .map_err(|_| InstantiationError::ResourceLimit("table size overflow".into()))?;
        let mut elements = reservation
            .as_ref()
            .and_then(|reservation| reservation.take_table(length))
            .unwrap_or_default();
        elements.clear();
        if elements.try_reserve_exact(length).is_err() {
            if let Some(reservation) = &reservation {
                reservation.recycle_table(elements);
            }
            return Err(InstantiationError::ResourceLimit(
                "table allocation failed".into(),
            ));
        }
        let Some(initial) = null_reference(table_type.element_type) else {
            if let Some(reservation) = &reservation {
                reservation.recycle_table(elements);
            }
            return Err(InstantiationError::ResourceLimit(
                "unsupported table reference type".into(),
            ));
        };
        elements.resize(length, initial);
        Ok(Self(Arc::new(Mutex::new(TableData {
            table_type,
            concrete_id,
            elements,
            policy_maximum: u64::from(store.config().max_table_elements),
            reservation,
        }))))
    }

    /// Reads a table element.
    ///
    /// # Errors
    ///
    /// Returns a trap when the index is out of bounds or shared state is poisoned.
    pub fn get(&self, index: u64) -> Result<Value, Trap> {
        let table = self.0.lock().map_err(|_| poisoned())?;
        table
            .elements
            .get(usize::try_from(index).unwrap_or(usize::MAX))
            .cloned()
            .ok_or(Trap::TableOutOfBounds)
    }

    /// Writes a type-compatible table element.
    ///
    /// # Errors
    ///
    /// Returns a trap for a type mismatch, out-of-bounds index, or poisoned state.
    pub fn set(&self, index: u64, value: Value) -> Result<(), Trap> {
        let mut table = self.0.lock().map_err(|_| poisoned())?;
        if !table.accepts(&value) {
            return Err(Trap::Host("table value type mismatch".into()));
        }
        let slot = table
            .elements
            .get_mut(usize::try_from(index).unwrap_or(usize::MAX))
            .ok_or(Trap::TableOutOfBounds)?;
        *slot = value;
        Ok(())
    }

    /// Returns the current table length.
    ///
    /// # Errors
    ///
    /// Returns a trap if shared state is poisoned.
    pub fn size(&self) -> Result<u64, Trap> {
        let table = self.0.lock().map_err(|_| poisoned())?;
        u64::try_from(table.elements.len()).map_err(|_| Trap::TableOutOfBounds)
    }

    /// Grows the table, initializing new elements with `value`.
    ///
    /// Returns `Ok(None)` when the declared or store limit prevents growth.
    ///
    /// # Errors
    ///
    /// Returns a trap for a type mismatch or poisoned state.
    pub fn grow(&self, delta: u64, value: Value) -> Result<Option<u64>, Trap> {
        let mut table = self.0.lock().map_err(|_| poisoned())?;
        if !table.accepts(&value) {
            return Err(Trap::Host("table value type mismatch".into()));
        }
        let old = u64::try_from(table.elements.len()).map_err(|_| Trap::TableOutOfBounds)?;
        let Some(new) = old.checked_add(delta) else {
            return Ok(None);
        };
        let declared = table.table_type.limits.max.unwrap_or(u64::MAX);
        if new > declared || new > table.policy_maximum {
            return Ok(None);
        }
        let additional = usize::try_from(delta).unwrap_or(usize::MAX);
        if table.elements.try_reserve_exact(additional).is_err() {
            return Ok(None);
        }
        table
            .elements
            .resize(usize::try_from(new).unwrap_or(usize::MAX), value);
        Ok(Some(old))
    }

    pub(crate) fn fill(&self, destination: u64, value: Value, length: u64) -> Result<(), Trap> {
        let mut table = self.0.lock().map_err(|_| poisoned())?;
        if !table.accepts(&value) {
            return Err(Trap::Host("table value type mismatch".into()));
        }
        let range = checked_range_u64(destination, length, table.elements.len())
            .ok_or(Trap::TableOutOfBounds)?;
        table.elements[range].fill(value);
        Ok(())
    }

    pub(crate) fn copy_from(
        &self,
        destination: u64,
        source_table: &Self,
        source: u64,
        length: u64,
    ) -> Result<(), Trap> {
        let values = {
            let source_data = source_table.0.lock().map_err(|_| poisoned())?;
            let range = checked_range_u64(source, length, source_data.elements.len())
                .ok_or(Trap::TableOutOfBounds)?;
            source_data.elements[range].to_vec()
        };
        let mut destination_data = self.0.lock().map_err(|_| poisoned())?;
        let range = checked_range_u64(destination, length, destination_data.elements.len())
            .ok_or(Trap::TableOutOfBounds)?;
        destination_data.elements[range].clone_from_slice(&values);
        Ok(())
    }

    fn matches_import(&self, expected: TableType, expected_id: Option<&str>) -> bool {
        self.0.lock().is_ok_and(|table| {
            let mut actual = table.table_type;
            actual.limits.min = u64::try_from(table.elements.len()).unwrap_or(u64::MAX);
            let element_matches = match (table.concrete_id.as_deref(), expected_id) {
                (Some(left), Some(right)) => {
                    left == right
                        && actual.element_type.is_nullable() == expected.element_type.is_nullable()
                }
                (None, None) => actual.element_type == expected.element_type,
                _ => false,
            };
            actual.index_type == expected.index_type
                && element_matches
                && limits_match(actual.limits, expected.limits)
        })
    }

    pub(crate) fn index_type(&self) -> Result<IndexType, Trap> {
        self.0
            .lock()
            .map(|table| table.table_type.index_type)
            .map_err(|_| poisoned())
    }
}

#[derive(Debug)]
struct GlobalData {
    global_type: GlobalType,
    value: Value,
    concrete_type: Option<(String, Vec<String>, AbstractHeapType)>,
    _reservation: Option<Arc<Reservation>>,
}

impl GlobalData {
    fn accepts(&self, value: &Value) -> bool {
        value_matches_type(
            value,
            self.global_type.value_type,
            self.concrete_type.as_ref().map(|(id, _, _)| id.as_str()),
        )
    }
}

/// A shared global handle.
#[derive(Clone, Debug)]
pub struct GlobalHandle(Arc<Mutex<GlobalData>>);

impl GlobalHandle {
    /// Creates a global if the value has the declared type.
    ///
    /// # Errors
    ///
    /// Returns an incompatible-import error for a type mismatch.
    pub fn new(global_type: GlobalType, value: Value) -> Result<Self, InstantiationError> {
        if !value_matches_type(&value, global_type.value_type, None) {
            return Err(InstantiationError::IncompatibleImport {
                module: "<host>".into(),
                name: "<global>".into(),
            });
        }
        Ok(Self(Arc::new(Mutex::new(GlobalData {
            global_type,
            value,
            concrete_type: None,
            _reservation: None,
        }))))
    }

    /// Gets the current value.
    ///
    /// # Errors
    ///
    /// Returns a host trap if the shared global lock is poisoned.
    pub fn get(&self) -> Result<Value, Trap> {
        self.0
            .lock()
            .map(|global| global.value.clone())
            .map_err(|_| poisoned())
    }

    /// Sets a mutable global.
    ///
    /// # Errors
    ///
    /// Returns a host trap for immutable, mistyped, or poisoned state.
    pub fn set(&self, value: Value) -> Result<(), Trap> {
        let mut global = self.0.lock().map_err(|_| poisoned())?;
        if global.global_type.mutability != Mutability::Variable {
            return Err(Trap::Host("attempted to set immutable global".into()));
        }
        if !global.accepts(&value) {
            return Err(Trap::Host("global value type mismatch".into()));
        }
        global.value = value;
        Ok(())
    }

    fn matches_import(
        &self,
        expected: GlobalType,
        expected_id: Option<&str>,
    ) -> Result<bool, InstantiationError> {
        let actual = self
            .0
            .lock()
            .map_err(|_| InstantiationError::ResourceLimit("global lock poisoned".into()))?;
        if actual.global_type.mutability != expected.mutability {
            return Ok(false);
        }
        let covariant = expected.mutability == Mutability::Constant;
        Ok(runtime_value_type_matches(
            actual.global_type.value_type,
            actual.concrete_type.as_ref(),
            expected.value_type,
            expected_id,
            covariant,
        ))
    }

    fn placeholder(
        global_type: GlobalType,
        types: &[SubType],
        type_ids: &[String],
        reservation: Option<Arc<Reservation>>,
    ) -> Result<Self, InstantiationError> {
        let value = Value::default_for(global_type.value_type).or_else(|| {
            if let ValueType::Reference(reference) = global_type.value_type {
                match reference.heap_type() {
                    HeapType::Abstract(AbstractHeapType::Func) => Some(Value::FuncRef(None)),
                    HeapType::Abstract(AbstractHeapType::Extern) => Some(Value::ExternRef(None)),
                    HeapType::Abstract(AbstractHeapType::Exn) => Some(Value::ExnRef(None)),
                    _ => Some(Value::GcRef(None)),
                }
            } else {
                None
            }
        });
        let value = value.ok_or_else(|| {
            InstantiationError::InvalidValidatedModule("unsupported global type".into())
        })?;
        Ok(Self(Arc::new(Mutex::new(GlobalData {
            global_type,
            value,
            concrete_type: concrete_reference_metadata(global_type.value_type, types, type_ids),
            _reservation: reservation,
        }))))
    }

    fn initialize(&self, value: Value) -> Result<(), InstantiationError> {
        let mut global = self
            .0
            .lock()
            .map_err(|_| InstantiationError::ResourceLimit("global lock poisoned".into()))?;
        if !global.accepts(&value) {
            return Err(InstantiationError::InvalidValidatedModule(
                "global initializer type mismatch".into(),
            ));
        }
        global.value = value;
        Ok(())
    }
}

/// A runtime external value.
#[derive(Clone, Debug)]
pub enum Extern {
    /// A function.
    Function(FunctionHandle),
    /// A table.
    Table(TableHandle),
    /// A memory.
    Memory(MemoryHandle),
    /// A global.
    Global(GlobalHandle),
    /// An exception tag.
    Tag(TagHandle),
}

/// Import namespace used during instantiation.
#[derive(Clone, Debug, Default)]
pub struct Linker {
    definitions: HashMap<(String, String), Extern>,
}

impl Linker {
    /// Creates an empty linker.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Defines an external value.
    pub fn define(&mut self, module: impl Into<String>, name: impl Into<String>, value: Extern) {
        self.definitions.insert((module.into(), name.into()), value);
    }

    /// Returns a clone of the named function, if the definition is a function.
    #[must_use]
    pub fn get_func(&self, module: &str, name: &str) -> Option<FunctionHandle> {
        match self.get(module, name)? {
            Extern::Function(function) => Some(function.clone()),
            _ => None,
        }
    }

    /// Defines a host function.
    pub fn define_host_function(
        &mut self,
        module: impl Into<String>,
        name: impl Into<String>,
        function_type: FunctionType,
        callback: impl Fn(&[Value]) -> Result<Vec<Value>, Trap> + Send + Sync + 'static,
    ) {
        self.define(
            module,
            name,
            Extern::Function(FunctionHandle::host(function_type, callback)),
        );
    }

    /// Defines an asynchronous host function.
    pub fn define_async_host_function<F, Fut>(
        &mut self,
        module: impl Into<String>,
        name: impl Into<String>,
        function_type: FunctionType,
        callback: F,
    ) where
        F: Fn(Vec<Value>) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<Vec<Value>, Trap>> + Send + 'static,
    {
        self.define(
            module,
            name,
            Extern::Function(FunctionHandle::host_async(function_type, callback)),
        );
    }

    /// Defines an asynchronous host function with access to the calling instance.
    pub fn define_async_host_function_with_caller<F, Fut>(
        &mut self,
        module: impl Into<String>,
        name: impl Into<String>,
        function_type: FunctionType,
        callback: F,
    ) where
        F: Fn(Caller, Vec<Value>) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<Vec<Value>, Trap>> + Send + 'static,
    {
        self.define(
            module,
            name,
            Extern::Function(FunctionHandle::host_async_with_caller(
                function_type,
                callback,
            )),
        );
    }

    fn get(&self, module: &str, name: &str) -> Option<&Extern> {
        self.definitions.get(&(module.to_owned(), name.to_owned()))
    }
}

// Shared by instances created from the same plan. Resolve the supertype
// chain once per allocated type, never per object or reference test.
type GcTypes = Arc<[OnceLock<Arc<GcType>>]>;

impl InstanceInner {
    pub(crate) fn gc_type(&self, index: TypeIndex) -> Arc<GcType> {
        self.gc_types[usize_index(index.as_u32())]
            .get_or_init(|| {
                Arc::new(GcType {
                    type_ids: self.type_ids.clone(),
                    supertypes: gc_supertypes(&self.types, index),
                })
            })
            .clone()
    }
}

pub(crate) struct InstanceInner {
    pub(crate) types: Vec<SubType>,
    pub(crate) type_ids: Arc<[String]>,
    gc_types: GcTypes,
    pub(crate) functions: Vec<FunctionHandle>,
    pub(crate) tables: Vec<TableHandle>,
    pub(crate) memories: Vec<MemoryHandle>,
    pub(crate) globals: Vec<GlobalHandle>,
    pub(crate) tags: Vec<TagHandle>,
    pub(crate) elements: Mutex<Vec<Option<Vec<Value>>>>,
    pub(crate) data: Mutex<Vec<Option<Vec<u8>>>>,
    exports: HashMap<String, Extern>,
    // Imported Wasm functions use weak owner pointers; keep their providers alive.
    _dependencies: Vec<Instance>,
    _reservation: Option<Arc<Reservation>>,
}

/// An instantiated module.
///
/// Cloning retains the same globals, tables, segments and memories, not a fresh
/// agent's state. Although handles are `Send + Sync`, embedders should instantiate
/// independently per concurrent guest agent and explicitly link shared memory.
/// Each invocation requires an exclusive Store; host functions must obey their
/// own synchronization and capability contracts.
#[derive(Clone)]
pub struct Instance(Arc<InstanceInner>);

/// A validated module with portable interpreter bytecode lowered ahead of instantiation.
#[derive(Clone, Debug)]
pub struct PreparedModule {
    module: Arc<wasmd_types::Module>,
    compiled_functions: Arc<[Arc<CompiledFunction>]>,
    native_functions: Arc<[Option<NativeFunction>]>,
    native_instructions: NativeInstructions,
}

/// One portable guest execution coordinate, not a stack trace or native machine PC.
/// Retains immutable code identity only; it does not root guest values or instances.
#[derive(Clone)]
pub struct CoreLocation {
    code: Arc<CompiledFunction>,
    instruction_index: Option<u32>,
}

impl core::fmt::Debug for CoreLocation {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("CoreLocation")
            .field("function_index", &self.function_index())
            .field("instruction_index", &self.instruction_index)
            .finish_non_exhaustive()
    }
}

impl CoreLocation {
    /// Function index in the defining module, including its function imports.
    #[must_use]
    pub fn function_index(&self) -> usize {
        self.code.function_index
    }

    /// Pre-order portable bytecode cell index. `None` means no instruction selected.
    #[must_use]
    pub const fn instruction_index(&self) -> Option<u32> {
        self.instruction_index
    }

    /// Checks code identity, not just equal function indices or equal source bytes.
    /// Independently compiled/deserialized modules intentionally have different identities.
    #[must_use]
    pub fn is_from(&self, module: &PreparedModule) -> bool {
        module
            .compiled_functions
            .get(self.code.defined_index)
            .is_some_and(|code| Arc::ptr_eq(code, &self.code))
    }
}

impl PreparedModule {
    pub(crate) fn same_code(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.module, &other.module)
            && Arc::ptr_eq(&self.compiled_functions, &other.compiled_functions)
            && Arc::ptr_eq(&self.native_functions, &other.native_functions)
            && Arc::ptr_eq(&self.native_instructions.0, &other.native_instructions.0)
    }

    /// Lowers every defined function and pre-resolves its structured control metadata.
    ///
    /// # Errors
    ///
    /// Returns an error if compact IR indices exceed their fixed-width representation.
    pub fn new(validated: ValidatedModule) -> Result<Self, InstantiationError> {
        let module = Arc::new(validated.into_module());
        let imported_functions = module
            .imports
            .iter()
            .filter(|import| matches!(import.description, ImportDescription::Function(_)))
            .count();
        let compiled_functions = module
            .functions
            .iter()
            .enumerate()
            .map(|(index, function)| {
                CompiledFunction::lower(function, &module.types)
                    .map(|mut code| {
                        code.defined_index = index;
                        code.function_index = imported_functions + index;
                        Arc::new(code)
                    })
                    .map_err(|message| InstantiationError::InvalidValidatedModule(message.into()))
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self {
            module,
            native_functions: vec![None; compiled_functions.len()].into(),
            native_instructions: NativeInstructions::default(),
            compiled_functions: compiled_functions.into(),
        })
    }

    /// Returns the validated specification-level module retained for inspection.
    #[must_use]
    pub fn module(&self) -> &wasmd_types::Module {
        &self.module
    }

    /// Installs shared instruction implementations without changing guest state ownership.
    #[must_use]
    pub fn with_native_instructions(mut self, instructions: NativeInstructions) -> Self {
        self.native_instructions = instructions;
        self
    }

    /// Returns static native instruction-site counts in defined-function order.
    /// Includes nested control bodies; these counts do not imply a site was executed.
    #[must_use]
    pub fn native_instruction_counts(&self) -> Vec<usize> {
        self.compiled_functions
            .iter()
            .map(|function| {
                function
                    .instructions
                    .iter()
                    .filter(|instruction| self.native_instructions.get(instruction).is_some())
                    .count()
            })
            .collect()
    }

    /// Counts static atomic sites handled by the runtime, including nested bodies.
    /// Includes wait/notify/fence; this is not an execution or native-lowering count.
    #[must_use]
    pub fn runtime_atomic_sites(&self) -> usize {
        self.compiled_functions
            .iter()
            .flat_map(|function| function.instructions.iter())
            .filter(|instruction| {
                matches!(
                    instruction,
                    wasmd_types::Instruction::AtomicMemory { .. }
                        | wasmd_types::Instruction::AtomicWait { .. }
                        | wasmd_types::Instruction::AtomicNotify(_)
                        | wasmd_types::Instruction::AtomicFence
                )
            })
            .count()
    }

    /// Installs one optional, signature-checked native implementation per defined function.
    ///
    /// # Errors
    ///
    /// Returns an error if the backend table does not match the defined function count.
    pub fn with_native_functions(
        mut self,
        functions: Vec<Option<NativeFunction>>,
    ) -> Result<Self, InstantiationError> {
        if functions.len() != self.compiled_functions.len() {
            return Err(InstantiationError::InvalidValidatedModule(
                "native function table length does not match the module".into(),
            ));
        }
        self.native_functions = functions.into();
        Ok(self)
    }
}

impl core::fmt::Debug for Instance {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter.debug_struct("Instance").finish_non_exhaustive()
    }
}

/// A reusable, immutable Core link plan. Creation does not allocate guest state or run start.
///
/// Bound host resources are shared, not snapshotted. Later Linker changes do not affect this plan.
/// Every instantiation allocates fresh module-defined resources using the supplied Store.
#[derive(Clone, Debug)]
pub struct InstancePre(Arc<InstancePreInner>);

#[derive(Debug)]
struct InstancePreInner {
    prepared: PreparedModule,
    type_ids: Arc<[String]>,
    gc_types: GcTypes,
    defined_function_types: Vec<FunctionType>,
    defined_supertypes: Vec<Vec<String>>,
    imports: ResolvedImports,
}

#[derive(Clone, Debug)]
struct ResolvedImports {
    imported_functions: Vec<FunctionHandle>,
    tables: Vec<TableHandle>,
    memories: Vec<MemoryHandle>,
    globals: Vec<GlobalHandle>,
    tags: Vec<TagHandle>,
    dependencies: Vec<Instance>,
}

impl InstancePre {
    /// Resolves and checks imports once, retaining their handles and direct Wasm function owners.
    /// No Store is consumed, no guest initialization runs, and no guest fuel is charged.
    ///
    /// # Errors
    /// Returns missing/incompatible import errors or invalid prepared metadata.
    #[allow(clippy::too_many_lines)]
    pub fn new(prepared: PreparedModule, linker: &Linker) -> Result<Self, InstantiationError> {
        let module = prepared.module();
        let type_ids = canonical_type_ids(&module.types, &module.recursive_type_groups);
        let mut imported_functions = Vec::new();
        let mut tables = Vec::new();
        let mut memories = Vec::new();
        let mut globals = Vec::new();
        let mut tags = Vec::new();
        let mut dependencies = Vec::new();

        for import in &module.imports {
            let external = linker.get(&import.module, &import.name).ok_or_else(|| {
                InstantiationError::MissingImport {
                    module: import.module.clone(),
                    name: import.name.clone(),
                }
            })?;
            let compatible = match (&import.description, external) {
                (ImportDescription::Function(type_index), Extern::Function(function)) => type_ids
                    .get(usize_index(type_index.as_u32()))
                    .is_some_and(|expected| function.is_subtype_of(expected)),
                (ImportDescription::Table(expected), Extern::Table(table)) => table.matches_import(
                    *expected,
                    concrete_id(ValueType::Reference(expected.element_type), &type_ids),
                ),
                (ImportDescription::Memory(expected), Extern::Memory(memory)) => memory
                    .memory_type()
                    .is_ok_and(|actual| memory_matches(actual, *expected)),
                (ImportDescription::Global(expected), Extern::Global(global)) => {
                    let expected_id = concrete_id(expected.value_type, &type_ids);
                    global
                        .matches_import(*expected, expected_id)
                        .unwrap_or(false)
                }
                (ImportDescription::Tag(type_index), Extern::Tag(tag)) => module
                    .types
                    .get(usize_index(type_index.as_u32()))
                    .and_then(SubType::as_function)
                    .is_some_and(|_| type_ids[usize_index(type_index.as_u32())] == tag.type_id()),
                _ => false,
            };
            if !compatible {
                return Err(InstantiationError::IncompatibleImport {
                    module: import.module.clone(),
                    name: import.name.clone(),
                });
            }
            match external {
                Extern::Function(function) => {
                    if let FunctionKind::Defined { instance, .. } = function.kind() {
                        let owner = instance.upgrade().ok_or_else(|| {
                            InstantiationError::IncompatibleImport {
                                module: import.module.clone(),
                                name: import.name.clone(),
                            }
                        })?;
                        dependencies.push(Instance(owner));
                    }
                    imported_functions.push(function.clone());
                }
                Extern::Table(table) => tables.push(table.clone()),
                Extern::Memory(memory) => memories.push(memory.clone()),
                Extern::Global(global) => globals.push(global.clone()),
                Extern::Tag(tag) => tags.push(tag.clone()),
            }
        }

        let defined_function_types = module
            .functions
            .iter()
            .map(|function| {
                module
                    .types
                    .get(usize_index(function.type_index.as_u32()))
                    .and_then(SubType::as_function)
                    .cloned()
                    .ok_or_else(|| {
                        InstantiationError::InvalidValidatedModule("function type missing".into())
                    })
            })
            .collect::<Result<Vec<_>, _>>()?;

        let defined_supertypes = module
            .functions
            .iter()
            .map(|function| canonical_supertypes(&module.types, &type_ids, function.type_index))
            .collect();
        Ok(Self(Arc::new(InstancePreInner {
            prepared,
            gc_types: (0..type_ids.len()).map(|_| OnceLock::new()).collect(),
            type_ids: type_ids.into(),
            defined_function_types,
            defined_supertypes,
            imports: ResolvedImports {
                imported_functions,
                tables,
                memories,
                globals,
                tags,
                dependencies,
            },
        })))
    }

    /// Creates fresh defined state, evaluates initializers and executes start on this Store.
    /// Imported resources and callback captures retain the sharing semantics of the bound Linker.
    ///
    /// # Errors
    /// Returns resource-policy, initialization or start-function errors for this attempt.
    /// A failed attempt does not invalidate the plan or roll back imported host side effects.
    pub fn instantiate(&self, store: &mut Store) -> Result<Instance, InstantiationError> {
        if let Some(allocator) = store.instance_allocator.clone() {
            return allocator.instantiate(self, store);
        }
        Instance::instantiate_linked(&self.0, store, None, None)
    }

    pub(crate) fn prepared_key(&self) -> PreparedModule {
        self.0.prepared.clone()
    }

    pub(crate) fn instantiate_reserved(
        &self,
        store: &mut Store,
        reservation: Arc<Reservation>,
    ) -> Result<Instance, InstantiationError> {
        Instance::instantiate_linked(&self.0, store, Some(reservation), None)
    }

    pub(crate) fn reservation_bytes(&self, config: &crate::RuntimeConfig) -> Option<u64> {
        let module = self.0.prepared.module();
        let memory_bytes = module.memories.iter().try_fold(0_u64, |total, memory| {
            let ceiling = memory
                .limits
                .max
                .unwrap_or(u64::MAX)
                .min(u64::from(config.max_memory_pages));
            total.checked_add(ceiling.checked_mul(65_536)?)
        })?;
        module.tables.iter().try_fold(memory_bytes, |total, table| {
            let ceiling = table
                .limits
                .max
                .unwrap_or(u64::MAX)
                .min(u64::from(config.max_table_elements));
            total.checked_add(
                ceiling.checked_mul(u64::try_from(std::mem::size_of::<Value>()).ok()?)?,
            )
        })
    }
}

impl Instance {
    /// Instantiates an already validated module.
    ///
    /// # Errors
    ///
    /// Returns an error for missing/incompatible imports, resource limits,
    /// initializer bounds failures, or a trapping start function.
    #[allow(clippy::too_many_lines)]
    pub fn instantiate(
        validated: ValidatedModule,
        linker: &Linker,
        store: &mut Store,
    ) -> Result<Self, InstantiationError> {
        Self::instantiate_prepared(PreparedModule::new(validated)?, linker, store)
    }

    /// Instantiates an ahead-of-time lowered portable interpreter module.
    ///
    /// # Errors
    ///
    /// Returns an error for missing/incompatible imports, resource limits,
    /// initializer bounds failures, or a trapping start function.
    #[allow(clippy::too_many_lines)]
    pub fn instantiate_prepared(
        prepared: PreparedModule,
        linker: &Linker,
        store: &mut Store,
    ) -> Result<Self, InstantiationError> {
        InstancePre::new(prepared, linker)?.instantiate(store)
    }

    #[allow(clippy::too_many_lines)]
    fn instantiate_linked(
        plan: &InstancePreInner,
        store: &mut Store,
        reservation: Option<Arc<Reservation>>,
        snapshot: Option<&snapshot::SnapshotData>,
    ) -> Result<Self, InstantiationError> {
        let prepared = &plan.prepared;
        let module = &prepared.module;
        let compiled_functions = &prepared.compiled_functions;
        let native_functions = &prepared.native_functions;
        let native_instructions = &prepared.native_instructions;
        let type_ids = &plan.type_ids;
        let defined_function_types = &plan.defined_function_types;
        let ResolvedImports {
            imported_functions,
            mut tables,
            mut memories,
            mut globals,
            mut tags,
            dependencies,
        } = plan.imports.clone();

        for table_type in &module.tables {
            tables.push(TableHandle::new_reserved(
                *table_type,
                store,
                concrete_id(ValueType::Reference(table_type.element_type), type_ids)
                    .map(str::to_owned),
                reservation.clone(),
            )?);
        }
        for (index, memory_type) in module.memories.iter().enumerate() {
            memories.push(if let Some(snapshot) = snapshot {
                MemoryHandle(Arc::new(Mutex::new(MemoryData {
                    waiters: Vec::new(),
                    waiter_limit: store.config().max_memory_waiters,
                    memory_type: *memory_type,
                    bytes: snapshot.memories[index].clone(),
                    policy_maximum: u64::from(store.config().max_memory_pages),
                    reservation: reservation.clone(),
                })))
            } else {
                MemoryHandle::new_reserved(*memory_type, store, reservation.clone())?
            });
        }
        for tag in &module.tags {
            let tag_type = module
                .types
                .get(usize_index(tag.type_index.as_u32()))
                .and_then(SubType::as_function)
                .cloned()
                .ok_or_else(|| {
                    InstantiationError::InvalidValidatedModule("tag function type missing".into())
                })?;
            tags.push(TagHandle::with_type_id(
                tag_type,
                type_ids[usize_index(tag.type_index.as_u32())].clone(),
                reservation.clone(),
            )?);
        }
        let imported_global_count = globals.len();
        for global in &module.globals {
            globals.push(GlobalHandle::placeholder(
                global.global_type,
                &module.types,
                type_ids,
                reservation.clone(),
            )?);
        }

        let inner = Arc::new_cyclic(|weak| {
            let mut functions = imported_functions.clone();
            functions.extend(
                module
                    .functions
                    .iter()
                    .zip(defined_function_types)
                    .zip(compiled_functions.iter().zip(native_functions.iter()))
                    .enumerate()
                    .map(|(index, ((function, function_type), (bytecode, native)))| {
                        FunctionHandle(Arc::new(FunctionData {
                            reservation: reservation.clone(),
                            function_type: function_type.clone(),
                            type_id: type_ids[usize_index(function.type_index.as_u32())].clone(),
                            supertype_ids: plan.defined_supertypes[index].clone(),
                            kind: FunctionKind::Defined {
                                instance: weak.clone(),
                                reference_function: cfg!(test).then(|| function.clone()),
                                bytecode: bytecode.clone(),
                                native: native.clone(),
                                native_instructions: native_instructions.clone(),
                            },
                        }))
                    }),
            );
            let exports = build_exports(module, &functions, &tables, &memories, &globals, &tags);
            InstanceInner {
                types: module.types.clone(),
                type_ids: type_ids.clone(),
                gc_types: plan.gc_types.clone(),
                functions,
                tables: tables.clone(),
                memories: memories.clone(),
                globals: globals.clone(),
                tags: tags.clone(),
                elements: Mutex::new(vec![None; module.elements.len()]),
                data: Mutex::new(vec![None; module.data.len()]),
                exports,
                _dependencies: dependencies.clone(),
                _reservation: reservation,
            }
        });
        let instance = Self(inner);
        if let Some(snapshot) = snapshot {
            snapshot.initialize(&instance)?;
            return Ok(instance);
        }
        let initialization = (|| -> Result<(), InstantiationError> {
            for (index, global) in module.globals.iter().enumerate() {
                let value = evaluate_constant(&global.initializer, &instance.0, store)?;
                instance.0.globals[imported_global_count + index].initialize(value)?;
            }
            for (index, initializer) in module.table_initializers.iter().enumerate() {
                let Some(initializer) = initializer else {
                    continue;
                };
                let value = evaluate_constant(initializer, &instance.0, store)?;
                let table = instance
                    .0
                    .tables
                    .get(tables.len().saturating_sub(module.tables.len()) + index)
                    .ok_or(Trap::TableOutOfBounds)?;
                table.fill(0, value, table.size()?)?;
            }
            instance.initialize_segments(module, store)?;
            if let Some(start) = module.start {
                let function = instance
                    .0
                    .functions
                    .get(usize_index(start.as_u32()))
                    .ok_or_else(|| {
                        InstantiationError::InvalidValidatedModule("missing start function".into())
                    })?;
                function.call(store, &[])?;
            }
            Ok(())
        })();
        if let Err(error) = initialization {
            store.retain_failed_instance(instance.clone());
            return Err(error);
        }
        Ok(instance)
    }

    /// Returns an exported external value.
    #[must_use]
    pub fn export(&self, name: &str) -> Option<Extern> {
        self.0.exports.get(name).cloned()
    }

    /// Iterates over all exports. Handles retain the instance resources.
    pub fn exports(&self) -> impl Iterator<Item = (&str, Extern)> {
        self.0
            .exports
            .iter()
            .map(|(name, value)| (name.as_str(), value.clone()))
    }

    /// Returns a function by its module function index.
    #[must_use]
    pub fn function(&self, index: u32) -> Option<FunctionHandle> {
        self.0.functions.get(usize_index(index)).cloned()
    }

    /// Invokes an exported function.
    ///
    /// # Errors
    ///
    /// Returns a host trap if the export is missing/not a function, or the
    /// function itself traps.
    pub fn invoke(
        &self,
        store: &mut Store,
        name: &str,
        arguments: &[Value],
    ) -> Result<Vec<Value>, Trap> {
        if let Some(Extern::Function(function)) = self.export(name) {
            function.call(store, arguments)
        } else {
            store.publish_backtrace(None);
            Err(Trap::Host(format!("missing function export {name:?}")))
        }
    }

    fn initialize_segments(
        &self,
        module: &Module,
        store: &mut Store,
    ) -> Result<(), InstantiationError> {
        for (segment_index, element) in module.elements.iter().enumerate() {
            let values = element
                .initializers
                .iter()
                .map(|initializer| evaluate_constant(initializer, &self.0, store))
                .collect::<Result<Vec<_>, _>>()?;
            match &element.mode {
                ElementMode::Active { table, offset } => {
                    let table = self
                        .0
                        .tables
                        .get(usize_index(table.as_u32()))
                        .ok_or(Trap::TableOutOfBounds)?;
                    let destination =
                        evaluate_address_offset(offset, table.index_type()?, &self.0, store)?;
                    let length = u64::try_from(values.len()).map_err(|_| Trap::TableOutOfBounds)?;
                    let end = destination
                        .checked_add(length)
                        .ok_or(Trap::TableOutOfBounds)?;
                    if end > table.size()? {
                        return Err(Trap::TableOutOfBounds.into());
                    }
                    for (position, value) in values.into_iter().enumerate() {
                        let index = destination
                            .checked_add(
                                u64::try_from(position).map_err(|_| Trap::TableOutOfBounds)?,
                            )
                            .ok_or(Trap::TableOutOfBounds)?;
                        table.set(index, value)?;
                    }
                }
                ElementMode::Passive => {
                    self.0.elements.lock().map_err(|_| poisoned())?[segment_index] = Some(values);
                }
                ElementMode::Declarative => {}
            }
        }
        for (segment_index, data) in module.data.iter().enumerate() {
            match &data.mode {
                DataMode::Active { memory, offset } => {
                    let memory = self
                        .0
                        .memories
                        .get(usize_index(memory.as_u32()))
                        .ok_or(Trap::MemoryOutOfBounds)?;
                    let destination = evaluate_memory_offset(
                        offset,
                        memory.memory_type()?.index_type,
                        &self.0,
                        store,
                    )?;
                    memory.write(
                        usize::try_from(destination).map_err(|_| Trap::MemoryOutOfBounds)?,
                        &data.bytes,
                    )?;
                }
                DataMode::Passive => {
                    self.0.data.lock().map_err(|_| poisoned())?[segment_index] =
                        Some(data.bytes.clone());
                }
            }
        }
        Ok(())
    }
}

fn build_exports(
    module: &Module,
    functions: &[FunctionHandle],
    tables: &[TableHandle],
    memories: &[MemoryHandle],
    globals: &[GlobalHandle],
    tags: &[TagHandle],
) -> HashMap<String, Extern> {
    module
        .exports
        .iter()
        .filter_map(|export| {
            let external = match export.description {
                ExportDescription::Function(index) => functions
                    .get(usize_index(index.as_u32()))
                    .cloned()
                    .map(Extern::Function),
                ExportDescription::Table(index) => tables
                    .get(usize_index(index.as_u32()))
                    .cloned()
                    .map(Extern::Table),
                ExportDescription::Memory(index) => memories
                    .get(usize_index(index.as_u32()))
                    .cloned()
                    .map(Extern::Memory),
                ExportDescription::Global(index) => globals
                    .get(usize_index(index.as_u32()))
                    .cloned()
                    .map(Extern::Global),
                ExportDescription::Tag(index) => tags
                    .get(usize_index(index.as_u32()))
                    .cloned()
                    .map(Extern::Tag),
            }?;
            Some((export.name.clone(), external))
        })
        .collect()
}

#[allow(clippy::too_many_lines)]
fn evaluate_constant(
    expression: &[Instruction],
    instance: &InstanceInner,
    store: &mut Store,
) -> Result<Value, InstantiationError> {
    let types = &instance.types;
    let mut stack = Vec::new();
    for instruction in expression {
        match instruction {
            Instruction::I32Constant(value) => stack.push(Value::from_i32(*value)),
            Instruction::I64Constant(value) => stack.push(Value::from_i64(*value)),
            Instruction::F32Constant(value) => stack.push(Value::F32(*value)),
            Instruction::F64Constant(value) => stack.push(Value::F64(*value)),
            Instruction::Vector {
                opcode: 0x0c,
                immediate: wasmd_types::VectorImmediate::Bytes(value),
            } => stack.push(Value::V128(*value)),
            Instruction::GlobalGet(index) => stack.push(
                instance
                    .globals
                    .get(usize_index(index.as_u32()))
                    .ok_or_else(|| {
                        InstantiationError::InvalidValidatedModule("missing constant global".into())
                    })?
                    .get()?,
            ),
            Instruction::ReferenceNull(HeapType::Abstract(AbstractHeapType::Func)) => {
                stack.push(Value::FuncRef(None));
            }
            Instruction::ReferenceNull(HeapType::Abstract(AbstractHeapType::Extern)) => {
                stack.push(Value::ExternRef(None));
            }
            Instruction::ReferenceNull(HeapType::Abstract(AbstractHeapType::Exn)) => {
                stack.push(Value::ExnRef(None));
            }
            Instruction::ReferenceNull(_) => stack.push(Value::GcRef(None)),
            Instruction::ReferenceFunction(index) => stack.push(Value::FuncRef(Some(
                instance
                    .functions
                    .get(usize_index(index.as_u32()))
                    .cloned()
                    .ok_or(Trap::UndefinedElement)?,
            ))),
            Instruction::ReferenceI31 => {
                let Some(Value::I32(value)) = stack.pop() else {
                    return Err(invalid_constant("invalid ref.i31 operand"));
                };
                stack.push(Value::I31(value & 0x7fff_ffff));
            }
            Instruction::StructNew(type_index) => {
                let fields = constant_struct_fields(types, *type_index)?;
                if stack.len() < fields.len() {
                    return Err(invalid_constant("missing struct fields"));
                }
                let reference = store.allocate_gc(
                    *type_index,
                    instance.gc_type(*type_index),
                    crate::GcKind::Struct,
                    fields.len(),
                    |values| {
                        values.extend(
                            stack
                                .drain(stack.len() - fields.len()..)
                                .zip(fields)
                                .map(|(value, field)| constant_pack(value, field.storage_type)),
                        );
                        Ok(())
                    },
                )?;
                stack.push(Value::GcRef(Some(reference)));
            }
            Instruction::StructNewDefault(type_index) => {
                let fields = constant_struct_fields(types, *type_index)?;
                stack.push(Value::GcRef(Some(store.allocate_gc(
                    *type_index,
                    instance.gc_type(*type_index),
                    crate::GcKind::Struct,
                    fields.len(),
                    |values| {
                        for field in fields {
                            values.push(
                                constant_default(field.storage_type)
                                    .map_err(|error| Trap::Host(error.to_string()))?,
                            );
                        }
                        Ok(())
                    },
                )?)));
            }
            Instruction::ArrayNew(type_index) => {
                let Some(Value::I32(length)) = stack.pop() else {
                    return Err(invalid_constant("invalid array length"));
                };
                let value = stack
                    .pop()
                    .ok_or_else(|| invalid_constant("missing array value"))?;
                let field = constant_array_field(types, *type_index)?;
                stack.push(Value::GcRef(Some(store.allocate_gc(
                    *type_index,
                    instance.gc_type(*type_index),
                    crate::GcKind::Array,
                    usize_index(length),
                    |values| {
                        values.resize(
                            usize_index(length),
                            constant_pack(value, field.storage_type),
                        );
                        Ok(())
                    },
                )?)));
            }
            Instruction::ArrayNewDefault(type_index) => {
                let Some(Value::I32(length)) = stack.pop() else {
                    return Err(invalid_constant("invalid array length"));
                };
                let field = constant_array_field(types, *type_index)?;
                let value = constant_default(field.storage_type)?;
                stack.push(Value::GcRef(Some(store.allocate_gc(
                    *type_index,
                    instance.gc_type(*type_index),
                    crate::GcKind::Array,
                    usize_index(length),
                    |values| {
                        values.resize(usize_index(length), value);
                        Ok(())
                    },
                )?)));
            }
            Instruction::ArrayNewFixed { type_index, length } => {
                let field = constant_array_field(types, *type_index)?;
                let length = usize_index(*length);
                if stack.len() < length {
                    return Err(invalid_constant("missing fixed array values"));
                }
                let reference = store.allocate_gc(
                    *type_index,
                    instance.gc_type(*type_index),
                    crate::GcKind::Array,
                    length,
                    |values| {
                        values.extend(
                            stack
                                .drain(stack.len() - length..)
                                .map(|value| constant_pack(value, field.storage_type)),
                        );
                        Ok(())
                    },
                )?;
                stack.push(Value::GcRef(Some(reference)));
            }
            Instruction::AnyConvertExtern => {
                let Some(Value::ExternRef(value)) = stack.pop() else {
                    return Err(invalid_constant("invalid externref conversion"));
                };
                stack.push(match value {
                    Some(reference) => reference
                        .downcast_ref::<Value>()
                        .cloned()
                        .unwrap_or(Value::AnyExternRef(Some(reference))),
                    None => Value::GcRef(None),
                });
            }
            Instruction::ExternConvertAny => {
                let Some(value) = stack.pop() else {
                    return Err(invalid_constant("invalid anyref conversion"));
                };
                stack.push(match value {
                    Value::AnyExternRef(value) => Value::ExternRef(value),
                    value if value.is_null_reference() => Value::ExternRef(None),
                    value => Value::ExternRef(Some(crate::ExternReference::new(value))),
                });
            }
            Instruction::Simple(opcode) if matches!(opcode.byte(), 0x6a..=0x6c | 0x7c..=0x7e) => {
                evaluate_constant_binary(opcode.byte(), &mut stack)?;
            }
            _ => {
                return Err(InstantiationError::InvalidValidatedModule(
                    "invalid constant expression".into(),
                ));
            }
        }
    }
    if stack.len() == 1 {
        Ok(stack.pop().expect("length checked"))
    } else {
        Err(InstantiationError::InvalidValidatedModule(
            "invalid constant expression result".into(),
        ))
    }
}

fn evaluate_address_offset(
    expression: &[Instruction],
    index_type: IndexType,
    instance: &InstanceInner,
    store: &mut Store,
) -> Result<u64, InstantiationError> {
    match (index_type, evaluate_constant(expression, instance, store)?) {
        (IndexType::I32, Value::I32(value)) => Ok(u64::from(value)),
        (IndexType::I64, Value::I64(value)) => Ok(value),
        _ => Err(InstantiationError::InvalidValidatedModule(
            "offset expression has wrong address type".into(),
        )),
    }
}

fn invalid_constant(message: &str) -> InstantiationError {
    InstantiationError::InvalidValidatedModule(message.into())
}

fn constant_struct_fields(
    types: &[SubType],
    index: TypeIndex,
) -> Result<&[FieldType], InstantiationError> {
    match types
        .get(usize_index(index.as_u32()))
        .map(|subtype| &subtype.composite_type)
    {
        Some(CompositeType::Struct(fields)) => Ok(fields),
        _ => Err(invalid_constant("missing structure type")),
    }
}

fn constant_array_field(
    types: &[SubType],
    index: TypeIndex,
) -> Result<FieldType, InstantiationError> {
    match types
        .get(usize_index(index.as_u32()))
        .map(|subtype| &subtype.composite_type)
    {
        Some(CompositeType::Array(field)) => Ok(*field),
        _ => Err(invalid_constant("missing array type")),
    }
}

fn constant_default(storage: StorageType) -> Result<Value, InstantiationError> {
    let value_type = match storage {
        StorageType::Value(value) => value,
        StorageType::I8 | StorageType::I16 => ValueType::Number(wasmd_types::NumberType::I32),
    };
    Value::default_for(value_type).ok_or_else(|| invalid_constant("non-defaultable GC storage"))
}

fn constant_pack(value: Value, storage: StorageType) -> Value {
    match (value, storage) {
        (Value::I32(value), StorageType::I8) => Value::I32(value & 0xff),
        (Value::I32(value), StorageType::I16) => Value::I32(value & 0xffff),
        (value, _) => value,
    }
}

fn gc_supertypes(types: &[SubType], actual: TypeIndex) -> Vec<TypeIndex> {
    let mut result = Vec::new();
    let mut work = vec![actual];
    let mut seen = std::collections::HashSet::new();
    while let Some(index) = work.pop() {
        if seen.insert(index.as_u32()) {
            if index != actual {
                result.push(index);
            }
            if let Some(subtype) = types.get(usize_index(index.as_u32())) {
                work.extend(subtype.supertypes.iter().copied());
            }
        }
    }
    result
}

fn evaluate_memory_offset(
    expression: &[Instruction],
    index_type: wasmd_types::IndexType,
    instance: &InstanceInner,
    store: &mut Store,
) -> Result<u64, InstantiationError> {
    match (index_type, evaluate_constant(expression, instance, store)?) {
        (wasmd_types::IndexType::I32, Value::I32(value)) => Ok(u64::from(value)),
        (wasmd_types::IndexType::I64, Value::I64(value)) => Ok(value),
        _ => Err(InstantiationError::InvalidValidatedModule(
            "memory offset expression has wrong address type".into(),
        )),
    }
}

fn memory_matches(actual: MemoryType, expected: MemoryType) -> bool {
    actual.index_type == expected.index_type
        && actual.shared == expected.shared
        && actual.page_size_log2 == expected.page_size_log2
        && limits_match(actual.limits, expected.limits)
}

fn limits_match(actual: Limits, expected: Limits) -> bool {
    if actual.min < expected.min {
        return false;
    }
    match expected.max {
        Some(expected_maximum) => actual
            .max
            .is_some_and(|actual_maximum| actual_maximum <= expected_maximum),
        None => true,
    }
}

fn evaluate_constant_binary(opcode: u8, stack: &mut Vec<Value>) -> Result<(), Trap> {
    let right = stack
        .pop()
        .ok_or_else(|| Trap::Host("constant stack underflow".into()))?;
    let left = stack
        .pop()
        .ok_or_else(|| Trap::Host("constant stack underflow".into()))?;
    let result = match (opcode, left, right) {
        (0x6a, Value::I32(left), Value::I32(right)) => Value::I32(left.wrapping_add(right)),
        (0x6b, Value::I32(left), Value::I32(right)) => Value::I32(left.wrapping_sub(right)),
        (0x6c, Value::I32(left), Value::I32(right)) => Value::I32(left.wrapping_mul(right)),
        (0x7c, Value::I64(left), Value::I64(right)) => Value::I64(left.wrapping_add(right)),
        (0x7d, Value::I64(left), Value::I64(right)) => Value::I64(left.wrapping_sub(right)),
        (0x7e, Value::I64(left), Value::I64(right)) => Value::I64(left.wrapping_mul(right)),
        _ => return Err(Trap::Host("constant operand type mismatch".into())),
    };
    stack.push(result);
    Ok(())
}

#[allow(clippy::unnecessary_wraps)]
fn null_reference(reference_type: ReferenceType) -> Option<Value> {
    match reference_type.heap_type() {
        HeapType::Abstract(AbstractHeapType::Func | AbstractHeapType::NoFunc)
        | HeapType::Concrete(_) => Some(Value::FuncRef(None)),
        HeapType::Abstract(AbstractHeapType::Extern | AbstractHeapType::NoExtern) => {
            Some(Value::ExternRef(None))
        }
        HeapType::Abstract(AbstractHeapType::Exn | AbstractHeapType::NoExn) => {
            Some(Value::ExnRef(None))
        }
        HeapType::Abstract(_) => Some(Value::GcRef(None)),
    }
}

#[allow(dead_code)]
fn checked_range(start: u32, length: u32, total: usize) -> Option<core::ops::Range<usize>> {
    let start = usize::try_from(start).ok()?;
    let length = usize::try_from(length).ok()?;
    let end = start.checked_add(length)?;
    (end <= total).then_some(start..end)
}

fn checked_range_u64(start: u64, length: u64, total: usize) -> Option<core::ops::Range<usize>> {
    let start = usize::try_from(start).ok()?;
    let length = usize::try_from(length).ok()?;
    let end = start.checked_add(length)?;
    (end <= total).then_some(start..end)
}

pub(crate) fn value_matches_type(
    value: &Value,
    expected: ValueType,
    expected_id: Option<&str>,
) -> bool {
    if let (Some(id), ValueType::Reference(reference)) = (expected_id, expected) {
        return match value {
            Value::GcRef(Some(object)) => object.is_subtype_of(id),
            Value::FuncRef(Some(function)) => function.is_subtype_of(id),
            Value::FuncRef(None) | Value::GcRef(None) => reference.is_nullable(),
            _ => false,
        };
    }
    match (value, expected) {
        (Value::I32(_), ValueType::Number(wasmd_types::NumberType::I32))
        | (Value::I64(_), ValueType::Number(wasmd_types::NumberType::I64))
        | (Value::F32(_), ValueType::Number(wasmd_types::NumberType::F32))
        | (Value::F64(_), ValueType::Number(wasmd_types::NumberType::F64))
        | (Value::V128(_), ValueType::Vector(wasmd_types::VectorType::V128)) => true,
        (Value::FuncRef(value), ValueType::Reference(reference))
            if matches!(
                reference.heap_type(),
                HeapType::Abstract(AbstractHeapType::Func) | HeapType::Concrete(_)
            ) =>
        {
            value.is_some() || reference.is_nullable()
        }
        (Value::FuncRef(None), ValueType::Reference(reference))
            if reference.heap_type() == HeapType::Abstract(AbstractHeapType::NoFunc) =>
        {
            reference.is_nullable()
        }
        (Value::ExternRef(None), ValueType::Reference(reference))
            if reference.heap_type() == HeapType::Abstract(AbstractHeapType::NoExtern) =>
        {
            reference.is_nullable()
        }
        (Value::ExnRef(None), ValueType::Reference(reference))
            if reference.heap_type() == HeapType::Abstract(AbstractHeapType::NoExn) =>
        {
            reference.is_nullable()
        }
        (Value::ExternRef(value), ValueType::Reference(reference))
            if reference.heap_type() == HeapType::Abstract(AbstractHeapType::Extern) =>
        {
            value.is_some() || reference.is_nullable()
        }
        (Value::ExnRef(value), ValueType::Reference(reference))
            if reference.heap_type() == HeapType::Abstract(AbstractHeapType::Exn) =>
        {
            value.is_some() || reference.is_nullable()
        }
        (Value::GcRef(value), ValueType::Reference(reference)) => {
            let Some(value) = value else {
                return reference.is_nullable();
            };
            match reference.heap_type() {
                HeapType::Concrete(index) => {
                    value.type_index() == index || value.0.gc_type.supertypes.contains(&index)
                }
                HeapType::Abstract(AbstractHeapType::Struct) => value
                    .0
                    .kind
                    .lock()
                    .is_ok_and(|kind| matches!(*kind, crate::value::GcObjectKind::Struct(_))),
                HeapType::Abstract(AbstractHeapType::Array) => value
                    .0
                    .kind
                    .lock()
                    .is_ok_and(|kind| matches!(*kind, crate::value::GcObjectKind::Array(_))),
                HeapType::Abstract(AbstractHeapType::Eq | AbstractHeapType::Any) => true,
                HeapType::Abstract(_) => false,
            }
        }
        (Value::I31(_), ValueType::Reference(reference)) => matches!(
            reference.heap_type(),
            HeapType::Abstract(
                AbstractHeapType::I31 | AbstractHeapType::Eq | AbstractHeapType::Any
            )
        ),
        (Value::AnyExternRef(value), ValueType::Reference(reference))
            if reference.heap_type() == HeapType::Abstract(AbstractHeapType::Any) =>
        {
            value.is_some() || reference.is_nullable()
        }
        _ => false,
    }
}

fn poisoned() -> Trap {
    Trap::Host("shared runtime state lock poisoned".into())
}

pub(crate) fn usize_index(index: u32) -> usize {
    usize::try_from(index).unwrap_or(usize::MAX)
}
