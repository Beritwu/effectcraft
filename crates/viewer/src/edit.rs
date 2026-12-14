//! The shared numeric bar & agent preview/apply orchestration (D03-02,
//! docs/development/D03-precise-editing/README.md#d03-02, docs/agent-viewer.zh-CN.md §4.3–4.4).
//!
//! The numeric bar and the agent ask for the same thing — a typed change on a confirmed
//! [`SelectionRef`], over a `[start, end)` comp-frame range, on a baseline (`session_id`,
//! `project_epoch`, `expected_revision`) — and both build the one
//! [`EditPlan`](effectcraft_contracts::ops::EditPlan) through
//! [`plan_from_selection`](effectcraft_engine::sdk::plan_from_selection): the same function over
//! the same inputs builds the same plan on both paths (A04 parity, proven by the acceptance
//! tests). [`preview_numeric`] dry-runs it and answers the structured preview (target with its
//! path and unit, old/new values, the affected range, the boundary and in-range diffs, the
//! single-use `PlanRef`, on-demand control frames); [`apply_numeric`] commits it through
//! `Session::sdk().commit_preview` with idempotent request-id dedup and answers the receipt plus
//! the frame summary. A stale or expired reference (after another edit, an undo or a project
//! switch) is refused cleanly — `StalePlan` / `VersionConflict` / `WrongEpoch`,
//! `nothing_published: true` — and demands a fresh preview; a committed plan is never
//! double-multiplied.
//!
//! The four result slots — [`StatusBoard`'s `edit_status`, `refresh_status`, `save_status`,
//! `export_status`] — are independent: a failed export never overwrites a successful edit's
//! slot (README D03-02: "分别显示修改、刷新、保存和导出结果").
//!
//! [`project.save`], [`project.reopen`] and [`project.export`] ([`save_project`],
//! [`reopen_project`], [`export_project`]) are strictly typed and confined: every path goes
//! through the session's confinement checks ([`Session::check_read_path`] /
//! [`Session::check_write_path`], S05), nothing here dispatches a legacy command or runs
//! arbitrary code, and a missing capability (no export encoder) is reported as such, never
//! faked as success (AGENTS.md Rule 15).
//!
//! Portable: no `std::net`, no threads — the `wasm32` page reuses the same orchestration the
//! loopback [`server`](crate::server) runs natively.

use effectcraft_contracts::error::{ErrorCode, SdkError};
use effectcraft_contracts::ids::{CompId, RequestId, Revision};
use effectcraft_contracts::ops::{ControlFrame, EditPlan, PreviewChange, Target};
use effectcraft_contracts::receipt::EditReceipt;
use effectcraft_contracts::refs::{PlanRef, SelectionRef};
use effectcraft_contracts::time::{CompFrame, CompFrameRange};
use effectcraft_engine::Session;
use effectcraft_keyframe::Value;
use effectcraft_project::{ItemId, ParamUi};
use effectcraft_time::Tick;
use serde::{Deserialize, Serialize};
use serde_json::{Value as Json, json};

use crate::selection::SelectionStore;

pub use effectcraft_engine::sdk::{EditBaseline, PreparedPlanInfo, SelectionChange, plan_from_selection};

// ---------------------------------------------------------------------------
// The four independent status slots
// ---------------------------------------------------------------------------

/// One status slot's state. `Pending` is a real state, not a failure: the edit is committed and
/// the new picture renders on the next frame request.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StatusState {
    /// Nothing happened in this slot yet.
    #[default]
    Idle,
    /// A request is in flight.
    Busy,
    /// The operation succeeded.
    Ok,
    /// The result awaits the next step (a committed edit whose new frame has not rendered yet).
    Pending,
    /// The request was refused (typed reason; nothing was published).
    Refused,
    /// The operation failed.
    Failed,
}

/// One independent status slot: the state, what happened, and the revision it refers to.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatusSlot {
    pub state: StatusState,
    #[serde(default)]
    pub message: String,
    /// The session revision the slot's result refers to (decimal string on the wire).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<u64>,
}

impl StatusSlot {
    pub fn ok(message: impl Into<String>, revision: Option<u64>) -> Self {
        Self { state: StatusState::Ok, message: message.into(), revision }
    }
    pub fn pending(message: impl Into<String>, revision: Option<u64>) -> Self {
        Self { state: StatusState::Pending, message: message.into(), revision }
    }
    pub fn refused(error: &SdkError) -> Self {
        Self { state: StatusState::Refused, message: error.to_string(), revision: error.current.map(|r| r.0) }
    }
    pub fn failed(message: impl Into<String>) -> Self {
        Self { state: StatusState::Failed, message: message.into(), revision: None }
    }
    /// The slot on the wire: the state's name, the message and the revision as a decimal string.
    pub fn to_wire(&self) -> Json {
        json!({
            "state": serde_json::to_value(self.state).unwrap_or(Json::Null),
            "message": self.message,
            "revision": self.revision.map(|r| r.to_string()),
        })
    }
}

/// The four independent result slots (D03-02): edit, refresh, save and export each keep their
/// own — one failing never overwrites another's result.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatusBoard {
    pub edit_status: StatusSlot,
    pub refresh_status: StatusSlot,
    pub save_status: StatusSlot,
    pub export_status: StatusSlot,
}

impl StatusBoard {
    /// The board on the wire (`viewer.state`'s `editStatus`/`refreshStatus`/`saveStatus`/
    /// `exportStatus` keys).
    pub fn to_wire(&self) -> Json {
        json!({
            "editStatus": self.edit_status.to_wire(),
            "refreshStatus": self.refresh_status.to_wire(),
            "saveStatus": self.save_status.to_wire(),
            "exportStatus": self.export_status.to_wire(),
        })
    }
}

// ---------------------------------------------------------------------------
// The shared preview (numeric bar & agent)
// ---------------------------------------------------------------------------

/// The unit a property is edited in (D03-02: the preview names the target's unit): from the
/// property's presentation. A plain number has no unit.
pub fn unit_of(ui: &ParamUi) -> &'static str {
    match ui {
        ParamUi::Percent => "%",
        ParamUi::Pixels | ParamUi::Point | ParamUi::Point3 => "px",
        ParamUi::Angle => "deg",
        _ => "",
    }
}

/// The target the preview names: the ids, the property's uid path, name, value kind and unit.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EditTargetInfo {
    pub comp: u64,
    pub layer: u64,
    pub property: u64,
    /// The property's uid path in the layer tree (`transform/scale`).
    pub path: String,
    pub name: String,
    pub match_id: String,
    /// The value kind (`vec3`, `scalar`, …).
    pub kind: String,
    /// The unit (`%`, `px`, `deg`, …; empty for a unitless number).
    pub unit: String,
}

/// Where a sampled diff sits relative to the edit range (the boundary & in-range diffs, D03-02).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiffPosition {
    /// The frame before the range (`start - 1`): unchanged.
    StartMinus1,
    /// The range's first frame (`start`): changed.
    Start,
    /// The range's last frame (`end - 1`): changed.
    EndMinus1,
    /// The frame at the range's exclusive end (`end`): unchanged.
    End,
    /// A frame inside the range.
    InRange,
    /// A frame of a written key's neighbourhood (a grouped write).
    KeyTime,
}

/// One sampled before/after diff at one comp frame.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ValueDiff {
    pub frame: i64,
    pub position: DiffPosition,
    pub before: Option<Value>,
    pub after: Option<Value>,
}

/// One numeric-bar/agent edit request: the confirmed selection, the target the selection
/// confirms, the `[start, end)` range (the selection's own when `None`), the change, the request
/// id and the baseline.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NumericEditRequest {
    pub selection: SelectionRef,
    pub target: Target,
    #[serde(default)]
    pub range: Option<CompFrameRange>,
    pub change: SelectionChange,
    pub request_id: RequestId,
    pub baseline: EditBaseline,
}

/// The structured preview the numeric bar and the agent share (D03-02): the single-use
/// [`PlanRef`], the selection and baseline it was made on, the target with its unit, the
/// affected frame ranges, the boundary & in-range diffs and the on-demand control frames.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NumericPreview {
    pub plan: PlanRef,
    pub selection: SelectionRef,
    pub baseline: Revision,
    pub range: CompFrameRange,
    pub target: EditTargetInfo,
    /// The frame ranges whose pixels may change (`None`: unknown — recompute everything).
    pub affected: Option<Vec<CompFrameRange>>,
    /// The boundary & in-range diffs (and any on-demand control frames), each before/after.
    pub diffs: Vec<ValueDiff>,
    pub changes: Vec<PreviewChange>,
    pub warnings: Vec<String>,
}

/// Preview one edit request (D03-02): the binding, the selection and the plan are validated,
/// the plan is dry-run on a working copy and the prepared plan stored under its single-use
/// [`PlanRef`]. The committed project, the undo history and the frame cache are never touched:
/// a preview publishes nothing. `extra_frames` are the on-demand control frames (empty by
/// default: the boundary probes `start-1`, `start`, `end-1`, `end` are always sampled).
pub fn preview_numeric(session: &mut Session, request: &NumericEditRequest, extra_frames: &[CompFrame]) -> Result<NumericPreview, SdkError> {
    // The baseline names the live session and generation; the selection is still the user's.
    request.baseline.check(session)?;
    validate_selection(&request.selection, session)?;
    // The one plan both paths submit (the shared builder is the single source of truth).
    let plan = plan_from_selection(&request.selection, &request.target, request.range, &request.change, request.request_id.clone(), &request.baseline)?;
    let preview = session.sdk().preview_with_frames(&plan, extra_frames)?;
    let range = request.range.unwrap_or(request.selection.range);
    let target = target_info(session, &request.target)?;
    let diffs = control_diffs(&request.change, range, &preview.control_frames);
    Ok(NumericPreview {
        plan: preview.plan,
        selection: request.selection.clone(),
        baseline: preview.baseline,
        range,
        target,
        affected: preview.affected,
        diffs,
        changes: preview.changes,
        warnings: preview.warnings,
    })
}

/// The selection is still valid against the live session (the same check `selection.get` runs):
/// another session or generation is [`ErrorCode::WrongEpoch`], a deleted or replaced object is
/// [`ErrorCode::StaleSelection`] — never a silent retarget.
pub fn validate_selection(selection: &SelectionRef, session: &Session) -> Result<(), SdkError> {
    SelectionStore::validate(selection, session).map_err(|code| match code {
        ErrorCode::WrongEpoch => {
            SdkError::new(ErrorCode::WrongEpoch, "the selection names another session or project generation; re-pick the object").suggest("re-pick")
        }
        other => SdkError::new(other, "the selection is stale (an object was deleted or replaced); re-pick the object").suggest("re-pick"),
    })
}

/// The target's identity read from the project: the uid path, the name, the value kind and the
/// unit (D03-02: the preview shows what is edited, in which unit).
pub fn target_info(session: &Session, target: &Target) -> Result<EditTargetInfo, SdkError> {
    let pid = ItemId(target.comp.0);
    let comp = session.project.comp(pid).ok_or_else(|| {
        SdkError::new(ErrorCode::UnknownTarget, format!("no composition {} in this project", target.comp.0)).at_target(target).suggest("re-read")
    })?;
    let layer = comp.layer(effectcraft_project::LayerId(target.layer.0)).ok_or_else(|| {
        SdkError::new(ErrorCode::UnknownTarget, format!("no layer {} in composition {}", target.layer.0, target.comp.0)).at_target(target).suggest("re-read")
    })?;
    let prop = layer.props.find(target.property.0).ok_or_else(|| {
        SdkError::new(ErrorCode::UnknownTarget, format!("no property uid {} on layer {}", target.property.0, target.layer.0))
            .at_target(target)
            .suggest("re-read")
    })?;
    Ok(EditTargetInfo {
        comp: target.comp.get(),
        layer: target.layer.get(),
        property: target.property.get(),
        path: layer.props.path_of(target.property.0).unwrap_or_default(),
        name: prop.name.clone(),
        match_id: prop.match_id.clone(),
        kind: prop.value.kind_name().to_string(),
        unit: unit_of(&prop.ui).to_string(),
    })
}

/// The preview's control frames as labelled diffs: a grouped write's probes sit at key times,
/// an interval multiply's at the range boundaries and inside it.
fn control_diffs(change: &SelectionChange, range: CompFrameRange, frames: &[ControlFrame]) -> Vec<ValueDiff> {
    let grouped = matches!(change, SelectionChange::WriteKeys { .. });
    frames
        .iter()
        .map(|cf| ValueDiff {
            frame: cf.frame.0,
            position: if grouped {
                DiffPosition::KeyTime
            } else {
                match cf.frame.0 {
                    f if f == range.start().0 - 1 => DiffPosition::StartMinus1,
                    f if f == range.start().0 => DiffPosition::Start,
                    f if f == range.end().0 - 1 => DiffPosition::EndMinus1,
                    f if f == range.end().0 => DiffPosition::End,
                    _ => DiffPosition::InRange,
                }
            },
            before: cf.before.clone(),
            after: cf.after.clone(),
        })
        .collect()
}

// ---------------------------------------------------------------------------
// The shared apply (numeric bar & agent)
// ---------------------------------------------------------------------------

/// One apply submission: the single-use [`PlanRef`] from [`preview_numeric`], the caller's
/// request id and expected revision (both validated against the prepared plan before the
/// single-use commit; both optional), and the composition the plan targets (the frame summary
/// maps the receipt's tick spans to its frames).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ApplyRequest {
    pub plan_ref: PlanRef,
    #[serde(default)]
    pub request_id: Option<RequestId>,
    #[serde(default)]
    pub expected_revision: Option<Revision>,
    #[serde(default)]
    pub comp: Option<CompId>,
}

/// One applied plan: the receipt (the changes, the before/after revisions, the `UndoRef`, the
/// `dirty_spans`) and the frame summary — the comp frame ranges needing a refresh (`None`:
/// unknown, refresh everything).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EditOutcome {
    pub receipt: EditReceipt,
    pub frame_summary: FrameSummary,
}

/// Which frames of one comp an edit reached (D03-02: "显示实际变更、版本、撤销引用和新画面").
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FrameSummary {
    pub comp: CompId,
    /// The revision after the commit.
    pub revision: Revision,
    /// The inclusive comp frame ranges needing a refresh; `None`: unknown — refresh everything.
    pub frames: Option<Vec<(i64, i64)>>,
}

/// Apply a previewed plan (D03-02): the caller's request id and expected revision are validated
/// against the prepared plan (a mismatch is a typed refusal that consumes nothing), then the
/// plan commits through `Session::sdk().commit_preview` — one native transaction, idempotent
/// request-id dedup (a retry answers the original receipt, never a second multiplication), the
/// receipt's real `dirty_spans` and the frame summary. A stale or expired reference answers
/// `StalePlan` / `VersionConflict` / `WrongEpoch` with `nothing_published: true` and demands a
/// fresh preview.
pub fn apply_numeric(session: &mut Session, request: &ApplyRequest) -> Result<EditOutcome, SdkError> {
    let info = session.sdk().inspect_plan(&request.plan_ref)?;
    if let Some(want) = &request.request_id
        && *want != info.request_id
    {
        let previewed = if info.request_id.0.is_empty() { "no request id (anonymous)".to_string() } else { format!("request `{}`", info.request_id) };
        return Err(SdkError::new(
            ErrorCode::RequestConflict,
            format!("the plan was previewed under {previewed}; apply it with that request id, or preview it again under the one you apply with"),
        )
        .suggest("re-preview"));
    }
    if let Some(want) = &request.expected_revision
        && *want != info.baseline
    {
        return Err(SdkError::new(
            ErrorCode::VersionConflict,
            format!("the plan was previewed against revision {}; this apply expects {}; preview it again on the live revision", info.baseline, want),
        )
        .at_revision(info.baseline)
        .suggest("re-preview"));
    }
    let receipt = session.sdk().commit_preview(&request.plan_ref)?;
    let comp = receipt.changes.first().map(|c| c.target.comp).or(request.comp).unwrap_or_default();
    let revision = receipt.after;
    let frames = receipt.dirty_spans.as_ref().and_then(|spans| summary_frames(session, comp, spans));
    Ok(EditOutcome { receipt, frame_summary: FrameSummary { comp, revision, frames } })
}

/// The receipt's comp-time tick spans as inclusive comp frame ranges (the refresh hint).
fn summary_frames(session: &Session, comp: CompId, spans: &[(Tick, Tick)]) -> Option<Vec<(i64, i64)>> {
    let c = session.project.comp(ItemId(comp.0))?;
    Some(spans.iter().map(|(s, e)| (c.frame_rate.frame_at(Tick(s.0)), c.frame_rate.frame_at(Tick(e.0)))).collect())
}

/// Undo one step (the whole plan it published, as one user undo).
pub fn undo_numeric(session: &mut Session) -> Result<Revision, SdkError> {
    session.sdk().undo()
}

/// Redo one undone step.
pub fn redo_numeric(session: &mut Session) -> Result<Revision, SdkError> {
    session.sdk().redo()
}

// ---------------------------------------------------------------------------
// Save, reopen and export: typed and confined (no legacy command dispatch)
// ---------------------------------------------------------------------------

/// The typed file operations live on the engine's typed SDK
/// ([`SdkSession::save`](effectcraft_engine::sdk::SdkSession::save),
/// [`SdkSession::reopen`](effectcraft_engine::sdk::SdkSession::reopen),
/// [`SdkSession::export`](effectcraft_engine::sdk::SdkSession::export)) so the Viewer's routes and
/// the external SDK's wire methods share **one** implementation: typed, confined by the session's
/// read/write roots ([`Session::check_read_path`] / [`Session::check_write_path`], S05), zero
/// legacy command dispatch, and a missing capability (no export encoder) reported as such, never
/// faked as success (AGENTS.md Rule 15). These wrappers keep the viewer's orchestration surface.
pub use effectcraft_engine::sdk::{ExportReport, ExportRequest, ReopenReport, SaveReport};

/// Save the open project (D03-02 `project.save`): see the engine's [`SdkSession::save`].
pub fn save_project(session: &mut Session, path: Option<&str>) -> Result<SaveReport, SdkError> {
    session.sdk().save(path)
}

/// Reopen a saved project (D03-02 `project.reopen`): see the engine's [`SdkSession::reopen`].
pub fn reopen_project(session: &mut Session, path: &str) -> Result<ReopenReport, SdkError> {
    session.sdk().reopen(path)
}

/// Export the active composition (D03-02 `project.export`): see the engine's [`SdkSession::export`].
pub fn export_project(session: &mut Session, request: &ExportRequest) -> Result<ExportReport, SdkError> {
    session.sdk().export(request)
}

/// The output format names the export accepts.
pub fn export_formats() -> Vec<&'static str> {
    effectcraft_engine::sdk::export_formats()
}

// ---------------------------------------------------------------------------
// The web boundary codec: 64-bit ids, revisions and ticks as decimal strings
// ---------------------------------------------------------------------------

/// A `PlanRef` on the wire: the plan id, generation and baseline as decimal strings (the web
/// boundary's exact-integer encoding), the fingerprint and session as-is.
pub fn plan_ref_to_wire(r: &PlanRef) -> Json {
    json!({
        "id": r.id.0.to_string(),
        "fingerprint": r.fingerprint,
        "session": r.session.0,
        "epoch": r.epoch.0.to_string(),
        "baseline": r.baseline.0.to_string(),
    })
}

/// Parse a wire `PlanRef` back, strictly: every decimal string must be a valid integer.
pub fn plan_ref_from_wire(v: &Json) -> Option<PlanRef> {
    let u64f = |key: &str| effectcraft_contracts::codec::parse_u64(v.get(key)?.as_str()?).ok();
    Some(PlanRef {
        id: effectcraft_contracts::ids::PlanId::new(u64f("id")?),
        fingerprint: v.get("fingerprint")?.as_str()?.to_string(),
        session: effectcraft_contracts::ids::SessionId::new(v.get("session")?.as_str()?.to_string()),
        epoch: effectcraft_contracts::ids::ProjectEpoch::new(u64f("epoch")?),
        baseline: effectcraft_contracts::ids::Revision::new(u64f("baseline")?),
    })
}

/// A [`NumericPreview`] on the wire: the plan reference, the selection, the target with its unit,
/// the affected ranges and the labelled diffs — no frame pixels (the default edit/preview replies
/// never ship a full RGBA frame, D03-03).
pub fn preview_to_wire(p: &NumericPreview) -> Json {
    json!({
        "planRef": plan_ref_to_wire(&p.plan),
        "selection": crate::selection::selection_to_wire(&p.selection),
        "baseline": p.baseline.0.to_string(),
        "range": { "start": p.range.start().0.to_string(), "end": p.range.end().0.to_string() },
        "target": {
            "comp": p.target.comp.to_string(),
            "layer": p.target.layer.to_string(),
            "property": p.target.property.to_string(),
            "path": p.target.path,
            "name": p.target.name,
            "matchId": p.target.match_id,
            "kind": p.target.kind,
            "unit": p.target.unit,
        },
        "affected": p.affected.as_ref().map(|ranges| {
            ranges.iter().map(|r| json!({ "start": r.start().0.to_string(), "end": r.end().0.to_string() })).collect::<Vec<_>>()
        }),
        "diffs": p.diffs.iter().map(|d| json!({
            "frame": d.frame.to_string(),
            "position": serde_json::to_value(d.position).unwrap_or(Json::Null),
            "before": d.before,
            "after": d.after,
        })).collect::<Vec<_>>(),
        "changes": p.changes,
        "warnings": p.warnings,
    })
}

/// An [`EditReceipt`] on the wire: the status, the revisions, the changes, the `UndoRef`, the
/// dirty spans (ticks as decimal strings; `null` = unknown, `[]` = confirmed zero impact) and
/// the typed error when refused.
pub fn receipt_to_wire(r: &EditReceipt) -> Json {
    json!({
        "requestId": r.request_id.0,
        "status": serde_json::to_value(r.status).unwrap_or(Json::Null),
        "before": r.before.0.to_string(),
        "after": r.after.0.to_string(),
        "changes": r.changes.iter().map(|c| json!({
            "target": {
                "comp": c.target.comp.0.to_string(),
                "layer": c.target.layer.0.to_string(),
                "property": c.target.property.0.to_string(),
            },
            "operations": c.operations,
            "keysWritten": c.keys_written,
        })).collect::<Vec<_>>(),
        "dirtySpans": r.dirty_spans.as_ref().map(|spans| {
            spans.iter().map(|(s, e)| json!([s.0.to_string(), e.0.to_string()])).collect::<Vec<_>>()
        }),
        "undo": r.undo.as_ref().map(|u| json!({ "state": u.state, "label": u.label })),
        "warnings": r.warnings,
        "error": r.error,
    })
}

/// An [`EditOutcome`] on the wire: the receipt and the frame summary (the refresh ranges as
/// inclusive decimal-string frame pairs; `null` = refresh everything).
pub fn outcome_to_wire(o: &EditOutcome) -> Json {
    json!({
        "receipt": receipt_to_wire(&o.receipt),
        "frameSummary": {
            "comp": o.frame_summary.comp.0.to_string(),
            "revision": o.frame_summary.revision.0.to_string(),
            "frames": o.frame_summary.frames.as_ref().map(|ranges| {
                ranges.iter().map(|(s, e)| json!([s.to_string(), e.to_string()])).collect::<Vec<_>>()
            }),
        },
    })
}

/// A [`SaveReport`] on the wire.
pub fn save_to_wire(r: &SaveReport) -> Json {
    json!({ "path": r.path, "bytes": r.bytes, "revision": r.revision.0.to_string(), "dirty": false })
}

/// A [`ReopenReport`] on the wire.
pub fn reopen_to_wire(r: &ReopenReport) -> Json {
    json!({ "path": r.path, "epoch": r.epoch.0.to_string(), "revision": r.revision.0.to_string() })
}

/// An [`ExportReport`] on the wire.
pub fn export_to_wire(r: &ExportReport) -> Json {
    json!({
        "path": r.path,
        "frames": r.frames,
        "width": r.width,
        "height": r.height,
        "bytes": r.bytes,
        "seconds": r.seconds,
        "audio": r.audio,
        "format": r.format,
    })
}

/// The prepared-plan info on the wire (what [`apply_numeric`] validated against).
pub fn prepared_info_to_wire(i: &PreparedPlanInfo) -> Json {
    json!({
        "requestId": i.request_id.0,
        "fingerprint": i.fingerprint,
        "baseline": i.baseline.0.to_string(),
        "session": i.session.0,
        "epoch": i.epoch.0.to_string(),
    })
}

/// An [`EditPlan`] on the wire (the plan both paths build): ids and the revision as decimal
/// strings, the operations as the canonical contract JSON.
pub fn plan_to_wire(p: &EditPlan) -> Json {
    json!({
        "requestId": p.request_id.0,
        "target": {
            "comp": p.target.comp.0.to_string(),
            "layer": p.target.layer.0.to_string(),
            "property": p.target.property.0.to_string(),
        },
        "expectedRevision": p.expected_revision.0.to_string(),
        "operations": p.operations,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use effectcraft_contracts::ids::{ProjectEpoch, SessionId};

    #[test]
    fn the_wire_codec_keeps_64_bit_quantities_exact() {
        let r = plan_ref_from_wire(&plan_ref_to_wire(&PlanRef {
            id: effectcraft_contracts::ids::PlanId::new(u64::MAX),
            fingerprint: "fp".into(),
            session: SessionId::new("s1"),
            epoch: ProjectEpoch::new(u64::MAX),
            baseline: Revision::new(u64::MAX),
        }))
        .expect("round-trips");
        assert_eq!(r.id.0, u64::MAX);
        assert_eq!(r.baseline.0, u64::MAX);
        // A malformed reference is refused, never guessed.
        assert!(plan_ref_from_wire(&json!({ "id": "nope" })).is_none());
    }

    #[test]
    fn the_status_board_serialises_the_four_slots() {
        let board = StatusBoard {
            edit_status: StatusSlot::ok("applied", Some(43)),
            export_status: StatusSlot::refused(&SdkError::new(ErrorCode::InsufficientResources, "no encoder")),
            ..Default::default()
        };
        let wire = board.to_wire();
        assert_eq!(wire["editStatus"]["state"], json!("ok"));
        assert_eq!(wire["editStatus"]["revision"], json!("43"));
        assert_eq!(wire["exportStatus"]["state"], json!("refused"));
        // The slots are independent: the export's refusal left the edit's `ok` untouched.
        assert_eq!(wire["refreshStatus"]["state"], json!("idle"));
        assert_eq!(wire["saveStatus"]["state"], json!("idle"));
    }

    #[test]
    fn the_diff_positions_label_the_boundaries() {
        let range = CompFrameRange::new(120, 180).expect("valid");
        let change = SelectionChange::Multiply { channels: effectcraft_contracts::ops::ChannelMask::XY, factor: 1.2, overwrite: false };
        let frames = vec![
            ControlFrame { frame: CompFrame::new(119), before: None, after: None },
            ControlFrame { frame: CompFrame::new(120), before: None, after: None },
            ControlFrame { frame: CompFrame::new(179), before: None, after: None },
            ControlFrame { frame: CompFrame::new(180), before: None, after: None },
            ControlFrame { frame: CompFrame::new(150), before: None, after: None },
        ];
        let diffs = control_diffs(&change, range, &frames);
        let positions: Vec<_> = diffs.iter().map(|d| d.position).collect();
        assert_eq!(positions, vec![DiffPosition::StartMinus1, DiffPosition::Start, DiffPosition::EndMinus1, DiffPosition::End, DiffPosition::InRange]);
        // A grouped write's probes sit at key times.
        let write = SelectionChange::WriteKeys { keys: vec![], overwrite: false };
        assert!(control_diffs(&write, range, &frames).iter().all(|d| d.position == DiffPosition::KeyTime));
    }

    #[test]
    fn the_units_come_from_the_property_presentation() {
        assert_eq!(unit_of(&ParamUi::Percent), "%");
        assert_eq!(unit_of(&ParamUi::Pixels), "px");
        assert_eq!(unit_of(&ParamUi::Point3), "px");
        assert_eq!(unit_of(&ParamUi::Angle), "deg");
        assert_eq!(unit_of(&ParamUi::Number), "");
        assert_eq!(unit_of(&ParamUi::Color), "");
    }
}
