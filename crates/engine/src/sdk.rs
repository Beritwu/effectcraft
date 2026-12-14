//! The typed in-process Rust SDK (D01-04/D01-05, docs/native-sdk.zh-CN.md §1, §3–4): the primary
//! programming entry point. A [`SdkSession`] is a handle over a [`Session`] that speaks the shared
//! contract types ([`effectcraft_contracts`]) — typed targets, time domains, plans, previews,
//! references, receipts and errors — and executes them as native transactions: one plan in, one
//! history step, one revision, one `ProjectChanged`, one receipt out.
//!
//! Nothing here dispatches a legacy command: the builder collects a typed [`EditPlan`], the plan
//! is validated and applied through [`crate::plan`] inside [`Session::edit`], and the session's
//! journal stays empty for the whole path (the proof that no command string was serialized or
//! dispatched). File access still goes through the session's confinement
//! ([`Session::check_read_path`] / [`Session::check_write_path`], exposed here as typed checks).
//!
//! # One commit, one history step (§4)
//!
//! [`SdkSession::edit`] returns an [`EditBuilder`] that collects operations against one target;
//! [`EditBuilder::commit`] publishes them as a single native transaction. A plan may carry a
//! [`RequestId`]: the session's receipt store ([`Session::sdk_receipts`], shared with the
//! `sdk.edit` command) answers a repeated request with the original receipt — even after an undo,
//! which never redoes — and refuses a different intent under the same number.
//!
//! # Preview and the single-use `PlanRef` (§4.3)
//!
//! [`SdkSession::preview`] dry-runs a plan on a working copy — validation, shadow evaluation and
//! bounded control frames — and stores the prepared plan under a single-use [`PlanRef`] bound to
//! `(session, project epoch, baseline revision, plan id, intent fingerprint)`. The store is
//! bounded ([`MAX_PREPARED_PLANS`], oldest evicted first) so memory cannot grow unboundedly.
//! Preview never touches the committed project, the undo history, the modified flag or the
//! derived `*_pending` queues. [`SdkSession::commit_preview`] re-verifies the binding, consumes
//! the reference and publishes the plan as one transaction; a second commit, a stale baseline, a
//! replaced project or another session all fail with typed [`SdkError`]s and publish nothing.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use effectcraft_contracts::error::{ErrorCode, SdkError};
use effectcraft_contracts::ids::{PlanId, ProjectEpoch, PropertyUid, RequestId, Revision, SessionId};
use effectcraft_contracts::ops::{ChannelMask, ControlFrame, EditPlan, KeyInterp, KeyWrite, Operation, PlanPreview, PreviewChange, Target};
use effectcraft_contracts::receipt::{AppliedChange, EditReceipt, EditStatus, UndoRef, Warning};
use effectcraft_contracts::refs::{Capability, CapabilityId, CapabilityTable, PlanRef};
use effectcraft_contracts::time::{CompFrame, CompFrameRange, LayerTick, TimeRecord};
use effectcraft_keyframe::{Ease, Interp, Value};
use effectcraft_project::{Comp, ItemId, Project};
use effectcraft_time::Tick;

use crate::plan::{self, ApplyReport, PlanError, PlanOp, PlanTarget};
use crate::{EngineError, Session};

/// The contract/runtime API version every capability of [`SdkSession::capabilities`] reports
/// (`Capability::since`).
pub const SDK_API_VERSION: u32 = 1;

/// Most prepared plans a session holds for [`SdkSession::commit_preview`]: a bounded store, so
/// previews that are never committed cannot grow memory without limit (the oldest is evicted
/// first; an evicted reference fails with [`ErrorCode::StalePlan`] like any expired one).
pub const MAX_PREPARED_PLANS: usize = 64;

/// Most control frames one preview samples.
const MAX_CONTROL_FRAMES: usize = 12;

/// The history label one SDK commit records — the same label the `sdk.edit` command uses, so one
/// undo step reads the same in the History panel from either surface.
const EDIT_LABEL: &str = "SDK Edit";

/// Plan ids are never reused within the process (the prepared-plan store is keyed by them and
/// evicts its oldest first).
static NEXT_PLAN_ID: AtomicU64 = AtomicU64::new(1);

/// A prepared (previewed) plan awaiting its single-use commit, as [`Session::sdk_plans`] holds it.
pub struct PreparedPlan {
    /// The plan as submitted (its `request_id` and `expected_revision` take part in the commit).
    pub plan: EditPlan,
    /// The intent digest ([`plan::fingerprint`]) the [`PlanRef`] carries and the receipt store
    /// dedups on.
    pub fingerprint: String,
    /// The plan's target as the engine resolved it.
    pub(crate) target: PlanTarget,
    /// The plan's operations as native operations.
    pub(crate) ops: Vec<PlanOp>,
}

/// The typed in-process SDK handle over one [`Session`] ([`Session::sdk`]).
pub struct SdkSession<'a> {
    session: &'a mut Session,
}

impl Session {
    /// The typed in-process SDK for this session (docs/native-sdk.zh-CN.md §1: the Typed SDK is
    /// the primary programming entry point; same-process callers build Rust types and submit
    /// them directly, with no IPC, JSON round trip or command-string dispatch).
    pub fn sdk(&mut self) -> SdkSession<'_> {
        SdkSession { session: self }
    }
}

impl<'a> SdkSession<'a> {
    /// This session's identity: every reference the SDK hands out names it.
    pub fn session_id(&self) -> SessionId {
        self.session.session_id.clone()
    }

    /// The generation of the project this session holds; a replacement advances it.
    pub fn project_epoch(&self) -> ProjectEpoch {
        self.session.project_epoch
    }

    /// The project's current revision.
    pub fn revision(&self) -> Revision {
        Revision::new(self.session.revision)
    }

    /// The runtime's capability report: what this session can really do now, with the reason for
    /// everything it cannot (a missing native capability is reported as such, never silently
    /// replaced by per-frame legacy commands).
    pub fn capabilities(&self) -> CapabilityTable {
        let s: &Session = self.session;
        let mut table = CapabilityTable::default();
        let provide = |id| Capability { id, since: SDK_API_VERSION, available: true, reason: None };
        // Native operations this module executes directly.
        table.set(provide(CapabilityId::BatchRead));
        table.set(provide(CapabilityId::Preview));
        table.set(provide(CapabilityId::Apply));
        table.set(provide(CapabilityId::Undo));
        table.set(provide(CapabilityId::IntervalModifier));
        table.set(provide(CapabilityId::GroupedKeys));
        // Expressions evaluate only when a host is linked.
        if s.expr.is_some() {
            table.set(provide(CapabilityId::Expressions));
        } else {
            table.unavailable(
                CapabilityId::Expressions,
                SDK_API_VERSION,
                "no expression host is linked; snapshots report expression results as errors instead of evaluating them",
            );
        }
        // Interval ranges are judged on composition time, but nested instance paths are not
        // resolved yet (docs/native-sdk.zh-CN.md §3: refuse what cannot be kept exact).
        table.unavailable(
            CapabilityId::TimeRemap,
            SDK_API_VERSION,
            "nested instance paths are not resolved yet; plans target the root composition's own layers",
        );
        table.unavailable(
            CapabilityId::FrameDelivery,
            SDK_API_VERSION,
            "frame delivery belongs to the viewer runtime (D02); this session exposes no binary frame channel",
        );
        table.unavailable(CapabilityId::Picking, SDK_API_VERSION, "picking candidates come from a presented frame (D02 viewer)");
        table.unavailable(
            CapabilityId::SelectionRefs,
            SDK_API_VERSION,
            "selection references are built by the viewer and adapters from confirmed selections (D02/D03)",
        );
        table.unavailable(CapabilityId::CodeMode, SDK_API_VERSION, "Code Mode composes plans outside the process that holds the project (D03)");
        table.unavailable(CapabilityId::McpAdapter, SDK_API_VERSION, "the MCP adapter lives in effectcraft-automation; the engine never depends on it");
        table.unavailable(CapabilityId::CliAdapter, SDK_API_VERSION, "the CLI adapter is a separate entry point over the same plans");
        table.unavailable(CapabilityId::FcWorker, SDK_API_VERSION, "the FilmCraft worker is the optional editing coordinator (D04)");
        // GPU compositing and final export depend on what the host attached.
        if s.accel.is_some() {
            table.set(provide(CapabilityId::GpuRender));
        } else {
            let why = s.accel_note.clone().unwrap_or_else(|| "no GPU compositor is attached to this session".to_string());
            table.unavailable(CapabilityId::GpuRender, SDK_API_VERSION, why);
        }
        if s.exporter.is_some() {
            table.set(provide(CapabilityId::FinalExport));
        } else {
            table.unavailable(CapabilityId::FinalExport, SDK_API_VERSION, "no export encoder is attached to this session");
        }
        table.unavailable(CapabilityId::Commercial, SDK_API_VERSION, "commercial licensing and export quota live in the release layer, not the engine");
        table
    }

    /// One property read at one composition frame (D01-03): the raw keys with their metadata, the
    /// static value, the expression's result or error, the interval modifiers, and the final
    /// effective value — the same evaluation order the renderer uses (keyframes, then expression,
    /// then modifiers on composition time). A missing expression host or a failing expression is
    /// reported as an error, never claimed as an evaluated value.
    pub fn snapshot_property(&self, target: &Target, at: CompFrame) -> Result<PropertySnapshot, SdkError> {
        let s: &Session = self.session;
        let pt = plan_target(target)?;
        let comp = s.project.comp(pt.comp).ok_or_else(|| unknown_target(target, format!("no composition {} in this project", target.comp.get())))?;
        let layer =
            comp.layer(pt.layer).ok_or_else(|| unknown_target(target, format!("no layer {} in composition {}", target.layer.get(), target.comp.get())))?;
        let prop = layer
            .props
            .find(pt.property)
            .ok_or_else(|| unknown_target(target, format!("no property uid {} on layer {}", target.property.get(), target.layer.get())))?;
        let t = at.tick(comp.frame_rate);
        let lt = layer.layer_time(t);
        let raw = prop.value_at(lt);
        let expression = prop.expr.as_ref().map(|e| e.text.clone());
        let expression_enabled = prop.expr.as_ref().is_some_and(|e| e.enabled);
        let mut expression_value = None;
        let mut expression_error = None;
        let evaluated = if let Some(e) = prop.expr.as_ref().filter(|e| !e.enabled && !e.text.trim().is_empty()) {
            // A disabled expression renders the keyed value; a syntax error is reported when a
            // checker is linked (as `prop.get` reports it).
            expression_error = s.expr_check.and_then(|check| check(&e.text).err());
            raw.clone()
        } else if prop.has_expression() {
            match s.expr.as_deref() {
                Some(host) => {
                    // The render's context, footage source included, so `sampleImage()` evaluates
                    // here as it renders.
                    let ctx = crate::cmd::expr_tools::eval_ctx(s, pt.comp, comp, t);
                    match host.eval(&ctx, layer, prop, &raw) {
                        Ok(v) => {
                            expression_value = Some(v.clone());
                            v
                        }
                        Err(e) => {
                            expression_error = Some(e);
                            raw.clone()
                        }
                    }
                }
                None => {
                    expression_error = Some(
                        "the property has an expression but this session has no expression host linked; the effective value falls back to the keyed value"
                            .into(),
                    );
                    raw.clone()
                }
            }
        } else {
            raw.clone()
        };
        // The truly effective value: the expression result (or the keyed value) with the interval
        // modifiers of the range applied on composition time.
        let effective = prop.apply_modifiers(t, evaluated);
        Ok(PropertySnapshot {
            revision: Revision::new(s.revision),
            target: target.clone(),
            uid: PropertyUid::new(prop.uid),
            name: prop.name.clone(),
            match_id: prop.match_id.clone(),
            kind: prop.value.kind_name().to_string(),
            time: TimeRecord { comp: Some(at), comp_tick: Some(t), layer: Some(LayerTick(lt)), ..Default::default() },
            static_value: prop.value.clone(),
            raw_keys: prop.keys.iter().map(KeySnapshot::from).collect(),
            expression,
            expression_enabled,
            expression_value,
            expression_error,
            effective,
            modifiers: prop.modifiers.iter().map(ModifierSnapshot::from).collect(),
        })
    }

    /// Start one typed edit: a fluent builder that collects operations against one target and
    /// commits them as a single native transaction (zero legacy command dispatches).
    pub fn edit(&mut self) -> EditBuilder<'_> {
        EditBuilder { session: self.session, request_id: None, expected_revision: None, target: None, operations: Vec::new() }
    }

    /// Dry-run one plan (D01-05, §4.3): validate it and its in-plan conflicts against the current
    /// project, apply it to a working copy to sample the differences, and store the prepared plan
    /// under a bounded, single-use [`PlanRef`] for [`SdkSession::commit_preview`]. The committed
    /// project, the undo history, the modified flag and the derived `*_pending` queues are never
    /// touched, and no receipt is stored: a preview publishes nothing.
    pub fn preview(&mut self, edit_plan: &EditPlan) -> Result<PlanPreview, SdkError> {
        let (pt, ops, fingerprint) = resolve(edit_plan)?;
        let baseline = Revision::new(self.session.revision);
        // A plan whose baseline moved on is refused here, before anything is stored: previewing it
        // would mint a `PlanRef` whose commit can only ever fail as stale.
        if edit_plan.expected_revision != baseline {
            return Err(SdkError::new(
                ErrorCode::VersionConflict,
                format!("baseline {} does not match the current revision {baseline}; re-read before previewing", edit_plan.expected_revision),
            )
            .at_revision(baseline)
            .suggest("re-read"));
        }
        // The working copy the differences are sampled from; it is dropped with this call. The
        // plan is validated against it here (and again, atomically, at commit).
        let mut work = (*self.session.project).clone();
        plan::apply(&mut work, &pt, &ops).map_err(|e| sdk_error(&e, &edit_plan.target, baseline))?;
        let id = PlanId::new(NEXT_PLAN_ID.fetch_add(1, Ordering::Relaxed));
        let plan_ref = PlanRef { id, fingerprint: fingerprint.clone(), session: self.session.session_id.clone(), epoch: self.session.project_epoch, baseline };
        let report = build_preview(self.session, edit_plan, &pt, &ops, &work, plan_ref);
        self.session.sdk_plans.insert(id, PreparedPlan { plan: edit_plan.clone(), fingerprint, target: pt, ops });
        // Bounded store: the oldest prepared plan is evicted first (its reference then fails as
        // any expired one does).
        while self.session.sdk_plans.len() > MAX_PREPARED_PLANS {
            let Some(oldest) = self.session.sdk_plans.keys().next().copied() else { break };
            self.session.sdk_plans.remove(&oldest);
        }
        Ok(report)
    }

    /// Commit a previewed plan through its single-use [`PlanRef`]: re-verify the session, project
    /// generation and baseline binding, consume the reference and publish the plan as one native
    /// transaction. A second commit of the same reference, a plan whose baseline moved on, a
    /// replaced project or another session all fail with typed errors and publish nothing. A
    /// request id already committed answers the original receipt (§4.1) instead of applying twice.
    pub fn commit_preview(&mut self, plan_ref: &PlanRef) -> Result<EditReceipt, SdkError> {
        // The session and generation binding is checked before the plan lookup: a reference from
        // another session or an earlier generation — whose plan id may since have been evicted, or
        // whose prepared plan was dropped with a project replacement — answers the precise
        // `WrongEpoch` refusal instead of a generic "unknown plan".
        if plan_ref.session != self.session.session_id || plan_ref.epoch != self.session.project_epoch {
            return Err(SdkError::new(
                ErrorCode::WrongEpoch,
                format!(
                    "the plan reference names session `{}` generation {} (this session is `{}` generation {}); the project was replaced or the reference came from another session",
                    plan_ref.session, plan_ref.epoch, self.session.session_id, self.session.project_epoch
                ),
            )
            .suggest("re-preview"));
        }
        let revision = Revision::new(self.session.revision);
        let prepared = self.session.sdk_plans.get(&plan_ref.id).ok_or_else(|| {
            SdkError::new(ErrorCode::StalePlan, format!("plan `{}` is unknown, already committed or expired; preview it again", plan_ref.id))
                .at_revision(revision)
                .suggest("re-preview")
        })?;
        if prepared.fingerprint != plan_ref.fingerprint {
            return Err(SdkError::new(
                ErrorCode::StalePlan,
                "the plan reference's fingerprint does not match the prepared plan; a reference cannot stand in for another plan",
            )
            .suggest("re-preview"));
        }
        if plan_ref.baseline != revision {
            return Err(SdkError::new(
                ErrorCode::StalePlan,
                format!("the plan was previewed against revision {}, the project is now at {}; preview it again", plan_ref.baseline, revision),
            )
            .at_revision(revision)
            .suggest("re-preview"));
        }
        // The reference is consumed with the commit: single-use. An error below published
        // nothing, and the caller re-prepares rather than retrying a spent reference.
        let PreparedPlan { plan, target, ops, fingerprint } = self
            .session
            .sdk_plans
            .remove(&plan_ref.id)
            .ok_or_else(|| SdkError::new(ErrorCode::StalePlan, "the prepared plan vanished before its commit").suggest("re-preview"))?;
        publish(self.session, &plan, &target, &ops, &fingerprint)
    }

    /// Undo one step (the whole plan it published, as one user undo). `Err` when the history is
    /// empty or a script render is running: nothing changes.
    pub fn undo(&mut self) -> Result<Revision, SdkError> {
        history_step(self.session, true)
    }

    /// Redo one undone step. `Err` as [`SdkSession::undo`].
    pub fn redo(&mut self) -> Result<Revision, SdkError> {
        history_step(self.session, false)
    }

    /// [`Session::check_read_path`] as a typed check: the session's confinement decides (an
    /// unconfined session reads anywhere); a refusal is [`ErrorCode::PolicyRefused`].
    pub fn check_read_path(&self, path: &str) -> Result<PathBuf, SdkError> {
        self.session.check_read_path(path).map_err(policy_refused)
    }

    /// [`Session::check_write_path`] as a typed check: confinement, the files the project reads
    /// and the scripting write setting all decide; a refusal is [`ErrorCode::PolicyRefused`].
    pub fn check_write_path(&self, path: &str) -> Result<PathBuf, SdkError> {
        self.session.check_write_path(path).map_err(policy_refused)
    }
}

/// One undo/redo step through the typed SDK.
fn history_step(session: &mut Session, undo: bool) -> Result<Revision, SdkError> {
    if session.script_ui.render_host.is_some() {
        return Err(SdkError::new(ErrorCode::RenderInProgress, crate::scriptui::RENDER_WAIT_MESSAGE));
    }
    let done = if undo { session.undo() } else { session.redo() };
    if !done {
        let (what, stack) = if undo { ("undo", "the undo stack is empty") } else { ("redo", "the redo stack is empty") };
        return Err(SdkError::new(ErrorCode::InsufficientResources, format!("nothing to {what}: {stack}")));
    }
    Ok(Revision::new(session.revision))
}

/// The fluent typed edit builder ([`SdkSession::edit`]).
pub struct EditBuilder<'a> {
    session: &'a mut Session,
    request_id: Option<RequestId>,
    expected_revision: Option<Revision>,
    target: Option<Target>,
    operations: Vec<Operation>,
}

impl<'a> EditBuilder<'a> {
    /// The caller-chosen request identity: the deduplication key of this submission (§4.1). A
    /// retry with the same id and the same intent returns the original receipt; a different
    /// intent under the same id is refused. Without one the plan commits directly (anonymous:
    /// no dedup, no stored receipt).
    pub fn request(mut self, id: impl Into<RequestId>) -> Self {
        self.request_id = Some(id.into());
        self
    }

    /// The revision this plan expects to commit on. Defaults to the session's current revision
    /// at commit time; setting it makes a competing writer's bump a [`ErrorCode::VersionConflict`].
    pub fn baseline(mut self, revision: Revision) -> Self {
        self.expected_revision = Some(revision);
        self
    }

    /// The one property this plan edits, by identity (never by name, list position or the
    /// current selection).
    pub fn target(mut self, target: Target) -> Self {
        self.target = Some(target);
        self
    }

    /// One interval operation: multiply `channels` by `factor` on `[range.start(), range.end())`
    /// (composition frames, left-closed right-open), applied once per instance after expression
    /// evaluation and before geometry transforms. `overwrite` replaces a different modifier on
    /// the same range and channels instead of refusing the range as ambiguous.
    pub fn multiply(mut self, range: CompFrameRange, channels: ChannelMask, factor: f64, overwrite: bool) -> Self {
        self.operations.push(Operation::Multiply { range, channels, factor, overwrite });
        self
    }

    /// One grouped key write: `keys` (layer times) written in a single operation. `overwrite`
    /// replaces existing keys at the same layer times instead of refusing them.
    pub fn write_keys(mut self, keys: Vec<KeyWrite>, overwrite: bool) -> Self {
        self.operations.push(Operation::WriteKeys { keys, overwrite });
        self
    }

    /// Publish the collected plan as one native transaction: one history step, one revision, one
    /// `ProjectChanged`, one receipt — and no legacy command dispatch (the session's journal
    /// stays empty). A refused plan publishes nothing and answers a typed [`SdkError`].
    pub fn commit(self) -> Result<EditReceipt, SdkError> {
        let target =
            self.target.ok_or_else(|| SdkError::new(ErrorCode::UnknownTarget, "the plan must name a target").suggest("set a target before committing"))?;
        if self.operations.is_empty() {
            return Err(SdkError::new(ErrorCode::InvalidValue, "a plan must name at least one operation"));
        }
        let expected = self.expected_revision.unwrap_or_else(|| Revision::new(self.session.revision));
        let edit_plan = EditPlan { request_id: self.request_id.unwrap_or_default(), target, expected_revision: expected, operations: self.operations };
        let (pt, ops, fingerprint) = resolve(&edit_plan)?;
        publish(self.session, &edit_plan, &pt, &ops, &fingerprint)
    }
}

/// One property read ([`SdkSession::snapshot_property`]): everything the typed surface reports
/// about one property at one composition frame, in the evaluation order the renderer uses.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct PropertySnapshot {
    /// The session revision this snapshot was read at.
    pub revision: Revision,
    /// The target as asked for.
    pub target: Target,
    /// The property's uid.
    pub uid: PropertyUid,
    pub name: String,
    /// The stable id within its parent kind (`scale`, `position`…).
    pub match_id: String,
    /// The value kind (`vec3`, `scalar`, …).
    pub kind: String,
    /// The instant read in every domain this session binds: composition frame and tick, layer
    /// time. Sequence, source and FilmCraft effect domains stay empty (nothing here binds them).
    pub time: TimeRecord,
    /// The stored static value (what an unkeyed property renders before modifiers).
    pub static_value: Value,
    /// The raw keys with their full metadata (interpolation, easing, tangents, roving, mute,
    /// label) — what the plan's writes preserve or replace.
    pub raw_keys: Vec<KeySnapshot>,
    /// The expression text, when one is attached.
    pub expression: Option<String>,
    /// Whether it is enabled.
    pub expression_enabled: bool,
    /// The expression's evaluated result, when a host evaluated it.
    pub expression_value: Option<Value>,
    /// Why the expression did not evaluate (no host, a failing or syntactically invalid
    /// expression): a missing host is reported, never claimed as an evaluated value.
    pub expression_error: Option<String>,
    /// The final effective value at [`Self::time`]: keyframes, then expression, then the
    /// interval modifiers in stored order.
    pub effective: Value,
    /// The persisted interval modifiers (comp-time ranges, channel masks, factors).
    pub modifiers: Vec<ModifierSnapshot>,
}

/// One raw key with the metadata a grouped write preserves or replaces.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct KeySnapshot {
    pub time: LayerTick,
    pub value: Value,
    pub in_interp: KeyInterp,
    pub out_interp: KeyInterp,
    pub in_ease: Vec<Ease>,
    pub out_ease: Vec<Ease>,
    pub continuous: bool,
    pub auto_bezier: bool,
    pub spatial_in: [f64; 3],
    pub spatial_out: [f64; 3],
    pub spatial_auto: bool,
    pub spatial_continuous: bool,
    pub roving: bool,
    /// Keyframe colour label (0 = none).
    pub label: u8,
    pub muted: bool,
}

impl From<&effectcraft_project::Keyframe> for KeySnapshot {
    fn from(k: &effectcraft_project::Keyframe) -> Self {
        Self {
            time: LayerTick(k.time),
            value: k.value.clone(),
            in_interp: key_interp(k.in_interp),
            out_interp: key_interp(k.out_interp),
            in_ease: k.in_ease.clone(),
            out_ease: k.out_ease.clone(),
            continuous: k.continuous,
            auto_bezier: k.auto_bezier,
            spatial_in: k.spatial_in,
            spatial_out: k.spatial_out,
            spatial_auto: k.spatial_auto,
            spatial_continuous: k.spatial_continuous,
            roving: k.roving,
            label: k.label,
            muted: k.muted,
        }
    }
}

/// One persisted interval modifier.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ModifierSnapshot {
    /// First comp tick in the range (inclusive).
    pub start: Tick,
    /// End comp tick (exclusive).
    pub end: Tick,
    pub channels: ChannelMask,
    pub factor: f64,
}

impl From<&effectcraft_project::IntervalModifier> for ModifierSnapshot {
    fn from(m: &effectcraft_project::IntervalModifier) -> Self {
        Self { start: m.start, end: m.end, channels: ChannelMask(m.channels), factor: m.factor }
    }
}

/// Resolve a contract target to the engine's plan target. Nested instance paths are refused:
/// the runtime does not resolve them yet, and a plan that cannot be kept exact is rejected with
/// the reason instead of silently editing the wrong object (§3).
fn plan_target(target: &Target) -> Result<PlanTarget, SdkError> {
    if !target.instance.is_root() {
        return Err(SdkError::new(
            ErrorCode::UnsupportedMapping,
            "nested instance paths are not resolved yet; target the composition's own layer (an empty or root instance path)",
        )
        .at_target(target)
        .suggest("re-read"));
    }
    Ok(PlanTarget { comp: ItemId(target.comp.get()), layer: effectcraft_project::LayerId(target.layer.get()), property: target.property.get() })
}

/// Shape-check, resolve and fingerprint one plan. This consults no project state: validation
/// runs against the working copy inside the one transaction (`plan::apply` validates first), so
/// a committed request answers its dedup before anything about the current project can refuse
/// it (docs/native-sdk.zh-CN.md §4.1).
fn resolve(edit_plan: &EditPlan) -> Result<(PlanTarget, Vec<PlanOp>, String), SdkError> {
    if edit_plan.operations.is_empty() {
        return Err(SdkError::new(ErrorCode::InvalidValue, "a plan must name at least one operation"));
    }
    if edit_plan.operations.len() > plan::MAX_OPERATIONS {
        return Err(SdkError::new(
            ErrorCode::BudgetExceeded,
            format!("the plan carries {} operations; the limit is {}", edit_plan.operations.len(), plan::MAX_OPERATIONS),
        ));
    }
    let pt = plan_target(&edit_plan.target)?;
    let ops: Vec<PlanOp> = edit_plan.operations.iter().cloned().map(PlanOp::from).collect();
    let fingerprint = plan::fingerprint(&pt, &ops);
    Ok((pt, ops, fingerprint))
}

/// One commit pipeline (§4): render guard, request dedup, baseline check, the single native
/// transaction, then the receipt (stored for retries when the plan carried a request id).
fn publish(session: &mut Session, edit_plan: &EditPlan, pt: &PlanTarget, ops: &[PlanOp], fingerprint: &str) -> Result<EditReceipt, SdkError> {
    if session.script_ui.render_host.is_some() {
        return Err(SdkError::new(ErrorCode::RenderInProgress, crate::scriptui::RENDER_WAIT_MESSAGE));
    }
    let warnings = warnings_for(ops);
    // §4.1 entry dedup: a committed request number answers its original receipt with the current
    // revision — even after an undo, which never redoes — and a different intent under it is
    // refused. The store is shared with the `sdk.edit` command.
    if !edit_plan.request_id.0.is_empty()
        && let Some(stored) = session.sdk_receipts.get(&edit_plan.request_id)
    {
        if stored.receipt.fingerprint != fingerprint {
            return Err(SdkError::new(
                ErrorCode::RequestConflict,
                format!("request `{}` was already committed with a different plan; use a new request id", edit_plan.request_id),
            )
            .suggest("re-read"));
        }
        return Ok(replay_receipt(&stored.receipt, &edit_plan.target, warnings));
    }
    let before = session.revision;
    // A new request checks the baseline it claims (§4.1): a competing writer's bump is a typed
    // conflict, and only one of them succeeds.
    if edit_plan.expected_revision.get() != before {
        return Err(SdkError::new(
            ErrorCode::VersionConflict,
            format!("baseline {} does not match the current revision {before}; re-read or re-preview", edit_plan.expected_revision),
        )
        .at_revision(Revision::new(before))
        .suggest("re-read"));
    }
    // The one native transaction: `Session::edit` runs the plan on its working copy and publishes
    // it as one history step, one revision bump and one `ProjectChanged` — or nothing at all. No
    // command is dispatched and nothing is journaled.
    let mut report = ApplyReport::default();
    let mut failure = None;
    let outcome = session.edit(EDIT_LABEL, None, |p, _| match plan::apply(p, pt, ops) {
        Ok(r) => {
            report = r;
            Ok(())
        }
        Err(e) => {
            let msg = e.to_string();
            failure = Some(e);
            Err(EngineError::Other(msg))
        }
    });
    if let Some(e) = failure {
        return Err(sdk_error(&e, &edit_plan.target, Revision::new(session.revision)));
    }
    outcome.map_err(|e| SdkError::new(ErrorCode::Internal, e.to_string()))?;
    let changed = session.revision != before;
    let receipt = EditReceipt {
        request_id: edit_plan.request_id.clone(),
        status: if changed { EditStatus::Applied } else { EditStatus::NoOp },
        before: Revision::new(before),
        after: Revision::new(session.revision),
        changes: if changed {
            vec![AppliedChange { target: edit_plan.target.clone(), operations: report.changed_operations, keys_written: report.keys_written }]
        } else {
            vec![]
        },
        // The pixel-impact spans are not bounded by the plan engine yet: `None` tells consumers
        // to recompute everything, the conservative answer (docs/native-sdk.zh-CN.md §4.4).
        dirty_spans: None,
        undo: if changed { Some(UndoRef { state: format!("rev-{}", session.revision), label: EDIT_LABEL.to_string() }) } else { None },
        warnings,
        error: None,
    };
    if !edit_plan.request_id.0.is_empty() {
        let mut stored = plan::Receipt::new(&edit_plan.request_id.0, changed, before, session.revision, &report);
        stored.fingerprint = fingerprint.to_string();
        session.sdk_receipts.insert(edit_plan.request_id.clone(), crate::cmd::sdk::Stored { receipt: stored });
    }
    Ok(receipt)
}

/// The original receipt of a committed request, as the typed surface answers a replay (§4.1):
/// the status and revisions it published with; the session's current revision the caller reads
/// from [`SdkSession::revision`].
fn replay_receipt(stored: &plan::Receipt, target: &Target, warnings: Vec<Warning>) -> EditReceipt {
    EditReceipt {
        request_id: RequestId::new(stored.request.clone()),
        status: if stored.changed { EditStatus::Applied } else { EditStatus::NoOp },
        before: Revision::new(stored.before),
        after: Revision::new(stored.after),
        changes: if stored.changed {
            vec![AppliedChange { target: target.clone(), operations: stored.changed_operations, keys_written: stored.keys_written }]
        } else {
            vec![]
        },
        dirty_spans: None,
        undo: if stored.changed { Some(UndoRef { state: format!("rev-{}", stored.after), label: EDIT_LABEL.to_string() }) } else { None },
        warnings,
        error: None,
    }
}

/// The structural warnings one plan's operations carry on previews and receipts.
fn warnings_for(ops: &[PlanOp]) -> Vec<Warning> {
    let mut warnings = vec![];
    if ops.iter().any(|o| matches!(o, PlanOp::WriteKeys { .. })) {
        warnings.push(Warning {
            code: "neighbor-interpolation".into(),
            message: "grouped key writes can change the interpolation of neighbouring segments; the affected pixel range is not bounded".into(),
        });
    }
    if ops.iter().any(|o| matches!(o, PlanOp::Multiply { .. })) {
        warnings.push(Warning {
            code: "cross-frame-effects".into(),
            message: "effects that sample across frames may spread the pixel impact one frame past the listed ranges".into(),
        });
    }
    warnings
}

/// A plan refusal as the typed error: the contract code the plan engine carries, the failing
/// operation (0-based), the target, the revision to rebase on and what the caller may do next.
fn sdk_error(e: &PlanError, target: &Target, current: Revision) -> SdkError {
    let err = SdkError::new(e.code, e.message.clone()).at_operation(e.operation).at_revision(current).at_target(target);
    match e.code {
        ErrorCode::StalePlan | ErrorCode::VersionConflict => err.suggest("re-preview"),
        ErrorCode::UnknownTarget | ErrorCode::NotWritable | ErrorCode::WrongEpoch => err.suggest("re-read"),
        _ => err,
    }
}

fn unknown_target(target: &Target, message: String) -> SdkError {
    SdkError::new(ErrorCode::UnknownTarget, message).at_target(target).suggest("re-read")
}

fn policy_refused(e: EngineError) -> SdkError {
    SdkError::new(ErrorCode::PolicyRefused, e.to_string()).suggest("re-read")
}

/// The preview's differences, impact domain and control frames, sampled from the working copy
/// the dry run applied the plan to (`work`); the committed project is only read.
fn build_preview(session: &Session, edit_plan: &EditPlan, pt: &PlanTarget, ops: &[PlanOp], work: &Project, plan_ref: PlanRef) -> PlanPreview {
    let baseline = Revision::new(session.revision);
    // A grouped write can change neighbouring interpolation: the impact is not bounded, and
    // `None` tells consumers to recompute everything. Pure interval plans bound it to their
    // ranges (with the cross-frame warning previews and receipts carry).
    let affected = if ops.iter().any(|o| matches!(o, PlanOp::WriteKeys { .. })) {
        None
    } else {
        Some(
            ops.iter()
                .filter_map(|o| match o {
                    PlanOp::Multiply { start_frame, end_frame, .. } => CompFrameRange::new(*start_frame, *end_frame),
                    PlanOp::WriteKeys { .. } => None,
                })
                .collect(),
        )
    };
    let frames = session.project.comp(pt.comp).map(|c| probe_frames(c, pt, ops)).unwrap_or_default();
    let control_frames = sample_frames(&session.project, work, pt, &frames);
    let changes = preview_changes(&session.project, work, pt, ops);
    // The preview's warnings are plain strings (the receipt's are typed `Warning`s); the same
    // structural notes lead both.
    let mut warnings: Vec<String> = warnings_for(ops).into_iter().map(|w| format!("{}: {}", w.code, w.message)).collect();
    // Control frames sample keyed values with modifiers; an expression's result is a separate
    // read (never claimed here).
    if let Some(prop) = session.project.comp(pt.comp).and_then(|c| c.layer(pt.layer)).and_then(|l| l.props.find(pt.property))
        && prop.has_expression()
    {
        warnings.push(
            "expression: the target has an expression; control frames show the keyed values with interval modifiers, not the expression result (read `snapshot_property` for evaluated values)".into(),
        );
    }
    PlanPreview { plan: plan_ref, target: edit_plan.target.clone(), baseline, affected, control_frames, changes, warnings }
}

/// The probe frames one preview samples: the boundary frames around every interval range (S03's
/// ±1 frame probes) and the comp frames of the first and last written keys.
fn probe_frames(comp: &Comp, pt: &PlanTarget, ops: &[PlanOp]) -> Vec<i64> {
    let frames = plan::frame_count(comp);
    let mut out: Vec<i64> = vec![];
    for op in ops {
        match op {
            PlanOp::Multiply { start_frame, end_frame, .. } => {
                for f in [*start_frame - 1, *start_frame, end_frame - 1, *end_frame] {
                    if (0..frames).contains(&f) {
                        out.push(f);
                    }
                }
            }
            PlanOp::WriteKeys { keys, .. } => {
                let Some(layer) = comp.layer(pt.layer) else { continue };
                let mut times: Vec<Tick> = keys.iter().map(|k| k.time).collect();
                times.sort_unstable();
                for t in times.iter().take(2).chain(times.iter().rev().take(2)) {
                    let f = comp.frame_rate.frame_at(layer.comp_time(*t));
                    if (0..frames).contains(&f) {
                        out.push(f);
                    }
                }
            }
        }
    }
    out.sort_unstable();
    out.dedup();
    out.truncate(MAX_CONTROL_FRAMES);
    out
}

/// The effective (keyed + modifier) value of the target property at one composition frame, or
/// `None` when the target is gone.
fn sample(project: &Project, pt: &PlanTarget, frame: i64) -> Option<Value> {
    let comp = project.comp(pt.comp)?;
    let layer = comp.layer(pt.layer)?;
    let prop = layer.props.find(pt.property)?;
    let t = comp.frame_rate.tick_of(frame);
    let v = prop.value_at(layer.layer_time(t));
    Some(prop.apply_modifiers(t, v))
}

/// The before/after pairs at the probe frames.
fn sample_frames(before: &Project, after: &Project, pt: &PlanTarget, frames: &[i64]) -> Vec<ControlFrame> {
    frames.iter().map(|&f| ControlFrame { frame: CompFrame(f), before: sample(before, pt, f), after: sample(after, pt, f) }).collect()
}

/// One previewed change per operation that actually changes something (a factor-1.0 multiply and
/// a rewrite of identical keys change nothing and are left out).
fn preview_changes(before: &Project, after: &Project, pt: &PlanTarget, ops: &[PlanOp]) -> Vec<PreviewChange> {
    let old = before.comp(pt.comp).and_then(|c| c.layer(pt.layer)).and_then(|l| l.props.find(pt.property));
    let new = after.comp(pt.comp).and_then(|c| c.layer(pt.layer)).and_then(|l| l.props.find(pt.property));
    let (Some(old), Some(new)) = (old, new) else { return vec![] };
    let mut out = vec![];
    for (i, op) in ops.iter().enumerate() {
        match op {
            PlanOp::Multiply { start_frame, end_frame, channels, factor, .. } => {
                if *factor == 1.0 {
                    continue;
                }
                let Some(comp) = before.comp(pt.comp) else { continue };
                let start = comp.frame_rate.tick_of(*start_frame);
                let end = comp.frame_rate.tick_of(*end_frame);
                let added = new.modifiers.iter().any(|m| m.start == start && m.end == end && m.channels == channels.0 && m.factor == *factor)
                    && !old.modifiers.iter().any(|m| m.start == start && m.end == end && m.channels == channels.0 && m.factor == *factor);
                if !added {
                    continue;
                }
                // Bounded samples inside the range: first frame, middle, last.
                let mut samples = vec![];
                for f in [*start_frame, (*start_frame + end_frame) / 2, end_frame - 1] {
                    if let (Some(b), Some(a)) = (sample(before, pt, f), sample(after, pt, f)) {
                        samples.push(ControlFrame { frame: CompFrame(f), before: Some(b), after: Some(a) });
                    }
                }
                out.push(PreviewChange {
                    operation: i,
                    description: format!("multiply channels {:#06b} by {factor} on [{start_frame}, {end_frame})", channels.0),
                    samples,
                });
            }
            PlanOp::WriteKeys { keys, .. } => {
                let changed = keys.iter().any(|k| match new.keys.iter().find(|w| w.time == k.time) {
                    Some(w) => old.keys.iter().find(|o| o.time == k.time).is_none_or(|o| *o != *w),
                    None => false,
                });
                if !changed {
                    continue;
                }
                let mut samples = vec![];
                for k in keys.iter().take(3) {
                    let f = frame_of(before, pt, k.time);
                    if let (Some(b), Some(a)) = (sample(before, pt, f), sample(after, pt, f)) {
                        samples.push(ControlFrame { frame: CompFrame(f), before: Some(b), after: Some(a) });
                    }
                }
                out.push(PreviewChange { operation: i, description: format!("write {} key(s) at layer times", keys.len()), samples });
            }
        }
    }
    out
}

/// The composition frame a layer time falls in (for key samples).
fn frame_of(project: &Project, pt: &PlanTarget, layer_time: Tick) -> i64 {
    let Some(comp) = project.comp(pt.comp) else { return 0 };
    let Some(layer) = comp.layer(pt.layer) else { return 0 };
    comp.frame_rate.frame_at(layer.comp_time(layer_time))
}

fn key_interp(i: Interp) -> KeyInterp {
    match i {
        Interp::Linear => KeyInterp::Linear,
        Interp::Bezier => KeyInterp::Bezier,
        Interp::Hold => KeyInterp::Hold,
    }
}
