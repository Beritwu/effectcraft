//! Receipts, differences and warnings: what the runtime publishes after an edit, and what a
//! retry of the same request returns (the original receipt and the current revision).

use effectcraft_time::Tick;
use serde::{Deserialize, Serialize};

use crate::ids::{RequestId, Revision};
use crate::ops::Target;

/// The outcome of one submitted plan.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum EditStatus {
    /// The project changed: one history step, one revision, one event were published.
    #[default]
    Applied,
    /// The plan was valid but changed nothing (values already as requested): no revision bump,
    /// no history, and an existing redo branch is preserved.
    NoOp,
    /// The plan was refused; see [`EditReceipt::error`] and the typed error's cause. Nothing was
    /// published.
    Rejected,
}

/// One target's published change.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AppliedChange {
    pub target: Target,
    /// Operations that changed a value.
    pub operations: usize,
    /// The number of keys written, for a grouped write.
    pub keys_written: usize,
}

/// An undo reference: the label and the history state a caller can return to.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct UndoRef {
    /// Stable history state id (opaque, session-scoped).
    pub state: String,
    /// The label the history shows for this step.
    pub label: String,
}

/// One warning published with a receipt. Warnings never imply the plan was applied: the status
/// says that.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Warning {
    pub code: String,
    pub message: String,
}

/// The receipt of one request. The same `request_id` always returns this same receipt (with the
/// session's current revision alongside) — including after the edit was undone, which must not
/// silently redo it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct EditReceipt {
    pub request_id: RequestId,
    pub status: EditStatus,
    pub before: Revision,
    pub after: Revision,
    /// The changes that were published (empty for `NoOp`/`Rejected`).
    pub changes: Vec<AppliedChange>,
    /// Composition-time spans whose pixels may change. `None` = unknown; recompute everything.
    /// `Some([])` may reuse cached frames only when the runtime confirmed no pixel impact.
    pub dirty_spans: Option<Vec<(Tick, Tick)>>,
    /// How to undo this step (one user undo restores the whole plan).
    pub undo: Option<UndoRef>,
    pub warnings: Vec<Warning>,
    /// A typed error code and message for `Rejected` receipts.
    pub error: Option<crate::error::SdkError>,
}

impl EditReceipt {
    /// Whether any step of the request was published.
    pub fn is_applied(&self) -> bool {
        self.status == EditStatus::Applied
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_op_is_not_applied() {
        let r = EditReceipt { status: EditStatus::NoOp, ..Default::default() };
        assert!(!r.is_applied());
    }
}
