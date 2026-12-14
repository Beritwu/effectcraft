//! D05-04 (H2) acceptance: a creative task compiles into reviewable typed `EditPlan`s gated on a
//! skill lock and fresh evidence, and executes through the typed SDK with **MCP and CLI absent** —
//! a real edit with a checkable structural diff, a receipt and changed rendered pixels; stale
//! targets and unauthorized writes refused with zero side effects; duplicate requests replayed
//! with zero double-edit; the task record persisted inside the authorized roots; and the controlled
//! with-skill vs without-skill comparison recording inputs, results, evidence and cost.

use std::path::Path;

use effectcraft_contracts::ids::{CompId, LayerId, PropertyUid, RequestId, Revision};
use effectcraft_contracts::ops::{ChannelMask, EditPlan, Operation, Target};
use effectcraft_contracts::receipt::EditStatus;
use effectcraft_contracts::refs::CapabilityId;
use effectcraft_contracts::time::CompFrameRange;
use effectcraft_engine::Session;
use effectcraft_harness::evidence::{EvidenceBundle, EvidenceCollector};
use effectcraft_harness::plan::{
    CreativeTask, ExecutionError, ExecutionPolicy, PlanOperation, PlanRequest, PlanSource, RunContext, SkillComparison, SkillRef, TaskBudgets, TaskRecord,
    TaskScope, compile_plans, execute_plans, run_task, save_record_checked,
};
use effectcraft_harness::resolve::{ResolveContext, SkillLockfile, resolve_and_lock};
use effectcraft_harness::{SkillKey, Status};
use effectcraft_host::fixtures::HaloFixture;
use effectcraft_project::ItemId;
use effectcraft_time::FrameRate;

use crate::common::{NS, SkillSpec, comp_of, halo_session, halo_target, runtime_table, write_skill};

/// The locked skill the D05-04 runs exercise: it declares the one output a plan may use and the
/// `apply` capability the runtime reports. Returns the tempdir (kept alive: the lock's pins point
/// into it) and the lockfile.
fn locked_scale_skill() -> (tempfile::TempDir, SkillLockfile) {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut spec = SkillSpec::new(NS, "scale-pulse", "1.0.0", "in-house:scale");
    spec.extra = serde_json::json!({
        "outputs": ["plan.multiply-scale-interval"],
        "required_capabilities": [{ "id": "apply" }],
        "sdk_version": ">=0.1",
    });
    write_skill(dir.path(), "skills/scale/SKILL.md", &spec);
    let index = effectcraft_harness::index::SkillIndex::rebuild_dir(dir.path()).expect("the index rebuilds");
    let table = runtime_table();
    let key = SkillKey { namespace: NS.to_string(), id: "scale-pulse".to_string(), source: "in-house:scale".to_string(), status: Status::Candidate };
    let lock = resolve_and_lock(
        &index,
        &[key],
        &ResolveContext { capabilities: &table, sdk_version: "0.26.0", host_extensions: &[], provided_inputs: &[], confirmed_preconditions: &[] },
    )
    .expect("the scale skill locks");
    (dir, lock)
}

fn scale_pulse_plan(target: &Target, request_id: &str, revision: u64, factor: f64) -> EditPlan {
    EditPlan {
        request_id: RequestId::new(request_id.to_string()),
        target: target.clone(),
        expected_revision: Revision::new(revision),
        operations: vec![Operation::Multiply {
            range: CompFrameRange::new(120, 180).expect("a valid range"),
            channels: ChannelMask::XY,
            factor,
            overwrite: false,
        }],
    }
}

fn d05_task(comp: CompId, halo_a: LayerId, write_root: &Path) -> CreativeTask {
    CreativeTask {
        task_id: "d05-04-halo-pulse".to_string(),
        goal: "Pulse the first halo's scale over [120,180) without touching anything else.".to_string(),
        target: "Halo A / transform / scale".to_string(),
        scope: TaskScope { allowed_comps: vec![comp], allowed_layers: vec![halo_a], read_roots: vec![], write_roots: vec![write_root.to_path_buf()] },
        constraints: vec!["never touch halo B".to_string()],
        budgets: TaskBudgets { max_operations: 16, max_plans: 4, max_round_trips: 4, max_elapsed_ms: 120_000 },
        media_versions: vec![],
    }
}

fn policy_of(task: &CreativeTask) -> ExecutionPolicy {
    ExecutionPolicy {
        allowed_comps: task.scope.allowed_comps.clone(),
        allowed_layers: task.scope.allowed_layers.clone(),
        write_roots: task.scope.write_roots.clone(),
    }
}

/// One committed acceptance run: the locked skill, a fresh fixture session, fresh evidence over
/// the target comp, the compiled plan, the pre-edit state — and the run itself. Shared by the two
/// acceptance tests below so each asserts one aspect of the same real edit.
struct CommittedRun {
    /// Keeps the skill tempdir alive: the lock's pins point into it.
    _dir: tempfile::TempDir,
    lock: SkillLockfile,
    session: Session,
    fx: HaloFixture,
    task: CreativeTask,
    plans: Vec<EditPlan>,
    record: TaskRecord,
    evidence_refs: Vec<String>,
    before_json: String,
    before_frame150: Vec<u8>,
    before_rev: u64,
}

fn commit_the_halo_edit() -> CommittedRun {
    let (_dir, lock) = locked_scale_skill();
    let (mut session, fx) = halo_session(false);
    let comp = comp_of(&fx);
    let records_dir = tempfile::tempdir().expect("record dir");
    let task = d05_task(comp, LayerId::new(fx.halo_a.0), records_dir.path());
    let policy = policy_of(&task);

    // Fresh evidence over the target comp.
    let stats = EvidenceCollector::frame_stats(&session, comp, 126, &[], "render:frame@126").expect("frame stats");
    let motion =
        EvidenceCollector::motion_trajectory(&session, comp, LayerId::new(fx.halo_a.0), fx.halo_a_scale, &[60, 126], "project:props.motion").expect("motion");
    let evidence_refs: Vec<String> = vec![stats.id.clone(), motion.id.clone()];
    let bundle = EvidenceBundle::new(vec![stats, motion]);

    // The requests compile under the skill lock: the locked skill declares the output.
    let requests = vec![PlanRequest {
        skill: SkillRef { namespace: NS.to_string(), id: "scale-pulse".to_string() },
        output: "plan.multiply-scale-interval".to_string(),
        request_id: "req-halo-pulse-1".to_string(),
        target: halo_target(&fx),
        operation: PlanOperation::Multiply { range: CompFrameRange::new(120, 180).expect("range"), channels: ChannelMask::XY, factor: 1.2, overwrite: false },
    }];
    let plans = compile_plans(&task, &bundle, &PlanSource::SkillBound(&lock), &requests, Revision::new(session.revision)).expect("compiles");
    assert_eq!(plans.len(), 1);

    // The pixels and the serialized project before the edit.
    let fps = FrameRate::FPS_30;
    let before_frame150 = session.render_rgba8(ItemId(fx.comp.0), fps.tick_of(150), 0).expect("render before").2;
    let before_json = session.project.to_file_json().expect("project json before");
    let before_rev = session.revision;
    session.drain_events();

    // The controlled run.
    let record = run_task(
        &mut session,
        &plans,
        &RunContext { task: &task, policy: &policy, bundle: &bundle, lock: Some(&lock), before_revision: Revision::new(before_rev), candidates_scanned: 7 },
    )
    .expect("the run commits");
    CommittedRun { _dir, lock, session, fx, task, plans, record, evidence_refs, before_json, before_frame150, before_rev }
}

/// The acceptance run, first aspect: one real SDK edit commits as one applied receipt and one
/// native transaction — one history step, one revision, one event, zero legacy dispatch.
#[test]
fn a_real_sdk_edit_commits_one_applied_receipt_with_one_transaction() {
    let mut run = commit_the_halo_edit();
    assert_eq!(run.record.receipts.len(), 1);
    let receipt = &run.record.receipts[0];
    assert_eq!(receipt.status, EditStatus::Applied);
    assert_eq!(receipt.request_id, RequestId::new("req-halo-pulse-1"));
    assert_eq!(receipt.before.get(), run.before_rev);
    assert_eq!(receipt.after.get(), run.before_rev + 1);
    assert_eq!(receipt.changes.len(), 1);
    assert_eq!(receipt.changes[0].target, halo_target(&run.fx));
    assert!(receipt.undo.as_ref().is_some_and(|u| u.label == "SDK Edit"));
    assert_eq!(run.record.before_revision.get(), run.before_rev);
    assert_eq!(run.record.after_revision.get(), run.before_rev + 1);
    assert_eq!(run.record.project_epoch, run.session.project_epoch);
    assert_eq!(run.record.plans, run.plans, "the record carries the reviewable plans");
    assert_eq!(run.record.previews.len(), 1);
    assert_eq!(run.record.previews[0].baseline.get(), run.before_rev, "the preview compared against the compiled baseline");

    assert_eq!(run.session.revision, run.before_rev + 1);
    assert_eq!(run.session.history.undo.len(), 1);
    assert_eq!(run.session.history.undo[0].0, "SDK Edit");
    assert_eq!(run.session.journal.len(), 0, "the SDK path never dispatches legacy commands");
    let events = run.session.drain_events();
    assert_eq!(events.len(), 1, "one ProjectChanged event");
    assert!(matches!(events[0], effectcraft_engine::Event::ProjectChanged { .. }));
    assert_eq!(run.session.sdk_receipts.len(), 1);
}

/// The acceptance run, second aspect: MCP and CLI are absent — the runtime's own capability table
/// reports both adapters unavailable — yet the typed SDK edit committed (the run in the fixture).
#[test]
fn the_runtime_reports_mcp_and_cli_unavailable_while_the_sdk_edit_commits() {
    let mut run = commit_the_halo_edit();
    assert_eq!(run.record.receipts[0].status, EditStatus::Applied, "the edit committed without any adapter");
    let table = run.session.sdk().capabilities();
    assert!(!table.is_available(CapabilityId::McpAdapter), "no MCP server is linked");
    assert!(!table.is_available(CapabilityId::CliAdapter), "no CLI is linked");
    assert!(table.is_available(CapabilityId::Apply), "the apply capability is available");
    assert!(table.is_available(CapabilityId::Preview), "the preview capability is available");
}

/// The acceptance run, third aspect: the task record carries the evidence refs, the measured
/// costs, the skill lock and the task's fixed fields.
#[test]
fn the_record_carries_the_plans_evidence_costs_and_lock() {
    let run = commit_the_halo_edit();
    assert_eq!(run.record.evidence_refs, run.evidence_refs);
    assert_eq!(run.record.cost_metrics.op_count, 1);
    assert_eq!(run.record.cost_metrics.round_trips, 1);
    assert!(run.record.cost_metrics.loaded_bytes > 0, "the skill bodies and assets were loaded");
    assert_eq!(run.record.cost_metrics.candidates_scanned, 7);
    assert_eq!(run.record.skill_lock, run.lock);
    assert_eq!(run.record.task_id, run.task.task_id);
    assert_eq!(run.record.goal, run.task.goal);
    assert_eq!(run.record.scope, run.task.scope);
    assert_eq!(run.record.constraints, run.task.constraints);
    assert_eq!(run.record.budgets, run.task.budgets);
}

/// The acceptance run, second half: the checkable structural diff, the changed rendered pixels
/// inside the multiplier's range, the untouched pixels and curve outside it.
#[test]
fn the_edit_leaves_a_checkable_structural_diff_changed_pixels_and_an_untouched_curve() {
    let run = commit_the_halo_edit();
    let fps = FrameRate::FPS_30;

    // The serialized project changed, and the structural diff names the change.
    let after_json = run.session.project.to_file_json().expect("project json after");
    assert_ne!(run.before_json, after_json);
    let diff = effectcraft_engine::remote::diff(
        &serde_json::from_str::<serde_json::Value>(&run.before_json).expect("value before"),
        &serde_json::from_str::<serde_json::Value>(&after_json).expect("value after"),
    );
    assert!(!diff.is_empty(), "the structural diff names the change");

    // The modifier is in the project at the exact tick range; the curve's keys are untouched.
    let doc = run.session.project.comp(ItemId(run.fx.comp.0)).expect("the comp");
    let layer = doc.layer(effectcraft_project::LayerId(run.fx.halo_a.0)).expect("halo A");
    let prop = layer.props.find(run.fx.halo_a_scale).expect("the scale property");
    assert_eq!(prop.modifiers.len(), 1, "one interval modifier, applied once");
    let modifier = &prop.modifiers[0];
    assert_eq!(modifier.start, fps.tick_of(120));
    assert_eq!(modifier.end, fps.tick_of(180));
    assert!((modifier.factor - 1.2).abs() < 1e-12);
    assert_eq!(modifier.channels, ChannelMask::XY.0);
    assert_eq!(prop.keys.len(), effectcraft_host::fixtures::HALO_A_SCALE_KEYS.len(), "the interval modifier never expands into keys");

    // Rendered pixels differ inside the range (frame 150 is within [120,180)).
    let after_frame150 = run.session.render_rgba8(ItemId(run.fx.comp.0), fps.tick_of(150), 0).expect("render after").2;
    assert_ne!(run.before_frame150, after_frame150, "frame 150 changed");

    // Outside the range the pixels are untouched: frame 60 predates [120,180), so the edited
    // session must render exactly what a pristine fixture session renders.
    let (pristine, pristine_fx) = halo_session(false);
    assert_eq!(pristine_fx.halo_a, run.fx.halo_a, "the two fixture sessions carry the same structure");
    let pristine_frame60 = pristine.render_rgba8(ItemId(pristine_fx.comp.0), fps.tick_of(60), 0).expect("render pristine").2;
    let edited_frame60 = run.session.render_rgba8(ItemId(run.fx.comp.0), fps.tick_of(60), 0).expect("render outside after").2;
    assert_eq!(edited_frame60, pristine_frame60, "frame 60 outside the range is unchanged");
}

/// A stale target (the plan's baseline is not the session revision) is refused before any session
/// call — zero side effects.
#[test]
fn a_stale_target_is_refused_with_zero_side_effects() {
    let (_dir, _lock) = locked_scale_skill();
    let (mut session, fx) = halo_session(false);
    let comp = comp_of(&fx);
    let records_dir = tempfile::tempdir().expect("record dir");
    let task = d05_task(comp, LayerId::new(fx.halo_a.0), records_dir.path());
    let policy = policy_of(&task);
    let bundle = EvidenceBundle::new(vec![EvidenceCollector::frame_stats(&session, comp, 0, &[], "render:frame@0").expect("stats")]);
    let plans = vec![scale_pulse_plan(&halo_target(&fx), "req-stale-1", session.revision, 1.2)];

    // Something else moves the session on: the plan's baseline goes stale.
    let frame = FrameRate::FPS_30.frame_duration();
    session
        .edit("unrelated-change", None, |p, _| {
            if let Some(layer) = p.comp_mut(ItemId(fx.comp.0)).and_then(|comp| comp.layers.find_mut(|l| l.id == fx.halo_b)) {
                layer.in_point += frame;
            }
            Ok(())
        })
        .expect("the unrelated edit applies");
    let moved_rev = session.revision;
    let (rev, undo, receipts, prepared) = (session.revision, session.history.undo.len(), session.sdk_receipts.len(), session.sdk_plans.len());

    let err = execute_plans(&mut session, &task, &policy, &bundle, &plans).expect_err("the stale target is refused");
    match err {
        ExecutionError::StaleBaseline { expected, current } => {
            assert_eq!(expected, moved_rev - 1, "the plan's compiled baseline");
            assert_eq!(current, moved_rev);
        }
        other => panic!("a stale target must refuse, got {other:?}"),
    }
    // Zero side effects: the refusal touched nothing.
    assert_eq!(session.revision, rev);
    assert_eq!(session.history.undo.len(), undo);
    assert_eq!(session.sdk_receipts.len(), receipts);
    assert_eq!(session.sdk_plans.len(), prepared, "no preview was stored");
    assert!(session.journal.is_empty());
}

/// An unauthorized write (the plan's target is outside the execution policy) is refused before
/// any session call — zero side effects.
#[test]
fn an_unauthorized_write_is_refused_with_zero_side_effects() {
    let (_dir, _lock) = locked_scale_skill();
    let (mut session, fx) = halo_session(false);
    let comp = comp_of(&fx);
    let records_dir = tempfile::tempdir().expect("record dir");
    let mut task = d05_task(comp, LayerId::new(fx.halo_a.0), records_dir.path());
    // The policy authorizes halo B only; the plan targets halo A.
    task.scope.allowed_layers = vec![LayerId::new(fx.halo_b.0)];
    let policy = policy_of(&task);
    let bundle = EvidenceBundle::new(vec![EvidenceCollector::frame_stats(&session, comp, 0, &[], "render:frame@0").expect("stats")]);
    let plans = vec![scale_pulse_plan(&halo_target(&fx), "req-unauth-1", session.revision, 1.2)];
    let (rev, undo, receipts, journal) = (session.revision, session.history.undo.len(), session.sdk_receipts.len(), session.journal.len());

    let err = execute_plans(&mut session, &task, &policy, &bundle, &plans).expect_err("the unauthorized write is refused");
    match err {
        ExecutionError::UnauthorizedTarget { comp: c, layer } => {
            assert_eq!(c, comp.get());
            assert_eq!(layer, fx.halo_a.0, "the refusal names the unauthorized layer");
        }
        other => panic!("an unauthorized write must refuse, got {other:?}"),
    }
    assert_eq!(session.revision, rev);
    assert_eq!(session.history.undo.len(), undo);
    assert_eq!(session.sdk_receipts.len(), receipts);
    assert_eq!(session.journal.len(), journal);
}

/// A duplicate request (same id, same intent) is answered with the original receipt and publishes
/// nothing twice; a different intent under a committed id is refused.
#[test]
fn a_duplicate_request_is_replayed_with_zero_double_edit() {
    let (_dir, _lock) = locked_scale_skill();
    let (mut session, fx) = halo_session(false);
    let comp = comp_of(&fx);
    let records_dir = tempfile::tempdir().expect("record dir");
    let task = d05_task(comp, LayerId::new(fx.halo_a.0), records_dir.path());
    let policy = policy_of(&task);
    let bundle = EvidenceBundle::new(vec![EvidenceCollector::frame_stats(&session, comp, 0, &[], "render:frame@0").expect("stats")]);
    let plans = vec![scale_pulse_plan(&halo_target(&fx), "req-dup-1", session.revision, 1.2)];

    let first = execute_plans(&mut session, &task, &policy, &bundle, &plans).expect("the first run commits");
    assert_eq!(first.receipts[0].status, EditStatus::Applied);
    let (rev, undo, receipts) = (session.revision, session.history.undo.len(), session.sdk_receipts.len());

    // The retry: same request id, same intent, now-stale baseline — the replay answers.
    let retry = execute_plans(&mut session, &task, &policy, &bundle, &plans).expect("the retry replays");
    assert_eq!(retry.receipts[0], first.receipts[0], "the replayed receipt is the original one");
    assert_eq!(retry.replays, 1);
    assert_eq!(retry.round_trips, 0, "a replay costs no round trip");
    assert_eq!(session.revision, rev, "no second edit");
    assert_eq!(session.history.undo.len(), undo, "no second history step");
    assert_eq!(session.sdk_receipts.len(), receipts, "no second receipt");
    // The modifier was applied exactly once (never stacked).
    let doc = session.project.comp(ItemId(fx.comp.0)).expect("comp");
    let layer = doc.layer(effectcraft_project::LayerId(fx.halo_a.0)).expect("halo A");
    let prop = layer.props.find(fx.halo_a_scale).expect("scale");
    assert_eq!(prop.modifiers.len(), 1, "one modifier, not two");
    assert!((prop.modifiers[0].factor - 1.2).abs() < 1e-12);

    // A different intent under the same request id is refused, with zero side effects.
    let conflict = vec![scale_pulse_plan(&halo_target(&fx), "req-dup-1", session.revision, 1.5)];
    let err = execute_plans(&mut session, &task, &policy, &bundle, &conflict).expect_err("the conflict is refused");
    assert!(matches!(err, ExecutionError::RequestConflict { .. }), "got {err:?}");
    assert_eq!(session.revision, rev);
    assert_eq!(session.history.undo.len(), undo);
}

/// The task record persists as JSON inside the authorized write roots and round-trips; a save
/// outside the roots is refused and writes nothing.
#[test]
fn the_task_record_persists_and_writes_stay_inside_the_authorized_roots() {
    let (_dir, lock) = locked_scale_skill();
    let (mut session, fx) = halo_session(false);
    let comp = comp_of(&fx);
    let records_dir = tempfile::tempdir().expect("record dir");
    let task = d05_task(comp, LayerId::new(fx.halo_a.0), records_dir.path());
    let policy = policy_of(&task);
    let bundle = EvidenceBundle::new(vec![EvidenceCollector::frame_stats(&session, comp, 0, &[], "render:frame@0").expect("stats")]);
    let plans = vec![scale_pulse_plan(&halo_target(&fx), "req-record-1", session.revision, 1.2)];
    let before = Revision::new(session.revision);
    let record = run_task(
        &mut session,
        &plans,
        &RunContext { task: &task, policy: &policy, bundle: &bundle, lock: Some(&lock), before_revision: before, candidates_scanned: 3 },
    )
    .expect("the run commits");

    // Inside the roots: saved and read back unchanged (the restart path).
    let path = records_dir.path().join("record.json");
    save_record_checked(&record, &path, &policy).expect("saves inside the root");
    let loaded = TaskRecord::load_json(&path).expect("loads back");
    assert_eq!(loaded, record, "the record round-trips through JSON");

    // Outside the roots: refused, and nothing is written.
    let other = tempfile::tempdir().expect("other dir");
    let outside = other.path().join("record.json");
    let err = save_record_checked(&record, &outside, &policy).expect_err("outside the roots");
    assert!(matches!(err, ExecutionError::WriteOutsideRoots { .. }), "got {err:?}");
    assert!(!outside.exists(), "nothing was written outside the roots");
}

/// The controlled comparison: the same task, evidence and requests run **with** the locked skill
/// and **without** it (the baseline). Both commit the same typed edit; the records differ in their
/// inputs (the lock) and their cost (the loaded bytes), and share the evidence.
#[test]
fn the_with_skill_and_without_skill_runs_compare_inputs_results_evidence_and_cost() {
    let (_dir, lock) = locked_scale_skill();
    let records_dir = tempfile::tempdir().expect("record dir");

    // Run A: skill-bound, on its own session over the same fixture.
    let (mut session_a, fx_a) = halo_session(false);
    let comp_a = comp_of(&fx_a);
    let task = d05_task(comp_a, LayerId::new(fx_a.halo_a.0), records_dir.path());
    let policy = policy_of(&task);
    let bundle_a = EvidenceBundle::new(vec![EvidenceCollector::frame_stats(&session_a, comp_a, 126, &[], "render:frame@126").expect("stats")]);
    let requests = vec![PlanRequest {
        skill: SkillRef { namespace: NS.to_string(), id: "scale-pulse".to_string() },
        output: "plan.multiply-scale-interval".to_string(),
        request_id: "req-compare-1".to_string(),
        target: halo_target(&fx_a),
        operation: PlanOperation::Multiply { range: CompFrameRange::new(120, 180).expect("range"), channels: ChannelMask::XY, factor: 1.2, overwrite: false },
    }];
    let plans_a = compile_plans(&task, &bundle_a, &PlanSource::SkillBound(&lock), &requests, Revision::new(session_a.revision)).expect("skill-bound compiles");
    let before_a = Revision::new(session_a.revision);
    let record_a = run_task(
        &mut session_a,
        &plans_a,
        &RunContext { task: &task, policy: &policy, bundle: &bundle_a, lock: Some(&lock), before_revision: before_a, candidates_scanned: 5 },
    )
    .expect("the skill run commits");

    // Run B: the no-skill baseline, on a fresh session over the same starting project.
    let (mut session_b, fx_b) = halo_session(false);
    let comp_b = comp_of(&fx_b);
    let bundle_b = EvidenceBundle::new(vec![EvidenceCollector::frame_stats(&session_b, comp_b, 126, &[], "render:frame@126").expect("stats")]);
    let plans_b = compile_plans(&task, &bundle_b, &PlanSource::Baseline, &requests, Revision::new(session_b.revision)).expect("the baseline compiles");
    let before_b = Revision::new(session_b.revision);
    let record_b = run_task(
        &mut session_b,
        &plans_b,
        &RunContext { task: &task, policy: &policy, bundle: &bundle_b, lock: None, before_revision: before_b, candidates_scanned: 0 },
    )
    .expect("the baseline run commits");

    let comparison = SkillComparison { task_id: task.task_id.clone(), with_skill: record_a, without_skill: record_b, evidence: bundle_a.clone() };

    // Results: the same typed edit committed on both (one applied transaction each).
    assert_eq!(comparison.with_skill.receipts[0].status, EditStatus::Applied);
    assert_eq!(comparison.without_skill.receipts[0].status, EditStatus::Applied);
    assert_eq!(
        comparison.with_skill.after_revision.get() - comparison.with_skill.before_revision.get(),
        comparison.without_skill.after_revision.get() - comparison.without_skill.before_revision.get(),
        "both runs published exactly one revision"
    );
    // Inputs: only the skill run pinned a lock; the plans are the same typed operations.
    assert!(!comparison.with_skill.skill_lock.locked.is_empty());
    assert!(comparison.without_skill.skill_lock.locked.is_empty(), "the baseline records no skill");
    assert_eq!(comparison.with_skill.plans, comparison.without_skill.plans, "the same typed plans");
    // Cost: the skill run's bytes include the lockfile's loaded bodies; ops and evidence match.
    assert!(
        comparison.with_skill.cost_metrics.loaded_bytes > comparison.without_skill.cost_metrics.loaded_bytes,
        "the skill run loaded the locked bodies on top of the shared bundle"
    );
    assert_eq!(comparison.with_skill.cost_metrics.op_count, comparison.without_skill.cost_metrics.op_count);
    assert_eq!(comparison.with_skill.cost_metrics.candidates_scanned, 5);
    assert_eq!(comparison.without_skill.cost_metrics.candidates_scanned, 0);
    // Evidence: the shared bundle's refs are recorded in both.
    assert_eq!(comparison.with_skill.evidence_refs, comparison.without_skill.evidence_refs);
    assert!(!comparison.evidence.items.is_empty());
    // The comparison serializes as the evaluation record.
    let json = comparison.to_json().expect("the comparison serialises");
    let value: serde_json::Value = serde_json::from_str(&json).expect("parses");
    assert!(value["with_skill"]["receipts"].is_array());
    assert!(value["without_skill"]["skill_lock"]["locked"].as_array().is_some_and(|a| a.is_empty()));
}

/// The compile gates: an unlocked skill, an undeclared output, a target outside the task scope,
/// missing evidence and an over-budget request list all refuse before any execution.
#[test]
fn compile_gates_refuse_unlocked_skills_undeclared_outputs_and_unscoped_targets() {
    let (_dir, lock) = locked_scale_skill();
    let (session, fx) = halo_session(false);
    let comp = comp_of(&fx);
    let records_dir = tempfile::tempdir().expect("record dir");
    let task = d05_task(comp, LayerId::new(fx.halo_a.0), records_dir.path());
    let bundle = EvidenceBundle::new(vec![EvidenceCollector::frame_stats(&session, comp, 0, &[], "render:frame@0").expect("stats")]);
    let request = |id: &str, skill: &str, output: &str, target: Target| PlanRequest {
        skill: SkillRef { namespace: NS.to_string(), id: skill.to_string() },
        output: output.to_string(),
        request_id: id.to_string(),
        target,
        operation: PlanOperation::Multiply { range: CompFrameRange::new(120, 180).expect("range"), channels: ChannelMask::XY, factor: 1.2, overwrite: false },
    };

    // An unlocked skill is refused.
    let err = compile_plans(
        &task,
        &bundle,
        &PlanSource::SkillBound(&lock),
        &[request("r1", "not-locked", "plan.multiply-scale-interval", halo_target(&fx))],
        Revision::new(session.revision),
    )
    .expect_err("unlocked");
    assert!(matches!(err, effectcraft_harness::plan::PlanError::UnlockedSkill { .. }), "got {err:?}");

    // An output the locked skill does not declare is refused.
    let err = compile_plans(
        &task,
        &bundle,
        &PlanSource::SkillBound(&lock),
        &[request("r2", "scale-pulse", "plan.some-other-output", halo_target(&fx))],
        Revision::new(session.revision),
    )
    .expect_err("undeclared output");
    assert!(matches!(err, effectcraft_harness::plan::PlanError::UndeclaredOutput { .. }), "got {err:?}");

    // A target outside the task scope is refused.
    let other_layer = Target::new(comp, LayerId::new(fx.halo_b.0), PropertyUid::new(fx.halo_b_scale));
    let err = compile_plans(
        &task,
        &bundle,
        &PlanSource::SkillBound(&lock),
        &[request("r3", "scale-pulse", "plan.multiply-scale-interval", other_layer)],
        Revision::new(session.revision),
    )
    .expect_err("out of scope");
    assert!(matches!(err, effectcraft_harness::plan::PlanError::TargetOutOfScope { .. }), "got {err:?}");

    // No evidence for the target comp is refused.
    let empty_bundle = EvidenceBundle::default();
    let err = compile_plans(
        &task,
        &empty_bundle,
        &PlanSource::SkillBound(&lock),
        &[request("r4", "scale-pulse", "plan.multiply-scale-interval", halo_target(&fx))],
        Revision::new(session.revision),
    )
    .expect_err("no evidence");
    assert!(matches!(err, effectcraft_harness::plan::PlanError::NoEvidenceForComp { .. }), "got {err:?}");

    // More plans than the budget allows is refused.
    let mut tight = d05_task(comp, LayerId::new(fx.halo_a.0), records_dir.path());
    tight.budgets.max_plans = 1;
    let requests: Vec<PlanRequest> = ["a", "b"].into_iter().map(|id| request(id, "scale-pulse", "plan.multiply-scale-interval", halo_target(&fx))).collect();
    let err = compile_plans(&tight, &bundle, &PlanSource::SkillBound(&lock), &requests, Revision::new(session.revision)).expect_err("budget");
    assert!(matches!(err, effectcraft_harness::plan::PlanError::Budget { .. }), "got {err:?}");

    // The baseline source compiles without any skill binding.
    let plans =
        compile_plans(&task, &bundle, &PlanSource::Baseline, &[request("r5", "scale-pulse", "anything", halo_target(&fx))], Revision::new(session.revision))
            .expect("the baseline compiles without the skill gate");
    assert_eq!(plans.len(), 1);
}

/// Stale evidence (the task's media version no longer matches the bundle's fingerprint) is
/// refused before any session call — zero side effects.
#[test]
fn stale_evidence_is_refused_before_any_session_call() {
    let (_dir, _lock) = locked_scale_skill();
    let (mut session, fx) = halo_session(false);
    let comp = comp_of(&fx);
    let records_dir = tempfile::tempdir().expect("record dir");
    let mut task = d05_task(comp, LayerId::new(fx.halo_a.0), records_dir.path());
    task.media_versions = vec![effectcraft_harness::plan::MediaVersion { media_ref: "media:halo".to_string(), fingerprint: "sha256:different".to_string() }];
    let policy = policy_of(&task);
    // The bundle's audio item was sampled at the old fingerprint.
    let wav = effectcraft_host::fixtures::a01_wav_bytes();
    let pcm = effectcraft_host::fixtures::a01_pcm_samples();
    let audio = effectcraft_harness::evidence::AudioSamples {
        media_ref: "media:halo",
        fingerprint: &effectcraft_harness::digest::content_digest(&wav),
        channels: 2,
        sample_rate: 48_000,
        samples: &pcm,
    };
    let audio_item = EvidenceCollector::audio_facts(&session, comp, audio, "fixtures").expect("measured");
    let stats_item = EvidenceCollector::frame_stats(&session, comp, 0, &[], "render:frame@0").expect("stats");
    let bundle = EvidenceBundle::new(vec![stats_item, audio_item]);
    let plans = vec![scale_pulse_plan(&halo_target(&fx), "req-stale-ev", session.revision, 1.2)];
    let (rev, undo, receipts) = (session.revision, session.history.undo.len(), session.sdk_receipts.len());

    let err = execute_plans(&mut session, &task, &policy, &bundle, &plans).expect_err("stale evidence");
    assert!(matches!(err, ExecutionError::StaleEvidence { .. }), "got {err:?}");
    assert_eq!(session.revision, rev);
    assert_eq!(session.history.undo.len(), undo);
    assert_eq!(session.sdk_receipts.len(), receipts);
    assert!(session.journal.is_empty());
}
