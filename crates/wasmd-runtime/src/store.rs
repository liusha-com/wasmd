use crate::pool::GcPool;
use crate::value::{GcObject, GcObjectKind};
use crate::{GcKind, GcReference, GcStats, Instance, Trap, Value};
use std::num::NonZeroU64;
use std::sync::{
    Arc, Weak,
    atomic::{AtomicBool, AtomicU64, Ordering},
};
use std::task::Waker;
use wasmd_types::TypeIndex;

/// Runtime resource policy.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RuntimeConfig {
    /// Maximum active WebAssembly calls.
    pub max_call_depth: u32,
    /// Maximum operand values in one function frame.
    pub max_value_stack: usize,
    /// Maximum pages in an allocated memory.
    pub max_memory_pages: u32,
    /// Maximum queued atomic wait registrations per memory, fixed by its creator.
    pub max_memory_waiters: usize,
    /// Maximum elements in an allocated table.
    pub max_table_elements: u32,
    /// Maximum simultaneously live GC objects.
    pub max_gc_objects: usize,
    /// Maximum logical GC storage bytes (headers, Value slots and supertype indices).
    /// Excludes allocator overhead, spare capacity and idle pool caches.
    pub max_gc_bytes: usize,
}

impl Default for RuntimeConfig {
    fn default() -> Self {
        Self {
            max_call_depth: 1_000,
            max_value_stack: 1_000_000,
            max_memory_pages: 65_536,
            max_memory_waiters: 1_024,
            max_table_elements: 1_000_000,
            max_gc_objects: 1_000_000,
            max_gc_bytes: 256 * 1024 * 1024,
        }
    }
}

/// Mutable execution state and resource budget.
///
/// `Store` is `Send + Sync`, but execution requires exclusive `&mut Store` access.
/// Moving a Store between host workers does not fork a guest agent. Concurrent
/// agents should create fresh Stores and separate instances, sharing only explicit
/// memory capabilities; cloning a Store is not a thread-spawn or budget-splitting API.
#[derive(Clone, Debug)]
pub struct Store {
    observer: Option<crate::ObserverHandle>,
    backtrace: crate::backtrace::BacktraceState,
    identity: StoreIdentity,
    config: RuntimeConfig,
    fuel: Option<u64>,
    call_depth: u32,
    gc_objects: Vec<Weak<GcObject>>,
    gc_accounting: crate::gc::GcAccounting,
    gc_step: crate::gc::GcStepState,
    gc_pool: Option<GcPool>,
    pub(crate) instance_allocator: Option<crate::InstanceAllocator>,
    pub(crate) admission_rejected: bool,
    failed_instances: Vec<Instance>,
    cancellation: CancellationHandle,
    epoch: EpochHandle,
    epoch_deadline: Option<u64>,
    cooperative_yield_interval: Option<NonZeroU64>,
    checkpoints_since_yield: u64,
    cooperative_yield_count: u64,
    async_execution: bool,
}

#[derive(Debug, Default)]
struct StoreIdentity(Arc<()>);

impl Clone for StoreIdentity {
    fn clone(&self) -> Self {
        Self::default()
    }
}

/// Thread-safe cooperative cancellation handle for a [`Store`].
#[derive(Clone, Debug, Default)]
pub struct CancellationHandle(Arc<CancellationState>);

#[derive(Debug, Default)]
struct CancellationState {
    cancelled: AtomicBool,
    waiters: std::sync::Mutex<Vec<Waker>>,
}

/// Thread-safe monotonically increasing execution epoch.
#[derive(Clone, Debug, Default)]
pub struct EpochHandle(Arc<EpochState>);

#[derive(Debug, Default)]
struct EpochState {
    current: AtomicU64,
    waiters: std::sync::Mutex<Vec<Waker>>,
}

impl EpochHandle {
    /// Advances the epoch and returns its new value.
    #[must_use]
    pub fn increment(&self) -> u64 {
        let current = self
            .0
            .current
            .fetch_add(1, Ordering::AcqRel)
            .saturating_add(1);
        wake_waiters(&self.0.waiters);
        current
    }
    /// Returns the current epoch.
    #[must_use]
    pub fn current(&self) -> u64 {
        self.0.current.load(Ordering::Acquire)
    }
}

impl CancellationHandle {
    /// Requests cancellation. Running Wasm observes this at its next instruction.
    pub fn cancel(&self) {
        self.0.cancelled.store(true, Ordering::Release);
        wake_waiters(&self.0.waiters);
    }

    /// Returns whether cancellation has been requested.
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.0.cancelled.load(Ordering::Acquire)
    }
}

impl Store {
    pub(crate) fn take_observer_for_teardown(&mut self) -> Option<crate::ObserverHandle> {
        self.observer.take()
    }

    /// Replaces the policy for subsequently started Core calls and host dispatches.
    /// In-flight observations retain their original handle until completion or drop.
    /// Store clones share the handle's finite budget, not in-flight observations.
    pub fn set_observer(&mut self, observer: Option<crate::ObserverHandle>) {
        self.observer = observer;
    }

    /// Returns this Store's optional observer policy. Default construction disables it.
    #[must_use]
    pub fn observer(&self) -> Option<&crate::ObserverHandle> {
        self.observer.as_ref()
    }

    /// Enables bounded trap capture for subsequent Core continuation polls, or disables it.
    /// Disabled by default. Clears the previous diagnostic, without changing runtime budgets.
    pub fn set_backtrace_config(&mut self, config: Option<crate::BacktraceConfig>) {
        self.backtrace.config = config;
        self.backtrace.last = None;
    }

    /// Returns the capture policy sampled at the beginning of each Core resume.
    #[must_use]
    pub const fn backtrace_config(&self) -> Option<crate::BacktraceConfig> {
        self.backtrace.config
    }

    /// Diagnostic from the last Core poll/call that trapped on this Store.
    /// Successful/pending polls and entry errors clear it. Reentrant calls replace it;
    /// they never implicitly concatenate separate continuations across host boundaries.
    #[must_use]
    pub const fn last_backtrace(&self) -> Option<&crate::WasmBacktrace> {
        self.backtrace.last.as_ref()
    }

    /// Takes the last diagnostic without retaining guest values or changing fuel.
    pub fn take_backtrace(&mut self) -> Option<crate::WasmBacktrace> {
        self.backtrace.last.take()
    }

    pub(crate) fn publish_backtrace(&mut self, trace: Option<crate::WasmBacktrace>) {
        self.backtrace.last = trace;
    }

    /// Creates a store without a fuel limit.
    #[must_use]
    pub fn new(config: RuntimeConfig) -> Self {
        Self::with_epoch(config, EpochHandle::default())
    }

    /// Creates a store observing a shared engine epoch.
    #[must_use]
    pub fn with_epoch(config: RuntimeConfig, epoch: EpochHandle) -> Self {
        Self::with_gc_storage(config, epoch, Vec::new(), None)
    }

    pub(crate) fn with_epoch_and_gc_arena(
        config: RuntimeConfig,
        epoch: EpochHandle,
        gc_objects: Vec<Weak<GcObject>>,
        gc_pool: GcPool,
    ) -> Self {
        Self::with_gc_storage(config, epoch, gc_objects, Some(gc_pool))
    }

    fn with_gc_storage(
        config: RuntimeConfig,
        epoch: EpochHandle,
        gc_objects: Vec<Weak<GcObject>>,
        gc_pool: Option<GcPool>,
    ) -> Self {
        debug_assert!(gc_objects.is_empty());
        Self {
            observer: None,
            identity: StoreIdentity::default(),
            backtrace: crate::backtrace::BacktraceState::default(),
            config,
            fuel: None,
            call_depth: 0,
            gc_objects,
            gc_accounting: crate::gc::GcAccounting::default(),
            gc_step: crate::gc::GcStepState::default(),
            gc_pool,
            instance_allocator: None,
            admission_rejected: false,
            failed_instances: Vec::new(),
            cancellation: CancellationHandle::default(),
            epoch,
            epoch_deadline: None,
            cooperative_yield_interval: None,
            checkpoints_since_yield: 0,
            cooperative_yield_count: 0,
            async_execution: false,
        }
    }

    /// Creates a store using default resource policy.
    #[must_use]
    pub fn default_config() -> Self {
        Self::new(RuntimeConfig::default())
    }

    /// Whether automatic instance admission has rejected any attempt on this Store.
    /// Sticky diagnostic flag; a fresh Store starts with `false`.
    #[must_use]
    pub const fn instance_admission_rejected(&self) -> bool {
        self.admission_rejected
    }

    /// Replaces the remaining execution fuel.
    pub const fn set_fuel(&mut self, fuel: u64) {
        self.fuel = Some(fuel);
    }

    /// Removes the fuel limit.
    pub const fn clear_fuel(&mut self) {
        self.fuel = None;
    }

    /// Returns remaining fuel, or `None` when unlimited.
    #[must_use]
    pub const fn fuel(&self) -> Option<u64> {
        self.fuel
    }

    /// Returns a thread-safe handle that may cancel this store's execution.
    #[must_use]
    pub fn cancellation_handle(&self) -> CancellationHandle {
        self.cancellation.clone()
    }

    /// Clears a previous cancellation request before a later invocation.
    pub fn reset_cancellation(&self) {
        self.cancellation
            .0
            .cancelled
            .store(false, Ordering::Release);
    }

    /// Sets an absolute epoch at which execution must stop.
    pub const fn set_epoch_deadline(&mut self, deadline: u64) {
        self.epoch_deadline = Some(deadline);
    }

    /// Removes the epoch deadline.
    pub const fn clear_epoch_deadline(&mut self) {
        self.epoch_deadline = None;
    }

    /// Returns the shared epoch handle observed by this store.
    #[must_use]
    pub fn epoch_handle(&self) -> EpochHandle {
        self.epoch.clone()
    }

    /// Configures cooperative thread yielding after a number of execution checkpoints.
    ///
    /// Passing `None` preserves fully synchronous execution without scheduler yields.
    pub const fn set_cooperative_yield_interval(&mut self, interval: Option<NonZeroU64>) {
        self.cooperative_yield_interval = interval;
        self.checkpoints_since_yield = 0;
    }

    /// Returns the configured cooperative yield interval.
    #[must_use]
    pub const fn cooperative_yield_interval(&self) -> Option<NonZeroU64> {
        self.cooperative_yield_interval
    }

    /// Returns how many cooperative scheduler yields this Store has performed.
    #[must_use]
    pub const fn cooperative_yield_count(&self) -> u64 {
        self.cooperative_yield_count
    }

    /// Drive asynchronous imports on the calling worker for the duration of an operation.
    /// Useful for start functions and borrowed stores in bounded HTTP worker pools.
    /// The worker waits for the guest to finish. Use an `AsyncExecutor` to return a future.
    pub fn with_async_support<T>(&mut self, operation: impl FnOnce(&mut Self) -> T) -> T {
        let previous = std::mem::replace(&mut self.async_execution, true);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| operation(self)));
        self.async_execution = previous;
        match result {
            Ok(value) => value,
            Err(payload) => std::panic::resume_unwind(payload),
        }
    }

    pub(crate) const fn set_async_execution(&mut self, enabled: bool) {
        self.async_execution = enabled;
    }

    pub(crate) const fn async_execution_enabled(&self) -> bool {
        self.async_execution
    }

    pub(crate) const fn config(&self) -> RuntimeConfig {
        self.config
    }

    pub(crate) fn consume_fuel(&mut self) -> Result<(), Trap> {
        self.check_interrupt()?;
        if let Some(fuel) = &mut self.fuel {
            if *fuel == 0 {
                return Err(Trap::OutOfFuel);
            }
            *fuel -= 1;
        }
        if let Some(interval) = self.cooperative_yield_interval {
            self.checkpoints_since_yield = self.checkpoints_since_yield.saturating_add(1);
            if self.checkpoints_since_yield >= interval.get() {
                self.checkpoints_since_yield = 0;
                self.cooperative_yield_count = self.cooperative_yield_count.saturating_add(1);
                std::thread::yield_now();
            }
        }
        Ok(())
    }

    /// Performs the same instruction checkpoint used by the interpreter for a native backend.
    ///
    /// # Errors
    /// Returns the active cancellation, epoch, or fuel trap before the instruction executes.
    pub fn native_checkpoint(&mut self) -> Result<(), Trap> {
        self.consume_fuel()
    }

    pub(crate) const fn native_execution_allowed(&self) -> bool {
        self.cooperative_yield_interval.is_none()
    }

    pub(crate) fn consume_fuel_batch(&mut self, amount: u64) -> Result<(), Trap> {
        self.check_interrupt()?;
        if let Some(fuel) = &mut self.fuel {
            if *fuel < amount {
                *fuel = 0;
                return Err(Trap::OutOfFuel);
            }
            *fuel -= amount;
        }
        Ok(())
    }

    /// Checks cancellation and epoch deadlines without consuming guest fuel.
    ///
    /// Host-side schedulers must call this while waiting outside the interpreter.
    ///
    /// # Errors
    ///
    /// Returns a cancellation or epoch-deadline trap when execution must stop.
    pub fn check_interrupt(&self) -> Result<(), Trap> {
        if self.cancellation.is_cancelled() {
            return Err(Trap::Cancelled);
        }
        if self
            .epoch_deadline
            .is_some_and(|deadline| self.epoch.current() >= deadline)
        {
            return Err(Trap::EpochDeadlineReached);
        }
        Ok(())
    }

    pub(crate) fn register_interrupt_waker(&self, waker: &Waker) {
        register_waker(&self.cancellation.0.waiters, waker);
        register_waker(&self.epoch.0.waiters, waker);
    }

    pub(crate) fn unregister_interrupt_waker(&self, waker: &Waker) {
        unregister_waker(&self.cancellation.0.waiters, waker);
        unregister_waker(&self.epoch.0.waiters, waker);
    }

    pub(crate) fn enter_call(&mut self) -> Result<(), Trap> {
        if self.call_depth >= self.config.max_call_depth {
            return Err(Trap::CallStackExhausted);
        }
        self.call_depth += 1;
        Ok(())
    }

    /// Returns an opaque identity for binding a continuation to this Store.
    /// Moving a Store retains its identity. Cloning a Store creates a fresh identity.
    #[must_use]
    pub fn continuation_identity(&self) -> Arc<()> {
        self.identity.0.clone()
    }

    pub(crate) fn exit_call(&mut self) {
        self.call_depth = self.call_depth.saturating_sub(1);
    }

    pub(crate) fn with_restored_call_depth<T>(
        &mut self,
        operation: impl FnOnce(&mut Self) -> T,
    ) -> T {
        let previous = self.call_depth;
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| operation(self)));
        self.call_depth = previous;
        match result {
            Ok(value) => value,
            Err(panic) => std::panic::resume_unwind(panic),
        }
    }

    pub(crate) fn retain_failed_instance(&mut self, instance: Instance) {
        self.failed_instances.push(instance);
    }

    // A constructor rejected before reservation still counts as a failed attempt.
    pub(crate) fn record_gc_rejection(&self) {
        self.gc_accounting.failed();
    }

    pub(crate) fn allocate_gc(
        &mut self,
        type_index: TypeIndex,
        gc_type: Arc<crate::value::GcType>,
        kind: GcKind,
        slots: usize,
        initialize: impl FnOnce(&mut Vec<Value>) -> Result<(), Trap>,
    ) -> Result<GcReference, Trap> {
        let Some(bytes) = crate::gc::allocation_bytes(slots, gc_type.supertypes.len()) else {
            self.gc_accounting.failed();
            return Err(Trap::GcBytesExhausted);
        };
        if self.config.max_gc_objects == 0 || bytes > self.config.max_gc_bytes {
            self.gc_accounting.failed();
            return Err(if self.config.max_gc_objects == 0 {
                Trap::GcHeapExhausted
            } else {
                Trap::GcBytesExhausted
            });
        }
        // Bound stale weak tracking entries too, even when ordinary Arc destruction
        // has already refunded the live allocation budget.
        let collected = self.gc_objects.len() >= self.config.max_gc_objects;
        if collected {
            self.collect_gc_with_reason(true);
        }
        let reservation = self.gc_accounting.reserve(bytes, self.config);
        let mut charge = if let Ok(charge) = reservation {
            charge
        } else {
            if !collected {
                self.collect_gc_with_reason(true);
            }
            self.gc_accounting
                .reserve(bytes, self.config)
                .inspect_err(|_| self.gc_accounting.failed())?
        };
        self.gc_objects
            .try_reserve(1)
            .map_err(|_| Trap::GcAllocationFailed)?;
        let mut values = self
            .gc_pool
            .as_ref()
            .and_then(|pool| pool.take_payload(slots))
            .unwrap_or_default();
        values
            .try_reserve_exact(slots)
            .map_err(|_| Trap::GcAllocationFailed)?;
        initialize(&mut values)?;
        debug_assert_eq!(values.len(), slots);
        let kind = match kind {
            GcKind::Struct => GcObjectKind::Struct(values),
            GcKind::Array => GcObjectKind::Array(values),
        };
        charge.commit();
        let object = Arc::new(GcObject {
            type_index,
            gc_type,
            kind: std::sync::Mutex::new(kind),
            pool: self.gc_pool.clone(),
            _charge: charge,
        });
        self.gc_objects.push(Arc::downgrade(&object));
        Ok(GcReference(object))
    }

    /// Returns lifetime and collector statistics for this allocation domain.
    /// Store clones share the ledger; fresh Stores (including pooled Stores) do not.
    /// This does not collect or scan the heap, and does not consume fuel.
    #[must_use]
    pub fn gc_stats(&self) -> GcStats {
        self.gc_accounting.snapshot()
    }

    /// Runs a cycle-aware tracing collection and returns the remaining tracked object count.
    /// Busy/poisoned candidate locks conservatively defer reclamation; inspect
    /// [`GcStats::deferred_collections`]. Cross-registry/opaque cycles may be retained.
    pub fn collect_gc(&mut self) -> usize {
        self.collect_gc_with_reason(false)
    }

    /// Performs a bounded candidate-local graph step without running Value destructors.
    /// No full-registry scan, automatic full fallback or pending release occurs here.
    /// Call [`Self::release_gc_pending`] explicitly before the next pinning step.
    /// Registry completion does not imply that cross-batch/opaque cycles were reclaimed.
    ///
    /// # Errors
    /// Returns cancellation/epoch traps at entry, preserving progress and pending ownership.
    /// Guest fuel is not consumed; cancellation arriving during a batch is observed next call.
    pub fn collect_gc_step(
        &mut self,
        budget: crate::GcWorkBudget,
    ) -> Result<crate::GcStepReport, Trap> {
        let observation = crate::observer::ExecutionObservation::start(self.observer());
        if let Err(trap) = self.check_interrupt() {
            if let Some(observation) = observation {
                observation.finish_resource(
                    crate::ObservedOperation::GcStep,
                    crate::ObservedOutcome::Failure,
                    Some(&trap),
                    crate::ResourceObservation::Gc(self.gc_observation(
                        None,
                        false,
                        crate::gc::CollectionWork::default(),
                        0,
                    )),
                );
            }
            return Err(trap);
        }
        let started = std::time::Instant::now();
        let report = self.gc_step.step(&self.gc_objects, budget);
        self.gc_accounting.stepped(report, started.elapsed());
        if let Some(observation) = observation {
            observation.finish_resource(
                crate::ObservedOperation::GcStep,
                crate::ObservedOutcome::Success,
                None,
                crate::ResourceObservation::Gc(self.gc_observation(
                    Some(report),
                    false,
                    crate::gc::CollectionWork::default(),
                    0,
                )),
            );
        }
        Ok(report)
    }

    /// Number of candidate pins waiting for explicit release; does not scan the registry.
    #[must_use]
    pub fn gc_pending_release_objects(&self) -> usize {
        self.gc_step.pending_objects()
    }

    /// Restarts bounded enumeration at the next step. Does not drop a pending batch,
    /// run destructors, collect or consume fuel; pending pins still require release.
    pub fn restart_gc_pass(&mut self) {
        self.gc_step.reset_cursor();
    }

    /// Releases the single pending batch, returning its pin count, not reclaimed objects.
    /// **Unbounded cleanup:** can run host destructors/Arc cascades and recycle buffers.
    /// Allowed even after cancellation. No candidate graph lock is held during release.
    /// Dropping the Store also releases this ownership; it never leaks abandoned batches.
    pub fn release_gc_pending(&mut self) -> usize {
        let observation = crate::observer::ExecutionObservation::start(self.observer());
        let count = self.release_gc_pending_unobserved();
        if let Some(observation) = observation {
            observation.finish_resource(
                crate::ObservedOperation::GcRelease,
                crate::ObservedOutcome::Success,
                None,
                crate::ResourceObservation::Gc(self.gc_observation(
                    None,
                    false,
                    crate::gc::CollectionWork::default(),
                    count,
                )),
            );
        }
        count
    }

    fn release_gc_pending_unobserved(&mut self) -> usize {
        let started = std::time::Instant::now();
        let count = self.gc_step.release();
        if count != 0 {
            self.gc_accounting.released_pending(started.elapsed());
        }
        count
    }

    fn collect_gc_with_reason(&mut self, pressure: bool) -> usize {
        let observation = crate::observer::ExecutionObservation::start(self.observer());
        let started = std::time::Instant::now();
        self.gc_step.reset_cursor();
        let released = self.release_gc_pending_unobserved();
        let work = crate::gc::collect_candidates(&self.gc_objects);
        self.gc_objects.retain(|object| object.strong_count() > 0);
        self.gc_accounting
            .collected(work, started.elapsed(), pressure);
        if let Some(observation) = observation {
            observation.finish_resource(
                crate::ObservedOperation::GcCollect,
                crate::ObservedOutcome::Success,
                None,
                crate::ResourceObservation::Gc(self.gc_observation(None, pressure, work, released)),
            );
        }
        self.gc_objects.len()
    }

    fn gc_observation(
        &self,
        step: Option<crate::GcStepReport>,
        pressure: bool,
        work: crate::gc::CollectionWork,
        released_pins: usize,
    ) -> crate::GcObservation {
        let stats = self.gc_stats();
        crate::GcObservation {
            pressure,
            deferred: work.deferred,
            step,
            live_objects: stats.live_objects,
            live_bytes: stats.live_bytes,
            scanned_objects: work.objects,
            scanned_values: work.values,
            released_pins,
            pending_release_objects: self.gc_pending_release_objects(),
        }
    }

    /// Returns the number of currently tracked live GC objects.
    #[must_use]
    pub fn gc_object_count(&self) -> usize {
        self.gc_objects
            .iter()
            .filter(|object| object.strong_count() > 0)
            .count()
    }

    pub(crate) fn take_recyclable_gc_arena(&mut self) -> Vec<Weak<GcObject>> {
        // Failed instances can retain pool reservations and their allocations. Release them before
        // caching this Store's tracking container. Collection breaks unreachable guest GC cycles;
        // externally rooted objects remain valid but are no longer owned by this destroyed Store.
        // A host-provided Waker is allowed to panic. Store destruction still has to release every
        // failed instance and recyclable allocation, so contain that panic at this cleanup edge.
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.cancellation.cancel();
        }));
        self.failed_instances.clear();
        self.collect_gc();
        self.gc_objects.clear();
        std::mem::take(&mut self.gc_objects)
    }
}

fn register_waker(waiters: &std::sync::Mutex<Vec<Waker>>, waker: &Waker) {
    let mut waiters = waiters
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if !waiters.iter().any(|registered| registered.will_wake(waker)) {
        waiters.push(waker.clone());
    }
}

fn wake_waiters(waiters: &std::sync::Mutex<Vec<Waker>>) {
    let waiters = {
        let mut registered = waiters
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        std::mem::take(&mut *registered)
    };
    for waker in waiters {
        waker.wake();
    }
}

fn unregister_waker(waiters: &std::sync::Mutex<Vec<Waker>>, waker: &Waker) {
    waiters
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .retain(|registered| !registered.will_wake(waker));
}

impl Default for Store {
    fn default() -> Self {
        Self::default_config()
    }
}
