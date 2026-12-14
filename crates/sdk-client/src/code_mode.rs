//! [`PlanComposer`]: Code Mode (D03-01, docs/native-sdk.zh-CN.md §1): user logic — filters, loops,
//! closures — runs **here, in the client**, never in the process that holds the project. The
//! composer performs ONE batch snapshot round trip, the caller filters and computes on the
//! snapshots, and the result crosses the boundary as ONE typed [`EditPlan`] over supported
//! operations answered by ONE [`EditReceipt`]. Generated code, closures and shells never enter the
//! runtime; it only ever receives the plan.
//!
//! # What is validated before anything is sent
//!
//! - **Named references**: an operation names an object the batch snapshot actually read
//!   (`observe`); an unobserved name is refused with [`ErrorCode::UnknownTarget`]. The runtime
//!   creates no objects in a plan yet, so a plan's references are exactly the objects it observed.
//! - **Types**: a multiply names a numeric kind (the snapshot's value kind); a write names keys
//!   whose numeric components are finite.
//! - **Order**: a grouped write's keys are strictly ascending in layer time (no duplicate, no
//!   inversion), and the plan's operations keep the order they were added in.
//! - **Budgets**: [`ComposerBudgets`] bounds the operation count, the keys per operation, the
//!   serialized plan size and the batch-read target count — all checked **before** one
//!   [`EditPlan`] is sent, so an over-budget composition sends nothing and publishes nothing.
//!
//! A contract [`EditPlan`] edits **one** target: composing operations on two objects is two
//! plans, each its own one-round-trip submission. `cancel`, an over-budget plan and an expired
//! [`PlanRef`](effectcraft_contracts::refs::PlanRef) publish nothing — every refusal here is a
//! typed [`SdkError`] whose `nothing_published` is true by construction.

use std::collections::BTreeMap;

use effectcraft_contracts::error::{ErrorCode, SdkError};
use effectcraft_contracts::ids::{RequestId, Revision};
use effectcraft_contracts::ops::{ChannelMask, EditPlan, KeyWrite, Operation, Target};
use effectcraft_contracts::receipt::EditReceipt;
use effectcraft_contracts::time::CompFrameRange;
use effectcraft_engine::keyframe::Value;

use crate::PropertySnapshot;
use crate::client::{BatchSnapshot, ExternalSdkClient, SnapshotTarget};
use crate::wire::WireError;

/// The composer's client-side budgets: operations, keys, plan size and batch-read size are
/// limited before anything is sent (docs/native-sdk.zh-CN.md §1).
#[derive(Clone, Debug)]
pub struct ComposerBudgets {
    /// Most operations one composed plan may carry.
    pub max_operations: usize,
    /// Most keys one grouped write may carry.
    pub max_keys_per_operation: usize,
    /// Largest serialized [`EditPlan`] sent (bytes); a larger plan is refused before sending.
    pub max_plan_bytes: usize,
    /// Most targets one batch snapshot may name.
    pub max_snapshot_targets: usize,
}

impl Default for ComposerBudgets {
    fn default() -> Self {
        Self { max_operations: 256, max_keys_per_operation: 100_000, max_plan_bytes: 8 * 1024 * 1024, max_snapshot_targets: 1024 }
    }
}

/// One named object: what the batch snapshot read for it, under the name the caller composes with.
#[derive(Clone, Debug, PartialEq)]
pub struct NamedTarget {
    /// The caller's name for it.
    pub name: String,
    /// The property it resolved to (by identity, never by name or list position).
    pub target: Target,
    /// The value kind the snapshot reported (`vec3`, `scalar`, `text`, …).
    pub kind: String,
}

/// Whether a kind a multiply may scale (numeric values; the engine makes the final call).
fn numeric_kind(kind: &str) -> bool {
    matches!(kind, "scalar" | "vec2" | "vec3" | "color")
}

/// Whether every numeric component of a key value is finite (non-numeric values carry none).
fn finite_value(value: &Value) -> bool {
    match value {
        Value::Scalar(x) => x.is_finite(),
        Value::Vec2(v) => v.iter().all(|c| c.is_finite()),
        Value::Vec3(v) => v.iter().all(|c| c.is_finite()),
        Value::Color(v) => v.iter().all(|c| c.is_finite()),
        _ => true,
    }
}

/// The Code Mode composer over one [`ExternalSdkClient`].
pub struct PlanComposer<'a> {
    client: &'a mut ExternalSdkClient,
    budgets: ComposerBudgets,
    /// The objects the batch snapshot read, under their names.
    names: BTreeMap<String, NamedTarget>,
    /// The target of the plan being composed (one [`EditPlan`] edits one property).
    target: Option<Target>,
    /// The operations collected so far, in the order they were added.
    operations: Vec<Operation>,
}

impl<'a> PlanComposer<'a> {
    /// A composer over `client` with `budgets`.
    pub fn new(client: &'a mut ExternalSdkClient, budgets: ComposerBudgets) -> Self {
        Self { client, budgets, names: BTreeMap::new(), target: None, operations: vec![] }
    }

    /// The client this composer submits through.
    pub fn client(&mut self) -> &mut ExternalSdkClient {
        self.client
    }

    /// The connection's round trips and bytes so far (the composer's own calls included).
    pub fn counters(&self) -> crate::client::Counters {
        self.client.counters()
    }

    /// The revision the client last saw.
    pub fn revision(&self) -> Revision {
        self.client.revision()
    }

    /// ONE batch snapshot round trip for every target and frame (S07: the loop body never calls
    /// the runtime per frame). The target count is budgeted before anything is sent.
    pub fn batch_snapshot(&mut self, targets: &[SnapshotTarget]) -> Result<BatchSnapshot, WireError> {
        if targets.len() > self.budgets.max_snapshot_targets {
            return Err(over_budget("targets", targets.len(), self.budgets.max_snapshot_targets));
        }
        self.client.snapshot_properties(targets)
    }

    /// Name one object the batch snapshot read: later operations reference it by name, and its
    /// kind is the type the composer validates against.
    pub fn observe(&mut self, name: &str, snapshot: &PropertySnapshot) -> Result<(), WireError> {
        if name.is_empty() {
            return Err(WireError::Refused(SdkError::new(ErrorCode::InvalidValue, "an object name must not be empty")));
        }
        if let Some(existing) = self.names.get(name) {
            // The same object observed twice is idempotent; a different object under a name is
            // ambiguous and refused rather than silently retargeted.
            if existing.target == snapshot.target {
                return Ok(());
            }
            return Err(WireError::Refused(
                SdkError::new(
                    ErrorCode::AmbiguousTarget,
                    format!(
                        "the name `{name}` already names comp {} layer {} property {}; observe the other object under another name",
                        existing.target.comp, existing.target.layer, existing.target.property
                    ),
                )
                .at_target(&snapshot.target),
            ));
        }
        self.names.insert(name.to_string(), NamedTarget { name: name.to_string(), target: snapshot.target.clone(), kind: snapshot.kind.clone() });
        Ok(())
    }

    /// The named objects observed so far.
    pub fn names(&self) -> &BTreeMap<String, NamedTarget> {
        &self.names
    }

    /// One interval operation on a named object: multiply `channels` by `factor` on
    /// `[range.start(), range.end())`.
    pub fn add_multiply(&mut self, name: &str, range: CompFrameRange, channels: ChannelMask, factor: f64, overwrite: bool) -> Result<(), WireError> {
        let named = self.observe_or_refuse(name)?;
        let target = named.target.clone();
        if !numeric_kind(&named.kind) {
            return Err(WireError::Refused(
                SdkError::new(
                    ErrorCode::InvalidValue,
                    format!("the object named `{name}` is a {} value; only numeric values (scalar, vec2, vec3, color) can be scaled", named.kind),
                )
                .at_target(&target),
            ));
        }
        if channels.is_empty() {
            return Err(WireError::Refused(SdkError::new(ErrorCode::InvalidValue, "channels are empty: choose x, y, z or w").at_target(&target)));
        }
        if !factor.is_finite() {
            return Err(WireError::Refused(SdkError::new(ErrorCode::InvalidValue, "the multiply factor must be finite").at_target(&target)));
        }
        self.push(Operation::Multiply { range, channels, factor, overwrite }, target)
    }

    /// One grouped key write on a named object: `keys` in strictly ascending layer time (the
    /// composer refuses an out-of-order or duplicated key before anything is sent; the runtime
    /// checks collisions against the project again).
    pub fn add_write_keys(&mut self, name: &str, keys: Vec<KeyWrite>, overwrite: bool) -> Result<(), WireError> {
        let named = self.observe_or_refuse(name)?;
        let target = named.target.clone();
        if keys.is_empty() {
            return Err(WireError::Refused(SdkError::new(ErrorCode::InvalidValue, "a grouped write must name at least one key").at_target(&target)));
        }
        if keys.len() > self.budgets.max_keys_per_operation {
            return Err(over_budget("keys", keys.len(), self.budgets.max_keys_per_operation));
        }
        for pair in keys.windows(2) {
            if pair[0].time >= pair[1].time {
                return Err(WireError::Refused(
                    SdkError::new(
                        ErrorCode::DuplicateKeyTime,
                        // LayerTick(Tick(i64)): the raw tick number reads in messages.
                        format!("keys must ascend strictly in layer time; {} is not after {}", pair[1].time.0.0, pair[0].time.0.0),
                    )
                    .at_target(&target),
                ));
            }
        }
        if let Some(key) = keys.iter().find(|k| !finite_value(&k.value)) {
            return Err(WireError::Refused(
                SdkError::new(ErrorCode::InvalidValue, format!("the key value at layer time {} is not finite", key.time.0.0)).at_target(&target),
            ));
        }
        self.push(Operation::WriteKeys { keys, overwrite }, target)
    }

    /// The operations collected so far, in order.
    pub fn operations(&self) -> &[Operation] {
        &self.operations
    }

    /// The plan being composed: its target, its operations in order, and the revision the client
    /// last saw (the server checks the baseline again at commit).
    pub fn plan(&self, request_id: RequestId) -> Result<EditPlan, WireError> {
        let Some(target) = &self.target else {
            return Err(WireError::Refused(SdkError::new(ErrorCode::UnknownTarget, "the plan must name a target (add an operation on an observed object)")));
        };
        if self.operations.is_empty() {
            return Err(WireError::Refused(SdkError::new(ErrorCode::InvalidValue, "a plan must name at least one operation")));
        }
        let plan = EditPlan {
            request_id,
            target: target.clone(),
            expected_revision: Revision::new(self.client.revision().get()),
            operations: self.operations.clone(),
        };
        let bytes = serde_json::to_vec(&plan).map_err(|e| WireError::Transport(format!("the plan does not serialize: {e}")))?;
        if bytes.len() > self.budgets.max_plan_bytes {
            return Err(over_budget("plan bytes", bytes.len(), self.budgets.max_plan_bytes));
        }
        Ok(plan)
    }

    /// Dry-run the composed plan (one round trip): the
    /// [`PlanPreview`](effectcraft_contracts::ops::PlanPreview) and the single-use reference it
    /// stores. The composition stays collected, so the same plan can still be submitted.
    pub fn preview(&mut self, request_id: RequestId) -> Result<effectcraft_contracts::ops::PlanPreview, WireError> {
        let plan = self.plan(request_id)?;
        self.client.preview(&plan)
    }

    /// Submit the composed plan: ONE [`EditPlan`] in ONE round trip, ONE [`EditReceipt`] out —
    /// however many keys or frames it carries. The composition is cleared afterwards (one plan per
    /// submission); the observed names stay, so the next plan reuses them.
    pub fn submit(&mut self, request_id: RequestId) -> Result<EditReceipt, WireError> {
        let plan = self.plan(request_id)?;
        let receipt = self.client.apply_plan(&plan)?;
        self.target = None;
        self.operations.clear();
        Ok(receipt)
    }

    /// Cancel a request by name (or this connection's next call with `None`): a cancelled request
    /// is refused before it is dispatched and publishes nothing.
    pub fn cancel(&mut self, request_id: Option<&str>) -> Result<(), WireError> {
        self.client.cancel(request_id)
    }

    /// Resolve an operation's object name, refusing an unobserved one.
    fn observe_or_refuse(&self, name: &str) -> Result<&NamedTarget, WireError> {
        self.names.get(name).ok_or_else(|| {
            WireError::Refused(
                SdkError::new(
                    ErrorCode::UnknownTarget,
                    format!(
                        "no object named `{name}`: batch-snapshot the object and observe it before composing (named references are validated in the client)"
                    ),
                )
                .suggest("re-read"),
            )
        })
    }

    /// Record one operation, checking the plan's single target and the operation budget.
    fn push(&mut self, op: Operation, target: Target) -> Result<(), WireError> {
        // One contract `EditPlan` edits one property: operations on another object would silently
        // retarget the plan, so they are refused as ambiguous instead.
        if let Some(current) = &self.target
            && current != &target
        {
            return Err(WireError::Refused(
                SdkError::new(
                    ErrorCode::AmbiguousTarget,
                    format!(
                        "the plan already targets comp {} layer {} property {}; one EditPlan edits one property — submit it, then compose the other object's plan",
                        current.comp, current.layer, current.property
                    ),
                )
                .at_target(&target),
            ));
        }
        if self.operations.len() >= self.budgets.max_operations {
            return Err(over_budget("operations", self.operations.len() + 1, self.budgets.max_operations));
        }
        self.target = Some(target);
        self.operations.push(op);
        Ok(())
    }
}

/// A budget refusal: the count and the limit, as a typed [`ErrorCode::BudgetExceeded`] (nothing
/// was sent, nothing published).
fn over_budget(what: &str, got: usize, limit: usize) -> WireError {
    WireError::Refused(SdkError::new(
        ErrorCode::BudgetExceeded,
        format!("the composition carries {got} {what}; the client's limit is {limit}; nothing was sent"),
    ))
}
