//! Bounded, value-free diagnostics for one Core continuation boundary.
use crate::CoreLocation;
use std::sync::Arc;

/// Resource policy for explicit live snapshots and opt-in trap capture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BacktraceConfig {
    /// Maximum innermost frames retained, including host boundaries. Hard ceiling: 1,024.
    pub max_frames: usize,
    /// Maximum logical frame-record bytes, excluding allocator overhead and retained code.
    pub max_bytes: usize,
}

impl Default for BacktraceConfig {
    fn default() -> Self {
        Self {
            max_frames: 128,
            max_bytes: 64 * 1024,
        }
    }
}

/// The execution domain represented by a diagnostic frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BacktraceFrameKind {
    /// Portable Wasm execution, including hybrid instruction implementations.
    Wasm,
    /// Whole-function native execution; no precise machine-PC mapping is available.
    Native,
    /// An opaque host call boundary, without host names, arguments or native stack frames.
    Host,
}

/// When the snapshot was taken; exception unwind can destroy the original throw stack.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BacktraceOrigin {
    /// Explicit snapshot of a live continuation.
    Live,
    /// Ordinary trap/interrupt boundary.
    Trap,
    /// Throw-site snapshot before exception unwind; also used if unwind itself fails.
    Exception,
}

/// A value-free frame. Locations retain immutable code, never guest state.
#[derive(Clone, Debug)]
pub struct BacktraceFrame {
    pub(crate) location: Option<CoreLocation>,
    pub(crate) kind: BacktraceFrameKind,
}

impl BacktraceFrame {
    /// Returns a defining-module coordinate, or `None` for an opaque host boundary.
    #[must_use]
    pub const fn location(&self) -> Option<&CoreLocation> {
        self.location.as_ref()
    }

    /// Returns the frame's execution domain.
    #[must_use]
    pub const fn kind(&self) -> BacktraceFrameKind {
        self.kind
    }
}

/// An innermost-first snapshot of one Core continuation, not a process/host stack.
#[derive(Clone, Debug)]
pub struct WasmBacktrace {
    origin: BacktraceOrigin,
    frames: Arc<Vec<BacktraceFrame>>,
    omitted_frames: usize,
    allocation_failed: bool,
}

impl WasmBacktrace {
    /// Distinguishes a live snapshot, ordinary trap boundary and exception origin.
    #[must_use]
    pub const fn origin(&self) -> BacktraceOrigin {
        self.origin
    }

    pub(crate) fn with_origin(mut self, origin: BacktraceOrigin) -> Self {
        self.origin = origin;
        self
    }

    /// Returns innermost frames first; tail-replaced callers are absent.
    #[must_use]
    pub fn frames(&self) -> &[BacktraceFrame] {
        &self.frames
    }

    /// Number of frames omitted at this continuation boundary due to capture limits.
    #[must_use]
    pub const fn omitted_frames(&self) -> usize {
        self.omitted_frames
    }

    /// Whether limits or a recoverable reservation failure shortened the snapshot.
    #[must_use]
    pub const fn truncated(&self) -> bool {
        self.omitted_frames != 0
    }

    /// A failed diagnostic reservation never replaces the original guest Trap.
    #[must_use]
    pub const fn allocation_failed(&self) -> bool {
        self.allocation_failed
    }

    pub(crate) fn capture(
        config: BacktraceConfig,
        count: usize,
        frames: impl Iterator<Item = BacktraceFrame>,
    ) -> Self {
        let limit = config
            .max_frames
            .min(1024)
            .min(config.max_bytes / core::mem::size_of::<BacktraceFrame>())
            .min(count);
        let mut retained = Vec::new();
        if retained.try_reserve_exact(limit).is_err() {
            return Self {
                origin: BacktraceOrigin::Live,
                frames: Arc::new(retained),
                omitted_frames: count,
                allocation_failed: true,
            };
        }
        retained.extend(frames.take(limit));
        Self {
            omitted_frames: count - retained.len(),
            origin: BacktraceOrigin::Live,
            frames: Arc::new(retained),
            allocation_failed: false,
        }
    }
}

#[derive(Debug, Default)]
pub(crate) struct BacktraceState {
    pub config: Option<BacktraceConfig>,
    pub last: Option<WasmBacktrace>,
}

// Like Store identity, diagnostic results belong to one execution agent, not its clone.
impl Clone for BacktraceState {
    fn clone(&self) -> Self {
        Self {
            config: self.config,
            last: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host() -> BacktraceFrame {
        BacktraceFrame {
            kind: BacktraceFrameKind::Host,
            location: None,
        }
    }

    #[test]
    fn zero_budget_never_evaluates_frames_and_hard_limit_bounds_capture_work() {
        let empty = WasmBacktrace::capture(
            BacktraceConfig {
                max_frames: 0,
                max_bytes: usize::MAX,
            },
            usize::MAX,
            std::iter::from_fn(|| panic!("zero budget must not inspect a frame")),
        );
        assert!(empty.frames().is_empty());
        assert_eq!(empty.omitted_frames(), usize::MAX);
        let mut visited = 0;
        let bounded = WasmBacktrace::capture(
            BacktraceConfig {
                max_frames: usize::MAX,
                max_bytes: usize::MAX,
            },
            usize::MAX,
            std::iter::from_fn(|| {
                visited += 1;
                Some(host())
            }),
        );
        assert_eq!(visited, 1024);
        assert_eq!(bounded.frames().len(), 1024);
        assert_eq!(bounded.omitted_frames(), usize::MAX - 1024);
    }

    #[test]
    fn snapshots_share_record_storage_but_store_clones_discard_results() {
        let trace = WasmBacktrace::capture(BacktraceConfig::default(), 1, std::iter::once(host()));
        assert!(Arc::ptr_eq(&trace.frames, &trace.clone().frames));
        let state = BacktraceState {
            config: Some(BacktraceConfig::default()),
            last: Some(trace),
        };
        let cloned = state.clone();
        assert_eq!(state.config, cloned.config);
        assert!(cloned.last.is_none());
        assert_eq!(state.last.unwrap().frames().len(), 1);
    }
}
