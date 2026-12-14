//! Reviewable typed SDK plan generation and controlled execution (D05-04, H2).
//!
//! Framework §3 (执行) and §4: a creative task compiles into one or more **reviewable typed
//! `EditPlan`s** — plain contract data, built strictly outside the engine — and every write goes
//! through the native runtime's preview, authorisation, commit and dedup rules. An optional
//! parameter script or recipe stays external and emits typed ops only; a skill may not write
//! project files or bypass the native execution layer. The D05-04 acceptance requires a real SDK
//! edit with MCP and CLI shut off (this crate links neither: the test binaries depend on nothing
//! above the engine), a checkable structural diff and receipt, stale-target and unauthorized-write
//! refusals with **zero side effects**, duplicate-request idempotency with **zero double-edit**,
//! and a controlled with-skill vs without-skill comparison recording inputs, results, evidence and
//! cost.
//!
//! The execution policy is enforced *before* any session call: the runtime capability table is
//! read (never granted from), the target must sit inside the task's allowed comps and layers, the
//! evidence bundle must be fresh against the live session, and the plan's baseline must match the
//! session revision. A refusal at any of those points leaves the session untouched. Submission
//! itself is `preview` → `commit_preview` through [`Session::sdk`], one native transaction each;
//! a request id the engine already committed is resubmitted through the engine's own commit path,
//! whose request dedup runs before the baseline check and answers the original receipt, so a retry
//! never edits twice.
//!
//! The run assembles a serializable [`TaskRecord`] (framework §4: 任务 ID、目标、作用域、约束、预算、
//! 素材与工程版本、技能锁定记录、计划、回执和证据引用) that survives a restart without chat history.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Instant;

use effectcraft_contracts::error::ErrorCode;
use effectcraft_contracts::ids::{CompId, LayerId, ProjectEpoch, RequestId, Revision};
use effectcraft_contracts::ops::{ChannelMask, EditPlan, KeyWrite, Operation, PlanPreview, Target};
use effectcraft_contracts::receipt::EditReceipt;
use effectcraft_contracts::refs::CapabilityId;
use effectcraft_contracts::time::CompFrameRange;
use effectcraft_engine::Session;
use effectcraft_engine::confine::{Access, Confinement};
use serde::{Deserialize, Serialize};

use crate::evidence::{EvidenceBundle, StaleEvidence};
use crate::resolve::SkillLockfile;

/// The creative task the external Agent decided on (framework §2, 创作任务): intent, target
/// description, scope, constraints, budgets and the media versions the task was planned against.
/// The domain layer records this state; it never replaces the host Agent's planner.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct CreativeTask {
    /// The task's stable id (the record's key across restarts).
    pub task_id: String,
    /// The user goal, verbatim.
    pub goal: String,
    /// What the task targets, in words; the concrete targets come from evidence and scope.
    pub target: String,
    /// What the task may touch.
    pub scope: TaskScope,
    /// Constraints the run must respect (free text, recorded verbatim).
    pub constraints: Vec<String>,
    /// The budgets the run is held to.
    pub budgets: TaskBudgets,
    /// The media versions the task was planned against: a media reference and the fingerprint its
    /// evidence was sampled at. Execution re-checks freshness against these.
    pub media_versions: Vec<MediaVersion>,
}

/// The task's authorized surface: which comps and layers may be edited, and which file roots
/// outputs may be written to (an empty write-root list refuses every file output).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskScope {
    pub allowed_comps: Vec<CompId>,
    pub allowed_layers: Vec<LayerId>,
    pub read_roots: Vec<PathBuf>,
    pub write_roots: Vec<PathBuf>,
}

/// The budgets a run is held to (enforced at compile and at execution; a budget refusal before
/// any commit leaves the session untouched).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskBudgets {
    /// At most this many typed operations across all compiled plans.
    pub max_operations: usize,
    /// At most this many plans per compile.
    pub max_plans: usize,
    /// At most this many plan submissions per run (a replayed request costs none).
    pub max_round_trips: usize,
    /// At most this many wall-clock milliseconds per run.
    pub max_elapsed_ms: u64,
}

/// One media version the task was planned against.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaVersion {
    pub media_ref: String,
    /// `sha256:<hex>` of the media content at planning time.
    pub fingerprint: String,
}

/// The locked skill a plan request exercises, by namespace and stable id.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SkillRef {
    pub namespace: String,
    pub id: String,
}

impl SkillRef {
    /// The display form `namespace/id`.
    pub fn display(&self) -> String {
        format!("{}/{}", self.namespace, self.id)
    }
}

/// The typed operation one request asks for — the external recipe's output stays typed data; the
/// engine only ever sees contracts operations.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "op")]
pub enum PlanOperation {
    /// An interval multiply on the target's channels.
    Multiply { range: CompFrameRange, channels: ChannelMask, factor: f64, overwrite: bool },
    /// Grouped key writes on the target (layer ticks, exactly as stored).
    WriteKeys { keys: Vec<KeyWrite>, overwrite: bool },
}

/// One plan request: the locked skill whose declared output it exercises, the request id (the
/// dedup key of one submission — stable across retries), the target and the typed operation.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PlanRequest {
    /// The locked skill this request runs under.
    pub skill: SkillRef,
    /// The skill's declared output token (an exact string from its `outputs`).
    pub output: String,
    /// The request id: the same id with the same intent answers the original receipt.
    pub request_id: String,
    pub target: Target,
    pub operation: PlanOperation,
}

/// Which knowledge the plans are bound to.
#[derive(Clone, Debug, PartialEq)]
pub enum PlanSource<'a> {
    /// Plans bound to locked skills: every request must name a locked skill and one of its
    /// declared outputs — a plan never runs on knowledge the lock did not pin.
    SkillBound(&'a SkillLockfile),
    /// The comparison's control run: baseline plans without a skill binding. They still go
    /// through the same scope, freshness, dedup and transaction rules at execution.
    Baseline,
}

/// Why a plan could not be compiled.
#[derive(Clone, Debug, PartialEq, thiserror::Error)]
pub enum PlanError {
    /// The request names a skill the lockfile does not pin.
    #[error("skill {skill} is not in the lockfile: plans only run on knowledge the lock pinned")]
    UnlockedSkill { skill: String },
    /// The locked skill does not declare the output the request exercises.
    #[error("skill {skill} does not declare the output {output:?}: a request may only exercise what the locked skill declares")]
    UndeclaredOutput { skill: String, output: String },
    /// The target is outside the task's authorized comps/layers.
    #[error("target comp {comp}/layer {layer} is outside the task scope")]
    TargetOutOfScope { comp: u64, layer: u64 },
    /// No evidence is bound to the target comp: the task edits what its evidence covers.
    #[error("no evidence is bound to composition {comp}")]
    NoEvidenceForComp { comp: u64 },
    /// A budget bound was exceeded at compile time.
    #[error("budget exceeded: {detail}")]
    Budget { detail: String },
    /// The record could not be written or read.
    #[error("task record: {0}")]
    Record(String),
}

/// Compile the task's requests into reviewable typed `EditPlan`s (strictly outside the engine:
/// plans are plain contract data). Every request must sit inside the task scope, be covered by
/// evidence, and — under [`PlanSource::SkillBound`] — name a locked skill and one of its declared
/// outputs. Budgets bound the plan and operation counts. `expected_revision` is the baseline the
/// plans are compiled against; execution re-checks it.
pub fn compile_plans(
    task: &CreativeTask,
    bundle: &EvidenceBundle,
    source: &PlanSource,
    requests: &[PlanRequest],
    expected_revision: Revision,
) -> Result<Vec<EditPlan>, PlanError> {
    if requests.len() > task.budgets.max_plans {
        return Err(PlanError::Budget { detail: format!("{} requests exceed the max_plans budget of {}", requests.len(), task.budgets.max_plans) });
    }
    let mut plans = Vec::with_capacity(requests.len());
    let mut op_count = 0usize;
    for request in requests {
        if let PlanSource::SkillBound(lock) = source {
            gate_on_skill(lock, request)?;
        }
        if !task.scope.allowed_comps.contains(&request.target.comp) || !task.scope.allowed_layers.contains(&request.target.layer) {
            return Err(PlanError::TargetOutOfScope { comp: request.target.comp.get(), layer: request.target.layer.get() });
        }
        if !bundle.items.iter().any(|item| item.comp_id == request.target.comp) {
            return Err(PlanError::NoEvidenceForComp { comp: request.target.comp.get() });
        }
        op_count += 1;
        if op_count > task.budgets.max_operations {
            return Err(PlanError::Budget { detail: format!("{} operations exceed the max_operations budget of {}", op_count, task.budgets.max_operations) });
        }
        plans.push(EditPlan {
            request_id: RequestId::new(request.request_id.clone()),
            target: request.target.clone(),
            expected_revision,
            operations: vec![operation_of(&request.operation)],
        });
    }
    Ok(plans)
}

/// The skill gate: the request's skill must be locked, and the output must be one it declares.
fn gate_on_skill(lock: &SkillLockfile, request: &PlanRequest) -> Result<(), PlanError> {
    let locked = lock
        .locked
        .iter()
        .find(|l| l.namespace == request.skill.namespace && l.id == request.skill.id)
        .ok_or_else(|| PlanError::UnlockedSkill { skill: request.skill.display() })?;
    if !locked.outputs.iter().any(|output| output == &request.output) {
        return Err(PlanError::UndeclaredOutput { skill: request.skill.display(), output: request.output.clone() });
    }
    Ok(())
}

/// One request's typed operation, as the contracts carry it.
fn operation_of(op: &PlanOperation) -> Operation {
    match op {
        PlanOperation::Multiply { range, channels, factor, overwrite } => {
            Operation::Multiply { range: *range, channels: *channels, factor: *factor, overwrite: *overwrite }
        }
        PlanOperation::WriteKeys { keys, overwrite } => Operation::WriteKeys { keys: keys.clone(), overwrite: *overwrite },
    }
}

/// The execution policy: the authorized surface the run checks every plan against *before* any
/// session call. Capabilities are not listed here — they are read from the live session at
/// execution (the table is a report, never a grant this crate invents).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ExecutionPolicy {
    /// Compositions the run may edit.
    pub allowed_comps: Vec<CompId>,
    /// Layers the run may edit (within the allowed comps).
    pub allowed_layers: Vec<LayerId>,
    /// File roots outputs may be written to; empty refuses every file output.
    pub write_roots: Vec<PathBuf>,
}

/// Why execution refused. Every pre-check refusal leaves the session untouched (`nothing
/// published`, in the runtime's words).
#[derive(Clone, Debug, thiserror::Error)]
pub enum ExecutionError {
    /// A capability the run needs is not reported available by the runtime table (read-only).
    #[error("capability `{capability}` is not reported available by the runtime{}", match &reason { Some(r) => format!(": {r}"), None => String::new() })]
    CapabilityUnavailable { capability: &'static str, reason: Option<String> },
    /// Unauthorized write: the plan's target is outside the execution policy.
    #[error("unauthorized write: target comp {comp}/layer {layer} is outside the execution policy")]
    UnauthorizedTarget { comp: u64, layer: u64 },
    /// The evidence behind the plans is stale: re-sample, or report insufficient evidence.
    #[error("evidence is stale: {stale}")]
    StaleEvidence { stale: StaleEvidence },
    /// Stale target: the plan's baseline is not the session's current revision.
    #[error("stale target: the plan's baseline {expected} is not the session revision {current}")]
    StaleBaseline { expected: u64, current: u64 },
    /// The same request id was already committed with a different intent.
    #[error("request `{request_id}` was already committed with a different plan; use a new request id")]
    RequestConflict { request_id: String },
    /// A budget bound was exceeded before a commit.
    #[error("budget exceeded: {detail}")]
    Budget { detail: String },
    /// A file output path is outside the policy's write roots.
    #[error("write path `{path}` is outside the policy's write roots")]
    WriteOutsideRoots { path: String },
    /// The task record could not be written or read.
    #[error("task record: {0}")]
    Record(String),
    /// The runtime refused the plan (the typed `SdkError` it answered with).
    #[error("the runtime refused the plan: {message} ({code:?})")]
    Sdk { code: ErrorCode, message: String },
}

impl From<effectcraft_contracts::error::SdkError> for ExecutionError {
    fn from(err: effectcraft_contracts::error::SdkError) -> ExecutionError {
        ExecutionError::Sdk { code: err.code, message: err.message }
    }
}

/// What one controlled run did: the receipts (including replays), the previews, the replay count,
/// the submission round trips and the wall-clock cost.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ExecutionSummary {
    pub receipts: Vec<EditReceipt>,
    pub previews: Vec<PlanPreview>,
    /// Plans answered from the engine's committed-request store: zero double-edit.
    pub replays: usize,
    /// Plan submissions that reached the runtime (a replay costs none).
    pub round_trips: usize,
    pub elapsed_ms: u64,
}

/// Execute compiled plans through the typed SDK with the policy enforced before and during every
/// session call — **zero MCP and zero CLI**: the run talks to `Session::sdk()` in-process, and
/// the engine's capability table reports the adapters unavailable (the tests assert exactly that
/// while the edit succeeds). Order per plan, mirroring docs/native-sdk.zh-CN.md §4.1: request
/// dedup first (a committed request answers its original receipt before anything about the
/// current project can refuse it), then budgets, then the baseline check, then `preview` →
/// `commit_preview` (one native transaction each).
pub fn execute_plans(
    session: &mut Session,
    task: &CreativeTask,
    policy: &ExecutionPolicy,
    bundle: &EvidenceBundle,
    plans: &[EditPlan],
) -> Result<ExecutionSummary, ExecutionError> {
    let start = Instant::now();
    check_capabilities(session)?;
    check_evidence(task, bundle, session)?;
    let mut receipts = Vec::new();
    let mut previews = Vec::new();
    let mut replays = 0;
    let mut round_trips = 0;
    for plan in plans {
        if !policy.allowed_comps.contains(&plan.target.comp) || !policy.allowed_layers.contains(&plan.target.layer) {
            return Err(ExecutionError::UnauthorizedTarget { comp: plan.target.comp.get(), layer: plan.target.layer.get() });
        }
        if let Some(receipt) = replay_if_committed(session, plan)? {
            receipts.push(receipt);
            replays += 1;
            continue;
        }
        if round_trips + 1 > task.budgets.max_round_trips {
            return Err(ExecutionError::Budget { detail: format!("max_round_trips is {}", task.budgets.max_round_trips) });
        }
        if start.elapsed().as_millis() > u128::from(task.budgets.max_elapsed_ms) {
            return Err(ExecutionError::Budget { detail: format!("max_elapsed_ms is {}", task.budgets.max_elapsed_ms) });
        }
        if plan.expected_revision.get() != session.revision {
            return Err(ExecutionError::StaleBaseline { expected: plan.expected_revision.get(), current: session.revision });
        }
        let preview = session.sdk().preview(plan)?;
        let receipt = session.sdk().commit_preview(&preview.plan)?;
        previews.push(preview);
        receipts.push(receipt);
        round_trips += 1;
    }
    Ok(ExecutionSummary { receipts, previews, replays, round_trips, elapsed_ms: start.elapsed().as_millis() as u64 })
}

/// The runtime capability check (read-only): `preview` and `apply` must be reported available.
fn check_capabilities(session: &mut Session) -> Result<(), ExecutionError> {
    let table = session.sdk().capabilities();
    for (id, name) in [(CapabilityId::Preview, "preview"), (CapabilityId::Apply, "apply")] {
        if !table.is_available(id) {
            return Err(ExecutionError::CapabilityUnavailable { capability: name, reason: table.get(id).and_then(|c| c.reason.clone()) });
        }
    }
    Ok(())
}

/// The evidence freshness check: every bundled item must still be fresh against the live session
/// and the task's media versions (a stale bundle means the plans were compiled against evidence
/// that no longer holds — re-sample or report insufficient evidence).
fn check_evidence(task: &CreativeTask, bundle: &EvidenceBundle, session: &Session) -> Result<(), ExecutionError> {
    let fingerprints: BTreeMap<String, String> = task.media_versions.iter().map(|m| (m.media_ref.clone(), m.fingerprint.clone())).collect();
    bundle.check_fresh(session, &fingerprints).map_err(|stale| ExecutionError::StaleEvidence { stale })
}

/// A committed request answers its original receipt through the engine's own canonical replay:
/// the plan is resubmitted via [`Session::sdk`]'s edit builder with its request id, and the
/// engine's commit pipeline (`crates/engine/src/sdk.rs`, `publish`) dedups the request **before**
/// the baseline check — so a retry at any later revision answers the stored receipt with the
/// engine's own fingerprint, warnings and dirty spans, a different intent under a committed id is
/// refused, and nothing is ever edited twice.
fn replay_if_committed(session: &mut Session, plan: &EditPlan) -> Result<Option<EditReceipt>, ExecutionError> {
    if plan.request_id.0.is_empty() || !session.sdk_receipts.contains_key(&plan.request_id) {
        return Ok(None);
    }
    let mut sdk = session.sdk();
    let mut builder = sdk.edit().request(plan.request_id.clone()).baseline(plan.expected_revision).target(plan.target.clone());
    for op in &plan.operations {
        builder = match op {
            Operation::Multiply { range, channels, factor, overwrite } => builder.multiply(*range, *channels, *factor, *overwrite),
            Operation::WriteKeys { keys, overwrite } => builder.write_keys(keys.clone(), *overwrite),
        };
    }
    match builder.commit() {
        Ok(receipt) => Ok(Some(receipt)),
        Err(err) if err.code == ErrorCode::RequestConflict => Err(ExecutionError::RequestConflict { request_id: plan.request_id.0.clone() }),
        Err(err) => Err(ExecutionError::from(err)),
    }
}

/// The measured costs of one run (D05-04: 记录…成本).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct CostMetrics {
    /// Index candidates scanned during retrieval.
    pub candidates_scanned: usize,
    /// Bytes loaded into context: the locked skills' bodies and assets (from the lockfile) plus
    /// the evidence bundle's serialized size.
    pub loaded_bytes: usize,
    /// Typed operations across all compiled plans.
    pub op_count: usize,
    /// Plan submissions that reached the runtime (a replay costs none).
    pub round_trips: usize,
    /// Wall-clock milliseconds of the run.
    pub elapsed_ms: u64,
}

/// The persistent task record (framework §4): everything needed to resume a task without chat
/// history — ids, goal, scope, constraints, budgets, media versions, the project epoch and the
/// before/after revisions, the skill lock, the plans, the previews, the receipts, the evidence
/// refs and the measured costs. Plain serializable data: JSON on disk or in a host store.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TaskRecord {
    pub task_id: String,
    pub goal: String,
    pub target: String,
    pub scope: TaskScope,
    pub constraints: Vec<String>,
    pub budgets: TaskBudgets,
    pub media_versions: Vec<MediaVersion>,
    pub project_epoch: ProjectEpoch,
    pub before_revision: Revision,
    pub after_revision: Revision,
    pub skill_lock: SkillLockfile,
    pub plans: Vec<EditPlan>,
    pub previews: Vec<PlanPreview>,
    pub receipts: Vec<EditReceipt>,
    pub evidence_refs: Vec<String>,
    pub cost_metrics: CostMetrics,
}

impl TaskRecord {
    /// The record as pretty JSON (the form a host stores or reviews).
    pub fn to_json(&self) -> Result<String, PlanError> {
        serde_json::to_string_pretty(self).map_err(|e| PlanError::Record(e.to_string()))
    }

    /// Write the record as JSON to `path`.
    pub fn save_json(&self, path: &Path) -> Result<(), PlanError> {
        let text = self.to_json()?;
        std::fs::write(path, text).map_err(|e| PlanError::Record(format!("{}: {e}", path.display())))
    }

    /// Read a record back (the restart path: 脱离聊天历史恢复原任务).
    pub fn load_json(path: &Path) -> Result<TaskRecord, PlanError> {
        let text = std::fs::read_to_string(path).map_err(|e| PlanError::Record(format!("{}: {e}", path.display())))?;
        serde_json::from_str(&text).map_err(|e| PlanError::Record(format!("{}: {e}", path.display())))
    }
}

/// Everything one controlled run needs beyond the session and the plans.
pub struct RunContext<'a> {
    /// The task being run (budgets, media versions and the record's fixed fields come from it).
    pub task: &'a CreativeTask,
    /// The execution policy checked before every plan.
    pub policy: &'a ExecutionPolicy,
    /// The evidence bundle the plans were compiled against.
    pub bundle: &'a EvidenceBundle,
    /// The skill lock the plans were compiled under — `None` records the empty baseline lock
    /// (the comparison's control run).
    pub lock: Option<&'a SkillLockfile>,
    /// The session revision the run started from.
    pub before_revision: Revision,
    /// The retrieval cost (index candidates scanned) that led to the selection.
    pub candidates_scanned: usize,
}

/// One controlled run: execute the plans through the policy and assemble the persistent record.
pub fn run_task(session: &mut Session, plans: &[EditPlan], ctx: &RunContext) -> Result<TaskRecord, ExecutionError> {
    let summary = execute_plans(session, ctx.task, ctx.policy, ctx.bundle, plans)?;
    Ok(build_record(session, plans, &summary, ctx))
}

/// Assemble the record from a finished run.
fn build_record(session: &Session, plans: &[EditPlan], summary: &ExecutionSummary, ctx: &RunContext) -> TaskRecord {
    let task = ctx.task;
    let op_count: usize = plans.iter().map(|plan| plan.operations.len()).sum();
    let lock_bytes = ctx.lock.map_or(0, |lock| lock.loaded_body_bytes);
    let bundle_bytes = serde_json::to_string(ctx.bundle).map(|text| text.len()).unwrap_or(0);
    TaskRecord {
        task_id: task.task_id.clone(),
        goal: task.goal.clone(),
        target: task.target.clone(),
        scope: task.scope.clone(),
        constraints: task.constraints.clone(),
        budgets: task.budgets.clone(),
        media_versions: task.media_versions.clone(),
        project_epoch: session.project_epoch,
        before_revision: ctx.before_revision,
        after_revision: Revision::new(session.revision),
        skill_lock: ctx.lock.cloned().unwrap_or_default(),
        plans: plans.to_vec(),
        previews: summary.previews.clone(),
        receipts: summary.receipts.clone(),
        evidence_refs: ctx.bundle.items.iter().map(|item| item.id.clone()).collect(),
        cost_metrics: CostMetrics {
            candidates_scanned: ctx.candidates_scanned,
            loaded_bytes: lock_bytes + bundle_bytes,
            op_count,
            round_trips: summary.round_trips,
            elapsed_ms: summary.elapsed_ms,
        },
    }
}

/// The controlled with-skill vs without-skill comparison (D05-04 acceptance; framework §3
/// Evaluation: 比较版本或无技能基线，区分未测试、失败与通过). Both runs record their inputs,
/// results, evidence and costs; the comparison is a record — one success never promotes anything
/// by itself. The two runs belong on two sessions over the same starting project (the baseline
/// must not see the skill run's edit), and both go through the same policy, freshness, dedup and
/// transaction rules.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SkillComparison {
    pub task_id: String,
    /// The run bound to the locked skill.
    pub with_skill: TaskRecord,
    /// The no-skill baseline run (the empty lockfile records that no skill was pinned).
    pub without_skill: TaskRecord,
    /// The evidence bundle both runs were compiled against (the shared inputs).
    pub evidence: EvidenceBundle,
}

impl SkillComparison {
    /// The comparison as pretty JSON (the evaluation record a host stores).
    pub fn to_json(&self) -> Result<String, PlanError> {
        serde_json::to_string_pretty(self).map_err(|e| PlanError::Record(e.to_string()))
    }
}

/// Save the record only inside the policy's write roots (the task's authorized output scope): the
/// engine's own [`Confinement`] decides — every symlink on the write path must resolve inside the
/// roots, so a dangling link whose target a write would create outside is refused — and a path
/// outside every root (or a non-UTF-8 path, or no roots at all) writes nothing.
pub fn save_record_checked(record: &TaskRecord, path: &Path, policy: &ExecutionPolicy) -> Result<(), ExecutionError> {
    let outside = || ExecutionError::WriteOutsideRoots { path: path.display().to_string() };
    if policy.write_roots.is_empty() {
        return Err(outside());
    }
    let Some(path_str) = path.to_str() else {
        return Err(outside());
    };
    let confinement = Confinement::new(&[], &policy.write_roots).map_err(|_| outside())?;
    confinement.check(path_str, Access::Write).map_err(|_| outside())?;
    record.save_json(path).map_err(|e| ExecutionError::Record(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A minimal record: `save_record_checked` only serializes it, the fields never matter here.
    fn record() -> TaskRecord {
        TaskRecord {
            task_id: "t1".to_string(),
            goal: "g".to_string(),
            target: "tg".to_string(),
            scope: TaskScope::default(),
            constraints: vec![],
            budgets: TaskBudgets::default(),
            media_versions: vec![],
            project_epoch: ProjectEpoch::new(1),
            before_revision: Revision::new(0),
            after_revision: Revision::new(0),
            skill_lock: SkillLockfile::default(),
            plans: vec![],
            previews: vec![],
            receipts: vec![],
            evidence_refs: vec![],
            cost_metrics: CostMetrics::default(),
        }
    }

    #[test]
    fn save_record_checked_writes_inside_roots_and_refuses_outside() {
        let dir = tempfile::tempdir().expect("tempdir");
        let other = tempfile::tempdir().expect("other dir");
        let record = record();
        let policy = ExecutionPolicy { write_roots: vec![dir.path().to_path_buf()], ..Default::default() };
        // Inside the root: saved, and the file is really there.
        let inside = dir.path().join("record.json");
        save_record_checked(&record, &inside, &policy).expect("a path in the root is saved");
        assert!(inside.is_file(), "the record was written");
        // Outside every root: refused, and nothing is written.
        let outside = other.path().join("record.json");
        let err = save_record_checked(&record, &outside, &policy).expect_err("a path outside every root is refused");
        assert!(matches!(err, ExecutionError::WriteOutsideRoots { .. }), "got {err:?}");
        assert!(!outside.exists(), "nothing was written outside the roots");
        // No roots at all refuse every file output.
        let err = save_record_checked(&record, &inside, &ExecutionPolicy::default()).expect_err("no roots refuse every file output");
        assert!(matches!(err, ExecutionError::WriteOutsideRoots { .. }), "got {err:?}");
    }

    /// A dangling symlink inside a write root pointing outside is refused: the write would create
    /// the link's target outside the roots, and no target file is created.
    #[cfg(unix)]
    #[test]
    fn a_dangling_symlink_inside_a_write_root_is_refused() {
        let base = tempfile::tempdir().expect("tempdir");
        let write = base.path().join("out");
        let outside = base.path().join("elsewhere");
        std::fs::create_dir_all(&write).expect("write root");
        std::fs::create_dir_all(&outside).expect("outside dir");
        let victim = outside.join("victim.json");
        std::os::unix::fs::symlink(&victim, write.join("record.json")).expect("dangling link");
        let path = write.join("record.json");
        let policy = ExecutionPolicy { write_roots: vec![write], ..Default::default() };
        let err = save_record_checked(&record(), &path, &policy).expect_err("the dangling link is refused");
        assert!(matches!(err, ExecutionError::WriteOutsideRoots { .. }), "got {err:?}");
        assert!(!victim.exists(), "no target file was created outside the roots");
    }
}
