use super::{GcObject, ReleaseBatch, trace_candidates};
use std::sync::{Arc, Weak};

/// Logical work admission for one synchronous, non-moving candidate batch.
/// Hard bounds also cap per-step scratch/pin metadata. No wall-clock bound is implied.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct GcWorkBudget {
    /// Weak entries inspected, live or dead; valid range 1..=65,536.
    pub max_slots: usize,
    /// Live candidate pins; valid range 1..=4,096.
    pub max_objects: usize,
    /// Total incoming/mark Value visits; valid range 0..=262,144.
    pub max_values: usize,
}

impl Default for GcWorkBudget {
    fn default() -> Self {
        Self {
            max_slots: 256,
            max_objects: 64,
            max_values: 4096,
        }
    }
}

/// Outcome of a bounded graph step. No outcome silently requests full collection.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GcStepStatus {
    /// The tracking registry is empty (not a domain-wide liveness scan).
    Idle,
    /// A batch completed; more entries remain in this pass.
    Progress,
    /// This pass's original registry horizon was inspected; garbage may remain.
    PassComplete,
    /// A candidate lock is busy/poisoned; retry the same cursor after releasing pins.
    Deferred,
    /// The selected batch exceeds the Value budget; release pins and change the budget.
    BudgetTooSmall,
    /// An earlier batch still owns pins/payloads; explicit release is required first.
    ReleaseRequired,
    /// A budget is outside the documented hard limits; no registry work occurred.
    InvalidBudget,
}

/// Per-call logical work and retained-release state. Counts are not instruction ticks.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct GcStepReport {
    /// Scheduling/progress outcome.
    pub status: GcStepStatus,
    /// Weak slots actually examined this call.
    pub scanned_slots: usize,
    /// Live candidates pinned this call.
    pub candidate_objects: usize,
    /// Value slots actually visited by counting/tracing (at most `max_values`).
    pub visited_values: usize,
    /// Payloads detached as candidate-local garbage; not yet destruction/refunds.
    pub detached_objects: usize,
    /// Values in detached payloads; destruction is deferred.
    pub detached_values: usize,
    /// Worst-case Value budget required for this selected batch, or zero on lock deferral.
    pub required_values: usize,
    /// Pins retained by the Store, including rooted/oversized/contended candidates.
    pub pending_release_objects: usize,
}

impl GcStepReport {
    fn empty(status: GcStepStatus, pending: usize) -> Self {
        Self {
            status,
            scanned_slots: 0,
            candidate_objects: 0,
            visited_values: 0,
            detached_objects: 0,
            detached_values: 0,
            required_values: 0,
            pending_release_objects: pending,
        }
    }
}

#[derive(Debug, Default)]
pub(crate) struct GcStepState {
    cursor: usize,
    horizon: Option<usize>,
    pending: Option<ReleaseBatch>,
}

impl Clone for GcStepState {
    fn clone(&self) -> Self {
        // Store cloning must neither duplicate detached payload ownership nor pin
        // an unbounded new working set. The clone starts its own registry pass.
        Self::default()
    }
}

impl GcStepState {
    pub(crate) fn reset_cursor(&mut self) {
        self.cursor = 0;
        self.horizon = None;
    }

    pub(crate) fn pending_objects(&self) -> usize {
        self.pending.as_ref().map_or(0, |batch| batch.objects.len())
    }

    pub(crate) fn release(&mut self) -> usize {
        let count = self.pending_objects();
        // Clear ownership before calling any host destructor, including on panic.
        drop(self.pending.take());
        count
    }

    pub(crate) fn step(
        &mut self,
        registry: &[Weak<GcObject>],
        budget: GcWorkBudget,
    ) -> GcStepReport {
        if self.pending.is_some() {
            return GcStepReport::empty(GcStepStatus::ReleaseRequired, self.pending_objects());
        }
        if budget.max_slots == 0
            || budget.max_slots > 65_536
            || budget.max_objects == 0
            || budget.max_objects > 4096
            || budget.max_values > 262_144
        {
            return GcStepReport::empty(GcStepStatus::InvalidBudget, 0);
        }
        let horizon = *self.horizon.get_or_insert(registry.len());
        if horizon == 0 {
            self.reset_cursor();
            return GcStepReport::empty(GcStepStatus::Idle, 0);
        }
        debug_assert!(
            horizon <= registry.len(),
            "full collection must reset the cursor"
        );
        let mut cursor = self.cursor;
        let mut scanned = 0;
        // Allocate only bounded metadata before upgrading any weak handle. Every
        // successful pin below is transferred to pending, even if tracing defers.
        let mut objects = Vec::with_capacity(budget.max_objects.min(budget.max_slots));
        while cursor < horizon && scanned < budget.max_slots && objects.len() < budget.max_objects {
            if let Some(object) = registry[cursor].upgrade() {
                objects.push(object);
            }
            cursor += 1;
            scanned += 1;
        }
        objects.sort_unstable_by_key(|object| Arc::as_ptr(object) as usize);
        objects.dedup_by(|left, right| Arc::ptr_eq(left, right));
        let trace = trace_candidates(&objects, budget.max_values);
        let status = if trace.work.deferred {
            GcStepStatus::Deferred
        } else if trace.required_values > budget.max_values {
            GcStepStatus::BudgetTooSmall
        } else {
            self.cursor = cursor;
            if cursor == horizon {
                self.reset_cursor();
                GcStepStatus::PassComplete
            } else {
                GcStepStatus::Progress
            }
        };
        let report = GcStepReport {
            status,
            scanned_slots: scanned,
            candidate_objects: objects.len(),
            visited_values: usize::try_from(trace.work.values)
                .expect("step Value visits fit the bounded usize budget"),
            detached_objects: trace.detached.len(),
            detached_values: trace.detached.iter().map(|(_, values)| values.len()).sum(),
            required_values: trace.required_values,
            pending_release_objects: objects.len(),
        };
        if !objects.is_empty() {
            self.pending = Some(ReleaseBatch {
                objects,
                detached: trace.detached,
            });
        }
        report
    }
}
