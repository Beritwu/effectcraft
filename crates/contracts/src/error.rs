//! Typed failures. Every refusal names the operation and target where one applies, tells whether
//! anything was published, and what the caller may do next — partial publication never happens,
//! so `Rejected` always means nothing changed.

use serde::{Deserialize, Serialize};

use crate::ids::Revision;
use crate::ops::Target;

/// Stable error codes shared with adapters and clients.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ErrorCode {
    /// The selection's revision/epoch no longer matches the project.
    StaleSelection,
    /// The plan was made on another baseline (or expired).
    StalePlan,
    /// The reference names another project generation.
    WrongEpoch,
    /// The expected revision was already superseded by another writer.
    VersionConflict,
    /// The same request id was seen with different parameters.
    RequestConflict,
    /// The target does not exist (deleted, replaced, or another project).
    UnknownTarget,
    /// The target exists in more than one interpretation (must be narrowed by the caller).
    AmbiguousTarget,
    /// The target property cannot be written (static-only, locked, expression-owned).
    NotWritable,
    /// Empty, inverted or otherwise unsupported time range.
    InvalidRange,
    /// A value type, channel, unit or finiteness check failed.
    InvalidValue,
    /// Two keys at the same layer time in one grouped write.
    DuplicateKeyTime,
    /// The requested mapping (time remap, nested override, non-invertible transform) cannot be
    /// preserved by the runtime.
    UnsupportedMapping,
    /// The operation is not supported for this value kind/capability.
    UnsupportedValue,
    /// A step of the plan would affect more than the authorized scope.
    ImpactOutOfScope,
    /// A requested operation needs resources the session lacks.
    InsufficientResources,
    /// The process may not read or write that path.
    PolicyRefused,
    /// The caller cancelled the request (nothing was published).
    Cancelled,
    /// A budget (operations, time, bytes, memory) would be exceeded.
    BudgetExceeded,
    /// The session/project is rendering; the edit must wait.
    RenderInProgress,
    /// An internal invariant failed; nothing was published.
    Internal,
}

/// One typed error.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SdkError {
    pub code: ErrorCode,
    pub message: String,
    /// The target the refusal names, boxed: a target carries an instance path, and the error is
    /// returned by value on every SDK path (serde treats `Box` transparently — the wire form is
    /// unchanged).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<Box<Target>>,
    /// Index of the failing operation in the plan, when one applies.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operation: Option<usize>,
    /// Whether nothing was published (true for every refusal by construction).
    #[serde(default)]
    pub nothing_published: bool,
    /// The project revision the caller should rebase on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current: Option<Revision>,
    /// What the caller may do: "re-read", "re-preview", "rebind", "wait", "cancel"…
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next: Option<String>,
}

impl SdkError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self { code, message: message.into(), target: None, operation: None, nothing_published: true, current: None, next: None }
    }
    pub fn at_target(mut self, target: &Target) -> Self {
        self.target = Some(Box::new(target.clone()));
        self
    }
    pub fn at_operation(mut self, operation: usize) -> Self {
        self.operation = Some(operation);
        self
    }
    pub fn at_revision(mut self, revision: Revision) -> Self {
        self.current = Some(revision);
        self
    }
    pub fn suggest(mut self, next: impl Into<String>) -> Self {
        self.next = Some(next.into());
        self
    }
}

impl std::fmt::Display for SdkError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?}: {}", self.code, self.message)?;
        if let Some(op) = self.operation {
            write!(f, " (operation {op})")?;
        }
        if let Some(t) = &self.target {
            write!(f, " (comp {}, layer {}, property {})", t.comp, t.layer, t.property)?;
        }
        Ok(())
    }
}

impl std::error::Error for SdkError {}

/// Range/arithmetic errors of the contract types themselves (before a plan exists).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ContractError {
    pub code: ErrorCode,
}

impl std::fmt::Display for ContractError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?}", self.code)
    }
}

impl std::error::Error for ContractError {}
