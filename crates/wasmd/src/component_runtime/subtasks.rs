//! Cooperative callback and explicit guest-stack continuations. No Store is cloned.

use super::{
    AdapterOptions, Arc, ComponentExecutionError, ComponentFunctionType, ComponentResourceTable,
    ComponentTaskState, ComponentWaitableSetTable, FunctionHandle, Mutex,
    ResourceTransferDirection, Store, TaskResult, TypeContext, Value, WaitableSetWaitGuard,
    canonical_message, convert_value_to_wit, fingerprint_wit_type, lift_lower_arguments,
    lower_lift_arguments, require_memory, resource_error, store_value, take_waitable_event,
    transfer_resource_value,
};
use std::task::Poll;
use wasmd_runtime::CoreContinuation;

const SUBTASK_TAG: u32 = 0x0c00_0000;
const MAX_SUBTASKS: usize = 65_536;

thread_local! {
    // This is host recursion accounting, not guest task-local state. WAIT can
    // recursively progress other component instances without entering Core.
    static PROGRESS_DEPTH: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

pub(super) struct ProgressDepth;

impl ProgressDepth {
    pub(super) fn enter() -> Result<Self, ComponentExecutionError> {
        PROGRESS_DEPTH.with(|depth| {
            if depth.get() >= 64 {
                return Err(resource_error("subtask scheduler recursion limit exceeded"));
            }
            depth.set(depth.get() + 1);
            Ok(Self)
        })
    }
}

impl Drop for ProgressDepth {
    fn drop(&mut self) {
        PROGRESS_DEPTH.with(|depth| depth.set(depth.get() - 1));
    }
}

// Held across suspension for a blocking cancellation, and across the eager
// cancellation callback for either form. A callback can reenter the caller.
pub(super) struct CancellationWait {
    table: ComponentWaitableSetTable,
    handle: u32,
}

impl Drop for CancellationWait {
    fn drop(&mut self) {
        self.table
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .sync_waiters
            .remove(&self.handle);
    }
}

/// A failed or unwinding guest call must not leave a running placeholder or a
/// waitable membership referring to it. Commit only after the job is restored.
struct SubtaskReservation<'a> {
    table: &'a ComponentWaitableSetTable,
    handle: u32,
    committed: bool,
}

impl Drop for SubtaskReservation<'_> {
    fn drop(&mut self) {
        if !self.committed {
            let removed = {
                let mut inner = self
                    .table
                    .inner
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let removed = inner.subtasks.remove(&self.handle);
                for members in inner.sets.values_mut() {
                    members.retain(|member| *member != self.handle);
                }
                removed
            };
            // Dropping a retained host operation may unregister from this table.
            drop(removed);
        }
    }
}

pub(super) struct NativeAsyncLift {
    pub context: Arc<TypeContext>,
    pub resources: ComponentResourceTable,
    pub function: FunctionHandle,
    pub ty: ComponentFunctionType,
    pub options: AdapterOptions,
    pub task: Arc<Mutex<ComponentTaskState>>,
    pub async_: bool,
}

impl NativeAsyncLift {
    pub(super) fn validate_subtask_signature(&self) -> Result<(), ComponentExecutionError> {
        // Check before lifting arguments: rejecting an unsupported signature must
        // not consume the caller's owned handles or establish unretained loans.
        for ty in self
            .ty
            .params
            .iter()
            .map(|(_, ty)| *ty)
            .chain(self.ty.result)
        {
            fingerprint_wit_type(
                &self.context,
                convert_value_to_wit(ty),
                &mut String::new(),
                &mut Vec::new(),
            )?;
        }
        Ok(())
    }
}

pub(super) struct SubtaskEntry {
    job: Option<PendingSubtask>,
    status: u32,
    event: Option<u32>,
    visible: bool,
    resolve_delivered: bool,
}

struct PendingSubtask {
    thread_owner: super::threads::ParkedSubtask,
    scope: Option<u64>,
    loans: Vec<Arc<super::loans::ResourceLoan>>,
    native: Arc<NativeAsyncLift>,
    arguments: Option<SubtaskArguments>,
    frame: Option<ComponentTaskState>,
    packed: u32,
    destination: AdapterOptions,
    resources: ComponentResourceTable,
    result: SubtaskResult,
    resolved: bool,
    finished: bool,
    cancel_requested: bool,
    waiting: Option<WaitableSetWaitGuard>,
    admission: Option<AdmissionWaitGuard>,
    core: Option<CoreContinuation>,
    exclusive: Arc<()>,
}

impl Drop for PendingSubtask {
    fn drop(&mut self) {
        if let Some(scope) = self.scope.take() {
            let _ = self.native.resources.end_scope(scope);
        }
        if let Some(frame) = &mut self.frame {
            super::threads::finish(frame);
        }
    }
}

struct AdmissionWaitGuard {
    task: Arc<Mutex<ComponentTaskState>>,
    registered: bool,
}

impl Drop for AdmissionWaitGuard {
    fn drop(&mut self) {
        if self.registered {
            let mut state = self
                .task
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            state.waiting_to_enter -= 1;
        }
    }
}

pub(super) enum SubtaskArguments {
    Canonical(Vec<super::CanonicalValue>),
    Lowered {
        context: Arc<TypeContext>,
        ty: ComponentFunctionType,
        core: Vec<Value>,
        async_lowering: bool,
    },
}

pub(super) enum SubtaskResult {
    Indirect(Option<u64>),
    Synchronous(Arc<Mutex<Option<TaskResult>>>),
}

pub(super) struct SynchronousSubtask {
    table: ComponentWaitableSetTable,
    handle: Option<u32>,
    result: Arc<Mutex<Option<TaskResult>>>,
}

impl Drop for SynchronousSubtask {
    fn drop(&mut self) {
        if let Some(handle) = self.handle {
            drop(SubtaskReservation {
                table: &self.table,
                handle,
                committed: false,
            });
        }
    }
}

impl SynchronousSubtask {
    pub(super) fn poll(
        &mut self,
        store: &mut Store,
    ) -> Poll<Result<Option<super::CanonicalValue>, ComponentExecutionError>> {
        let result = (|| {
            if let Some(handle) = self.handle {
                self.table.progress_subtasks(store)?;
                if self
                    .table
                    .subtask_event(handle)?
                    .is_none_or(|status| status < 2)
                {
                    return Ok(None);
                }
                self.table.drop_subtask(handle)?;
                self.handle = None;
            }
            self.result
                .lock()
                .map_err(|_| resource_error("subtask result lock is poisoned"))?
                .take()
                .map(Some)
                .ok_or_else(|| resource_error("synchronous subtask resolved without a result"))
        })();
        match result {
            Ok(None) => Poll::Pending,
            Ok(Some(TaskResult(value))) => Poll::Ready(Ok(value)),
            Err(error) => Poll::Ready(Err(error)),
        }
    }
}

/// Swaps just the task-local state around a single Core call. Backpressure belongs
/// to the instance, so it survives suspension and is never restored from a task snapshot.
struct TaskFrameGuard<'a> {
    shared: Arc<Mutex<ComponentTaskState>>,
    previous: Option<ComponentTaskState>,
    saved: &'a mut Option<ComponentTaskState>,
}

impl Drop for TaskFrameGuard<'_> {
    fn drop(&mut self) {
        let mut current = self
            .shared
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut previous = self.previous.take().expect("installed task frame");
        previous.backpressure = current.backpressure;
        previous.waiting_to_enter = current.waiting_to_enter;
        previous.exclusive.clone_from(&current.exclusive);
        *self.saved = Some(std::mem::replace(&mut *current, previous));
    }
}

impl PendingSubtask {
    fn dispatch_state(&self) -> DispatchState {
        DispatchState {
            shared: self.native.task.clone(),
            index: self.frame.as_ref().and_then(|frame| frame.thread_index),
            exclusive: (!self.native.async_ || self.native.options.callback.is_some())
                .then(|| self.exclusive.clone()),
        }
    }

    fn wait_dependency(&self) -> Option<(ComponentWaitableSetTable, u32, bool)> {
        if self.arguments.is_some() || self.finished {
            return None;
        }
        if self.core.is_some() {
            let frame = self.frame.as_ref()?;
            Some((
                ComponentWaitableSetTable {
                    inner: frame.thread_table.upgrade()?,
                },
                frame.waiting_set?,
                false,
            ))
        } else if self.packed & 15 == 2 {
            let callback = self.native.options.callback.as_ref()?;
            if self.cancel_requested && !self.frame.as_ref()?.cancellation_delivered {
                return None;
            }
            Some((callback.waitables.clone(), self.packed >> 4, true))
        } else {
            None
        }
    }
    fn step(
        &mut self,
        store: &mut Store,
        poll_children: bool,
    ) -> Result<u32, ComponentExecutionError> {
        let result = self.step_inner(store, poll_children);
        if result.is_err() && self.frame.is_some() {
            if let Ok(state) = self.native.task.lock() {
                state
                    .poisoned
                    .store(true, std::sync::atomic::Ordering::Release);
            }
        }
        result
    }

    fn step_inner(
        &mut self,
        store: &mut Store,
        poll_children: bool,
    ) -> Result<u32, ComponentExecutionError> {
        let _depth = ProgressDepth::enter()?;
        store.check_interrupt()?;
        if self.finished {
            if self.arguments.is_some() {
                return Ok(3); // cancelled before argument transfer
            }
            if !self.threads_exited() {
                let active = self
                    .native
                    .task
                    .lock()
                    .map_err(|_| resource_error("component task lock is poisoned"))?
                    .active;
                if !active {
                    super::threads::progress(&self.native.task, store)?;
                }
            }
            super::threads::synchronize(self.frame.as_mut().expect("exited task frame"))?;
            return self.publish_result(store);
        }
        let native = &self.native;
        let callback = native.options.callback.as_ref();
        let needs_exclusive = !native.async_ || callback.is_some();
        let starting = self.arguments.is_some();
        // Cancellation wins while waiting to enter, without reading argument
        // memory, invoking realloc/Core code, or writing the result area.
        if starting && self.cancel_requested {
            self.admission = None;
            self.resolved = true;
            self.finished = true;
            return Ok(3);
        }
        {
            let mut current = native
                .task
                .lock()
                .map_err(|_| resource_error("component task state lock is poisoned"))?;
            let locked = needs_exclusive
                && current
                    .exclusive
                    .as_ref()
                    .and_then(std::sync::Weak::upgrade)
                    .is_some_and(|owner| !Arc::ptr_eq(&owner, &self.exclusive));
            if current.active_on_other_store(store)
                || locked
                || (starting
                    && (current.backpressure != 0
                        || (self.admission.is_none() && current.waiting_to_enter != 0)))
            {
                if starting && self.admission.is_none() {
                    if current.waiting_to_enter >= MAX_SUBTASKS {
                        return Err(resource_error("component admission queue is full"));
                    }
                    current.waiting_to_enter += 1;
                    self.admission = Some(AdmissionWaitGuard {
                        task: native.task.clone(),
                        registered: true,
                    });
                }
                return Ok(if starting {
                    0
                } else if self.resolved {
                    2
                } else {
                    1
                });
            }
        }
        let event = if starting || self.core.is_some() {
            None
        } else if self.cancel_requested
            && !self
                .frame
                .as_ref()
                .is_some_and(|frame| frame.cancellation_delivered)
        {
            Some((6, 0, 0))
        } else {
            match self.packed & 0xf {
                0 => None,
                1 => Some((0, 0, 0)),
                2 => {
                    let callback = callback.expect("callback wait status");
                    if poll_children {
                        callback.waitables.progress_subtasks(store)?;
                    }
                    let event = take_waitable_event(
                        store,
                        &callback.waitables,
                        &callback.futures,
                        &callback.streams,
                        callback.waitables.resolve(self.packed >> 4)?,
                    )?;
                    if event.is_none() {
                        return Ok(if self.resolved { 2 } else { 1 });
                    }
                    event
                }
                _ => {
                    return Err(canonical_message("unsupported callback code"));
                }
            }
        };
        let mut current = native
            .task
            .lock()
            .map_err(|_| resource_error("component task state lock is poisoned"))?;
        // The event lookup above can progress other instances. Recheck admission
        // before installing this task frame; single-Store execution never overlaps Core.
        if current.active_on_other_store(store)
            || (starting && current.backpressure != 0)
            || (needs_exclusive
                && current
                    .exclusive
                    .as_ref()
                    .and_then(std::sync::Weak::upgrade)
                    .is_some_and(|owner| !Arc::ptr_eq(&owner, &self.exclusive)))
        {
            return Ok(if starting {
                0
            } else if self.resolved {
                2
            } else {
                1
            });
        }
        if let Some(mut admission) = self.admission.take() {
            current.waiting_to_enter -= 1;
            admission.registered = false;
        }
        let mut frame = self.frame.take().unwrap_or_else(|| ComponentTaskState {
            active: true,
            active_store: Some(store.continuation_identity()),
            poisoned: current.poisoned.clone(),
            thread_table: current.thread_table.clone(),
            result_type: native.ty.result,
            result_options: Some((
                native.options.config.string_encoding,
                native.options.memory.clone(),
            )),
            async_lift: native.async_,
            ..ComponentTaskState::default()
        });
        frame.backpressure = current.backpressure;
        frame.exclusive = if needs_exclusive {
            Some(Arc::downgrade(&self.exclusive))
        } else {
            current.exclusive.clone()
        };
        frame.waiting_to_enter = current.waiting_to_enter;
        super::threads::park_subtask(&frame, None, false)?;
        frame.cancellation_requested = self.cancel_requested;
        if event.is_some_and(|event| event.0 == 6) {
            frame.cancellation_delivered = true;
        }
        let previous = std::mem::replace(&mut *current, frame);
        drop(current);
        self.waiting = None;
        {
            let _guard = TaskFrameGuard {
                shared: native.task.clone(),
                previous: Some(previous),
                saved: &mut self.frame,
            };
            if let Some(arguments) = self.arguments.take() {
                let arguments = match arguments {
                    SubtaskArguments::Canonical(values) => values,
                    SubtaskArguments::Lowered {
                        context,
                        ty,
                        core,
                        async_lowering,
                    } => {
                        lift_lower_arguments(
                            &context,
                            &self.resources,
                            &ty,
                            &self.destination,
                            async_lowering,
                            &core,
                        )?
                        .0
                    }
                };
                self.loans = self.resources.collect_loans(&arguments)?;
                let scope = native.resources.begin_scope()?;
                self.scope = Some(scope);
                native
                    .task
                    .lock()
                    .map_err(|_| resource_error("task lock is poisoned"))?
                    .borrow_scope = Some(scope);
                let import_scope = native.resources.with_import_scope(scope)?;
                let (_, _, core) = lower_lift_arguments(
                    &native.context,
                    &native.resources,
                    &native.ty,
                    &native.options,
                    native.async_,
                    store,
                    &arguments,
                )?;
                drop(import_scope);
                self.core = Some(CoreContinuation::new(native.function.clone(), core)?);
            } else if self.core.is_none() {
                let (code, index, payload) = event.expect("non-exited continuation has an event");
                let index = if index == 0 {
                    0
                } else {
                    callback.expect("callback").waitables.expose(index)?
                };
                self.core = Some(CoreContinuation::new(
                    callback.expect("callback continuation").function.clone(),
                    vec![Value::I32(code), Value::I32(index), Value::I32(payload)],
                )?);
            }
            if let Poll::Ready(results) =
                super::threads::resume(&mut self.core, &native.task, store, false)
            {
                let results = results?;
                self.core = None;
                if !native.async_ {
                    if let Some(scope) = self.scope.take() {
                        native.resources.end_scope(scope)?;
                    }
                    let value = super::lift_core_result(
                        &native.context,
                        &native.resources,
                        &native.ty,
                        &native.options,
                        &results,
                    )?;
                    native
                        .task
                        .lock()
                        .map_err(|_| resource_error("component task state lock is poisoned"))?
                        .returned = Some(TaskResult(value));
                    if let Some(post_return) = &native.options.post_return {
                        let _guard =
                            super::post_return::Guard::enter(native.task.clone(), store, None)?;
                        post_return.call(store, &results)?;
                    }
                    self.packed = 0;
                } else if callback.is_some() {
                    let [Value::I32(packed)] = results.as_slice() else {
                        return Err(canonical_message(
                            "async callback must return one i32 status",
                        ));
                    };
                    if packed & 0xf > 2 {
                        return Err(canonical_message("unsupported callback code"));
                    }
                    self.packed = *packed;
                } else {
                    if !results.is_empty() {
                        return Err(canonical_message(
                            "stackful async lift must return no Core results",
                        ));
                    }
                    self.packed = 0;
                }
            } else {
                self.packed = 1;
            }
            if self.core.is_none() && needs_exclusive {
                native
                    .task
                    .lock()
                    .map_err(|_| resource_error("component task state lock is poisoned"))?
                    .exclusive = None;
            }
        }
        if self.packed & 0xf == 2 {
            self.waiting = Some(
                callback
                    .expect("callback wait status")
                    .waitables
                    .begin_wait(
                        callback
                            .expect("callback wait")
                            .waitables
                            .resolve(self.packed >> 4)?,
                    )?,
            );
        }
        self.finished = self.packed.trailing_zeros() >= 4;
        if self.finished {
            super::threads::finish(self.frame.as_mut().expect("exited task frame"));
        } else {
            self.thread_owner.callback_loop = self.core.is_none();
            super::threads::park_subtask(
                self.frame.as_ref().expect("parked task frame"),
                Some(self.thread_owner.clone()),
                self.core.is_none() && self.packed & 0xf == 1,
            )?;
        }
        self.publish_result(store)
    }

    // Exiting the implicit thread leaves an unresolved subtask in STARTED.
    // After its last thread exits there can never be a resolve event.
    fn threads_exited(&self) -> bool {
        self.finished
            && self.frame.as_ref().is_none_or(|frame| {
                frame
                    .outcome
                    .lock()
                    .is_ok_and(|outcome| outcome.explicit_threads == 0)
            })
    }

    fn publish_result(&mut self, store: &mut Store) -> Result<u32, ComponentExecutionError> {
        let native = &self.native;
        let frame = self.frame.as_ref().expect("subtask frame");
        if !self.resolved {
            if let Some(TaskResult(value)) = &frame.returned {
                if let SubtaskResult::Synchronous(slot) = &self.result {
                    *slot
                        .lock()
                        .map_err(|_| resource_error("subtask result lock is poisoned"))? =
                        Some(TaskResult(value.clone()));
                } else if let (SubtaskResult::Indirect(pointer), Some(ty), Some(value)) =
                    (&self.result, native.ty.result, value.as_ref())
                {
                    let pointer =
                        pointer.ok_or_else(|| canonical_message("missing subtask result area"))?;
                    let value = transfer_resource_value(
                        &native.context,
                        &self.resources,
                        convert_value_to_wit(ty),
                        value,
                        ResourceTransferDirection::ComponentToGuest,
                    )?;
                    store_value(
                        &native.context,
                        &self.destination,
                        store,
                        require_memory(&self.destination)?,
                        pointer,
                        convert_value_to_wit(ty),
                        &value,
                    )?;
                }
                self.resolved = true;
            } else if frame.cancelled {
                self.resolved = true;
            }
        }
        Ok(if frame.cancelled {
            4
        } else if self.resolved {
            2
        } else {
            1
        })
    }
}

// Capture references while holding the caller's table lock, then inspect the
// callee after releasing it. The caller and callee may share the same table.
struct DispatchState {
    shared: Arc<Mutex<ComponentTaskState>>,
    index: Option<u32>,
    exclusive: Option<Arc<()>>,
}

enum DispatchStatus {
    MayRun(Option<Arc<()>>),
    WaitingForLock(Arc<()>),
    NoResumer,
}

impl DispatchState {
    fn status(&self) -> Result<DispatchStatus, ComponentExecutionError> {
        let state = self
            .shared
            .lock()
            .map_err(|_| resource_error("component task lock is poisoned"))?;
        let owner = state.exclusive.as_ref().and_then(std::sync::Weak::upgrade);
        if let (Some(owner), Some(token)) = (&owner, &self.exclusive) {
            if !Arc::ptr_eq(owner, token) {
                return Ok(DispatchStatus::WaitingForLock(owner.clone()));
            }
        }
        let held = self.exclusive.as_ref().and(owner.as_ref()).cloned();
        let Some((table, index)) = state.thread_table.upgrade().zip(self.index) else {
            return Ok(DispatchStatus::MayRun(held));
        };
        drop(state);
        let inner = table
            .lock()
            .map_err(|_| resource_error("waitable table lock is poisoned"))?;
        Ok(
            if inner
                .threads
                .suspended_without_resumer(index, owner.is_some())
            {
                DispatchStatus::NoResumer
            } else {
                DispatchStatus::MayRun(held)
            },
        )
    }
}

impl ComponentWaitableSetTable {
    pub(super) fn begin_synchronous_subtask(
        &self,
        native: Arc<NativeAsyncLift>,
        arguments: SubtaskArguments,
        destination: AdapterOptions,
        resources: ComponentResourceTable,
        store: &mut Store,
    ) -> Result<SynchronousSubtask, ComponentExecutionError> {
        let result = Arc::new(Mutex::new(None));
        let packed = self.start_subtask(
            native,
            arguments,
            destination,
            resources,
            SubtaskResult::Synchronous(result.clone()),
            store,
        )?;
        Ok(SynchronousSubtask {
            table: self.clone(),
            handle: (packed != 2).then_some(packed >> 4),
            result,
        })
    }

    /// A synchronous lower waits for resolution, not the callback's eventual EXIT.
    /// Other parked callbacks in this caller may run while the result is pending.
    pub(super) fn call_subtask(
        &self,
        native: Arc<NativeAsyncLift>,
        arguments: SubtaskArguments,
        destination: AdapterOptions,
        resources: ComponentResourceTable,
        store: &mut Store,
    ) -> Result<Option<super::CanonicalValue>, ComponentExecutionError> {
        let slot = Arc::new(Mutex::new(None));
        let packed = self.start_subtask(
            native,
            arguments,
            destination,
            resources,
            SubtaskResult::Synchronous(slot.clone()),
            store,
        )?;
        if packed != 2 {
            let handle = packed >> 4;
            let mut reservation = SubtaskReservation {
                table: self,
                handle,
                committed: false,
            };
            loop {
                store.check_interrupt()?;
                self.progress_subtasks(store)?;
                if self
                    .subtask_event(handle)?
                    .is_some_and(|status| status >= 2)
                {
                    self.drop_subtask(handle)?;
                    reservation.committed = true;
                    break;
                }
                if self.deadlocked_subtask(handle, &mut Vec::new(), &mut Vec::new())? {
                    return Err(resource_error(
                        "wasm trap: deadlock detected: event loop cannot make further progress",
                    ));
                }
                std::thread::yield_now();
            }
        }
        slot.lock()
            .map_err(|_| resource_error("subtask result lock is poisoned"))?
            .take()
            .map(|TaskResult(value)| value)
            .ok_or_else(|| resource_error("synchronous subtask resolved without a result"))
    }

    fn deadlocked_subtask(
        &self,
        handle: u32,
        visited: &mut Vec<(usize, u32)>,
        locks: &mut Vec<Arc<()>>,
    ) -> Result<bool, ComponentExecutionError> {
        let inner = self
            .inner
            .lock()
            .map_err(|_| resource_error("subtask table lock is poisoned"))?;
        let job = inner
            .subtasks
            .get(&handle)
            .and_then(|entry| entry.job.as_ref());
        if job.is_some_and(|job| job.threads_exited() && !job.resolved) {
            return Ok(true);
        }
        let dependency = job.and_then(PendingSubtask::wait_dependency);
        let dispatch = job.map(PendingSubtask::dispatch_state);
        drop(inner);
        let Some(dispatch) = dispatch else {
            return Ok(false);
        };
        let held = match dispatch.status()? {
            DispatchStatus::WaitingForLock(owner) => {
                return Ok(locks.iter().any(|lock| Arc::ptr_eq(lock, &owner)));
            }
            DispatchStatus::NoResumer if dependency.is_none() => return Ok(true),
            DispatchStatus::NoResumer => None,
            DispatchStatus::MayRun(held) => held,
        };
        let Some((table, set, local)) = dependency else {
            return Ok(false);
        };
        let set = if local { table.resolve(set)? } else { set };
        if let Some(held) = held {
            locks.push(held);
            let result = table.deadlocked_set(set, visited, locks);
            locks.pop();
            result
        } else {
            table.deadlocked_set(set, visited, locks)
        }
    }

    fn deadlocked_set(
        &self,
        set: u32,
        visited: &mut Vec<(usize, u32)>,
        locks: &mut Vec<Arc<()>>,
    ) -> Result<bool, ComponentExecutionError> {
        let key = (Arc::as_ptr(&self.inner) as usize, set);
        if visited.contains(&key) {
            return Ok(true);
        }
        if visited.len() >= 64 {
            return Ok(false);
        }
        visited.push(key);
        let (members, ready_threads, candidates) = {
            let inner = self
                .inner
                .lock()
                .map_err(|_| resource_error("waitable table lock is poisoned"))?;
            let members = inner
                .sets
                .get(&set)
                .cloned()
                .ok_or_else(|| resource_error("unknown waitable set"))?;
            let candidates = inner
                .subtasks
                .values()
                .filter_map(|entry| entry.job.as_ref())
                .filter(|job| !job.threads_exited() && job.wait_dependency().is_none())
                .map(PendingSubtask::dispatch_state)
                .collect::<Vec<_>>();
            (members, inner.threads.has_ready(), candidates)
        };
        if ready_threads {
            visited.pop();
            return Ok(false);
        }
        for candidate in candidates {
            if matches!(candidate.status()?, DispatchStatus::MayRun(_)) {
                visited.pop();
                return Ok(false);
            }
        }
        for member in members {
            // Endpoints can be completed by host I/O. Never infer a deadlock
            // merely because no guest is currently runnable.
            if !Self::is_subtask(member) || !self.deadlocked_subtask(member, visited, locks)? {
                visited.pop();
                return Ok(false);
            }
        }
        visited.pop();
        Ok(true)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn start_subtask(
        &self,
        native: Arc<NativeAsyncLift>,
        arguments: SubtaskArguments,
        destination: AdapterOptions,
        resources: ComponentResourceTable,
        result: SubtaskResult,
        store: &mut Store,
    ) -> Result<u32, ComponentExecutionError> {
        // Resource borrows/owns require a retained dynamic loan scope, not copied handles.
        native.validate_subtask_signature()?;
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| resource_error("subtask table lock is poisoned"))?;
        if inner.subtasks.len() >= MAX_SUBTASKS || inner.next_subtask >= 0x03ff_ffff {
            return Err(resource_error("subtask table is full"));
        }
        inner.next_subtask += 1;
        let handle = SUBTASK_TAG | inner.next_subtask;
        // Reserve before invoking guest code; recursive calls cannot bypass the bound.
        inner.subtasks.insert(
            handle,
            SubtaskEntry {
                job: None,
                status: 0,
                event: None,
                visible: true,
                resolve_delivered: false,
            },
        );
        drop(inner);
        let mut reservation = SubtaskReservation {
            table: self,
            handle,
            committed: false,
        };
        let mut job = PendingSubtask {
            thread_owner: super::threads::ParkedSubtask {
                table: Arc::downgrade(&self.inner),
                handle,
                callback_loop: false,
            },
            scope: None,
            loans: Vec::new(),
            native,
            arguments: Some(arguments),
            frame: None,
            packed: 0,
            destination,
            resources,
            result,
            resolved: false,
            finished: false,
            cancel_requested: false,
            waiting: None,
            admission: None,
            core: None,
            exclusive: Arc::new(()),
        };
        let result = job.step(store, false);
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| resource_error("subtask table lock is poisoned"))?;
        match result {
            Ok(status) => {
                if status >= 2 {
                    job.loans.clear();
                }
                if job.threads_exited() && status == 2 {
                    inner.subtasks.remove(&handle);
                    reservation.committed = true;
                    return Ok(2);
                }
                let entry = inner.subtasks.get_mut(&handle).expect("reserved subtask");
                entry.status = status;
                entry.visible = status != 2;
                entry.resolve_delivered = status == 2;
                entry.job = Some(job);
                reservation.committed = true;
                Ok(if status == 2 {
                    2
                } else {
                    (handle << 4) | status
                })
            }
            Err(error) => {
                inner.subtasks.remove(&handle);
                Err(error)
            }
        }
    }

    pub(super) fn progress_subtasks(
        &self,
        store: &mut Store,
    ) -> Result<(), ComponentExecutionError> {
        let handles = self
            .inner
            .lock()
            .map_err(|_| resource_error("subtask table lock is poisoned"))?
            .subtasks
            .keys()
            .copied()
            .collect::<Vec<_>>();
        for handle in handles {
            self.progress_subtask(handle, store, true)?;
        }
        Ok(())
    }

    pub(super) fn progress_subtask(
        &self,
        handle: u32,
        store: &mut Store,
        poll_children: bool,
    ) -> Result<bool, ComponentExecutionError> {
        let job = self
            .inner
            .lock()
            .map_err(|_| resource_error("subtask table lock is poisoned"))?
            .subtasks
            .get_mut(&handle)
            .and_then(|entry| entry.job.take());
        let Some(mut job) = job else {
            return Ok(false);
        }; // already running: never re-enter it
        let mut reservation = SubtaskReservation {
            table: self,
            handle,
            committed: false,
        };
        let result = job.step(store, poll_children);
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| resource_error("subtask table lock is poisoned"))?;
        match result {
            Ok(status) => {
                let entry = inner
                    .subtasks
                    .get_mut(&handle)
                    .expect("subtask retained while running");
                if entry.status != status {
                    entry.event = Some(status);
                }
                entry.status = status;
                if !entry.visible && job.threads_exited() {
                    inner.subtasks.remove(&handle);
                } else {
                    entry.job = Some(job);
                }
                reservation.committed = true;
                Ok(true)
            }
            Err(error) => {
                inner.subtasks.remove(&handle);
                Err(error)
            }
        }
    }

    pub(super) fn is_subtask(handle: u32) -> bool {
        handle & 0xfc00_0000 == SUBTASK_TAG
    }

    pub(super) fn validate_subtask(&self, handle: u32) -> Result<(), ComponentExecutionError> {
        if self
            .inner
            .lock()
            .map_err(|_| resource_error("subtask table lock is poisoned"))?
            .subtasks
            .get(&handle)
            .is_some_and(|entry| entry.visible)
        {
            Ok(())
        } else {
            Err(resource_error("unknown subtask handle"))
        }
    }

    pub(super) fn subtask_event(
        &self,
        handle: u32,
    ) -> Result<Option<u32>, ComponentExecutionError> {
        self.take_subtask_event(handle, false)
    }

    fn take_subtask_event(
        &self,
        handle: u32,
        resolved_only: bool,
    ) -> Result<Option<u32>, ComponentExecutionError> {
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| resource_error("subtask table lock is poisoned"))?;
        let entry = inner
            .subtasks
            .get_mut(&handle)
            .filter(|entry| entry.visible)
            .ok_or_else(|| resource_error("unknown subtask handle"))?;
        let event = entry.event.take_if(|status| !resolved_only || *status >= 2);
        if event.is_some_and(|status| status >= 2) {
            entry.resolve_delivered = true;
            let loans = entry.job.as_mut().map(|job| std::mem::take(&mut job.loans));
            drop(inner);
            drop(loans);
        }
        Ok(event)
    }

    pub(super) fn drop_subtask(&self, handle: u32) -> Result<(), ComponentExecutionError> {
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| resource_error("subtask table lock is poisoned"))?;
        let entry = inner
            .subtasks
            .get_mut(&handle)
            .filter(|entry| entry.visible)
            .ok_or_else(|| resource_error("unknown subtask handle"))?;
        if !entry.resolve_delivered {
            return Err(resource_error(
                "cannot drop a subtask which has not yet resolved",
            ));
        }
        entry.visible = false;
        let removed = if entry
            .job
            .as_ref()
            .is_some_and(PendingSubtask::threads_exited)
        {
            inner.subtasks.remove(&handle)
        } else {
            None
        };
        for members in inner.sets.values_mut() {
            members.retain(|member| *member != handle);
        }
        drop(inner);
        drop(removed);
        Ok(())
    }

    pub(super) fn poll_subtask_cancel(
        &self,
        handle: u32,
        waiter: &mut Option<CancellationWait>,
        store: &mut Store,
    ) -> Result<u32, ComponentExecutionError> {
        if waiter.is_none() {
            let mut inner = self
                .inner
                .lock()
                .map_err(|_| resource_error("subtask table lock is poisoned"))?;
            if inner.sets.values().any(|members| members.contains(&handle)) {
                return Err(resource_error(
                    "subtask.cancel cannot target a waitable-set member: waitable cannot be used synchronously while added to a waitable set",
                ));
            }
            if inner.sync_waiters.contains(&handle) {
                return Err(resource_error("subtask cancellation was already requested"));
            }
            let entry = inner
                .subtasks
                .get_mut(&handle)
                .filter(|entry| entry.visible)
                .ok_or_else(|| resource_error("unknown subtask handle"))?;
            if entry.resolve_delivered {
                return Err(resource_error("subtask resolution was already delivered"));
            }
            if entry.job.as_ref().is_some_and(|job| job.cancel_requested) {
                return Err(resource_error("subtask cancellation was already requested"));
            }
            if entry.status < 2 {
                let job = entry
                    .job
                    .as_mut()
                    .ok_or_else(|| resource_error("cannot cancel a running subtask"))?;
                job.cancel_requested = true;
                let eager = job.arguments.is_some()
                    || (!job.finished
                        && (job.native.options.callback.is_some() && job.core.is_none()
                            || job
                                .frame
                                .as_ref()
                                .is_some_and(|frame| frame.cancellable_block)));
                inner.sync_waiters.insert(handle);
                *waiter = Some(CancellationWait {
                    table: self.clone(),
                    handle,
                });
                drop(inner);
                // Only the implicit thread parked in its callback loop (or an
                // unstarted task) can respond before the caller yields.
                if !eager {
                    return Ok(u32::MAX);
                }
                self.progress_subtask(handle, store, false)?;
            }
        } else {
            self.progress_subtask(handle, store, true)?;
        }
        Ok(self.take_subtask_event(handle, true)?.unwrap_or(u32::MAX))
    }
}

#[cfg(test)]
mod tests {
    use super::super::{
        ComponentContextType, ComponentInstance, ComponentLinker, Engine, FunctionType,
        context_value_type,
    };
    use super::*;

    fn native() -> (Store, ComponentInstance, NativeAsyncLift) {
        let engine = Engine::default();
        let component = engine
            .compile_component(
                wasmd_text::encode(
                    r#"(component
          (canon task.return (core func $return))
          (core module $M
            (import "" "return" (func $return))
            (func (export "start") (result i32) (i32.const 1))
            (func (export "callback") (param i32 i32 i32) (result i32)
              (call $return) (i32.const 0)))
          (core instance $m (instantiate $M (with "" (instance (export "return" (func $return))))))
          (func (export "run") async (canon lift (core func $m "start") async
            (callback (core func $m "callback")))))"#,
                )
                .unwrap(),
            )
            .unwrap();
        let mut store = engine.new_store();
        let instance = engine
            .instantiate_component(&component, &ComponentLinker::new(), &mut store)
            .unwrap();
        let function = instance.get_func("run").unwrap();
        let native = function.native_async.as_ref().unwrap();
        (
            store,
            instance,
            NativeAsyncLift {
                context: native.context.clone(),
                resources: native.resources.clone(),
                function: native.function.clone(),
                ty: native.ty.clone(),
                options: native.options.clone(),
                task: native.task.clone(),
                async_: native.async_,
            },
        )
    }

    fn start(
        table: &ComponentWaitableSetTable,
        native: Arc<NativeAsyncLift>,
        store: &mut Store,
    ) -> Result<u32, ComponentExecutionError> {
        table.start_subtask(
            native.clone(),
            SubtaskArguments::Canonical(vec![]),
            native.options.clone(),
            native.resources.clone(),
            SubtaskResult::Indirect(None),
            store,
        )
    }

    #[test]
    fn callback_exit_without_resolution_keeps_the_subtask_started() {
        let (mut store, _instance, mut native) = native();
        native.function = FunctionHandle::host(native.function.function_type().clone(), |_| {
            Ok(vec![Value::I32(0)]) // EXIT before task.return
        });
        let table = ComponentWaitableSetTable::default();
        let packed = start(&table, Arc::new(native), &mut store).unwrap();
        assert_eq!(packed & 15, 1);
        let handle = packed >> 4;
        table.progress_subtasks(&mut store).unwrap();
        assert!(table.subtask_event(handle).unwrap().is_none());
        assert_eq!(
            table
                .poll_subtask_cancel(handle, &mut None, &mut store)
                .unwrap(),
            u32::MAX
        );
    }

    #[test]
    fn subtask_events_are_one_shot_and_handles_are_not_reused() {
        let (mut store, _instance, native) = native();
        let native = Arc::new(native);
        let table = ComponentWaitableSetTable::default();
        let packed = start(&table, native.clone(), &mut store).unwrap();
        assert_eq!(packed & 15, 1);
        let handle = packed >> 4;
        assert!(ComponentWaitableSetTable::is_subtask(handle));
        assert!(handle < 1 << 28);
        let set = table.new_set().unwrap();
        table.join(handle, set).unwrap();
        assert!(
            table
                .drop_subtask(handle)
                .unwrap_err()
                .to_string()
                .contains("not yet resolved")
        );
        assert_eq!(table.subtask_event(handle).unwrap(), None);
        table.progress_subtasks(&mut store).unwrap();
        assert!(table.drop_subtask(handle).is_err());
        assert_eq!(table.subtask_event(handle).unwrap(), Some(2));
        assert_eq!(table.subtask_event(handle).unwrap(), None);
        table.drop_subtask(handle).unwrap();
        assert!(table.drop_subtask(handle).is_err());
        assert!(
            table
                .poll_subtask_cancel(handle, &mut None, &mut store)
                .is_err()
        );
        assert!(table.members(set).unwrap().is_empty());
        assert!(table.inner.lock().unwrap().subtasks.is_empty());
        let next = start(&table, native, &mut store).unwrap() >> 4;
        assert_ne!(next, handle);
        table.progress_subtasks(&mut store).unwrap();
        assert_eq!(table.subtask_event(next).unwrap(), Some(2));
        table.drop_subtask(next).unwrap();
    }

    #[test]
    fn subtask_trap_and_unwind_remove_reservations_and_memberships() {
        for during_start in [true, false] {
            let (mut store, _instance, mut native) = native();
            let function = FunctionHandle::host(
                FunctionType {
                    parameters: if during_start {
                        vec![]
                    } else {
                        vec![context_value_type(ComponentContextType::I32); 3]
                    },
                    results: vec![context_value_type(ComponentContextType::I32)],
                },
                |_| panic!("test host unwind"),
            );
            if during_start {
                native.function = function;
            } else {
                native.options.callback.as_mut().unwrap().function = function;
            }
            let native = Arc::new(native);
            let table = ComponentWaitableSetTable::default();
            let set = table.new_set().unwrap();
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let handle = start(&table, native.clone(), &mut store).unwrap() >> 4;
                table.join(handle, set).unwrap();
                table.progress_subtasks(&mut store).unwrap();
            }));
            assert!(result.is_err());
            assert!(!native.task.lock().unwrap().active);
            assert!(table.inner.lock().unwrap().subtasks.is_empty());
            assert!(table.members(set).unwrap().is_empty());
        }

        let (mut store, _instance, mut native) = native();
        native.options.callback.as_mut().unwrap().function = FunctionHandle::host(
            FunctionType {
                parameters: vec![context_value_type(ComponentContextType::I32); 3],
                results: vec![context_value_type(ComponentContextType::I32)],
            },
            |_| Ok(vec![Value::I32(7)]),
        );
        let native = Arc::new(native);
        let table = ComponentWaitableSetTable::default();
        let handle = start(&table, native.clone(), &mut store).unwrap() >> 4;
        let set = table.new_set().unwrap();
        table.join(handle, set).unwrap();
        assert!(
            table
                .progress_subtasks(&mut store)
                .unwrap_err()
                .to_string()
                .contains("unsupported callback code")
        );
        assert!(!native.task.lock().unwrap().active);
        assert!(table.inner.lock().unwrap().subtasks.is_empty());
        assert!(table.members(set).unwrap().is_empty());
    }

    #[test]
    fn callback_wait_progresses_a_nested_subtask_before_resuming_its_parent() {
        let (mut store, _parent_instance, mut parent) = native();
        let (_, _child_instance, child) = native();
        let nested = parent.options.callback.as_ref().unwrap().waitables.clone();
        let child_handle = start(&nested, Arc::new(child), &mut store).unwrap() >> 4;
        let set = nested.new_set().unwrap();
        nested.join(child_handle, set).unwrap();
        let guest_set = nested.expose(set).unwrap();
        let guest_child = nested.expose(child_handle).unwrap();
        parent.function = FunctionHandle::host(
            FunctionType {
                parameters: vec![],
                results: vec![context_value_type(ComponentContextType::I32)],
            },
            move |_| Ok(vec![Value::I32((guest_set << 4) | 2)]),
        );
        let task = parent.task.clone();
        parent.options.callback.as_mut().unwrap().function = FunctionHandle::host(
            FunctionType {
                parameters: vec![context_value_type(ComponentContextType::I32); 3],
                results: vec![context_value_type(ComponentContextType::I32)],
            },
            move |values| {
                assert_eq!(
                    values,
                    &[Value::I32(1), Value::I32(guest_child), Value::I32(2)]
                );
                nested.drop_subtask(child_handle).unwrap();
                task.lock().unwrap().returned = Some(TaskResult(None));
                Ok(vec![Value::I32(0)])
            },
        );
        let table = ComponentWaitableSetTable::default();
        let handle = start(&table, Arc::new(parent), &mut store).unwrap() >> 4;
        assert_eq!(table.subtask_event(handle).unwrap(), None);
        table.progress_subtasks(&mut store).unwrap();
        assert_eq!(table.subtask_event(handle).unwrap(), Some(2));
        table.drop_subtask(handle).unwrap();
    }

    #[test]
    fn eager_return_can_leave_a_continuation_without_exposing_a_handle() {
        let (mut store, _instance, mut native) = native();
        let task = native.task.clone();
        native.function = FunctionHandle::host(
            FunctionType {
                parameters: vec![],
                results: vec![context_value_type(ComponentContextType::I32)],
            },
            move |_| {
                task.lock().unwrap().returned = Some(TaskResult(None));
                Ok(vec![Value::I32(1)])
            },
        );
        native.options.callback.as_mut().unwrap().function = FunctionHandle::host(
            FunctionType {
                parameters: vec![context_value_type(ComponentContextType::I32); 3],
                results: vec![context_value_type(ComponentContextType::I32)],
            },
            |_| Ok(vec![Value::I32(0)]),
        );
        let table = ComponentWaitableSetTable::default();
        assert_eq!(start(&table, Arc::new(native), &mut store).unwrap(), 2);
        let handle = *table.inner.lock().unwrap().subtasks.keys().next().unwrap();
        assert!(table.validate_subtask(handle).is_err());
        table.progress_subtasks(&mut store).unwrap();
        assert!(table.inner.lock().unwrap().subtasks.is_empty());
    }

    #[test]
    fn cancellation_consumes_resolution_and_rejects_duplicate_requests() {
        let (mut store, _instance, callee) = native();
        let table = ComponentWaitableSetTable::default();
        let handle = start(&table, Arc::new(callee), &mut store).unwrap() >> 4;
        let set = table.new_set().unwrap();
        table.join(handle, set).unwrap();
        assert!(
            table
                .poll_subtask_cancel(handle, &mut None, &mut store)
                .unwrap_err()
                .to_string()
                .contains("waitable-set member")
        );
        table.join(handle, 0).unwrap();
        table.progress_subtasks(&mut store).unwrap();
        assert_eq!(
            table
                .poll_subtask_cancel(handle, &mut None, &mut store)
                .unwrap(),
            2
        );
        assert_eq!(table.subtask_event(handle).unwrap(), None);
        assert!(
            table
                .poll_subtask_cancel(handle, &mut None, &mut store)
                .unwrap_err()
                .to_string()
                .contains("already delivered")
        );
        table.drop_subtask(handle).unwrap();

        let (_, _waiting_instance, mut waiting) = native();
        let empty_set = waiting
            .options
            .callback
            .as_ref()
            .unwrap()
            .waitables
            .new_set()
            .unwrap();
        let empty_set = waiting
            .options
            .callback
            .as_ref()
            .unwrap()
            .waitables
            .expose(empty_set)
            .unwrap();
        waiting.options.callback.as_mut().unwrap().function = FunctionHandle::host(
            FunctionType {
                parameters: vec![context_value_type(ComponentContextType::I32); 3],
                results: vec![context_value_type(ComponentContextType::I32)],
            },
            move |values| {
                assert_eq!(values[0], Value::I32(6));
                Ok(vec![Value::I32((empty_set << 4) | 2)])
            },
        );
        let handle = start(&table, Arc::new(waiting), &mut store).unwrap() >> 4;
        let mut waiter = None;
        assert_eq!(
            table
                .poll_subtask_cancel(handle, &mut waiter, &mut store)
                .unwrap(),
            u32::MAX
        );
        assert!(table.join(handle, set).is_err());
        drop(waiter);
        table.join(handle, set).unwrap();
        table.join(handle, 0).unwrap();
        assert!(
            table
                .poll_subtask_cancel(handle, &mut None, &mut store)
                .unwrap_err()
                .to_string()
                .contains("already requested")
        );
        table.progress_subtasks(&mut store).unwrap(); // cancellation is not delivered twice
        assert_eq!(table.subtask_event(handle).unwrap(), None);
    }

    #[test]
    fn suspended_callback_pins_its_waitable_set_until_resumed() {
        let (mut store, _instance, mut native) = native();
        let waits = native.options.callback.as_ref().unwrap().waitables.clone();
        let set = waits.new_set().unwrap();
        let guest_set = waits.expose(set).unwrap();
        native.function = FunctionHandle::host(
            FunctionType {
                parameters: vec![],
                results: vec![context_value_type(ComponentContextType::I32)],
            },
            move |_| Ok(vec![Value::I32((guest_set << 4) | 2)]),
        );
        let table = ComponentWaitableSetTable::default();
        let handle = start(&table, Arc::new(native), &mut store).unwrap() >> 4;
        assert!(
            waits
                .drop_set(set)
                .unwrap_err()
                .to_string()
                .contains("with waiters")
        );
        // This callback elects to return a value in response to cancellation.
        assert_eq!(
            table
                .poll_subtask_cancel(handle, &mut None, &mut store)
                .unwrap(),
            2
        );
        waits.drop_set(set).unwrap();
        table.drop_subtask(handle).unwrap();
    }

    #[test]
    fn queued_start_and_immediate_return_coalesce_into_one_event() {
        let (mut store, _instance, mut native) = native();
        native.task.lock().unwrap().backpressure = 1;
        let task = native.task.clone();
        native.function = FunctionHandle::host(
            FunctionType {
                parameters: vec![],
                results: vec![context_value_type(ComponentContextType::I32)],
            },
            move |_| {
                task.lock().unwrap().returned = Some(TaskResult(None));
                Ok(vec![Value::I32(0)])
            },
        );
        let native = Arc::new(native);
        let table = ComponentWaitableSetTable::default();
        let packed = start(&table, native.clone(), &mut store).unwrap();
        assert_eq!(packed & 15, 0);
        let handle = packed >> 4;
        native.task.lock().unwrap().backpressure = 0;
        table.progress_subtasks(&mut store).unwrap();
        assert_eq!(table.subtask_event(handle).unwrap(), Some(2));
        assert_eq!(table.subtask_event(handle).unwrap(), None);
        table.drop_subtask(handle).unwrap();
    }

    #[test]
    fn synchronous_subtask_traps_and_interrupts_release_the_pending_call() {
        for cancelled in [false, true] {
            let (mut store, _instance, mut native) = native();
            native.options.callback.as_mut().unwrap().function = FunctionHandle::host_with_store(
                FunctionType {
                    parameters: vec![context_value_type(ComponentContextType::I32); 3],
                    results: vec![context_value_type(ComponentContextType::I32)],
                },
                move |store, _| {
                    if cancelled {
                        store.cancellation_handle().cancel();
                        Ok(vec![Value::I32(1)])
                    } else {
                        Err(super::super::Trap::Host(
                            "synchronous callee trapped".into(),
                        ))
                    }
                },
            );
            let native = Arc::new(native);
            let table = ComponentWaitableSetTable::default();
            let error = table
                .call_subtask(
                    native.clone(),
                    SubtaskArguments::Canonical(vec![]),
                    native.options.clone(),
                    native.resources.clone(),
                    &mut store,
                )
                .unwrap_err();
            assert!(error.to_string().contains(if cancelled {
                "cancel"
            } else {
                "callee trapped"
            }));
            assert!(table.inner.lock().unwrap().subtasks.is_empty());
            assert!(!native.task.lock().unwrap().active);
            assert_eq!(native.task.lock().unwrap().waiting_to_enter, 0);
        }
    }

    #[test]
    fn new_calls_do_not_barge_ahead_of_queued_admission() {
        let (mut store, _instance, native) = native();
        let native = Arc::new(native);
        let table = ComponentWaitableSetTable::default();
        native.task.lock().unwrap().backpressure = 1;
        let first = start(&table, native.clone(), &mut store).unwrap();
        assert_eq!(first & 15, 0);
        native.task.lock().unwrap().backpressure = 0;
        let second = start(&table, native.clone(), &mut store).unwrap();
        assert_eq!(second & 15, 0);
        assert_eq!(native.task.lock().unwrap().waiting_to_enter, 2);
        assert_eq!(
            table
                .poll_subtask_cancel(first >> 4, &mut None, &mut store)
                .unwrap(),
            3
        );
        assert_eq!(native.task.lock().unwrap().waiting_to_enter, 1);
        table.drop_subtask(first >> 4).unwrap();
        table.progress_subtasks(&mut store).unwrap();
        assert_eq!(table.subtask_event(second >> 4).unwrap(), Some(1));
        assert_eq!(native.task.lock().unwrap().waiting_to_enter, 0);
        table.progress_subtasks(&mut store).unwrap();
        assert_eq!(table.subtask_event(second >> 4).unwrap(), Some(2));
        table.drop_subtask(second >> 4).unwrap();
    }

    #[test]
    fn subtask_limits_and_queued_admission_do_not_leak_handles() {
        let (mut store, _instance, native) = native();
        let native = Arc::new(native);
        let table = ComponentWaitableSetTable::default();
        native.task.lock().unwrap().backpressure = 1;
        let packed = start(&table, native.clone(), &mut store).unwrap();
        assert_eq!(packed & 15, 0);
        let handle = packed >> 4;
        table.progress_subtasks(&mut store).unwrap();
        assert_eq!(table.subtask_event(handle).unwrap(), None);
        assert_eq!(
            table
                .poll_subtask_cancel(handle, &mut None, &mut store)
                .unwrap(),
            3
        );
        table.drop_subtask(handle).unwrap();
        native.task.lock().unwrap().backpressure = 0;
        native.task.lock().unwrap().active = true;
        let packed = start(&table, native.clone(), &mut store).unwrap();
        assert_eq!(packed & 15, 0);
        let handle = packed >> 4;
        native.task.lock().unwrap().active = false;
        table.progress_subtasks(&mut store).unwrap();
        assert_eq!(table.subtask_event(handle).unwrap(), Some(1));
        table.progress_subtasks(&mut store).unwrap();
        assert_eq!(table.subtask_event(handle).unwrap(), Some(2));
        table.drop_subtask(handle).unwrap();
        assert!(table.inner.lock().unwrap().subtasks.is_empty());
        table.inner.lock().unwrap().next_subtask = 0x03ff_ffff;
        assert!(
            start(&table, native, &mut store)
                .unwrap_err()
                .to_string()
                .contains("table is full")
        );
        assert!(table.inner.lock().unwrap().subtasks.is_empty());
        let guards = (0..64)
            .map(|_| ProgressDepth::enter().unwrap())
            .collect::<Vec<_>>();
        assert!(ProgressDepth::enter().is_err());
        drop(guards);
        assert_eq!(PROGRESS_DEPTH.with(std::cell::Cell::get), 0);
    }
}
