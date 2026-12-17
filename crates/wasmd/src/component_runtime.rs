//! Component instantiation and Canonical ABI execution.

// The codecs below deliberately mirror the Component Model's fixed-width bit
// representations and keep the spec algorithms together. These conversions are
// guarded by explicit range and bounds checks at their public boundaries.
#![allow(
    clippy::cast_lossless,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::missing_errors_doc,
    clippy::missing_fields_in_debug,
    clippy::needless_pass_by_value,
    clippy::semicolon_if_nothing_returned,
    clippy::too_many_lines,
    clippy::unnested_or_patterns,
    clippy::unused_self
)]

use std::any::Any;
use std::collections::HashMap;
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Condvar, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;

use wasmd_component_types::{
    ComponentAliasDefinition, ComponentCanonicalDefinition, ComponentCanonicalOption,
    ComponentContextType, ComponentCoreExternalKind, ComponentCoreInstanceDefinition,
    ComponentDefinedType, ComponentExternalKind, ComponentFunctionType, ComponentInitializer,
    ComponentInstanceDefinition, ComponentOuterAliasKind, ComponentPrimitiveType,
    ComponentTypeDefinition, ComponentTypeRef, ComponentValueType,
};
use wasmd_runtime::{
    AsyncCall, AsyncExecutor, CancellationHandle, CoreContinuation, Extern, FunctionHandle,
    Instance, Linker, MemoryHandle, Store, Trap, Value,
};
use wasmd_types::{FunctionType, NumberType, ValueType};
use wasmd_wit::{
    WitCase, WitDocument, WitField, WitFunction, WitFunctionKind, WitParameter, WitType,
    WitTypeDefinition, WitTypeDefinitionKind, WitTypeId, WitTypeOwner, WitWorldItem,
    WitWorldItemKind,
};

use crate::{
    CanonicalAbi, CanonicalAbiConfig, CanonicalCallDirection, CanonicalCoreType, CanonicalMemory,
    CanonicalStringEncoding, CanonicalValue, Component, Engine, Module,
};

mod annotations;
mod contracts;
mod copies;
mod handles;
mod host_streams;
mod loans;
mod nominal;
mod post_return;
mod stream_values;
mod value_projections;
use handles::{guest_cancel_function, guest_handle_function, guest_handle_store_function};
use stream_values::StreamValues;
#[cfg(test)]
mod map_tests;
mod subtasks;
mod threads;
use copies::{CopyEndpoint, resumable_copy_function};
use subtasks::{NativeAsyncLift, SubtaskArguments, SubtaskEntry, SubtaskResult};

/// Stable component execution failure category.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ComponentExecutionErrorKind {
    /// An import was absent or had the wrong external kind.
    Link,
    /// A validated definition is outside M15.5's synchronous execution profile.
    Unsupported,
    /// A component/Core index was invalid in the retained graph.
    InvalidIndex,
    /// Canonical value conversion failed.
    CanonicalAbi,
    /// Core instantiation or execution trapped.
    Core,
    /// Resource ownership or borrow rules were violated.
    Resource,
    /// A previous result still requires post-return.
    PostReturn,
    /// The component requested normal process termination through WASI.
    ProcessExit,
}

/// Structured component execution diagnostic.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ComponentExecutionError {
    kind: ComponentExecutionErrorKind,
    message: String,
    process_exit_status: Option<u32>,
}

impl ComponentExecutionError {
    fn new(kind: ComponentExecutionErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            process_exit_status: None,
        }
    }

    fn process_exit(status: u32) -> Self {
        Self {
            kind: ComponentExecutionErrorKind::ProcessExit,
            message: format!("component requested process exit with status {status}"),
            process_exit_status: Some(status),
        }
    }

    /// Returns the stable category.
    #[must_use]
    pub const fn kind(&self) -> ComponentExecutionErrorKind {
        self.kind
    }

    /// Returns the diagnostic text.
    #[must_use]
    pub fn message(&self) -> &str {
        &self.message
    }

    /// Returns the requested process status for a WASI process-exit signal.
    #[must_use]
    pub const fn process_exit_status(&self) -> Option<u32> {
        self.process_exit_status
    }
}

impl fmt::Display for ComponentExecutionError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "component execution error: {}", self.message)
    }
}

impl std::error::Error for ComponentExecutionError {}

impl From<Trap> for ComponentExecutionError {
    fn from(error: Trap) -> Self {
        match error {
            Trap::ProcessExit(status) => Self::process_exit(status),
            Trap::Unreachable => Self::new(
                ComponentExecutionErrorKind::Core,
                "wasm trap: wasm `unreachable` instruction executed",
            ),
            error => Self::new(ComponentExecutionErrorKind::Core, error.to_string()),
        }
    }
}

type HostComponentCallback = dyn Fn(&mut Store, &[CanonicalValue]) -> Result<Option<CanonicalValue>, ComponentExecutionError>
    + Send
    + Sync
    + 'static;

type ContextualHostComponentCallback = dyn Fn(
        &mut Store,
        &ComponentHostContext,
        &[CanonicalValue],
    ) -> Result<Option<CanonicalValue>, ComponentExecutionError>
    + Send
    + Sync
    + 'static;

/// Host definitions supplied to component instantiation.
#[derive(Clone, Default)]
pub struct ComponentLinker {
    instance_contracts: HashMap<String, (Arc<WitDocument>, crate::WitInterface)>,
    resource_types: HashMap<String, u64>,
    functions: HashMap<String, Arc<HostComponentCallback>>,
    instance_functions: HashMap<String, HashMap<String, Arc<HostComponentCallback>>>,
    lowered_instance_functions: HashMap<String, HashMap<String, FunctionHandle>>,
    contextual_instance_functions:
        HashMap<String, HashMap<String, Arc<ContextualHostComponentCallback>>>,
    resolved_functions: HashMap<String, ComponentFunc>,
    modules: HashMap<String, Module>,
    instances: HashMap<String, ComponentInstance>,
    components: HashMap<String, RuntimeComponent>,
}

impl fmt::Debug for ComponentLinker {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ComponentLinker")
            .field("functions", &self.functions.keys().collect::<Vec<_>>())
            .field(
                "instance_functions",
                &self.instance_functions.keys().collect::<Vec<_>>(),
            )
            .field(
                "contextual_instance_functions",
                &self
                    .contextual_instance_functions
                    .keys()
                    .collect::<Vec<_>>(),
            )
            .field("modules", &self.modules.keys().collect::<Vec<_>>())
            .field("instances", &self.instances.keys().collect::<Vec<_>>())
            .field("components", &self.components.keys().collect::<Vec<_>>())
            .finish_non_exhaustive()
    }
}

impl ComponentLinker {
    /// Requires host callbacks in one namespace to match a resolved WIT interface.
    /// This attaches type policy only; it does not define callbacks or grant access.
    ///
    /// # Errors
    /// Returns a link error if the canonical interface is absent from the document.
    pub fn define_instance_contract(
        &mut self,
        name: impl Into<String>,
        document: Arc<WitDocument>,
        interface: &str,
    ) -> Result<(), ComponentExecutionError> {
        let definition = document
            .packages
            .iter()
            .flat_map(|package| &package.interfaces)
            .find(|item| item.canonical_name == interface)
            .cloned()
            .ok_or_else(|| missing_component_import(interface, "WIT interface"))?;
        self.instance_contracts
            .insert(name.into(), (document, definition));
        Ok(())
    }

    /// Creates an empty component linker.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Defines one named component function import.
    pub fn define_func(
        &mut self,
        name: impl Into<String>,
        callback: impl Fn(
            &mut Store,
            &[CanonicalValue],
        ) -> Result<Option<CanonicalValue>, ComponentExecutionError>
        + Send
        + Sync
        + 'static,
    ) {
        self.functions.insert(name.into(), Arc::new(callback));
    }

    /// Supplies a Core implementation of a `wasmd:guest/` SDK import.
    ///
    /// The caller's linear memory is available only when a guest Core module
    /// calls the lowered import. A direct component call returns an error.
    /// Imports in other namespaces never resolve through this API.
    pub fn define_lowered_instance_func(
        &mut self,
        namespace: &str,
        name: &str,
        function: FunctionHandle,
    ) {
        if namespace.starts_with("wasmd:guest/") {
            self.lowered_instance_functions
                .entry(namespace.to_owned())
                .or_default()
                .insert(name.to_owned(), function);
        }
    }

    /// Defines one function export on a named imported component instance.
    pub fn define_instance_func(
        &mut self,
        instance: impl Into<String>,
        name: impl Into<String>,
        callback: impl Fn(
            &mut Store,
            &[CanonicalValue],
        ) -> Result<Option<CanonicalValue>, ComponentExecutionError>
        + Send
        + Sync
        + 'static,
    ) {
        self.instance_functions
            .entry(instance.into())
            .or_default()
            .insert(name.into(), Arc::new(callback));
    }

    /// Defines a host function that can create and inspect typed Component Model resources.
    pub fn define_instance_resource_func(
        &mut self,
        instance: impl Into<String>,
        name: impl Into<String>,
        callback: impl Fn(
            &mut Store,
            &ComponentHostContext,
            &[CanonicalValue],
        ) -> Result<Option<CanonicalValue>, ComponentExecutionError>
        + Send
        + Sync
        + 'static,
    ) {
        self.contextual_instance_functions
            .entry(instance.into())
            .or_default()
            .insert(name.into(), Arc::new(callback));
    }

    /// Defines an imported instance namespace that may contain only resource type exports.
    pub fn define_instance_namespace(&mut self, instance: impl Into<String>) {
        self.contextual_instance_functions
            .entry(instance.into())
            .or_default();
    }

    /// Defines one named imported Core module.
    pub fn define_module(&mut self, name: impl Into<String>, module: Module) {
        self.modules.insert(name.into(), module);
    }

    /// Defines one named imported component instance.
    pub fn define_instance(&mut self, name: impl Into<String>, instance: ComponentInstance) {
        self.instances.insert(name.into(), instance);
    }

    /// Defines one named imported component.
    pub fn define_component(&mut self, name: impl Into<String>, component: Component) {
        self.components.insert(
            name.into(),
            RuntimeComponent {
                component,
                outers: Vec::new(),
                universe: ResourceUniverse::default(),
                futures: None,
                streams: None,
            },
        );
    }
}

/// A runtime component external used by instances and composition.
#[derive(Clone, Debug)]
#[non_exhaustive]
// Boxing `Component` would break the established public enum construction/pattern API. The
// disparity increased when M18 made Core `Module` a compact Arc-backed prepared artifact.
#[allow(clippy::large_enum_variant)]
pub enum ComponentExtern {
    /// Imported or exported Core module.
    Module(Module),
    /// Component function.
    Func(ComponentFunc),
    /// Component instance.
    Instance(ComponentInstance),
    /// Nested component definition.
    Component(Component),
    /// Erased component type identity retained for index-space composition.
    Type(u32),
}

impl ComponentExtern {
    /// Returns the Component Model external kind.
    #[must_use]
    pub const fn kind(&self) -> ComponentExternalKind {
        match self {
            Self::Module(_) => ComponentExternalKind::Module,
            Self::Func(_) => ComponentExternalKind::Func,
            Self::Instance(_) => ComponentExternalKind::Instance,
            Self::Component(_) => ComponentExternalKind::Component,
            Self::Type(_) => ComponentExternalKind::Type,
        }
    }
}

/// One WIT world item bound to a component external.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ComponentWorldBindingItem {
    /// World item name.
    pub name: String,
    /// Required and matched Component Model kind.
    pub kind: ComponentExternalKind,
    /// Actual component import/export name selected for this world item.
    pub component_name: String,
}

/// Verified binding between a WIT world and a component interface.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ComponentWorldBinding {
    /// Canonical WIT world name.
    pub world: String,
    /// Bound world imports.
    pub imports: Vec<ComponentWorldBindingItem>,
    /// Bound world exports.
    pub exports: Vec<ComponentWorldBindingItem>,
}

#[derive(Clone)]
struct PendingPostReturn {
    task: Arc<Mutex<ComponentTaskState>>,
    context: [u64; 2],
    function: FunctionHandle,
    arguments: Vec<Value>,
    poisoned: Arc<std::sync::atomic::AtomicBool>,
}

#[derive(Default)]
struct FunctionState {
    active_store: Option<Arc<()>>,
    active_calls: usize,
    pending: usize,
}

struct FunctionActivation {
    state: Arc<Mutex<FunctionState>>,
}

impl Drop for FunctionActivation {
    fn drop(&mut self) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.active_calls -= 1;
        if state.active_calls == 0 {
            state.active_store = None;
        }
    }
}

struct ResourceScopeGuard {
    resources: ComponentResourceTable,
    scope: Option<u64>,
}

impl ResourceScopeGuard {
    fn release(mut self) -> u64 {
        self.scope.take().expect("active component resource scope")
    }
}

impl Drop for ResourceScopeGuard {
    fn drop(&mut self) {
        if let Some(scope) = self.scope.take() {
            let _ = self.resources.end_scope(scope);
        }
    }
}

struct PendingReset {
    state: Arc<Mutex<FunctionState>>,
}

impl Drop for PendingReset {
    fn drop(&mut self) {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .pending -= 1;
    }
}

type ComponentCallback = dyn Fn(
        &mut Store,
        &[CanonicalValue],
    ) -> Result<(Option<CanonicalValue>, Option<PendingPostReturn>), ComponentExecutionError>
    + Send
    + Sync
    + 'static;

/// A typed callable component function.
#[derive(Clone)]
pub struct ComponentFunc {
    ty: ComponentFunctionType,
    context: Arc<TypeContext>,
    callback: Arc<ComponentCallback>,
    state: Arc<Mutex<FunctionState>>,
    resources: ComponentResourceTable,
    streams: ComponentStreamTable,
    native_async: Option<Arc<NativeAsyncLift>>,
    native_lowered: Option<FunctionHandle>,
}

impl fmt::Debug for ComponentFunc {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ComponentFunc")
            .field("type", &self.ty)
            .finish_non_exhaustive()
    }
}

impl ComponentFunc {
    fn host(
        ty: ComponentFunctionType,
        callback: Arc<HostComponentCallback>,
        resources: ComponentResourceTable,
        context: Arc<TypeContext>,
        streams: ComponentStreamTable,
    ) -> Self {
        Self {
            ty,
            context,
            callback: Arc::new(move |store, arguments| {
                callback(store, arguments).map(|value| (value, None))
            }),
            state: Arc::new(Mutex::new(FunctionState::default())),
            resources,
            streams,
            native_async: None,
            native_lowered: None,
        }
    }

    /// Returns the validated component function type.
    #[must_use]
    pub const fn function_type(&self) -> &ComponentFunctionType {
        &self.ty
    }

    /// Compares the structural signature, including async, with a WIT function.
    /// Resource lifetime and nominal identity remain enforced by runtime transfers.
    #[must_use]
    pub fn matches_wit_function(&self, document: &WitDocument, function: &WitFunction) -> bool {
        wit_functions_equivalent(
            &self.context.document,
            &self.context.wit_function(&self.ty),
            document,
            function,
        )
    }

    /// Creates an owned host resource token for one function parameter.
    ///
    /// This is used by embedders that invoke exported resource-oriented interfaces, such as
    /// `wasi:http/incoming-handler`, where the host supplies the initial owned resources.
    ///
    /// # Errors
    ///
    /// Returns an error when the parameter does not contain exactly one owned resource type.
    pub fn new_owned_argument_payload<T>(
        &self,
        parameter_index: usize,
        payload: Arc<T>,
    ) -> Result<CanonicalValue, ComponentExecutionError>
    where
        T: Any + Send + Sync,
    {
        let parameter = self.ty.params.get(parameter_index).ok_or_else(|| {
            resource_error(format!(
                "component parameter {parameter_index} does not exist"
            ))
        })?;
        let resource =
            nested_owned_resource_type(&self.context, convert_value_to_wit(parameter.1), 0)?;
        let token = self
            .resources
            .new_host_transfer(resource, HostResourcePayload(payload))?;
        Ok(CanonicalValue::Own(token))
    }

    /// Drains a readable stream endpoint owned by this function's component instance.
    pub fn drain_stream_argument(
        &self,
        value: &CanonicalValue,
        limit: usize,
    ) -> Result<Vec<Option<CanonicalValue>>, ComponentExecutionError> {
        let CanonicalValue::Stream(handle) = value else {
            return Err(resource_error("expected a component stream handle"));
        };
        self.streams.host_drain(*handle, limit)
    }

    /// Resolves a returned resource token to its typed host payload.
    pub fn resource<T>(&self, value: &CanonicalValue) -> Result<Arc<T>, ComponentExecutionError>
    where
        T: Any + Send + Sync + 'static,
    {
        let handle = match value {
            CanonicalValue::Own(handle) | CanonicalValue::Borrow(handle) => *handle,
            _ => return Err(resource_error("expected a component resource handle")),
        };
        self.resources
            .host_payload(handle, matches!(value, CanonicalValue::Borrow(_)))?
            .0
            .downcast::<T>()
            .map_err(|_| resource_error("component resource has the wrong host payload type"))
    }

    /// Calls the function and returns an explicit post-return token.
    ///
    /// # Errors
    ///
    /// Returns an error for value mismatch, a pending prior call, resource misuse, or a trap.
    pub fn call(
        &self,
        store: &mut Store,
        arguments: &[CanonicalValue],
    ) -> Result<ComponentCall, ComponentExecutionError> {
        let activation = self.reserve(store)?;
        self.call_reserved(store, arguments, activation)
    }

    fn reserve(&self, store: &Store) -> Result<FunctionActivation, ComponentExecutionError> {
        {
            let mut state = self.state.lock().map_err(|_| {
                ComponentExecutionError::new(
                    ComponentExecutionErrorKind::PostReturn,
                    "component function state lock is poisoned",
                )
            })?;
            if state.pending != 0 {
                return Err(ComponentExecutionError::new(
                    ComponentExecutionErrorKind::PostReturn,
                    "post-return must finish before this function can be called again",
                ));
            }
            let store_id = store.continuation_identity();
            if state
                .active_store
                .as_ref()
                .is_some_and(|current| self.ty.async_ || !Arc::ptr_eq(current, &store_id))
            {
                return Err(ComponentExecutionError::new(
                    ComponentExecutionErrorKind::PostReturn,
                    "component function call is already active",
                ));
            }
            state.active_store = Some(store_id);
            state.active_calls += 1;
        }
        Ok(FunctionActivation {
            state: self.state.clone(),
        })
    }

    fn call_reserved(
        &self,
        store: &mut Store,
        arguments: &[CanonicalValue],
        _activation: FunctionActivation,
    ) -> Result<ComponentCall, ComponentExecutionError> {
        let scope = self.resources.begin_scope()?;
        let scope_guard = ResourceScopeGuard {
            resources: self.resources.clone(),
            scope: Some(scope),
        };
        let arguments =
            prepare_arguments(&self.context, &self.resources, &self.ty, arguments, scope)?;
        let loans = self.resources.collect_loans(&arguments)?;
        let (value, post_return) = (self.callback)(store, &arguments)?;
        if post_return.is_some() {
            self.state
                .lock()
                .map_err(|_| {
                    ComponentExecutionError::new(
                        ComponentExecutionErrorKind::PostReturn,
                        "component function state lock is poisoned",
                    )
                })?
                .pending += 1;
        }
        let scope = scope_guard.release();
        Ok(ComponentCall {
            loans,
            value,
            post_return,
            state: self.state.clone(),
            resources: self.resources.clone(),
            scope: Some(scope),
            finished: false,
        })
    }

    /// Calls this component function asynchronously and completes post-return before returning.
    pub fn call_async(
        &self,
        executor: &AsyncExecutor,
        store: Store,
        arguments: Vec<CanonicalValue>,
    ) -> Result<ComponentAsyncCall, ComponentAsyncStartError> {
        let activation = match self.reserve(&store) {
            Ok(activation) => activation,
            Err(error) => {
                return Err(ComponentAsyncStartError {
                    store: Box::new(store),
                    error,
                });
            }
        };
        let function = self.clone();
        let inner = executor.execute(store, move |store| {
            Ok(function
                .call_reserved(store, &arguments, activation)
                .and_then(|call| call.finish(store)))
        });
        Ok(ComponentAsyncCall { inner })
    }
}

/// Scheduling failure that returns ownership of a Component call's Store.
#[derive(Debug)]
pub struct ComponentAsyncStartError {
    store: Box<Store>,
    error: ComponentExecutionError,
}

impl ComponentAsyncStartError {
    /// Borrows the Store that was not scheduled.
    #[must_use]
    pub fn store(&self) -> &Store {
        self.store.as_ref()
    }

    /// Borrows the scheduling diagnostic.
    #[must_use]
    pub const fn error(&self) -> &ComponentExecutionError {
        &self.error
    }

    /// Separates the unscheduled Store and diagnostic.
    #[must_use]
    pub fn into_parts(self) -> (Store, ComponentExecutionError) {
        (*self.store, self.error)
    }
}

impl fmt::Display for ComponentAsyncStartError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "component async call was not scheduled: {}",
            self.error
        )
    }
}

impl std::error::Error for ComponentAsyncStartError {}

/// Result of a component call whose post-return phase is explicit.
pub struct ComponentCall {
    loans: Vec<Arc<loans::ResourceLoan>>,
    value: Option<CanonicalValue>,
    post_return: Option<PendingPostReturn>,
    state: Arc<Mutex<FunctionState>>,
    resources: ComponentResourceTable,
    scope: Option<u64>,
    finished: bool,
}

impl fmt::Debug for ComponentCall {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ComponentCall")
            .field("value", &self.value)
            .field("requires_post_return", &self.post_return.is_some())
            .finish_non_exhaustive()
    }
}

impl Drop for ComponentCall {
    fn drop(&mut self) {
        if !self.finished && self.post_return.is_none() {
            if let Some(scope) = self.scope.take() {
                let _ = self.resources.end_scope(scope);
            }
        }
    }
}

impl ComponentCall {
    /// Returns the lifted result value.
    #[must_use]
    pub const fn value(&self) -> Option<&CanonicalValue> {
        self.value.as_ref()
    }

    /// Returns whether a guest post-return callback is pending.
    #[must_use]
    pub const fn requires_post_return(&self) -> bool {
        self.post_return.is_some()
    }

    /// Executes post-return, ends the borrow scope, and returns the owned result.
    ///
    /// # Errors
    ///
    /// Returns a Core trap or resource lifecycle error.
    pub fn finish(
        mut self,
        store: &mut Store,
    ) -> Result<Option<CanonicalValue>, ComponentExecutionError> {
        if let Some(post_return) = self.post_return.take() {
            let _post_return_guard = post_return::Guard::enter(
                post_return.task.clone(),
                store,
                Some(post_return.context),
            )?;
            let _reset = PendingReset {
                state: self.state.clone(),
            };
            if let Err(trap) = post_return.function.call(store, &post_return.arguments) {
                post_return
                    .poisoned
                    .store(true, std::sync::atomic::Ordering::Release);
                return Err(trap.into());
            }
        }
        if let Some(scope) = self.scope.take() {
            self.resources.end_scope(scope)?;
        }
        self.finished = true;
        self.loans.clear();
        Ok(self.value.take())
    }
}

/// Future for an asynchronous Component export invocation.
#[derive(Debug)]
pub struct ComponentAsyncCall {
    inner: AsyncCall<Result<Option<CanonicalValue>, ComponentExecutionError>>,
}

impl ComponentAsyncCall {
    /// Requests cooperative cancellation of the active Component call.
    pub fn cancel(&self) {
        self.inner.cancel();
    }

    /// Returns a thread-safe cancellation handle for this call's Store.
    #[must_use]
    pub fn cancellation_handle(&self) -> CancellationHandle {
        self.inner.cancellation_handle()
    }

    /// Returns whether execution has produced an outcome.
    #[must_use]
    pub fn is_finished(&self) -> bool {
        self.inner.is_finished()
    }

    /// Blocks until the Component call and its post-return phase finish.
    #[must_use]
    pub fn wait(self) -> ComponentAsyncOutcome {
        ComponentAsyncOutcome::from_runtime(self.inner.wait())
    }
}

impl Future for ComponentAsyncCall {
    type Output = ComponentAsyncOutcome;

    fn poll(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Self::Output> {
        Pin::new(&mut self.inner)
            .poll(context)
            .map(ComponentAsyncOutcome::from_runtime)
    }
}

/// Store and typed result returned by an asynchronous Component export invocation.
#[derive(Debug)]
pub struct ComponentAsyncOutcome {
    store: Store,
    result: Result<Option<CanonicalValue>, ComponentExecutionError>,
}

impl ComponentAsyncOutcome {
    fn from_runtime(
        outcome: wasmd_runtime::AsyncOutcome<
            Result<Option<CanonicalValue>, ComponentExecutionError>,
        >,
    ) -> Self {
        let (store, result) = outcome.into_parts();
        Self {
            store,
            result: result.unwrap_or_else(|trap| Err(trap.into())),
        }
    }

    /// Borrows the returned Store.
    #[must_use]
    pub const fn store(&self) -> &Store {
        &self.store
    }

    /// Mutably borrows the returned Store.
    #[must_use]
    pub const fn store_mut(&mut self) -> &mut Store {
        &mut self.store
    }

    /// Borrows the Component result.
    pub const fn result(&self) -> &Result<Option<CanonicalValue>, ComponentExecutionError> {
        &self.result
    }

    /// Separates the returned Store and Component result.
    pub fn into_parts(
        self,
    ) -> (
        Store,
        Result<Option<CanonicalValue>, ComponentExecutionError>,
    ) {
        (self.store, self.result)
    }
}

/// Generational resource handle visible at the component boundary.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct ComponentResourceHandle(pub u32);

#[derive(Clone)]
struct HostResourcePayload(Arc<dyn Any + Send + Sync>);

impl fmt::Debug for HostResourcePayload {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("HostResourcePayload(..)")
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ResourceKind {
    Owned,
    Borrowed { owner: u32, scope: u64 },
}

#[derive(Clone, Debug)]
struct ResourceObject {
    loan: Option<Arc<loans::ResourceLoan>>,
    nominal: u64,
    representation: u32,
    destructor: Option<FunctionHandle>,
    host: Option<HostResourcePayload>,
}

#[derive(Clone, Debug, Default)]
struct ResourceUniverseInner {
    contract_resources: HashMap<u64, String>,
    next_token: u32,
    next_nominal: u64,
    transfers: HashMap<u32, ResourceObject>,
}

#[derive(Clone, Debug, Default)]
struct ResourceUniverse(Arc<Mutex<ResourceUniverseInner>>);

impl ResourceUniverse {
    fn export(&self, object: ResourceObject) -> Result<u32, ComponentExecutionError> {
        const TOKEN_BIT: u32 = 1 << 31;
        let mut inner = self
            .0
            .lock()
            .map_err(|_| resource_error("resource transfer registry lock is poisoned"))?;
        if inner.transfers.len() >= 1 << 20 {
            return Err(resource_error("resource transfer registry is full"));
        }
        let sequence = inner.next_token & !TOKEN_BIT;
        inner.next_token = inner.next_token.wrapping_add(1);
        let token = TOKEN_BIT | sequence;
        if inner.transfers.insert(token, object).is_some() {
            return Err(resource_error("resource transfer token collision"));
        }
        Ok(token)
    }

    fn import(&self, token: u32) -> Result<ResourceObject, ComponentExecutionError> {
        self.0
            .lock()
            .map_err(|_| resource_error("resource transfer registry lock is poisoned"))?
            .transfers
            .remove(&token)
            .ok_or_else(|| resource_error("stale or unknown resource transfer token"))
    }

    fn contains(&self, token: u32) -> Result<bool, ComponentExecutionError> {
        Ok(self
            .0
            .lock()
            .map_err(|_| resource_error("resource transfer registry lock is poisoned"))?
            .transfers
            .contains_key(&token))
    }

    fn fresh_nominal(&self) -> Result<u64, ComponentExecutionError> {
        let mut inner = self
            .0
            .lock()
            .map_err(|_| resource_error("resource transfer registry lock is poisoned"))?;
        inner.next_nominal = inner
            .next_nominal
            .checked_add(1)
            .ok_or_else(|| resource_error("resource nominal identity exhausted"))?;
        Ok(inner.next_nominal)
    }
}

#[derive(Clone, Debug)]
struct ResourceEntry {
    resource: u32,
    object: ResourceObject,
    generation: u16,
    kind: ResourceKind,
}

#[derive(Clone, Debug)]
struct ResourceTableInner {
    sealed_bindings: std::collections::HashSet<u32>,
    import_scope: u64,
    guest_table: std::sync::Weak<Mutex<WaitableSetInner>>,
    entries: Vec<Option<ResourceEntry>>,
    generations: Vec<u16>,
    free: Vec<usize>,
    bindings: HashMap<u32, u64>,
    transient_borrows: HashMap<u32, usize>,
    next_scope: u64,
    max_handles: usize,
}

/// Per-component table enforcing resource ownership and borrow scopes.
#[derive(Clone, Debug)]
pub struct ComponentResourceTable {
    inner: Arc<Mutex<ResourceTableInner>>,
    universe: ResourceUniverse,
}

impl Default for ComponentResourceTable {
    fn default() -> Self {
        Self::new(65_536)
    }
}

impl ComponentResourceTable {
    /// Creates a bounded empty resource table.
    #[must_use]
    pub fn new(max_handles: usize) -> Self {
        Self::with_universe(max_handles, ResourceUniverse::default())
    }

    fn with_universe(max_handles: usize, universe: ResourceUniverse) -> Self {
        Self {
            inner: Arc::new(Mutex::new(ResourceTableInner {
                sealed_bindings: std::collections::HashSet::new(),
                import_scope: 0,
                guest_table: std::sync::Weak::new(),
                entries: Vec::new(),
                generations: Vec::new(),
                free: Vec::new(),
                bindings: HashMap::new(),
                transient_borrows: HashMap::new(),
                next_scope: 1,
                max_handles: max_handles.min(1 << 20),
            })),
            universe,
        }
    }

    /// Inserts a newly owned representation.
    pub fn insert_owned(
        &self,
        resource: u32,
        representation: u32,
    ) -> Result<ComponentResourceHandle, ComponentExecutionError> {
        let object = self.new_local_object(resource, representation, None)?;
        self.insert_object(resource, object, ResourceKind::Owned)
    }

    /// Creates a dynamically scoped borrowed handle.
    pub fn borrow(
        &self,
        owner: ComponentResourceHandle,
        scope: u64,
    ) -> Result<ComponentResourceHandle, ComponentExecutionError> {
        let (resource, representation) = {
            let inner = self.lock()?;
            let entry = get_entry(&inner, owner)?;
            if entry.kind != ResourceKind::Owned {
                return Err(resource_error("only owned handles can be borrowed"));
            }
            (entry.resource, entry.object.clone())
        };
        self.insert_object(
            resource,
            representation,
            ResourceKind::Borrowed {
                owner: owner.0,
                scope,
            },
        )
    }

    /// Returns the underlying `i32` representation after checking resource identity.
    pub fn representation(
        &self,
        resource: u32,
        handle: ComponentResourceHandle,
    ) -> Result<u32, ComponentExecutionError> {
        let inner = self.lock()?;
        let entry = get_entry(&inner, handle)?;
        if entry.resource != resource {
            return Err(resource_error("resource handle has the wrong nominal type"));
        }
        Ok(entry.object.representation)
    }

    /// Removes an owned handle and returns its representation.
    pub fn remove_owned(
        &self,
        resource: u32,
        handle: ComponentResourceHandle,
    ) -> Result<u32, ComponentExecutionError> {
        let mut inner = self.lock()?;
        let index = handle_index(handle)?;
        let entry = inner
            .entries
            .get(index)
            .and_then(Option::as_ref)
            .ok_or_else(|| resource_error("stale or unknown resource handle"))?
            .clone();
        if encode_handle(index, entry.generation)? != handle || entry.resource != resource {
            return Err(resource_error(
                "stale handle or wrong nominal resource type",
            ));
        }
        if entry.kind != ResourceKind::Owned {
            return Err(resource_error("borrowed handles cannot be dropped"));
        }
        if inner.entries.iter().flatten().any(|candidate| {
            matches!(candidate.kind, ResourceKind::Borrowed { owner, .. } if owner == handle.0)
        }) || inner.transient_borrows.contains_key(&handle.0)
        {
            return Err(resource_error("owned handle is still borrowed"));
        }
        inner.entries[index] = None;
        inner.generations[index] = inner.generations[index].wrapping_add(1).max(1);
        inner.free.push(index);
        drop(inner);
        self.forget_guest_resource_index(index)?;
        Ok(entry.object.representation)
    }

    /// Starts a dynamic borrow scope.
    pub fn begin_scope(&self) -> Result<u64, ComponentExecutionError> {
        let mut inner = self.lock()?;
        let scope = inner.next_scope;
        inner.next_scope = inner
            .next_scope
            .checked_add(1)
            .ok_or_else(|| resource_error("resource borrow scope counter overflow"))?;
        Ok(scope)
    }

    /// Invalidates every borrowed handle created in the scope.
    pub fn end_scope(&self, scope: u64) -> Result<(), ComponentExecutionError> {
        let mut inner = self.lock()?;
        let mut removed = Vec::new();
        let mut retired = Vec::new();
        for index in 0..inner.entries.len() {
            if inner.entries[index]
                .as_ref()
                .is_some_and(|entry| matches!(entry.kind, ResourceKind::Borrowed { scope: entry_scope, .. } if entry_scope == scope))
            {
                retired.push(inner.entries[index].take());
                inner.generations[index] = inner.generations[index].wrapping_add(1).max(1);
                inner.free.push(index);
                removed.push(index);
            }
        }
        drop(inner);
        for index in removed {
            self.forget_guest_resource_index(index)?;
        }
        drop(retired);
        Ok(())
    }

    fn insert_object(
        &self,
        resource: u32,
        object: ResourceObject,
        kind: ResourceKind,
    ) -> Result<ComponentResourceHandle, ComponentExecutionError> {
        let mut inner = self.lock()?;
        let index = inner.free.pop().unwrap_or(inner.entries.len());
        if index >= inner.max_handles {
            return Err(resource_error("component resource table is full"));
        }
        if index == inner.entries.len() {
            inner.entries.push(None);
            inner.generations.push(1);
        }
        let generation = inner.generations[index];
        inner.entries[index] = Some(ResourceEntry {
            resource,
            object,
            generation,
            kind,
        });
        encode_handle(index, generation)
    }

    fn insert_owned_guest_with_destructor(
        &self,
        resource: u32,
        representation: u32,
        destructor: Option<FunctionHandle>,
    ) -> Result<u32, ComponentExecutionError> {
        let object = self.new_local_object(resource, representation, destructor)?;
        let handle = self.insert_object(resource, object, ResourceKind::Owned)?;
        let index = handle_index(handle)?;
        self.expose_guest_resource(index)
    }

    fn representation_guest(
        &self,
        resource: u32,
        handle: u32,
    ) -> Result<u32, ComponentExecutionError> {
        let index = self.resolve_guest_resource(handle)?;
        let inner = self.lock()?;
        let entry = inner
            .entries
            .get(index)
            .and_then(Option::as_ref)
            .ok_or_else(|| resource_error("stale or unknown resource handle"))?;
        if entry.resource != resource {
            return Err(resource_error("resource handle has the wrong nominal type"));
        }
        Ok(entry.object.representation)
    }

    fn remove_owned_guest_object(
        &self,
        resource: u32,
        handle: u32,
        allow_import_alias: bool,
    ) -> Result<ResourceObject, ComponentExecutionError> {
        let index = self.resolve_guest_resource(handle)?;
        let mut inner = self.lock()?;
        let entry = inner
            .entries
            .get(index)
            .and_then(Option::as_ref)
            .ok_or_else(|| resource_error("stale or unknown resource handle"))?
            .clone();
        if entry.resource != resource && !allow_import_alias {
            return Err(resource_error("resource handle has the wrong nominal type"));
        }
        if entry.kind != ResourceKind::Owned {
            return Err(resource_error("borrowed handles cannot be dropped"));
        }
        let encoded = encode_handle(index, entry.generation)?;
        if inner.entries.iter().flatten().any(|candidate| {
            matches!(candidate.kind, ResourceKind::Borrowed { owner, .. } if owner == encoded.0)
        }) || inner.transient_borrows.contains_key(&encoded.0)
        {
            return Err(resource_error("owned handle is still borrowed"));
        }
        inner.entries[index] = None;
        inner.generations[index] = inner.generations[index].wrapping_add(1).max(1);
        inner.free.push(index);
        drop(inner);
        self.remove_guest_resource(handle)?;
        Ok(entry.object)
    }

    fn export_guest_handle(
        &self,
        resource: u32,
        handle: u32,
        owned: bool,
        allow_import_alias: bool,
    ) -> Result<u32, ComponentExecutionError> {
        let object = if owned {
            self.remove_owned_guest_object(resource, handle, allow_import_alias)?
        } else {
            let (owner_handle, mut object) = {
                let index = self.resolve_guest_resource(handle)?;
                let inner = self.lock()?;
                let entry = inner
                    .entries
                    .get(index)
                    .and_then(Option::as_ref)
                    .ok_or_else(|| resource_error("stale or unknown resource handle"))?;
                let generation = entry.generation;
                let object = entry.object.clone();
                if entry.resource != resource && !allow_import_alias {
                    return Err(resource_error("resource handle has the wrong nominal type"));
                }
                (encode_handle(index, generation)?, object)
            };
            // Keep an explicit dynamic borrow in the caller's table while the
            // lowered component call is active. This prevents a later `own<T>`
            // argument in the same call from moving the resource out from under
            // an earlier `borrow<T>` argument.
            let mut inner = self.lock()?;
            *inner.transient_borrows.entry(owner_handle.0).or_default() += 1;
            drop(inner);
            object.loan = Some(Arc::new(loans::ResourceLoan {
                resources: self.clone(),
                owner: owner_handle.0,
                parent: object.loan.take(),
            }));
            object
        };
        self.universe.export(object)
    }

    fn import_guest_handle(
        &self,
        resource: u32,
        token: u32,
        owned: bool,
    ) -> Result<u32, ComponentExecutionError> {
        let object = self.universe.import(token)?;
        let resource = self.bind_imported_resource(resource, object.nominal)?;
        let kind = if owned {
            ResourceKind::Owned
        } else {
            ResourceKind::Borrowed {
                owner: 0,
                scope: self.lock()?.import_scope,
            }
        };
        let handle = self.insert_object(resource, object, kind)?;
        let index = handle_index(handle)?;
        self.expose_guest_resource(index)
    }

    fn is_transfer(&self, token: u32) -> Result<bool, ComponentExecutionError> {
        self.universe.contains(token)
    }

    // Host exports may be invoked directly, without a canon lower that would
    // otherwise check the nominal type while importing the transfer token.
    fn checked_transfer(&self, resource: u32, token: u32) -> Result<bool, ComponentExecutionError> {
        let nominal = self
            .universe
            .0
            .lock()
            .map_err(|_| resource_error("resource transfer registry lock is poisoned"))?
            .transfers
            .get(&token)
            .map(|object| object.nominal);
        let Some(nominal) = nominal else {
            return Ok(false);
        };
        let inner = self.lock()?;
        if inner.sealed_bindings.contains(&resource)
            && inner.bindings.get(&resource) != Some(&nominal)
        {
            return Err(resource_error("resource handle has the wrong nominal type"));
        }
        Ok(true)
    }

    fn validate_handle(
        &self,
        handle: ComponentResourceHandle,
    ) -> Result<(), ComponentExecutionError> {
        let inner = self.lock()?;
        get_entry(&inner, handle)?;
        Ok(())
    }

    fn import_defined_borrow(
        &self,
        resource: u32,
        handle: u32,
    ) -> Result<u32, ComponentExecutionError> {
        if self.is_transfer(handle)? {
            let object = self.universe.import(handle)?;
            if self
                .lock()?
                .bindings
                .get(&resource)
                .is_some_and(|nominal| *nominal != object.nominal)
            {
                return Err(resource_error("borrow has the wrong nominal resource type"));
            }
            return Ok(object.representation);
        }
        self.representation(resource, ComponentResourceHandle(handle))
    }

    fn new_local_object(
        &self,
        resource: u32,
        representation: u32,
        destructor: Option<FunctionHandle>,
    ) -> Result<ResourceObject, ComponentExecutionError> {
        let nominal = {
            let inner = self.lock()?;
            inner.bindings.get(&resource).copied()
        };
        let nominal = if let Some(nominal) = nominal {
            nominal
        } else {
            let nominal = self.universe.fresh_nominal()?;
            self.lock()?.bindings.insert(resource, nominal);
            nominal
        };
        Ok(ResourceObject {
            loan: None,
            nominal,
            representation,
            destructor,
            host: None,
        })
    }

    fn bind_imported_resource(
        &self,
        hint: u32,
        nominal: u64,
    ) -> Result<u32, ComponentExecutionError> {
        let mut inner = self.lock()?;
        if inner
            .bindings
            .get(&hint)
            .is_none_or(|bound| *bound == nominal)
        {
            inner.bindings.insert(hint, nominal);
            return Ok(hint);
        }
        if inner.sealed_bindings.contains(&hint) {
            return Err(resource_error("resource handle has the wrong nominal type"));
        }
        if let Some((resource, _)) = inner.bindings.iter().find(|(_, bound)| **bound == nominal) {
            return Ok(*resource);
        }
        let resource = (0..u32::MAX)
            .find(|candidate| !inner.bindings.contains_key(candidate))
            .ok_or_else(|| resource_error("resource nominal binding space is exhausted"))?;
        inner.bindings.insert(resource, nominal);
        Ok(resource)
    }

    fn prepare_borrow(
        &self,
        resource: u32,
        handle: ComponentResourceHandle,
        scope: u64,
    ) -> Result<ComponentResourceHandle, ComponentExecutionError> {
        let kind = {
            let inner = self.lock()?;
            let entry = get_entry(&inner, handle)?;
            if entry.resource != resource {
                return Err(resource_error("borrow has the wrong nominal resource type"));
            }
            entry.kind
        };
        match kind {
            ResourceKind::Owned => self.borrow(handle, scope),
            ResourceKind::Borrowed {
                scope: entry_scope, ..
            } if entry_scope == scope => Ok(handle),
            ResourceKind::Borrowed { .. } => {
                Err(resource_error("borrowed handle escaped its dynamic scope"))
            }
        }
    }

    fn new_host_transfer(
        &self,
        resource: u32,
        payload: HostResourcePayload,
    ) -> Result<u32, ComponentExecutionError> {
        let mut object = self.new_local_object(resource, 0, None)?;
        object.host = Some(payload);
        self.universe.export(object)
    }

    fn host_payload(
        &self,
        handle: u32,
        borrowed: bool,
    ) -> Result<HostResourcePayload, ComponentExecutionError> {
        // Direct host invocations can borrow the same owned transfer token many
        // times. Guest transfers carry a scoped loan and are consumed once.
        if borrowed {
            let universe = self
                .universe
                .0
                .lock()
                .map_err(|_| resource_error("resource transfer registry lock is poisoned"))?;
            if let Some(object) = universe
                .transfers
                .get(&handle)
                .filter(|object| object.loan.is_none())
            {
                return object
                    .host
                    .clone()
                    .ok_or_else(|| resource_error("resource has no host payload"));
            }
        }
        if self.universe.contains(handle)? {
            return self
                .universe
                .import(handle)?
                .host
                .ok_or_else(|| resource_error("resource has no host payload"));
        }
        let inner = self.lock()?;
        get_entry(&inner, ComponentResourceHandle(handle))?
            .object
            .host
            .clone()
            .ok_or_else(|| resource_error("resource has no host payload"))
    }

    fn lock(
        &self,
    ) -> Result<std::sync::MutexGuard<'_, ResourceTableInner>, ComponentExecutionError> {
        self.inner
            .lock()
            .map_err(|_| resource_error("component resource table lock is poisoned"))
    }
}

/// Resource access supplied to contextual component host functions.
#[derive(Clone)]
pub struct ComponentHostContext {
    resources: ComponentResourceTable,
    futures: ComponentFutureTable,
    streams: ComponentStreamTable,
    types: Arc<TypeContext>,
    function: ComponentFunctionType,
}

impl fmt::Debug for ComponentHostContext {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("ComponentHostContext(..)")
    }
}

impl ComponentHostContext {
    /// Retains a transferred readable future in a host resource.
    ///
    /// # Errors
    /// Returns an error for an unknown handle or a non-readable endpoint.
    pub fn take_readable_future(
        &self,
        value: &CanonicalValue,
    ) -> Result<ComponentReadableFuture, ComponentExecutionError> {
        let CanonicalValue::Future(handle) = value else {
            return Err(resource_error("expected a component future handle"));
        };
        let entry = self.futures.entry_any(*handle)?;
        if entry.kind != FutureEndKind::Readable {
            return Err(resource_error("host expected a readable future endpoint"));
        }
        Ok(ComponentReadableFuture {
            table: self.futures.clone(),
            handle: *handle,
            ty: entry.ty,
            owned: true,
        })
    }

    /// Retains a transferred readable stream in a host resource until it is read,
    /// returned to the guest, or dropped.
    ///
    /// # Errors
    /// Returns an error for an unknown handle or a non-readable endpoint.
    pub fn take_readable_stream(
        &self,
        value: &CanonicalValue,
    ) -> Result<ComponentReadableStream, ComponentExecutionError> {
        let CanonicalValue::Stream(handle) = value else {
            return Err(resource_error("expected a component stream handle"));
        };
        self.streams.own_readable(*handle)
    }

    /// Creates a readable `future<T>` result endpoint which is already backed by `value`.
    pub fn new_ready_future_result(
        &self,
        value: Option<CanonicalValue>,
    ) -> Result<CanonicalValue, ComponentExecutionError> {
        let result = self
            .function
            .result
            .ok_or_else(|| resource_error("host future function has no result"))?;
        let ty = nested_async_type(&self.types, convert_value_to_wit(result), true, 0)?;
        self.validate_host_payload(self.types.future_payload(ty)?, value.as_ref())?;
        let ty = self
            .futures
            .intern_type(async_type_fingerprint(&self.types, ty, true)?)?;
        Ok(CanonicalValue::Future(self.futures.host_ready(ty, value)?))
    }

    /// Creates a closed readable `stream<T>` result endpoint containing `values`.
    pub fn new_ready_stream_result(
        &self,
        values: Vec<Option<CanonicalValue>>,
    ) -> Result<CanonicalValue, ComponentExecutionError> {
        let result = self
            .function
            .result
            .ok_or_else(|| resource_error("host stream function has no result"))?;
        let ty = nested_async_type(&self.types, convert_value_to_wit(result), false, 0)?;
        let payload = self.types.stream_payload(ty)?;
        for value in &values {
            self.validate_host_payload(payload, value.as_ref())?;
        }
        let ty = self
            .streams
            .intern_type(async_type_fingerprint(&self.types, ty, false)?)?;
        Ok(CanonicalValue::Stream(self.streams.host_ready(ty, values)?))
    }

    /// Drains a readable stream argument that has already been produced by the guest.
    pub fn drain_stream(
        &self,
        value: &CanonicalValue,
        limit: usize,
    ) -> Result<Vec<Option<CanonicalValue>>, ComponentExecutionError> {
        let CanonicalValue::Stream(handle) = value else {
            return Err(resource_error("expected a component stream handle"));
        };
        self.streams.host_drain(*handle, limit)
    }

    /// Creates an owned host resource matching the function's direct result type.
    pub fn new_owned_result<T>(
        &self,
        payload: Arc<T>,
    ) -> Result<CanonicalValue, ComponentExecutionError>
    where
        T: Any + Send + Sync + 'static,
    {
        let result = self
            .function
            .result
            .ok_or_else(|| resource_error("host resource function has no result"))?;
        let resource = direct_resource_type(&self.types, convert_value_to_wit(result), true)?;
        let token = self
            .resources
            .new_host_transfer(resource, HostResourcePayload(payload))?;
        Ok(CanonicalValue::Own(token))
    }

    /// Creates an owned host resource found anywhere in the function's result type.
    pub fn new_owned_result_payload<T>(
        &self,
        payload: Arc<T>,
    ) -> Result<CanonicalValue, ComponentExecutionError>
    where
        T: Any + Send + Sync + 'static,
    {
        let result = self
            .function
            .result
            .ok_or_else(|| resource_error("host resource function has no result"))?;
        let resource = nested_owned_resource_type(&self.types, convert_value_to_wit(result), 0)?;
        let token = self
            .resources
            .new_host_transfer(resource, HostResourcePayload(payload))?;
        Ok(CanonicalValue::Own(token))
    }

    /// Creates a typed owned handle for one element of a tuple returned directly
    /// or in the success arm of a result, for example a TCP stream pair.
    ///
    /// # Errors
    /// Returns an error if the selected element is not an owned resource.
    pub fn new_owned_result_tuple_element<T>(
        &self,
        index: usize,
        payload: Arc<T>,
    ) -> Result<CanonicalValue, ComponentExecutionError>
    where
        T: Any + Send + Sync + 'static,
    {
        let result = self
            .function
            .result
            .ok_or_else(|| resource_error("host resource function has no result"))?;
        let mut ty = convert_value_to_wit(result);
        for _ in 0..100 {
            let WitType::Id(id) = ty else { break };
            match wit_definition(&self.types, id)? {
                WitTypeDefinitionKind::Alias(inner)
                | WitTypeDefinitionKind::Result {
                    ok: Some(inner), ..
                } => ty = *inner,
                WitTypeDefinitionKind::Tuple(elements) => {
                    let element = elements
                        .get(index)
                        .ok_or_else(|| resource_error("host tuple result index out of bounds"))?;
                    let resource = direct_resource_type(&self.types, *element, true)?;
                    let token = self
                        .resources
                        .new_host_transfer(resource, HostResourcePayload(payload))?;
                    return Ok(CanonicalValue::Own(token));
                }
                _ => break,
            }
        }
        Err(resource_error(
            "host resource function does not return a tuple",
        ))
    }

    /// Resolves a borrowed or owned canonical handle to its typed host payload.
    pub fn resource<T>(&self, value: &CanonicalValue) -> Result<Arc<T>, ComponentExecutionError>
    where
        T: Any + Send + Sync + 'static,
    {
        let handle = match value {
            CanonicalValue::Own(handle) | CanonicalValue::Borrow(handle) => *handle,
            _ => return Err(resource_error("expected a component resource handle")),
        };
        self.resources
            .host_payload(handle, matches!(value, CanonicalValue::Borrow(_)))?
            .0
            .downcast::<T>()
            .map_err(|_| resource_error("component resource has the wrong host payload type"))
    }
}

fn nested_async_type(
    context: &TypeContext,
    ty: WitType,
    future: bool,
    depth: u32,
) -> Result<u32, ComponentExecutionError> {
    if depth >= 100 {
        return Err(resource_error("nested host async result is too deep"));
    }
    let WitType::Id(id) = ty else {
        return Err(resource_error(
            "host function result contains no async handle",
        ));
    };
    match wit_definition(context, id)? {
        WitTypeDefinitionKind::Future(_) if future => Ok(id.0 as u32),
        WitTypeDefinitionKind::Stream(_) if !future => Ok(id.0 as u32),
        WitTypeDefinitionKind::Alias(ty)
        | WitTypeDefinitionKind::Option(ty)
        | WitTypeDefinitionKind::List(ty)
        | WitTypeDefinitionKind::FixedLengthList(ty, _)
        | WitTypeDefinitionKind::Result { ok: Some(ty), .. }
        | WitTypeDefinitionKind::Result { err: Some(ty), .. } => {
            nested_async_type(context, *ty, future, depth + 1)
        }
        WitTypeDefinitionKind::Tuple(types) => types
            .iter()
            .find_map(|ty| nested_async_type(context, *ty, future, depth + 1).ok())
            .ok_or_else(|| resource_error("host function result contains no async handle")),
        WitTypeDefinitionKind::Record(fields) => fields
            .iter()
            .find_map(|field| nested_async_type(context, field.ty, future, depth + 1).ok())
            .ok_or_else(|| resource_error("host function result contains no async handle")),
        _ => Err(resource_error(
            "host function result contains no async handle",
        )),
    }
}

fn async_type_fingerprint(
    context: &TypeContext,
    ty: u32,
    future: bool,
) -> Result<String, ComponentExecutionError> {
    let definition = context
        .document
        .types
        .get(index(ty)?)
        .ok_or_else(|| invalid_index("component async type", ty))?;
    let payload = match &definition.kind {
        WitTypeDefinitionKind::Future(payload) if future => payload,
        WitTypeDefinitionKind::Stream(payload) if !future => payload,
        _ => {
            return Err(resource_error(if future {
                "component type is not a future"
            } else {
                "component type is not a stream"
            }));
        }
    };
    let mut fingerprint = if future {
        "future(".to_owned()
    } else {
        "stream(".to_owned()
    };
    if let Some(payload) = payload {
        fingerprint_wit_type(context, *payload, &mut fingerprint, &mut Vec::new())?;
    }
    fingerprint.push(')');
    Ok(fingerprint)
}

#[allow(clippy::too_many_lines)]
fn fingerprint_wit_type(
    context: &TypeContext,
    ty: WitType,
    output: &mut String,
    stack: &mut Vec<WitTypeId>,
) -> Result<(), ComponentExecutionError> {
    use std::fmt::Write as _;

    if stack.len() >= 100 || output.len() > 1_048_576 {
        return Err(resource_error(
            "async payload type exceeds fingerprint limits",
        ));
    }

    let WitType::Id(id) = ty else {
        output.push_str(ty.as_str());
        return Ok(());
    };
    if stack.contains(&id) {
        return Err(resource_error(
            "recursive async payload type is unsupported",
        ));
    }
    stack.push(id);
    let definition = wit_definition(context, id)?;
    match definition {
        WitTypeDefinitionKind::Record(fields) => {
            output.push_str("record{");
            for field in fields {
                write!(output, "{}:", field.name).expect("writing to String cannot fail");
                fingerprint_wit_type(context, field.ty, output, stack)?;
                output.push(';');
            }
            output.push('}');
        }
        WitTypeDefinitionKind::Resource => {
            let nominal = context.nominal(id.0 as u32).map_err(|_| {
                ComponentExecutionError::new(
                    ComponentExecutionErrorKind::Unsupported,
                    "resource-bearing async payload has an unbound nominal identity",
                )
            })?;
            write!(output, "resource#{nominal}").expect("writing to String cannot fail");
        }
        WitTypeDefinitionKind::Own(resource) | WitTypeDefinitionKind::Borrow(resource) => {
            output.push_str(if matches!(definition, WitTypeDefinitionKind::Own(_)) {
                "own("
            } else {
                "borrow("
            });
            fingerprint_wit_type(context, WitType::Id(*resource), output, stack)?;
            output.push(')');
        }
        WitTypeDefinitionKind::Flags(names) | WitTypeDefinitionKind::Enum(names) => {
            output.push_str(definition.as_str());
            output.push('[');
            for name in names {
                output.push_str(name);
                output.push(';');
            }
            output.push(']');
        }
        WitTypeDefinitionKind::Tuple(types) => {
            output.push_str("tuple(");
            for ty in types {
                fingerprint_wit_type(context, *ty, output, stack)?;
                output.push(';');
            }
            output.push(')');
        }
        WitTypeDefinitionKind::Variant(cases) => {
            output.push_str("variant{");
            for case in cases {
                write!(output, "{}:", case.name).expect("writing to String cannot fail");
                if let Some(ty) = case.ty {
                    fingerprint_wit_type(context, ty, output, stack)?;
                }
                output.push(';');
            }
            output.push('}');
        }
        WitTypeDefinitionKind::Option(ty) | WitTypeDefinitionKind::List(ty) => {
            output.push_str(definition.as_str());
            output.push('(');
            fingerprint_wit_type(context, *ty, output, stack)?;
            output.push(')');
        }
        WitTypeDefinitionKind::Result { ok, err } => {
            output.push_str("result(");
            if let Some(ty) = ok {
                fingerprint_wit_type(context, *ty, output, stack)?;
            }
            output.push(',');
            if let Some(ty) = err {
                fingerprint_wit_type(context, *ty, output, stack)?;
            }
            output.push(')');
        }
        WitTypeDefinitionKind::Map(key, value) => {
            output.push_str("map(");
            fingerprint_wit_type(context, *key, output, stack)?;
            output.push(',');
            fingerprint_wit_type(context, *value, output, stack)?;
            output.push(')');
        }
        WitTypeDefinitionKind::FixedLengthList(ty, length) => {
            write!(output, "fixed-list[{length}](").expect("writing to String cannot fail");
            fingerprint_wit_type(context, *ty, output, stack)?;
            output.push(')');
        }
        WitTypeDefinitionKind::Future(payload) | WitTypeDefinitionKind::Stream(payload) => {
            output.push_str(definition.as_str());
            output.push('(');
            if let Some(ty) = payload {
                fingerprint_wit_type(context, *ty, output, stack)?;
            }
            output.push(')');
        }
        WitTypeDefinitionKind::Alias(ty) => {
            fingerprint_wit_type(context, *ty, output, stack)?;
        }
        _ => return Err(resource_error("unsupported async payload type")),
    }
    stack.pop();
    Ok(())
}

fn encode_handle(
    index: usize,
    generation: u16,
) -> Result<ComponentResourceHandle, ComponentExecutionError> {
    let index = u32::try_from(index).map_err(|_| resource_error("resource index overflow"))?;
    if index >= (1 << 20) {
        return Err(resource_error("resource index exceeds handle encoding"));
    }
    Ok(ComponentResourceHandle(
        (u32::from(generation & 0x0fff) << 20) | index,
    ))
}

fn handle_index(handle: ComponentResourceHandle) -> Result<usize, ComponentExecutionError> {
    usize::try_from(handle.0 & 0x000f_ffff)
        .map_err(|_| resource_error("resource handle index overflow"))
}

fn guest_handle_index(handle: u32) -> Result<usize, ComponentExecutionError> {
    let index = handle
        .checked_sub(1)
        .ok_or_else(|| resource_error("stale or unknown resource handle"))?;
    usize::try_from(index).map_err(|_| resource_error("resource handle index overflow"))
}

fn get_entry(
    inner: &ResourceTableInner,
    handle: ComponentResourceHandle,
) -> Result<&ResourceEntry, ComponentExecutionError> {
    let index = handle_index(handle)?;
    let entry = inner
        .entries
        .get(index)
        .and_then(Option::as_ref)
        .ok_or_else(|| resource_error("stale or unknown resource handle"))?;
    if encode_handle(index, entry.generation)? != handle {
        return Err(resource_error("stale resource handle generation"));
    }
    Ok(entry)
}

fn resource_error(message: impl Into<String>) -> ComponentExecutionError {
    ComponentExecutionError::new(ComponentExecutionErrorKind::Resource, message)
}

fn component_host_trap(error: ComponentExecutionError) -> Trap {
    error
        .process_exit_status()
        .map_or_else(|| Trap::Host(error.to_string()), Trap::ProcessExit)
}

fn prepare_arguments(
    context: &TypeContext,
    resources: &ComponentResourceTable,
    ty: &ComponentFunctionType,
    arguments: &[CanonicalValue],
    scope: u64,
) -> Result<Vec<CanonicalValue>, ComponentExecutionError> {
    if ty.params.len() != arguments.len() {
        return Err(canonical_message(format!(
            "expected {} component arguments, got {}",
            ty.params.len(),
            arguments.len()
        )));
    }
    ty.params
        .iter()
        .zip(arguments)
        .map(|((_, ty), value)| {
            prepare_value(context, resources, convert_value_to_wit(*ty), value, scope)
        })
        .collect()
}

#[allow(clippy::too_many_lines)]
fn prepare_value(
    context: &TypeContext,
    resources: &ComponentResourceTable,
    ty: WitType,
    value: &CanonicalValue,
    scope: u64,
) -> Result<CanonicalValue, ComponentExecutionError> {
    let WitType::Id(id) = ty else {
        return Ok(value.clone());
    };
    Ok(match (wit_definition(context, id)?, value) {
        (WitTypeDefinitionKind::Alias(ty), value) => {
            prepare_value(context, resources, *ty, value, scope)?
        }
        (WitTypeDefinitionKind::Own(resource), CanonicalValue::Own(handle)) => {
            let resource = context.resource_identity(resource.0 as u32)?;
            if resources.checked_transfer(resource, *handle)? {
                return Ok(value.clone());
            }
            resources.representation(resource, ComponentResourceHandle(*handle))?;
            value.clone()
        }
        (
            WitTypeDefinitionKind::Borrow(resource),
            CanonicalValue::Borrow(handle) | CanonicalValue::Own(handle),
        ) => {
            let resource = context.resource_identity(resource.0 as u32)?;
            if resources.checked_transfer(resource, *handle)? {
                return Ok(CanonicalValue::Borrow(*handle));
            }
            let borrowed =
                resources.prepare_borrow(resource, ComponentResourceHandle(*handle), scope)?;
            CanonicalValue::Borrow(borrowed.0)
        }
        (WitTypeDefinitionKind::Record(fields), CanonicalValue::Record(values)) => {
            let mut prepared = Vec::with_capacity(values.len());
            for (field, (name, value)) in fields.iter().zip(values) {
                prepared.push((
                    name.clone(),
                    prepare_value(context, resources, field.ty, value, scope)?,
                ));
            }
            CanonicalValue::Record(prepared)
        }
        (WitTypeDefinitionKind::Tuple(types), CanonicalValue::Tuple(values)) => {
            CanonicalValue::Tuple(
                types
                    .iter()
                    .zip(values)
                    .map(|(ty, value)| prepare_value(context, resources, *ty, value, scope))
                    .collect::<Result<_, _>>()?,
            )
        }
        (WitTypeDefinitionKind::Variant(cases), CanonicalValue::Variant { case, payload }) => {
            let selected = cases
                .iter()
                .find(|candidate| candidate.name == *case)
                .ok_or_else(|| canonical_message("unknown variant case"))?;
            CanonicalValue::Variant {
                case: case.clone(),
                payload: match (selected.ty, payload.as_deref()) {
                    (Some(ty), Some(value)) => Some(Box::new(prepare_value(
                        context, resources, ty, value, scope,
                    )?)),
                    (None, None) => None,
                    _ => return Err(canonical_message("variant payload mismatch")),
                },
            }
        }
        (WitTypeDefinitionKind::Option(ty), CanonicalValue::Option(value)) => {
            CanonicalValue::Option(
                value
                    .as_deref()
                    .map(|value| prepare_value(context, resources, *ty, value, scope))
                    .transpose()?
                    .map(Box::new),
            )
        }
        (
            WitTypeDefinitionKind::Result { ok, err },
            CanonicalValue::Result { ok: is_ok, payload },
        ) => {
            let payload_ty = if *is_ok { *ok } else { *err };
            CanonicalValue::Result {
                ok: *is_ok,
                payload: match (payload_ty, payload.as_deref()) {
                    (Some(ty), Some(value)) => Some(Box::new(prepare_value(
                        context, resources, ty, value, scope,
                    )?)),
                    (None, None) => None,
                    _ => return Err(canonical_message("result payload mismatch")),
                },
            }
        }
        (WitTypeDefinitionKind::List(ty), CanonicalValue::List(values))
        | (WitTypeDefinitionKind::FixedLengthList(ty, _), CanonicalValue::List(values)) => {
            CanonicalValue::List(
                values
                    .iter()
                    .map(|value| prepare_value(context, resources, *ty, value, scope))
                    .collect::<Result<_, _>>()?,
            )
        }
        (WitTypeDefinitionKind::Map(key, item), CanonicalValue::Map(values)) => {
            CanonicalValue::Map(
                values
                    .iter()
                    .map(|(key_value, item_value)| {
                        Ok((
                            prepare_value(context, resources, *key, key_value, scope)?,
                            prepare_value(context, resources, *item, item_value, scope)?,
                        ))
                    })
                    .collect::<Result<_, ComponentExecutionError>>()?,
            )
        }
        _ => value.clone(),
    })
}

#[derive(Clone, Copy)]
enum ResourceTransferDirection {
    GuestToComponent,
    ComponentToGuest,
}

fn transfer_resource_value(
    context: &TypeContext,
    resources: &ComponentResourceTable,
    ty: WitType,
    value: &CanonicalValue,
    direction: ResourceTransferDirection,
) -> Result<CanonicalValue, ComponentExecutionError> {
    if !canonical_value_has_resource(value, 0) {
        return transfer_resource_value_inner(context, resources, ty, value, direction);
    }
    let mut transaction = ResourceTransferTransaction::new(resources)?;
    let result = transfer_resource_value_inner(context, resources, ty, value, direction);
    if result.is_ok() {
        transaction.commit();
    }
    result
}

fn canonical_value_has_resource(value: &CanonicalValue, depth: usize) -> bool {
    if depth > 100 {
        return true;
    }
    match value {
        CanonicalValue::Own(_) | CanonicalValue::Borrow(_) => true,
        CanonicalValue::List(values) | CanonicalValue::Tuple(values) => values
            .iter()
            .any(|value| canonical_value_has_resource(value, depth + 1)),
        CanonicalValue::Record(values) => values
            .iter()
            .any(|(_, value)| canonical_value_has_resource(value, depth + 1)),
        CanonicalValue::Option(value)
        | CanonicalValue::Result { payload: value, .. }
        | CanonicalValue::Variant { payload: value, .. } => value
            .as_deref()
            .is_some_and(|value| canonical_value_has_resource(value, depth + 1)),
        CanonicalValue::Map(values) => values.iter().any(|(key, value)| {
            canonical_value_has_resource(key, depth + 1)
                || canonical_value_has_resource(value, depth + 1)
        }),
        _ => false,
    }
}

fn transfer_resource_value_inner(
    context: &TypeContext,
    resources: &ComponentResourceTable,
    ty: WitType,
    value: &CanonicalValue,
    direction: ResourceTransferDirection,
) -> Result<CanonicalValue, ComponentExecutionError> {
    let WitType::Id(id) = ty else {
        return Ok(value.clone());
    };
    Ok(match (wit_definition(context, id)?, value) {
        (WitTypeDefinitionKind::Alias(ty), value) => {
            transfer_resource_value_inner(context, resources, *ty, value, direction)?
        }
        (WitTypeDefinitionKind::Own(resource), CanonicalValue::Own(handle)) => {
            let resource_index = resource.0 as u32;
            CanonicalValue::Own(transfer_handle(
                resources,
                context.resource_in(resources, resource_index)?,
                *handle,
                true,
                context.resource_allows_alias(resource_index)?,
                direction,
            )?)
        }
        (WitTypeDefinitionKind::Borrow(resource), CanonicalValue::Borrow(handle)) => {
            let resource_index = resource.0 as u32;
            if matches!(direction, ResourceTransferDirection::ComponentToGuest)
                && context.resource_defined(resource_index)?
            {
                return Ok(CanonicalValue::Borrow(resources.import_defined_borrow(
                    context.resource_in(resources, resource_index)?,
                    *handle,
                )?));
            }
            CanonicalValue::Borrow(transfer_handle(
                resources,
                context.resource_in(resources, resource_index)?,
                *handle,
                false,
                context.resource_allows_alias(resource_index)?,
                direction,
            )?)
        }
        (WitTypeDefinitionKind::Record(fields), CanonicalValue::Record(values)) => {
            CanonicalValue::Record(
                fields
                    .iter()
                    .zip(values)
                    .map(|(field, (name, value))| {
                        Ok((
                            name.clone(),
                            transfer_resource_value_inner(
                                context, resources, field.ty, value, direction,
                            )?,
                        ))
                    })
                    .collect::<Result<_, ComponentExecutionError>>()?,
            )
        }
        (WitTypeDefinitionKind::Tuple(types), CanonicalValue::Tuple(values)) => {
            CanonicalValue::Tuple(
                types
                    .iter()
                    .zip(values)
                    .map(|(ty, value)| {
                        transfer_resource_value_inner(context, resources, *ty, value, direction)
                    })
                    .collect::<Result<_, _>>()?,
            )
        }
        (WitTypeDefinitionKind::Variant(cases), CanonicalValue::Variant { case, payload }) => {
            let selected = cases
                .iter()
                .find(|candidate| candidate.name == *case)
                .ok_or_else(|| canonical_message("unknown variant case"))?;
            CanonicalValue::Variant {
                case: case.clone(),
                payload: match (selected.ty, payload.as_deref()) {
                    (Some(ty), Some(value)) => Some(Box::new(transfer_resource_value_inner(
                        context, resources, ty, value, direction,
                    )?)),
                    (None, None) => None,
                    _ => return Err(canonical_message("variant payload mismatch")),
                },
            }
        }
        (WitTypeDefinitionKind::Option(ty), CanonicalValue::Option(value)) => {
            CanonicalValue::Option(
                value
                    .as_deref()
                    .map(|value| {
                        transfer_resource_value_inner(context, resources, *ty, value, direction)
                    })
                    .transpose()?
                    .map(Box::new),
            )
        }
        (
            WitTypeDefinitionKind::Result { ok, err },
            CanonicalValue::Result { ok: is_ok, payload },
        ) => {
            let payload_ty = if *is_ok { *ok } else { *err };
            CanonicalValue::Result {
                ok: *is_ok,
                payload: match (payload_ty, payload.as_deref()) {
                    (Some(ty), Some(value)) => Some(Box::new(transfer_resource_value_inner(
                        context, resources, ty, value, direction,
                    )?)),
                    (None, None) => None,
                    _ => return Err(canonical_message("result payload mismatch")),
                },
            }
        }
        (WitTypeDefinitionKind::List(ty), CanonicalValue::List(values))
        | (WitTypeDefinitionKind::FixedLengthList(ty, _), CanonicalValue::List(values)) => {
            CanonicalValue::List(
                values
                    .iter()
                    .map(|value| {
                        transfer_resource_value_inner(context, resources, *ty, value, direction)
                    })
                    .collect::<Result<_, _>>()?,
            )
        }
        (WitTypeDefinitionKind::Map(key, item), CanonicalValue::Map(values)) => {
            CanonicalValue::Map(
                values
                    .iter()
                    .map(|(key_value, item_value)| {
                        Ok((
                            transfer_resource_value_inner(
                                context, resources, *key, key_value, direction,
                            )?,
                            transfer_resource_value_inner(
                                context, resources, *item, item_value, direction,
                            )?,
                        ))
                    })
                    .collect::<Result<_, ComponentExecutionError>>()?,
            )
        }
        _ => value.clone(),
    })
}

struct ResourceTransferTransaction<'a> {
    resources: &'a ComponentResourceTable,
    table: Option<ResourceTableInner>,
    universe: Option<ResourceUniverseInner>,
    guest: Option<handles::GuestHandles>,
    committed: bool,
}

impl<'a> ResourceTransferTransaction<'a> {
    fn new(resources: &'a ComponentResourceTable) -> Result<Self, ComponentExecutionError> {
        let table = resources.lock()?.clone();
        let universe = resources
            .universe
            .0
            .lock()
            .map_err(|_| resource_error("resource transfer registry lock is poisoned"))?
            .clone();
        let guest = resources.snapshot_guest_handles()?;
        Ok(Self {
            resources,
            table: Some(table),
            universe: Some(universe),
            guest,
            committed: false,
        })
    }

    fn commit(&mut self) {
        self.committed = true;
        self.table = None;
        self.universe = None;
        self.guest = None;
    }
}

impl Drop for ResourceTransferTransaction<'_> {
    fn drop(&mut self) {
        if self.committed {
            return;
        }
        if let Some(snapshot) = self.table.take() {
            *self
                .resources
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = snapshot;
        }
        if let Some(snapshot) = self.universe.take() {
            *self
                .resources
                .universe
                .0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = snapshot;
        }
        self.resources.restore_guest_handles(self.guest.take());
    }
}

fn transfer_handle(
    resources: &ComponentResourceTable,
    resource: u32,
    handle: u32,
    owned: bool,
    allow_import_alias: bool,
    direction: ResourceTransferDirection,
) -> Result<u32, ComponentExecutionError> {
    match direction {
        ResourceTransferDirection::GuestToComponent => {
            resources.export_guest_handle(resource, handle, owned, allow_import_alias)
        }
        ResourceTransferDirection::ComponentToGuest if resources.is_transfer(handle)? => {
            resources.import_guest_handle(resource, handle, owned)
        }
        ResourceTransferDirection::ComponentToGuest => {
            if allow_import_alias {
                resources.validate_handle(ComponentResourceHandle(handle))?;
            } else {
                resources.representation(resource, ComponentResourceHandle(handle))?;
            }
            let index = handle_index(ComponentResourceHandle(handle))?;
            resources.expose_guest_resource(index)
        }
    }
}

const FUTURE_BLOCKED: u32 = u32::MAX;

#[derive(Clone, Default)]
struct AsyncEventSignal(Arc<(Mutex<u64>, Condvar)>);

impl AsyncEventSignal {
    fn notify(&self) {
        if let Ok(mut generation) = self.0.0.lock() {
            *generation = generation.wrapping_add(1);
            self.0.1.notify_all();
        }
    }

    fn generation(&self) -> Result<u64, ComponentExecutionError> {
        self.0
            .0
            .lock()
            .map(|generation| *generation)
            .map_err(|_| resource_error("async event signal lock is poisoned"))
    }

    fn wait(&self, observed: u64) -> Result<(), ComponentExecutionError> {
        let generation = self
            .0
            .0
            .lock()
            .map_err(|_| resource_error("async event signal lock is poisoned"))?;
        if *generation == observed {
            let (_generation, _timeout) = self
                .0
                .1
                .wait_timeout(generation, Duration::from_millis(10))
                .map_err(|_| resource_error("async event signal lock is poisoned"))?;
        }
        Ok(())
    }
}

/// Completion code produced by a canonical future operation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum ComponentFutureStatus {
    /// The value was transferred successfully.
    Completed = 0,
    /// The opposite endpoint was dropped before transfer.
    Dropped = 1,
    /// The pending operation was cancelled.
    Cancelled = 2,
    /// The asynchronous operation is waiting for its opposite endpoint.
    Blocked = FUTURE_BLOCKED,
}

impl ComponentFutureStatus {
    /// Returns the Canonical ABI status code.
    #[must_use]
    pub const fn code(self) -> u32 {
        self as u32
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum FutureEndKind {
    Readable,
    Writable,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum FutureEndState {
    Idle,
    Copying,
    Done,
}

#[derive(Clone)]
struct PendingFutureRead {
    resources: ComponentResourceTable,
    context: Arc<TypeContext>,
    options: AdapterOptions,
    memory: Option<MemoryHandle>,
    pointer: u64,
    payload: Option<WitType>,
}

#[derive(Clone)]
enum PendingFutureCopy {
    Read(PendingFutureRead),
    Write(StreamValues),
}

struct FutureSharedState {
    pending_owner: std::sync::Weak<Mutex<WaitableSetInner>>,
    readable: FutureEndState,
    writable: FutureEndState,
    readable_dropped: bool,
    writable_dropped: bool,
    readable_event: Option<ComponentFutureStatus>,
    writable_event: Option<ComponentFutureStatus>,
    pending: Option<PendingFutureCopy>,
}

struct FutureShared {
    state: Mutex<FutureSharedState>,
}

impl FutureSharedState {
    fn take_event(&mut self, kind: FutureEndKind) -> Option<ComponentFutureStatus> {
        let (event, endpoint) = match kind {
            FutureEndKind::Readable => (&mut self.readable_event, &mut self.readable),
            FutureEndKind::Writable => (&mut self.writable_event, &mut self.writable),
        };
        let status = event.take()?;
        *endpoint = FutureEndState::Done;
        Some(status)
    }
}

#[derive(Clone)]
struct FutureEntry {
    ty: u32,
    kind: FutureEndKind,
    generation: u16,
    shared: Arc<FutureShared>,
}

#[derive(Default)]
struct FutureTableInner {
    entries: Vec<Option<FutureEntry>>,
    generations: Vec<u16>,
    free: Vec<usize>,
    structural_types: HashMap<String, u32>,
}

/// Per-component bounded table for canonical `future<T>` endpoints.
#[derive(Clone)]
pub struct ComponentFutureTable {
    inner: Arc<Mutex<FutureTableInner>>,
    signal: AsyncEventSignal,
}

impl Default for ComponentFutureTable {
    fn default() -> Self {
        Self::with_signal(AsyncEventSignal::default())
    }
}

impl fmt::Debug for ComponentFutureTable {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("ComponentFutureTable(..)")
    }
}

impl ComponentFutureTable {
    const MAX_HANDLES: usize = 65_536;

    fn with_signal(signal: AsyncEventSignal) -> Self {
        Self {
            inner: Arc::new(Mutex::new(FutureTableInner::default())),
            signal,
        }
    }

    fn intern_type(&self, fingerprint: String) -> Result<u32, ComponentExecutionError> {
        let mut inner = self.lock()?;
        if let Some(ty) = inner.structural_types.get(&fingerprint) {
            return Ok(*ty);
        }
        let ordinal = u32::try_from(inner.structural_types.len())
            .map_err(|_| resource_error("component future type registry is full"))?;
        let ty = u32::MAX
            .checked_sub(ordinal)
            .ok_or_else(|| resource_error("component future type registry is full"))?;
        inner.structural_types.insert(fingerprint, ty);
        Ok(ty)
    }

    fn new_pair(&self, ty: u32) -> Result<u64, ComponentExecutionError> {
        let shared = Arc::new(FutureShared {
            state: Mutex::new(FutureSharedState {
                pending_owner: std::sync::Weak::new(),
                readable: FutureEndState::Idle,
                writable: FutureEndState::Idle,
                readable_dropped: false,
                writable_dropped: false,
                readable_event: None,
                writable_event: None,
                pending: None,
            }),
        });
        let readable = self.insert(ty, FutureEndKind::Readable, shared.clone())?;
        let writable = match self.insert(ty, FutureEndKind::Writable, shared) {
            Ok(handle) => handle,
            Err(error) => {
                let _ = self.remove(readable, ty, FutureEndKind::Readable);
                return Err(error);
            }
        };
        Ok(u64::from(readable) | (u64::from(writable) << 32))
    }

    fn host_ready(
        &self,
        ty: u32,
        value: Option<CanonicalValue>,
    ) -> Result<u32, ComponentExecutionError> {
        let pair = self.new_pair(ty)?;
        let readable = pair as u32;
        let writable = (pair >> 32) as u32;
        let entry = self.entry(writable, ty, FutureEndKind::Writable)?;
        {
            let mut state = entry
                .shared
                .state
                .lock()
                .map_err(|_| resource_error("component future state lock is poisoned"))?;
            state.pending = Some(PendingFutureCopy::Write(value.into()));
            state.writable = FutureEndState::Done;
            state.writable_dropped = true;
        }
        self.remove(writable, ty, FutureEndKind::Writable)?;
        self.signal.notify();
        Ok(readable)
    }

    fn insert(
        &self,
        ty: u32,
        kind: FutureEndKind,
        shared: Arc<FutureShared>,
    ) -> Result<u32, ComponentExecutionError> {
        let mut inner = self.lock()?;
        let index = inner.free.pop().unwrap_or(inner.entries.len());
        if index >= Self::MAX_HANDLES || index >= (1 << 17) {
            return Err(resource_error("component future table is full"));
        }
        if index == inner.entries.len() {
            inner.entries.push(None);
            inner.generations.push(0);
        }
        let generation = inner.generations[index];
        inner.entries[index] = Some(FutureEntry {
            ty,
            kind,
            generation,
            shared,
        });
        encode_future_handle(index, generation)
    }

    fn entry(
        &self,
        handle: u32,
        ty: u32,
        kind: FutureEndKind,
    ) -> Result<FutureEntry, ComponentExecutionError> {
        let entry = self.entry_any(handle)?;
        if entry.ty != ty || entry.kind != kind {
            return Err(resource_error(
                "future handle has the wrong endpoint or type",
            ));
        }
        Ok(entry)
    }

    fn entry_any(&self, handle: u32) -> Result<FutureEntry, ComponentExecutionError> {
        let inner = self.lock()?;
        let index = future_handle_index(handle)?;
        let entry = inner
            .entries
            .get(index)
            .and_then(Option::as_ref)
            .ok_or_else(|| resource_error("stale or unknown future handle"))?;
        if encode_future_handle(index, entry.generation)? != handle {
            return Err(resource_error("stale future handle generation"));
        }
        Ok(entry.clone())
    }

    fn remove(
        &self,
        handle: u32,
        ty: u32,
        kind: FutureEndKind,
    ) -> Result<FutureEntry, ComponentExecutionError> {
        let mut inner = self.lock()?;
        let index = future_handle_index(handle)?;
        let entry = inner
            .entries
            .get(index)
            .and_then(Option::as_ref)
            .ok_or_else(|| resource_error("stale or unknown future handle"))?
            .clone();
        if encode_future_handle(index, entry.generation)? != handle
            || entry.ty != ty
            || entry.kind != kind
        {
            return Err(resource_error(
                "stale future handle or endpoint type mismatch",
            ));
        }
        inner.entries[index] = None;
        if inner.generations[index] < 0x01ff {
            inner.generations[index] += 1;
            inner.free.push(index);
        }
        Ok(entry)
    }

    fn read(
        &self,
        store: &mut Store,
        handle: u32,
        ty: u32,
        pending_read: PendingFutureRead,
        async_: bool,
    ) -> Result<ComponentFutureStatus, ComponentExecutionError> {
        let entry = self.entry(handle, ty, FutureEndKind::Readable)?;
        let pending_write = {
            let mut state = entry
                .shared
                .state
                .lock()
                .map_err(|_| resource_error("component future state lock is poisoned"))?;
            if state.readable != FutureEndState::Idle {
                return Err(resource_error(if state.readable == FutureEndState::Done {
                    "cannot read from future after previous read succeeded"
                } else {
                    "cannot have concurrent operations active on a future/stream"
                }));
            }
            match state.pending.take() {
                Some(PendingFutureCopy::Write(value)) => value,
                Some(pending) => {
                    state.pending = Some(pending);
                    return Err(resource_error("future already has a pending reader"));
                }
                None if state.writable_dropped => {
                    state.readable_event = None;
                    state.readable = FutureEndState::Done;
                    return Ok(ComponentFutureStatus::Dropped);
                }
                None => {
                    if !async_ {
                        return Err(ComponentExecutionError::new(
                            ComponentExecutionErrorKind::Unsupported,
                            "blocking canonical future.read requires the M17.5 scheduler",
                        ));
                    }
                    state.readable = FutureEndState::Copying;
                    state.pending = Some(PendingFutureCopy::Read(pending_read));
                    return Ok(ComponentFutureStatus::Blocked);
                }
            }
        };
        let result = pending_write
            .prefix(1)
            .and_then(|values| store_future_payload(store, &pending_read, values[0].as_ref()))
            .map(|()| ComponentFutureStatus::Completed);
        let mut state = entry
            .shared
            .state
            .lock()
            .map_err(|_| resource_error("component future state lock is poisoned"))?;
        match result {
            Ok(status) => {
                state.readable = FutureEndState::Done;
                if !state.writable_dropped {
                    state.writable_event = Some(ComponentFutureStatus::Completed);
                }
                self.signal.notify();
                Ok(status)
            }
            Err(error) => {
                state.pending = Some(PendingFutureCopy::Write(pending_write));
                Err(error)
            }
        }
    }

    fn write(
        &self,
        store: &mut Store,
        handle: u32,
        ty: u32,
        value: impl Into<StreamValues>,
        async_: bool,
    ) -> Result<ComponentFutureStatus, ComponentExecutionError> {
        let value = value.into();
        let entry = self.entry(handle, ty, FutureEndKind::Writable)?;
        let pending_read = {
            let mut state = entry
                .shared
                .state
                .lock()
                .map_err(|_| resource_error("component future state lock is poisoned"))?;
            if state.writable != FutureEndState::Idle {
                return Err(resource_error(if state.writable == FutureEndState::Done {
                    "cannot write to future after previous write succeeded or readable end dropped"
                } else {
                    "cannot have concurrent operations active on a future/stream"
                }));
            }
            match state.pending.take() {
                Some(PendingFutureCopy::Read(read)) => Some(read),
                Some(pending) => {
                    state.pending = Some(pending);
                    return Err(resource_error("future already has a pending writer"));
                }
                None if state.readable_dropped => {
                    state.writable_event = None;
                    state.writable = FutureEndState::Done;
                    return Ok(ComponentFutureStatus::Dropped);
                }
                None => {
                    if !async_ {
                        return Err(ComponentExecutionError::new(
                            ComponentExecutionErrorKind::Unsupported,
                            "blocking canonical future.write requires the M17.5 scheduler",
                        ));
                    }
                    state.writable = FutureEndState::Copying;
                    state.pending = Some(PendingFutureCopy::Write(value));
                    return Ok(ComponentFutureStatus::Blocked);
                }
            }
        };
        let pending_read = pending_read.expect("pending future read");
        let result = value
            .prefix(1)
            .and_then(|values| store_future_payload(store, &pending_read, values[0].as_ref()))
            .map(|()| ComponentFutureStatus::Completed);
        let mut state = entry
            .shared
            .state
            .lock()
            .map_err(|_| resource_error("component future state lock is poisoned"))?;
        match result {
            Ok(status) => {
                state.writable = FutureEndState::Done;
                state.readable_event = Some(ComponentFutureStatus::Completed);
                self.signal.notify();
                Ok(status)
            }
            Err(error) => {
                state.pending = Some(PendingFutureCopy::Read(pending_read));
                Err(error)
            }
        }
    }

    fn cancel(
        &self,
        handle: u32,
        ty: u32,
        kind: FutureEndKind,
    ) -> Result<ComponentFutureStatus, ComponentExecutionError> {
        let entry = self.entry(handle, ty, kind)?;
        let mut state = entry
            .shared
            .state
            .lock()
            .map_err(|_| resource_error("component future state lock is poisoned"))?;
        let endpoint = match kind {
            FutureEndKind::Readable => state.readable,
            FutureEndKind::Writable => state.writable,
        };
        if endpoint != FutureEndState::Copying {
            return Err(resource_error(
                "future endpoint has no pending operation to cancel",
            ));
        }
        if let Some(status) = state.take_event(kind) {
            return Ok(status);
        }
        let expected = match kind {
            FutureEndKind::Readable => matches!(state.pending, Some(PendingFutureCopy::Read(_))),
            FutureEndKind::Writable => matches!(state.pending, Some(PendingFutureCopy::Write(_))),
        };
        if !expected {
            return Err(resource_error(
                "future pending operation belongs to the opposite endpoint",
            ));
        }
        state.pending = None;
        *match kind {
            FutureEndKind::Readable => &mut state.readable,
            FutureEndKind::Writable => &mut state.writable,
        } = FutureEndState::Idle;
        Ok(ComponentFutureStatus::Cancelled)
    }

    fn drop_end(
        &self,
        handle: u32,
        ty: u32,
        kind: FutureEndKind,
    ) -> Result<(), ComponentExecutionError> {
        let entry = self.entry(handle, ty, kind)?;
        {
            let mut state = entry
                .shared
                .state
                .lock()
                .map_err(|_| resource_error("component future state lock is poisoned"))?;
            let endpoint = match kind {
                FutureEndKind::Readable => state.readable,
                FutureEndKind::Writable => state.writable,
            };
            if endpoint == FutureEndState::Copying {
                return Err(resource_error(
                    "future endpoint cannot be dropped while copying",
                ));
            }
            if kind == FutureEndKind::Writable && endpoint != FutureEndState::Done {
                return Err(resource_error(
                    "cannot drop future write end without first writing a value",
                ));
            }
            match kind {
                FutureEndKind::Readable => {
                    state.readable = FutureEndState::Done;
                    state.readable_dropped = true;
                    if !state.writable_dropped && state.writable != FutureEndState::Done {
                        state.pending = None;
                        // A completed future still delivers its value when its reader drops.
                        state
                            .writable_event
                            .get_or_insert(ComponentFutureStatus::Dropped);
                        self.signal.notify();
                    }
                }
                FutureEndKind::Writable => state.writable_dropped = true,
            }
        }
        self.remove(handle, ty, kind)?;
        Ok(())
    }

    /// Takes the pending copy or peer-drop notification for a future end.
    pub fn take_ready(
        &self,
        handle: u32,
    ) -> Result<Option<ComponentFutureStatus>, ComponentExecutionError> {
        let entry = self.entry_any(handle)?;
        let mut state = entry
            .shared
            .state
            .lock()
            .map_err(|_| resource_error("component future state lock is poisoned"))?;
        Ok(state.take_event(entry.kind))
    }

    /// Returns the number of currently live readable and writable endpoints.
    pub fn live_handle_count(&self) -> Result<usize, ComponentExecutionError> {
        Ok(self
            .lock()?
            .entries
            .iter()
            .filter(|entry| entry.is_some())
            .count())
    }

    fn lock(&self) -> Result<std::sync::MutexGuard<'_, FutureTableInner>, ComponentExecutionError> {
        self.inner
            .lock()
            .map_err(|_| resource_error("component future table lock is poisoned"))
    }
}

fn encode_future_handle(index: usize, generation: u16) -> Result<u32, ComponentExecutionError> {
    let index = u32::try_from(index).map_err(|_| resource_error("future index overflow"))?;
    let slot = index
        .checked_add(1)
        .ok_or_else(|| resource_error("future handle overflow"))?;
    if slot >= (1 << 17) {
        return Err(resource_error("future handle index exceeds encoding"));
    }
    Ok((u32::from(generation & 0x01ff) << 17) | slot)
}

fn future_handle_index(handle: u32) -> Result<usize, ComponentExecutionError> {
    if handle & 0xfc00_0000 != 0 {
        return Err(resource_error("unknown future handle tag"));
    }
    usize::try_from(
        (handle & 0x0001_ffff)
            .checked_sub(1)
            .ok_or_else(|| resource_error("stale or unknown future handle"))?,
    )
    .map_err(|_| resource_error("future handle index overflow"))
}

fn store_future_payload(
    store: &mut Store,
    read: &PendingFutureRead,
    value: Option<&CanonicalValue>,
) -> Result<(), ComponentExecutionError> {
    match (read.payload, value) {
        (None, None) => Ok(()),
        (Some(ty), Some(value)) => store_value(
            &read.context,
            &read.options,
            store,
            read.memory
                .as_ref()
                .ok_or_else(|| canonical_message("future payload requires canonical memory"))?,
            read.pointer,
            ty,
            &transfer_resource_value(
                &read.context,
                &read.resources,
                ty,
                value,
                ResourceTransferDirection::ComponentToGuest,
            )?,
        ),
        _ => Err(canonical_message(
            "future payload presence does not match its type",
        )),
    }
}

const STREAM_HANDLE_TAG: u32 = 0x0400_0000;
const WAITABLE_SET_HANDLE_TAG: u32 = 0x0800_0000;
const COPY_PROGRESS_LIMIT: u32 = 1 << 28;

fn packed_copy_result(
    status: ComponentFutureStatus,
    progress: u32,
) -> Result<u32, ComponentExecutionError> {
    if progress >= COPY_PROGRESS_LIMIT {
        return Err(canonical_message(
            "stream copy progress exceeds the Canonical ABI limit",
        ));
    }
    Ok(status.code() | (progress << 4))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum StreamEndKind {
    Readable,
    Writable,
}

#[derive(Clone)]
struct PendingStreamRead {
    resources: ComponentResourceTable,
    context: Arc<TypeContext>,
    options: AdapterOptions,
    memory: Option<MemoryHandle>,
    pointer: u64,
    capacity: u32,
    payload: Option<WitType>,
}

#[derive(Clone)]
enum PendingStreamCopy {
    Read(PendingStreamRead),
    Write(StreamValues),
}

struct StreamSharedState {
    consumer: Option<host_streams::HostConsumer>,
    producer: Option<host_streams::HostProducer>,
    pending_owner: std::sync::Weak<Mutex<WaitableSetInner>>,
    readable_dropped: bool,
    writable_dropped: bool,
    pending: Option<PendingStreamCopy>,
    readable_event: Option<u32>,
    writable_event: Option<u32>,
    readable: FutureEndState,
    writable: FutureEndState,
    readable_progress: u32,
    writable_progress: u32,
}

struct StreamShared {
    state: Mutex<StreamSharedState>,
}

impl StreamSharedState {
    fn take_event(&mut self, kind: StreamEndKind, cancelling: bool) -> Option<u32> {
        let (event, endpoint, peer_dropped, owns_buffer) = match kind {
            StreamEndKind::Readable => (
                &mut self.readable_event,
                &mut self.readable,
                self.writable_dropped,
                matches!(self.pending, Some(PendingStreamCopy::Read(_))),
            ),
            StreamEndKind::Writable => (
                &mut self.writable_event,
                &mut self.writable,
                self.readable_dropped,
                matches!(self.pending, Some(PendingStreamCopy::Write(_))),
            ),
        };
        let payload = event.take().or_else(|| cancelling.then_some(0))?;
        // Progress is captured while copying. The status is determined at delivery.
        let status = if peer_dropped || payload & 15 == ComponentFutureStatus::Dropped.code() {
            *endpoint = FutureEndState::Done;
            ComponentFutureStatus::Dropped
        } else {
            *endpoint = FutureEndState::Idle;
            if cancelling {
                ComponentFutureStatus::Cancelled
            } else {
                ComponentFutureStatus::Completed
            }
        };
        if owns_buffer {
            self.pending = None;
        }
        Some((payload & !15) | status.code())
    }
}

#[derive(Clone)]
struct StreamEntry {
    ty: u32,
    kind: StreamEndKind,
    generation: u16,
    shared: Arc<StreamShared>,
}

#[derive(Default)]
struct StreamTableInner {
    entries: Vec<Option<StreamEntry>>,
    generations: Vec<u16>,
    free: Vec<usize>,
    structural_types: HashMap<String, u32>,
}

/// Per-component bounded table for canonical `stream<T>` endpoints.
#[derive(Clone)]
pub struct ComponentStreamTable {
    inner: Arc<Mutex<StreamTableInner>>,
    signal: AsyncEventSignal,
}

impl Default for ComponentStreamTable {
    fn default() -> Self {
        Self::with_signal(AsyncEventSignal::default())
    }
}

impl fmt::Debug for ComponentStreamTable {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("ComponentStreamTable(..)")
    }
}

/// A readable endpoint owned by the host. Dropping it releases its stream
/// handle and signals the writer, including when bounded consumption fails.
#[derive(Debug)]
pub struct ComponentReadableStream {
    table: ComponentStreamTable,
    handle: u32,
    ty: u32,
    owned: bool,
}

/// A transferred future that the host may return to the guest. Dropping it
/// closes the readable end and notifies a pending writer.
#[derive(Debug)]
pub struct ComponentReadableFuture {
    table: ComponentFutureTable,
    handle: u32,
    ty: u32,
    owned: bool,
}

impl ComponentReadableFuture {
    /// Transfers this endpoint back to the guest as a canonical result.
    #[must_use]
    pub fn into_value(mut self) -> CanonicalValue {
        self.owned = false;
        CanonicalValue::Future(self.handle)
    }
}

impl Drop for ComponentReadableFuture {
    fn drop(&mut self) {
        if self.owned {
            let _ = self
                .table
                .drop_end(self.handle, self.ty, FutureEndKind::Readable);
        }
    }
}

impl ComponentReadableStream {
    /// Transfers this endpoint back to the guest as a canonical result.
    #[must_use]
    pub fn into_value(mut self) -> CanonicalValue {
        self.owned = false;
        CanonicalValue::Stream(self.handle)
    }

    /// Consumes a completed stream, releasing it on success or failure.
    ///
    /// # Errors
    /// Returns an error if the stream is unready or exceeds the element limit.
    pub fn drain(
        mut self,
        limit: usize,
    ) -> Result<Vec<Option<CanonicalValue>>, ComponentExecutionError> {
        let values = self.table.host_drain(self.handle, limit)?;
        self.owned = false;
        Ok(values)
    }
}

impl Drop for ComponentReadableStream {
    fn drop(&mut self) {
        if self.owned {
            let _ = self
                .table
                .drop_end(self.handle, self.ty, StreamEndKind::Readable);
        }
    }
}

impl ComponentStreamTable {
    fn own_readable(
        &self,
        handle: u32,
    ) -> Result<ComponentReadableStream, ComponentExecutionError> {
        let entry = self.entry_any(handle)?;
        if entry.kind != StreamEndKind::Readable {
            return Err(resource_error("host expected a readable stream endpoint"));
        }
        Ok(ComponentReadableStream {
            table: self.clone(),
            handle,
            ty: entry.ty,
            owned: true,
        })
    }

    const MAX_HANDLES: usize = 65_536;

    fn with_signal(signal: AsyncEventSignal) -> Self {
        Self {
            inner: Arc::new(Mutex::new(StreamTableInner::default())),
            signal,
        }
    }

    fn intern_type(&self, fingerprint: String) -> Result<u32, ComponentExecutionError> {
        let mut inner = self.lock()?;
        if let Some(ty) = inner.structural_types.get(&fingerprint) {
            return Ok(*ty);
        }
        let ordinal = u32::try_from(inner.structural_types.len())
            .map_err(|_| resource_error("component stream type registry is full"))?;
        let ty = u32::MAX
            .checked_sub(ordinal)
            .ok_or_else(|| resource_error("component stream type registry is full"))?;
        inner.structural_types.insert(fingerprint, ty);
        Ok(ty)
    }

    fn new_pair(&self, ty: u32) -> Result<u64, ComponentExecutionError> {
        let shared = Arc::new(StreamShared {
            state: Mutex::new(StreamSharedState {
                consumer: None,
                producer: None,
                pending_owner: std::sync::Weak::new(),
                readable_dropped: false,
                writable_dropped: false,
                pending: None,
                readable_event: None,
                writable_event: None,
                readable: FutureEndState::Idle,
                writable: FutureEndState::Idle,
                readable_progress: 0,
                writable_progress: 0,
            }),
        });
        let readable = self.insert(ty, StreamEndKind::Readable, shared.clone())?;
        let writable = match self.insert(ty, StreamEndKind::Writable, shared) {
            Ok(handle) => handle,
            Err(error) => {
                let _ = self.remove(readable, ty, StreamEndKind::Readable);
                return Err(error);
            }
        };
        Ok(u64::from(readable) | (u64::from(writable) << 32))
    }

    fn host_ready(
        &self,
        ty: u32,
        values: Vec<Option<CanonicalValue>>,
    ) -> Result<u32, ComponentExecutionError> {
        let pair = self.new_pair(ty)?;
        let readable = pair as u32;
        let writable = (pair >> 32) as u32;
        let entry = self.entry(writable, ty, StreamEndKind::Writable)?;
        {
            let mut state = entry
                .shared
                .state
                .lock()
                .map_err(|_| resource_error("component stream state lock is poisoned"))?;
            if values.is_empty() {
                state.readable_event = Some(ComponentFutureStatus::Dropped.code());
            } else {
                state.pending = Some(PendingStreamCopy::Write(values.into()));
            }
            state.writable_dropped = true;
        }
        self.remove(writable, ty, StreamEndKind::Writable)?;
        self.signal.notify();
        Ok(readable)
    }

    fn host_drain(
        &self,
        handle: u32,
        limit: usize,
    ) -> Result<Vec<Option<CanonicalValue>>, ComponentExecutionError> {
        let entry = self.entry_any(handle)?;
        if entry.kind != StreamEndKind::Readable {
            return Err(resource_error("host expected a readable stream endpoint"));
        }
        let mut state = entry
            .shared
            .state
            .lock()
            .map_err(|_| resource_error("component stream state lock is poisoned"))?;
        if state.readable != FutureEndState::Idle {
            return Err(resource_error("host cannot drain a busy or done stream"));
        }
        let values = match state.pending.take() {
            Some(PendingStreamCopy::Write(values)) => values,
            Some(pending) => {
                state.pending = Some(pending);
                return Err(resource_error(
                    "stream body is not ready for host consumption",
                ));
            }
            None if state.writable_dropped => StreamValues::Host(Vec::new()),
            None => return Err(resource_error("stream body producer has not completed")),
        };
        if values.len() > limit {
            state.pending = Some(PendingStreamCopy::Write(values));
            return Err(resource_error("stream body exceeds the configured limit"));
        }
        state.readable_dropped = true;
        if state.writable == FutureEndState::Copying {
            let progress = state
                .writable_progress
                .checked_add(
                    u32::try_from(values.len()).map_err(|_| canonical_range("stream progress"))?,
                )
                .ok_or_else(|| canonical_range("stream progress"))?;
            state.writable_event = Some(packed_copy_result(
                ComponentFutureStatus::Dropped,
                progress,
            )?);
            self.signal.notify();
        }
        drop(state);
        let values = values.prefix(values.len())?;
        self.remove(handle, entry.ty, StreamEndKind::Readable)?;
        Ok(values)
    }

    fn insert(
        &self,
        ty: u32,
        kind: StreamEndKind,
        shared: Arc<StreamShared>,
    ) -> Result<u32, ComponentExecutionError> {
        let mut inner = self.lock()?;
        let index = inner.free.pop().unwrap_or(inner.entries.len());
        if index >= Self::MAX_HANDLES {
            return Err(resource_error("component stream table is full"));
        }
        if index == inner.entries.len() {
            inner.entries.push(None);
            inner.generations.push(0);
        }
        let generation = inner.generations[index];
        inner.entries[index] = Some(StreamEntry {
            ty,
            kind,
            generation,
            shared,
        });
        encode_stream_handle(index, generation)
    }

    fn entry_any(&self, handle: u32) -> Result<StreamEntry, ComponentExecutionError> {
        let inner = self.lock()?;
        let index = stream_handle_index(handle)?;
        let entry = inner
            .entries
            .get(index)
            .and_then(Option::as_ref)
            .ok_or_else(|| resource_error("stale or unknown stream handle"))?;
        if encode_stream_handle(index, entry.generation)? != handle {
            return Err(resource_error("stale stream handle generation"));
        }
        Ok(entry.clone())
    }

    fn entry(
        &self,
        handle: u32,
        ty: u32,
        kind: StreamEndKind,
    ) -> Result<StreamEntry, ComponentExecutionError> {
        let entry = self.entry_any(handle)?;
        if entry.ty != ty || entry.kind != kind {
            return Err(resource_error(
                "stream handle has the wrong endpoint or type",
            ));
        }
        Ok(entry)
    }

    fn remove(
        &self,
        handle: u32,
        ty: u32,
        kind: StreamEndKind,
    ) -> Result<StreamEntry, ComponentExecutionError> {
        let mut inner = self.lock()?;
        let index = stream_handle_index(handle)?;
        let entry = inner
            .entries
            .get(index)
            .and_then(Option::as_ref)
            .ok_or_else(|| resource_error("stale or unknown stream handle"))?
            .clone();
        if encode_stream_handle(index, entry.generation)? != handle
            || entry.ty != ty
            || entry.kind != kind
        {
            return Err(resource_error(
                "stale stream handle or endpoint type mismatch",
            ));
        }
        inner.entries[index] = None;
        if inner.generations[index] < 0x01ff {
            inner.generations[index] += 1;
            inner.free.push(index);
        }
        Ok(entry)
    }

    fn read(
        &self,
        store: &mut Store,
        handle: u32,
        ty: u32,
        read: PendingStreamRead,
        async_: bool,
    ) -> Result<u32, ComponentExecutionError> {
        let entry = self.entry(handle, ty, StreamEndKind::Readable)?;
        let values = {
            let mut state = entry
                .shared
                .state
                .lock()
                .map_err(|_| resource_error("component stream state lock is poisoned"))?;
            if state.readable != FutureEndState::Idle {
                return Err(resource_error(if state.readable == FutureEndState::Done {
                    "cannot read from stream after being notified that the writable end dropped"
                } else {
                    "cannot have concurrent operations active on a future/stream"
                }));
            }
            match state.pending.take() {
                Some(PendingStreamCopy::Write(values)) if values.is_empty() => {
                    if !async_ {
                        state.pending = Some(PendingStreamCopy::Write(values));
                        return Err(ComponentExecutionError::new(
                            ComponentExecutionErrorKind::Unsupported,
                            "blocking stream.read requires resumable Core execution",
                        ));
                    }
                    // A zero-length writer completes first; the reader remains pending.
                    state.writable_event = Some(packed_copy_result(
                        ComponentFutureStatus::Completed,
                        state.writable_progress,
                    )?);
                    state.pending = Some(PendingStreamCopy::Read(read));
                    state.readable = FutureEndState::Copying;
                    state.readable_progress = 0;
                    self.signal.notify();
                    return Ok(FUTURE_BLOCKED);
                }
                Some(PendingStreamCopy::Write(values)) if read.capacity == 0 => {
                    state.pending = Some(PendingStreamCopy::Write(values));
                    return packed_copy_result(ComponentFutureStatus::Completed, 0);
                }
                Some(PendingStreamCopy::Write(values)) => values,
                Some(pending) => {
                    state.pending = Some(pending);
                    return Err(resource_error(
                        "cannot have concurrent operations active on a future/stream",
                    ));
                }
                None if state.writable_dropped => {
                    state.readable = FutureEndState::Done;
                    state.readable_event = None;
                    return packed_copy_result(ComponentFutureStatus::Dropped, 0);
                }
                None if async_ => {
                    state.pending = Some(PendingStreamCopy::Read(read));
                    state.readable = FutureEndState::Copying;
                    state.readable_progress = 0;
                    return Ok(FUTURE_BLOCKED);
                }
                None => {
                    return Err(ComponentExecutionError::new(
                        ComponentExecutionErrorKind::Unsupported,
                        "blocking stream.read requires resumable Core execution",
                    ));
                }
            }
        };
        let progress = read.capacity.min(values.len() as u32);
        if let Err(error) = values
            .prefix(progress as usize)
            .and_then(|values| store_stream_values(store, &read, &values))
        {
            entry
                .shared
                .state
                .lock()
                .map_err(|_| resource_error("component stream state lock is poisoned"))?
                .pending = Some(PendingStreamCopy::Write(values));
            return Err(error);
        }
        let result = packed_copy_result(ComponentFutureStatus::Completed, progress)?;
        let mut state = entry
            .shared
            .state
            .lock()
            .map_err(|_| resource_error("component stream state lock is poisoned"))?;
        // Guest buffers remain owned by the pending operation until event delivery.
        // Host-ready buffers instead remain readable until drained, without a writer event.
        if !state.writable_dropped || progress < values.len() as u32 {
            state.pending = Some(PendingStreamCopy::Write(values.suffix(progress as usize)?));
        } else {
            state.readable_event = Some(ComponentFutureStatus::Dropped.code());
            self.signal.notify();
        }
        if !state.writable_dropped {
            state.writable_progress = state
                .writable_progress
                .checked_add(progress)
                .ok_or_else(|| canonical_range("stream progress"))?;
            state.writable_event = Some(packed_copy_result(
                ComponentFutureStatus::Completed,
                state.writable_progress,
            )?);
            self.signal.notify();
        }
        Ok(result)
    }

    fn write(
        &self,
        store: &mut Store,
        handle: u32,
        ty: u32,
        values: impl Into<StreamValues>,
        async_: bool,
    ) -> Result<u32, ComponentExecutionError> {
        let values = values.into();
        let entry = self.entry(handle, ty, StreamEndKind::Writable)?;
        if let Some(status) = self.write_to_consumer(store, &entry, &values)? {
            return Ok(status);
        }
        let read = {
            let mut state = entry
                .shared
                .state
                .lock()
                .map_err(|_| resource_error("component stream state lock is poisoned"))?;
            if state.writable != FutureEndState::Idle {
                return Err(resource_error(if state.writable == FutureEndState::Done {
                    "cannot write to stream after being notified that the readable end dropped"
                } else {
                    "cannot have concurrent operations active on a future/stream"
                }));
            }
            match state.pending.take() {
                Some(PendingStreamCopy::Read(read)) if read.capacity == 0 => {
                    if values.is_empty() && state.readable_progress == 0 {
                        state.pending = Some(PendingStreamCopy::Read(read));
                        return packed_copy_result(ComponentFutureStatus::Completed, 0);
                    }
                    if !async_ {
                        state.pending = Some(PendingStreamCopy::Read(read));
                        return Err(ComponentExecutionError::new(
                            ComponentExecutionErrorKind::Unsupported,
                            "blocking stream.write requires resumable Core execution",
                        ));
                    }
                    state.readable_event = Some(packed_copy_result(
                        ComponentFutureStatus::Completed,
                        state.readable_progress,
                    )?);
                    state.pending = Some(PendingStreamCopy::Write(values));
                    state.writable = FutureEndState::Copying;
                    state.writable_progress = 0;
                    self.signal.notify();
                    return Ok(FUTURE_BLOCKED);
                }
                Some(PendingStreamCopy::Read(read)) if values.is_empty() => {
                    state.pending = Some(PendingStreamCopy::Read(read));
                    return packed_copy_result(ComponentFutureStatus::Completed, 0);
                }
                Some(PendingStreamCopy::Read(read)) => read,
                Some(pending) => {
                    state.pending = Some(pending);
                    return Err(resource_error(
                        "cannot have concurrent operations active on a future/stream",
                    ));
                }
                None if state.readable_dropped => {
                    state.writable = FutureEndState::Done;
                    state.writable_event = None;
                    return packed_copy_result(ComponentFutureStatus::Dropped, 0);
                }
                None if async_ => {
                    state.pending = Some(PendingStreamCopy::Write(values));
                    state.writable = FutureEndState::Copying;
                    state.writable_progress = 0;
                    return Ok(FUTURE_BLOCKED);
                }
                None => {
                    return Err(ComponentExecutionError::new(
                        ComponentExecutionErrorKind::Unsupported,
                        "blocking stream.write requires resumable Core execution",
                    ));
                }
            }
        };
        let progress = read.capacity.min(values.len() as u32);
        let copied = (|| {
            let mut remaining = read.clone();
            if let Some(payload) = read.payload {
                let stride = CanonicalAbi::new(&read.context.document, read.options.config)
                    .layout(payload)
                    .map_err(canonical_error)?
                    .size;
                remaining.pointer = read
                    .pointer
                    .checked_add(
                        stride
                            .checked_mul(u64::from(progress))
                            .ok_or_else(|| canonical_range("stream progress"))?,
                    )
                    .ok_or_else(|| canonical_range("stream progress"))?;
            }
            remaining.capacity -= progress;
            store_stream_values(store, &read, &values.prefix(progress as usize)?)?;
            Ok(remaining)
        })();
        let remaining = match copied {
            Ok(remaining) => remaining,
            Err(error) => {
                entry
                    .shared
                    .state
                    .lock()
                    .map_err(|_| resource_error("component stream state lock is poisoned"))?
                    .pending = Some(PendingStreamCopy::Read(read));
                return Err(error);
            }
        };
        let result = packed_copy_result(ComponentFutureStatus::Completed, progress)?;
        let mut state = entry
            .shared
            .state
            .lock()
            .map_err(|_| resource_error("component stream state lock is poisoned"))?;
        state.pending = Some(PendingStreamCopy::Read(remaining));
        state.readable_progress = state
            .readable_progress
            .checked_add(progress)
            .ok_or_else(|| canonical_range("stream progress"))?;
        state.readable_event = Some(packed_copy_result(
            ComponentFutureStatus::Completed,
            state.readable_progress,
        )?);
        self.signal.notify();
        Ok(result)
    }

    fn cancel(
        &self,
        handle: u32,
        ty: u32,
        kind: StreamEndKind,
    ) -> Result<u32, ComponentExecutionError> {
        let entry = self.entry(handle, ty, kind)?;
        let mut state = entry
            .shared
            .state
            .lock()
            .map_err(|_| resource_error("component stream state lock is poisoned"))?;
        let copying = match kind {
            StreamEndKind::Readable => state.readable,
            StreamEndKind::Writable => state.writable,
        };
        if copying != FutureEndState::Copying {
            return Err(resource_error(
                "stream endpoint has no pending operation to cancel",
            ));
        }
        Ok(state
            .take_event(kind, true)
            .expect("cancellation produces an event"))
    }

    fn drop_end(
        &self,
        handle: u32,
        ty: u32,
        kind: StreamEndKind,
    ) -> Result<(), ComponentExecutionError> {
        let entry = self.entry(handle, ty, kind)?;
        {
            let mut state = entry
                .shared
                .state
                .lock()
                .map_err(|_| resource_error("component stream state lock is poisoned"))?;
            let copying = match kind {
                StreamEndKind::Readable => state.readable,
                StreamEndKind::Writable => state.writable,
            };
            if copying == FutureEndState::Copying {
                return Err(resource_error(match kind {
                    StreamEndKind::Readable => "cannot remove busy stream",
                    StreamEndKind::Writable => "cannot drop busy stream",
                }));
            }
            match kind {
                StreamEndKind::Readable => {
                    state.readable_dropped = true;
                    if !state.writable_dropped && state.writable != FutureEndState::Done {
                        state.pending = None;
                        state
                            .writable_event
                            .get_or_insert(ComponentFutureStatus::Dropped.code());
                        self.signal.notify();
                    }
                }
                StreamEndKind::Writable => {
                    state.writable_dropped = true;
                    if !state.readable_dropped && state.readable != FutureEndState::Done {
                        state.pending = None;
                        state
                            .readable_event
                            .get_or_insert(ComponentFutureStatus::Dropped.code());
                        self.signal.notify();
                    }
                }
            }
        }
        self.remove(handle, ty, kind)?;
        Ok(())
    }

    /// Takes the pending copy or peer-drop notification for a stream end.
    pub fn take_ready(&self, handle: u32) -> Result<Option<u32>, ComponentExecutionError> {
        let entry = self.entry_any(handle)?;
        let mut state = entry
            .shared
            .state
            .lock()
            .map_err(|_| resource_error("component stream state lock is poisoned"))?;
        Ok(state.take_event(entry.kind, false))
    }

    /// Returns the number of live stream endpoints.
    pub fn live_handle_count(&self) -> Result<usize, ComponentExecutionError> {
        Ok(self
            .lock()?
            .entries
            .iter()
            .filter(|entry| entry.is_some())
            .count())
    }

    fn lock(&self) -> Result<std::sync::MutexGuard<'_, StreamTableInner>, ComponentExecutionError> {
        self.inner
            .lock()
            .map_err(|_| resource_error("component stream table lock is poisoned"))
    }
}

fn encode_stream_handle(index: usize, generation: u16) -> Result<u32, ComponentExecutionError> {
    let slot = u32::try_from(index)
        .map_err(|_| resource_error("stream index overflow"))?
        .checked_add(1)
        .ok_or_else(|| resource_error("stream handle overflow"))?;
    Ok(STREAM_HANDLE_TAG | (u32::from(generation & 0x01ff) << 17) | slot)
}

fn stream_handle_index(handle: u32) -> Result<usize, ComponentExecutionError> {
    if handle & 0xfc00_0000 != STREAM_HANDLE_TAG {
        return Err(resource_error("unknown stream handle tag"));
    }
    usize::try_from(
        (handle & 0x0001_ffff)
            .checked_sub(1)
            .ok_or_else(|| resource_error("stale or unknown stream handle"))?,
    )
    .map_err(|_| resource_error("stream handle index overflow"))
}

fn store_stream_values(
    store: &mut Store,
    read: &PendingStreamRead,
    values: &[Option<CanonicalValue>],
) -> Result<(), ComponentExecutionError> {
    let Some(payload) = read.payload else {
        if values.iter().any(Option::is_some) {
            return Err(canonical_message(
                "stream payload presence does not match its type",
            ));
        }
        return Ok(());
    };
    let memory = read
        .memory
        .as_ref()
        .ok_or_else(|| canonical_message("stream payload requires canonical memory"))?;
    let stride = CanonicalAbi::new(&read.context.document, read.options.config)
        .layout(payload)
        .map_err(canonical_error)?
        .size;
    for (index, value) in values.iter().enumerate() {
        let value = transfer_resource_value(
            &read.context,
            &read.resources,
            payload,
            value
                .as_ref()
                .ok_or_else(|| canonical_message("stream payload is missing"))?,
            ResourceTransferDirection::ComponentToGuest,
        )?;
        store_value(
            &read.context,
            &read.options,
            store,
            memory,
            read.pointer + stride * index as u64,
            payload,
            &value,
        )?;
    }
    Ok(())
}

#[derive(Default)]
struct WaitableSetInner {
    threads: threads::Threads,
    guest: handles::GuestHandles,
    next: u32,
    sets: HashMap<u32, Vec<u32>>,
    waiters: HashMap<u32, usize>,
    sync_waiters: std::collections::HashSet<u32>,
    next_subtask: u32,
    subtasks: std::collections::BTreeMap<u32, SubtaskEntry>,
}

#[derive(Clone, Default)]
struct ComponentWaitableSetTable {
    inner: Arc<Mutex<WaitableSetInner>>,
}

impl fmt::Debug for ComponentWaitableSetTable {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ComponentWaitableSetTable")
            .finish_non_exhaustive()
    }
}

struct WaitableSetWaitGuard {
    table: ComponentWaitableSetTable,
    set: u32,
}

impl Drop for WaitableSetWaitGuard {
    fn drop(&mut self) {
        let mut inner = self
            .table
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(count) = inner.waiters.get_mut(&self.set) {
            *count -= 1;
            if *count == 0 {
                inner.waiters.remove(&self.set);
            }
        }
    }
}

impl ComponentWaitableSetTable {
    fn begin_wait(&self, set: u32) -> Result<WaitableSetWaitGuard, ComponentExecutionError> {
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| resource_error("waitable-set table lock is poisoned"))?;
        if !inner.sets.contains_key(&set) {
            return Err(resource_error("unknown waitable-set handle"));
        }
        let count = inner.waiters.entry(set).or_default();
        *count = count
            .checked_add(1)
            .ok_or_else(|| resource_error("waitable-set waiter count overflow"))?;
        Ok(WaitableSetWaitGuard {
            table: self.clone(),
            set,
        })
    }
    fn new_set(&self) -> Result<u32, ComponentExecutionError> {
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| resource_error("waitable-set table lock is poisoned"))?;
        inner.next = inner
            .next
            .checked_add(1)
            .ok_or_else(|| resource_error("waitable-set handle overflow"))?;
        if inner.next >= 0x0400_0000 || inner.sets.len() >= 65_536 {
            return Err(resource_error("waitable-set table is full"));
        }
        let handle = WAITABLE_SET_HANDLE_TAG | inner.next;
        inner.sets.insert(handle, Vec::new());
        Ok(handle)
    }

    fn join(&self, waitable: u32, set: u32) -> Result<(), ComponentExecutionError> {
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| resource_error("waitable-set table lock is poisoned"))?;
        if inner.sync_waiters.contains(&waitable) {
            return Err(resource_error(
                "cannot join waitable with a synchronous waiter: waitable cannot be used synchronously while added to a waitable set",
            ));
        }
        if set != 0 && !inner.sets.contains_key(&set) {
            return Err(resource_error("unknown waitable-set handle"));
        }
        for members in inner.sets.values_mut() {
            members.retain(|member| *member != waitable);
        }
        if set != 0 {
            let members = inner
                .sets
                .get_mut(&set)
                .ok_or_else(|| resource_error("unknown waitable-set handle"))?;
            if !members.contains(&waitable) {
                members.push(waitable);
            }
        }
        Ok(())
    }

    fn members(&self, set: u32) -> Result<Vec<u32>, ComponentExecutionError> {
        self.inner
            .lock()
            .map_err(|_| resource_error("waitable-set table lock is poisoned"))?
            .sets
            .get(&set)
            .cloned()
            .ok_or_else(|| resource_error("unknown waitable-set handle"))
    }

    fn drop_set(&self, set: u32) -> Result<(), ComponentExecutionError> {
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| resource_error("waitable-set table lock is poisoned"))?;
        let members = inner
            .sets
            .get(&set)
            .ok_or_else(|| resource_error("unknown waitable-set handle"))?;
        if inner.waiters.contains_key(&set) {
            return Err(resource_error("cannot drop waitable set with waiters"));
        }
        if !members.is_empty() {
            return Err(resource_error("cannot drop nonempty waitable set"));
        }
        inner.sets.remove(&set);
        Ok(())
    }
}

fn take_waitable_event(
    store: &mut Store,
    waitables: &ComponentWaitableSetTable,
    futures: &ComponentFutureTable,
    streams: &ComponentStreamTable,
    set: u32,
) -> Result<Option<(u32, u32, u32)>, ComponentExecutionError> {
    for waitable in waitables.members(set)? {
        let event = if ComponentWaitableSetTable::is_subtask(waitable) {
            waitables.subtask_event(waitable)?.map(|status| (1, status))
        } else if waitable & 0xfc00_0000 == STREAM_HANDLE_TAG {
            let code = if streams.entry_any(waitable)?.kind == StreamEndKind::Readable {
                2
            } else {
                3
            };
            streams.progress_host_read(store, waitable)?;
            streams.take_ready(waitable)?.map(|payload| (code, payload))
        } else {
            let code = if futures.entry_any(waitable)?.kind == FutureEndKind::Readable {
                4
            } else {
                5
            };
            futures
                .take_ready(waitable)?
                .map(|status| (code, status.code()))
        };
        if let Some((code, payload)) = event {
            return Ok(Some((code, waitable, payload)));
        }
    }
    Ok(None)
}

fn store_waitable_event(
    memory: &MemoryHandle,
    pointer: u64,
    waitable: u32,
    payload: u32,
) -> Result<(), ComponentExecutionError> {
    write_bytes(memory, pointer, &waitable.to_le_bytes())?;
    write_bytes(memory, pointer + 4, &payload.to_le_bytes())
}

/// Instantiated component exports and retained Core instances.
#[derive(Clone, Debug)]
pub struct ComponentInstance(Arc<ComponentInstanceInner>);

#[derive(Debug)]
struct ComponentInstanceInner {
    context: Arc<TypeContext>,
    exports: HashMap<String, ComponentExtern>,
    runtime_components: HashMap<String, RuntimeComponent>,
    resources: ComponentResourceTable,
    futures: ComponentFutureTable,
    streams: ComponentStreamTable,
    core_instances: Vec<Instance>,
    nested_instances: Vec<ComponentInstance>,
    owned_waitables: Option<ComponentWaitableSetTable>,
}

impl Drop for ComponentInstanceInner {
    fn drop(&mut self) {
        if let Some(table) = &self.owned_waitables {
            // Retained Core frames may own imports pointing back to the scheduler.
            // Drain outside its lock so host-operation cleanup can unregister waiters.
            let jobs = std::mem::take(
                &mut table
                    .inner
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .subtasks,
            );
            drop(jobs);
            let threads = std::mem::take(
                &mut table
                    .inner
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .threads,
            );
            drop(threads);
        }
    }
}

impl ComponentInstance {
    pub(crate) fn instantiate(
        engine: &Engine,
        component: &Component,
        linker: &ComponentLinker,
        store: &mut Store,
    ) -> Result<Self, ComponentExecutionError> {
        Self::instantiate_runtime(
            engine,
            &RuntimeComponent {
                component: component.clone(),
                outers: Vec::new(),
                universe: ResourceUniverse::default(),
                futures: None,
                streams: None,
            },
            linker,
            store,
        )
    }

    fn instantiate_runtime(
        engine: &Engine,
        definition: &RuntimeComponent,
        linker: &ComponentLinker,
        store: &mut Store,
    ) -> Result<Self, ComponentExecutionError> {
        let component = &definition.component;
        let context = Arc::new(TypeContext::new(component, &definition.outers)?);
        let resources = ComponentResourceTable::with_universe(65_536, definition.universe.clone());
        for (name, index) in &component.metadata.executable.imported_types {
            if let Some(nominal) = linker.resource_types.get(name) {
                context.bind_nominal(&resources, *index, *nominal)?;
            }
        }
        context.initialize_nominals(&resources, &definition.outers)?;
        let signal = AsyncEventSignal::default();
        let futures = definition
            .futures
            .clone()
            .unwrap_or_else(|| ComponentFutureTable::with_signal(signal.clone()));
        let streams = definition
            .streams
            .clone()
            .unwrap_or_else(|| ComponentStreamTable::with_signal(signal));
        let waitables = ComponentWaitableSetTable::default();
        let mut state = InstantiationState::new(
            context,
            resources.clone(),
            futures.clone(),
            streams.clone(),
            waitables,
            definition.outers.clone(),
        );
        state.canonical_config = engine.config().canonical_abi_config();
        state.load_imports(component, linker)?;
        state.bind_resource_imports(component)?;
        for initializer in &component.metadata.executable.initializers {
            state.execute_initializer(engine, component, store, *initializer)?;
            state.bind_resource_imports(component)?;
        }
        if let Some(start) = &component.metadata.start {
            if !start.arguments.is_empty() || start.results != 0 {
                return Err(ComponentExecutionError::new(
                    ComponentExecutionErrorKind::Unsupported,
                    "component starts with value arguments/results require the future value section",
                ));
            }
            state
                .component_functions
                .get(index(start.func_index)?)
                .cloned()
                .ok_or_else(|| invalid_index("component start function", start.func_index))?
                .call(store, &[])?
                .finish(store)?;
        }
        let mut exports = HashMap::new();
        let mut runtime_components = HashMap::new();
        for export in &component.metadata.exports {
            let external = state.component_external(export.kind, export.index)?;
            if export.kind == ComponentExternalKind::Component {
                let runtime = state
                    .components
                    .get(index(export.index)?)
                    .cloned()
                    .ok_or_else(|| invalid_index("component export", export.index))?;
                runtime_components.insert(export.name.name.clone(), runtime);
            }
            exports.insert(export.name.name.clone(), external);
        }
        Ok(Self(Arc::new(ComponentInstanceInner {
            context: state.context.clone(),
            exports,
            runtime_components,
            resources,
            futures,
            streams,
            core_instances: state.core_module_instances,
            nested_instances: state.component_instances,
            owned_waitables: Some(state.waitables),
        })))
    }

    /// Returns a named component external.
    #[must_use]
    pub fn get_export(&self, name: &str) -> Option<ComponentExtern> {
        self.0.exports.get(name).cloned()
    }

    fn get_runtime_component(&self, name: &str) -> Option<RuntimeComponent> {
        self.0.runtime_components.get(name).cloned()
    }

    /// Returns a named component function export.
    #[must_use]
    pub fn get_func(&self, name: &str) -> Option<ComponentFunc> {
        match self.get_export(name) {
            Some(ComponentExtern::Func(function)) => Some(function),
            _ => None,
        }
    }

    /// Returns a named nested component instance export.
    #[must_use]
    pub fn get_instance(&self, name: &str) -> Option<Self> {
        match self.get_export(name) {
            Some(ComponentExtern::Instance(instance)) => Some(instance),
            _ => None,
        }
    }

    /// Calls an export and completes post-return before yielding the owned value.
    pub fn invoke(
        &self,
        store: &mut Store,
        name: &str,
        arguments: &[CanonicalValue],
    ) -> Result<Option<CanonicalValue>, ComponentExecutionError> {
        self.get_func(name)
            .ok_or_else(|| {
                ComponentExecutionError::new(
                    ComponentExecutionErrorKind::Link,
                    format!("missing component function export `{name}`"),
                )
            })?
            .call(store, arguments)?
            .finish(store)
    }

    /// Calls an exported component function asynchronously and completes post-return.
    pub fn invoke_async(
        &self,
        executor: &AsyncExecutor,
        store: Store,
        name: &str,
        arguments: Vec<CanonicalValue>,
    ) -> Result<ComponentAsyncCall, ComponentAsyncStartError> {
        let Some(function) = self.get_func(name) else {
            return Err(ComponentAsyncStartError {
                store: Box::new(store),
                error: ComponentExecutionError::new(
                    ComponentExecutionErrorKind::Link,
                    format!("missing component function export `{name}`"),
                ),
            });
        };
        function.call_async(executor, store, arguments)
    }

    /// Returns the component's resource table.
    #[must_use]
    pub fn resources(&self) -> &ComponentResourceTable {
        &self.0.resources
    }

    /// Returns the component's canonical future endpoint table.
    #[must_use]
    pub fn futures(&self) -> &ComponentFutureTable {
        &self.0.futures
    }

    /// Returns the component's canonical stream endpoint table.
    #[must_use]
    pub fn streams(&self) -> &ComponentStreamTable {
        &self.0.streams
    }

    /// Returns the number of retained instantiated Core modules.
    #[must_use]
    pub fn core_instance_count(&self) -> usize {
        self.0.core_instances.len()
    }

    /// Returns the number of directly retained nested component instances.
    #[must_use]
    pub fn nested_instance_count(&self) -> usize {
        self.0.nested_instances.len()
    }
}

fn check_lowered_import(
    name: &str,
    ty: &ComponentFunctionType,
    core: &FunctionType,
) -> Result<(), ComponentExecutionError> {
    let word = |ty: ComponentValueType| {
        matches!(
            ty,
            ComponentValueType::Primitive(
                ComponentPrimitiveType::U32 | ComponentPrimitiveType::S32
            )
        )
    };
    if ty.async_
        || ty.params.len() > wasmd_canonical_abi::MAX_FLAT_PARAMS
        || ty.params.iter().any(|(_, ty)| !word(*ty))
        || ty.result.is_some_and(|ty| !word(ty))
        || core.parameters.len() != ty.params.len()
        || core.results.len() != usize::from(ty.result.is_some())
        || core
            .parameters
            .iter()
            .chain(&core.results)
            .any(|ty| *ty != ValueType::Number(NumberType::I32))
    {
        return Err(ComponentExecutionError::new(
            ComponentExecutionErrorKind::Link,
            format!(
                "lowered SDK import `{name}` requires matching synchronous s32/u32 and Core i32 signatures"
            ),
        ));
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn build_host_instance(
    outer_context: &Arc<TypeContext>,
    type_index: u32,
    callbacks: Option<&HashMap<String, Arc<HostComponentCallback>>>,
    contextual_callbacks: Option<&HashMap<String, Arc<ContextualHostComponentCallback>>>,
    lowered: Option<&HashMap<String, FunctionHandle>>,
    outers: &[OuterEnvironment],
    universe: ResourceUniverse,
    futures: ComponentFutureTable,
    streams: ComponentStreamTable,
    contract: Option<&(Arc<WitDocument>, crate::WitInterface)>,
) -> Result<ComponentInstance, ComponentExecutionError> {
    let component_types = &outer_context.definitions;
    let definition = component_types
        .get(index(type_index)?)
        .ok_or_else(|| invalid_index("component instance type", type_index))?;
    let definition = resolve_outer_type(definition, outers)?;
    let ComponentTypeDefinition::Instance {
        types,
        type_exports,
        function_exports,
        ..
    } = definition
    else {
        return Err(ComponentExecutionError::new(
            ComponentExecutionErrorKind::Link,
            format!("component type {type_index} is not an instance type"),
        ));
    };
    let mut instance_outers = vec![OuterEnvironment {
        context: Some(outer_context.clone()),
        types: component_types.clone(),
        ..OuterEnvironment::default()
    }];
    instance_outers.extend_from_slice(outers);
    let context = Arc::new(TypeContext::from_definitions(&types, &instance_outers)?);
    let resources = ComponentResourceTable::with_universe(65_536, universe);
    context.initialize_nominals(&resources, &instance_outers)?;
    if let Some((document, interface)) = contract {
        contracts::check_instance_contract(
            &context,
            &type_exports,
            &function_exports,
            document,
            interface,
            &resources.universe,
        )?;
    }
    let mut exports = HashMap::new();
    for (name, index, _) in type_exports {
        exports.insert(name, ComponentExtern::Type(index));
    }
    for (name, function_type) in function_exports {
        let ty = context.function_type(function_type)?.clone();
        let native = lowered.and_then(|functions| functions.get(&name));
        let callback: Arc<HostComponentCallback> = if let Some(function) = native {
            check_lowered_import(&name, &ty, function.function_type())?;
            Arc::new(|_, _| {
                Err(ComponentExecutionError::new(
                    ComponentExecutionErrorKind::Unsupported,
                    "lowered SDK import requires a Core caller",
                ))
            })
        } else if let Some(callback) = contextual_callbacks
            .and_then(|callbacks| callbacks.get(&name))
            .cloned()
        {
            let host = ComponentHostContext {
                resources: resources.clone(),
                futures: futures.clone(),
                streams: streams.clone(),
                types: context.clone(),
                function: ty.clone(),
            };
            Arc::new(move |store: &mut Store, values: &[CanonicalValue]| {
                callback(store, &host, values)
            }) as Arc<HostComponentCallback>
        } else {
            callbacks
                .and_then(|callbacks| callbacks.get(&name))
                .cloned()
                .ok_or_else(|| {
                    ComponentExecutionError::new(
                        ComponentExecutionErrorKind::Link,
                        format!("missing host instance function export `{name}`"),
                    )
                })?
        };
        let mut function = ComponentFunc::host(
            ty,
            callback,
            resources.clone(),
            context.clone(),
            streams.clone(),
        );
        function.native_lowered = native.cloned();
        exports.insert(name, ComponentExtern::Func(function));
    }
    Ok(ComponentInstance(Arc::new(ComponentInstanceInner {
        context,
        exports,
        runtime_components: HashMap::new(),
        resources,
        futures,
        streams,
        core_instances: Vec::new(),
        nested_instances: Vec::new(),
        owned_waitables: None,
    })))
}

#[derive(Clone, Debug)]
struct RuntimeComponent {
    component: Component,
    outers: Vec<OuterEnvironment>,
    universe: ResourceUniverse,
    futures: Option<ComponentFutureTable>,
    streams: Option<ComponentStreamTable>,
}

#[derive(Clone, Debug, Default)]
struct OuterEnvironment {
    context: Option<Arc<TypeContext>>,
    modules: Vec<Module>,
    components: Vec<RuntimeComponent>,
    types: Vec<ComponentTypeDefinition>,
}

struct InstantiationState {
    canonical_config: CanonicalAbiConfig,
    context: Arc<TypeContext>,
    resources: ComponentResourceTable,
    futures: ComponentFutureTable,
    streams: ComponentStreamTable,
    waitables: ComponentWaitableSetTable,
    task: Arc<Mutex<ComponentTaskState>>,
    modules: Vec<Module>,
    core_instances: Vec<HashMap<String, Extern>>,
    core_module_instances: Vec<Instance>,
    core_functions: Vec<FunctionHandle>,
    core_memories: Vec<MemoryHandle>,
    core_tables: Vec<wasmd_runtime::TableHandle>,
    core_globals: Vec<wasmd_runtime::GlobalHandle>,
    core_tags: Vec<wasmd_runtime::TagHandle>,
    component_functions: Vec<ComponentFunc>,
    component_instances: Vec<ComponentInstance>,
    components: Vec<RuntimeComponent>,
    outers: Vec<OuterEnvironment>,
}

#[derive(Clone, Debug, Default)]
// ABI cancellation delivery, execution activation and lift mode are independent.
#[allow(clippy::struct_excessive_bools)]
struct ComponentTaskState {
    active_store: Option<Arc<()>>,
    may_not_leave: bool,
    borrow_scope: Option<u64>,
    poisoned: Arc<std::sync::atomic::AtomicBool>,
    thread_table: std::sync::Weak<Mutex<WaitableSetInner>>,
    thread_index: Option<u32>,
    waiting_set: Option<u32>,
    // Older component binaries can mark a blocking wait or yield cancellable.
    cancellable_block: bool,
    outcome: Arc<Mutex<threads::Outcome>>,
    returned: Option<TaskResult>,
    context: [u64; 2],
    backpressure: u32,
    waiting_to_enter: usize,
    cancelled: bool,
    cancellation_delivered: bool,
    cancellation_requested: bool,
    active: bool,
    async_lift: bool,
    exclusive: Option<std::sync::Weak<()>>,
    result_type: Option<ComponentValueType>,
    result_options: Option<(CanonicalStringEncoding, Option<MemoryHandle>)>,
}

#[derive(Clone, Debug)]
struct TaskResult(Option<CanonicalValue>);

impl ComponentTaskState {
    fn active_on_other_store(&self, store: &Store) -> bool {
        self.active_store.as_ref().map_or(self.active, |id| {
            !Arc::ptr_eq(id, &store.continuation_identity())
        })
    }
}

struct TaskActivation<'a> {
    _depth: subtasks::ProgressDepth,
    task: &'a Mutex<ComponentTaskState>,
    previous: ComponentTaskState,
    exclusive: Option<Arc<()>>,
}

impl<'a> TaskActivation<'a> {
    fn enter_sync(
        task: &'a Mutex<ComponentTaskState>,
        store: &Store,
    ) -> Result<Self, ComponentExecutionError> {
        Self::enter(task, store, None)
    }

    // A synchronous reentrant export executes on a fresh implicit thread.
    // Only instance-wide state propagates back to the interrupted frame.
    fn enter(
        task: &'a Mutex<ComponentTaskState>,
        store: &Store,
        lift: Option<(&ComponentFunctionType, &AdapterOptions, bool)>,
    ) -> Result<Self, ComponentExecutionError> {
        let depth = subtasks::ProgressDepth::enter()?;
        let mut state = task
            .lock()
            .map_err(|_| resource_error("component task lock is poisoned"))?;
        if state.may_not_leave || state.active_on_other_store(store) {
            return Err(resource_error("cannot enter component instance"));
        }
        let async_typed = lift.is_some_and(|(ty, _, _)| ty.async_);
        let needs_exclusive = lift.is_some_and(|(ty, options, async_lift)| {
            ty.async_ && (!async_lift || options.callback.is_some())
        });
        if async_typed
            && (state.backpressure != 0
                || needs_exclusive
                    && state
                        .exclusive
                        .as_ref()
                        .and_then(std::sync::Weak::upgrade)
                        .is_some())
        {
            return Err(ComponentExecutionError::new(
                ComponentExecutionErrorKind::Unsupported,
                "backpressured task requires the pending subtask scheduler",
            ));
        }
        let exclusive = needs_exclusive.then(|| Arc::new(()));
        let frame = ComponentTaskState {
            active: true,
            active_store: Some(store.continuation_identity()),
            thread_table: state.thread_table.clone(),
            poisoned: state.poisoned.clone(),
            backpressure: state.backpressure,
            waiting_to_enter: state.waiting_to_enter,
            exclusive: exclusive
                .as_ref()
                .map(Arc::downgrade)
                .or_else(|| state.exclusive.clone()),
            async_lift: lift.is_some_and(|(_, _, async_lift)| async_lift),
            result_type: lift.and_then(|(ty, _, _)| ty.result),
            result_options: lift
                .map(|(_, options, _)| (options.config.string_encoding, options.memory.clone())),
            ..ComponentTaskState::default()
        };
        let previous = std::mem::replace(&mut *state, frame);
        Ok(Self {
            task,
            previous,
            exclusive,
            _depth: depth,
        })
    }
}

impl Drop for TaskActivation<'_> {
    fn drop(&mut self) {
        let mut state = self
            .task
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        threads::finish(&mut state);
        self.previous.backpressure = state.backpressure;
        self.previous.waiting_to_enter = state.waiting_to_enter;
        if self.exclusive.is_none() {
            self.previous.exclusive.clone_from(&state.exclusive);
        }
        std::mem::swap(&mut *state, &mut self.previous);
    }
}

impl InstantiationState {
    fn new(
        context: Arc<TypeContext>,
        resources: ComponentResourceTable,
        futures: ComponentFutureTable,
        streams: ComponentStreamTable,
        waitables: ComponentWaitableSetTable,
        outers: Vec<OuterEnvironment>,
    ) -> Self {
        resources
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .guest_table = Arc::downgrade(&waitables.inner);
        let task = Arc::new(Mutex::new(ComponentTaskState {
            thread_table: Arc::downgrade(&waitables.inner),
            ..ComponentTaskState::default()
        }));
        Self {
            canonical_config: CanonicalAbiConfig::default(),
            context,
            resources,
            futures,
            streams,
            waitables,
            task,
            modules: Vec::new(),
            core_instances: Vec::new(),
            core_module_instances: Vec::new(),
            core_functions: Vec::new(),
            core_memories: Vec::new(),
            core_tables: Vec::new(),
            core_globals: Vec::new(),
            core_tags: Vec::new(),
            component_functions: Vec::new(),
            component_instances: Vec::new(),
            components: Vec::new(),
            outers,
        }
    }

    fn load_imports(
        &mut self,
        component: &Component,
        linker: &ComponentLinker,
    ) -> Result<(), ComponentExecutionError> {
        for import in &component.metadata.imports {
            self.bind_resource_imports(component)?;
            match import.ty {
                ComponentTypeRef::Func(type_index) => {
                    let ty = self.context.function_type(type_index)?.clone();
                    if let Some(function) = linker.resolved_functions.get(&import.name.name) {
                        self.component_functions.push(function.clone());
                        continue;
                    }
                    let callback = linker
                        .functions
                        .get(&import.name.name)
                        .cloned()
                        .ok_or_else(|| {
                            ComponentExecutionError::new(
                                ComponentExecutionErrorKind::Link,
                                format!("missing component function import `{}`", import.name.name),
                            )
                        })?;
                    self.component_functions.push(ComponentFunc::host(
                        ty,
                        callback,
                        self.resources.clone(),
                        self.context.clone(),
                        self.streams.clone(),
                    ));
                }
                ComponentTypeRef::Module(_) => self.modules.push(
                    linker
                        .modules
                        .get(&import.name.name)
                        .cloned()
                        .ok_or_else(|| missing_component_import(&import.name.name, "module"))?,
                ),
                ComponentTypeRef::Instance(type_index) => {
                    if let Some(instance) = linker.instances.get(&import.name.name) {
                        self.component_instances.push(instance.clone());
                        continue;
                    }
                    let callbacks = linker.instance_functions.get(&import.name.name);
                    let contextual_callbacks =
                        linker.contextual_instance_functions.get(&import.name.name);
                    let lowered = linker.lowered_instance_functions.get(&import.name.name);
                    if callbacks.is_none() && contextual_callbacks.is_none() && lowered.is_none() {
                        return Err(missing_component_import(&import.name.name, "instance"));
                    }
                    self.component_instances.push(
                        build_host_instance(
                            &self.context,
                            type_index,
                            callbacks,
                            contextual_callbacks,
                            lowered,
                            &self.outers,
                            self.resources.universe.clone(),
                            self.futures.clone(),
                            self.streams.clone(),
                            linker.instance_contracts.get(&import.name.name),
                        )
                        .map_err(|error| {
                            ComponentExecutionError::new(
                                error.kind(),
                                format!("cannot build host import `{}`: {error}", import.name.name),
                            )
                        })?,
                    );
                }
                ComponentTypeRef::Component(_) => self.components.push(
                    linker
                        .components
                        .get(&import.name.name)
                        .cloned()
                        .ok_or_else(|| missing_component_import(&import.name.name, "component"))?,
                ),
                ComponentTypeRef::Type(_) => {
                    // Type imports are erased after validation; nominal identities remain in
                    // the validated component type indices used by canonical adapters.
                }
                ComponentTypeRef::Value(_) => {
                    return Err(ComponentExecutionError::new(
                        ComponentExecutionErrorKind::Unsupported,
                        format!(
                            "component value import `{}` requires the value section",
                            import.name.name,
                        ),
                    ));
                }
            }
        }
        Ok(())
    }

    fn define_core_module(
        &mut self,
        _engine: &Engine,
        component: &Component,
        definition: usize,
    ) -> Result<(), ComponentExecutionError> {
        let module = component
            .core_modules
            .get(definition)
            .ok_or_else(|| invalid_index("Core module definition", definition as u32))?;
        self.modules.push(module.clone());
        Ok(())
    }

    fn execute_initializer(
        &mut self,
        engine: &Engine,
        component: &Component,
        store: &mut Store,
        initializer: ComponentInitializer,
    ) -> Result<(), ComponentExecutionError> {
        match initializer {
            ComponentInitializer::CoreModule(definition) => {
                self.define_core_module(engine, component, definition)
            }
            ComponentInitializer::CoreInstance(definition) => {
                let definition = component
                    .metadata
                    .executable
                    .core_instances
                    .get(definition)
                    .ok_or_else(|| invalid_index("Core instance initializer", definition as u32))?;
                self.instantiate_core(engine, store, definition)
            }
            ComponentInitializer::Component(definition) => {
                let nested = component
                    .nested
                    .get(definition)
                    .cloned()
                    .ok_or_else(|| invalid_index("nested component", definition as u32))?;
                let mut outers = vec![self.outer_environment()];
                outers.extend(self.outers.clone());
                self.components.push(RuntimeComponent {
                    component: nested,
                    outers,
                    universe: self.resources.universe.clone(),
                    futures: Some(self.futures.clone()),
                    streams: Some(self.streams.clone()),
                });
                Ok(())
            }
            ComponentInitializer::ComponentInstance(definition) => {
                let definition = component
                    .metadata
                    .executable
                    .instances
                    .get(definition)
                    .ok_or_else(|| {
                        invalid_index("component instance initializer", definition as u32)
                    })?;
                self.instantiate_component(engine, store, definition)
            }
            ComponentInitializer::Alias(definition) => {
                let definition = component
                    .metadata
                    .executable
                    .aliases
                    .get(definition)
                    .ok_or_else(|| invalid_index("alias initializer", definition as u32))?;
                self.execute_alias(definition)
            }
            ComponentInitializer::Canonical(definition) => {
                let definition = component
                    .metadata
                    .executable
                    .canonicals
                    .get(definition)
                    .ok_or_else(|| invalid_index("canonical initializer", definition as u32))?;
                self.execute_canonical(definition)
            }
            ComponentInitializer::Export(definition) => {
                let export = component.metadata.exports.get(definition).ok_or_else(|| {
                    invalid_index("component export initializer", definition as u32)
                })?;
                if export.kind == ComponentExternalKind::Type {
                    return Ok(());
                }
                self.alias_component_export(export.kind, export.index)
            }
        }
    }

    fn instantiate_core(
        &mut self,
        engine: &Engine,
        store: &mut Store,
        definition: &ComponentCoreInstanceDefinition,
    ) -> Result<(), ComponentExecutionError> {
        match definition {
            ComponentCoreInstanceDefinition::Instantiate { module_index, args } => {
                let module = self
                    .modules
                    .get(index(*module_index)?)
                    .ok_or_else(|| invalid_index("Core module", *module_index))?;
                let mut linker = Linker::new();
                for (module_name, instance_index) in args {
                    let instance = self
                        .core_instances
                        .get(index(*instance_index)?)
                        .ok_or_else(|| invalid_index("Core instance argument", *instance_index))?;
                    for (name, external) in instance {
                        linker.define(module_name.clone(), name.clone(), external.clone());
                    }
                }
                let instance = engine
                    .instantiate(module, &linker, store)
                    .map_err(|error| {
                        ComponentExecutionError::new(
                            ComponentExecutionErrorKind::Core,
                            error.to_string(),
                        )
                    })?;
                let exports = instance
                    .exports()
                    .map(|(name, external)| (name.to_owned(), external))
                    .collect();
                self.core_instances.push(exports);
                self.core_module_instances.push(instance);
            }
            ComponentCoreInstanceDefinition::FromExports(exports) => {
                let mut instance = HashMap::new();
                for export in exports {
                    instance.insert(
                        export.name.clone(),
                        self.core_external(export.kind, export.index)?,
                    );
                }
                self.core_instances.push(instance);
            }
        }
        Ok(())
    }

    fn instantiate_component(
        &mut self,
        engine: &Engine,
        store: &mut Store,
        definition: &ComponentInstanceDefinition,
    ) -> Result<(), ComponentExecutionError> {
        match definition {
            ComponentInstanceDefinition::Instantiate {
                component_index,
                args,
            } => {
                let definition = self
                    .components
                    .get(index(*component_index)?)
                    .cloned()
                    .ok_or_else(|| invalid_index("component", *component_index))?;
                let mut linker = ComponentLinker::new();
                for argument in args {
                    let external = self.component_external(argument.kind, argument.index)?;
                    match external {
                        ComponentExtern::Module(module) => {
                            linker.modules.insert(argument.name.clone(), module);
                        }
                        ComponentExtern::Func(function) => {
                            linker
                                .resolved_functions
                                .insert(argument.name.clone(), function);
                        }
                        ComponentExtern::Instance(instance) => {
                            linker.instances.insert(argument.name.clone(), instance);
                        }
                        ComponentExtern::Component(component) => {
                            let runtime = self
                                .components
                                .get(index(argument.index)?)
                                .cloned()
                                .unwrap_or(RuntimeComponent {
                                    component,
                                    outers: Vec::new(),
                                    universe: self.resources.universe.clone(),
                                    futures: Some(self.futures.clone()),
                                    streams: Some(self.streams.clone()),
                                });
                            let mut runtime = runtime;
                            runtime.universe = self.resources.universe.clone();
                            runtime.futures = Some(self.futures.clone());
                            runtime.streams = Some(self.streams.clone());
                            linker.components.insert(argument.name.clone(), runtime);
                        }
                        ComponentExtern::Type(index) => {
                            if self.context.resources.contains_key(&index) {
                                linker
                                    .resource_types
                                    .insert(argument.name.clone(), self.context.nominal(index)?);
                            }
                        }
                    }
                }
                self.component_instances
                    .push(ComponentInstance::instantiate_runtime(
                        engine,
                        &definition,
                        &linker,
                        store,
                    )?);
            }
            ComponentInstanceDefinition::FromExports(exports) => {
                let mut values = HashMap::new();
                for export in exports {
                    values.insert(
                        export.name.clone(),
                        self.component_external(export.kind, export.index)?,
                    );
                }
                self.component_instances.push(ComponentInstance(Arc::new(
                    ComponentInstanceInner {
                        context: self.context.clone(),
                        exports: values,
                        runtime_components: HashMap::new(),
                        resources: self.resources.clone(),
                        futures: self.futures.clone(),
                        streams: self.streams.clone(),
                        core_instances: Vec::new(),
                        nested_instances: Vec::new(),
                        owned_waitables: None,
                    },
                )));
            }
        }
        Ok(())
    }

    fn outer_environment(&self) -> OuterEnvironment {
        OuterEnvironment {
            context: Some(self.context.clone()),
            modules: self.modules.clone(),
            components: self.components.clone(),
            types: self.context.definitions.clone(),
        }
    }

    fn execute_alias(
        &mut self,
        definition: &ComponentAliasDefinition,
    ) -> Result<(), ComponentExecutionError> {
        match definition {
            ComponentAliasDefinition::InstanceExport {
                kind,
                instance_index,
                name,
            } => {
                if *kind == ComponentExternalKind::Component {
                    let component = self
                        .component_instances
                        .get(index(*instance_index)?)
                        .and_then(|instance| instance.get_runtime_component(name))
                        .ok_or_else(|| {
                            ComponentExecutionError::new(
                                ComponentExecutionErrorKind::Link,
                                format!("missing component instance export `{name}`"),
                            )
                        })?;
                    self.components.push(component);
                    return Ok(());
                }
                let external = self
                    .component_instances
                    .get(index(*instance_index)?)
                    .and_then(|instance| instance.get_export(name))
                    .ok_or_else(|| {
                        ComponentExecutionError::new(
                            ComponentExecutionErrorKind::Link,
                            format!("missing component instance export `{name}`"),
                        )
                    })?;
                self.push_component_external(*kind, external)
            }
            ComponentAliasDefinition::CoreInstanceExport {
                kind,
                instance_index,
                name,
            } => {
                let external = self
                    .core_instances
                    .get(index(*instance_index)?)
                    .and_then(|instance| instance.get(name))
                    .cloned()
                    .ok_or_else(|| {
                        ComponentExecutionError::new(
                            ComponentExecutionErrorKind::Link,
                            format!("missing Core instance export `{name}`"),
                        )
                    })?;
                self.push_core_external(*kind, external)
            }
            ComponentAliasDefinition::Outer {
                kind,
                count,
                index: outer_index,
            } => self.execute_outer_alias(*kind, *count, *outer_index),
            other => Err(ComponentExecutionError::new(
                ComponentExecutionErrorKind::Unsupported,
                format!("future component alias is not executable: {other:?}"),
            )),
        }
    }

    fn execute_outer_alias(
        &mut self,
        kind: ComponentOuterAliasKind,
        count: u32,
        outer_index: u32,
    ) -> Result<(), ComponentExecutionError> {
        let environment = if count == 0 {
            self.outer_environment()
        } else {
            self.outers
                .get(index(count - 1)?)
                .cloned()
                .ok_or_else(|| invalid_index("outer component scope", count))?
        };
        match kind {
            ComponentOuterAliasKind::CoreModule => {
                let module = environment
                    .modules
                    .get(index(outer_index)?)
                    .cloned()
                    .ok_or_else(|| invalid_index("outer Core module", outer_index))?;
                self.modules.push(module);
                Ok(())
            }
            ComponentOuterAliasKind::Component => {
                let component = environment
                    .components
                    .get(index(outer_index)?)
                    .cloned()
                    .ok_or_else(|| invalid_index("outer component", outer_index))?;
                self.components.push(component);
                Ok(())
            }
            ComponentOuterAliasKind::CoreType | ComponentOuterAliasKind::Type => Ok(()),
        }
    }

    fn execute_canonical(
        &mut self,
        definition: &ComponentCanonicalDefinition,
    ) -> Result<(), ComponentExecutionError> {
        let previous_functions = self.core_functions.len();
        match definition {
            ComponentCanonicalDefinition::Lift {
                core_func_index,
                type_index,
                options,
            } => {
                let function = self
                    .core_functions
                    .get(index(*core_func_index)?)
                    .cloned()
                    .ok_or_else(|| invalid_index("Core function", *core_func_index))?;
                let ty = self.context.function_type(*type_index)?.clone();
                let (adapter, async_) = AdapterOptions::resolve_future(options, self)?;
                let context = self.context.clone();
                let resources = self.resources.clone();
                let task = self.task.clone();
                let callback_ty = ty.clone();
                let native_async = ty.async_.then(|| {
                    Arc::new(NativeAsyncLift {
                        context: context.clone(),
                        resources: resources.clone(),
                        function: function.clone(),
                        ty: ty.clone(),
                        options: adapter.clone(),
                        task: task.clone(),
                        async_,
                    })
                });
                let host_native = native_async.clone();
                let host_waitables = self.waitables.clone();
                let callback = Arc::new(move |store: &mut Store, values: &[CanonicalValue]| {
                    if let Some(native) = &host_native {
                        return host_waitables
                            .call_subtask(
                                native.clone(),
                                SubtaskArguments::Canonical(values.to_vec()),
                                adapter.clone(),
                                resources.clone(),
                                store,
                            )
                            .map(|value| (value, None));
                    }
                    invoke_lifted(
                        &context,
                        &resources,
                        &function,
                        &callback_ty,
                        &adapter,
                        async_.then_some(&task),
                        &task,
                        store,
                        values,
                    )
                });
                self.component_functions.push(ComponentFunc {
                    ty,
                    context: self.context.clone(),
                    callback,
                    state: Arc::new(Mutex::new(FunctionState::default())),
                    resources: self.resources.clone(),
                    streams: self.streams.clone(),
                    native_async,
                    native_lowered: None,
                });
            }
            ComponentCanonicalDefinition::Lower {
                func_index,
                options,
            } => {
                let function = self
                    .component_functions
                    .get(index(*func_index)?)
                    .cloned()
                    // The locked text encoder counts the implicit projection used by
                    // an inline instance-export reference even though the binary alias
                    // stream materializes the same projection immediately beforehand.
                    // Validation guarantees the reference; normalize that one-past form
                    // to the just-materialized function.
                    .or_else(|| {
                        (index(*func_index).ok()? == self.component_functions.len())
                            .then(|| self.component_functions.last().cloned())
                            .flatten()
                    })
                    .ok_or_else(|| invalid_index("component function", *func_index))?;
                let (adapter, async_lowering) = AdapterOptions::resolve_future(options, self)?;
                let context = function.context.clone();
                let ty = function.ty.clone();
                let resources = self.resources.clone();
                let waitables = self.waitables.clone();
                // An async component function may be lowered in either blocking or native-async
                // mode. Only an explicit `async` canonical option selects the subtask ABI; a
                // plain lower has the ordinary blocking Core signature.
                let mut core_ty = ty.clone();
                core_ty.async_ = async_lowering;
                let plan = context.plan(&core_ty, CanonicalCallDirection::Lower, &adapter)?;
                let core_type = plan_core_type(&plan);
                if let Some(native) = &function.native_lowered {
                    if async_lowering || native.function_type() != &core_type {
                        return Err(ComponentExecutionError::new(
                            ComponentExecutionErrorKind::Link,
                            "incompatible canonical lowering of SDK import",
                        ));
                    }
                    // Preserve the actual Core caller and async continuation.
                    self.core_functions.push(native.clone());
                    return Ok(());
                }
                if let Some(native) = function.native_async.as_ref().filter(|_| !async_lowering) {
                    let native = native.clone();
                    let caller = self.task.clone();
                    self.core_functions.push(FunctionHandle::host_resumable(
                        core_type,
                        move |values| {
                            let caller = caller.clone();
                            let (context, resources, native, ty, adapter, waitables) = (
                                context.clone(),
                                resources.clone(),
                                native.clone(),
                                ty.clone(),
                                adapter.clone(),
                                waitables.clone(),
                            );
                            let mut pending = None;
                            Box::new(move |store| {
                                let result = (|| {
                                    if pending.is_none() {
                                        native.validate_subtask_signature()?;
                                        pending = Some(waitables.begin_synchronous_subtask(
                                            native.clone(),
                                            SubtaskArguments::Lowered {
                                                context: context.clone(),
                                                ty: ty.clone(),
                                                core: values.clone(),
                                                async_lowering: false,
                                            },
                                            adapter.clone(),
                                            resources.clone(),
                                            store,
                                        )?);
                                    }
                                    let Poll::Ready(value) =
                                        pending.as_mut().expect("synchronous call").poll(store)
                                    else {
                                        if !caller
                                            .lock()
                                            .map_err(|_| {
                                                resource_error("component task lock is poisoned")
                                            })?
                                            .active
                                        {
                                            return Err(resource_error(
                                                "cannot block a synchronous task before returning",
                                            ));
                                        }
                                        return Ok(None);
                                    };
                                    let value = value?;
                                    lower_resolved_subtask(
                                        &context,
                                        &resources,
                                        &ty,
                                        &adapter,
                                        store,
                                        &values,
                                        value.as_ref(),
                                    )
                                    .map(Some)
                                })();
                                match result {
                                    Ok(None) => Poll::Pending,
                                    Ok(Some(values)) => {
                                        pending = None;
                                        Poll::Ready(Ok(values))
                                    }
                                    Err(error) => {
                                        pending = None;
                                        Poll::Ready(Err(component_host_trap(error)))
                                    }
                                }
                            })
                        },
                    ));
                    return Ok(());
                }
                let core = FunctionHandle::host_with_store(core_type, move |store, values| {
                    invoke_lowered(
                        &context,
                        &resources,
                        &function,
                        &ty,
                        &adapter,
                        async_lowering,
                        &waitables,
                        store,
                        values,
                    )
                    .map_err(component_host_trap)
                });
                self.core_functions.push(core);
            }
            ComponentCanonicalDefinition::ResourceNew { resource } => {
                let table = self.resources.clone();
                let resource_index = *resource;
                let resource = self.context.resource_identity(resource_index)?;
                let destructor = self
                    .context
                    .resource_destructor(resource_index)
                    .and_then(|index| self.core_functions.get(index as usize).cloned())
                    .map(|destructor| {
                        let task = self.task.clone();
                        FunctionHandle::host_with_store(
                            destructor.function_type().clone(),
                            move |store, arguments| {
                                let _activation = TaskActivation::enter_sync(&task, store)
                                    .map_err(component_host_trap)?;
                                run_core_thread(&destructor, arguments.to_vec(), &task, store, true)
                            },
                        )
                    });
                self.core_functions.push(FunctionHandle::host(
                    FunctionType {
                        parameters: vec![core_value_type(CanonicalCoreType::I32)],
                        results: vec![core_value_type(CanonicalCoreType::I32)],
                    },
                    move |values| {
                        let representation = expect_i32(values.first())?;
                        let handle = table
                            .insert_owned_guest_with_destructor(
                                resource,
                                representation,
                                destructor.clone(),
                            )
                            .map_err(|error| Trap::Host(error.to_string()))?;
                        Ok(vec![Value::I32(handle)])
                    },
                ));
            }
            ComponentCanonicalDefinition::ResourceRep { resource } => {
                let table = self.resources.clone();
                let resource = self.context.resource_identity(*resource)?;
                self.core_functions.push(FunctionHandle::host(
                    FunctionType {
                        parameters: vec![core_value_type(CanonicalCoreType::I32)],
                        results: vec![core_value_type(CanonicalCoreType::I32)],
                    },
                    move |values| {
                        let handle = expect_i32(values.first())?;
                        let representation = table
                            .representation_guest(resource, handle)
                            .map_err(|error| Trap::Host(error.to_string()))?;
                        Ok(vec![Value::I32(representation)])
                    },
                ));
            }
            ComponentCanonicalDefinition::ResourceDrop { resource } => {
                let table = self.resources.clone();
                let allow_import_alias = self.context.resource_allows_alias(*resource)?;
                let resource = self.context.resource_identity(*resource)?;
                self.core_functions.push(FunctionHandle::host_with_store(
                    FunctionType {
                        parameters: vec![core_value_type(CanonicalCoreType::I32)],
                        results: Vec::new(),
                    },
                    move |store, values| {
                        let handle = expect_i32(values.first())?;
                        let object = table
                            .drop_guest_resource(resource, handle, allow_import_alias)
                            .map_err(|error| Trap::Host(error.to_string()))?;
                        if let Some(object) = object {
                            if let Some(destructor) = &object.destructor {
                                destructor.call(store, &[Value::I32(object.representation)])?;
                            }
                        }
                        Ok(Vec::new())
                    },
                ));
            }
            ComponentCanonicalDefinition::BackpressureInc => {
                let task = self.task.clone();
                self.core_functions.push(FunctionHandle::host(
                    FunctionType {
                        parameters: Vec::new(),
                        results: Vec::new(),
                    },
                    move |_| {
                        let mut task = task.lock().map_err(|_| {
                            Trap::Host("component task state lock is poisoned".into())
                        })?;
                        task.backpressure = task
                            .backpressure
                            .checked_add(1)
                            .filter(|value| *value < 65_536)
                            .ok_or_else(|| Trap::Host("component backpressure overflow".into()))?;
                        Ok(Vec::new())
                    },
                ));
            }
            ComponentCanonicalDefinition::BackpressureDec => {
                let task = self.task.clone();
                self.core_functions.push(FunctionHandle::host(
                    FunctionType {
                        parameters: Vec::new(),
                        results: Vec::new(),
                    },
                    move |_| {
                        let mut task = task.lock().map_err(|_| {
                            Trap::Host("component task state lock is poisoned".into())
                        })?;
                        task.backpressure = task
                            .backpressure
                            .checked_sub(1)
                            .ok_or_else(|| Trap::Host("component backpressure underflow".into()))?;
                        Ok(Vec::new())
                    },
                ));
            }
            ComponentCanonicalDefinition::TaskReturn { result, options } => {
                let (adapter, _) = AdapterOptions::resolve_future(options, self)?;
                let ty = ComponentFunctionType {
                    async_: false,
                    params: result
                        .map(|result| vec![("v".into(), result)])
                        .unwrap_or_default(),
                    result: None,
                };
                let plan = self
                    .context
                    .plan(&ty, CanonicalCallDirection::Lower, &adapter)?;
                let core_type = plan_core_type(&plan);
                let context = self.context.clone();
                let resources = self.resources.clone();
                let task = self.task.clone();
                self.core_functions.push(FunctionHandle::host_with_store(
                    core_type,
                    move |store, values| {
                        invoke_task_return(
                            &context, &resources, &task, &ty, &adapter, &plan, store, values,
                        )
                        .map_err(component_host_trap)
                    },
                ));
            }
            ComponentCanonicalDefinition::TaskCancel => {
                let task = self.task.clone();
                let resources = self.resources.clone();
                self.core_functions.push(FunctionHandle::host(
                    FunctionType {
                        parameters: Vec::new(),
                        results: Vec::new(),
                    },
                    move |_| {
                        let mut state = task.lock().map_err(|_| Trap::Host("component task state lock is poisoned".into()))?;
                        if !state.active || !state.cancellation_delivered {
                            return Err(Trap::Host("`task.cancel` called by task which has not been cancelled".into()));
                        }
                        if state.returned.is_some() || state.cancelled {
                            return Err(Trap::Host("task.cancel requires a delivered unresolved subtask cancellation request".into()));
                        }
                        if let Some(scope) = state.borrow_scope { resources.check_borrows_ended(scope).map_err(component_host_trap)?; }
                        state.cancelled = true;
                        Ok(Vec::new())
                    },
                ));
            }
            ComponentCanonicalDefinition::ContextGet { ty, slot } => {
                let task = self.task.clone();
                let ty = *ty;
                let slot =
                    usize::try_from(*slot).map_err(|_| invalid_index("context slot", *slot))?;
                self.core_functions.push(FunctionHandle::host(
                    FunctionType {
                        parameters: Vec::new(),
                        results: vec![context_value_type(ty)],
                    },
                    move |_| {
                        let value = task
                            .lock()
                            .map_err(|_| {
                                Trap::Host("component task state lock is poisoned".into())
                            })?
                            .context
                            .get(slot)
                            .copied()
                            .ok_or_else(|| {
                                Trap::Host("component context slot is unavailable".into())
                            })?;
                        Ok(vec![match ty {
                            ComponentContextType::I32 => Value::I32(value as u32),
                            ComponentContextType::I64 => Value::I64(value),
                        }])
                    },
                ));
            }
            ComponentCanonicalDefinition::ContextSet { ty, slot } => {
                let task = self.task.clone();
                let ty = *ty;
                let slot =
                    usize::try_from(*slot).map_err(|_| invalid_index("context slot", *slot))?;
                self.core_functions.push(FunctionHandle::host(
                    FunctionType {
                        parameters: vec![context_value_type(ty)],
                        results: Vec::new(),
                    },
                    move |values| {
                        let value = match (ty, values.first()) {
                            (ComponentContextType::I32, Some(Value::I32(value))) => {
                                u64::from(*value)
                            }
                            (ComponentContextType::I64, Some(Value::I64(value))) => *value,
                            _ => {
                                return Err(Trap::Host(
                                    "component context value type mismatch".into(),
                                ));
                            }
                        };
                        *task
                            .lock()
                            .map_err(|_| {
                                Trap::Host("component task state lock is poisoned".into())
                            })?
                            .context
                            .get_mut(slot)
                            .ok_or_else(|| {
                                Trap::Host("component context slot is unavailable".into())
                            })? = value;
                        Ok(Vec::new())
                    },
                ));
            }
            ComponentCanonicalDefinition::ThreadYield { cancellable } => {
                self.core_functions.push(threads::switch_function(
                    self.task.clone(),
                    true,
                    false,
                    false,
                    *cancellable,
                ));
            }
            ComponentCanonicalDefinition::ThreadIndex => {
                let task = self.task.clone();
                self.core_functions.push(FunctionHandle::host(
                    FunctionType {
                        parameters: vec![],
                        results: vec![core_value_type(CanonicalCoreType::I32)],
                    },
                    move |_| threads::current(&task).map(|id| vec![Value::I32(id)]),
                ));
            }
            ComponentCanonicalDefinition::ThreadNewIndirect { table_index, .. } => {
                let table = self
                    .core_tables
                    .get(index(*table_index)?)
                    .cloned()
                    .ok_or_else(|| invalid_index("Core thread table", *table_index))?;
                let task = self.task.clone();
                self.core_functions.push(FunctionHandle::host(
                    FunctionType {
                        parameters: vec![core_value_type(CanonicalCoreType::I32); 2],
                        results: vec![core_value_type(CanonicalCoreType::I32)],
                    },
                    move |values| threads::new_indirect(&task, &table, values),
                ));
            }
            ComponentCanonicalDefinition::ThreadResumeLater => {
                let task = self.task.clone();
                self.core_functions.push(FunctionHandle::host(
                    FunctionType {
                        parameters: vec![core_value_type(CanonicalCoreType::I32)],
                        results: vec![],
                    },
                    move |values| {
                        threads::resume_later(&task, expect_i32(values.first())?).map(|()| vec![])
                    },
                ));
            }
            ComponentCanonicalDefinition::ThreadSwitch {
                yield_,
                target,
                promote,
                cancellable,
            } => {
                self.core_functions.push(threads::switch_function(
                    self.task.clone(),
                    *yield_,
                    *target,
                    *promote,
                    *cancellable,
                ));
            }
            ComponentCanonicalDefinition::SubtaskDrop => {
                let waitables = self.waitables.clone();
                self.core_functions.push(guest_handle_function(
                    FunctionType {
                        parameters: vec![core_value_type(CanonicalCoreType::I32)],
                        results: Vec::new(),
                    },
                    self.waitables.clone(),
                    true,
                    move |values| {
                        waitables
                            .drop_subtask(expect_i32(values.first())?)
                            .map(|()| Vec::new())
                            .map_err(component_host_trap)
                    },
                ));
            }
            ComponentCanonicalDefinition::SubtaskCancel { async_ } => {
                let async_ = *async_;
                let waitables = self.waitables.clone();
                self.core_functions.push(FunctionHandle::host_resumable(
                    FunctionType {
                        parameters: vec![core_value_type(CanonicalCoreType::I32)],
                        results: vec![core_value_type(CanonicalCoreType::I32)],
                    },
                    move |values| {
                        let waitables = waitables.clone();
                        let mut waiter = None;
                        Box::new(move |store| {
                            let status = expect_i32(values.first()).and_then(|index| {
                                let handle =
                                    waitables.resolve(index).map_err(component_host_trap)?;
                                waitables
                                    .poll_subtask_cancel(handle, &mut waiter, store)
                                    .map_err(component_host_trap)
                            });
                            match status {
                                Ok(u32::MAX) if !async_ => Poll::Pending,
                                result => {
                                    waiter = None;
                                    Poll::Ready(result.map(|status| vec![Value::I32(status)]))
                                }
                            }
                        })
                    },
                ));
            }
            ComponentCanonicalDefinition::FutureNew { ty } => {
                self.context.future_payload(*ty)?;
                let futures = self.futures.clone();
                let waitables = self.waitables.clone();
                let ty = futures.intern_type(async_type_fingerprint(&self.context, *ty, true)?)?;
                self.core_functions.push(FunctionHandle::host(
                    FunctionType {
                        parameters: Vec::new(),
                        results: vec![core_value_type(CanonicalCoreType::I64)],
                    },
                    move |_| {
                        futures
                            .new_pair(ty)
                            .and_then(|pair| waitables.expose_pair(pair))
                            .map(|pair| vec![Value::I64(pair)])
                            .map_err(component_host_trap)
                    },
                ));
            }
            ComponentCanonicalDefinition::FutureRead { ty, options } => {
                let resources = self.resources.clone();
                let payload = self.context.future_payload(*ty)?;
                let (adapter, async_) = AdapterOptions::resolve_future(options, self)?;
                if payload.is_some() && adapter.memory.is_none() {
                    return Err(canonical_message(
                        "canonical future.read payload requires memory",
                    ));
                }
                let futures = self.futures.clone();
                let context = self.context.clone();
                let ty = futures.intern_type(async_type_fingerprint(&context, *ty, true)?)?;
                self.core_functions.push(resumable_copy_function(
                    FunctionType {
                        parameters: vec![
                            core_value_type(CanonicalCoreType::I32),
                            core_value_type(CanonicalCoreType::I32),
                        ],
                        results: vec![core_value_type(CanonicalCoreType::I32)],
                    },
                    async_,
                    self.waitables.clone(),
                    CopyEndpoint::Future(futures.clone(), ty, FutureEndKind::Readable),
                    payload,
                    move |store, values| {
                        let handle = expect_i32(values.first())?;
                        let pointer = u64::from(expect_i32(values.get(1))?);
                        validate_copy_buffer(&context, &adapter, payload, pointer, 1)
                            .map_err(component_host_trap)?;
                        let read = PendingFutureRead {
                            resources: resources.clone(),
                            context: context.clone(),
                            options: adapter.clone(),
                            memory: adapter.memory.clone(),
                            pointer,
                            payload,
                        };
                        futures
                            .read(store, handle, ty, read, true)
                            .map(ComponentFutureStatus::code)
                            .map_err(component_host_trap)
                    },
                ));
            }
            ComponentCanonicalDefinition::FutureWrite { ty, options } => {
                let resources = self.resources.clone();
                let payload = self.context.future_payload(*ty)?;
                let (adapter, async_) = AdapterOptions::resolve_future(options, self)?;
                if payload.is_some() && adapter.memory.is_none() {
                    return Err(canonical_message(
                        "canonical future.write payload requires memory",
                    ));
                }
                let futures = self.futures.clone();
                let context = self.context.clone();
                let ty = futures.intern_type(async_type_fingerprint(&context, *ty, true)?)?;
                self.core_functions.push(resumable_copy_function(
                    FunctionType {
                        parameters: vec![
                            core_value_type(CanonicalCoreType::I32),
                            core_value_type(CanonicalCoreType::I32),
                        ],
                        results: vec![core_value_type(CanonicalCoreType::I32)],
                    },
                    async_,
                    self.waitables.clone(),
                    CopyEndpoint::Future(futures.clone(), ty, FutureEndKind::Writable),
                    payload,
                    move |store, values| {
                        let handle = expect_i32(values.first())?;
                        let pointer = u64::from(expect_i32(values.get(1))?);
                        validate_copy_buffer(&context, &adapter, payload, pointer, 1)
                            .map_err(component_host_trap)?;
                        let value = StreamValues::Guest(PendingStreamRead {
                            resources: resources.clone(),
                            context: context.clone(),
                            options: adapter.clone(),
                            memory: adapter.memory.clone(),
                            pointer,
                            capacity: 1,
                            payload,
                        });
                        futures
                            .write(store, handle, ty, value, true)
                            .map(ComponentFutureStatus::code)
                            .map_err(component_host_trap)
                    },
                ));
            }
            ComponentCanonicalDefinition::FutureCancelRead { ty, async_ } => {
                self.context.future_payload(*ty)?;
                let futures = self.futures.clone();
                let ty = futures.intern_type(async_type_fingerprint(&self.context, *ty, true)?)?;
                self.core_functions.push(guest_cancel_function(
                    FunctionType {
                        parameters: vec![core_value_type(CanonicalCoreType::I32)],
                        results: vec![core_value_type(CanonicalCoreType::I32)],
                    },
                    self.waitables.clone(),
                    *async_,
                    move |values| {
                        futures
                            .cancel(expect_i32(values.first())?, ty, FutureEndKind::Readable)
                            .map(|status| vec![Value::I32(status.code())])
                            .map_err(component_host_trap)
                    },
                ));
            }
            ComponentCanonicalDefinition::FutureCancelWrite { ty, async_ } => {
                self.context.future_payload(*ty)?;
                let futures = self.futures.clone();
                let ty = futures.intern_type(async_type_fingerprint(&self.context, *ty, true)?)?;
                self.core_functions.push(guest_cancel_function(
                    FunctionType {
                        parameters: vec![core_value_type(CanonicalCoreType::I32)],
                        results: vec![core_value_type(CanonicalCoreType::I32)],
                    },
                    self.waitables.clone(),
                    *async_,
                    move |values| {
                        futures
                            .cancel(expect_i32(values.first())?, ty, FutureEndKind::Writable)
                            .map(|status| vec![Value::I32(status.code())])
                            .map_err(component_host_trap)
                    },
                ));
            }
            ComponentCanonicalDefinition::FutureDropReadable { ty } => {
                self.context.future_payload(*ty)?;
                let futures = self.futures.clone();
                let waitables = self.waitables.clone();
                let ty = futures.intern_type(async_type_fingerprint(&self.context, *ty, true)?)?;
                self.core_functions.push(guest_handle_function(
                    FunctionType {
                        parameters: vec![core_value_type(CanonicalCoreType::I32)],
                        results: Vec::new(),
                    },
                    self.waitables.clone(),
                    true,
                    move |values| {
                        let handle = expect_i32(values.first())?;
                        futures
                            .drop_end(handle, ty, FutureEndKind::Readable)
                            .map_err(component_host_trap)?;
                        waitables.join(handle, 0).map_err(component_host_trap)?;
                        Ok(Vec::new())
                    },
                ));
            }
            ComponentCanonicalDefinition::FutureDropWritable { ty } => {
                self.context.future_payload(*ty)?;
                let futures = self.futures.clone();
                let waitables = self.waitables.clone();
                let ty = futures.intern_type(async_type_fingerprint(&self.context, *ty, true)?)?;
                self.core_functions.push(guest_handle_function(
                    FunctionType {
                        parameters: vec![core_value_type(CanonicalCoreType::I32)],
                        results: Vec::new(),
                    },
                    self.waitables.clone(),
                    true,
                    move |values| {
                        let handle = expect_i32(values.first())?;
                        futures
                            .drop_end(handle, ty, FutureEndKind::Writable)
                            .map_err(component_host_trap)?;
                        waitables.join(handle, 0).map_err(component_host_trap)?;
                        Ok(Vec::new())
                    },
                ));
            }
            ComponentCanonicalDefinition::StreamNew { ty } => {
                self.context.stream_payload(*ty)?;
                let streams = self.streams.clone();
                let waitables = self.waitables.clone();
                let ty = streams.intern_type(async_type_fingerprint(&self.context, *ty, false)?)?;
                self.core_functions.push(FunctionHandle::host(
                    FunctionType {
                        parameters: Vec::new(),
                        results: vec![core_value_type(CanonicalCoreType::I64)],
                    },
                    move |_| {
                        streams
                            .new_pair(ty)
                            .and_then(|pair| waitables.expose_pair(pair))
                            .map(|pair| vec![Value::I64(pair)])
                            .map_err(component_host_trap)
                    },
                ));
            }
            ComponentCanonicalDefinition::StreamRead { ty, options } => {
                let resources = self.resources.clone();
                let payload = self.context.stream_payload(*ty)?;
                let (adapter, async_) = AdapterOptions::resolve_future(options, self)?;
                if payload.is_some() && adapter.memory.is_none() {
                    return Err(canonical_message(
                        "canonical stream.read payload requires memory",
                    ));
                }
                let streams = self.streams.clone();
                let context = self.context.clone();
                let ty = streams.intern_type(async_type_fingerprint(&context, *ty, false)?)?;
                self.core_functions.push(resumable_copy_function(
                    FunctionType {
                        parameters: vec![
                            core_value_type(CanonicalCoreType::I32),
                            core_value_type(CanonicalCoreType::I32),
                            core_value_type(CanonicalCoreType::I32),
                        ],
                        results: vec![core_value_type(CanonicalCoreType::I32)],
                    },
                    async_,
                    self.waitables.clone(),
                    CopyEndpoint::Stream(streams.clone(), ty, StreamEndKind::Readable),
                    payload,
                    move |store, values| {
                        let handle = expect_i32(values.first())?;
                        let pointer = u64::from(expect_i32(values.get(1))?);
                        let capacity = expect_i32(values.get(2))?;
                        if capacity >= COPY_PROGRESS_LIMIT {
                            return Err(Trap::Host("stream read capacity exceeds 2^28-1".into()));
                        }
                        validate_copy_buffer(&context, &adapter, payload, pointer, capacity)
                            .map_err(component_host_trap)?;
                        let read = PendingStreamRead {
                            resources: resources.clone(),
                            context: context.clone(),
                            options: adapter.clone(),
                            memory: adapter.memory.clone(),
                            pointer,
                            capacity,
                            payload,
                        };
                        streams
                            .read(store, handle, ty, read, true)
                            .map_err(component_host_trap)
                    },
                ));
            }
            ComponentCanonicalDefinition::StreamWrite { ty, options } => {
                let resources = self.resources.clone();
                let payload = self.context.stream_payload(*ty)?;
                let (adapter, async_) = AdapterOptions::resolve_future(options, self)?;
                if payload.is_some() && adapter.memory.is_none() {
                    return Err(canonical_message(
                        "canonical stream.write payload requires memory",
                    ));
                }
                let streams = self.streams.clone();
                let context = self.context.clone();
                let ty = streams.intern_type(async_type_fingerprint(&context, *ty, false)?)?;
                self.core_functions.push(resumable_copy_function(
                    FunctionType {
                        parameters: vec![
                            core_value_type(CanonicalCoreType::I32),
                            core_value_type(CanonicalCoreType::I32),
                            core_value_type(CanonicalCoreType::I32),
                        ],
                        results: vec![core_value_type(CanonicalCoreType::I32)],
                    },
                    async_,
                    self.waitables.clone(),
                    CopyEndpoint::Stream(streams.clone(), ty, StreamEndKind::Writable),
                    payload,
                    move |store, arguments| {
                        let handle = expect_i32(arguments.first())?;
                        let pointer = u64::from(expect_i32(arguments.get(1))?);
                        let length = expect_i32(arguments.get(2))?;
                        if length >= COPY_PROGRESS_LIMIT {
                            return Err(Trap::Host("stream write length exceeds 2^28-1".into()));
                        }
                        validate_copy_buffer(&context, &adapter, payload, pointer, length)
                            .map_err(component_host_trap)?;
                        let values = StreamValues::Guest(PendingStreamRead {
                            resources: resources.clone(),
                            context: context.clone(),
                            options: adapter.clone(),
                            memory: adapter.memory.clone(),
                            pointer,
                            capacity: length,
                            payload,
                        });
                        streams
                            .write(store, handle, ty, values, true)
                            .map_err(component_host_trap)
                    },
                ));
            }
            ComponentCanonicalDefinition::StreamCancelRead { ty, async_ } => {
                self.context.stream_payload(*ty)?;
                let streams = self.streams.clone();
                let ty = streams.intern_type(async_type_fingerprint(&self.context, *ty, false)?)?;
                self.core_functions.push(guest_cancel_function(
                    FunctionType {
                        parameters: vec![core_value_type(CanonicalCoreType::I32)],
                        results: vec![core_value_type(CanonicalCoreType::I32)],
                    },
                    self.waitables.clone(),
                    *async_,
                    move |values| {
                        streams
                            .cancel(expect_i32(values.first())?, ty, StreamEndKind::Readable)
                            .map(|result| vec![Value::I32(result)])
                            .map_err(component_host_trap)
                    },
                ));
            }
            ComponentCanonicalDefinition::StreamCancelWrite { ty, async_ } => {
                self.context.stream_payload(*ty)?;
                let streams = self.streams.clone();
                let ty = streams.intern_type(async_type_fingerprint(&self.context, *ty, false)?)?;
                self.core_functions.push(guest_cancel_function(
                    FunctionType {
                        parameters: vec![core_value_type(CanonicalCoreType::I32)],
                        results: vec![core_value_type(CanonicalCoreType::I32)],
                    },
                    self.waitables.clone(),
                    *async_,
                    move |values| {
                        streams
                            .cancel(expect_i32(values.first())?, ty, StreamEndKind::Writable)
                            .map(|result| vec![Value::I32(result)])
                            .map_err(component_host_trap)
                    },
                ));
            }
            ComponentCanonicalDefinition::StreamDropReadable { ty }
            | ComponentCanonicalDefinition::StreamDropWritable { ty } => {
                self.context.stream_payload(*ty)?;
                let kind = if matches!(
                    definition,
                    ComponentCanonicalDefinition::StreamDropReadable { .. }
                ) {
                    StreamEndKind::Readable
                } else {
                    StreamEndKind::Writable
                };
                let streams = self.streams.clone();
                let waitables = self.waitables.clone();
                let ty = streams.intern_type(async_type_fingerprint(&self.context, *ty, false)?)?;
                self.core_functions.push(guest_handle_store_function(
                    FunctionType {
                        parameters: vec![core_value_type(CanonicalCoreType::I32)],
                        results: Vec::new(),
                    },
                    self.waitables.clone(),
                    true,
                    move |store, values| {
                        let handle = expect_i32(values.first())?;
                        if kind == StreamEndKind::Writable {
                            streams
                                .close_host_consumer(store, handle, ty)
                                .map_err(component_host_trap)?;
                        } else {
                            streams
                                .close_host_producer(store, handle, ty)
                                .map_err(component_host_trap)?;
                        }
                        streams
                            .drop_end(handle, ty, kind)
                            .map_err(component_host_trap)?;
                        waitables.join(handle, 0).map_err(component_host_trap)?;
                        Ok(Vec::new())
                    },
                ));
            }
            ComponentCanonicalDefinition::WaitableSetNew => {
                let waitables = self.waitables.clone();
                self.core_functions.push(FunctionHandle::host(
                    FunctionType {
                        parameters: Vec::new(),
                        results: vec![core_value_type(CanonicalCoreType::I32)],
                    },
                    move |_| {
                        waitables
                            .new_set()
                            .and_then(|handle| waitables.expose(handle))
                            .map(|handle| vec![Value::I32(handle)])
                            .map_err(component_host_trap)
                    },
                ));
            }
            ComponentCanonicalDefinition::WaitableJoin => {
                let waitables = self.waitables.clone();
                let futures = self.futures.clone();
                let streams = self.streams.clone();
                self.core_functions.push(FunctionHandle::host(
                    FunctionType {
                        parameters: vec![
                            core_value_type(CanonicalCoreType::I32),
                            core_value_type(CanonicalCoreType::I32),
                        ],
                        results: Vec::new(),
                    },
                    move |values| {
                        let waitable = waitables
                            .resolve(expect_i32(values.first())?)
                            .map_err(component_host_trap)?;
                        let set = expect_i32(values.get(1))?;
                        let set = if set == 0 {
                            0
                        } else {
                            waitables.resolve(set).map_err(component_host_trap)?
                        };
                        if ComponentWaitableSetTable::is_subtask(waitable) {
                            waitables
                                .validate_subtask(waitable)
                                .map_err(component_host_trap)?;
                        } else if waitable & 0xfc00_0000 == STREAM_HANDLE_TAG {
                            streams.entry_any(waitable).map_err(component_host_trap)?;
                        } else {
                            futures.entry_any(waitable).map_err(component_host_trap)?;
                        }
                        waitables
                            .join(waitable, set)
                            .map(|()| Vec::new())
                            .map_err(component_host_trap)
                    },
                ));
            }
            ComponentCanonicalDefinition::WaitableSetPoll {
                cancellable,
                memory,
            } => {
                let memory = self
                    .core_memories
                    .get(index(*memory)?)
                    .cloned()
                    .ok_or_else(|| invalid_index("waitable-set memory", *memory))?;
                let waitables = self.waitables.clone();
                let futures = self.futures.clone();
                let streams = self.streams.clone();
                let task = self.task.clone();
                let cancellable = *cancellable;
                self.core_functions.push(FunctionHandle::host_with_store(
                    FunctionType {
                        parameters: vec![
                            core_value_type(CanonicalCoreType::I32),
                            core_value_type(CanonicalCoreType::I32),
                        ],
                        results: vec![core_value_type(CanonicalCoreType::I32)],
                    },
                    move |store, values| {
                        let set = waitables
                            .resolve(expect_i32(values.first())?)
                            .map_err(component_host_trap)?;
                        let pointer = u64::from(expect_i32(values.get(1))?);
                        let mut state = task.lock().map_err(|_| {
                            Trap::Host("component task state lock is poisoned".into())
                        })?;
                        if cancellable
                            && state.cancellation_requested
                            && !state.cancellation_delivered
                        {
                            state.cancellation_delivered = true;
                            store_waitable_event(&memory, pointer, 0, 0)
                                .map_err(component_host_trap)?;
                            return Ok(vec![Value::I32(6)]);
                        }
                        drop(state);
                        if let Some((code, waitable, payload)) =
                            take_waitable_event(store, &waitables, &futures, &streams, set)
                                .map_err(component_host_trap)?
                        {
                            store_waitable_event(
                                &memory,
                                pointer,
                                waitables.expose(waitable).map_err(component_host_trap)?,
                                payload,
                            )
                            .map_err(component_host_trap)?;
                            return Ok(vec![Value::I32(code)]);
                        }
                        store_waitable_event(&memory, pointer, 0, 0)
                            .map_err(component_host_trap)?;
                        Ok(vec![Value::I32(0)])
                    },
                ));
            }
            ComponentCanonicalDefinition::WaitableSetWait {
                cancellable,
                memory,
            } => {
                let memory = self
                    .core_memories
                    .get(index(*memory)?)
                    .cloned()
                    .ok_or_else(|| invalid_index("waitable-set memory", *memory))?;
                let waitables = self.waitables.clone();
                let futures = self.futures.clone();
                let streams = self.streams.clone();
                let task = self.task.clone();
                let cancellable = *cancellable;
                self.core_functions.push(FunctionHandle::host_resumable(
                    FunctionType {
                        parameters: vec![
                            core_value_type(CanonicalCoreType::I32),
                            core_value_type(CanonicalCoreType::I32),
                        ],
                        results: vec![core_value_type(CanonicalCoreType::I32)],
                    },
                    move |values| {
                        let (waitables, futures, streams, memory, task) = (
                            waitables.clone(),
                            futures.clone(),
                            streams.clone(),
                            memory.clone(),
                            task.clone(),
                        );
                        let mut wait = None;
                        Box::new(move |store| {
                            let poll = (|| {
                                let set = waitables
                                    .resolve(expect_i32(values.first())?)
                                    .map_err(component_host_trap)?;
                                let pointer = u64::from(expect_i32(values.get(1))?);
                                if wait.is_none() {
                                    wait = Some(
                                        waitables.begin_wait(set).map_err(component_host_trap)?,
                                    );
                                }
                                let mut state = task.lock().map_err(|_| {
                                    Trap::Host("component task state lock is poisoned".into())
                                })?;
                                if cancellable
                                    && state.cancellation_requested
                                    && !state.cancellation_delivered
                                {
                                    state.cancellation_delivered = true;
                                    store_waitable_event(&memory, pointer, 0, 0)
                                        .map_err(component_host_trap)?;
                                    return Ok(Some(vec![Value::I32(6)]));
                                }
                                drop(state);
                                waitables
                                    .progress_subtasks(store)
                                    .map_err(component_host_trap)?;
                                if let Some((code, waitable, payload)) =
                                    take_waitable_event(store, &waitables, &futures, &streams, set)
                                        .map_err(component_host_trap)?
                                {
                                    store_waitable_event(
                                        &memory,
                                        pointer,
                                        waitables.expose(waitable).map_err(component_host_trap)?,
                                        payload,
                                    )
                                    .map_err(component_host_trap)?;
                                    return Ok(Some(vec![Value::I32(code)]));
                                }
                                let mut state = task.lock().map_err(|_| {
                                    Trap::Host("component task lock is poisoned".into())
                                })?;
                                if !state.active {
                                    return Err(Trap::Host(
                                        "cannot block a synchronous task before returning".into(),
                                    ));
                                }
                                state.waiting_set = Some(set);
                                state.cancellable_block = cancellable;
                                Ok(None)
                            })();
                            match poll {
                                Ok(None) => Poll::Pending,
                                Ok(Some(values)) => {
                                    if let Ok(mut state) = task.lock() {
                                        state.waiting_set = None;
                                        state.cancellable_block = false;
                                    }
                                    wait = None;
                                    Poll::Ready(Ok(values))
                                }
                                Err(trap) => {
                                    if let Ok(mut state) = task.lock() {
                                        state.waiting_set = None;
                                        state.cancellable_block = false;
                                    }
                                    wait = None;
                                    Poll::Ready(Err(trap))
                                }
                            }
                        })
                    },
                ));
            }
            ComponentCanonicalDefinition::WaitableSetDrop => {
                let waitables = self.waitables.clone();
                self.core_functions.push(guest_handle_function(
                    FunctionType {
                        parameters: vec![core_value_type(CanonicalCoreType::I32)],
                        results: Vec::new(),
                    },
                    self.waitables.clone(),
                    true,
                    move |values| {
                        waitables
                            .drop_set(expect_i32(values.first())?)
                            .map(|()| Vec::new())
                            .map_err(component_host_trap)
                    },
                ));
            }
            ComponentCanonicalDefinition::Unsupported { name } => {
                return Err(ComponentExecutionError::new(
                    ComponentExecutionErrorKind::Unsupported,
                    format!("canonical intrinsic `{name}` is outside synchronous M15.5"),
                ));
            }
            _ => {
                return Err(ComponentExecutionError::new(
                    ComponentExecutionErrorKind::Unsupported,
                    "canonical definition is outside the current Component runtime profile",
                ));
            }
        }
        if self.core_functions.len() > previous_functions
            && !matches!(
                definition,
                ComponentCanonicalDefinition::ResourceRep { .. }
                    | ComponentCanonicalDefinition::BackpressureInc
                    | ComponentCanonicalDefinition::BackpressureDec
                    | ComponentCanonicalDefinition::ContextGet { .. }
                    | ComponentCanonicalDefinition::ContextSet { .. }
            )
        {
            let function = self.core_functions.pop().expect("new canonical function");
            self.core_functions
                .push(post_return::guard(function, self.task.clone()));
        }
        Ok(())
    }

    fn core_external(
        &self,
        kind: ComponentCoreExternalKind,
        external_index: u32,
    ) -> Result<Extern, ComponentExecutionError> {
        let index = index(external_index)?;
        match kind {
            ComponentCoreExternalKind::Func => self
                .core_functions
                .get(index)
                .cloned()
                .map(Extern::Function),
            ComponentCoreExternalKind::Table => {
                self.core_tables.get(index).cloned().map(Extern::Table)
            }
            ComponentCoreExternalKind::Memory => {
                self.core_memories.get(index).cloned().map(Extern::Memory)
            }
            ComponentCoreExternalKind::Global => {
                self.core_globals.get(index).cloned().map(Extern::Global)
            }
            ComponentCoreExternalKind::Tag => self.core_tags.get(index).cloned().map(Extern::Tag),
        }
        .ok_or_else(|| invalid_index("Core external", external_index))
    }

    fn component_external(
        &self,
        kind: ComponentExternalKind,
        external_index: u32,
    ) -> Result<ComponentExtern, ComponentExecutionError> {
        let index = index(external_index)?;
        match kind {
            ComponentExternalKind::Module => self
                .modules
                .get(index)
                .cloned()
                .map(ComponentExtern::Module),
            ComponentExternalKind::Func => self
                .component_functions
                .get(index)
                .cloned()
                .map(ComponentExtern::Func),
            ComponentExternalKind::Instance => self
                .component_instances
                .get(index)
                .cloned()
                .map(ComponentExtern::Instance),
            ComponentExternalKind::Component => self
                .components
                .get(index)
                .map(|definition| ComponentExtern::Component(definition.component.clone())),
            ComponentExternalKind::Type => self
                .context
                .document
                .types
                .get(index)
                .map(|_| ComponentExtern::Type(external_index)),
            ComponentExternalKind::Value => None,
        }
        .ok_or_else(|| invalid_index(kind.as_str(), external_index))
    }

    fn push_component_external(
        &mut self,
        kind: ComponentExternalKind,
        external: ComponentExtern,
    ) -> Result<(), ComponentExecutionError> {
        match (kind, external) {
            (ComponentExternalKind::Module, ComponentExtern::Module(value)) => {
                self.modules.push(value);
            }
            (ComponentExternalKind::Func, ComponentExtern::Func(value)) => {
                self.component_functions.push(value);
            }
            (ComponentExternalKind::Instance, ComponentExtern::Instance(value)) => {
                self.component_instances.push(value);
            }
            (ComponentExternalKind::Component, ComponentExtern::Component(value)) => {
                self.components.push(RuntimeComponent {
                    component: value,
                    outers: Vec::new(),
                    universe: self.resources.universe.clone(),
                    futures: Some(self.futures.clone()),
                    streams: Some(self.streams.clone()),
                });
            }
            (ComponentExternalKind::Type, ComponentExtern::Type(_)) => {}
            (expected, actual) => {
                return Err(ComponentExecutionError::new(
                    ComponentExecutionErrorKind::Link,
                    format!(
                        "component alias kind mismatch: expected {}, found {}",
                        expected.as_str(),
                        actual.kind().as_str()
                    ),
                ));
            }
        }
        Ok(())
    }

    fn alias_component_export(
        &mut self,
        kind: ComponentExternalKind,
        external_index: u32,
    ) -> Result<(), ComponentExecutionError> {
        let index = index(external_index)?;
        match kind {
            ComponentExternalKind::Module => self.modules.push(
                self.modules
                    .get(index)
                    .cloned()
                    .ok_or_else(|| invalid_index(kind.as_str(), external_index))?,
            ),
            ComponentExternalKind::Func => self.component_functions.push(
                self.component_functions
                    .get(index)
                    .cloned()
                    .ok_or_else(|| invalid_index(kind.as_str(), external_index))?,
            ),
            ComponentExternalKind::Instance => self.component_instances.push(
                self.component_instances
                    .get(index)
                    .cloned()
                    .ok_or_else(|| invalid_index(kind.as_str(), external_index))?,
            ),
            ComponentExternalKind::Component => self.components.push(
                self.components
                    .get(index)
                    .cloned()
                    .ok_or_else(|| invalid_index(kind.as_str(), external_index))?,
            ),
            ComponentExternalKind::Type => {}
            ComponentExternalKind::Value => {
                return Err(ComponentExecutionError::new(
                    ComponentExecutionErrorKind::Unsupported,
                    "component value exports require the future value section",
                ));
            }
        }
        Ok(())
    }

    fn push_core_external(
        &mut self,
        kind: ComponentCoreExternalKind,
        external: Extern,
    ) -> Result<(), ComponentExecutionError> {
        match (kind, external) {
            (ComponentCoreExternalKind::Func, Extern::Function(value)) => {
                self.core_functions.push(value)
            }
            (ComponentCoreExternalKind::Table, Extern::Table(value)) => {
                self.core_tables.push(value)
            }
            (ComponentCoreExternalKind::Memory, Extern::Memory(value)) => {
                self.core_memories.push(value)
            }
            (ComponentCoreExternalKind::Global, Extern::Global(value)) => {
                self.core_globals.push(value)
            }
            (ComponentCoreExternalKind::Tag, Extern::Tag(value)) => self.core_tags.push(value),
            _ => {
                return Err(ComponentExecutionError::new(
                    ComponentExecutionErrorKind::Link,
                    "Core alias external kind mismatch",
                ));
            }
        }
        Ok(())
    }
}

#[derive(Clone)]
struct AdapterOptions {
    config: CanonicalAbiConfig,
    memory: Option<MemoryHandle>,
    realloc: Option<(FunctionHandle, Arc<Mutex<ComponentTaskState>>)>,
    post_return: Option<FunctionHandle>,
    callback: Option<AsyncCallback>,
    // A queued subtask retains its caller's adapter. A weak membership reference
    // avoids making the caller's scheduler own itself through its pending jobs.
    waitables: std::sync::Weak<Mutex<WaitableSetInner>>,
    futures: std::sync::Weak<Mutex<FutureTableInner>>,
    streams: std::sync::Weak<Mutex<StreamTableInner>>,
}

#[derive(Clone)]
struct AsyncCallback {
    function: FunctionHandle,
    waitables: ComponentWaitableSetTable,
    futures: ComponentFutureTable,
    streams: ComponentStreamTable,
}

impl AdapterOptions {
    fn lower_endpoint(&self, handle: u32) -> Result<u32, ComponentExecutionError> {
        self.waitables.upgrade().map_or(Ok(handle), |inner| {
            ComponentWaitableSetTable { inner }.expose(handle)
        })
    }

    fn lift_endpoint(
        &self,
        handle: u32,
        future: bool,
    ) -> Result<CanonicalValue, ComponentExecutionError> {
        let mut transferred = handle;
        if let Some(inner) = self.waitables.upgrade() {
            let table = ComponentWaitableSetTable { inner };
            transferred = table.resolve(handle)?;
            let status = if future {
                if let Some(inner) = self.futures.upgrade() {
                    let entry = ComponentFutureTable {
                        inner,
                        signal: AsyncEventSignal::default(),
                    }
                    .entry_any(transferred)?;
                    if entry.kind != FutureEndKind::Readable {
                        return Err(resource_error("cannot lift writable future end"));
                    }
                    let status = entry
                        .shared
                        .state
                        .lock()
                        .map_err(|_| resource_error("future state lock is poisoned"))?
                        .readable;
                    Some(status)
                } else {
                    None
                }
            } else if let Some(inner) = self.streams.upgrade() {
                let entry = ComponentStreamTable {
                    inner,
                    signal: AsyncEventSignal::default(),
                }
                .entry_any(transferred)?;
                if entry.kind != StreamEndKind::Readable {
                    return Err(resource_error("cannot lift writable stream end"));
                }
                let status = entry
                    .shared
                    .state
                    .lock()
                    .map_err(|_| resource_error("stream state lock is poisoned"))?
                    .readable;
                Some(status)
            } else {
                None
            };
            match status {
                Some(FutureEndState::Done) => {
                    return Err(resource_error(if future {
                        "cannot lift future after previous read succeeded"
                    } else {
                        "cannot lift stream after being notified that the writable end dropped"
                    }));
                }
                Some(FutureEndState::Copying) => {
                    return Err(resource_error(if future {
                        "cannot lift busy future"
                    } else {
                        "cannot remove busy stream"
                    }));
                }
                _ => {}
            }
            let inner = table
                .inner
                .lock()
                .map_err(|_| resource_error("waitable-set table lock is poisoned"))?;
            if inner.sync_waiters.contains(&transferred) {
                return Err(resource_error(
                    "cannot transfer an endpoint with a synchronous waiter",
                ));
            }
            if inner
                .sets
                .values()
                .any(|members| members.contains(&transferred))
            {
                return Err(resource_error(if future {
                    "cannot lift future while it's in a waitable set"
                } else {
                    "cannot lift stream while it's in a waitable set"
                }));
            }
            drop(inner);
            table.remove_guest(handle)?;
        }
        Ok(if future {
            CanonicalValue::Future(transferred)
        } else {
            CanonicalValue::Stream(transferred)
        })
    }

    fn resolve_future(
        options: &[ComponentCanonicalOption],
        state: &InstantiationState,
    ) -> Result<(Self, bool), ComponentExecutionError> {
        Self::resolve_with_async(options, state, true)
    }

    fn resolve_with_async(
        options: &[ComponentCanonicalOption],
        state: &InstantiationState,
        allow_async: bool,
    ) -> Result<(Self, bool), ComponentExecutionError> {
        // Engine limits apply to every adapter, including nested/async payloads.
        // Memory width and encoding are selected by the component's canon opts,
        // not by the embedding's defaults for standalone WIT layout queries.
        let mut config = CanonicalAbiConfig {
            memory: CanonicalMemory::Memory32,
            string_encoding: CanonicalStringEncoding::Utf8,
            async_callback: false,
            ..state.canonical_config
        };
        let mut memory = None;
        let mut realloc = None;
        let mut post_return = None;
        let mut callback = None;
        let mut async_ = false;
        for option in options {
            match *option {
                ComponentCanonicalOption::Utf8 => {
                    config.string_encoding = CanonicalStringEncoding::Utf8
                }
                ComponentCanonicalOption::Utf16 => {
                    config.string_encoding = CanonicalStringEncoding::Utf16
                }
                ComponentCanonicalOption::CompactUtf16 => {
                    config.string_encoding = CanonicalStringEncoding::CompactUtf16
                }
                ComponentCanonicalOption::Memory(selected_index) => {
                    let selected = state
                        .core_memories
                        .get(index(selected_index)?)
                        .cloned()
                        .ok_or_else(|| invalid_index("canonical memory", selected_index))?;
                    config.memory = match selected
                        .index_type()
                        .map_err(ComponentExecutionError::from)?
                    {
                        wasmd_types::IndexType::I32 => CanonicalMemory::Memory32,
                        wasmd_types::IndexType::I64 => CanonicalMemory::Memory64,
                    };
                    memory = Some(selected);
                }
                ComponentCanonicalOption::Realloc(selected_index) => {
                    realloc = Some((
                        state
                            .core_functions
                            .get(index(selected_index)?)
                            .cloned()
                            .ok_or_else(|| invalid_index("canonical realloc", selected_index))?,
                        state.task.clone(),
                    ));
                }
                ComponentCanonicalOption::PostReturn(selected_index) => {
                    post_return = Some(
                        state
                            .core_functions
                            .get(index(selected_index)?)
                            .cloned()
                            .ok_or_else(|| {
                                invalid_index("canonical post-return", selected_index)
                            })?,
                    );
                }
                ComponentCanonicalOption::Async if allow_async => async_ = true,
                ComponentCanonicalOption::Callback(selected_index) if allow_async => {
                    config.async_callback = true;
                    callback = Some(AsyncCallback {
                        function: state
                            .core_functions
                            .get(index(selected_index)?)
                            .cloned()
                            .ok_or_else(|| invalid_index("canonical callback", selected_index))?,
                        waitables: state.waitables.clone(),
                        futures: state.futures.clone(),
                        streams: state.streams.clone(),
                    });
                }
                ComponentCanonicalOption::Async
                | ComponentCanonicalOption::Callback(_)
                | ComponentCanonicalOption::Gc => {
                    return Err(ComponentExecutionError::new(
                        ComponentExecutionErrorKind::Unsupported,
                        "async/GC canonical options are outside synchronous M15.5",
                    ));
                }
                ComponentCanonicalOption::CoreType(_) => {}
            }
        }
        Ok((
            Self {
                config,
                memory,
                realloc,
                post_return,
                callback,
                waitables: Arc::downgrade(&state.waitables.inner),
                futures: Arc::downgrade(&state.futures.inner),
                streams: Arc::downgrade(&state.streams.inner),
            },
            async_,
        ))
    }
}

#[derive(Debug)]
struct TypeContext {
    nominals: Mutex<HashMap<u32, u64>>,
    document: WitDocument,
    functions: HashMap<u32, ComponentFunctionType>,
    resources: HashMap<u32, (u32, Option<u32>, bool)>,
    definitions: Vec<ComponentTypeDefinition>,
}

fn resolve_outer_type(
    definition: &ComponentTypeDefinition,
    outers: &[OuterEnvironment],
) -> Result<ComponentTypeDefinition, ComponentExecutionError> {
    let mut definition = definition.clone();
    for _ in 0..100 {
        let ComponentTypeDefinition::OuterAlias { count, index } = definition else {
            return Ok(definition);
        };
        if count == 0 {
            return Err(invalid_index("outer component type scope", count));
        }
        definition = outers
            .get((count - 1) as usize)
            .and_then(|outer| outer.types.get(index as usize))
            .cloned()
            .ok_or_else(|| {
                ComponentExecutionError::new(
                    ComponentExecutionErrorKind::Link,
                    format!(
                        "outer component type index {index} is unavailable in scope {count} ({} captured scopes)",
                        outers.len()
                    ),
                )
            })?;
    }
    Err(ComponentExecutionError::new(
        ComponentExecutionErrorKind::Link,
        "outer component type alias chain exceeded 100 levels",
    ))
}

impl TypeContext {
    fn new(
        component: &Component,
        outers: &[OuterEnvironment],
    ) -> Result<Self, ComponentExecutionError> {
        Self::from_definitions(&component.metadata.executable.types, outers)
    }

    fn from_definitions(
        source_definitions: &[ComponentTypeDefinition],
        outers: &[OuterEnvironment],
    ) -> Result<Self, ComponentExecutionError> {
        let source_definitions = value_projections::expand(source_definitions, outers)?;
        let mut types = Vec::new();
        let mut definitions = Vec::new();
        let mut functions = HashMap::new();
        let mut resources = HashMap::new();
        let mut resource_identities = HashMap::new();
        for (index, source_definition) in source_definitions.iter().enumerate() {
            let index_u32 =
                u32::try_from(index).map_err(|_| invalid_index("component type", u32::MAX))?;
            let definition = match resolve_outer_type(source_definition, outers) {
                Ok(definition) => definition,
                Err(_)
                    if matches!(
                        source_definition,
                        ComponentTypeDefinition::OuterAlias { .. }
                    ) =>
                {
                    // Some toolchains retain type-only outer aliases in the enclosing
                    // component's flattened metadata. They are resolved when projected into
                    // the nested type scope that owns them; until then they have no runtime
                    // representation and must not prevent component instantiation.
                    source_definition.clone()
                }
                Err(error) => return Err(error),
            };
            let kind = match &definition {
                ComponentTypeDefinition::Defined(defined) => convert_defined_to_wit(defined),
                ComponentTypeDefinition::Func(function) => {
                    functions.insert(index_u32, function.clone());
                    WitTypeDefinitionKind::Resource
                }
                ComponentTypeDefinition::Resource {
                    destructor,
                    identity,
                    defined,
                } => {
                    let next_identity = resource_identities.len() as u32;
                    let identity = match source_definition {
                        ComponentTypeDefinition::OuterAlias { count, index } => {
                            wasmd_component_types::ComponentResourceIdentity::Outer {
                                count: *count,
                                index: *index,
                            }
                        }
                        _ => identity.clone(),
                    };
                    let identity = *resource_identities.entry(identity).or_insert(next_identity);
                    resources.insert(index_u32, (identity, *destructor, *defined));
                    WitTypeDefinitionKind::Resource
                }
                _ => WitTypeDefinitionKind::Resource,
            };
            let mut definition = definition;
            if let (
                ComponentTypeDefinition::OuterAlias { count, index },
                ComponentTypeDefinition::Resource { identity, .. },
            ) = (source_definition, &mut definition)
            {
                *identity = wasmd_component_types::ComponentResourceIdentity::Outer {
                    count: *count,
                    index: *index,
                };
            }
            definitions.push(definition);
            types.push(WitTypeDefinition {
                external_id: None,
                id: WitTypeId(index),
                name: None,
                owner: WitTypeOwner::None,
                kind,
            });
        }
        Ok(Self {
            nominals: Mutex::new(HashMap::new()),
            document: WitDocument {
                root_package: String::new(),
                packages: Vec::new(),
                types,
                sources: Vec::new(),
            },
            functions,
            resources,
            definitions,
        })
    }

    fn function_type(&self, index: u32) -> Result<&ComponentFunctionType, ComponentExecutionError> {
        self.functions
            .get(&index)
            .ok_or_else(|| invalid_index("component function type", index))
    }

    fn future_payload(&self, index: u32) -> Result<Option<WitType>, ComponentExecutionError> {
        match self.document.types.get(index as usize).map(|ty| &ty.kind) {
            Some(WitTypeDefinitionKind::Future(payload)) => Ok(*payload),
            _ => Err(ComponentExecutionError::new(
                ComponentExecutionErrorKind::InvalidIndex,
                format!("component type {index} is not a future type"),
            )),
        }
    }

    fn stream_payload(&self, index: u32) -> Result<Option<WitType>, ComponentExecutionError> {
        match self.document.types.get(index as usize).map(|ty| &ty.kind) {
            Some(WitTypeDefinitionKind::Stream(payload)) => Ok(*payload),
            _ => Err(ComponentExecutionError::new(
                ComponentExecutionErrorKind::InvalidIndex,
                format!("component type {index} is not a stream type"),
            )),
        }
    }

    fn resource_destructor(&self, index: u32) -> Option<u32> {
        self.resources
            .get(&index)
            .and_then(|(_, destructor, _)| *destructor)
    }

    fn resource_identity(&self, index: u32) -> Result<u32, ComponentExecutionError> {
        self.resources
            .get(&index)
            .map(|(identity, _, _)| *identity)
            .ok_or_else(|| invalid_index("component resource type", index))
    }

    fn resource_defined(&self, index: u32) -> Result<bool, ComponentExecutionError> {
        self.resources
            .get(&index)
            .map(|(_, _, defined)| *defined)
            .ok_or_else(|| invalid_index("component resource type", index))
    }

    fn resource_allows_alias(&self, index: u32) -> Result<bool, ComponentExecutionError> {
        let (identity, _, defined) = self
            .resources
            .get(&index)
            .ok_or_else(|| invalid_index("component resource type", index))?;
        Ok(!defined
            || (self.resources.len() > 1
                && self
                    .resources
                    .values()
                    .all(|(candidate, _, _)| candidate == identity)))
    }

    fn wit_function(&self, ty: &ComponentFunctionType) -> WitFunction {
        WitFunction {
            external_id: None,
            name: String::new(),
            kind: WitFunctionKind::Freestanding,
            async_: ty.async_,
            resource: None,
            params: ty
                .params
                .iter()
                .map(|(name, ty)| WitParameter {
                    name: name.clone(),
                    ty: convert_value_to_wit(*ty),
                })
                .collect(),
            result: ty.result.map(convert_value_to_wit),
        }
    }

    fn plan(
        &self,
        ty: &ComponentFunctionType,
        direction: CanonicalCallDirection,
        options: &AdapterOptions,
    ) -> Result<crate::CanonicalFunctionPlan, ComponentExecutionError> {
        CanonicalAbi::new(&self.document, options.config)
            .function_plan(&self.wit_function(ty), direction)
            .map_err(|error| {
                ComponentExecutionError::new(
                    ComponentExecutionErrorKind::CanonicalAbi,
                    error.to_string(),
                )
            })
    }
}

fn direct_resource_type(
    context: &TypeContext,
    mut ty: WitType,
    owned: bool,
) -> Result<u32, ComponentExecutionError> {
    for _ in 0..100 {
        let WitType::Id(id) = ty else {
            break;
        };
        match wit_definition(context, id)? {
            WitTypeDefinitionKind::Alias(alias) => ty = *alias,
            WitTypeDefinitionKind::Own(resource) if owned => {
                return context.resource_identity(resource.0 as u32);
            }
            WitTypeDefinitionKind::Borrow(resource) if !owned => {
                return context.resource_identity(resource.0 as u32);
            }
            _ => break,
        }
    }
    Err(resource_error(
        "host resource function result is not a direct resource handle",
    ))
}

fn nested_owned_resource_type(
    context: &TypeContext,
    ty: WitType,
    depth: u32,
) -> Result<u32, ComponentExecutionError> {
    if depth >= 100 {
        return Err(resource_error("nested host resource result is too deep"));
    }
    let WitType::Id(id) = ty else {
        return Err(resource_error(
            "host function result contains no owned resource",
        ));
    };
    match wit_definition(context, id)? {
        WitTypeDefinitionKind::Own(resource) => context.resource_identity(resource.0 as u32),
        WitTypeDefinitionKind::Alias(ty)
        | WitTypeDefinitionKind::Option(ty)
        | WitTypeDefinitionKind::List(ty)
        | WitTypeDefinitionKind::FixedLengthList(ty, _)
        | WitTypeDefinitionKind::Result { ok: Some(ty), .. } => {
            nested_owned_resource_type(context, *ty, depth + 1)
        }
        WitTypeDefinitionKind::Tuple(types) => types
            .iter()
            .find_map(|ty| nested_owned_resource_type(context, *ty, depth + 1).ok())
            .ok_or_else(|| resource_error("host function result contains no owned resource")),
        WitTypeDefinitionKind::Record(fields) => fields
            .iter()
            .find_map(|field| nested_owned_resource_type(context, field.ty, depth + 1).ok())
            .ok_or_else(|| resource_error("host function result contains no owned resource")),
        _ => Err(resource_error(
            "host function result contains no owned resource",
        )),
    }
}

pub(crate) fn bind_component_world(
    component: &Component,
    document: &WitDocument,
    world_name: &str,
) -> Result<ComponentWorldBinding, ComponentExecutionError> {
    let world = document
        .packages
        .iter()
        .flat_map(|package| &package.worlds)
        .find(|world| world.name == world_name || world.canonical_name == world_name)
        .ok_or_else(|| {
            ComponentExecutionError::new(
                ComponentExecutionErrorKind::Link,
                format!("WIT world `{world_name}` was not found"),
            )
        })?;
    let context = TypeContext::new(component, &[])?;
    let imports = bind_world_items(
        &world.imports,
        &component.metadata.imports,
        &component.metadata.exports,
        true,
        component,
        &context,
        document,
    )?;
    let exports = bind_world_items(
        &world.exports,
        &component.metadata.imports,
        &component.metadata.exports,
        false,
        component,
        &context,
        document,
    )?;
    for import in &component.metadata.imports {
        if !imports
            .iter()
            .any(|binding| binding.component_name == import.name.name)
            && !matches!(import.ty, ComponentTypeRef::Type(_))
        {
            return Err(ComponentExecutionError::new(
                ComponentExecutionErrorKind::Link,
                format!(
                    "component import `{}` is not declared by WIT world `{}`",
                    import.name.name, world.canonical_name
                ),
            ));
        }
    }
    Ok(ComponentWorldBinding {
        world: world.canonical_name.clone(),
        imports,
        exports,
    })
}

#[allow(clippy::too_many_arguments)]
fn bind_world_items(
    items: &[WitWorldItem],
    component_imports: &[wasmd_component_types::ComponentImport],
    component_exports: &[wasmd_component_types::ComponentExport],
    imports: bool,
    component: &Component,
    context: &TypeContext,
    document: &WitDocument,
) -> Result<Vec<ComponentWorldBindingItem>, ComponentExecutionError> {
    let mut bindings: Vec<ComponentWorldBindingItem> = Vec::with_capacity(items.len());
    for item in items {
        let expected = world_item_kind(item);
        let (actual_kind, function_type, component_name) = if imports {
            let selected = annotations::select_world_external(
                component_imports.iter().map(|external| &external.name),
                &item.name,
                "import",
            )?;
            let external = &component_imports[selected];
            let function_type = match external.ty {
                ComponentTypeRef::Func(index) => {
                    let ty = context.function_type(index)?;
                    Some((context.document.clone(), context.wit_function(ty)))
                }
                _ => None,
            };
            (
                external.ty.kind(),
                function_type,
                external.name.name.clone(),
            )
        } else {
            let selected = annotations::select_world_external(
                component_exports.iter().map(|external| &external.name),
                &item.name,
                "export",
            )?;
            let external = &component_exports[selected];
            let function_type = component_export_wit_function(component, external, 0)?;
            (external.kind, function_type, external.name.name.clone())
        };
        if bindings
            .iter()
            .any(|binding| binding.component_name == component_name)
        {
            return Err(ComponentExecutionError::new(
                ComponentExecutionErrorKind::Link,
                format!(
                    "component external `{component_name}` is selected by multiple WIT world items"
                ),
            ));
        }
        if actual_kind != expected {
            return Err(ComponentExecutionError::new(
                ComponentExecutionErrorKind::Link,
                format!(
                    "WIT world item `{}` requires {}, component provides {}",
                    item.name,
                    expected.as_str(),
                    actual_kind.as_str()
                ),
            ));
        }
        if let WitWorldItemKind::Function(wit_function) = &item.kind {
            let (component_document, component_function) = function_type.ok_or_else(|| {
                ComponentExecutionError::new(
                    ComponentExecutionErrorKind::Link,
                    format!("cannot resolve component function type for `{}`", item.name),
                )
            })?;
            if !wit_functions_equivalent(
                &component_document,
                &component_function,
                document,
                wit_function,
            ) {
                return Err(ComponentExecutionError::new(
                    ComponentExecutionErrorKind::Link,
                    format!(
                        "component function `{}` does not match its WIT signature",
                        item.name
                    ),
                ));
            }
        }
        bindings.push(ComponentWorldBindingItem {
            name: item.name.clone(),
            kind: expected,
            component_name,
        });
    }
    Ok(bindings)
}

fn component_export_wit_function(
    component: &Component,
    export: &wasmd_component_types::ComponentExport,
    depth: u32,
) -> Result<Option<(WitDocument, WitFunction)>, ComponentExecutionError> {
    if depth > 100 {
        return Err(ComponentExecutionError::new(
            ComponentExecutionErrorKind::Link,
            "component export type traversal exceeded 100 levels",
        ));
    }
    let context = TypeContext::new(component, &[])?;
    if let Some(ComponentTypeRef::Func(index)) = export.ty {
        let ty = context.function_type(index)?;
        return Ok(Some((context.document.clone(), context.wit_function(ty))));
    }
    let mut functions = component
        .metadata
        .imports
        .iter()
        .filter_map(|import| match import.ty {
            ComponentTypeRef::Func(index) => Some(Some(index)),
            _ => None,
        })
        .collect::<Vec<_>>();
    for initializer in &component.metadata.executable.initializers {
        match initializer {
            ComponentInitializer::Canonical(index) => {
                if let Some(ComponentCanonicalDefinition::Lift { type_index, .. }) =
                    component.metadata.executable.canonicals.get(*index)
                {
                    functions.push(Some(*type_index));
                }
            }
            ComponentInitializer::Alias(alias_index) => {
                if let Some(ComponentAliasDefinition::InstanceExport {
                    kind: ComponentExternalKind::Func,
                    ..
                }) = component.metadata.executable.aliases.get(*alias_index)
                {
                    functions.push(None);
                }
            }
            ComponentInitializer::Export(export_index) => {
                if let Some(export) = component.metadata.exports.get(*export_index) {
                    if export.kind == ComponentExternalKind::Func {
                        functions.push(functions.get(index(export.index)?).copied().flatten());
                    }
                }
            }
            _ => {}
        }
    }
    if let Some(type_index) = functions.get(index(export.index)?).copied().flatten() {
        let ty = context.function_type(type_index)?;
        return Ok(Some((context.document.clone(), context.wit_function(ty))));
    }
    resolve_aliased_export_function(component, export.index, depth + 1)
}

fn resolve_aliased_export_function(
    component: &Component,
    function_index: u32,
    depth: u32,
) -> Result<Option<(WitDocument, WitFunction)>, ComponentExecutionError> {
    let imported_functions = component
        .metadata
        .imports
        .iter()
        .filter(|import| matches!(import.ty, ComponentTypeRef::Func(_)))
        .count();
    let mut current = imported_functions;
    for initializer in &component.metadata.executable.initializers {
        match initializer {
            ComponentInitializer::Canonical(index) => {
                if matches!(
                    component.metadata.executable.canonicals.get(*index),
                    Some(ComponentCanonicalDefinition::Lift { .. })
                ) {
                    current += 1;
                }
            }
            ComponentInitializer::Alias(alias_index) => {
                let Some(ComponentAliasDefinition::InstanceExport {
                    kind: ComponentExternalKind::Func,
                    instance_index,
                    name,
                }) = component.metadata.executable.aliases.get(*alias_index)
                else {
                    continue;
                };
                if current == index(function_index)? {
                    return resolve_instance_export_function(
                        component,
                        *instance_index,
                        name,
                        depth,
                    );
                }
                current += 1;
            }
            ComponentInitializer::Export(export_index) => {
                let Some(export) = component.metadata.exports.get(*export_index) else {
                    continue;
                };
                if export.kind != ComponentExternalKind::Func {
                    continue;
                }
                if current == index(function_index)? {
                    return resolve_aliased_export_function(component, export.index, depth + 1);
                }
                current += 1;
            }
            _ => {}
        }
    }
    Ok(None)
}

fn resolve_instance_export_function(
    component: &Component,
    instance_index: u32,
    name: &str,
    depth: u32,
) -> Result<Option<(WitDocument, WitFunction)>, ComponentExecutionError> {
    let imported_instances = component
        .metadata
        .imports
        .iter()
        .filter(|import| matches!(import.ty, ComponentTypeRef::Instance(_)))
        .count();
    let instance_index = index(instance_index)?;
    let Some(definition) = instance_index
        .checked_sub(imported_instances)
        .and_then(|index| component.metadata.executable.instances.get(index))
    else {
        return Ok(None);
    };
    match definition {
        ComponentInstanceDefinition::Instantiate {
            component_index, ..
        } => {
            let imported_components = component
                .metadata
                .imports
                .iter()
                .filter(|import| matches!(import.ty, ComponentTypeRef::Component(_)))
                .count();
            let component_index = index(*component_index)?;
            let Some(nested) = component_index
                .checked_sub(imported_components)
                .and_then(|index| component.nested.get(index))
            else {
                return Ok(None);
            };
            let Some(export) = nested.metadata.exports.iter().find(|export| {
                export.name.name == name && export.kind == ComponentExternalKind::Func
            }) else {
                return Ok(None);
            };
            component_export_wit_function(nested, export, depth)
        }
        ComponentInstanceDefinition::FromExports(exports) => {
            let Some(export) = exports
                .iter()
                .find(|export| export.name == name && export.kind == ComponentExternalKind::Func)
            else {
                return Ok(None);
            };
            let synthetic = wasmd_component_types::ComponentExport {
                name: wasmd_component_types::ComponentExternName {
                    name: export.name.clone(),
                    implements: None,
                    version_suffix: None,
                    external_id: None,
                },
                kind: export.kind,
                index: export.index,
                ty: None,
            };
            component_export_wit_function(component, &synthetic, depth)
        }
    }
}

fn world_item_kind(item: &WitWorldItem) -> ComponentExternalKind {
    match item.kind {
        WitWorldItemKind::Interface(_) => ComponentExternalKind::Instance,
        WitWorldItemKind::Function(_) => ComponentExternalKind::Func,
        WitWorldItemKind::Type(_) => ComponentExternalKind::Type,
    }
}

fn missing_world_external(direction: &str, name: &str) -> ComponentExecutionError {
    ComponentExecutionError::new(
        ComponentExecutionErrorKind::Link,
        format!("component is missing WIT world {direction} `{name}`"),
    )
}

fn wit_functions_equivalent(
    left_document: &WitDocument,
    left: &WitFunction,
    right_document: &WitDocument,
    right: &WitFunction,
) -> bool {
    left.async_ == right.async_
        && left.params.len() == right.params.len()
        && left.params.iter().zip(&right.params).all(|(left, right)| {
            left.name == right.name
                && wit_types_equivalent(left_document, left.ty, right_document, right.ty, 0)
        })
        && match (left.result, right.result) {
            (None, None) => true,
            (Some(left), Some(right)) => {
                wit_types_equivalent(left_document, left, right_document, right, 0)
            }
            _ => false,
        }
}

#[allow(clippy::too_many_lines)]
fn wit_types_equivalent(
    left_document: &WitDocument,
    left: WitType,
    right_document: &WitDocument,
    right: WitType,
    depth: u32,
) -> bool {
    if depth > 100 {
        return false;
    }
    match (left, right) {
        (WitType::Id(left), WitType::Id(right)) => {
            let Some(left) = left_document.types.get(left.0) else {
                return false;
            };
            let Some(right) = right_document.types.get(right.0) else {
                return false;
            };
            wit_definitions_equivalent(
                left_document,
                &left.kind,
                right_document,
                &right.kind,
                depth + 1,
            )
        }
        (WitType::Id(left), right) => {
            left_document
                .types
                .get(left.0)
                .is_some_and(|left| match left.kind {
                    WitTypeDefinitionKind::Alias(value) => {
                        wit_types_equivalent(left_document, value, right_document, right, depth + 1)
                    }
                    _ => false,
                })
        }
        (left, WitType::Id(right)) => {
            right_document
                .types
                .get(right.0)
                .is_some_and(|right| match right.kind {
                    WitTypeDefinitionKind::Alias(value) => {
                        wit_types_equivalent(left_document, left, right_document, value, depth + 1)
                    }
                    _ => false,
                })
        }
        _ => left == right,
    }
}

#[allow(clippy::too_many_lines)]
fn wit_definitions_equivalent(
    left_document: &WitDocument,
    left: &WitTypeDefinitionKind,
    right_document: &WitDocument,
    right: &WitTypeDefinitionKind,
    depth: u32,
) -> bool {
    let types =
        |left, right| wit_types_equivalent(left_document, left, right_document, right, depth + 1);
    match (left, right) {
        (WitTypeDefinitionKind::Alias(left), WitTypeDefinitionKind::Alias(right))
        | (WitTypeDefinitionKind::List(left), WitTypeDefinitionKind::List(right))
        | (WitTypeDefinitionKind::Option(left), WitTypeDefinitionKind::Option(right)) => {
            types(*left, *right)
        }
        (WitTypeDefinitionKind::Alias(WitType::Id(left)), right) => {
            left_document.types.get(left.0).is_some_and(|left| {
                wit_definitions_equivalent(
                    left_document,
                    &left.kind,
                    right_document,
                    right,
                    depth + 1,
                )
            })
        }
        (left, WitTypeDefinitionKind::Alias(WitType::Id(right))) => {
            right_document.types.get(right.0).is_some_and(|right| {
                wit_definitions_equivalent(
                    left_document,
                    left,
                    right_document,
                    &right.kind,
                    depth + 1,
                )
            })
        }
        (WitTypeDefinitionKind::Resource, WitTypeDefinitionKind::Resource) => true,
        (WitTypeDefinitionKind::Own(left), WitTypeDefinitionKind::Own(right))
        | (WitTypeDefinitionKind::Borrow(left), WitTypeDefinitionKind::Borrow(right)) => {
            types(WitType::Id(*left), WitType::Id(*right))
        }
        (
            WitTypeDefinitionKind::Map(left_key, left_value),
            WitTypeDefinitionKind::Map(right_key, right_value),
        ) => types(*left_key, *right_key) && types(*left_value, *right_value),
        (
            WitTypeDefinitionKind::FixedLengthList(left, left_len),
            WitTypeDefinitionKind::FixedLengthList(right, right_len),
        ) => left_len == right_len && types(*left, *right),
        (WitTypeDefinitionKind::Tuple(left), WitTypeDefinitionKind::Tuple(right)) => {
            left.len() == right.len()
                && left
                    .iter()
                    .zip(right)
                    .all(|(left, right)| types(*left, *right))
        }
        (WitTypeDefinitionKind::Record(left), WitTypeDefinitionKind::Record(right)) => {
            left.len() == right.len()
                && left
                    .iter()
                    .zip(right)
                    .all(|(left, right)| left.name == right.name && types(left.ty, right.ty))
        }
        (WitTypeDefinitionKind::Variant(left), WitTypeDefinitionKind::Variant(right)) => {
            left.len() == right.len()
                && left.iter().zip(right).all(|(left, right)| {
                    left.name == right.name
                        && match (left.ty, right.ty) {
                            (None, None) => true,
                            (Some(left), Some(right)) => types(left, right),
                            _ => false,
                        }
                })
        }
        (WitTypeDefinitionKind::Flags(left), WitTypeDefinitionKind::Flags(right))
        | (WitTypeDefinitionKind::Enum(left), WitTypeDefinitionKind::Enum(right)) => left == right,
        (
            WitTypeDefinitionKind::Result {
                ok: left_ok,
                err: left_err,
            },
            WitTypeDefinitionKind::Result {
                ok: right_ok,
                err: right_err,
            },
        ) => {
            optional_types_equivalent(*left_ok, *right_ok, &types)
                && optional_types_equivalent(*left_err, *right_err, &types)
        }
        (WitTypeDefinitionKind::Future(left), WitTypeDefinitionKind::Future(right))
        | (WitTypeDefinitionKind::Stream(left), WitTypeDefinitionKind::Stream(right)) => {
            optional_types_equivalent(*left, *right, &types)
        }
        _ => false,
    }
}

fn optional_types_equivalent(
    left: Option<WitType>,
    right: Option<WitType>,
    equivalent: &impl Fn(WitType, WitType) -> bool,
) -> bool {
    match (left, right) {
        (None, None) => true,
        (Some(left), Some(right)) => equivalent(left, right),
        _ => false,
    }
}

fn convert_defined_to_wit(defined: &ComponentDefinedType) -> WitTypeDefinitionKind {
    match defined {
        ComponentDefinedType::Primitive(primitive) => {
            WitTypeDefinitionKind::Alias(convert_primitive_to_wit(*primitive))
        }
        ComponentDefinedType::Record(fields) => WitTypeDefinitionKind::Record(
            fields
                .iter()
                .map(|(name, ty)| WitField {
                    name: name.clone(),
                    ty: convert_value_to_wit(*ty),
                })
                .collect(),
        ),
        ComponentDefinedType::Variant(cases) => WitTypeDefinitionKind::Variant(
            cases
                .iter()
                .map(|(name, ty)| WitCase {
                    name: name.clone(),
                    ty: ty.map(convert_value_to_wit),
                })
                .collect(),
        ),
        ComponentDefinedType::List(ty) => WitTypeDefinitionKind::List(convert_value_to_wit(*ty)),
        ComponentDefinedType::Map(key, value) => {
            WitTypeDefinitionKind::Map(convert_value_to_wit(*key), convert_value_to_wit(*value))
        }
        ComponentDefinedType::FixedLengthList(ty, length) => {
            WitTypeDefinitionKind::FixedLengthList(convert_value_to_wit(*ty), *length)
        }
        ComponentDefinedType::Tuple(types) => {
            WitTypeDefinitionKind::Tuple(types.iter().copied().map(convert_value_to_wit).collect())
        }
        ComponentDefinedType::Flags(labels) => WitTypeDefinitionKind::Flags(labels.clone()),
        ComponentDefinedType::Enum(cases) => WitTypeDefinitionKind::Enum(cases.clone()),
        ComponentDefinedType::Option(ty) => {
            WitTypeDefinitionKind::Option(convert_value_to_wit(*ty))
        }
        ComponentDefinedType::Result { ok, err } => WitTypeDefinitionKind::Result {
            ok: ok.map(convert_value_to_wit),
            err: err.map(convert_value_to_wit),
        },
        ComponentDefinedType::Own(resource) => {
            WitTypeDefinitionKind::Own(WitTypeId(*resource as usize))
        }
        ComponentDefinedType::Borrow(resource) => {
            WitTypeDefinitionKind::Borrow(WitTypeId(*resource as usize))
        }
        ComponentDefinedType::Future(ty) => {
            WitTypeDefinitionKind::Future(ty.map(convert_value_to_wit))
        }
        ComponentDefinedType::Stream(ty) => {
            WitTypeDefinitionKind::Stream(ty.map(convert_value_to_wit))
        }
        _ => WitTypeDefinitionKind::Resource,
    }
}

const fn convert_value_to_wit(ty: ComponentValueType) -> WitType {
    match ty {
        ComponentValueType::Primitive(primitive) => convert_primitive_to_wit(primitive),
        ComponentValueType::Type(index) => WitType::Id(WitTypeId(index as usize)),
    }
}

const fn convert_primitive_to_wit(primitive: ComponentPrimitiveType) -> WitType {
    match primitive {
        ComponentPrimitiveType::Bool => WitType::Bool,
        ComponentPrimitiveType::S8 => WitType::S8,
        ComponentPrimitiveType::U8 => WitType::U8,
        ComponentPrimitiveType::S16 => WitType::S16,
        ComponentPrimitiveType::U16 => WitType::U16,
        ComponentPrimitiveType::S32 => WitType::S32,
        ComponentPrimitiveType::U32 => WitType::U32,
        ComponentPrimitiveType::S64 => WitType::S64,
        ComponentPrimitiveType::U64 => WitType::U64,
        ComponentPrimitiveType::F32 => WitType::F32,
        ComponentPrimitiveType::F64 => WitType::F64,
        ComponentPrimitiveType::Char => WitType::Char,
        ComponentPrimitiveType::String => WitType::String,
        ComponentPrimitiveType::ErrorContext => WitType::ErrorContext,
    }
}

fn plan_core_type(plan: &crate::CanonicalFunctionPlan) -> FunctionType {
    FunctionType {
        parameters: plan.params.iter().copied().map(core_value_type).collect(),
        results: plan.results.iter().copied().map(core_value_type).collect(),
    }
}

const fn core_value_type(ty: CanonicalCoreType) -> ValueType {
    ValueType::Number(match ty {
        CanonicalCoreType::I32 => NumberType::I32,
        CanonicalCoreType::I64 => NumberType::I64,
        CanonicalCoreType::F32 => NumberType::F32,
        CanonicalCoreType::F64 => NumberType::F64,
    })
}

fn expect_i32(value: Option<&Value>) -> Result<u32, Trap> {
    match value {
        Some(Value::I32(value)) => Ok(*value),
        _ => Err(Trap::Host("expected canonical i32".into())),
    }
}

fn index(value: u32) -> Result<usize, ComponentExecutionError> {
    usize::try_from(value).map_err(|_| invalid_index("index", value))
}

fn invalid_index(space: &str, value: u32) -> ComponentExecutionError {
    ComponentExecutionError::new(
        ComponentExecutionErrorKind::InvalidIndex,
        format!("{space} index {value} is unavailable"),
    )
}

// Canonical value conversion is implemented below in deliberately separate helpers so the
// component graph/lifecycle logic above remains auditable.

fn context_value_type(ty: ComponentContextType) -> ValueType {
    match ty {
        ComponentContextType::I32 => ValueType::Number(NumberType::I32),
        ComponentContextType::I64 => ValueType::Number(NumberType::I64),
    }
}

#[allow(clippy::too_many_arguments)]
fn invoke_task_return(
    context: &TypeContext,
    resources: &ComponentResourceTable,
    task: &Mutex<ComponentTaskState>,
    ty: &ComponentFunctionType,
    options: &AdapterOptions,
    plan: &crate::CanonicalFunctionPlan,
    _store: &mut Store,
    core_arguments: &[Value],
) -> Result<Vec<Value>, ComponentExecutionError> {
    validate_task_return(context, task, ty, options)?;
    if let Some(scope) = task
        .lock()
        .map_err(|_| resource_error("component task state lock is poisoned"))?
        .borrow_scope
    {
        resources.check_borrows_ended(scope)?;
    }
    let value = match ty.params.as_slice() {
        [] => None,
        [(_, result_ty)] => {
            let result_ty = convert_value_to_wit(*result_ty);
            let value = if plan.indirect_params {
                let pointer = pointer_from_value(options.config.memory, core_arguments.first())?;
                load_value(
                    context,
                    options,
                    require_memory(options)?,
                    pointer,
                    result_ty,
                )?
            } else {
                let mut cursor = 0;
                lift_flat(context, options, result_ty, core_arguments, &mut cursor)?
            };
            Some(transfer_resource_value(
                context,
                resources,
                result_ty,
                &value,
                ResourceTransferDirection::GuestToComponent,
            )?)
        }
        _ => unreachable!("task.return has at most one value"),
    };
    let mut task = task
        .lock()
        .map_err(|_| resource_error("component task state lock is poisoned"))?;
    task.returned = Some(TaskResult(value));
    task.outcome
        .lock()
        .map_err(|_| resource_error("task outcome lock is poisoned"))?
        .returned
        .clone_from(&task.returned);
    Ok(Vec::new())
}

fn validate_task_return(
    context: &TypeContext,
    task: &Mutex<ComponentTaskState>,
    ty: &ComponentFunctionType,
    options: &AdapterOptions,
) -> Result<(), ComponentExecutionError> {
    let task = task
        .lock()
        .map_err(|_| resource_error("component task state lock is poisoned"))?;
    if !task.active || !task.async_lift {
        return Err(resource_error("task.return requires an active async task"));
    }
    if task.returned.is_some() {
        return Err(resource_error("component task called task.return twice"));
    }
    if task.cancelled {
        return Err(resource_error("task.return cannot follow task.cancel"));
    }
    let actual = ty.params.first().map(|(_, ty)| *ty);
    if !optional_types_equivalent(
        task.result_type.map(convert_value_to_wit),
        actual.map(convert_value_to_wit),
        &|left, right| wit_types_equivalent(&context.document, left, &context.document, right, 0),
    ) {
        return Err(canonical_message(
            "task.return result type does not match the active task",
        ));
    }
    let same_options = task
        .result_options
        .as_ref()
        .is_some_and(|(encoding, memory)| {
            *encoding == options.config.string_encoding
                && match (memory, &options.memory) {
                    (None, None) => true,
                    (Some(left), Some(right)) => left.same(right),
                    _ => false,
                }
        });
    if !same_options {
        return Err(canonical_message(
            "task.return memory or string encoding does not match the active task",
        ));
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn lift_core_result(
    context: &TypeContext,
    resources: &ComponentResourceTable,
    ty: &ComponentFunctionType,
    options: &AdapterOptions,
    values: &[Value],
) -> Result<Option<CanonicalValue>, ComponentExecutionError> {
    let Some(result_ty) = context.wit_function(ty).result else {
        return Ok(None);
    };
    let mut core_ty = ty.clone();
    core_ty.async_ = false;
    let plan = context.plan(&core_ty, CanonicalCallDirection::Lift, options)?;
    let value = if plan.indirect_result {
        let pointer = pointer_from_value(options.config.memory, values.first())?;
        load_value(
            context,
            options,
            require_memory(options)?,
            pointer,
            result_ty,
        )?
    } else {
        lift_flat(context, options, result_ty, values, &mut 0)?
    };
    transfer_resource_value(
        context,
        resources,
        result_ty,
        &value,
        ResourceTransferDirection::GuestToComponent,
    )
    .map(Some)
}

// Drives the implicit thread of a lifted Core function or resource destructor.
fn run_core_thread(
    function: &FunctionHandle,
    arguments: Vec<Value>,
    task: &Arc<Mutex<ComponentTaskState>>,
    store: &mut Store,
    synchronous: bool,
) -> Result<Vec<Value>, Trap> {
    let mut core = Some(CoreContinuation::new(function.clone(), arguments)?);
    loop {
        match threads::resume(&mut core, task, store, synchronous) {
            Poll::Ready(result) => return result,
            Poll::Pending => store.check_interrupt()?,
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn invoke_lifted(
    context: &TypeContext,
    resources: &ComponentResourceTable,
    function: &FunctionHandle,
    ty: &ComponentFunctionType,
    options: &AdapterOptions,
    task: Option<&Arc<Mutex<ComponentTaskState>>>,
    thread_task: &Arc<Mutex<ComponentTaskState>>,
    store: &mut Store,
    arguments: &[CanonicalValue],
) -> Result<(Option<CanonicalValue>, Option<PendingPostReturn>), ComponentExecutionError> {
    let _activation =
        TaskActivation::enter(thread_task, store, Some((ty, options, task.is_some())))?;
    let (wit, plan, core_arguments) = lower_lift_arguments(
        context,
        resources,
        ty,
        options,
        task.is_some(),
        store,
        arguments,
    )?;
    if let Some(task) = task {
        task.lock()
            .map_err(|_| resource_error("component task state lock is poisoned"))?
            .returned = None;
    }
    let core_results = if let Some(task) = task {
        let mut core = Some(CoreContinuation::new(function.clone(), core_arguments)?);
        loop {
            match threads::resume(&mut core, thread_task, store, false) {
                Poll::Ready(result) => break result?,
                Poll::Pending => {
                    let mut state = task
                        .lock()
                        .map_err(|_| resource_error("component task state lock is poisoned"))?;
                    state.active = false;
                    drop(state);
                    let progress = options
                        .waitables
                        .upgrade()
                        .map(|inner| ComponentWaitableSetTable { inner }.progress_subtasks(store))
                        .transpose();
                    task.lock()
                        .map_err(|_| resource_error("component task state lock is poisoned"))?
                        .active = true;
                    progress?;
                    std::thread::yield_now();
                }
            }
        }
    } else {
        run_core_thread(function, core_arguments, thread_task, store, !ty.async_)?
    };
    if task.is_some() {
        if let Some(callback) = &options.callback {
            drive_component_callback(callback, store, &core_results)?;
        } else if !core_results.is_empty() {
            return Err(canonical_message(
                "stackful async lift must return no Core results",
            ));
        }
    }
    let result = if let Some(task) = task {
        // The implicit thread has exited. A surviving explicit thread may
        // still resolve the task on behalf of this waiting host caller.
        let mut state = task
            .lock()
            .map_err(|_| resource_error("component task state lock is poisoned"))?;
        threads::finish(&mut state);
        let returned = loop {
            if let Some(returned) = state.returned.take() {
                break returned;
            }
            if state
                .outcome
                .lock()
                .map_err(|_| resource_error("task outcome lock is poisoned"))?
                .explicit_threads
                == 0
            {
                return Err(resource_error(
                    "deadlock detected: event loop cannot make further progress",
                ));
            }
            drop(state);
            store.check_interrupt()?;
            if !threads::progress(task, store)? {
                return Err(resource_error(
                    "deadlock detected: event loop cannot make further progress",
                ));
            }
            state = task
                .lock()
                .map_err(|_| resource_error("component task state lock is poisoned"))?;
        };
        match (wit.result, returned) {
            (Some(_), TaskResult(Some(value))) => Some(value),
            (None, TaskResult(None)) => None,
            _ => {
                return Err(resource_error(
                    "async component task returned a value with the wrong presence",
                ));
            }
        }
    } else if let Some(result_ty) = wit.result {
        let value = if plan.indirect_result {
            let pointer = pointer_from_value(options.config.memory, core_results.first())?;
            load_value(
                context,
                options,
                require_memory(options)?,
                pointer,
                result_ty,
            )?
        } else {
            let mut cursor = 0;
            lift_flat(context, options, result_ty, &core_results, &mut cursor)?
        };
        Some(transfer_resource_value(
            context,
            resources,
            result_ty,
            &value,
            ResourceTransferDirection::GuestToComponent,
        )?)
    } else {
        None
    };
    let post_return = task
        .is_none()
        .then(|| options.post_return.clone())
        .flatten()
        .map(|post_return| {
            let state = thread_task
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            PendingPostReturn {
                task: thread_task.clone(),
                context: state.context,
                function: post_return,
                arguments: core_results,
                poisoned: state.poisoned.clone(),
            }
        });
    Ok((result, post_return))
}

#[allow(clippy::too_many_arguments)]
fn lower_lift_arguments(
    context: &TypeContext,
    resources: &ComponentResourceTable,
    ty: &ComponentFunctionType,
    options: &AdapterOptions,
    async_: bool,
    store: &mut Store,
    arguments: &[CanonicalValue],
) -> Result<(WitFunction, crate::CanonicalFunctionPlan, Vec<Value>), ComponentExecutionError> {
    let wit = context.wit_function(ty);
    if arguments.len() != wit.params.len() {
        return Err(ComponentExecutionError::new(
            ComponentExecutionErrorKind::CanonicalAbi,
            format!(
                "expected {} arguments, got {}",
                wit.params.len(),
                arguments.len()
            ),
        ));
    }
    let guest_arguments = wit
        .params
        .iter()
        .zip(arguments)
        .map(|(parameter, value)| {
            transfer_resource_value(
                context,
                resources,
                parameter.ty,
                value,
                ResourceTransferDirection::ComponentToGuest,
            )
        })
        .collect::<Result<Vec<_>, _>>()?;
    let abi = CanonicalAbi::new(&context.document, options.config);
    for (parameter, value) in wit.params.iter().zip(&guest_arguments) {
        abi.validate_value(parameter.ty, value)
            .map_err(canonical_error)?;
    }
    let mut core_ty = ty.clone();
    core_ty.async_ = async_;
    let plan = context.plan(&core_ty, CanonicalCallDirection::Lift, options)?;
    let mut core_arguments = Vec::new();
    if plan.indirect_params {
        let memory = require_memory(options)?;
        let layout = plan.params_layout.as_ref().ok_or_else(|| {
            ComponentExecutionError::new(
                ComponentExecutionErrorKind::CanonicalAbi,
                "missing indirect parameter layout",
            )
        })?;
        let pointer = allocate(options, store, layout.align, layout.size)?;
        for ((parameter, value), offset) in wit
            .params
            .iter()
            .zip(&guest_arguments)
            .zip(&layout.field_offsets)
        {
            store_value(
                context,
                options,
                store,
                memory,
                pointer + offset,
                parameter.ty,
                value,
            )?;
        }
        core_arguments.push(pointer_value(options.config.memory, pointer)?);
    } else {
        for (parameter, value) in wit.params.iter().zip(&guest_arguments) {
            lower_flat(
                context,
                options,
                store,
                parameter.ty,
                value,
                &mut core_arguments,
            )?;
        }
    }
    Ok((wit, plan, core_arguments))
}

fn drive_component_callback(
    callback: &AsyncCallback,
    store: &mut Store,
    initial: &[Value],
) -> Result<(), ComponentExecutionError> {
    let &[Value::I32(mut packed)] = initial else {
        return Err(canonical_message(
            "async callback lift requires one i32 status",
        ));
    };
    loop {
        store.check_interrupt()?;
        let event = match packed & 0xf {
            0 => return Ok(()),
            1 => {
                callback.waitables.progress_subtasks(store)?;
                std::thread::yield_now();
                (0, 0, 0)
            }
            2 => {
                let set = callback.waitables.resolve(packed >> 4)?;
                let _wait = callback.waitables.begin_wait(set)?;
                loop {
                    callback.waitables.progress_subtasks(store)?;
                    let signal = &callback.futures.signal;
                    let observed = signal.generation()?;
                    if let Some(event) = take_waitable_event(
                        store,
                        &callback.waitables,
                        &callback.futures,
                        &callback.streams,
                        set,
                    )? {
                        break event;
                    }
                    store.check_interrupt()?;
                    signal.wait(observed)?;
                }
            }
            _ => {
                return Err(canonical_message("unsupported callback code"));
            }
        };
        let event = (
            event.0,
            if event.1 == 0 {
                0
            } else {
                callback.waitables.expose(event.1)?
            },
            event.2,
        );
        let results = callback.function.call(
            store,
            &[
                Value::I32(event.0),
                Value::I32(event.1),
                Value::I32(event.2),
            ],
        )?;
        let [Value::I32(next)] = results.as_slice() else {
            return Err(canonical_message(
                "async callback must return one i32 status",
            ));
        };
        packed = *next;
    }
}

#[allow(clippy::too_many_arguments)]
fn lower_resolved_subtask(
    context: &TypeContext,
    resources: &ComponentResourceTable,
    ty: &ComponentFunctionType,
    options: &AdapterOptions,
    store: &mut Store,
    arguments: &[Value],
    value: Option<&CanonicalValue>,
) -> Result<Vec<Value>, ComponentExecutionError> {
    let mut core_ty = ty.clone();
    core_ty.async_ = false;
    let plan = context.plan(&core_ty, CanonicalCallDirection::Lower, options)?;
    let mut results = Vec::new();
    if let (Some(result_ty), Some(value)) = (context.wit_function(ty).result, value) {
        let value = transfer_resource_value(
            context,
            resources,
            result_ty,
            value,
            ResourceTransferDirection::ComponentToGuest,
        )?;
        if plan.indirect_result {
            let pointer = pointer_from_value(options.config.memory, arguments.last())?;
            store_value(
                context,
                options,
                store,
                require_memory(options)?,
                pointer,
                result_ty,
                &value,
            )?;
        } else {
            lower_flat(context, options, store, result_ty, &value, &mut results)?;
        }
    }
    Ok(results)
}

#[allow(clippy::too_many_arguments)]
fn invoke_lowered(
    context: &Arc<TypeContext>,
    resources: &ComponentResourceTable,
    function: &ComponentFunc,
    ty: &ComponentFunctionType,
    options: &AdapterOptions,
    async_lowering: bool,
    waitables: &ComponentWaitableSetTable,
    store: &mut Store,
    core_arguments: &[Value],
) -> Result<Vec<Value>, ComponentExecutionError> {
    if async_lowering {
        if let Some(native) = &function.native_async {
            native.validate_subtask_signature()?;
        }
    }
    let wit = context.wit_function(ty);
    let mut core_ty = ty.clone();
    core_ty.async_ = async_lowering;
    let plan = context.plan(&core_ty, CanonicalCallDirection::Lower, options)?;
    if async_lowering {
        if let Some(native) = &function.native_async {
            let pointer = if plan.indirect_result {
                Some(pointer_from_value(
                    options.config.memory,
                    core_arguments.last(),
                )?)
            } else {
                None
            };
            return waitables
                .start_subtask(
                    native.clone(),
                    SubtaskArguments::Lowered {
                        context: context.clone(),
                        ty: ty.clone(),
                        core: core_arguments.to_vec(),
                        async_lowering,
                    },
                    options.clone(),
                    resources.clone(),
                    SubtaskResult::Indirect(pointer),
                    store,
                )
                .and_then(|packed| waitables.expose_subtask(packed))
                .map(|packed| vec![Value::I32(packed)]);
        }
    }
    let (value, call, cursor) = if let Some(native) = &function.native_async {
        let value = waitables.call_subtask(
            native.clone(),
            SubtaskArguments::Lowered {
                context: context.clone(),
                ty: ty.clone(),
                core: core_arguments.to_vec(),
                async_lowering,
            },
            options.clone(),
            resources.clone(),
            store,
        )?;
        (
            value,
            None,
            core_arguments
                .len()
                .saturating_sub(usize::from(plan.indirect_result)),
        )
    } else {
        let (arguments, cursor) = lift_lower_arguments(
            context,
            resources,
            ty,
            options,
            async_lowering,
            core_arguments,
        )?;
        let call = function.call(store, &arguments);
        resources.end_scope(0)?;
        let call = call?;
        (call.value().cloned(), Some(call), cursor)
    };
    let mut results = Vec::new();
    if let (Some(result_ty), Some(value)) = (wit.result, value.as_ref()) {
        let value = transfer_resource_value(
            context,
            resources,
            result_ty,
            value,
            ResourceTransferDirection::ComponentToGuest,
        )?;
        if plan.indirect_result {
            let pointer = pointer_from_value(options.config.memory, core_arguments.get(cursor))?;
            store_value(
                context,
                options,
                store,
                require_memory(options)?,
                pointer,
                result_ty,
                &value,
            )?;
        } else {
            lower_flat(context, options, store, result_ty, &value, &mut results)?;
        }
    }
    if let Some(call) = call {
        call.finish(store)?;
    }
    if async_lowering {
        // Eagerly resolved native-async lowers do not allocate a subtask handle.
        // Their payload is written to the caller's result area; only RETURNED
        // crosses the Core function result ABI.
        return Ok(vec![Value::I32(2)]);
    }
    Ok(results)
}

fn lift_lower_arguments(
    context: &TypeContext,
    resources: &ComponentResourceTable,
    ty: &ComponentFunctionType,
    options: &AdapterOptions,
    async_lowering: bool,
    core_arguments: &[Value],
) -> Result<(Vec<CanonicalValue>, usize), ComponentExecutionError> {
    let wit = context.wit_function(ty);
    let mut core_ty = ty.clone();
    core_ty.async_ = async_lowering;
    let plan = context.plan(&core_ty, CanonicalCallDirection::Lower, options)?;
    let mut arguments = Vec::new();
    let mut cursor = 0;
    if plan.indirect_params {
        let pointer = pointer_from_value(options.config.memory, core_arguments.first())?;
        cursor = 1;
        let layout = plan.params_layout.as_ref().ok_or_else(|| {
            ComponentExecutionError::new(
                ComponentExecutionErrorKind::CanonicalAbi,
                "missing indirect parameter layout",
            )
        })?;
        for (parameter, offset) in wit.params.iter().zip(&layout.field_offsets) {
            let value = load_value(
                context,
                options,
                require_memory(options)?,
                pointer + offset,
                parameter.ty,
            )?;
            arguments.push(transfer_resource_value(
                context,
                resources,
                parameter.ty,
                &value,
                ResourceTransferDirection::GuestToComponent,
            )?);
        }
    } else {
        for parameter in &wit.params {
            let value = lift_flat(context, options, parameter.ty, core_arguments, &mut cursor)?;
            arguments.push(transfer_resource_value(
                context,
                resources,
                parameter.ty,
                &value,
                ResourceTransferDirection::GuestToComponent,
            )?);
        }
    }
    Ok((arguments, cursor))
}

fn canonical_error(error: crate::CanonicalAbiError) -> ComponentExecutionError {
    ComponentExecutionError::new(ComponentExecutionErrorKind::CanonicalAbi, error.to_string())
}

fn require_memory(options: &AdapterOptions) -> Result<&MemoryHandle, ComponentExecutionError> {
    options.memory.as_ref().ok_or_else(|| {
        ComponentExecutionError::new(
            ComponentExecutionErrorKind::CanonicalAbi,
            "canonical operation requires a memory option",
        )
    })
}

fn allocate(
    options: &AdapterOptions,
    store: &mut Store,
    align: u64,
    size: u64,
) -> Result<u64, ComponentExecutionError> {
    let (realloc, task) = options.realloc.as_ref().ok_or_else(|| {
        ComponentExecutionError::new(
            ComponentExecutionErrorKind::CanonicalAbi,
            "canonical lowering requires a realloc option",
        )
    })?;
    let args = match options.config.memory {
        CanonicalMemory::Memory32 => vec![
            Value::I32(0),
            Value::I32(0),
            Value::I32(u32::try_from(align).map_err(|_| canonical_range("alignment"))?),
            Value::I32(u32::try_from(size).map_err(|_| canonical_range("allocation size"))?),
        ],
        CanonicalMemory::Memory64 => vec![
            Value::I64(0),
            Value::I64(0),
            Value::I64(align),
            Value::I64(size),
        ],
    };
    let results = {
        // Canonical realloc runs in a fresh thread-local context and cannot leave
        // the instance. Its synchronous call needs no separate continuation.
        let _guard = post_return::Guard::enter(task.clone(), store, Some([0; 2]))?;
        realloc.call(store, &args)?
    };
    let pointer = pointer_from_value(options.config.memory, results.first())?;
    validate_memory_range(require_memory(options)?, pointer, size, align)?;
    Ok(pointer)
}

fn canonical_range(name: &str) -> ComponentExecutionError {
    ComponentExecutionError::new(
        ComponentExecutionErrorKind::CanonicalAbi,
        format!("canonical {name} exceeds the selected memory width"),
    )
}

fn pointer_value(memory: CanonicalMemory, pointer: u64) -> Result<Value, ComponentExecutionError> {
    Ok(match memory {
        CanonicalMemory::Memory32 => {
            Value::I32(u32::try_from(pointer).map_err(|_| canonical_range("pointer"))?)
        }
        CanonicalMemory::Memory64 => Value::I64(pointer),
    })
}

fn pointer_from_value(
    memory: CanonicalMemory,
    value: Option<&Value>,
) -> Result<u64, ComponentExecutionError> {
    match (memory, value) {
        (CanonicalMemory::Memory32, Some(Value::I32(value))) => Ok(u64::from(*value)),
        (CanonicalMemory::Memory64, Some(Value::I64(value))) => Ok(*value),
        _ => Err(ComponentExecutionError::new(
            ComponentExecutionErrorKind::CanonicalAbi,
            "canonical pointer has the wrong Core type",
        )),
    }
}

fn lower_flat(
    context: &TypeContext,
    options: &AdapterOptions,
    store: &mut Store,
    ty: WitType,
    value: &CanonicalValue,
    output: &mut Vec<Value>,
) -> Result<(), ComponentExecutionError> {
    match (ty, value) {
        (WitType::Bool, CanonicalValue::Bool(value)) => output.push(Value::I32(u32::from(*value))),
        (WitType::U8, CanonicalValue::U8(value)) => output.push(Value::I32(u32::from(*value))),
        (WitType::U16, CanonicalValue::U16(value)) => output.push(Value::I32(u32::from(*value))),
        (WitType::U32, CanonicalValue::U32(value)) => output.push(Value::I32(*value)),
        (WitType::U64, CanonicalValue::U64(value)) => output.push(Value::I64(*value)),
        (WitType::S8, CanonicalValue::S8(value)) => output.push(Value::I32(*value as i32 as u32)),
        (WitType::S16, CanonicalValue::S16(value)) => output.push(Value::I32(*value as i32 as u32)),
        (WitType::S32, CanonicalValue::S32(value)) => output.push(Value::I32(*value as u32)),
        (WitType::S64, CanonicalValue::S64(value)) => output.push(Value::I64(*value as u64)),
        (WitType::F32, CanonicalValue::F32(value)) => output.push(Value::F32(value.to_bits())),
        (WitType::F64, CanonicalValue::F64(value)) => output.push(Value::F64(value.to_bits())),
        (WitType::Char, CanonicalValue::Char(value)) => output.push(Value::I32(*value as u32)),
        (WitType::ErrorContext, CanonicalValue::ErrorContext(value)) => {
            output.push(Value::I32(*value))
        }
        (WitType::String, CanonicalValue::String(value)) => {
            let (pointer, length) = store_string(options, store, value)?;
            output.push(pointer_value(options.config.memory, pointer)?);
            output.push(pointer_value(options.config.memory, length)?);
        }
        (WitType::Id(id), value) => lower_flat_defined(context, options, store, id, value, output)?,
        _ => return Err(value_mismatch(ty, value)),
    }
    Ok(())
}

#[allow(clippy::too_many_lines)]
fn lower_flat_defined(
    context: &TypeContext,
    options: &AdapterOptions,
    store: &mut Store,
    id: WitTypeId,
    value: &CanonicalValue,
    output: &mut Vec<Value>,
) -> Result<(), ComponentExecutionError> {
    match (wit_definition(context, id)?, value) {
        (WitTypeDefinitionKind::Alias(ty), value) => {
            lower_flat(context, options, store, *ty, value, output)?
        }
        (WitTypeDefinitionKind::Record(fields), CanonicalValue::Record(values)) => {
            if fields.len() != values.len() {
                return Err(value_mismatch(WitType::Id(id), value));
            }
            for (field, (name, value)) in fields.iter().zip(values) {
                if field.name != *name {
                    return Err(value_mismatch(WitType::Id(id), value));
                }
                lower_flat(context, options, store, field.ty, value, output)?;
            }
        }
        (WitTypeDefinitionKind::Tuple(types), CanonicalValue::Tuple(values)) => {
            if types.len() != values.len() {
                return Err(value_mismatch(WitType::Id(id), value));
            }
            for (ty, value) in types.iter().zip(values) {
                lower_flat(context, options, store, *ty, value, output)?;
            }
        }
        (WitTypeDefinitionKind::FixedLengthList(ty, length), CanonicalValue::List(values)) => {
            if values.len() != *length as usize {
                return Err(value_mismatch(WitType::Id(id), value));
            }
            for value in values {
                lower_flat(context, options, store, *ty, value, output)?;
            }
        }
        (WitTypeDefinitionKind::Variant(cases), CanonicalValue::Variant { case, payload }) => {
            let (discriminant, selected) = cases
                .iter()
                .enumerate()
                .find(|(_, candidate)| candidate.name == *case)
                .ok_or_else(|| value_mismatch(WitType::Id(id), value))?;
            lower_variant_flat(
                context,
                options,
                store,
                WitType::Id(id),
                discriminant,
                selected.ty,
                payload.as_deref(),
                output,
            )?;
        }
        (WitTypeDefinitionKind::Enum(cases), CanonicalValue::Enum(case)) => {
            let discriminant = cases
                .iter()
                .position(|candidate| candidate == case)
                .ok_or_else(|| value_mismatch(WitType::Id(id), value))?;
            output.push(Value::I32(discriminant as u32));
        }
        (WitTypeDefinitionKind::Option(payload_ty), CanonicalValue::Option(payload)) => {
            lower_variant_flat(
                context,
                options,
                store,
                WitType::Id(id),
                usize::from(payload.is_some()),
                payload.as_ref().map(|_| *payload_ty),
                payload.as_deref(),
                output,
            )?;
        }
        (
            WitTypeDefinitionKind::Result { ok, err },
            CanonicalValue::Result { ok: is_ok, payload },
        ) => {
            lower_variant_flat(
                context,
                options,
                store,
                WitType::Id(id),
                usize::from(!*is_ok),
                if *is_ok { *ok } else { *err },
                payload.as_deref(),
                output,
            )?;
        }
        (WitTypeDefinitionKind::Flags(labels), CanonicalValue::Flags(set)) => {
            for chunk in 0..labels.len().div_ceil(32) {
                let mut bits = 0_u32;
                for bit in 0..32 {
                    let label = chunk * 32 + bit;
                    if label < labels.len() && set.contains(&labels[label]) {
                        bits |= 1 << bit;
                    }
                }
                output.push(Value::I32(bits));
            }
        }
        (WitTypeDefinitionKind::List(element), CanonicalValue::List(values)) => {
            let (pointer, length) = store_list(context, options, store, *element, values)?;
            output.push(pointer_value(options.config.memory, pointer)?);
            output.push(pointer_value(options.config.memory, length)?);
        }
        (WitTypeDefinitionKind::Map(key, item), CanonicalValue::Map(values)) => {
            let (pointer, length) = store_map(context, options, store, *key, *item, values)?;
            output.push(pointer_value(options.config.memory, pointer)?);
            output.push(pointer_value(options.config.memory, length)?);
        }
        (WitTypeDefinitionKind::Own(_), CanonicalValue::Own(handle))
        | (WitTypeDefinitionKind::Borrow(_), CanonicalValue::Borrow(handle)) => {
            output.push(Value::I32(*handle));
        }
        (WitTypeDefinitionKind::Future(_), CanonicalValue::Future(handle))
        | (WitTypeDefinitionKind::Stream(_), CanonicalValue::Stream(handle)) => {
            output.push(Value::I32(options.lower_endpoint(*handle)?));
        }
        _ => return Err(value_mismatch(WitType::Id(id), value)),
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn lower_variant_flat(
    context: &TypeContext,
    options: &AdapterOptions,
    store: &mut Store,
    variant_ty: WitType,
    discriminant: usize,
    payload_ty: Option<WitType>,
    payload: Option<&CanonicalValue>,
    output: &mut Vec<Value>,
) -> Result<(), ComponentExecutionError> {
    output.push(Value::I32(discriminant as u32));
    let target = CanonicalAbi::new(&context.document, options.config)
        .flatten(variant_ty)
        .map_err(canonical_error)?;
    let mut actual = Vec::new();
    if let (Some(payload_ty), Some(payload)) = (payload_ty, payload) {
        lower_flat(context, options, store, payload_ty, payload, &mut actual)?;
    } else if payload_ty.is_some() || payload.is_some() {
        return Err(ComponentExecutionError::new(
            ComponentExecutionErrorKind::CanonicalAbi,
            "variant payload presence does not match its case",
        ));
    }
    for (index, target) in target.iter().copied().skip(1).enumerate() {
        output.push(match actual.get(index) {
            Some(value) => coerce_core_value(value, target)?,
            None => zero_core_value(target),
        });
    }
    Ok(())
}

fn lift_flat(
    context: &TypeContext,
    options: &AdapterOptions,
    ty: WitType,
    values: &[Value],
    cursor: &mut usize,
) -> Result<CanonicalValue, ComponentExecutionError> {
    let next = |cursor: &mut usize| -> Result<&Value, ComponentExecutionError> {
        let value = values.get(*cursor).ok_or_else(|| {
            ComponentExecutionError::new(
                ComponentExecutionErrorKind::CanonicalAbi,
                "flattened Core value list ended early",
            )
        })?;
        *cursor += 1;
        Ok(value)
    };
    Ok(match ty {
        WitType::Bool => CanonicalValue::Bool(expect_core_i32(next(cursor)?)? != 0),
        WitType::U8 => CanonicalValue::U8(expect_core_i32(next(cursor)?)? as u8),
        WitType::U16 => CanonicalValue::U16(expect_core_i32(next(cursor)?)? as u16),
        WitType::U32 => CanonicalValue::U32(expect_core_i32(next(cursor)?)?),
        WitType::U64 => CanonicalValue::U64(expect_core_i64(next(cursor)?)?),
        WitType::S8 => CanonicalValue::S8(expect_core_i32(next(cursor)?)? as i8),
        WitType::S16 => CanonicalValue::S16(expect_core_i32(next(cursor)?)? as i16),
        WitType::S32 => CanonicalValue::S32(expect_core_i32(next(cursor)?)? as i32),
        WitType::S64 => CanonicalValue::S64(expect_core_i64(next(cursor)?)? as i64),
        WitType::F32 => CanonicalValue::F32(f32::from_bits(expect_core_f32(next(cursor)?)?)),
        WitType::F64 => CanonicalValue::F64(f64::from_bits(expect_core_f64(next(cursor)?)?)),
        WitType::Char => {
            let scalar = expect_core_i32(next(cursor)?)?;
            CanonicalValue::Char(char::from_u32(scalar).ok_or_else(|| {
                ComponentExecutionError::new(
                    ComponentExecutionErrorKind::CanonicalAbi,
                    "Core value is not a Unicode scalar",
                )
            })?)
        }
        WitType::ErrorContext => CanonicalValue::ErrorContext(expect_core_i32(next(cursor)?)?),
        WitType::String => {
            let pointer = pointer_from_value(options.config.memory, Some(next(cursor)?))?;
            let length = pointer_from_value(options.config.memory, Some(next(cursor)?))?;
            CanonicalValue::String(load_string(
                options,
                require_memory(options)?,
                pointer,
                length,
            )?)
        }
        WitType::Id(id) => lift_flat_defined(context, options, id, values, cursor)?,
    })
}

#[allow(clippy::too_many_lines)]
fn lift_flat_defined(
    context: &TypeContext,
    options: &AdapterOptions,
    id: WitTypeId,
    values: &[Value],
    cursor: &mut usize,
) -> Result<CanonicalValue, ComponentExecutionError> {
    Ok(match wit_definition(context, id)? {
        WitTypeDefinitionKind::Alias(ty) => lift_flat(context, options, *ty, values, cursor)?,
        WitTypeDefinitionKind::Record(fields) => {
            let mut result = Vec::with_capacity(fields.len());
            for field in fields {
                result.push((
                    field.name.clone(),
                    lift_flat(context, options, field.ty, values, cursor)?,
                ));
            }
            CanonicalValue::Record(result)
        }
        WitTypeDefinitionKind::Tuple(types) => {
            let mut result = Vec::with_capacity(types.len());
            for ty in types {
                result.push(lift_flat(context, options, *ty, values, cursor)?);
            }
            CanonicalValue::Tuple(result)
        }
        WitTypeDefinitionKind::FixedLengthList(ty, length) => {
            let mut result = Vec::with_capacity(*length as usize);
            for _ in 0..*length {
                result.push(lift_flat(context, options, *ty, values, cursor)?);
            }
            CanonicalValue::List(result)
        }
        WitTypeDefinitionKind::Variant(cases) => {
            let discriminant = expect_core_i32(values.get(*cursor).ok_or_else(flat_eof)?)? as usize;
            let case = cases.get(discriminant).ok_or_else(|| {
                ComponentExecutionError::new(
                    ComponentExecutionErrorKind::CanonicalAbi,
                    "variant discriminant is out of range",
                )
            })?;
            let payload =
                lift_variant_payload(context, options, WitType::Id(id), case.ty, values, cursor)?;
            CanonicalValue::Variant {
                case: case.name.clone(),
                payload: payload.map(Box::new),
            }
        }
        WitTypeDefinitionKind::Enum(cases) => {
            let discriminant = expect_core_i32(values.get(*cursor).ok_or_else(flat_eof)?)? as usize;
            *cursor += 1;
            CanonicalValue::Enum(
                cases
                    .get(discriminant)
                    .cloned()
                    .ok_or_else(|| canonical_message("enum discriminant is out of range"))?,
            )
        }
        WitTypeDefinitionKind::Option(payload_ty) => {
            let discriminant = expect_core_i32(values.get(*cursor).ok_or_else(flat_eof)?)?;
            let payload = match discriminant {
                0 => {
                    skip_variant_slots(context, options, WitType::Id(id), cursor)?;
                    None
                }
                1 => lift_variant_payload(
                    context,
                    options,
                    WitType::Id(id),
                    Some(*payload_ty),
                    values,
                    cursor,
                )?
                .map(Box::new),
                _ => return Err(canonical_message("option discriminant is out of range")),
            };
            CanonicalValue::Option(payload)
        }
        WitTypeDefinitionKind::Result { ok, err } => {
            let discriminant = expect_core_i32(values.get(*cursor).ok_or_else(flat_eof)?)?;
            let (is_ok, payload_ty) = match discriminant {
                0 => (true, *ok),
                1 => (false, *err),
                _ => return Err(canonical_message("result discriminant is out of range")),
            };
            let payload = lift_variant_payload(
                context,
                options,
                WitType::Id(id),
                payload_ty,
                values,
                cursor,
            )?;
            CanonicalValue::Result {
                ok: is_ok,
                payload: payload.map(Box::new),
            }
        }
        WitTypeDefinitionKind::Flags(labels) => {
            let mut set = Vec::new();
            for chunk in 0..labels.len().div_ceil(32) {
                let bits = expect_core_i32(values.get(*cursor).ok_or_else(flat_eof)?)?;
                *cursor += 1;
                for bit in 0..32 {
                    let label = chunk * 32 + bit;
                    if label < labels.len() && bits & (1 << bit) != 0 {
                        set.push(labels[label].clone());
                    }
                }
            }
            CanonicalValue::Flags(set)
        }
        WitTypeDefinitionKind::List(element) => {
            let pointer = pointer_from_value(options.config.memory, values.get(*cursor))?;
            let length = pointer_from_value(options.config.memory, values.get(*cursor + 1))?;
            *cursor += 2;
            CanonicalValue::List(load_list(
                context,
                options,
                require_memory(options)?,
                pointer,
                length,
                *element,
            )?)
        }
        WitTypeDefinitionKind::Map(key, item) => {
            let pointer = pointer_from_value(options.config.memory, values.get(*cursor))?;
            let length = pointer_from_value(options.config.memory, values.get(*cursor + 1))?;
            *cursor += 2;
            CanonicalValue::Map(load_map(
                context,
                options,
                require_memory(options)?,
                pointer,
                length,
                *key,
                *item,
            )?)
        }
        WitTypeDefinitionKind::Own(_) => {
            let handle = expect_core_i32(values.get(*cursor).ok_or_else(flat_eof)?)?;
            *cursor += 1;
            CanonicalValue::Own(handle)
        }
        WitTypeDefinitionKind::Borrow(_) => {
            let handle = expect_core_i32(values.get(*cursor).ok_or_else(flat_eof)?)?;
            *cursor += 1;
            CanonicalValue::Borrow(handle)
        }
        WitTypeDefinitionKind::Future(_) => {
            let handle = expect_core_i32(values.get(*cursor).ok_or_else(flat_eof)?)?;
            *cursor += 1;
            options.lift_endpoint(handle, true)?
        }
        WitTypeDefinitionKind::Stream(_) => {
            let handle = expect_core_i32(values.get(*cursor).ok_or_else(flat_eof)?)?;
            *cursor += 1;
            options.lift_endpoint(handle, false)?
        }
        WitTypeDefinitionKind::Resource => {
            return Err(canonical_message("raw resource is not a canonical value"));
        }
        _ => return Err(canonical_message("unsupported future WIT definition")),
    })
}

fn lift_variant_payload(
    context: &TypeContext,
    options: &AdapterOptions,
    variant_ty: WitType,
    payload_ty: Option<WitType>,
    values: &[Value],
    cursor: &mut usize,
) -> Result<Option<CanonicalValue>, ComponentExecutionError> {
    let flat = CanonicalAbi::new(&context.document, options.config)
        .flatten(variant_ty)
        .map_err(canonical_error)?;
    let start = *cursor + 1;
    *cursor += flat.len();
    let Some(payload_ty) = payload_ty else {
        return Ok(None);
    };
    let actual_types = CanonicalAbi::new(&context.document, options.config)
        .flatten(payload_ty)
        .map_err(canonical_error)?;
    let mut actual = Vec::with_capacity(actual_types.len());
    for (index, actual_ty) in actual_types.iter().copied().enumerate() {
        let joined = values.get(start + index).ok_or_else(flat_eof)?;
        actual.push(coerce_core_value(joined, actual_ty)?);
    }
    let mut payload_cursor = 0;
    lift_flat(context, options, payload_ty, &actual, &mut payload_cursor).map(Some)
}

fn skip_variant_slots(
    context: &TypeContext,
    options: &AdapterOptions,
    variant_ty: WitType,
    cursor: &mut usize,
) -> Result<(), ComponentExecutionError> {
    let count = CanonicalAbi::new(&context.document, options.config)
        .flatten(variant_ty)
        .map_err(canonical_error)?
        .len();
    *cursor = cursor.saturating_add(count);
    Ok(())
}

fn store_value(
    context: &TypeContext,
    options: &AdapterOptions,
    store: &mut Store,
    memory: &MemoryHandle,
    pointer: u64,
    ty: WitType,
    value: &CanonicalValue,
) -> Result<(), ComponentExecutionError> {
    let layout = CanonicalAbi::new(&context.document, options.config)
        .layout(ty)
        .map_err(canonical_error)?;
    validate_memory_range(memory, pointer, layout.size, layout.align)?;
    match (ty, value) {
        (WitType::Bool, CanonicalValue::Bool(value)) => {
            write_bytes(memory, pointer, &[u8::from(*value)])?
        }
        (WitType::U8, CanonicalValue::U8(value)) => write_bytes(memory, pointer, &[*value])?,
        (WitType::S8, CanonicalValue::S8(value)) => write_bytes(memory, pointer, &[*value as u8])?,
        (WitType::U16, CanonicalValue::U16(value)) => {
            write_bytes(memory, pointer, &value.to_le_bytes())?
        }
        (WitType::S16, CanonicalValue::S16(value)) => {
            write_bytes(memory, pointer, &value.to_le_bytes())?
        }
        (WitType::U32, CanonicalValue::U32(value)) => {
            write_bytes(memory, pointer, &value.to_le_bytes())?
        }
        (WitType::S32, CanonicalValue::S32(value)) => {
            write_bytes(memory, pointer, &value.to_le_bytes())?
        }
        (WitType::U64, CanonicalValue::U64(value)) => {
            write_bytes(memory, pointer, &value.to_le_bytes())?
        }
        (WitType::S64, CanonicalValue::S64(value)) => {
            write_bytes(memory, pointer, &value.to_le_bytes())?
        }
        (WitType::F32, CanonicalValue::F32(value)) => {
            write_bytes(memory, pointer, &value.to_bits().to_le_bytes())?
        }
        (WitType::F64, CanonicalValue::F64(value)) => {
            write_bytes(memory, pointer, &value.to_bits().to_le_bytes())?
        }
        (WitType::Char, CanonicalValue::Char(value)) => {
            write_bytes(memory, pointer, &(*value as u32).to_le_bytes())?
        }
        (WitType::ErrorContext, CanonicalValue::ErrorContext(value)) => {
            write_bytes(memory, pointer, &value.to_le_bytes())?
        }
        (WitType::String, CanonicalValue::String(value)) => {
            let (data, length) = store_string(options, store, value)?;
            write_pointer(memory, options.config.memory, pointer, data)?;
            write_pointer(
                memory,
                options.config.memory,
                pointer + options.config.memory.pointer_size(),
                length,
            )?;
        }
        (WitType::Id(id), value) => {
            store_defined(context, options, store, memory, pointer, id, value)?
        }
        _ => return Err(value_mismatch(ty, value)),
    }
    Ok(())
}

#[allow(clippy::too_many_lines)]
fn store_defined(
    context: &TypeContext,
    options: &AdapterOptions,
    store: &mut Store,
    memory: &MemoryHandle,
    pointer: u64,
    id: WitTypeId,
    value: &CanonicalValue,
) -> Result<(), ComponentExecutionError> {
    let abi = CanonicalAbi::new(&context.document, options.config);
    match (wit_definition(context, id)?, value) {
        (WitTypeDefinitionKind::Alias(ty), value) => {
            store_value(context, options, store, memory, pointer, *ty, value)?
        }
        (WitTypeDefinitionKind::Record(fields), CanonicalValue::Record(values)) => {
            let layout = abi.layout(WitType::Id(id)).map_err(canonical_error)?;
            for ((field, (_, value)), offset) in fields.iter().zip(values).zip(layout.field_offsets)
            {
                store_value(
                    context,
                    options,
                    store,
                    memory,
                    pointer + offset,
                    field.ty,
                    value,
                )?;
            }
        }
        (WitTypeDefinitionKind::Tuple(types), CanonicalValue::Tuple(values)) => {
            let layout = abi.layout(WitType::Id(id)).map_err(canonical_error)?;
            for ((ty, value), offset) in types.iter().zip(values).zip(layout.field_offsets) {
                store_value(
                    context,
                    options,
                    store,
                    memory,
                    pointer + offset,
                    *ty,
                    value,
                )?;
            }
        }
        (WitTypeDefinitionKind::FixedLengthList(ty, length), CanonicalValue::List(values)) => {
            if values.len() != *length as usize {
                return Err(value_mismatch(WitType::Id(id), value));
            }
            let element = abi.layout(*ty).map_err(canonical_error)?;
            for (index, value) in values.iter().enumerate() {
                store_value(
                    context,
                    options,
                    store,
                    memory,
                    pointer + element.size * index as u64,
                    *ty,
                    value,
                )?;
            }
        }
        (WitTypeDefinitionKind::Variant(cases), CanonicalValue::Variant { case, payload }) => {
            let (disc, selected) = cases
                .iter()
                .enumerate()
                .find(|(_, candidate)| candidate.name == *case)
                .ok_or_else(|| value_mismatch(WitType::Id(id), value))?;
            store_variant_memory(
                context,
                options,
                store,
                memory,
                pointer,
                WitType::Id(id),
                disc,
                selected.ty,
                payload.as_deref(),
            )?;
        }
        (WitTypeDefinitionKind::Enum(cases), CanonicalValue::Enum(case)) => {
            let disc = cases
                .iter()
                .position(|candidate| candidate == case)
                .ok_or_else(|| value_mismatch(WitType::Id(id), value))?;
            write_discriminant(
                memory,
                pointer,
                abi.layout(WitType::Id(id))
                    .map_err(canonical_error)?
                    .discriminant_size
                    .unwrap_or(1),
                disc as u32,
            )?;
        }
        (WitTypeDefinitionKind::Option(payload_ty), CanonicalValue::Option(payload)) => {
            store_variant_memory(
                context,
                options,
                store,
                memory,
                pointer,
                WitType::Id(id),
                usize::from(payload.is_some()),
                payload.as_ref().map(|_| *payload_ty),
                payload.as_deref(),
            )?;
        }
        (
            WitTypeDefinitionKind::Result { ok, err },
            CanonicalValue::Result { ok: is_ok, payload },
        ) => {
            store_variant_memory(
                context,
                options,
                store,
                memory,
                pointer,
                WitType::Id(id),
                usize::from(!*is_ok),
                if *is_ok { *ok } else { *err },
                payload.as_deref(),
            )?;
        }
        (WitTypeDefinitionKind::Flags(labels), CanonicalValue::Flags(set)) => {
            store_flags(memory, pointer, labels, set)?
        }
        (WitTypeDefinitionKind::List(element), CanonicalValue::List(values)) => {
            let (data, length) = store_list(context, options, store, *element, values)?;
            write_pointer(memory, options.config.memory, pointer, data)?;
            write_pointer(
                memory,
                options.config.memory,
                pointer + options.config.memory.pointer_size(),
                length,
            )?;
        }
        (WitTypeDefinitionKind::Map(key, item), CanonicalValue::Map(values)) => {
            let (data, length) = store_map(context, options, store, *key, *item, values)?;
            write_pointer(memory, options.config.memory, pointer, data)?;
            write_pointer(
                memory,
                options.config.memory,
                pointer + options.config.memory.pointer_size(),
                length,
            )?;
        }
        (WitTypeDefinitionKind::Own(_), CanonicalValue::Own(handle))
        | (WitTypeDefinitionKind::Borrow(_), CanonicalValue::Borrow(handle)) => {
            write_bytes(memory, pointer, &handle.to_le_bytes())?
        }
        (WitTypeDefinitionKind::Future(_), CanonicalValue::Future(handle))
        | (WitTypeDefinitionKind::Stream(_), CanonicalValue::Stream(handle)) => write_bytes(
            memory,
            pointer,
            &options.lower_endpoint(*handle)?.to_le_bytes(),
        )?,
        _ => return Err(value_mismatch(WitType::Id(id), value)),
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn store_variant_memory(
    context: &TypeContext,
    options: &AdapterOptions,
    store: &mut Store,
    memory: &MemoryHandle,
    pointer: u64,
    ty: WitType,
    discriminant: usize,
    payload_ty: Option<WitType>,
    payload: Option<&CanonicalValue>,
) -> Result<(), ComponentExecutionError> {
    let layout = CanonicalAbi::new(&context.document, options.config)
        .layout(ty)
        .map_err(canonical_error)?;
    write_discriminant(
        memory,
        pointer,
        layout.discriminant_size.unwrap_or(1),
        discriminant as u32,
    )?;
    if let (Some(payload_ty), Some(payload)) = (payload_ty, payload) {
        store_value(
            context,
            options,
            store,
            memory,
            pointer + layout.payload_offset.unwrap_or(0),
            payload_ty,
            payload,
        )?;
    } else if payload_ty.is_some() || payload.is_some() {
        return Err(canonical_message("variant payload presence mismatch"));
    }
    Ok(())
}

fn load_value(
    context: &TypeContext,
    options: &AdapterOptions,
    memory: &MemoryHandle,
    pointer: u64,
    ty: WitType,
) -> Result<CanonicalValue, ComponentExecutionError> {
    let layout = CanonicalAbi::new(&context.document, options.config)
        .layout(ty)
        .map_err(canonical_error)?;
    validate_memory_range(memory, pointer, layout.size, layout.align)?;
    Ok(match ty {
        WitType::Bool => CanonicalValue::Bool(read_u8(memory, pointer)? != 0),
        WitType::U8 => CanonicalValue::U8(read_u8(memory, pointer)?),
        WitType::S8 => CanonicalValue::S8(read_u8(memory, pointer)? as i8),
        WitType::U16 => CanonicalValue::U16(read_u16(memory, pointer)?),
        WitType::S16 => CanonicalValue::S16(read_u16(memory, pointer)? as i16),
        WitType::U32 => CanonicalValue::U32(read_u32(memory, pointer)?),
        WitType::S32 => CanonicalValue::S32(read_u32(memory, pointer)? as i32),
        WitType::U64 => CanonicalValue::U64(read_u64(memory, pointer)?),
        WitType::S64 => CanonicalValue::S64(read_u64(memory, pointer)? as i64),
        WitType::F32 => CanonicalValue::F32(f32::from_bits(read_u32(memory, pointer)?)),
        WitType::F64 => CanonicalValue::F64(f64::from_bits(read_u64(memory, pointer)?)),
        WitType::Char => CanonicalValue::Char(
            char::from_u32(read_u32(memory, pointer)?)
                .ok_or_else(|| canonical_message("memory contains an invalid Unicode scalar"))?,
        ),
        WitType::ErrorContext => CanonicalValue::ErrorContext(read_u32(memory, pointer)?),
        WitType::String => {
            let data = read_pointer(memory, options.config.memory, pointer)?;
            let length = read_pointer(
                memory,
                options.config.memory,
                pointer + options.config.memory.pointer_size(),
            )?;
            CanonicalValue::String(load_string(options, memory, data, length)?)
        }
        WitType::Id(id) => load_defined(context, options, memory, pointer, id)?,
    })
}

#[allow(clippy::too_many_lines)]
fn load_defined(
    context: &TypeContext,
    options: &AdapterOptions,
    memory: &MemoryHandle,
    pointer: u64,
    id: WitTypeId,
) -> Result<CanonicalValue, ComponentExecutionError> {
    let abi = CanonicalAbi::new(&context.document, options.config);
    Ok(match wit_definition(context, id)? {
        WitTypeDefinitionKind::Alias(ty) => load_value(context, options, memory, pointer, *ty)?,
        WitTypeDefinitionKind::Record(fields) => {
            let layout = abi.layout(WitType::Id(id)).map_err(canonical_error)?;
            let mut values = Vec::with_capacity(fields.len());
            for (field, offset) in fields.iter().zip(layout.field_offsets) {
                values.push((
                    field.name.clone(),
                    load_value(context, options, memory, pointer + offset, field.ty)?,
                ));
            }
            CanonicalValue::Record(values)
        }
        WitTypeDefinitionKind::Tuple(types) => {
            let layout = abi.layout(WitType::Id(id)).map_err(canonical_error)?;
            let mut values = Vec::with_capacity(types.len());
            for (ty, offset) in types.iter().zip(layout.field_offsets) {
                values.push(load_value(context, options, memory, pointer + offset, *ty)?);
            }
            CanonicalValue::Tuple(values)
        }
        WitTypeDefinitionKind::FixedLengthList(ty, length) => {
            let element = abi.layout(*ty).map_err(canonical_error)?;
            let mut values = Vec::with_capacity(*length as usize);
            for index in 0..*length {
                values.push(load_value(
                    context,
                    options,
                    memory,
                    pointer + element.size * u64::from(index),
                    *ty,
                )?);
            }
            CanonicalValue::List(values)
        }
        WitTypeDefinitionKind::Variant(cases) => {
            let layout = abi.layout(WitType::Id(id)).map_err(canonical_error)?;
            let disc =
                read_discriminant(memory, pointer, layout.discriminant_size.unwrap_or(1))? as usize;
            let case = cases
                .get(disc)
                .ok_or_else(|| canonical_message("memory variant discriminant is out of range"))?;
            let payload = case
                .ty
                .map(|ty| {
                    load_value(
                        context,
                        options,
                        memory,
                        pointer + layout.payload_offset.unwrap_or(0),
                        ty,
                    )
                })
                .transpose()?
                .map(Box::new);
            CanonicalValue::Variant {
                case: case.name.clone(),
                payload,
            }
        }
        WitTypeDefinitionKind::Enum(cases) => {
            let layout = abi.layout(WitType::Id(id)).map_err(canonical_error)?;
            let disc =
                read_discriminant(memory, pointer, layout.discriminant_size.unwrap_or(1))? as usize;
            CanonicalValue::Enum(
                cases
                    .get(disc)
                    .cloned()
                    .ok_or_else(|| canonical_message("memory enum discriminant is out of range"))?,
            )
        }
        WitTypeDefinitionKind::Option(payload_ty) => {
            let layout = abi.layout(WitType::Id(id)).map_err(canonical_error)?;
            let disc = read_discriminant(memory, pointer, layout.discriminant_size.unwrap_or(1))?;
            CanonicalValue::Option(match disc {
                0 => None,
                1 => Some(Box::new(load_value(
                    context,
                    options,
                    memory,
                    pointer + layout.payload_offset.unwrap_or(0),
                    *payload_ty,
                )?)),
                _ => {
                    return Err(canonical_message(
                        "memory option discriminant is out of range",
                    ));
                }
            })
        }
        WitTypeDefinitionKind::Result { ok, err } => {
            let layout = abi.layout(WitType::Id(id)).map_err(canonical_error)?;
            let disc = read_discriminant(memory, pointer, layout.discriminant_size.unwrap_or(1))?;
            let (is_ok, payload_ty) = match disc {
                0 => (true, *ok),
                1 => (false, *err),
                _ => {
                    return Err(canonical_message(
                        "memory result discriminant is out of range",
                    ));
                }
            };
            let payload = payload_ty
                .map(|ty| {
                    load_value(
                        context,
                        options,
                        memory,
                        pointer + layout.payload_offset.unwrap_or(0),
                        ty,
                    )
                })
                .transpose()?
                .map(Box::new);
            CanonicalValue::Result { ok: is_ok, payload }
        }
        WitTypeDefinitionKind::Flags(labels) => {
            CanonicalValue::Flags(load_flags(memory, pointer, labels)?)
        }
        WitTypeDefinitionKind::List(element) => {
            let data = read_pointer(memory, options.config.memory, pointer)?;
            let length = read_pointer(
                memory,
                options.config.memory,
                pointer + options.config.memory.pointer_size(),
            )?;
            CanonicalValue::List(load_list(context, options, memory, data, length, *element)?)
        }
        WitTypeDefinitionKind::Map(key, item) => {
            let data = read_pointer(memory, options.config.memory, pointer)?;
            let length = read_pointer(
                memory,
                options.config.memory,
                pointer + options.config.memory.pointer_size(),
            )?;
            CanonicalValue::Map(load_map(
                context, options, memory, data, length, *key, *item,
            )?)
        }
        WitTypeDefinitionKind::Own(_) => CanonicalValue::Own(read_u32(memory, pointer)?),
        WitTypeDefinitionKind::Borrow(_) => CanonicalValue::Borrow(read_u32(memory, pointer)?),
        WitTypeDefinitionKind::Future(_) => {
            options.lift_endpoint(read_u32(memory, pointer)?, true)?
        }
        WitTypeDefinitionKind::Stream(_) => {
            options.lift_endpoint(read_u32(memory, pointer)?, false)?
        }
        WitTypeDefinitionKind::Resource => {
            return Err(canonical_message("raw resource is not a canonical value"));
        }
        _ => return Err(canonical_message("unsupported future WIT definition")),
    })
}

fn store_string(
    options: &AdapterOptions,
    store: &mut Store,
    value: &str,
) -> Result<(u64, u64), ComponentExecutionError> {
    let (bytes, length) = match options.config.string_encoding {
        CanonicalStringEncoding::Utf8 => (value.as_bytes().to_vec(), value.len() as u64),
        CanonicalStringEncoding::Utf16 => {
            let units = value.encode_utf16().collect::<Vec<_>>();
            let bytes = units
                .iter()
                .flat_map(|unit| unit.to_le_bytes())
                .collect::<Vec<_>>();
            (bytes, units.len() as u64)
        }
        CanonicalStringEncoding::CompactUtf16
            if value.chars().all(|character| (character as u32) <= 0xff) =>
        {
            (
                value.chars().map(|character| character as u8).collect(),
                value.chars().count() as u64,
            )
        }
        CanonicalStringEncoding::CompactUtf16 => {
            let units = value.encode_utf16().collect::<Vec<_>>();
            let tag = match options.config.memory {
                CanonicalMemory::Memory32 => 1_u64 << 31,
                CanonicalMemory::Memory64 => 1_u64 << 63,
            };
            let bytes = units
                .iter()
                .flat_map(|unit| unit.to_le_bytes())
                .collect::<Vec<_>>();
            (bytes, tag | units.len() as u64)
        }
    };
    let align = match options.config.string_encoding {
        CanonicalStringEncoding::Utf8 => 1,
        CanonicalStringEncoding::Utf16 | CanonicalStringEncoding::CompactUtf16 => 2,
    };
    let pointer = allocate(options, store, align, bytes.len() as u64)?;
    write_bytes(require_memory(options)?, pointer, &bytes)?;
    Ok((pointer, length))
}

fn load_string(
    options: &AdapterOptions,
    memory: &MemoryHandle,
    pointer: u64,
    length: u64,
) -> Result<String, ComponentExecutionError> {
    let (byte_length, align) = match options.config.string_encoding {
        CanonicalStringEncoding::Utf8 => (length, 1),
        CanonicalStringEncoding::Utf16 => (
            length
                .checked_mul(2)
                .ok_or_else(|| canonical_range("string length"))?,
            2,
        ),
        CanonicalStringEncoding::CompactUtf16 => {
            let units = length & !compact_tag(options.config.memory);
            let width = if length & compact_tag(options.config.memory) == 0 {
                1
            } else {
                2
            };
            (
                units
                    .checked_mul(width)
                    .ok_or_else(|| canonical_range("string length"))?,
                2,
            )
        }
    };
    validate_memory_range(memory, pointer, byte_length, align)?;
    match options.config.string_encoding {
        CanonicalStringEncoding::Utf8 => String::from_utf8(read_bytes(memory, pointer, length)?)
            .map_err(|_| canonical_message("canonical UTF-8 string is invalid")),
        CanonicalStringEncoding::Utf16 => decode_utf16(read_bytes(
            memory,
            pointer,
            length
                .checked_mul(2)
                .ok_or_else(|| canonical_range("string length"))?,
        )?),
        CanonicalStringEncoding::CompactUtf16
            if length & compact_tag(options.config.memory) == 0 =>
        {
            Ok(read_bytes(memory, pointer, length)?
                .into_iter()
                .map(char::from)
                .collect())
        }
        CanonicalStringEncoding::CompactUtf16 => {
            let units = length & !compact_tag(options.config.memory);
            decode_utf16(read_bytes(
                memory,
                pointer,
                units
                    .checked_mul(2)
                    .ok_or_else(|| canonical_range("string length"))?,
            )?)
        }
    }
}

const fn compact_tag(memory: CanonicalMemory) -> u64 {
    match memory {
        CanonicalMemory::Memory32 => 1 << 31,
        CanonicalMemory::Memory64 => 1 << 63,
    }
}

fn decode_utf16(bytes: Vec<u8>) -> Result<String, ComponentExecutionError> {
    if bytes.len() % 2 != 0 {
        return Err(canonical_message("UTF-16 byte length is odd"));
    }
    let units = bytes
        .chunks_exact(2)
        .map(|chunk| u16::from_le_bytes([chunk[0], chunk[1]]))
        .collect::<Vec<_>>();
    String::from_utf16(&units).map_err(|_| canonical_message("canonical UTF-16 string is invalid"))
}

fn store_list(
    context: &TypeContext,
    options: &AdapterOptions,
    store: &mut Store,
    element: WitType,
    values: &[CanonicalValue],
) -> Result<(u64, u64), ComponentExecutionError> {
    if values.len() as u64 > options.config.max_list_elements {
        return Err(canonical_message(
            "canonical list exceeds configured element limit",
        ));
    }
    let layout = CanonicalAbi::new(&context.document, options.config)
        .layout(element)
        .map_err(canonical_error)?;
    let size = sequence_byte_length(layout.size, values.len() as u64)?;
    let pointer = allocate(options, store, layout.align, size)?;
    for (index, value) in values.iter().enumerate() {
        store_value(
            context,
            options,
            store,
            require_memory(options)?,
            pointer + layout.size * index as u64,
            element,
            value,
        )?;
    }
    Ok((pointer, values.len() as u64))
}

fn load_list(
    context: &TypeContext,
    options: &AdapterOptions,
    memory: &MemoryHandle,
    pointer: u64,
    length: u64,
    element: WitType,
) -> Result<Vec<CanonicalValue>, ComponentExecutionError> {
    if length > options.config.max_list_elements {
        return Err(canonical_message(
            "canonical list exceeds configured element limit",
        ));
    }
    let layout = CanonicalAbi::new(&context.document, options.config)
        .layout(element)
        .map_err(canonical_error)?;
    let bytes = sequence_byte_length(layout.size, length)?;
    validate_memory_range(memory, pointer, bytes, layout.align)?;
    let mut values = reserve_sequence(length)?;
    for index in 0..length {
        values.push(load_value(
            context,
            options,
            memory,
            pointer + layout.size * index,
            element,
        )?);
    }
    Ok(values)
}

fn pair_layout(
    context: &TypeContext,
    options: &AdapterOptions,
    key: WitType,
    item: WitType,
) -> Result<(u64, u64, u64), ComponentExecutionError> {
    let abi = CanonicalAbi::new(&context.document, options.config);
    let key_layout = abi.layout(key).map_err(canonical_error)?;
    let item_layout = abi.layout(item).map_err(canonical_error)?;
    let item_offset = align_u64(key_layout.size, item_layout.align)?;
    let align = key_layout.align.max(item_layout.align);
    let size = align_u64(
        item_offset
            .checked_add(item_layout.size)
            .ok_or_else(|| canonical_range("map pair size"))?,
        align,
    )?;
    Ok((size, align, item_offset))
}

fn store_map(
    context: &TypeContext,
    options: &AdapterOptions,
    store: &mut Store,
    key: WitType,
    item: WitType,
    values: &[(CanonicalValue, CanonicalValue)],
) -> Result<(u64, u64), ComponentExecutionError> {
    if values.len() as u64 > options.config.max_list_elements {
        return Err(canonical_message(
            "canonical map exceeds configured element limit",
        ));
    }
    let (size, align, item_offset) = pair_layout(context, options, key, item)?;
    let pointer = allocate(
        options,
        store,
        align,
        sequence_byte_length(size, values.len() as u64)?,
    )?;
    for (index, (key_value, item_value)) in values.iter().enumerate() {
        let base = pointer + size * index as u64;
        store_value(
            context,
            options,
            store,
            require_memory(options)?,
            base,
            key,
            key_value,
        )?;
        store_value(
            context,
            options,
            store,
            require_memory(options)?,
            base + item_offset,
            item,
            item_value,
        )?;
    }
    Ok((pointer, values.len() as u64))
}

fn load_map(
    context: &TypeContext,
    options: &AdapterOptions,
    memory: &MemoryHandle,
    pointer: u64,
    length: u64,
    key: WitType,
    item: WitType,
) -> Result<Vec<(CanonicalValue, CanonicalValue)>, ComponentExecutionError> {
    if length > options.config.max_list_elements {
        return Err(canonical_message(
            "canonical map exceeds configured element limit",
        ));
    }
    let (size, align, item_offset) = pair_layout(context, options, key, item)?;
    let bytes = sequence_byte_length(size, length)?;
    validate_memory_range(memory, pointer, bytes, align)?;
    let mut values = reserve_sequence(length)?;
    for index in 0..length {
        let base = pointer + size * index;
        values.push((
            load_value(context, options, memory, base, key)?,
            load_value(context, options, memory, base + item_offset, item)?,
        ));
    }
    Ok(values)
}

// Maps despecialize to lists of pairs. Check the complete byte span before
// reserving host memory or touching any element, including when length is zero.
fn sequence_byte_length(stride: u64, length: u64) -> Result<u64, ComponentExecutionError> {
    let bytes = stride
        .checked_mul(length)
        .ok_or_else(|| canonical_range("list/map byte length"))?;
    if bytes > (1 << 28) - 1 {
        return Err(canonical_message(
            "canonical list/map exceeds maximum byte length",
        ));
    }
    Ok(bytes)
}

fn reserve_sequence<T>(length: u64) -> Result<Vec<T>, ComponentExecutionError> {
    let length = usize::try_from(length).map_err(|_| canonical_range("list/map length"))?;
    let mut values = Vec::new();
    values
        .try_reserve_exact(length)
        .map_err(|_| canonical_message("canonical list/map allocation failed"))?;
    Ok(values)
}

fn store_flags(
    memory: &MemoryHandle,
    pointer: u64,
    labels: &[String],
    set: &[String],
) -> Result<(), ComponentExecutionError> {
    let chunks = labels.len().div_ceil(32);
    let mut words = vec![0_u32; chunks];
    for flag in set {
        let index = labels
            .iter()
            .position(|label| label == flag)
            .ok_or_else(|| canonical_message("unknown canonical flag"))?;
        words[index / 32] |= 1 << (index % 32);
    }
    if labels.len() <= 8 {
        write_bytes(
            memory,
            pointer,
            &[words.first().copied().unwrap_or(0) as u8],
        )
    } else if labels.len() <= 16 {
        write_bytes(
            memory,
            pointer,
            &(words.first().copied().unwrap_or(0) as u16).to_le_bytes(),
        )
    } else {
        let bytes = words
            .iter()
            .flat_map(|word| word.to_le_bytes())
            .collect::<Vec<_>>();
        write_bytes(memory, pointer, &bytes)
    }
}

fn load_flags(
    memory: &MemoryHandle,
    pointer: u64,
    labels: &[String],
) -> Result<Vec<String>, ComponentExecutionError> {
    let words = if labels.len() <= 8 {
        vec![u32::from(read_u8(memory, pointer)?)]
    } else if labels.len() <= 16 {
        vec![u32::from(read_u16(memory, pointer)?)]
    } else {
        (0..labels.len().div_ceil(32))
            .map(|index| read_u32(memory, pointer + (index * 4) as u64))
            .collect::<Result<Vec<_>, _>>()?
    };
    let mut set = Vec::new();
    for (index, label) in labels.iter().enumerate() {
        if words[index / 32] & (1 << (index % 32)) != 0 {
            set.push(label.clone());
        }
    }
    Ok(set)
}

fn coerce_core_value(
    value: &Value,
    target: CanonicalCoreType,
) -> Result<Value, ComponentExecutionError> {
    Ok(match (value, target) {
        (Value::I32(bits) | Value::F32(bits), CanonicalCoreType::I32) => Value::I32(*bits),
        (Value::I64(bits) | Value::F64(bits), CanonicalCoreType::I64) => Value::I64(*bits),
        (Value::I32(bits) | Value::F32(bits), CanonicalCoreType::I64) => {
            Value::I64(u64::from(*bits))
        }
        (Value::I64(bits) | Value::F64(bits), CanonicalCoreType::I32) => Value::I32(*bits as u32),
        (Value::I32(bits) | Value::F32(bits), CanonicalCoreType::F32) => Value::F32(*bits),
        (Value::I64(bits), CanonicalCoreType::F32) => Value::F32(*bits as u32),
        (Value::I64(bits) | Value::F64(bits), CanonicalCoreType::F64) => Value::F64(*bits),
        _ => return Err(canonical_message("cannot coerce canonical Core slot")),
    })
}

const fn zero_core_value(ty: CanonicalCoreType) -> Value {
    match ty {
        CanonicalCoreType::I32 => Value::I32(0),
        CanonicalCoreType::I64 => Value::I64(0),
        CanonicalCoreType::F32 => Value::F32(0),
        CanonicalCoreType::F64 => Value::F64(0),
    }
}

fn expect_core_i32(value: &Value) -> Result<u32, ComponentExecutionError> {
    match value {
        Value::I32(value) => Ok(*value),
        _ => Err(canonical_message("expected Core i32")),
    }
}
fn expect_core_i64(value: &Value) -> Result<u64, ComponentExecutionError> {
    match value {
        Value::I64(value) => Ok(*value),
        _ => Err(canonical_message("expected Core i64")),
    }
}
fn expect_core_f32(value: &Value) -> Result<u32, ComponentExecutionError> {
    match value {
        Value::F32(value) => Ok(*value),
        _ => Err(canonical_message("expected Core f32")),
    }
}
fn expect_core_f64(value: &Value) -> Result<u64, ComponentExecutionError> {
    match value {
        Value::F64(value) => Ok(*value),
        _ => Err(canonical_message("expected Core f64")),
    }
}

fn wit_definition(
    context: &TypeContext,
    id: WitTypeId,
) -> Result<&WitTypeDefinitionKind, ComponentExecutionError> {
    context
        .document
        .types
        .get(id.0)
        .map(|definition| &definition.kind)
        .ok_or_else(|| invalid_index("canonical type", id.0 as u32))
}
fn flat_eof() -> ComponentExecutionError {
    canonical_message("flattened Core value list ended early")
}
fn canonical_message(message: impl Into<String>) -> ComponentExecutionError {
    ComponentExecutionError::new(ComponentExecutionErrorKind::CanonicalAbi, message)
}
fn missing_component_import(name: &str, kind: &str) -> ComponentExecutionError {
    ComponentExecutionError::new(
        ComponentExecutionErrorKind::Link,
        format!("missing component {kind} import `{name}`"),
    )
}
fn value_mismatch(ty: WitType, _value: &CanonicalValue) -> ComponentExecutionError {
    canonical_message(format!("canonical value does not match {}", ty.as_str()))
}

fn write_discriminant(
    memory: &MemoryHandle,
    pointer: u64,
    size: u8,
    value: u32,
) -> Result<(), ComponentExecutionError> {
    match size {
        1 => write_bytes(memory, pointer, &[value as u8]),
        2 => write_bytes(memory, pointer, &(value as u16).to_le_bytes()),
        4 => write_bytes(memory, pointer, &value.to_le_bytes()),
        _ => Err(canonical_message("invalid discriminant size")),
    }
}
fn read_discriminant(
    memory: &MemoryHandle,
    pointer: u64,
    size: u8,
) -> Result<u32, ComponentExecutionError> {
    match size {
        1 => read_u8(memory, pointer).map(u32::from),
        2 => read_u16(memory, pointer).map(u32::from),
        4 => read_u32(memory, pointer),
        _ => Err(canonical_message("invalid discriminant size")),
    }
}

fn write_pointer(
    memory: &MemoryHandle,
    width: CanonicalMemory,
    pointer: u64,
    value: u64,
) -> Result<(), ComponentExecutionError> {
    match width {
        CanonicalMemory::Memory32 => write_bytes(
            memory,
            pointer,
            &u32::try_from(value)
                .map_err(|_| canonical_range("pointer value"))?
                .to_le_bytes(),
        ),
        CanonicalMemory::Memory64 => write_bytes(memory, pointer, &value.to_le_bytes()),
    }
}
fn read_pointer(
    memory: &MemoryHandle,
    width: CanonicalMemory,
    pointer: u64,
) -> Result<u64, ComponentExecutionError> {
    match width {
        CanonicalMemory::Memory32 => read_u32(memory, pointer).map(u64::from),
        CanonicalMemory::Memory64 => read_u64(memory, pointer),
    }
}

fn read_u8(memory: &MemoryHandle, pointer: u64) -> Result<u8, ComponentExecutionError> {
    Ok(read_bytes(memory, pointer, 1)?[0])
}
fn read_u16(memory: &MemoryHandle, pointer: u64) -> Result<u16, ComponentExecutionError> {
    let bytes = read_bytes(memory, pointer, 2)?;
    Ok(u16::from_le_bytes([bytes[0], bytes[1]]))
}
fn read_u32(memory: &MemoryHandle, pointer: u64) -> Result<u32, ComponentExecutionError> {
    let bytes = read_bytes(memory, pointer, 4)?;
    Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}
fn read_u64(memory: &MemoryHandle, pointer: u64) -> Result<u64, ComponentExecutionError> {
    let bytes = read_bytes(memory, pointer, 8)?;
    Ok(u64::from_le_bytes(bytes.try_into().unwrap_or([0; 8])))
}

fn read_bytes(
    memory: &MemoryHandle,
    pointer: u64,
    length: u64,
) -> Result<Vec<u8>, ComponentExecutionError> {
    validate_memory_range(memory, pointer, length, 1)?;
    let pointer = usize::try_from(pointer).map_err(|_| canonical_range("memory pointer"))?;
    let length = usize::try_from(length).map_err(|_| canonical_range("memory length"))?;
    let mut bytes = vec![0; length];
    memory.read(pointer, &mut bytes)?;
    Ok(bytes)
}
fn write_bytes(
    memory: &MemoryHandle,
    pointer: u64,
    bytes: &[u8],
) -> Result<(), ComponentExecutionError> {
    memory
        .write(
            usize::try_from(pointer).map_err(|_| canonical_range("memory pointer"))?,
            bytes,
        )
        .map_err(ComponentExecutionError::from)
}

fn validate_copy_buffer(
    context: &TypeContext,
    options: &AdapterOptions,
    payload: Option<WitType>,
    pointer: u64,
    length: u32,
) -> Result<(), ComponentExecutionError> {
    if u64::from(length) > options.config.max_list_elements {
        return Err(canonical_message(
            "stream buffer exceeds configured element limit",
        ));
    }
    // A typed guest buffer checks its base address even for a zero-length copy.
    if let Some(payload) = payload {
        let layout = CanonicalAbi::new(&context.document, options.config)
            .layout(payload)
            .map_err(canonical_error)?;
        let bytes = layout
            .size
            .checked_mul(u64::from(length))
            .ok_or_else(|| canonical_range("copy buffer size"))?;
        check_memory_range(
            require_memory(options)?,
            pointer,
            bytes,
            layout.align,
            "buffer pointer not aligned",
            "buffer pointer out of bounds of memory",
        )?;
    }
    Ok(())
}

fn validate_memory_range(
    memory: &MemoryHandle,
    pointer: u64,
    length: u64,
    align: u64,
) -> Result<(), ComponentExecutionError> {
    check_memory_range(
        memory,
        pointer,
        length,
        align,
        "unaligned pointer",
        "canonical memory range is out of bounds",
    )
}

fn check_memory_range(
    memory: &MemoryHandle,
    pointer: u64,
    length: u64,
    align: u64,
    unaligned: &'static str,
    out_of_bounds: &'static str,
) -> Result<(), ComponentExecutionError> {
    if align == 0 || !align.is_power_of_two() {
        return Err(canonical_message("canonical memory alignment is invalid"));
    }
    if pointer & (align - 1) != 0 {
        return Err(canonical_message(unaligned));
    }
    let byte_length = memory
        .size()?
        .checked_mul(65_536)
        .ok_or_else(|| canonical_range("memory size"))?;
    let end = pointer
        .checked_add(length)
        .ok_or_else(|| canonical_message(out_of_bounds))?;
    if pointer > byte_length || end > byte_length {
        return Err(canonical_message(out_of_bounds));
    }
    Ok(())
}
fn align_u64(value: u64, align: u64) -> Result<u64, ComponentExecutionError> {
    value
        .checked_add(align - 1)
        .map(|value| value & !(align - 1))
        .ok_or_else(|| canonical_range("alignment"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::num::{NonZeroU64, NonZeroUsize};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;
    use std::task::{Wake, Waker};

    #[derive(Clone, Default)]
    struct AsyncHostSignal(Arc<Mutex<AsyncHostSignalState>>);

    #[derive(Default)]
    struct AsyncHostSignalState {
        ready: bool,
        waker: Option<Waker>,
    }

    impl AsyncHostSignal {
        fn complete(&self) {
            let waker = {
                let mut state = self.0.lock().unwrap();
                state.ready = true;
                state.waker.take()
            };
            if let Some(waker) = waker {
                waker.wake();
            }
        }
    }

    struct AsyncHostWait {
        signal: AsyncHostSignal,
        value: u32,
        pending: Option<mpsc::Sender<()>>,
    }

    impl Future for AsyncHostWait {
        type Output = Result<Vec<Value>, Trap>;

        fn poll(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Self::Output> {
            let ready = {
                let mut state = self.signal.0.lock().unwrap();
                if state.ready {
                    true
                } else {
                    state.waker = Some(context.waker().clone());
                    false
                }
            };
            if ready {
                Poll::Ready(Ok(vec![Value::I32(self.value)]))
            } else {
                if let Some(pending) = self.pending.take() {
                    pending.send(()).unwrap();
                }
                Poll::Pending
            }
        }
    }

    struct ThreadWake(std::thread::Thread);

    impl Wake for ThreadWake {
        fn wake(self: Arc<Self>) {
            self.0.unpark();
        }
    }

    fn block_on<F: Future>(future: F) -> F::Output {
        let waker = Waker::from(Arc::new(ThreadWake(std::thread::current())));
        let mut context = Context::from_waker(&waker);
        let mut future = std::pin::pin!(future);
        loop {
            match future.as_mut().poll(&mut context) {
                Poll::Ready(output) => return output,
                Poll::Pending => std::thread::park(),
            }
        }
    }

    fn async_lowering_component(engine: &Engine) -> Component {
        let bytes = wasmd_text::encode(
            r#"(component
                (import "increment" (func $increment (param "value" u32) (result u32)))
                (core func $increment-core (canon lower (func $increment)))
                (core module $m
                    (import "" "increment" (func $increment (param i32) (result i32)))
                    (func (export "run") (result i32)
                        i32.const 41 call $increment))
                (core instance $i
                    (instantiate $m
                        (with "" (instance (export "increment" (func $increment-core))))))
                (func (export "run") (result u32)
                    (canon lift (core func $i "run"))))"#,
        )
        .unwrap();
        engine.compile_component(bytes).unwrap()
    }

    fn async_component_linker(
        signal: AsyncHostSignal,
        pending: mpsc::Sender<()>,
    ) -> ComponentLinker {
        let async_host = FunctionHandle::host_async(
            FunctionType {
                parameters: vec![ValueType::Number(NumberType::I32)],
                results: vec![ValueType::Number(NumberType::I32)],
            },
            move |arguments| {
                let [Value::I32(value)] = arguments.as_slice() else {
                    panic!("expected one i32 argument");
                };
                AsyncHostWait {
                    signal: signal.clone(),
                    value: value + 1,
                    pending: Some(pending.clone()),
                }
            },
        );
        let mut linker = ComponentLinker::new();
        linker.define_func("increment", move |store, values| {
            let [CanonicalValue::U32(value)] = values else {
                return Err(canonical_message("unexpected host arguments"));
            };
            let results = async_host.call(store, &[Value::I32(*value)])?;
            let [Value::I32(result)] = results.as_slice() else {
                return Err(canonical_message("unexpected async host results"));
            };
            Ok(Some(CanonicalValue::U32(*result)))
        });
        linker
    }

    #[test]
    fn host_resource_payload_drops_with_its_owned_guest_handle() {
        struct DropProbe(Arc<AtomicUsize>);

        impl Drop for DropProbe {
            fn drop(&mut self) {
                self.0.fetch_add(1, Ordering::SeqCst);
            }
        }

        let dropped = Arc::new(AtomicUsize::new(0));
        let table = ComponentResourceTable::default();
        let token = table
            .new_host_transfer(
                0,
                HostResourcePayload(Arc::new(DropProbe(Arc::clone(&dropped)))),
            )
            .unwrap();
        let handle = table.import_guest_handle(0, token, true).unwrap();
        let object = table.remove_owned_guest_object(0, handle, false).unwrap();
        assert_eq!(dropped.load(Ordering::SeqCst), 0);
        drop(object);
        assert_eq!(dropped.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn failed_nested_resource_transfer_rolls_back_every_prior_move() {
        let engine = Engine::default();
        let component = engine
            .compile_component(
                wasmd_text::encode(
                    "(component (type $r (resource (rep i32))) (type $o (own $r)) (type $t (tuple $o $o)))",
                )
                .unwrap(),
            )
            .unwrap();
        let context = TypeContext::new(&component, &[]).unwrap();
        let table = ComponentResourceTable::default();
        context.initialize_nominals(&table, &[]).unwrap();
        let owned = table.insert_owned(0, 42).unwrap();
        let guest = table
            .expose_guest_resource(handle_index(owned).unwrap())
            .unwrap();
        let value = CanonicalValue::Tuple(vec![
            CanonicalValue::Own(guest),
            CanonicalValue::Own(0x00ff_ffff),
        ]);
        assert!(
            transfer_resource_value(
                &context,
                &table,
                WitType::Id(WitTypeId(2)),
                &value,
                ResourceTransferDirection::GuestToComponent,
            )
            .unwrap_err()
            .to_string()
            .contains("unknown")
        );
        assert_eq!(table.representation_guest(0, guest).unwrap(), 42);
        assert!(table.universe.0.lock().unwrap().transfers.is_empty());
        assert_eq!(table.remove_owned(0, owned).unwrap(), 42);
    }

    #[test]
    fn inline_instance_export_aliases_preserve_function_indices() {
        let engine = Engine::default();
        let bytes =
            wasmd_text::encode(include_str!("../../../examples/component/inline-alias.wat"))
                .unwrap();
        let component = engine.compile_component(bytes).unwrap();
        let mut store = engine.new_store();
        let instance = engine
            .instantiate_component(&component, &ComponentLinker::new(), &mut store)
            .unwrap();
        assert_eq!(
            instance.invoke(&mut store, "direct", &[]).unwrap(),
            Some(CanonicalValue::U32(1))
        );
        assert_eq!(
            instance.invoke(&mut store, "wrapped", &[]).unwrap(),
            Some(CanonicalValue::U32(2))
        );
    }

    #[test]
    fn instantiates_and_invokes_a_lifted_core_export() {
        let engine = Engine::default();
        let bytes = wasmd_text::encode(
            r#"(component
                (core module $m
                    (func (export "add") (param i32 i32) (result i32)
                        local.get 0 local.get 1 i32.add))
                (core instance $i (instantiate $m))
                (alias core export $i "add" (core func $add))
                (type $t (func (param "left" u32) (param "right" u32) (result u32)))
                (func $add (type $t) (canon lift (core func $add)))
                (export "add" (func $add)))"#,
        )
        .unwrap();
        let component = engine.compile_component(bytes).unwrap();
        let mut store = engine.new_store();
        let instance = engine
            .instantiate_component(&component, &ComponentLinker::new(), &mut store)
            .unwrap();
        assert_eq!(instance.core_instance_count(), 1);
        assert_eq!(
            instance
                .invoke(
                    &mut store,
                    "add",
                    &[CanonicalValue::U32(20), CanonicalValue::U32(22)],
                )
                .unwrap(),
            Some(CanonicalValue::U32(42))
        );
    }

    #[test]
    fn stackful_subtasks_preserve_nested_frames_and_contexts() {
        let engine = Engine::default();
        let component = engine
            .compile_component(
                wasmd_text::encode(include_str!(
                    "../../../examples/component/stackful-subtasks.wat"
                ))
                .unwrap(),
            )
            .unwrap();
        let mut store = engine.new_store();
        let instance = engine
            .instantiate_component(&component, &ComponentLinker::new(), &mut store)
            .unwrap();
        for _ in 0..3 {
            assert_eq!(
                instance.invoke(&mut store, "run", &[]).unwrap(),
                Some(CanonicalValue::U32(42))
            );
            let inner = instance
                .0
                .owned_waitables
                .as_ref()
                .unwrap()
                .inner
                .lock()
                .unwrap();
            assert!(inner.subtasks.is_empty());
            assert!(inner.waiters.is_empty());
            assert!(inner.sync_waiters.is_empty());
        }
    }

    #[test]
    fn synchronous_lower_returns_before_async_callback_exit_and_progresses_siblings() {
        let engine = Engine::default();
        let component = engine
            .compile_component(
                wasmd_text::encode(include_str!(
                    "../../../examples/component/sync-lower-async-callback.wat"
                ))
                .unwrap(),
            )
            .unwrap();
        let mut store = engine.new_store();
        let instance = engine
            .instantiate_component(&component, &ComponentLinker::new(), &mut store)
            .unwrap();
        for _ in 0..3 {
            assert_eq!(
                instance.invoke(&mut store, "run", &[]).unwrap(),
                Some(CanonicalValue::U32(83))
            );
        }
    }

    #[test]
    fn lifting_joined_async_endpoints_traps_for_flat_and_nested_memory_values() {
        for kind in ["future", "stream"] {
            let source = format!(
                r#"(component
              (core module $Memory (memory (export "memory") 1))
              (core instance $memory (instantiate $Memory))
              (type $end ({kind} u8)) (type $ends (list $end))
              (canon {kind}.new $end (core func $new))
              (canon waitable-set.new (core func $new-set))
              (canon waitable-set.drop (core func $drop-set))
              (canon waitable.join (core func $join))
              (core module $M
                (import "" "memory" (memory 1))
                (import "" "new" (func $new (result i64)))
                (import "" "new-set" (func $new-set (result i32)))
                (import "" "drop-set" (func $drop-set (param i32)))
                (import "" "join" (func $join (param i32 i32)))
                (global $h (mut i32) (i32.const 0))
                (global $ws (mut i32) (i32.const 0))
                (func (export "run") (result i32)
                  (global.set $h (i32.wrap_i64 (call $new)))
                  (global.set $ws (call $new-set))
                  (call $join (global.get $h) (global.get $ws))
                  (global.get $h))
                (func (export "list") (result i32)
                  (i32.store (i32.const 0) (i32.const 16))
                  (i32.store (i32.const 4) (i32.const 1))
                  (i32.store (i32.const 16) (global.get $h)) (i32.const 0))
                (func (export "detach")
                  (call $join (global.get $h) (i32.const 0))
                  (call $drop-set (global.get $ws))))
              (core instance $m (instantiate $M (with "" (instance
                (export "memory" (memory $memory "memory")) (export "new" (func $new))
                (export "new-set" (func $new-set)) (export "drop-set" (func $drop-set))
                (export "join" (func $join))))))
              (func (export "run") (result $end) (canon lift (core func $m "run")))
              (func (export "list") (result $ends) (canon lift (core func $m "list")
                (memory (core memory $memory "memory"))))
              (func (export "detach") (canon lift (core func $m "detach"))))"#
            );
            let engine = Engine::default();
            let component = engine
                .compile_component(wasmd_text::encode(&source).unwrap())
                .unwrap();
            let mut store = engine.new_store();
            let instance = engine
                .instantiate_component(&component, &ComponentLinker::new(), &mut store)
                .unwrap();
            for name in ["run", "list"] {
                assert!(
                    instance
                        .invoke(&mut store, name, &[])
                        .unwrap_err()
                        .to_string()
                        .contains(&format!("cannot lift {kind} while it's in a waitable set"))
                );
            }
            instance.invoke(&mut store, "detach", &[]).unwrap();
            assert!(
                matches!(instance.invoke(&mut store, "list", &[]).unwrap(), Some(CanonicalValue::List(items)) if items.len() == 1)
            );
        }
    }

    #[test]
    fn waitable_set_drop_guards_preserve_members_and_release_waiters_on_unwind() {
        let table = ComponentWaitableSetTable::default();
        let set = table.new_set().unwrap();
        table.join(1, set).unwrap();
        assert!(
            table
                .drop_set(set)
                .unwrap_err()
                .to_string()
                .contains("nonempty")
        );
        assert_eq!(table.members(set).unwrap(), vec![1]);
        table.join(1, 0).unwrap();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _first = table.begin_wait(set).unwrap();
            let second = table.begin_wait(set).unwrap();
            assert!(
                table
                    .drop_set(set)
                    .unwrap_err()
                    .to_string()
                    .contains("with waiters")
            );
            drop(second);
            assert!(table.drop_set(set).is_err());
            panic!("test waiter unwind");
        }));
        assert!(result.is_err());
        assert!(table.inner.lock().unwrap().waiters.is_empty());
        table.drop_set(set).unwrap();
        assert!(table.begin_wait(set).is_err());
    }

    #[test]
    fn backpressured_subtasks_defer_memory_access_until_admission() {
        let engine = Engine::default();
        let component = engine
            .compile_component(
                wasmd_text::encode(include_str!(
                    "../../../examples/component/async-backpressure.wat"
                ))
                .unwrap(),
            )
            .unwrap();
        let mut store = engine.new_store();
        let instance = engine
            .instantiate_component(&component, &ComponentLinker::new(), &mut store)
            .unwrap();
        for name in ["run", "cancel-before-start", "run", "cancel-before-start"] {
            assert_eq!(
                instance.invoke(&mut store, name, &[]).unwrap(),
                Some(CanonicalValue::U32(42))
            );
        }
    }

    #[test]
    fn native_callback_subtasks_resume_cancel_and_preserve_contexts() {
        let engine = Engine::default();
        let component = engine
            .compile_component(
                wasmd_text::encode(include_str!(
                    "../../../examples/component/async-subtasks.wat"
                ))
                .unwrap(),
            )
            .unwrap();
        let mut store = engine.new_store();
        let mut instance = engine
            .instantiate_component(&component, &ComponentLinker::new(), &mut store)
            .unwrap();
        for name in ["run", "cancel", "run", "cancel"] {
            assert_eq!(
                instance.invoke(&mut store, name, &[]).unwrap(),
                Some(CanonicalValue::U32(42))
            );
        }
        for (name, expected) in [
            ("trap", "unreachable"),
            ("cancel-return", "cannot follow task.cancel"),
        ] {
            assert!(
                instance
                    .invoke(&mut store, name, &[])
                    .unwrap_err()
                    .to_string()
                    .contains(expected)
            );
            assert!(
                instance
                    .invoke(&mut store, "run", &[])
                    .unwrap_err()
                    .message()
                    .contains("cannot enter component instance")
            );
            instance = engine
                .instantiate_component(&component, &ComponentLinker::new(), &mut store)
                .unwrap();
            assert_eq!(
                instance.invoke(&mut store, "run", &[]).unwrap(),
                Some(CanonicalValue::U32(42))
            );
        }
    }

    #[test]
    fn native_async_task_callback_context_and_trap_cleanup() {
        let engine = Engine::default();
        let bytes =
            wasmd_text::encode(include_str!("../../../examples/component/async-task.wat")).unwrap();
        let component = engine.compile_component(bytes).unwrap();
        let mut store = engine.new_store();
        let mut instance = engine
            .instantiate_component(&component, &ComponentLinker::new(), &mut store)
            .unwrap();
        let executor = AsyncExecutor::default();
        for (name, expected) in [("run", 42), ("run", 42), ("stackful", 43)] {
            let (returned, result) = instance
                .invoke_async(&executor, store, name, vec![])
                .unwrap()
                .wait()
                .into_parts();
            store = returned;
            assert_eq!(result.unwrap(), Some(CanonicalValue::U32(expected)));
        }
        for (name, message) in [
            ("duplicate", "task.return twice"),
            ("bad-code", "unsupported callback code"),
            ("wrong-type", "result type does not match"),
            ("wrong-memory", "memory or string encoding does not match"),
        ] {
            let (returned, result) = instance
                .invoke_async(&executor, store, name, vec![])
                .unwrap()
                .wait()
                .into_parts();
            store = returned;
            assert!(result.unwrap_err().to_string().contains(message));
            assert!(
                instance
                    .invoke(&mut store, "run", &[])
                    .unwrap_err()
                    .message()
                    .contains("cannot enter component instance")
            );
            instance = engine
                .instantiate_component(&component, &ComponentLinker::new(), &mut store)
                .unwrap();
            assert_eq!(
                instance.invoke(&mut store, "run", &[]).unwrap(),
                Some(CanonicalValue::U32(42))
            );
        }
        let error = instance.invoke(&mut store, "missing", &[]).unwrap_err();
        assert!(error.message().contains("deadlock detected"));
        assert_eq!(
            instance.invoke(&mut store, "run", &[]).unwrap(),
            Some(CanonicalValue::U32(42))
        );
    }

    #[test]
    fn async_endpoint_type_identity_is_structural_and_bounded() {
        let engine = Engine::default();
        let context = |source: &str| {
            let component = engine
                .compile_component(wasmd_text::encode(source).unwrap())
                .unwrap();
            TypeContext::new(&component, &[]).unwrap()
        };
        let left = context("(component (type (future u8)) (type (stream u8)))");
        let right = context(
            "(component (type (tuple u32)) (type (future u8)) (type (stream u8)) (type (future u32)))",
        );
        let futures = ComponentFutureTable::default();
        let left_ty = futures
            .intern_type(async_type_fingerprint(&left, 0, true).unwrap())
            .unwrap();
        let right_ty = futures
            .intern_type(async_type_fingerprint(&right, 1, true).unwrap())
            .unwrap();
        let wrong_ty = futures
            .intern_type(async_type_fingerprint(&right, 3, true).unwrap())
            .unwrap();
        assert_eq!(left_ty, right_ty);
        assert_ne!(left_ty, wrong_ty);
        let pair = futures.new_pair(left_ty).unwrap();
        assert!(
            futures
                .entry(pair as u32, right_ty, FutureEndKind::Readable)
                .is_ok()
        );
        assert!(
            futures
                .entry(pair as u32, wrong_ty, FutureEndKind::Readable)
                .is_err()
        );
        let streams = ComponentStreamTable::default();
        assert_eq!(
            streams
                .intern_type(async_type_fingerprint(&left, 1, false).unwrap())
                .unwrap(),
            streams
                .intern_type(async_type_fingerprint(&right, 2, false).unwrap())
                .unwrap(),
        );
        let resources = context(
            "(component (type $r (resource (rep i32))) (type $own (own $r)) (type (future $own)))",
        );
        assert!(
            async_type_fingerprint(&resources, 2, true)
                .unwrap_err()
                .to_string()
                .contains("resource-bearing")
        );
    }

    #[test]
    fn callback_wait_observes_cancellation_and_epoch_deadlines() {
        for cancel in [false, true] {
            let engine = Engine::default();
            let mut store = engine.new_store();
            if !cancel {
                store.set_epoch_deadline(1);
            }
            let futures = ComponentFutureTable::default();
            let waitables = ComponentWaitableSetTable::default();
            let set = waitables.new_set().unwrap();
            let set = waitables.expose(set).unwrap();
            let callback = AsyncCallback {
                function: FunctionHandle::host(
                    FunctionType {
                        parameters: vec![context_value_type(ComponentContextType::I32); 3],
                        results: vec![context_value_type(ComponentContextType::I32)],
                    },
                    |_| panic!("an empty waitable set cannot deliver a callback event"),
                ),
                streams: ComponentStreamTable::with_signal(futures.signal.clone()),
                futures,
                waitables,
            };
            let (started_tx, started_rx) = mpsc::channel();
            let call = AsyncExecutor::default().execute(store, move |store| {
                started_tx.send(()).unwrap();
                drive_component_callback(&callback, store, &[Value::I32((set << 4) | 2)])
                    .map_err(component_host_trap)
            });
            started_rx.recv_timeout(Duration::from_secs(2)).unwrap();
            if cancel {
                call.cancel();
            } else {
                let _ = engine.increment_epoch();
            }
            let deadline = std::time::Instant::now() + Duration::from_secs(2);
            while !call.is_finished() && std::time::Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(1));
            }
            assert!(call.is_finished(), "callback wait ignored its interrupt");
            let error = call.wait().into_parts().1.unwrap_err().to_string();
            assert!(
                error.contains(if cancel { "cancel" } else { "epoch" }),
                "{error}"
            );
        }
    }

    #[test]
    fn waitable_handles_fit_callback_packing_and_failed_join_preserves_membership() {
        let sets = ComponentWaitableSetTable::default();
        let set = sets.new_set().unwrap();
        assert_eq!(((set << 4) | 2) >> 4, set);
        sets.join(1, set).unwrap();
        assert!(sets.join(1, set + 1).is_err());
        assert_eq!(sets.members(set).unwrap(), vec![1]);
        assert!(future_handle_index(set).is_err());
        assert!(stream_handle_index(set).is_err());
        let future = encode_future_handle(65_535, 0x01ff).unwrap();
        let stream = encode_stream_handle(65_535, 0x01ff).unwrap();
        assert!(future < 1 << 28 && stream < 1 << 28);
        assert_ne!(future, stream);
        assert!(future_handle_index(stream).is_err());
        assert!(stream_handle_index(future).is_err());
    }

    #[test]
    fn composes_a_nested_component_and_aliases_its_instance_export() {
        let engine = Engine::default();
        let bytes = wasmd_text::encode(
            r#"(component
                (component $math
                    (core module $m
                        (func (export "add") (param i32 i32) (result i32)
                            local.get 0 local.get 1 i32.add))
                    (core instance $i (instantiate $m))
                    (alias core export $i "add" (core func $add))
                    (type $t (func (param "left" u32) (param "right" u32) (result u32)))
                    (func $add (type $t) (canon lift (core func $add)))
                    (export "add" (func $add)))
                (instance $math-instance (instantiate $math))
                (alias export $math-instance "add" (func $add))
                (export "add" (func $add)))"#,
        )
        .unwrap();
        let component = engine.compile_component(bytes).unwrap();
        let mut store = engine.new_store();
        let instance = engine
            .instantiate_component(&component, &ComponentLinker::new(), &mut store)
            .unwrap();
        assert_eq!(
            instance
                .invoke(
                    &mut store,
                    "add",
                    &[CanonicalValue::U32(19), CanonicalValue::U32(23)],
                )
                .unwrap(),
            Some(CanonicalValue::U32(42))
        );
    }

    #[test]
    fn passes_a_host_function_through_nested_component_instantiation() {
        let engine = Engine::default();
        let bytes = wasmd_text::encode(
            r#"(component
                (import "increment" (func $increment (param "value" u32) (result u32)))
                (component $worker
                    (import "increment" (func $increment (param "value" u32) (result u32)))
                    (core func $increment-core (canon lower (func $increment)))
                    (core module $m
                        (import "" "increment" (func $increment (param i32) (result i32)))
                        (func (export "run") (result i32)
                            i32.const 41 call $increment))
                    (core instance $i
                        (instantiate $m
                            (with "" (instance
                                (export "increment" (func $increment-core))))))
                    (func (export "run") (result u32)
                        (canon lift (core func $i "run"))))
                (instance $worker-instance
                    (instantiate $worker (with "increment" (func $increment))))
                (alias export $worker-instance "run" (func $run))
                (export "run" (func $run)))"#,
        )
        .unwrap();
        let component = engine.compile_component(bytes).unwrap();
        let mut linker = ComponentLinker::new();
        linker.define_func("increment", |_store, values| match values {
            [CanonicalValue::U32(value)] => Ok(Some(CanonicalValue::U32(value + 1))),
            _ => Err(canonical_message("unexpected host arguments")),
        });
        let mut store = engine.new_store();
        let instance = engine
            .instantiate_component(&component, &linker, &mut store)
            .unwrap();
        assert_eq!(instance.nested_instance_count(), 1);
        assert_eq!(
            instance.invoke(&mut store, "run", &[]).unwrap(),
            Some(CanonicalValue::U32(42))
        );
    }

    #[test]
    fn links_functions_on_a_host_component_instance() {
        let engine = Engine::default();
        let bytes = wasmd_text::encode(
            r#"(component
                (import "wasi:cli/environment@0.2.12" (instance $environment
                    (export "get-arguments" (func (result (list string))))))
                (alias export $environment "get-arguments" (func $get-arguments))
                (export "get-arguments" (func $get-arguments)))"#,
        )
        .unwrap();
        let component = engine.compile_component(bytes).unwrap();
        let mut linker = ComponentLinker::new();
        linker.define_instance_func(
            "wasi:cli/environment@0.2.12",
            "get-arguments",
            |_store, values| {
                assert!(values.is_empty());
                Ok(Some(CanonicalValue::List(vec![CanonicalValue::String(
                    "wasmd".into(),
                )])))
            },
        );
        let mut store = engine.new_store();
        let instance = engine
            .instantiate_component(&component, &linker, &mut store)
            .unwrap();
        assert_eq!(
            instance.invoke(&mut store, "get-arguments", &[]).unwrap(),
            Some(CanonicalValue::List(vec![CanonicalValue::String(
                "wasmd".into()
            )]))
        );
    }

    #[test]
    fn resolves_a_lexically_captured_outer_core_module() {
        let engine = Engine::default();
        let bytes = wasmd_text::encode(
            r#"(component
                (core module $answer-module
                    (func (export "answer") (result i32) i32.const 42))
                (component $answer-component
                    (alias outer 1 $answer-module (core module $captured))
                    (core instance $i (instantiate $captured))
                    (func (export "answer") (result u32)
                        (canon lift (core func $i "answer"))))
                (instance $answer-instance (instantiate $answer-component))
                (alias export $answer-instance "answer" (func $answer))
                (export "answer" (func $answer)))"#,
        )
        .unwrap();
        let component = engine.compile_component(bytes).unwrap();
        let mut store = engine.new_store();
        let instance = engine
            .instantiate_component(&component, &ComponentLinker::new(), &mut store)
            .unwrap();
        assert_eq!(
            instance.invoke(&mut store, "answer", &[]).unwrap(),
            Some(CanonicalValue::U32(42))
        );
    }

    #[test]
    fn binds_component_exports_to_a_wit_world_structurally() {
        let engine = Engine::default();
        let bytes = wasmd_text::encode(
            r#"(component
                (core module $m
                    (func (export "add") (param i32 i32) (result i32)
                        local.get 0 local.get 1 i32.add))
                (core instance $i (instantiate $m))
                (alias core export $i "add" (core func $add))
                (type $t (func (param "left" u32) (param "right" u32) (result u32)))
                (func $add (type $t) (canon lift (core func $add)))
                (export "add" (func $add)))"#,
        )
        .unwrap();
        let component = engine.compile_component(bytes).unwrap();
        let wit = engine
            .parse_wit(
                "calculator.wit",
                "package test:math; world calculator { export add: func(left: u32, right: u32) -> u32; }",
            )
            .unwrap();
        let binding = engine
            .bind_component_world(&component, &wit, "calculator")
            .unwrap();
        assert_eq!(binding.world, "test:math/calculator");
        assert_eq!(binding.exports[0].name, "add");

        let incompatible = engine
            .parse_wit(
                "bad.wit",
                "package test:bad; world calculator { export add: func(left: u64, right: u64) -> u64; }",
            )
            .unwrap();
        assert_eq!(
            engine
                .bind_component_world(&component, &incompatible, "calculator")
                .unwrap_err()
                .kind(),
            ComponentExecutionErrorKind::Link
        );
    }

    #[test]
    fn resource_handles_are_generational_and_borrows_are_scoped() {
        let table = ComponentResourceTable::new(8);
        let owner = table.insert_owned(3, 99).unwrap();
        let scope = table.begin_scope().unwrap();
        let borrowed = table.borrow(owner, scope).unwrap();
        assert_eq!(table.representation(3, borrowed).unwrap(), 99);
        assert_eq!(
            table.remove_owned(3, owner).unwrap_err().kind(),
            ComponentExecutionErrorKind::Resource
        );
        table.end_scope(scope).unwrap();
        assert_eq!(
            table.representation(3, borrowed).unwrap_err().kind(),
            ComponentExecutionErrorKind::Resource
        );
        assert_eq!(table.remove_owned(3, owner).unwrap(), 99);
        let replacement = table.insert_owned(3, 100).unwrap();
        assert_ne!(owner, replacement);

        let bounded = ComponentResourceTable::new(1);
        bounded.insert_owned(1, 7).unwrap();
        assert_eq!(
            bounded.insert_owned(1, 8).unwrap_err().kind(),
            ComponentExecutionErrorKind::Resource
        );
    }

    #[test]
    fn sdk_lowering_preserves_the_calling_module_memory() {
        let engine = Engine::default();
        let bytes = wasmd_text::encode(
            r#"(component
                (import "wasmd:guest/test@1.0.0" (instance $sdk
                    (export "read" (func (param "ptr" u32) (result s32)))))
                (alias export $sdk "read" (func $read))
                (core func $read-core (canon lower (func $read)))
                (core module $m
                    (import "" "read" (func $read (param i32) (result i32)))
                    (memory 1)
                    (data (i32.const 8) "*")
                    (func (export "run") (result i32)
                        i32.const 8 call $read))
                (core instance $i
                    (instantiate $m
                        (with "" (instance (export "read" (func $read-core))))))
                (func (export "run") (result u32)
                    (canon lift (core func $i "run")))
                (export "direct" (func $read)))"#,
        )
        .unwrap();
        let component = engine.compile_component(bytes).unwrap();
        let word = ValueType::Number(NumberType::I32);
        let read = FunctionHandle::host_with_caller(
            FunctionType {
                parameters: vec![word],
                results: vec![word],
            },
            |caller, values| {
                let mut bytes = [0];
                caller
                    .memory(0)
                    .unwrap()
                    .read(expect_i32(values.first())? as usize, &mut bytes)?;
                Ok(vec![Value::I32(bytes[0].into())])
            },
        );
        let mut core = Linker::new();
        core.define("sdk", "read", Extern::Function(read));
        let mut linker = ComponentLinker::new();
        linker.define_lowered_instance_func(
            "wasmd:guest/test@1.0.0",
            "read",
            core.get_func("sdk", "read").unwrap(),
        );
        let mut store = engine.new_store();
        let instance = engine
            .instantiate_component(&component, &linker, &mut store)
            .unwrap();
        assert_eq!(
            instance.invoke(&mut store, "run", &[]).unwrap(),
            Some(CanonicalValue::U32(42))
        );
        let error = instance
            .invoke(&mut store, "direct", &[CanonicalValue::U32(8)])
            .unwrap_err();
        assert_eq!(error.kind(), ComponentExecutionErrorKind::Unsupported);
    }

    #[test]
    fn sdk_lowering_rejects_unrelated_interfaces_and_incompatible_types() {
        let engine = Engine::default();
        for (namespace, signature) in [
            ("other:guest/test@1.0.0", "(param \"ptr\" u32)"),
            ("wasmd:guest/test@1.0.0", "(param \"ptr\" bool)"),
            ("wasmd:guest/test@1.0.0", "(param \"ptr\" u32) (result u32)"),
            ("wasmd:guest/test@1.0.0", "async (param \"ptr\" u32)"),
        ] {
            let bytes = wasmd_text::encode(&format!(
                r#"(component (import "{namespace}" (instance (export "read" (func {signature})))))"#
            ))
            .unwrap();
            let component = engine.compile_component(bytes).unwrap();
            let mut linker = ComponentLinker::new();
            let read = FunctionHandle::host(
                FunctionType {
                    parameters: vec![ValueType::Number(NumberType::I32)],
                    results: vec![],
                },
                |_| Ok(vec![]),
            );
            linker.define_lowered_instance_func(namespace, "read", read);
            let error = engine
                .instantiate_component(&component, &linker, &mut engine.new_store())
                .unwrap_err();
            assert_eq!(error.kind(), ComponentExecutionErrorKind::Link);
        }
    }

    #[test]
    fn lowering_wires_a_host_component_import_into_a_core_module() {
        let engine = Engine::default();
        let bytes = wasmd_text::encode(
            r#"(component
                (import "increment" (func $increment (param "value" u32) (result u32)))
                (core func $increment-core (canon lower (func $increment)))
                (core module $m
                    (import "" "increment" (func $increment (param i32) (result i32)))
                    (func (export "run") (result i32)
                        i32.const 41 call $increment))
                (core instance $i
                    (instantiate $m
                        (with "" (instance (export "increment" (func $increment-core))))))
                (func (export "run") (result u32)
                    (canon lift (core func $i "run"))))"#,
        )
        .unwrap();
        let component = engine.compile_component(bytes).unwrap();
        let mut linker = ComponentLinker::new();
        linker.define_func("increment", |_store, values| match values {
            [CanonicalValue::U32(value)] => Ok(Some(CanonicalValue::U32(value + 1))),
            _ => Err(canonical_message("unexpected host arguments")),
        });
        let mut store = engine.new_store();
        let instance = engine
            .instantiate_component(&component, &linker, &mut store)
            .unwrap();
        assert_eq!(
            instance.invoke(&mut store, "run", &[]).unwrap(),
            Some(CanonicalValue::U32(42))
        );
    }

    #[test]
    fn synchronous_reentry_restores_context_and_tracks_each_post_return() {
        use std::sync::OnceLock;
        let engine = Engine::default();
        let source = r#"(component
          (import "again" (func $again))
          (canon lower (func $again) (core func $again))
          (canon context.get i32 0 (core func $get))
          (canon context.set i32 0 (core func $set))
          (core module $m
            (import "" "again" (func $again))
            (import "" "get" (func $get (result i32)))
            (import "" "set" (func $set (param i32)))
            (func (export "run") (param $n i32) (result i32)
              (if (call $get) (then unreachable))
              (call $set (local.get $n))
              (if (local.get $n) (then (call $again)))
              (call $get))
            (func (export "post") (param $n i32)
              (if (i32.ne (local.get $n) (call $get)) (then unreachable))))
          (core instance $m (instantiate $m (with "" (instance
            (export "again" (func $again)) (export "get" (func $get)) (export "set" (func $set))))))
          (func (export "run") (param "n" u32) (result u32)
            (canon lift (core func $m "run") (post-return (func $m "post")))))"#;
        let component = engine
            .compile_component(wasmd_text::encode(source).unwrap())
            .unwrap();
        let function = Arc::new(OnceLock::<ComponentFunc>::new());
        let nested_call = Arc::new(Mutex::new(None::<ComponentCall>));
        let mut linker = ComponentLinker::new();
        let reenter = Arc::downgrade(&function);
        let nested = nested_call.clone();
        linker.define_func("again", move |store, _| {
            let reenter = reenter.upgrade().unwrap();
            let function = reenter.get().unwrap();
            let input = [CanonicalValue::U32(0)];
            assert!(
                function
                    .call(&mut Store::default(), &input)
                    .unwrap_err()
                    .message()
                    .contains("already active")
            );
            *nested.lock().unwrap() = Some(function.call(store, &input)?);
            Ok(None)
        });
        let mut store = engine.new_store();
        let instance = engine
            .instantiate_component(&component, &linker, &mut store)
            .unwrap();
        function.set(instance.get_func("run").unwrap()).unwrap();
        let function = function.get().unwrap();
        let outer = function
            .call(&mut store, &[CanonicalValue::U32(7)])
            .unwrap();
        assert_eq!(
            outer.finish(&mut store).unwrap(),
            Some(CanonicalValue::U32(7))
        );
        assert!(
            function
                .call(&mut store, &[CanonicalValue::U32(0)])
                .unwrap_err()
                .message()
                .contains("post-return")
        );
        let nested = nested_call.lock().unwrap().take().unwrap();
        assert_eq!(
            nested.finish(&mut store).unwrap(),
            Some(CanonicalValue::U32(0))
        );
        assert_eq!(
            instance
                .invoke(&mut store, "run", &[CanonicalValue::U32(0)])
                .unwrap(),
            Some(CanonicalValue::U32(0))
        );
    }

    #[test]
    fn async_component_export_suspends_blocks_reentry_and_resumes() {
        let engine = Engine::default();
        let component = async_lowering_component(&engine);
        let signal = AsyncHostSignal::default();
        let (pending_tx, pending_rx) = mpsc::channel();
        let linker = async_component_linker(signal.clone(), pending_tx);
        let mut store = engine.new_store();
        let instance = engine
            .instantiate_component(&component, &linker, &mut store)
            .unwrap();
        let function = instance.get_func("run").unwrap();
        let call = instance
            .invoke_async(&AsyncExecutor::default(), store, "run", Vec::new())
            .unwrap();
        pending_rx.recv().unwrap();
        assert!(!call.is_finished());
        let mut competing_store = engine.new_store();
        let reentry = function.call(&mut competing_store, &[]).unwrap_err();
        assert_eq!(reentry.kind(), ComponentExecutionErrorKind::PostReturn);
        assert!(reentry.message().contains("already active"));

        signal.complete();
        let (mut store, result) = block_on(call).into_parts();
        assert_eq!(result, Ok(Some(CanonicalValue::U32(42))));
        assert_eq!(store.cooperative_yield_interval(), None);
        assert!(
            instance
                .invoke(&mut store, "run", &[])
                .unwrap_err()
                .message()
                .contains(&Trap::AsyncRequired.to_string())
        );
    }

    #[test]
    fn queued_async_component_call_reserves_before_worker_execution() {
        let engine = Engine::default();
        let bytes = wasmd_text::encode(
            r#"(component
                (core module $m (func (export "answer") (result i32) i32.const 42))
                (core instance $i (instantiate $m))
                (func (export "answer") (result u32)
                    (canon lift (core func $i "answer"))))"#,
        )
        .unwrap();
        let component = engine.compile_component(bytes).unwrap();
        let mut store = engine.new_store();
        let instance = engine
            .instantiate_component(&component, &ComponentLinker::new(), &mut store)
            .unwrap();
        let function = instance.get_func("answer").unwrap();
        let executor = AsyncExecutor::new(wasmd_runtime::AsyncConfig {
            worker_threads: NonZeroUsize::new(1).unwrap(),
            cooperative_yield_interval: NonZeroU64::new(10).unwrap(),
            cancel_on_drop: true,
        });
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let blocker = executor.execute(Store::default(), move |_| {
            started_tx.send(()).unwrap();
            release_rx.recv().unwrap();
            Ok(())
        });
        started_rx.recv().unwrap();
        let call = function.call_async(&executor, store, Vec::new()).unwrap();
        let mut competing_store = engine.new_store();
        assert!(
            function
                .call(&mut competing_store, &[])
                .unwrap_err()
                .message()
                .contains("already active")
        );
        let (recovered_store, rejected) = function
            .call_async(&executor, competing_store, Vec::new())
            .unwrap_err()
            .into_parts();
        assert!(rejected.message().contains("already active"));
        assert_eq!(recovered_store.cooperative_yield_interval(), None);
        release_tx.send(()).unwrap();
        assert_eq!(blocker.wait().result(), &Ok(()));
        assert_eq!(call.wait().result(), &Ok(Some(CanonicalValue::U32(42))));
    }

    #[test]
    fn cancelled_async_component_call_releases_its_call_state() {
        let engine = Engine::default();
        let component = async_lowering_component(&engine);
        let signal = AsyncHostSignal::default();
        let (pending_tx, pending_rx) = mpsc::channel();
        let linker = async_component_linker(signal.clone(), pending_tx);
        let mut store = engine.new_store();
        let instance = engine
            .instantiate_component(&component, &linker, &mut store)
            .unwrap();
        let call = instance
            .invoke_async(&AsyncExecutor::default(), store, "run", Vec::new())
            .unwrap();
        pending_rx.recv().unwrap();
        call.cancel();
        let (mut store, result) = call.wait().into_parts();
        let error = result.unwrap_err();
        assert_eq!(error.kind(), ComponentExecutionErrorKind::Core);
        assert!(error.message().contains("execution cancelled"));

        store.reset_cancellation();
        signal.complete();
        assert!(
            instance
                .invoke(&mut store, "run", &[])
                .unwrap_err()
                .message()
                .contains("cannot enter component instance")
        );
        let instance = engine
            .instantiate_component(&component, &linker, &mut store)
            .unwrap();
        assert_eq!(
            instance
                .invoke_async(&AsyncExecutor::default(), store, "run", Vec::new())
                .unwrap()
                .wait()
                .result(),
            &Ok(Some(CanonicalValue::U32(42)))
        );
    }

    #[test]
    fn missing_async_component_export_returns_the_unscheduled_store() {
        let engine = Engine::default();
        let bytes = wasmd_text::encode("(component)").unwrap();
        let component = engine.compile_component(bytes).unwrap();
        let mut store = engine.new_store();
        let cancellation = store.cancellation_handle();
        let instance = engine
            .instantiate_component(&component, &ComponentLinker::new(), &mut store)
            .unwrap();
        let (store, error) = instance
            .invoke_async(&AsyncExecutor::default(), store, "missing", Vec::new())
            .unwrap_err()
            .into_parts();
        assert_eq!(error.kind(), ComponentExecutionErrorKind::Link);
        cancellation.cancel();
        assert!(store.cancellation_handle().is_cancelled());
    }

    #[test]
    fn async_component_call_completes_post_return_before_reuse() {
        let engine = Engine::default();
        let bytes = wasmd_text::encode(
            r#"(component
                (core module $m
                    (func (export "answer") (result i32) i32.const 42)
                    (func (export "post") (param i32)))
                (core instance $i (instantiate $m))
                (func (export "answer") (result u32)
                    (canon lift (core func $i "answer")
                        (post-return (core func $i "post")))))"#,
        )
        .unwrap();
        let component = engine.compile_component(bytes).unwrap();
        let mut store = engine.new_store();
        let instance = engine
            .instantiate_component(&component, &ComponentLinker::new(), &mut store)
            .unwrap();
        let (mut store, result) = instance
            .invoke_async(&AsyncExecutor::default(), store, "answer", Vec::new())
            .unwrap()
            .wait()
            .into_parts();
        assert_eq!(result, Ok(Some(CanonicalValue::U32(42))));
        assert_eq!(
            instance.invoke(&mut store, "answer", &[]).unwrap(),
            Some(CanonicalValue::U32(42))
        );
    }

    #[test]
    fn async_component_callback_panic_releases_activation_and_scope() {
        let engine = Engine::default();
        let component = async_lowering_component(&engine);
        let mut linker = ComponentLinker::new();
        linker.define_func("increment", |_store, _values| {
            panic!("component host panic")
        });
        let mut store = engine.new_store();
        let instance = engine
            .instantiate_component(&component, &linker, &mut store)
            .unwrap();
        let (store, first) = instance
            .invoke_async(&AsyncExecutor::default(), store, "run", Vec::new())
            .unwrap()
            .wait()
            .into_parts();
        assert_eq!(first.unwrap_err().kind(), ComponentExecutionErrorKind::Core);
        let second = instance
            .invoke_async(&AsyncExecutor::default(), store, "run", Vec::new())
            .expect("panic cleanup must release the active call state")
            .wait();
        assert_eq!(
            second.result().as_ref().unwrap_err().kind(),
            ComponentExecutionErrorKind::Core
        );
    }

    #[test]
    fn trapping_post_return_releases_call_state_but_poisons_instance() {
        let engine = Engine::default();
        let bytes = wasmd_text::encode(
            r#"(component
                (core module $m
                    (func (export "answer") (result i32) i32.const 42)
                    (func (export "post") (param i32) unreachable))
                (core instance $i (instantiate $m))
                (func (export "answer") (result u32)
                    (canon lift (core func $i "answer")
                        (post-return (core func $i "post")))))"#,
        )
        .unwrap();
        let component = engine.compile_component(bytes).unwrap();
        let mut store = engine.new_store();
        let instance = engine
            .instantiate_component(&component, &ComponentLinker::new(), &mut store)
            .unwrap();
        let (store, first) = instance
            .invoke_async(&AsyncExecutor::default(), store, "answer", Vec::new())
            .unwrap()
            .wait()
            .into_parts();
        assert_eq!(first.unwrap_err().kind(), ComponentExecutionErrorKind::Core);
        let second = instance
            .invoke_async(&AsyncExecutor::default(), store, "answer", Vec::new())
            .expect("post-return trap cleanup must release pending state")
            .wait();
        assert_eq!(
            second.result().as_ref().unwrap_err().kind(),
            ComponentExecutionErrorKind::Core
        );
        assert!(
            second
                .result()
                .as_ref()
                .unwrap_err()
                .message()
                .contains("cannot enter component instance")
        );
    }

    fn canonical_future_component(engine: &Engine) -> Component {
        let bytes = wasmd_text::encode(
            r#"(component
                (core module $Memory (memory (export "mem") 1))
                (core instance $memory (instantiate $Memory))
                (core module $m
                    (import "" "mem" (memory 1))
                    (import "" "future.new" (func $future.new (result i64)))
                    (import "" "future.read" (func $future.read (param i32 i32) (result i32)))
                    (import "" "future.write" (func $future.write (param i32 i32) (result i32)))
                    (import "" "future.cancel-read" (func $future.cancel-read (param i32) (result i32)))
                    (import "" "future.cancel-write" (func $future.cancel-write (param i32) (result i32)))
                    (import "" "future.drop-readable" (func $future.drop-readable (param i32)))
                    (import "" "future.drop-writable" (func $future.drop-writable (param i32)))

                    (func (export "roundtrip") (result i32)
                        (local $pair i64) (local $read i32) (local $write i32)
                        (local.set $pair (call $future.new))
                        (local.set $read (i32.wrap_i64 (local.get $pair)))
                        (local.set $write
                            (i32.wrap_i64 (i64.shr_u (local.get $pair) (i64.const 32))))
                        (i32.store (i32.const 0) (i32.const 42))
                        (if (i32.ne
                                (call $future.write (local.get $write) (i32.const 0))
                                (i32.const -1))
                            (then unreachable))
                        (if (i32.ne
                                (call $future.read (local.get $read) (i32.const 4))
                                (i32.const 0))
                            (then unreachable))
                        (if (call $future.cancel-write (local.get $write)) (then unreachable))
                        (call $future.drop-readable (local.get $read))
                        (call $future.drop-writable (local.get $write))
                        (i32.load (i32.const 4)))

                    (func (export "cancel") (result i32)
                        (local $pair i64) (local $read i32) (local $write i32)
                        (local.set $pair (call $future.new))
                        (local.set $read (i32.wrap_i64 (local.get $pair)))
                        (local.set $write
                            (i32.wrap_i64 (i64.shr_u (local.get $pair) (i64.const 32))))
                        (if (i32.ne
                                (call $future.read (local.get $read) (i32.const 8))
                                (i32.const -1))
                            (then unreachable))
                        (if (i32.ne
                                (call $future.cancel-read (local.get $read))
                                (i32.const 2))
                            (then unreachable))
                        (call $future.drop-readable (local.get $read))
                        (if (i32.ne
                                (call $future.write (local.get $write) (i32.const 0))
                                (i32.const 1))
                            (then unreachable))
                        (call $future.drop-writable (local.get $write))
                        (i32.const 43)))
                (type $FT (future u32))
                (canon future.new $FT (core func $future.new))
                (canon future.read $FT async
                    (memory (core memory $memory "mem")) (core func $future.read))
                (canon future.write $FT async
                    (memory (core memory $memory "mem")) (core func $future.write))
                (canon future.cancel-read $FT (core func $future.cancel-read))
                (canon future.cancel-write $FT (core func $future.cancel-write))
                (canon future.drop-readable $FT (core func $future.drop-readable))
                (canon future.drop-writable $FT (core func $future.drop-writable))
                (core instance $i (instantiate $m (with "" (instance
                    (export "mem" (memory $memory "mem"))
                    (export "future.new" (func $future.new))
                    (export "future.read" (func $future.read))
                    (export "future.write" (func $future.write))
                    (export "future.cancel-read" (func $future.cancel-read))
                    (export "future.cancel-write" (func $future.cancel-write))
                    (export "future.drop-readable" (func $future.drop-readable))
                    (export "future.drop-writable" (func $future.drop-writable))))))
                (func (export "roundtrip") (result u32)
                    (canon lift (core func $i "roundtrip")))
                (func (export "cancel") (result u32)
                    (canon lift (core func $i "cancel"))))"#,
        )
        .unwrap();
        engine.compile_component(bytes).unwrap()
    }

    #[test]
    fn canonical_future_rendezvous_transfers_one_typed_value() {
        let engine = Engine::default();
        let component = canonical_future_component(&engine);
        let mut store = engine.new_store();
        let instance = engine
            .instantiate_component(&component, &ComponentLinker::new(), &mut store)
            .unwrap();
        assert_eq!(
            instance.invoke(&mut store, "roundtrip", &[]).unwrap(),
            Some(CanonicalValue::U32(42))
        );
        assert_eq!(instance.futures().live_handle_count().unwrap(), 0);
    }

    #[test]
    fn canonical_future_cancel_and_drop_enforce_endpoint_lifecycle() {
        let engine = Engine::default();
        let component = canonical_future_component(&engine);
        let mut store = engine.new_store();
        let instance = engine
            .instantiate_component(&component, &ComponentLinker::new(), &mut store)
            .unwrap();
        assert_eq!(
            instance.invoke(&mut store, "cancel", &[]).unwrap(),
            Some(CanonicalValue::U32(43))
        );
        assert_eq!(instance.futures().live_handle_count().unwrap(), 0);
    }

    #[test]
    fn canonical_future_transfers_dynamic_string_payloads_with_realloc() {
        let engine = Engine::default();
        let bytes = wasmd_text::encode(
            r#"(component
                (component $Reader
                    (canon context.get i32 1 (core func $get))
                    (canon context.set i32 1 (core func $set))
                    (core instance $tls (export "get" (func $get)) (export "set" (func $set)))
                    (core module $Memory
                        (import "" "get" (func $get (result i32)))
                        (import "" "set" (func $set (param i32)))
                        (memory (export "mem") 1)
                        (func (export "realloc") (param i32 i32 i32 i32) (result i32)
                            (if (call $get) (then unreachable))
                            (call $set (i32.const 99))
                            (i32.const 256)))
                    (core instance $memory (instantiate $Memory (with "" (instance $tls))))
                    (type $FT (future string))
                    (canon future.read $FT (memory (core memory $memory "mem"))
                        (realloc (core func $memory "realloc")) (core func $read))
                    (canon future.drop-readable $FT (core func $drop))
                    (core module $ReaderCore
                        (import "tls" "get" (func $get (result i32)))
                        (import "tls" "set" (func $set (param i32)))
                        (import "" "read" (func $read (param i32 i32) (result i32)))
                        (import "" "drop" (func $drop (param i32)))
                        (func (export "run") (param i32) (result i32)
                            (call $set (i32.const 42))
                            (if (call $read (local.get 0) (i32.const 16)) (then unreachable))
                            (if (i32.ne (call $get) (i32.const 42)) (then unreachable))
                            (call $drop (local.get 0))
                            (i32.const 16)))
                    (core instance $reader (instantiate $ReaderCore (with "tls" (instance $tls)) (with "" (instance
                        (export "read" (func $read)) (export "drop" (func $drop))))))
                    (func (export "read") (param "value" $FT) (result string)
                        (canon lift (core func $reader "run") (memory (core memory $memory "mem"))
                            (realloc (core func $memory "realloc")))))
                (instance $reader (instantiate $Reader))
                (core module $Memory
                    (memory (export "mem") 1)
                    (data (i32.const 100) "hello"))
                (core instance $memory (instantiate $Memory))
                (core module $Alloc
                    (import "" "mem" (memory 1))
                    (global $heap (mut i32) (i32.const 256))
                    (func (export "realloc") (param i32 i32 i32 i32) (result i32)
                        (local $result i32)
                        (local.set $result (global.get $heap))
                        (global.set $heap (i32.add (global.get $heap) (local.get 3)))
                        (local.get $result)))
                (core instance $alloc (instantiate $Alloc
                    (with "" (instance (export "mem" (memory $memory "mem"))))))
                (core module $m
                    (import "" "mem" (memory 1))
                    (import "" "future.new" (func $future.new (result i64)))
                    (import "" "future.read" (func $future.read (param i32 i32)))
                    (import "" "future.write" (func $future.write (param i32 i32) (result i32)))
                    (import "" "future.cancel-write" (func $future.cancel-write (param i32) (result i32)))
                    (import "" "future.drop-readable" (func $future.drop-readable (param i32)))
                    (import "" "future.drop-writable" (func $future.drop-writable (param i32)))
                    (func (export "run") (result i32)
                        (local $pair i64) (local $read i32) (local $write i32) (local $result i32)
                        (local.set $pair (call $future.new))
                        (local.set $read (i32.wrap_i64 (local.get $pair)))
                        (local.set $write
                            (i32.wrap_i64 (i64.shr_u (local.get $pair) (i64.const 32))))
                        (i32.store (i32.const 0) (i32.const 100))
                        (i32.store (i32.const 4) (i32.const 5))
                        (drop (call $future.write (local.get $write) (i32.const 0)))
                        (call $future.read (local.get $read) (i32.const 8))
                        (if (i32.ne (i32.load (i32.const 12)) (i32.const 5))
                            (then unreachable))
                        (local.set $result (i32.load8_u (i32.load (i32.const 8))))
                        (if (call $future.cancel-write (local.get $write)) (then unreachable))
                        (call $future.drop-writable (local.get $write))
                        (local.get $result)))
                (type $FT (future string))
                (canon future.new $FT (core func $future.new))
                (canon lower (func $reader "read") string-encoding=utf8
                    (memory (core memory $memory "mem"))
                    (realloc (core func $alloc "realloc"))
                    (core func $future.read))
                (canon future.write $FT async string-encoding=utf8
                    (memory (core memory $memory "mem")) (core func $future.write))
                (canon future.cancel-write $FT (core func $future.cancel-write))
                (canon future.drop-readable $FT (core func $future.drop-readable))
                (canon future.drop-writable $FT (core func $future.drop-writable))
                (core instance $i (instantiate $m (with "" (instance
                    (export "mem" (memory $memory "mem"))
                    (export "future.new" (func $future.new))
                    (export "future.read" (func $future.read))
                    (export "future.write" (func $future.write))
                    (export "future.cancel-write" (func $future.cancel-write))
                    (export "future.drop-readable" (func $future.drop-readable))
                    (export "future.drop-writable" (func $future.drop-writable))))))
                (func (export "run") (result u32)
                    (canon lift (core func $i "run"))))"#,
        )
        .unwrap();
        let component = engine.compile_component(bytes).unwrap();
        let mut store = engine.new_store();
        let instance = engine
            .instantiate_component(&component, &ComponentLinker::new(), &mut store)
            .unwrap();
        assert_eq!(
            instance.invoke(&mut store, "run", &[]).unwrap(),
            Some(CanonicalValue::U32(u32::from(b'h')))
        );
        assert_eq!(instance.futures().live_handle_count().unwrap(), 0);
    }

    #[test]
    fn future_completion_keeps_buffer_busy_until_event_delivery() {
        for cancel in [false, true] {
            let futures = ComponentFutureTable::default();
            let pair = futures.new_pair(0).unwrap();
            let readable = pair as u32;
            let writable = (pair >> 32) as u32;
            let mut store = Store::default();
            assert_eq!(
                futures.write(&mut store, writable, 0, None, true).unwrap(),
                ComponentFutureStatus::Blocked
            );
            futures
                .drop_end(readable, 0, FutureEndKind::Readable)
                .unwrap();
            assert!(
                futures
                    .drop_end(writable, 0, FutureEndKind::Writable)
                    .unwrap_err()
                    .to_string()
                    .contains("while copying")
            );
            assert!(
                futures
                    .write(&mut store, writable, 0, None, true)
                    .unwrap_err()
                    .to_string()
                    .contains("concurrent operations")
            );
            if cancel {
                assert_eq!(
                    futures
                        .cancel(writable, 0, FutureEndKind::Writable)
                        .unwrap(),
                    ComponentFutureStatus::Dropped
                );
            } else {
                assert_eq!(
                    futures.take_ready(writable).unwrap(),
                    Some(ComponentFutureStatus::Dropped)
                );
            }
            assert!(futures.take_ready(writable).unwrap().is_none());
            futures
                .drop_end(writable, 0, FutureEndKind::Writable)
                .unwrap();
            assert_eq!(futures.live_handle_count().unwrap(), 0);
        }
    }

    #[test]
    fn canonical_future_events_and_generations_reject_stale_endpoints() {
        let futures = ComponentFutureTable::default();
        let pair = futures.new_pair(0).unwrap();
        let readable = pair as u32;
        let writable = (pair >> 32) as u32;
        let mut store = Store::default();
        assert_eq!(
            futures.write(&mut store, writable, 0, None, true).unwrap(),
            ComponentFutureStatus::Blocked
        );
        futures
            .drop_end(readable, 0, FutureEndKind::Readable)
            .unwrap();
        assert_eq!(
            futures.take_ready(writable).unwrap(),
            Some(ComponentFutureStatus::Dropped)
        );
        futures
            .drop_end(writable, 0, FutureEndKind::Writable)
            .unwrap();
        assert_eq!(futures.live_handle_count().unwrap(), 0);

        let replacement = futures.new_pair(0).unwrap();
        assert_ne!(replacement as u32, readable);
        assert!(futures.entry_any(readable).is_err());
        assert!(futures.entry_any(writable).is_err());
    }

    #[test]
    fn canonical_stream_backpressure_and_waitable_poll_deliver_progress() {
        let engine = Engine::default();
        let bytes = wasmd_text::encode(
            r#"(component
                (core module $Memory (memory (export "mem") 1))
                (core instance $memory (instantiate $Memory))
                (core module $m
                    (import "" "mem" (memory 1))
                    (import "" "stream.new" (func $new (result i64)))
                    (import "" "stream.read" (func $read (param i32 i32 i32) (result i32)))
                    (import "" "stream.write" (func $write (param i32 i32 i32) (result i32)))
                    (import "" "stream.drop-readable" (func $drop-r (param i32)))
                    (import "" "stream.drop-writable" (func $drop-w (param i32)))
                    (import "" "set.new" (func $set-new (result i32)))
                    (import "" "set.wait" (func $wait (param i32 i32) (result i32)))
                    (import "" "set.poll" (func $poll (param i32 i32) (result i32)))
                    (import "" "set.drop" (func $set-drop (param i32)))
                    (import "" "join" (func $join (param i32 i32)))
                    (func (export "run") (result i32)
                        (local $pair i64) (local $r i32) (local $w i32) (local $set i32)
                        (local.set $pair (call $new))
                        (local.set $r (i32.wrap_i64 (local.get $pair)))
                        (local.set $w (i32.wrap_i64 (i64.shr_u (local.get $pair) (i64.const 32))))
                        (i32.store (i32.const 0) (i32.const 11))
                        (i32.store (i32.const 4) (i32.const 22))
                        (i32.store (i32.const 8) (i32.const 33))
                        (if (i32.ne (call $write (local.get $w) (i32.const 0) (i32.const 3)) (i32.const -1)) (then unreachable))
                        (local.set $set (call $set-new))
                        (call $join (local.get $w) (local.get $set))
                        (if (i32.ne (call $read (local.get $r) (i32.const 16) (i32.const 2)) (i32.const 32)) (then unreachable))
                        (if (i32.ne (call $wait (local.get $set) (i32.const 32)) (i32.const 3)) (then unreachable))
                        (if (i32.ne (i32.load (i32.const 32)) (local.get $w)) (then unreachable))
                        (if (i32.ne (i32.load (i32.const 36)) (i32.const 32)) (then unreachable))
                        (if (call $poll (local.get $set) (i32.const 32)) (then unreachable))
                        (call $join (local.get $w) (i32.const 0))
                        (call $set-drop (local.get $set))
                        (call $drop-r (local.get $r))
                        (call $drop-w (local.get $w))
                        (i32.add (i32.load (i32.const 16)) (i32.load (i32.const 20)))))
                (type $S (stream u32))
                (canon stream.new $S (core func $new))
                (canon stream.read $S async (memory (core memory $memory "mem")) (core func $read))
                (canon stream.write $S async (memory (core memory $memory "mem")) (core func $write))
                (canon stream.drop-readable $S (core func $drop-r))
                (canon stream.drop-writable $S (core func $drop-w))
                (canon waitable-set.new (core func $set-new))
                (canon waitable-set.wait (memory (core memory $memory "mem")) (core func $wait))
                (canon waitable-set.poll (memory (core memory $memory "mem")) (core func $poll))
                (canon waitable-set.drop (core func $set-drop))
                (canon waitable.join (core func $join))
                (core instance $i (instantiate $m (with "" (instance
                    (export "mem" (memory $memory "mem"))
                    (export "stream.new" (func $new))
                    (export "stream.read" (func $read))
                    (export "stream.write" (func $write))
                    (export "stream.drop-readable" (func $drop-r))
                    (export "stream.drop-writable" (func $drop-w))
                    (export "set.new" (func $set-new))
                    (export "set.wait" (func $wait))
                    (export "set.poll" (func $poll))
                    (export "set.drop" (func $set-drop))
                    (export "join" (func $join))))))
                (func (export "run") (result u32) (canon lift (core func $i "run"))))"#,
        ).unwrap();
        let component = engine.compile_component(bytes).unwrap();
        let mut store = engine.new_store();
        let instance = engine
            .instantiate_component(&component, &ComponentLinker::new(), &mut store)
            .unwrap();
        assert_eq!(
            instance.invoke(&mut store, "run", &[]).unwrap(),
            Some(CanonicalValue::U32(33))
        );
        assert_eq!(instance.streams().live_handle_count().unwrap(), 0);
    }

    #[test]
    fn canonical_stream_partial_reads_advance_memory_and_reclaim_on_event_delivery() {
        let engine = Engine::default();
        let component = engine
            .compile_component(
                wasmd_text::encode(include_str!(
                    "../../../examples/component/stream-partial-progress.wat"
                ))
                .unwrap(),
            )
            .unwrap();
        let mut store = engine.new_store();
        let instance = engine
            .instantiate_component(&component, &ComponentLinker::new(), &mut store)
            .unwrap();
        assert_eq!(
            instance.invoke(&mut store, "run", &[]).unwrap(),
            Some(CanonicalValue::U32(42))
        );
        assert_eq!(instance.streams().live_handle_count().unwrap(), 0);
    }

    #[test]
    fn canonical_stream_zero_length_handshake_and_coalesced_progress() {
        let engine = Engine::default();
        let component = engine
            .compile_component(wasmd_text::encode("(component)").unwrap())
            .unwrap();
        let context = Arc::new(TypeContext::new(&component, &[]).unwrap());
        let read = |capacity| PendingStreamRead {
            resources: ComponentResourceTable::default(),
            context: context.clone(),
            options: AdapterOptions {
                config: CanonicalAbiConfig::default(),
                memory: None,
                realloc: None,
                post_return: None,
                callback: None,
                waitables: std::sync::Weak::new(),
                futures: std::sync::Weak::new(),
                streams: std::sync::Weak::new(),
            },
            memory: None,
            pointer: u64::MAX,
            capacity,
            payload: None,
        };
        let mut store = engine.new_store();
        for writer_first in [true, false] {
            let streams = ComponentStreamTable::default();
            let pair = streams.new_pair(0).unwrap();
            let (r, w) = (pair as u32, (pair >> 32) as u32);
            if writer_first {
                assert_eq!(
                    streams.write(&mut store, w, 0, vec![], true).unwrap(),
                    FUTURE_BLOCKED
                );
                assert_eq!(
                    streams.read(&mut store, r, 0, read(0), true).unwrap(),
                    FUTURE_BLOCKED
                );
                assert_eq!(streams.take_ready(w).unwrap(), Some(0));
            } else {
                assert_eq!(
                    streams.read(&mut store, r, 0, read(0), true).unwrap(),
                    FUTURE_BLOCKED
                );
                assert_eq!(streams.write(&mut store, w, 0, vec![], true).unwrap(), 0);
                assert_eq!(streams.take_ready(w).unwrap(), None);
            }
            assert_eq!(streams.take_ready(r).unwrap(), None);
            assert_eq!(
                streams
                    .write(&mut store, w, 0, vec![None; 3], true)
                    .unwrap(),
                FUTURE_BLOCKED
            );
            assert_eq!(streams.take_ready(r).unwrap(), Some(0));
            assert_eq!(streams.read(&mut store, r, 0, read(2), true).unwrap(), 32);
            assert_eq!(streams.read(&mut store, r, 0, read(1), true).unwrap(), 16);
            assert!(streams.write(&mut store, w, 0, vec![], true).is_err());
            assert!(
                streams
                    .drop_end(w, 0, StreamEndKind::Writable)
                    .unwrap_err()
                    .to_string()
                    .contains("busy stream")
            );
            streams.drop_end(r, 0, StreamEndKind::Readable).unwrap();
            assert_eq!(streams.take_ready(w).unwrap(), Some(49)); // DROPPED | (3 << 4)
            assert!(streams.write(&mut store, w, 0, vec![], true).is_err());
            streams.drop_end(w, 0, StreamEndKind::Writable).unwrap();
            assert_eq!(streams.live_handle_count().unwrap(), 0);
        }

        let streams = ComponentStreamTable::default();
        let pair = streams.new_pair(0).unwrap();
        let (r, w) = (pair as u32, (pair >> 32) as u32);
        assert_eq!(
            streams.read(&mut store, r, 0, read(5), true).unwrap(),
            FUTURE_BLOCKED
        );
        assert_eq!(
            streams
                .write(&mut store, w, 0, vec![None; 2], true)
                .unwrap(),
            32
        );
        assert_eq!(
            streams.write(&mut store, w, 0, vec![None], true).unwrap(),
            16
        );
        assert!(streams.drop_end(r, 0, StreamEndKind::Readable).is_err());
        // Cancelling reclaims the buffer and reports all three copied elements.
        assert_eq!(streams.cancel(r, 0, StreamEndKind::Readable).unwrap(), 50);
        assert_eq!(streams.take_ready(r).unwrap(), None);
        assert_eq!(
            streams.write(&mut store, w, 0, vec![None], true).unwrap(),
            FUTURE_BLOCKED
        );
        assert_eq!(streams.read(&mut store, r, 0, read(1), true).unwrap(), 16);
        assert_eq!(streams.take_ready(w).unwrap(), Some(16));
        streams.drop_end(r, 0, StreamEndKind::Readable).unwrap();
        streams.drop_end(w, 0, StreamEndKind::Writable).unwrap();

        let pair = streams.new_pair(0).unwrap();
        let (r, w) = (pair as u32, (pair >> 32) as u32);
        assert_eq!(
            streams
                .write(&mut store, w, 0, vec![None; 2], true)
                .unwrap(),
            FUTURE_BLOCKED
        );
        assert!(streams.host_drain(r, 1).is_err());
        assert_eq!(streams.host_drain(r, 2).unwrap().len(), 2);
        assert_eq!(streams.take_ready(w).unwrap(), Some(33));
        streams.drop_end(w, 0, StreamEndKind::Writable).unwrap();
        assert_eq!(streams.live_handle_count().unwrap(), 0);
    }

    #[test]
    fn idle_stream_drop_is_delivered_once_by_poll_or_copy() {
        let streams = ComponentStreamTable::default();
        let mut store = Store::default();
        for poll in [true, false] {
            let pair = streams.new_pair(0).unwrap();
            let (reader, writer) = (pair as u32, (pair >> 32) as u32);
            streams
                .drop_end(reader, 0, StreamEndKind::Readable)
                .unwrap();
            // An idle drop event does not make the endpoint cancellable.
            assert!(streams.cancel(writer, 0, StreamEndKind::Writable).is_err());
            let dropped = ComponentFutureStatus::Dropped.code();
            if poll {
                assert_eq!(streams.take_ready(writer).unwrap(), Some(dropped));
            } else {
                assert_eq!(
                    streams
                        .write(&mut store, writer, 0, vec![None], true)
                        .unwrap(),
                    dropped,
                );
            }
            assert_eq!(streams.take_ready(writer).unwrap(), None);
            assert!(streams.write(&mut store, writer, 0, vec![], true).is_err());
            streams
                .drop_end(writer, 0, StreamEndKind::Writable)
                .unwrap();
        }
    }

    #[test]
    fn idle_future_drop_must_be_delivered_before_dropping_the_writer() {
        let futures = ComponentFutureTable::default();
        let pair = futures.new_pair(0).unwrap();
        let (reader, writer) = (pair as u32, (pair >> 32) as u32);
        futures
            .drop_end(reader, 0, FutureEndKind::Readable)
            .unwrap();
        assert!(futures.cancel(writer, 0, FutureEndKind::Writable).is_err());
        assert!(
            futures
                .drop_end(writer, 0, FutureEndKind::Writable)
                .is_err()
        );
        assert_eq!(
            futures.take_ready(writer).unwrap(),
            Some(ComponentFutureStatus::Dropped),
        );
        assert_eq!(futures.take_ready(writer).unwrap(), None);
        futures
            .drop_end(writer, 0, FutureEndKind::Writable)
            .unwrap();
    }

    #[test]
    fn canonical_stream_cancel_drop_and_generations_are_deterministic() {
        let streams = ComponentStreamTable::default();
        let mut store = Store::default();
        let pair = streams.new_pair(0).unwrap();
        let readable = pair as u32;
        let writable = (pair >> 32) as u32;
        assert_eq!(
            streams
                .write(&mut store, writable, 0, vec![None, None], true)
                .unwrap(),
            FUTURE_BLOCKED
        );
        assert_eq!(
            streams
                .cancel(writable, 0, StreamEndKind::Writable)
                .unwrap(),
            ComponentFutureStatus::Cancelled.code()
        );
        streams
            .drop_end(writable, 0, StreamEndKind::Writable)
            .unwrap();
        streams
            .drop_end(readable, 0, StreamEndKind::Readable)
            .unwrap();

        let replacement = streams.new_pair(0).unwrap();
        let replacement_readable = replacement as u32;
        let replacement_writable = (replacement >> 32) as u32;
        assert_ne!(replacement_readable, readable);
        assert!(streams.entry_any(readable).is_err());
        assert_eq!(
            streams
                .write(&mut store, replacement_writable, 0, vec![None], true)
                .unwrap(),
            FUTURE_BLOCKED
        );
        streams
            .drop_end(replacement_readable, 0, StreamEndKind::Readable)
            .unwrap();
        assert_eq!(
            streams.take_ready(replacement_writable).unwrap(),
            Some(ComponentFutureStatus::Dropped.code())
        );
        streams
            .drop_end(replacement_writable, 0, StreamEndKind::Writable)
            .unwrap();
        assert_eq!(streams.live_handle_count().unwrap(), 0);
    }

    #[test]
    fn host_owned_readable_stream_closes_when_consumption_fails_or_is_abandoned() {
        let streams = ComponentStreamTable::default();
        for read in [true, false] {
            let handle = streams
                .host_ready(7, vec![Some(CanonicalValue::U8(42))])
                .unwrap();
            let owned = streams.own_readable(handle).unwrap();
            if read {
                assert!(owned.drain(0).is_err());
            } else {
                drop(owned);
            }
            assert_eq!(streams.live_handle_count().unwrap(), 0);
        }
    }

    #[test]
    fn host_ready_streams_preserve_batches_and_enforce_limits() {
        let streams = ComponentStreamTable::default();
        let readable = streams
            .host_ready(
                7,
                vec![
                    Some(CanonicalValue::U8(1)),
                    Some(CanonicalValue::U8(2)),
                    Some(CanonicalValue::U8(3)),
                ],
            )
            .unwrap();
        assert!(streams.host_drain(readable, 2).is_err());
        assert_eq!(
            streams.host_drain(readable, 3).unwrap(),
            vec![
                Some(CanonicalValue::U8(1)),
                Some(CanonicalValue::U8(2)),
                Some(CanonicalValue::U8(3)),
            ]
        );
        assert_eq!(streams.live_handle_count().unwrap(), 0);
    }

    #[test]
    fn host_ready_future_keeps_only_the_readable_endpoint_live() {
        let futures = ComponentFutureTable::default();
        let readable = futures
            .host_ready(9, Some(CanonicalValue::U32(42)))
            .unwrap();
        let entry = futures.entry(readable, 9, FutureEndKind::Readable).unwrap();
        let state = entry.shared.state.lock().unwrap();
        let Some(PendingFutureCopy::Write(value)) = &state.pending else {
            panic!("missing future value");
        };
        assert_eq!(
            value.prefix(1).unwrap(),
            vec![Some(CanonicalValue::U32(42))]
        );
        assert_eq!(futures.live_handle_count().unwrap(), 1);
    }

    #[test]
    fn post_return_blocks_reentry_until_the_call_is_finished() {
        let engine = Engine::default();
        let bytes = wasmd_text::encode(
            r#"(component
                (core module $m
                    (func (export "answer") (result i32) i32.const 42)
                    (func (export "post") (param i32)))
                (core instance $i (instantiate $m))
                (func (export "answer") (result u32)
                    (canon lift (core func $i "answer")
                        (post-return (core func $i "post")))))"#,
        )
        .unwrap();
        let component = engine.compile_component(bytes).unwrap();
        let mut store = engine.new_store();
        let instance = engine
            .instantiate_component(&component, &ComponentLinker::new(), &mut store)
            .unwrap();
        let function = instance.get_func("answer").unwrap();
        let call = function.call(&mut store, &[]).unwrap();
        assert_eq!(call.value(), Some(&CanonicalValue::U32(42)));
        assert!(call.requires_post_return());
        assert_eq!(
            function.call(&mut store, &[]).unwrap_err().kind(),
            ComponentExecutionErrorKind::PostReturn
        );
        assert_eq!(
            call.finish(&mut store).unwrap(),
            Some(CanonicalValue::U32(42))
        );
        function
            .call(&mut store, &[])
            .unwrap()
            .finish(&mut store)
            .unwrap();
    }

    #[test]
    fn strings_round_trip_through_memory_realloc_and_indirect_results() {
        let engine = Engine::default();
        let bytes = wasmd_text::encode(
            r#"(component
                (core module $m
                    (memory (export "memory") 1)
                    (global $heap (mut i32) (i32.const 64))
                    (func (export "realloc") (param i32 i32 i32 i32) (result i32)
                        (local $result i32)
                        global.get $heap local.tee $result
                        local.get 3 i32.add global.set $heap
                        local.get $result)
                    (func (export "echo") (param i32 i32) (result i32)
                        i32.const 0 local.get 0 i32.store
                        i32.const 4 local.get 1 i32.store
                        i32.const 0))
                (core instance $i (instantiate $m))
                (alias core export $i "memory" (core memory $memory))
                (alias core export $i "realloc" (core func $realloc))
                (alias core export $i "echo" (core func $echo))
                (type $echo-type (func (param "value" string) (result string)))
                (func $echo (type $echo-type)
                    (canon lift (core func $echo)
                        string-encoding=utf8
                        (memory $memory)
                        (realloc $realloc)))
                (export "echo" (func $echo)))"#,
        )
        .unwrap();
        let component = engine.compile_component(bytes).unwrap();
        let mut store = engine.new_store();
        let instance = engine
            .instantiate_component(&component, &ComponentLinker::new(), &mut store)
            .unwrap();
        assert_eq!(
            instance
                .invoke(
                    &mut store,
                    "echo",
                    &[CanonicalValue::String("\u{4f60}\u{597d}, component".into())],
                )
                .unwrap(),
            Some(CanonicalValue::String("\u{4f60}\u{597d}, component".into()))
        );
    }
}
