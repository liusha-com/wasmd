//! Dependency-free, bounded delivery of value-free runtime observations.

use std::{
    fmt,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Instant,
};

/// Fixed-cardinality operation label. New operations may be added in later milestones.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum ObservedOperation {
    /// Decode, validate and prepare code, including text parsing when applicable.
    Compile,
    /// Link, allocate and initialize an instance, including its start function.
    Instantiate,
    /// One Core continuation, from first valid resume to a terminal result.
    Call,
    /// One host dispatch, including all resumable polls or future suspension.
    HostCall,
    /// A structured Trap escaping a Core continuation, including process control.
    Trap,
    /// Remaining metered Store fuel at a Core continuation's terminal result.
    Fuel,
    /// A full collection, explicit or requested by allocation pressure.
    GcCollect,
    /// One bounded graph step, including entry interruption and no-work statuses.
    GcStep,
    /// Explicit release of pending GC pins (not Store teardown).
    GcRelease,
    /// One completed pool admission/initialization attempt.
    PoolAdmission,
    /// An explicitly requested cumulative pool accounting snapshot.
    PoolState,
}

/// Fixed-cardinality terminal categories. Never includes trap payloads or error text.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum ObservedTrap {
    /// Arithmetic, memory, table, reference, or other guest execution fault.
    Fault,
    /// Stack, GC, or atomic-waiter resource exhaustion.
    ResourceLimit,
    /// Execution fuel was exhausted.
    FuelExhausted,
    /// Cooperative cancellation was observed by execution.
    Cancelled,
    /// An epoch deadline was reached.
    EpochDeadline,
    /// Guest process exit; status is intentionally omitted.
    ProcessExit,
    /// Guest process signal; signal number is intentionally omitted.
    ProcessSignal,
    /// Escaping WebAssembly exception; tag and payload are intentionally omitted.
    Exception,
    /// Host failure, including a converted host panic; text is intentionally omitted.
    Host,
    /// A synchronous Store attempted to execute an asynchronous host function.
    AsyncRequired,
}

impl ObservedTrap {
    fn classify(trap: &crate::Trap) -> Self {
        use crate::Trap;
        match trap {
            Trap::CallStackExhausted
            | Trap::ValueStackExhausted
            | Trap::GcHeapExhausted
            | Trap::GcBytesExhausted
            | Trap::GcAllocationFailed
            | Trap::AtomicWaitersExhausted => Self::ResourceLimit,
            Trap::OutOfFuel => Self::FuelExhausted,
            Trap::Cancelled => Self::Cancelled,
            Trap::EpochDeadlineReached => Self::EpochDeadline,
            Trap::ProcessExit(_) => Self::ProcessExit,
            Trap::ProcessSignal(_) => Self::ProcessSignal,
            Trap::UncaughtException(_) => Self::Exception,
            Trap::Host(_) => Self::Host,
            Trap::AsyncRequired => Self::AsyncRequired,
            _ => Self::Fault,
        }
    }
}

/// Fixed-cardinality artifact label; never a module name, hash or path.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum ObservedArtifact {
    /// A WebAssembly Core module.
    Core,
    /// A WebAssembly component.
    Component,
    /// Store allocation-domain or shared pool state, not one artifact identity.
    Runtime,
}

/// Coarse result without error text, guest values or host diagnostics.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ObservedOutcome {
    /// The operation returned successfully, including GC no-work reports and snapshots.
    Success,
    /// The instrumented operation returned `Err`.
    Failure,
}

/// One completed operation, without references to execution state or guest data.
/// Duration is a measurement, not a metric label. No event is emitted on unwind.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub struct RuntimeEvent {
    /// Operation that completed.
    pub operation: ObservedOperation,
    /// Artifact category.
    pub artifact: ObservedArtifact,
    /// Coarse result.
    pub outcome: ObservedOutcome,
    /// Monotonic elapsed nanoseconds, saturating at `u64::MAX`, excluding delivery.
    /// Call/HostCall include suspension time. Trap/Fuel are instantaneous (zero).
    pub elapsed_ns: u64,
    /// Coarse failure for Call/HostCall/Trap or a GC step interrupted at entry.
    pub trap: Option<ObservedTrap>,
    /// Numeric gauge, never a label or consumed-fuel delta; present only for Fuel.
    pub fuel_remaining: Option<u64>,
    /// Bounded, value-only resource measurements. Numeric fields must not be labels.
    pub resources: Option<ResourceObservation>,
}

/// Bounded resource observations, without handles, names, or guest roots.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum ResourceObservation {
    /// Store-domain GC state after a returned operation.
    Gc(GcObservation),
    /// Cumulative accounting of one shared pool, sampled under its lock.
    Pool(PoolObservation),
}

/// GC work and post-operation gauges. Counts are measurements, not labels.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub struct GcObservation {
    /// Full collection was requested by allocation pressure.
    pub pressure: bool,
    /// Candidate contention conservatively deferred full reclamation.
    pub deferred: bool,
    /// Bounded-step report, absent on other operations or an entry interrupt.
    pub step: Option<crate::GcStepReport>,
    /// Charged objects in the shared Store allocation domain after the operation.
    pub live_objects: usize,
    /// Charged logical bytes, not RSS.
    pub live_bytes: usize,
    /// Candidates scanned by this full collection; zero on other operations.
    pub scanned_objects: usize,
    /// Value slots visited by this full collection; zero on other operations.
    pub scanned_values: u64,
    /// Pins released by this operation, not a count of reclaimed objects.
    pub released_pins: usize,
    /// Pins still owned by the Store after this operation.
    pub pending_release_objects: usize,
}

/// Fixed-cardinality pool operation result; no error text or module identity.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum ObservedPoolStatus {
    /// Admission and initialization returned an instance.
    Initialized,
    /// Capacity was occupied; guest initialization was not attempted.
    Exhausted,
    /// Reservation size overflowed or exceeded the pool's total byte budget.
    ReservationTooLarge,
    /// An admitted initialization returned an error.
    InitializationFailed,
    /// Explicit cumulative snapshot, not a transition or delta.
    Snapshot,
}

/// Consistent pool counters and gauges; concurrent work may be included.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub struct PoolObservation {
    /// Completed boundary or explicit sampling reason.
    pub status: ObservedPoolStatus,
    /// Shared accounting snapshot. Never sum repeated cumulative counter snapshots.
    pub metrics: crate::PoolMetrics,
}

/// Trusted, synchronous observer. Implementations must return promptly and must not
/// block on runtime work. Queueing, storage, I/O and their bounds belong to the adapter.
/// Callbacks for one handle never overlap; reentrant/concurrent events may be dropped.
/// Ordinary unwind panics quarantine the handle; aborts and panic hooks are not isolated.
pub trait Observer: Send + Sync {
    /// Receives a completed operation with no guest-owned references.
    fn on_event(&self, event: &RuntimeEvent);
}

/// Delivery counters. Concurrent reads are approximate, not a transactional snapshot.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ObserverStats {
    /// Callback attempts, including one that panicked; never exceeds the handle's budget.
    pub attempted: usize,
    /// Suppressed events, saturating at `usize::MAX`.
    pub suppressed: usize,
    /// Whether an observer callback panicked and disabled subsequent delivery.
    pub panicked: bool,
}

struct State {
    observer: Arc<dyn Observer>,
    max_events: usize,
    attempted: AtomicUsize,
    suppressed: AtomicUsize,
    active: AtomicBool,
    panicked: AtomicBool,
}

/// Shared, finite-lifetime event budget and panic quarantine for one observer.
/// Clones share all counters. Construct a new handle to start a new budget; there is
/// no implicit reset, retained event buffer, background worker, or third-party dependency.
#[derive(Clone)]
pub struct ObserverHandle(Arc<State>);

impl fmt::Debug for ObserverHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Never invoke user-provided Debug implementations or expose their contents.
        f.debug_struct("ObserverHandle")
            .field("max_events", &self.0.max_events)
            .field("stats", &self.stats())
            .finish_non_exhaustive()
    }
}

impl ObserverHandle {
    /// Creates an explicitly bounded handle. Zero suppresses all delivery.
    #[must_use]
    pub fn new(observer: Arc<dyn Observer>, max_events: usize) -> Self {
        Self(Arc::new(State {
            observer,
            max_events,
            attempted: AtomicUsize::new(0),
            suppressed: AtomicUsize::new(0),
            active: AtomicBool::new(false),
            panicked: AtomicBool::new(false),
        }))
    }

    /// Reads delivery counters without calling the observer.
    #[must_use]
    pub fn stats(&self) -> ObserverStats {
        ObserverStats {
            attempted: self.0.attempted.load(Ordering::Relaxed),
            suppressed: self.0.suppressed.load(Ordering::Relaxed),
            panicked: self.0.panicked.load(Ordering::Relaxed),
        }
    }

    /// Instruments one Result-returning boundary. The original result is unchanged.
    /// Nested instrumented operations have independent inclusive durations; events
    /// represent completions, not balanced start/end spans. Runtime panics propagate.
    ///
    /// # Errors
    /// Returns the operation's original error without inspecting or formatting it.
    pub fn observe<T, E>(
        &self,
        operation: ObservedOperation,
        artifact: ObservedArtifact,
        run: impl FnOnce() -> Result<T, E>,
    ) -> Result<T, E> {
        // Exhausted/disabled handles do not read a clock or inspect runtime results.
        if self.0.panicked.load(Ordering::Relaxed)
            || self.0.attempted.load(Ordering::Relaxed) >= self.0.max_events
        {
            self.suppress();
            return run();
        }
        let start = Instant::now();
        let result = run();
        self.deliver(RuntimeEvent {
            operation,
            artifact,
            outcome: if result.is_ok() {
                ObservedOutcome::Success
            } else {
                ObservedOutcome::Failure
            },
            elapsed_ns: u64::try_from(start.elapsed().as_nanos()).unwrap_or(u64::MAX),
            trap: None,
            fuel_remaining: None,
            resources: None,
        });
        result
    }

    fn suppress(&self) {
        let _ = self
            .0
            .suppressed
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
                Some(n.saturating_add(1))
            });
    }

    fn deliver(&self, event: RuntimeEvent) {
        // Nonblocking serialization also breaks cycles across observers without TLS.
        if self
            .0
            .active
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            self.suppress();
            return;
        }
        let _active = Active(&self.0.active);
        if self.0.panicked.load(Ordering::Relaxed)
            || self.0.attempted.load(Ordering::Relaxed) >= self.0.max_events
        {
            self.suppress();
            return;
        }
        // Only this active callback may increment attempted, so it cannot overflow.
        self.0.attempted.fetch_add(1, Ordering::Relaxed);
        if let Err(payload) = catch_unwind(AssertUnwindSafe(|| self.0.observer.on_event(&event))) {
            self.0.panicked.store(true, Ordering::Relaxed);
            // A custom panic payload may itself panic on Drop. Quarantine first and
            // contain that secondary unwind too; never recursively drop its payload.
            if let Err(secondary) = catch_unwind(AssertUnwindSafe(|| drop(payload))) {
                std::mem::forget(secondary);
            }
        }
    }
}

/// A pinned delivery policy, with no guest roots and no callback on Drop.
pub(crate) struct ExecutionObservation {
    observer: ObserverHandle,
    start: Option<Instant>,
}

impl ExecutionObservation {
    pub(crate) fn finish_resource(
        self,
        operation: ObservedOperation,
        outcome: ObservedOutcome,
        error: Option<&crate::Trap>,
        resources: ResourceObservation,
    ) {
        self.observer.deliver(RuntimeEvent {
            operation,
            artifact: ObservedArtifact::Runtime,
            outcome,
            elapsed_ns: self.start.map_or(0, |start| {
                u64::try_from(start.elapsed().as_nanos()).unwrap_or(u64::MAX)
            }),
            trap: error.map(ObservedTrap::classify),
            fuel_remaining: None,
            resources: Some(resources),
        });
    }

    pub(crate) fn start(observer: Option<&ObserverHandle>) -> Option<Self> {
        observer.map(|observer| Self {
            start: (!observer.0.panicked.load(Ordering::Relaxed)
                && observer.0.attempted.load(Ordering::Relaxed) < observer.0.max_events)
                .then(Instant::now),
            observer: observer.clone(),
        })
    }

    pub(crate) fn finish(
        self,
        operation: ObservedOperation,
        error: Option<&crate::Trap>,
        fuel: Option<u64>,
    ) {
        let event = RuntimeEvent {
            operation,
            artifact: ObservedArtifact::Core,
            outcome: if error.is_some() {
                ObservedOutcome::Failure
            } else {
                ObservedOutcome::Success
            },
            elapsed_ns: self.start.map_or(0, |start| {
                u64::try_from(start.elapsed().as_nanos()).unwrap_or(u64::MAX)
            }),
            trap: error.map(ObservedTrap::classify),
            fuel_remaining: None,
            resources: None,
        };
        self.observer.deliver(event);
        if operation == ObservedOperation::Call {
            if error.is_some() {
                self.observer.deliver(RuntimeEvent {
                    operation: ObservedOperation::Trap,
                    elapsed_ns: 0,
                    ..event
                });
            }
            if let Some(remaining) = fuel {
                self.observer.deliver(RuntimeEvent {
                    operation: ObservedOperation::Fuel,
                    outcome: if matches!(error, Some(crate::Trap::OutOfFuel)) {
                        ObservedOutcome::Failure
                    } else {
                        ObservedOutcome::Success
                    },
                    elapsed_ns: 0,
                    trap: None,
                    fuel_remaining: Some(remaining),
                    ..event
                });
            }
        }
    }
}

struct Active<'a>(&'a AtomicBool);

impl Drop for Active<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}
