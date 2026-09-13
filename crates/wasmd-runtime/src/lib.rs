//! WebAssembly instantiation and interpretation through recursive types and GC.

#![forbid(unsafe_code)]

mod async_executor;
mod backtrace;
mod bytecode;
mod error;
mod gc;
mod instance;
mod interpreter;
mod observer;
mod pool;
mod simd;
mod store;
mod value;

pub use async_executor::{
    AsyncCall, AsyncConfig, AsyncExecutor, AsyncExecutorMetrics, AsyncOutcome,
};
pub use backtrace::{
    BacktraceConfig, BacktraceFrame, BacktraceFrameKind, BacktraceOrigin, WasmBacktrace,
};
pub use error::{InstantiationError, Trap};
pub use gc::{GcStats, GcStepReport, GcStepStatus, GcWorkBudget};
pub use instance::{
    Caller, CoreLocation, Extern, FunctionHandle, GlobalHandle, HostContinuation, Instance,
    InstancePre, Linker, MemoryHandle, NativeFunction, NativeInstructions, PreparedModule,
    TableHandle, TagHandle,
};
pub use instance::{InstanceSnapshot, SnapshotConfig, SnapshotError};
pub use interpreter::continuation::CoreContinuation;
pub use observer::{
    GcObservation, ObservedArtifact, ObservedOperation, ObservedOutcome, ObservedPoolStatus,
    ObservedTrap, Observer, ObserverHandle, ObserverStats, PoolObservation, ResourceObservation,
    RuntimeEvent,
};
pub use pool::{
    InstanceAllocator, InstanceLease, InstancePool, PoolConfig, PoolError, PoolMetrics,
    PoolReuseConfig, PoolStore, SnapshotCacheConfig, SnapshotCacheMetrics,
};
pub use store::{CancellationHandle, EpochHandle, RuntimeConfig, Store};
pub use value::{ExceptionReference, ExternReference, GcKind, GcReference, Value};

/// Compatibility version of Wasmd's deterministic fuel-accounting semantics.
///
/// Increment this when the placement or cost of metering points changes in a
/// way that can affect cached execution behavior.
pub const METERING_VERSION: u32 = 1;

#[cfg(test)]
mod tests;
