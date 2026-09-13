//! Bounded admission and scrubbed allocation reuse; live instances are never reset.
use crate::value::GcObject;
use crate::{EpochHandle, Instance, InstancePre, InstantiationError, RuntimeConfig, Store, Value};
use std::ops::{Deref, DerefMut};
use std::sync::Weak;
use std::sync::{Arc, Mutex, MutexGuard};

/// Limits for one Core instance admission pool.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PoolConfig {
    /// Maximum simultaneous reservations, including escaped resources and failed instances.
    pub max_instances: usize,
    /// Aggregate logical capacity of module-defined memories and table slots, in bytes.
    /// Reservations cover their declared/Store growth ceilings, not only initial sizes.
    /// Excludes imported resources, compiled code, allocator overhead, stacks and GC objects.
    pub max_reserved_bytes: u64,
}

/// Independent upper bounds for scrubbed idle allocations retained by a pool.
///
/// A zero field disables caching for that allocation class. Idle allocations do not count as
/// live instance reservations; these limits bound the allocator capacity retained after release.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct PoolReuseConfig {
    /// Maximum combined capacity of cached linear-memory buffers, in bytes.
    pub max_idle_memory_bytes: u64,
    /// Maximum combined capacity of cached table buffers, in element slots.
    pub max_idle_table_elements: usize,
    /// Maximum combined capacity of cached locals/operand buffers, in `Value` slots.
    pub max_idle_operand_values: usize,
    /// Maximum combined capacity of cached Store GC tracking arenas, in weak-reference slots.
    pub max_idle_gc_slots: usize,
    /// Maximum combined capacity of cached GC struct/array payload buffers, in `Value` slots.
    pub max_idle_gc_payload_values: usize,
}

/// An atomic snapshot of pool admission accounting.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct PoolMetrics {
    /// Outstanding reservations, not merely live lease wrappers.
    pub in_use: usize,
    /// Logical memory/table capacity retained by outstanding reservations.
    pub reserved_bytes: u64,
    /// Maximum outstanding reservation count observed.
    pub peak_in_use: usize,
    /// Maximum aggregate reserved capacity observed.
    pub peak_reserved_bytes: u64,
    /// Successfully admitted attempts, including subsequent initialization failures.
    pub admitted: u64,
    /// Reservations finally refunded after the last resource owner was released.
    /// Cumulative and saturating; dropping a lease alone need not increment it.
    pub released: u64,
    /// Admission/size failures before guest initialization.
    pub rejected: u64,
    /// Admitted attempts that failed initialization or unwound.
    pub failed: u64,
    /// Allocator capacity currently retained for scrubbed linear memories.
    pub idle_memory_bytes: u64,
    /// Allocator capacity currently retained for scrubbed table storage.
    pub idle_table_elements: usize,
    /// Allocator capacity currently retained for scrubbed locals/operand storage.
    pub idle_operand_values: usize,
    /// Allocator capacity currently retained for empty Store GC tracking arenas.
    pub idle_gc_slots: usize,
    /// Allocator capacity currently retained for scrubbed GC payload buffers.
    pub idle_gc_payload_values: usize,
    /// Successful memory/table/operand/GC arena cache acquisitions.
    pub reuse_hits: u64,
    /// Cache acquisitions that had to start with a fresh allocation.
    pub reuse_misses: u64,
    /// Released allocations discarded or evicted to enforce idle-cache budgets.
    pub reuse_evictions: u64,
}

/// Pool construction, admission or initialization failure.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PoolError {
    /// Instance count must be nonzero.
    InvalidConfig,
    /// The request cannot fit the configured byte budget, or its capacity overflows.
    ReservationTooLarge,
    /// Existing reservations occupy the count or aggregate-byte budget. There is no wait queue.
    Exhausted,
    /// Guest allocation, initialization or start failed after admission.
    Instantiation(InstantiationError),
}

impl std::fmt::Display for PoolError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidConfig => f.write_str("pool max_instances must be nonzero"),
            Self::ReservationTooLarge => f.write_str("instance capacity exceeds pool byte budget"),
            Self::Exhausted => f.write_str("instance pool admission exhausted"),
            Self::Instantiation(error) => write!(f, "pool instantiation failed: {error}"),
        }
    }
}

impl std::error::Error for PoolError {}

/// Bounds the process-local snapshot cache, including negative eligibility entries.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SnapshotCacheConfig {
    /// Maximum retained prepared-module identities. Zero disables capture.
    pub max_entries: usize,
    /// Aggregate logical image payload limit, separate from live/idle pool budgets.
    pub max_bytes: u64,
}

/// Snapshot policy observations shared across every Store using an allocator.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SnapshotCacheMetrics {
    /// Cached initialized images used, excluding first capture.
    pub hits: u64,
    /// Successfully captured images.
    pub captures: u64,
    /// Attempts that used ordinary pooled initialization instead of an image.
    pub fallbacks: u64,
    /// Retained identities, including unsupported modules (never their host bindings).
    pub entries: usize,
    /// Retained logical image payload bytes; not a process RSS measurement.
    pub bytes: u64,
}

#[derive(Debug, Default)]
struct SnapshotCache {
    entries: Vec<(crate::PreparedModule, Option<crate::InstanceSnapshot>)>,
    metrics: SnapshotCacheMetrics,
}

/// Shared admission/reuse policy for independently linked Core modules, including those inside
/// Components. It never caches a request's imports, WASI context, live instance or Store.
#[derive(Clone, Debug)]
pub struct InstanceAllocator {
    accounting: Arc<Accounting>,
    snapshots: Option<(SnapshotCacheConfig, Arc<Mutex<SnapshotCache>>)>,
}

impl InstanceAllocator {
    /// Creates a shared allocator with optional best-effort, bounded initialization images.
    ///
    /// # Errors
    /// Rejects zero instance capacity. All idle and image budgets may be zero.
    pub fn new(
        config: PoolConfig,
        reuse: PoolReuseConfig,
        snapshots: Option<SnapshotCacheConfig>,
    ) -> Result<Self, PoolError> {
        if config.max_instances == 0 {
            return Err(PoolError::InvalidConfig);
        }
        Ok(Self {
            accounting: Arc::new(Accounting {
                config,
                reuse,
                state: Mutex::new(PoolState::default()),
            }),
            snapshots: snapshots
                .map(|config| (config, Arc::new(Mutex::new(SnapshotCache::default())))),
        })
    }

    /// Binds fresh imports while retaining this allocator's shared admission/reuse accounting.
    #[must_use]
    pub fn bind(&self, plan: InstancePre) -> InstancePool {
        InstancePool {
            plan,
            accounting: self.accounting.clone(),
        }
    }

    /// Creates a fresh Store that automatically admits all subsequently instantiated Core
    /// modules through this allocator, including nested Component modules. Explicit
    /// `InstancePool::instantiate` and `InstanceSnapshot::restore` retain their own policies.
    #[must_use]
    pub fn new_store(&self, config: RuntimeConfig, epoch: EpochHandle) -> PoolStore {
        let mut store = Store::with_epoch_and_gc_arena(
            config,
            epoch,
            self.accounting.take_gc_arena().unwrap_or_default(),
            GcPool(self.accounting.clone()),
        );
        store.instance_allocator = Some(self.clone());
        PoolStore {
            store: Some(store),
            accounting: self.accounting.clone(),
        }
    }

    /// Returns shared live and idle accounting.
    /// Snapshots do not invoke observers; use `observe_state` for explicit delivery.
    #[must_use]
    pub fn metrics(&self) -> PoolMetrics {
        self.accounting.lock().metrics
    }

    /// Delivers a cumulative admission/reuse/release snapshot outside accounting locks.
    /// No observer is retained by the allocator. No callback is run during resource Drop.
    pub fn observe_state(&self, observer: &crate::ObserverHandle) {
        self.accounting.observe_state(observer);
    }

    /// Returns shared image accounting, or zero counters when snapshots are disabled.
    #[must_use]
    pub fn snapshot_metrics(&self) -> SnapshotCacheMetrics {
        self.snapshots
            .as_ref()
            .map_or_else(SnapshotCacheMetrics::default, |(_, cache)| {
                cache
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .metrics
            })
    }

    pub(crate) fn instantiate(
        &self,
        plan: &InstancePre,
        store: &mut Store,
    ) -> Result<Instance, InstantiationError> {
        self.bind(plan.clone())
            .instantiate_using(store, |store, reservation| {
                if let Some(image) = self.image(plan, store)? {
                    return image
                        .restore_reserved(store, Some(reservation))
                        .map_err(snapshot_error);
                }
                plan.instantiate_reserved(store, reservation)
            })
            .map(|lease| lease.instance)
            .map_err(|error| match error {
                PoolError::Instantiation(error) => error,
                error => {
                    store.admission_rejected = true;
                    InstantiationError::ResourceLimit(error.to_string())
                }
            })
    }

    fn image(
        &self,
        plan: &InstancePre,
        store: &Store,
    ) -> Result<Option<crate::InstanceSnapshot>, InstantiationError> {
        let Some((config, cache)) = &self.snapshots else {
            return Ok(None);
        };
        // Capture is serialized to bound concurrent temporary images. Eligible modules have
        // neither imports nor start, so no host callback runs while this cache lock is held.
        // Admission uses a separate lock and has already succeeded before reaching this point.
        let mut cache = cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let key = plan.prepared_key();
        if let Some((_, image)) = cache.entries.iter().find(|(key2, _)| key.same_code(key2)) {
            let image = image.clone();
            if image.is_some() {
                cache.metrics.hits = cache.metrics.hits.saturating_add(1);
            } else {
                cache.metrics.fallbacks = cache.metrics.fallbacks.saturating_add(1);
            }
            return Ok(image);
        }
        if cache.entries.len() >= config.max_entries {
            cache.metrics.fallbacks = cache.metrics.fallbacks.saturating_add(1);
            return Ok(None);
        }
        let image = match plan.snapshot(
            store,
            crate::SnapshotConfig {
                max_bytes: config.max_bytes - cache.metrics.bytes,
            },
        ) {
            Ok(image) => {
                cache.metrics.bytes += image.payload_bytes();
                cache.metrics.captures = cache.metrics.captures.saturating_add(1);
                Some(image)
            }
            Err(crate::SnapshotError::Unsupported(_) | crate::SnapshotError::LimitExceeded) => {
                cache.metrics.fallbacks = cache.metrics.fallbacks.saturating_add(1);
                None
            }
            Err(error) => return Err(snapshot_error(error)),
        };
        cache.entries.push((key, image.clone()));
        cache.metrics.entries = cache.entries.len();
        Ok(image)
    }
}

fn snapshot_error(error: crate::SnapshotError) -> InstantiationError {
    match error {
        crate::SnapshotError::Instantiation(error) => error,
        error => InstantiationError::InvalidValidatedModule(error.to_string()),
    }
}

#[derive(Debug)]
struct Accounting {
    config: PoolConfig,
    reuse: PoolReuseConfig,
    state: Mutex<PoolState>,
}

impl Accounting {
    fn observe_state(&self, observer: &crate::ObserverHandle) {
        if let Some(observation) = crate::observer::ExecutionObservation::start(Some(observer)) {
            let metrics = self.lock().metrics;
            observation.finish_resource(
                crate::ObservedOperation::PoolState,
                crate::ObservedOutcome::Success,
                None,
                crate::ResourceObservation::Pool(crate::PoolObservation {
                    status: crate::ObservedPoolStatus::Snapshot,
                    metrics,
                }),
            );
        }
    }

    fn lock(&self) -> MutexGuard<'_, PoolState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn take_memory(&self, minimum: usize) -> Option<Vec<u8>> {
        let mut state = self.lock();
        let index = best_fit(&state.memories, minimum);
        let Some(index) = index else {
            state.metrics.reuse_misses = state.metrics.reuse_misses.saturating_add(1);
            return None;
        };
        let allocation = state.memories.swap_remove(index);
        let capacity = u64::try_from(allocation.capacity()).unwrap_or(u64::MAX);
        state.metrics.idle_memory_bytes = state.metrics.idle_memory_bytes.saturating_sub(capacity);
        state.metrics.reuse_hits = state.metrics.reuse_hits.saturating_add(1);
        Some(allocation)
    }

    fn recycle_memory(&self, mut allocation: Vec<u8>) {
        allocation.fill(0);
        allocation.clear();
        let capacity = u64::try_from(allocation.capacity()).unwrap_or(u64::MAX);
        if capacity == 0 || capacity > self.reuse.max_idle_memory_bytes {
            self.record_eviction(capacity != 0);
            return;
        }
        let mut state = self.lock();
        while state.metrics.idle_memory_bytes > self.reuse.max_idle_memory_bytes - capacity {
            let Some(evicted) = state.memories.pop() else {
                break;
            };
            state.metrics.idle_memory_bytes = state
                .metrics
                .idle_memory_bytes
                .saturating_sub(u64::try_from(evicted.capacity()).unwrap_or(u64::MAX));
            state.metrics.reuse_evictions = state.metrics.reuse_evictions.saturating_add(1);
        }
        state.metrics.idle_memory_bytes += capacity;
        state.memories.push(allocation);
    }

    fn take_table(&self, minimum: usize) -> Option<Vec<Value>> {
        let mut state = self.lock();
        let index = best_fit(&state.tables, minimum);
        let Some(index) = index else {
            state.metrics.reuse_misses = state.metrics.reuse_misses.saturating_add(1);
            return None;
        };
        let allocation = state.tables.swap_remove(index);
        state.metrics.idle_table_elements = state
            .metrics
            .idle_table_elements
            .saturating_sub(allocation.capacity());
        state.metrics.reuse_hits = state.metrics.reuse_hits.saturating_add(1);
        Some(allocation)
    }

    fn recycle_table(&self, mut allocation: Vec<Value>) {
        allocation.clear();
        self.recycle_values_by_kind(allocation, AllocationKind::Table);
    }

    fn take_operand(&self, minimum: usize) -> Option<Vec<Value>> {
        let mut state = self.lock();
        let index = best_fit(&state.operands, minimum);
        let Some(index) = index else {
            state.metrics.reuse_misses = state.metrics.reuse_misses.saturating_add(1);
            return None;
        };
        let allocation = state.operands.swap_remove(index);
        state.metrics.idle_operand_values = state
            .metrics
            .idle_operand_values
            .saturating_sub(allocation.capacity());
        state.metrics.reuse_hits = state.metrics.reuse_hits.saturating_add(1);
        Some(allocation)
    }

    fn recycle_operand(&self, mut allocation: Vec<Value>) {
        allocation.clear();
        self.recycle_values_by_kind(allocation, AllocationKind::Operand);
    }

    fn recycle_values_by_kind(&self, allocation: Vec<Value>, kind: AllocationKind) {
        let capacity = allocation.capacity();
        let limit = match kind {
            AllocationKind::Table => self.reuse.max_idle_table_elements,
            AllocationKind::Operand => self.reuse.max_idle_operand_values,
        };
        if capacity == 0 || capacity > limit {
            self.record_eviction(capacity != 0);
            return;
        }
        let mut state = self.lock();
        let current = match kind {
            AllocationKind::Table => state.metrics.idle_table_elements,
            AllocationKind::Operand => state.metrics.idle_operand_values,
        };
        let mut retained = current;
        let mut evictions = 0_u64;
        {
            let allocations = match kind {
                AllocationKind::Table => &mut state.tables,
                AllocationKind::Operand => &mut state.operands,
            };
            while retained > limit - capacity {
                let Some(evicted) = allocations.pop() else {
                    break;
                };
                retained = retained.saturating_sub(evicted.capacity());
                evictions = evictions.saturating_add(1);
            }
            allocations.push(allocation);
        }
        state.metrics.reuse_evictions = state.metrics.reuse_evictions.saturating_add(evictions);
        match kind {
            AllocationKind::Table => state.metrics.idle_table_elements = retained + capacity,
            AllocationKind::Operand => state.metrics.idle_operand_values = retained + capacity,
        }
    }

    fn take_gc_arena(&self) -> Option<Vec<Weak<GcObject>>> {
        let mut state = self.lock();
        let Some(arena) = state.gc_arenas.pop() else {
            state.metrics.reuse_misses = state.metrics.reuse_misses.saturating_add(1);
            return None;
        };
        state.metrics.idle_gc_slots = state.metrics.idle_gc_slots.saturating_sub(arena.capacity());
        state.metrics.reuse_hits = state.metrics.reuse_hits.saturating_add(1);
        Some(arena)
    }

    fn recycle_gc_arena(&self, mut arena: Vec<Weak<GcObject>>) {
        arena.clear();
        let capacity = arena.capacity();
        if capacity == 0 || capacity > self.reuse.max_idle_gc_slots {
            self.record_eviction(capacity != 0);
            return;
        }
        let mut state = self.lock();
        while state.metrics.idle_gc_slots > self.reuse.max_idle_gc_slots - capacity {
            let Some(evicted) = state.gc_arenas.pop() else {
                break;
            };
            state.metrics.idle_gc_slots = state
                .metrics
                .idle_gc_slots
                .saturating_sub(evicted.capacity());
            state.metrics.reuse_evictions = state.metrics.reuse_evictions.saturating_add(1);
        }
        state.metrics.idle_gc_slots += capacity;
        state.gc_arenas.push(arena);
    }

    fn take_gc_payload(&self, minimum: usize) -> Option<Vec<Value>> {
        let mut state = self.lock();
        let index = best_fit(&state.gc_payloads, minimum);
        let Some(index) = index else {
            state.metrics.reuse_misses = state.metrics.reuse_misses.saturating_add(1);
            return None;
        };
        let allocation = state.gc_payloads.swap_remove(index);
        state.metrics.idle_gc_payload_values = state
            .metrics
            .idle_gc_payload_values
            .saturating_sub(allocation.capacity());
        state.metrics.reuse_hits = state.metrics.reuse_hits.saturating_add(1);
        Some(allocation)
    }

    fn recycle_gc_payload(&self, mut allocation: Vec<Value>) {
        allocation.clear();
        let capacity = allocation.capacity();
        if capacity == 0 || capacity > self.reuse.max_idle_gc_payload_values {
            self.record_eviction(capacity != 0);
            return;
        }
        let mut state = self.lock();
        while state.metrics.idle_gc_payload_values
            > self.reuse.max_idle_gc_payload_values - capacity
        {
            let Some(evicted) = state.gc_payloads.pop() else {
                break;
            };
            state.metrics.idle_gc_payload_values = state
                .metrics
                .idle_gc_payload_values
                .saturating_sub(evicted.capacity());
            state.metrics.reuse_evictions = state.metrics.reuse_evictions.saturating_add(1);
        }
        state.metrics.idle_gc_payload_values += capacity;
        state.gc_payloads.push(allocation);
    }

    fn record_eviction(&self, allocated: bool) {
        if allocated {
            let mut state = self.lock();
            state.metrics.reuse_evictions = state.metrics.reuse_evictions.saturating_add(1);
        }
    }
}

#[derive(Debug, Default)]
struct PoolState {
    metrics: PoolMetrics,
    memories: Vec<Vec<u8>>,
    tables: Vec<Vec<Value>>,
    operands: Vec<Vec<Value>>,
    gc_arenas: Vec<Vec<Weak<GcObject>>>,
    gc_payloads: Vec<Vec<Value>>,
}

#[derive(Clone, Copy)]
enum AllocationKind {
    Table,
    Operand,
}

fn best_fit<T>(allocations: &[Vec<T>], minimum: usize) -> Option<usize> {
    allocations
        .iter()
        .enumerate()
        .filter(|(_, allocation)| allocation.capacity() >= minimum)
        .min_by_key(|(_, allocation)| allocation.capacity())
        .map(|(index, _)| index)
}

/// Shared by every defined resource before guest initialization can expose it.
/// Contains no instance/plan pointer, so accounting creates no ownership cycle.
#[derive(Debug)]
pub(crate) struct Reservation {
    accounting: Arc<Accounting>,
    bytes: u64,
}

impl Reservation {
    pub(crate) fn take_memory(&self, minimum: usize) -> Option<Vec<u8>> {
        self.accounting.take_memory(minimum)
    }

    pub(crate) fn recycle_memory(&self, allocation: Vec<u8>) {
        self.accounting.recycle_memory(allocation);
    }

    pub(crate) fn take_table(&self, minimum: usize) -> Option<Vec<Value>> {
        self.accounting.take_table(minimum)
    }

    pub(crate) fn recycle_table(&self, allocation: Vec<Value>) {
        self.accounting.recycle_table(allocation);
    }

    pub(crate) fn take_operand(&self, minimum: usize) -> Option<Vec<Value>> {
        self.accounting.take_operand(minimum)
    }

    pub(crate) fn recycle_operand(&self, allocation: Vec<Value>) {
        self.accounting.recycle_operand(allocation);
    }
}

/// Recycles GC payload buffers without retaining a Store or instance.
#[derive(Clone, Debug)]
pub(crate) struct GcPool(Arc<Accounting>);

impl GcPool {
    pub(crate) fn take_payload(&self, minimum: usize) -> Option<Vec<Value>> {
        self.0.take_gc_payload(minimum)
    }

    pub(crate) fn recycle_payload(&self, allocation: Vec<Value>) {
        self.0.recycle_gc_payload(allocation);
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        let mut metrics = self.accounting.lock();
        metrics.metrics.in_use -= 1;
        metrics.metrics.reserved_bytes -= self.bytes;
        metrics.metrics.released = metrics.metrics.released.saturating_add(1);
    }
}

struct Attempt {
    accounting: Arc<Accounting>,
    succeeded: bool,
}

impl Drop for Attempt {
    fn drop(&mut self) {
        if !self.succeeded {
            let mut metrics = self.accounting.lock();
            metrics.metrics.failed = metrics.metrics.failed.saturating_add(1);
        }
    }
}

/// Cloneable, nonblocking Core admission pool for one immutable link plan.
/// Never resets live instances. Clones share admission, idle-cache budgets and metrics.
#[derive(Clone, Debug)]
pub struct InstancePool {
    plan: InstancePre,
    accounting: Arc<Accounting>,
}

impl InstancePool {
    /// Creates an empty admission pool. No guest state is allocated or initialized.
    ///
    /// # Errors
    /// Rejects a zero instance-count limit. A zero byte limit allows memory/table-free modules.
    pub fn new(plan: InstancePre, config: PoolConfig) -> Result<Self, PoolError> {
        Self::new_with_reuse(plan, config, PoolReuseConfig::default())
    }

    /// Creates an admission pool with explicitly bounded scrubbed allocation caches.
    ///
    /// # Errors
    /// Rejects a zero instance-count limit. Every reuse limit may independently be zero.
    pub fn new_with_reuse(
        plan: InstancePre,
        config: PoolConfig,
        reuse: PoolReuseConfig,
    ) -> Result<Self, PoolError> {
        if config.max_instances == 0 {
            return Err(PoolError::InvalidConfig);
        }
        Ok(Self {
            plan,
            accounting: Arc::new(Accounting {
                config,
                reuse,
                state: Mutex::new(PoolState::default()),
            }),
        })
    }

    /// Returns a consistent snapshot; no host callbacks execute under its accounting lock.
    #[must_use]
    pub fn metrics(&self) -> PoolMetrics {
        self.accounting.lock().metrics
    }

    /// Delivers cumulative state, including final refunds and reuse since prior snapshots.
    /// This is a gauge/counter sample, not an event per release. Delivery is lock-free of
    /// pool guards and follows the supplied observer's finite budget and loss policy.
    pub fn observe_state(&self, observer: &crate::ObserverHandle) {
        self.accounting.observe_state(observer);
    }

    /// Releases every currently idle cached allocation without affecting live reservations.
    pub fn trim_idle(&self) {
        let discarded = {
            let mut state = self.accounting.lock();
            let discarded = state
                .memories
                .len()
                .saturating_add(state.tables.len())
                .saturating_add(state.operands.len())
                .saturating_add(state.gc_arenas.len())
                .saturating_add(state.gc_payloads.len());
            let allocations = (
                std::mem::take(&mut state.memories),
                std::mem::take(&mut state.tables),
                std::mem::take(&mut state.operands),
                std::mem::take(&mut state.gc_arenas),
                std::mem::take(&mut state.gc_payloads),
            );
            state.metrics.idle_memory_bytes = 0;
            state.metrics.idle_table_elements = 0;
            state.metrics.idle_operand_values = 0;
            state.metrics.idle_gc_slots = 0;
            state.metrics.idle_gc_payload_values = 0;
            state.metrics.reuse_evictions = state
                .metrics
                .reuse_evictions
                .saturating_add(u64::try_from(discarded).unwrap_or(u64::MAX));
            allocations
        };
        drop(discarded);
    }

    /// Creates a fresh Store using this pool's reusable GC tracking arena.
    ///
    /// The Store's execution state, identity, fuel, cancellation handle and epoch deadline are
    /// always fresh. Dropping the wrapper collects unreachable cycles, releases failed instances,
    /// scrubs tracking entries, and returns only the empty arena allocation to the pool.
    #[must_use]
    pub fn new_store(&self, config: RuntimeConfig, epoch: EpochHandle) -> PoolStore {
        let arena = self.accounting.take_gc_arena().unwrap_or_default();
        PoolStore {
            store: Some(Store::with_epoch_and_gc_arena(
                config,
                epoch,
                arena,
                GcPool(self.accounting.clone()),
            )),
            accounting: self.accounting.clone(),
        }
    }

    /// Admits one attempt and creates fresh state under the supplied Store policy.
    /// The reservation survives the lease while any defined resource/continuation remains alive.
    /// Failed initialization retained by the Store continues to occupy capacity until released.
    ///
    /// # Errors
    /// Returns a capacity error without running guest code, or the original initialization error.
    pub fn instantiate(&self, store: &mut Store) -> Result<InstanceLease, PoolError> {
        self.instantiate_using(store, |store, reservation| {
            self.plan.instantiate_reserved(store, reservation)
        })
    }

    fn instantiate_using(
        &self,
        store: &mut Store,
        initialize: impl FnOnce(&mut Store, Arc<Reservation>) -> Result<Instance, InstantiationError>,
    ) -> Result<InstanceLease, PoolError> {
        let observation = crate::observer::ExecutionObservation::start(store.observer());
        let result = self.instantiate_unobserved(store, initialize);
        if let Some(observation) = observation {
            let status = match &result {
                Ok(_) => crate::ObservedPoolStatus::Initialized,
                Err(PoolError::Exhausted) => crate::ObservedPoolStatus::Exhausted,
                Err(PoolError::ReservationTooLarge | PoolError::InvalidConfig) => {
                    crate::ObservedPoolStatus::ReservationTooLarge
                }
                Err(PoolError::Instantiation(_)) => crate::ObservedPoolStatus::InitializationFailed,
            };
            // Initialization and Attempt::drop have finished. No accounting or image
            // cache guard survives this snapshot statement or the callback below.
            let metrics = self.metrics();
            observation.finish_resource(
                crate::ObservedOperation::PoolAdmission,
                if result.is_ok() {
                    crate::ObservedOutcome::Success
                } else {
                    crate::ObservedOutcome::Failure
                },
                None,
                crate::ResourceObservation::Pool(crate::PoolObservation { status, metrics }),
            );
        }
        result
    }

    fn instantiate_unobserved(
        &self,
        store: &mut Store,
        initialize: impl FnOnce(&mut Store, Arc<Reservation>) -> Result<Instance, InstantiationError>,
    ) -> Result<InstanceLease, PoolError> {
        let bytes = self.plan.reservation_bytes(&store.config());
        let reservation = {
            let mut state = self.accounting.lock();
            let Some(bytes) =
                bytes.filter(|bytes| *bytes <= self.accounting.config.max_reserved_bytes)
            else {
                state.metrics.rejected = state.metrics.rejected.saturating_add(1);
                return Err(PoolError::ReservationTooLarge);
            };
            if state.metrics.in_use >= self.accounting.config.max_instances
                || bytes > self.accounting.config.max_reserved_bytes - state.metrics.reserved_bytes
            {
                state.metrics.rejected = state.metrics.rejected.saturating_add(1);
                return Err(PoolError::Exhausted);
            }
            state.metrics.in_use += 1;
            state.metrics.reserved_bytes += bytes;
            state.metrics.admitted = state.metrics.admitted.saturating_add(1);
            state.metrics.peak_in_use = state.metrics.peak_in_use.max(state.metrics.in_use);
            state.metrics.peak_reserved_bytes = state
                .metrics
                .peak_reserved_bytes
                .max(state.metrics.reserved_bytes);
            Arc::new(Reservation {
                accounting: self.accounting.clone(),
                bytes,
            })
        };
        let mut attempt = Attempt {
            accounting: self.accounting.clone(),
            succeeded: false,
        };
        let instance = initialize(store, reservation).map_err(PoolError::Instantiation)?;
        attempt.succeeded = true;
        Ok(InstanceLease { instance })
    }
}

/// A fresh Store whose empty GC tracking allocation returns to its originating pool on drop.
#[derive(Debug)]
pub struct PoolStore {
    store: Option<Store>,
    accounting: Arc<Accounting>,
}

impl Deref for PoolStore {
    type Target = Store;

    fn deref(&self) -> &Self::Target {
        self.store.as_ref().expect("pool Store is present")
    }
}

impl DerefMut for PoolStore {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.store.as_mut().expect("pool Store is present")
    }
}

impl Drop for PoolStore {
    fn drop(&mut self) {
        if let Some(mut store) = self.store.take() {
            // Keep the observer alive locally but never invoke it from teardown's
            // internal GC. User-owned observer destructors are outside this guarantee.
            let _observer = store.take_observer_for_teardown();
            let arena = store.take_recyclable_gc_arena();
            self.accounting.recycle_gc_arena(arena);
        }
    }
}

/// One owned instance handle from a pool. Dropping this wrapper is not an unconditional refund.
/// Cloned instances and escaped defined resources retain the underlying admission reservation.
#[derive(Debug)]
pub struct InstanceLease {
    instance: Instance,
}

impl InstanceLease {
    /// Borrows the instance. Cloning it or exporting handles is supported and retains accounting.
    #[must_use]
    pub const fn instance(&self) -> &Instance {
        &self.instance
    }
}
