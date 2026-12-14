//! D05-05 (H3) acceptance: real review of real deliverables. The six deterministic checks read
//! real rendered pixels, the real A01 PCM and the real structural `.ecproj` diff — duration &
//! timebase, audio/video sync & marker alignment, framing bounds, target position/scale accuracy
//! at control frames (the D00-01 dual-halo fixture at frames 126/150 **and** an animated kinetic
//! text scene verifying frame-to-frame motion, centroid and luma), authorized-scope compliance
//! and export completeness (real files, decoded count & dimensions). Subjective notes stay
//! strictly separate. The bounded rework loop repairs a seeded scale defect through the same SDK
//! within budget, stops explicitly on exhaustion or ambiguity with everything preserved, and
//! refreshes its baseline around a human out-of-band edit without overwriting it. Restart
//! recovery resumes from the persisted record alone across a skill upgrade: the live session's
//! identity and generation are checked, the pinned v1.0.0 content resolves from Git history (not
//! the upgraded v2.0.0), the committed requests are never re-executed, and the human sign-off
//! settles the record. The B6 host matrix marks only the combinations actually exercised.

use std::path::Path;
use std::sync::Arc;

use effectcraft_contracts::ids::{CompId, LayerId, Revision};
use effectcraft_contracts::ops::{ChannelMask, EditPlan, Operation, Target};
use effectcraft_contracts::receipt::EditStatus;
use effectcraft_contracts::samples::AUDIO_BASELINE;
use effectcraft_contracts::time::CompFrameRange;
use effectcraft_engine::Session;
use effectcraft_engine::confine::Confinement;
use effectcraft_harness::digest::content_digest;
use effectcraft_harness::index::SkillIndex;
use effectcraft_harness::plan::{
    CreativeTask, ExecutionPolicy, MediaVersion, PlanOperation, PlanRequest, PlanSource, RunContext, SkillRef, TaskBudgets, TaskRecord, TaskScope,
    compile_plans, execute_plans, run_task,
};
use effectcraft_harness::resolve::{ResolveContext, SkillLockfile, resolve_and_lock};
use effectcraft_harness::review::{
    AudioInput, AudioSyncExpectation, BoundingBox, CellStatus, CheckId, CheckStatus, ColorKey, ExportExpectation, HostReviewMatrix, HumanSignoff, IssueOrigin,
    MarkerExpectation, RepairRequest, ResumeOptions, ReviewCapability, ReviewHost, ReviewIssue, ReviewOutcome, ReviewRun, ReviewSessionRecord, ReviewSpec,
    ReworkBudget, ReworkContext, SubjectiveNote, SubjectiveTopic, TargetAnchor, TargetExpectation, TimingExpectation, check_export_completeness, resume_review,
    run_review, run_rework_loop, sample_evidence, verify_export_dir, write_frame_pngs,
};
use effectcraft_harness::{SkillKey, Status};
use effectcraft_host::fixtures::{self, HaloFixture};
use effectcraft_keyframe::{Justify, Keyframe, TextDoc, Value as KeyValue, set_key};
use effectcraft_project::{Comp, ItemId, ItemKind, LayerSource, Project};
use effectcraft_time::FrameRate;

use crate::common::{NS, SkillSpec, comp_of, halo_session, halo_target, runtime_table, write_skill};

// ---------------------------------------------------------------------------
// Fixtures and helpers
// ---------------------------------------------------------------------------

/// The locked rework skill (v1.0.0 from a temp FS source): it declares the one output a plan may
/// use and the `apply` capability the runtime reports. The tempdir is kept alive by the return
/// value: the lock's pins point into it.
fn locked_rework_skill() -> (tempfile::TempDir, SkillLockfile) {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut spec = SkillSpec::new(NS, "rework-pulse", "1.0.0", "in-house:rework");
    spec.extra = serde_json::json!({
        "outputs": ["plan.multiply-scale-interval"],
        "required_capabilities": [{ "id": "apply" }],
        "sdk_version": ">=0.1",
    });
    write_skill(dir.path(), "skills/rework/SKILL.md", &spec);
    let index = SkillIndex::rebuild_dir(dir.path()).expect("the index rebuilds");
    let table = runtime_table();
    let key = SkillKey { namespace: NS.to_string(), id: "rework-pulse".to_string(), source: "in-house:rework".to_string(), status: Status::Candidate };
    let lock = resolve_and_lock(
        &index,
        &[key],
        &ResolveContext { capabilities: &table, sdk_version: "0.26.0", host_extensions: &[], provided_inputs: &[], confirmed_preconditions: &[] },
    )
    .expect("the rework skill locks");
    (dir, lock)
}

/// The A01 audio input: the fixture's real PCM with its real content fingerprint.
fn halo_audio_input() -> AudioInput {
    let wav = fixtures::a01_wav_bytes();
    AudioInput {
        media_ref: fixtures::A01_WAV_NAME.to_string(),
        fingerprint: content_digest(&wav),
        channels: 2,
        sample_rate: 48_000,
        samples: fixtures::a01_pcm_samples(),
    }
}

/// The halo review spec: the A01 timing promise, the three contract markers, and halo A as the
/// target — the warm-gold solid at its rendered sRGB colour, 480 px unscaled, judged at the
/// documented control frames 126 and 150 inside the task's 80–110 % scale band.
fn halo_review_spec(fx: &HaloFixture) -> ReviewSpec {
    ReviewSpec {
        comp: comp_of(fx),
        timing: TimingExpectation { frames: AUDIO_BASELINE.frames, frame_rate: FrameRate::new(AUDIO_BASELINE.fps_num, AUDIO_BASELINE.fps_den) },
        audio: Some(AudioSyncExpectation {
            media_ref: fixtures::A01_WAV_NAME.to_string(),
            fingerprint: content_digest(&fixtures::a01_wav_bytes()),
            channels: 2,
            sample_rate: 48_000,
            markers: AUDIO_BASELINE.markers.iter().map(|(frame, channel, _, _)| MarkerExpectation { frame: *frame, channel: *channel }).collect(),
            marker_threshold: 8000,
            sync_tolerance_frames: 1,
        }),
        target: TargetExpectation {
            layer: LayerId::new(fx.halo_a.0),
            position_uid: fx.halo_a_position,
            scale_uid: Some(fx.halo_a_scale),
            anchor: TargetAnchor::CenteredSolid { base_width: fixtures::HALO_SIZE.0, base_height: fixtures::HALO_SIZE.1 },
            color: ColorKey::new([255, 194, 77], 40),
            frames: vec![126, 150],
            bounds: None,
            allowed_scale_percent: Some((80.0, 110.0)),
            luma_band: None,
            coverage_growth: None,
            position_tolerance_px: 3.0,
            scale_tolerance_px: 4.0,
            motion_tolerance_px: 4.0,
            ambiguity_factor: 3.0,
        },
    }
}

/// The animated kinetic-text scene's real ids.
struct KineticFixture {
    comp_item: ItemId,
    layer: effectcraft_project::LayerId,
    position_uid: u64,
}

/// The animated kinetic-text scene (the `kinetic.rs` verification method, harness-local): a
/// "MOVE" title crossing a 320×180 comp at 30 fps over 60 frames — position keys (0, 100) →
/// (59, 220) and an opacity ramp 10 % → 100 % over the first 15 frames, so the coverage-growth
/// and luma judgments have a real fade to measure.
fn kinetic_session() -> (Session, KineticFixture) {
    let mut project = Project::default();
    let comp = Comp::new(320, 180, FrameRate::FPS_30, FrameRate::FPS_30.tick_of(60));
    let comp_item = project.add_item("Kinetic", effectcraft_engine::color::Label::None, None, ItemKind::Comp(Arc::new(comp.clone())));
    let mut layer = effectcraft_project::build::layer(&mut project, &comp, "MOVE", LayerSource::Text, (320, 180), None);
    if let Some(pr) = layer.props.prop_mut("text/sourceText") {
        pr.value = KeyValue::Text(Box::new(TextDoc {
            text: "MOVE".into(),
            justify: Justify::Center,
            size: 48.0,
            fill: [1.0, 1.0, 1.0, 1.0],
            apply_fill: true,
            ..Default::default()
        }));
    }
    if let Some(pr) = layer.props.prop_mut("transform/position") {
        set_key(&mut pr.keys, Keyframe::new(FrameRate::FPS_30.tick_of(0), KeyValue::Vec3([100.0, 90.0, 0.0])));
        set_key(&mut pr.keys, Keyframe::new(FrameRate::FPS_30.tick_of(59), KeyValue::Vec3([220.0, 90.0, 0.0])));
    }
    if let Some(pr) = layer.props.prop_mut("transform/opacity") {
        set_key(&mut pr.keys, Keyframe::new(FrameRate::FPS_30.tick_of(0), KeyValue::Scalar(10.0)));
        set_key(&mut pr.keys, Keyframe::new(FrameRate::FPS_30.tick_of(15), KeyValue::Scalar(100.0)));
    }
    let position_uid = layer.props.prop("transform/position").map(|p| p.uid).expect("the position property");
    let layer_id = layer.id;
    project.comp_mut(comp_item).expect("the comp item").layers.push(layer);
    let mut session = Session::default();
    session.replace_project(project, None);
    (session, KineticFixture { comp_item, layer: layer_id, position_uid })
}

/// The kinetic review spec: white glyphs on a transparent comp, the measured baseline-anchor
/// centroid offset, the promised luma band and the fade-in coverage growth.
fn kinetic_review_spec(kf: &KineticFixture, centroid_offset: [f64; 2]) -> ReviewSpec {
    ReviewSpec {
        comp: CompId::new(kf.comp_item.0),
        timing: TimingExpectation { frames: 60, frame_rate: FrameRate::FPS_30 },
        audio: None,
        target: TargetExpectation {
            layer: LayerId::new(kf.layer.0),
            position_uid: kf.position_uid,
            scale_uid: None,
            anchor: TargetAnchor::Text { centroid_offset },
            color: ColorKey::new([255, 255, 255], 75),
            frames: vec![25, 40, 59],
            bounds: None,
            allowed_scale_percent: None,
            luma_band: Some((0.8, 1.0)),
            coverage_growth: Some((5, 25)),
            position_tolerance_px: 2.5,
            scale_tolerance_px: 4.0,
            motion_tolerance_px: 3.5,
            ambiguity_factor: 3.0,
        },
    }
}

/// The halo task: halo A's scale over [120,180) is the only authorized edit surface.
fn halo_task(comp: CompId, halo_a: LayerId, write_root: &Path) -> CreativeTask {
    CreativeTask {
        task_id: "d05-05-halo-rework".to_string(),
        goal: "Pulse the first halo's scale over [120,180) within the 80–110 % band, touching nothing else.".to_string(),
        target: "Halo A / transform / scale".to_string(),
        scope: TaskScope { allowed_comps: vec![comp], allowed_layers: vec![halo_a], read_roots: vec![], write_roots: vec![write_root.to_path_buf()] },
        constraints: vec!["never touch halo B".to_string(), "the scale stays inside [80,110] percent".to_string()],
        budgets: TaskBudgets { max_operations: 16, max_plans: 4, max_round_trips: 8, max_elapsed_ms: 120_000 },
        // The A01 marker media the reviews bind their audio evidence to: the execution gate
        // checks every bundled media fingerprint against these.
        media_versions: vec![MediaVersion { media_ref: fixtures::A01_WAV_NAME.to_string(), fingerprint: content_digest(&fixtures::a01_wav_bytes()) }],
    }
}

fn policy_of(task: &CreativeTask) -> ExecutionPolicy {
    ExecutionPolicy {
        allowed_comps: task.scope.allowed_comps.clone(),
        allowed_layers: task.scope.allowed_layers.clone(),
        write_roots: task.scope.write_roots.clone(),
    }
}

fn pulse_plan(target: &Target, request_id: &str, revision: u64, factor: f64) -> EditPlan {
    EditPlan {
        request_id: effectcraft_contracts::ids::RequestId::new(request_id.to_string()),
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

fn repair(issue_id: &str, request_id: &str, factor: f64, target: &Target) -> RepairRequest {
    RepairRequest {
        issue_id: issue_id.to_string(),
        skill: SkillRef { namespace: NS.to_string(), id: "rework-pulse".to_string() },
        output: "plan.multiply-scale-interval".to_string(),
        request_id: request_id.to_string(),
        target: target.clone(),
        // overwrite: the engine refuses a second *different* multiplier on the exact same range
        // without it; the repair replaces the out-of-band modifier (factor 1.0 restores the
        // promised curve exactly).
        operation: PlanOperation::Multiply { range: CompFrameRange::new(120, 180).expect("range"), channels: ChannelMask::XY, factor, overwrite: true },
    }
}

/// The session state a read-only pass must leave untouched.
fn session_state(session: &Session) -> (u64, usize, usize, usize, usize) {
    (session.revision, session.history.undo.len(), session.history.redo.len(), session.journal.len(), session.sdk_receipts.len())
}

/// The four-frame export set every halo review in this file verifies.
fn export_halo_frames(session: &Session, comp: CompId, out_dir: &Path, policy: &ExecutionPolicy) -> ExportExpectation {
    write_frame_pngs(session, comp, &[0, 126, 150, 239], out_dir, policy).expect("the four frames export");
    ExportExpectation { frames: 4, width: 1920, height: 1080 }
}

/// The open blocking automated issue ids of a report — the loop's repair targets.
fn open_automated_issue_ids(report: &effectcraft_harness::review::ReviewReport) -> Vec<String> {
    report.open_blocking().into_iter().filter(|issue| issue.origin == IssueOrigin::Automated).map(|issue| issue.id.clone()).collect()
}

/// The halo scene with its seeded defect: the D05-04 pulse (×1.2 over [120,180)) committed, so
/// both control frames sit outside the 80–110 % band. Returns the session, the fixture, the
/// task, the pre-edit serialized project and the post-edit revision.
struct DefectiveScene {
    _dir: tempfile::TempDir,
    lock: SkillLockfile,
    session: Session,
    fx: HaloFixture,
    task: CreativeTask,
    before_json: serde_json::Value,
    spec: ReviewSpec,
    audio: AudioInput,
    records_dir: tempfile::TempDir,
    export_dir: std::path::PathBuf,
    expected: ExportExpectation,
}

fn defective_halo_scene() -> DefectiveScene {
    let (dir, lock) = locked_rework_skill();
    let (mut session, fx) = halo_session(true);
    let comp = comp_of(&fx);
    let records_dir = tempfile::tempdir().expect("records dir");
    let task = halo_task(comp, LayerId::new(fx.halo_a.0), records_dir.path());
    let policy = policy_of(&task);
    let before_json = serde_json::from_str(&session.project.to_file_json().expect("json")).expect("value");
    let plans = vec![pulse_plan(&halo_target(&fx), "req-1", session.revision, 1.2)];
    let bundle = sample_evidence(&session, &halo_review_spec(&fx), None).expect("evidence");
    execute_plans(&mut session, &task, &policy, &bundle, &plans).expect("req-1 commits");
    let export_dir = records_dir.path().join("export");
    let expected = export_halo_frames(&session, comp, &export_dir, &policy);
    let spec = halo_review_spec(&fx);
    let audio = halo_audio_input();
    DefectiveScene { _dir: dir, lock, session, fx, task, before_json, spec, audio, records_dir, export_dir, expected }
}

fn review_of(scene: &DefectiveScene) -> effectcraft_harness::review::ReviewReport {
    let run = ReviewRun {
        spec: &scene.spec,
        audio: Some(&scene.audio),
        scope_before: Some(&scene.before_json),
        allowed: Some(&scene.task.scope),
        export: Some((&scene.export_dir, &scene.expected)),
        notes: &[],
        subjective_issues: &[],
    };
    run_review(&scene.session, &run).expect("the review runs")
}

// ---------------------------------------------------------------------------
// 1. The six automated checks on a clean deliverable
// ---------------------------------------------------------------------------

/// Every deterministic check passes on a clean deliverable: the real 240-frame/30 fps comp, the
/// real A01 PCM (8 s against 8 s, all three markers on their frames), the real halo pixels at
/// frames 126/150 inside the band and the promised region, the empty structural diff, and the
/// real exported PNG files — while the session stays untouched (review is read-only).
#[test]
fn the_six_automated_checks_pass_on_a_clean_deliverable() {
    let (session, fx) = halo_session(true);
    let comp = comp_of(&fx);
    let records_dir = tempfile::tempdir().expect("records dir");
    let policy = ExecutionPolicy { write_roots: vec![records_dir.path().to_path_buf()], ..Default::default() };
    let before_json = serde_json::from_str(&session.project.to_file_json().expect("json")).expect("value");
    let export_dir = records_dir.path().join("export");
    let expected = export_halo_frames(&session, comp, &export_dir, &policy);
    let spec = halo_review_spec(&fx);
    let audio = halo_audio_input();
    let notes = vec![SubjectiveNote::new(SubjectiveTopic::Pacing, comp, Some(30), "the opening breathes slowly".into(), "ana".into())];
    let before = session_state(&session);

    let report = run_review(
        &session,
        &ReviewRun {
            spec: &spec,
            audio: Some(&audio),
            scope_before: Some(&before_json),
            allowed: Some(&scene_scope(&spec)),
            export: Some((&export_dir, &expected)),
            notes: &notes,
            subjective_issues: &[],
        },
    )
    .expect("the review runs");

    // All six checks ran and passed — none is NotRun, none inconclusive.
    for id in CheckId::ALL {
        let check = report.check(id).unwrap_or_else(|| panic!("{id:?} is missing from the report"));
        assert_eq!(check.status, CheckStatus::Passed, "{id:?}: {}", check.detail);
        assert!(check.issues.is_empty(), "{id:?} filed issues on a clean deliverable");
    }
    assert!(report.all_passed());
    assert_eq!(report.revision, before.0);
    assert_eq!(session_state(&session), before, "the review mutated nothing");

    // The measurements are real numbers from real data, not placeholders.
    let duration = report.check(CheckId::DurationTimebase).expect("duration check");
    let frames = duration.measurements.iter().find(|m| m.name == "frame_count").expect("frame_count");
    assert_eq!(frames.value, serde_json::json!(240));
    let sync = report.check(CheckId::AudioVideoSync).expect("sync check");
    let detected = sync.measurements.iter().find(|m| m.name == "detected_markers").expect("detected_markers");
    assert_eq!(detected.value.as_array().map(|a| a.len()), Some(3), "the three A01 markers were detected in the real PCM");
    let accuracy = report.check(CheckId::TargetAccuracy).expect("accuracy check");
    let frame150 = accuracy.measurements.iter().find(|m| m.name == "frame_150").expect("frame_150 measurement");
    let centroid = frame150.value["centroid"].as_array().expect("centroid");
    let expected_pos = frame150.value["expected_position"].as_array().expect("expected position");
    assert!((centroid[0].as_f64().expect("cx") - expected_pos[0].as_f64().expect("pos x")).abs() < 3.0, "the centroid tracks the position");
    let scope = report.check(CheckId::ScopeCompliance).expect("scope check");
    let ops = scope.measurements.iter().find(|m| m.name == "diff_ops").expect("diff_ops");
    assert_eq!(ops.value, serde_json::json!(0), "no edit happened, so the structural diff is empty");
    let export = report.check(CheckId::ExportCompleteness).expect("export check");
    let decoded = export.measurements.iter().find(|m| m.name == "files_decoded").expect("files_decoded");
    assert_eq!(decoded.value, serde_json::json!(4), "all four exported files decoded");

    // The evidence bundle is traceable: every check's refs point at real sampled items, and the
    // note is carried through as a note — never as a check result.
    assert!(report.evidence_refs.len() >= 5, "frame stats, both trajectories and the audio facts: {}", report.evidence_refs.len());
    assert_eq!(report.notes.len(), 1);
    assert_eq!(report.notes[0].author, "ana");
    assert!(report.issues.is_empty(), "a clean deliverable files no issues; the note is not an issue");
}

/// The task scope a standalone review checks against (the halo task's surface, minus the file
/// roots the review does not need).
fn scene_scope(spec: &ReviewSpec) -> TaskScope {
    TaskScope { allowed_comps: vec![spec.comp], allowed_layers: vec![spec.target.layer], read_roots: vec![], write_roots: vec![] }
}
// ---------------------------------------------------------------------------
// 2. The checks detect a seeded defect, with stable issue identity
// ---------------------------------------------------------------------------

/// The seeded defect: the ×1.2 pulse (req-1) pushes both control frames outside the task's
/// 80–110 % scale band. The accuracy check fails and pinpoints each frame; every other check
/// still passes (the framing, sync and scope of an authorized in-scope edit hold); the issue ids
/// are location-derived and stable across re-runs.
#[test]
fn the_checks_detect_a_seeded_scale_defect_and_keep_issue_ids_stable() {
    let scene = defective_halo_scene();
    let report = review_of(&scene);

    let accuracy = report.check(CheckId::TargetAccuracy).expect("accuracy check");
    assert_eq!(accuracy.status, CheckStatus::Failed, "{}", accuracy.detail);
    let issues: Vec<&ReviewIssue> = accuracy.issues.iter().filter(|i| i.property == "transform/scale").collect();
    assert_eq!(issues.len(), 2, "one issue per violated control frame: {:?}", accuracy.issues);
    let mut frames: Vec<i64> = issues.iter().map(|i| i.frame).collect();
    frames.sort();
    assert_eq!(frames, vec![126, 150], "the defect is pinpointed at both control frames");
    for issue in &issues {
        assert_eq!(issue.origin, IssueOrigin::Automated);
        assert_eq!(issue.severity, effectcraft_harness::review::Severity::Blocking);
        assert_eq!(issue.comp, scene.spec.comp);
        assert_eq!(issue.layer, Some(scene.spec.target.layer));
        assert!(!issue.evidence_ref.is_empty(), "the issue traces to real evidence");
        assert!(issue.description.contains("band"), "the description names the violated band: {}", issue.description);
    }
    // The pixel measurements agree with the property tree: the band is really violated, and the
    // rendered width really grew — review measures, it does not assume.
    let frame150 = accuracy.measurements.iter().find(|m| m.name == "frame_150").expect("frame_150");
    let scale = frame150.value["expected_scale"].as_array().expect("scale");
    assert!(scale[0].as_f64().expect("scale x") > 110.0, "the post-edit scale is above the band: {scale:?}");

    // Everything else still passes: the edit was authorized, in scope, and the deliverable's
    // timing, audio, framing and export are intact.
    for id in [CheckId::DurationTimebase, CheckId::AudioVideoSync, CheckId::FramingBounds, CheckId::ScopeCompliance, CheckId::ExportCompleteness] {
        assert_eq!(report.check(id).expect("check").status, CheckStatus::Passed, "{id:?} must still pass: the defect is the scale band only");
    }
    assert_eq!(report.open_blocking().len(), 2);

    // A second review re-produces the same issue ids (location-derived, stable across rounds).
    let again = review_of(&scene);
    let first_ids: Vec<String> = issues.iter().map(|i| i.id.clone()).collect();
    let second_ids: Vec<String> = again.check(CheckId::TargetAccuracy).expect("accuracy").issues.iter().map(|i| i.id.clone()).collect();
    assert_eq!(first_ids, second_ids, "the same defect keeps one identity");
}

// ---------------------------------------------------------------------------
// 3. The bounded rework loop repairs through the same SDK
// ---------------------------------------------------------------------------

/// The main acceptance run: the loop detects the seeded defect, repairs it in **one round**
/// through the same typed SDK (`preview` → `commit_preview`, one transaction), re-reviews with
/// fresh evidence and passes — every check run, every issue Fixed, the skill never promoted, and
/// the final deliverable re-exported and complete.
#[test]
fn the_rework_loop_repairs_the_seeded_defect_in_one_round_and_passes() {
    let mut scene = defective_halo_scene();
    let comp = comp_of(&scene.fx);
    let policy = policy_of(&scene.task);
    let initial = review_of(&scene);
    let issue_ids = open_automated_issue_ids(&initial);
    assert_eq!(issue_ids.len(), 2);

    // One repair request per issue — the same request id: one edit answers both frames. The
    // in-band factor replaces the ×1.2 pulse (the engine skips a neutral 1.0 as a NoOp): the
    // deliverable returns inside the promised band.
    let factor = 0.95;
    let repairs: Vec<RepairRequest> = issue_ids.iter().map(|id| repair(id, "req-2", factor, &halo_target(&scene.fx))).collect();
    let notes = vec![SubjectiveNote::new(SubjectiveTopic::Narrative, comp, None, "the arc lands".into(), "ana".into())];
    let export_dir = scene.records_dir.path().join("export-final");
    let before = session_state(&scene.session);
    let ctx = ReworkContext {
        task: &scene.task,
        policy: &policy,
        lock: &scene.lock,
        run: ReviewRun {
            spec: &scene.spec,
            audio: Some(&scene.audio),
            scope_before: None,
            allowed: Some(&scene.task.scope),
            export: Some((&scene.export_dir, &scene.expected)),
            notes: &notes,
            subjective_issues: &[],
        },
        budget: ReworkBudget { max_rounds: 2, max_operations: 4, max_elapsed_ms: 120_000 },
        baseline_epoch: scene.session.project_epoch,
        baseline_revision: Revision::new(scene.session.revision),
        requires_human_signoff: false,
    };

    let report = run_rework_loop(&mut scene.session, &ctx, &repairs).expect("the loop runs");

    // The outcome: passed, in one round, with the defect repaired and the note carried.
    assert_eq!(report.outcome, ReviewOutcome::Passed, "{:?}", report.final_report.checks);
    assert_eq!(report.rounds.len(), 1, "one local rework round");
    assert_eq!(report.rounds[0].request_ids, vec!["req-2"]);
    assert_eq!(report.rounds[0].receipts.len(), 1);
    assert_eq!(report.rounds[0].receipts[0].status, EditStatus::Applied);
    assert!(report.rounds[0].receipts[0].is_applied());
    assert_eq!(report.committed_request_ids, vec!["req-2"]);
    assert!(report.unused_repairs.is_empty(), "both issue ids mapped to the one request");
    assert!(report.baseline_refresh.is_none(), "no human edit happened");
    // The ledger: both seeded issues Fixed, nothing left open.
    assert_eq!(report.issues.len(), 2);
    assert!(report.issues.iter().all(|i| i.status == effectcraft_harness::review::IssueStatus::Fixed), "{:?}", report.issues);
    assert!(report.issues.iter().all(|i| i.origin == IssueOrigin::Automated));
    // The final review: every check passes, the note is a note.
    assert!(report.final_report.all_passed(), "{:?}", report.final_report.checks);
    assert_eq!(report.final_report.notes.len(), 1);
    assert_eq!(report.final_report.open_blocking().len(), 0);
    // The initial review really saw the defect (the loop did not start clean).
    assert_eq!(report.initial.check(CheckId::TargetAccuracy).expect("accuracy").status, CheckStatus::Failed);

    // The session: exactly one extra revision (the one transaction), the scale now carries both
    // modifiers netting 1.0, and nothing else moved.
    assert_eq!(scene.session.revision, before.0 + 1, "one native transaction");
    assert_eq!(scene.session.history.undo.len(), before.1 + 1);
    let doc = scene.session.project.comp(ItemId(comp.get())).expect("comp");
    let layer = doc.layer(effectcraft_project::LayerId(scene.fx.halo_a.0)).expect("halo A");
    let prop = layer.props.find(scene.fx.halo_a_scale).expect("scale");
    assert_eq!(prop.modifiers.len(), 1, "the repair replaced the out-of-band modifier, once");
    assert!((prop.modifiers[0].factor - 0.95).abs() < 1e-12, "the in-band multiplier: {}", prop.modifiers[0].factor);
    let fps = FrameRate::FPS_30;
    let effective = prop.apply_modifiers(fps.tick_of(150), prop.value_at(layer.layer_time(fps.tick_of(150))));
    match effective {
        // The frame-150 key is 95 %: ×0.95 puts it at 90.25, inside the band.
        KeyValue::Vec3(v) => assert!((v[0] - 90.25).abs() < 0.01, "the scale is back inside the band: {v:?}"),
        other => panic!("unexpected value {other:?}"),
    }
    // The skill was never promoted by its own success (framework §2 经验沉淀).
    assert_eq!(scene.lock.locked[0].status, Status::Candidate);

    // The final deliverable re-exports complete: real files, decoded, right dimensions.
    let final_expectation = export_halo_frames(&scene.session, comp, &export_dir, &policy);
    let export_check = check_export_completeness(&export_dir, &final_expectation, comp).expect("the export verifies");
    assert_eq!(export_check.status, CheckStatus::Passed, "{}", export_check.detail);
}

// ---------------------------------------------------------------------------
// 4. Budget exhaustion stops cleanly, preserving everything
// ---------------------------------------------------------------------------

/// A zero-round budget stops before anything: zero rounds, zero mutations (revision, history,
/// receipts, prepared plans and journal all untouched), every open issue preserved and handed to
/// a human with its evidence, and the initial review's findings intact.
#[test]
fn budget_exhaustion_stops_cleanly_preserving_every_issue_and_evidence() {
    let mut scene = defective_halo_scene();
    let initial = review_of(&scene);
    let issue_ids = open_automated_issue_ids(&initial);
    let before = session_state(&scene.session);

    // max_rounds = 0 and max_operations = 0 both refuse to start.
    for budget in [
        ReworkBudget { max_rounds: 0, max_operations: 4, max_elapsed_ms: 120_000 },
        ReworkBudget { max_rounds: 2, max_operations: 0, max_elapsed_ms: 120_000 },
        ReworkBudget { max_rounds: 2, max_operations: 4, max_elapsed_ms: 0 },
    ] {
        let ctx = ReworkContext {
            task: &scene.task,
            policy: &policy_of(&scene.task),
            lock: &scene.lock,
            run: ReviewRun {
                spec: &scene.spec,
                audio: Some(&scene.audio),
                scope_before: None,
                allowed: Some(&scene.task.scope),
                export: Some((&scene.export_dir, &scene.expected)),
                notes: &[],
                subjective_issues: &[],
            },
            budget,
            baseline_epoch: scene.session.project_epoch,
            baseline_revision: Revision::new(scene.session.revision),
            requires_human_signoff: false,
        };
        let repairs: Vec<RepairRequest> = issue_ids.iter().map(|id| repair(id, "req-2", 0.95, &halo_target(&scene.fx))).collect();
        let report = run_rework_loop(&mut scene.session, &ctx, &repairs).expect("the loop runs");
        assert_eq!(report.outcome, ReviewOutcome::StoppedBudgetExhausted, "budget {budget:?}");
        assert!(report.rounds.is_empty(), "no round ran");
        assert!(report.committed_request_ids.is_empty());
        assert_eq!(report.unused_repairs.len(), 2, "the repairs were offered but never ran");
        // Every open issue is preserved, handed to a human, evidence and all.
        let handed: Vec<&ReviewIssue> = report.issues.iter().filter(|i| i.status == effectcraft_harness::review::IssueStatus::HandedToHuman).collect();
        assert_eq!(handed.len(), 2, "the two seeded issues are preserved for human review: {:?}", report.issues);
        assert!(handed.iter().all(|i| !i.evidence_ref.is_empty()));
        assert_eq!(report.initial.check(CheckId::TargetAccuracy).expect("accuracy").status, CheckStatus::Failed);
        assert!(!report.final_report.evidence_refs.is_empty(), "the evidence survives the stop");
        assert_eq!(session_state(&scene.session), before, "zero further mutations once exhausted (budget {budget:?})");
    }
}

/// One round that does not repair: with `max_rounds = 1` and a wrong factor, the round runs
/// (progress preserved: its receipt is recorded), the defect remains, and the loop stops on the
/// exhausted round budget with the open issues handed to a human — never an infinite retry.
#[test]
fn a_round_that_does_not_repair_stops_on_the_exhausted_round_budget() {
    let mut scene = defective_halo_scene();
    let initial = review_of(&scene);
    let issue_ids = open_automated_issue_ids(&initial);
    // A factor that leaves the scale above the band: 95 × 1.3 = 123.5 > 110 — the round runs,
    // the defect remains.
    let repairs: Vec<RepairRequest> = issue_ids.iter().map(|id| repair(id, "req-2", 1.3, &halo_target(&scene.fx))).collect();
    let ctx = ReworkContext {
        task: &scene.task,
        policy: &policy_of(&scene.task),
        lock: &scene.lock,
        run: ReviewRun {
            spec: &scene.spec,
            audio: Some(&scene.audio),
            scope_before: None,
            allowed: Some(&scene.task.scope),
            export: Some((&scene.export_dir, &scene.expected)),
            notes: &[],
            subjective_issues: &[],
        },
        budget: ReworkBudget { max_rounds: 1, max_operations: 4, max_elapsed_ms: 120_000 },
        baseline_epoch: scene.session.project_epoch,
        baseline_revision: Revision::new(scene.session.revision),
        requires_human_signoff: false,
    };
    let before = session_state(&scene.session);

    let report = run_rework_loop(&mut scene.session, &ctx, &repairs).expect("the loop runs");

    assert_eq!(report.outcome, ReviewOutcome::StoppedBudgetExhausted);
    assert_eq!(report.rounds.len(), 1, "the one allowed round ran");
    assert_eq!(report.rounds[0].receipts[0].status, EditStatus::Applied, "the round's progress is recorded");
    assert_eq!(scene.session.revision, before.0 + 1, "exactly one revision from the one round");
    // The defect remains: the same issue locations, handed to a human with their evidence.
    let accuracy = report.final_report.check(CheckId::TargetAccuracy).expect("accuracy");
    assert_eq!(accuracy.status, CheckStatus::Failed);
    let handed: Vec<&ReviewIssue> = report
        .issues
        .iter()
        .filter(|i| i.status == effectcraft_harness::review::IssueStatus::HandedToHuman && i.severity == effectcraft_harness::review::Severity::Blocking)
        .collect();
    assert_eq!(handed.len(), 2, "{:?}", report.issues);
    assert!(handed.iter().all(|i| !i.evidence_ref.is_empty()));
    // The issue ids survived the round unchanged (the same defect, not new ones).
    let mut ids: Vec<String> = report.issues.iter().map(|i| i.id.clone()).collect();
    ids.sort();
    let mut expected_ids = issue_ids;
    expected_ids.sort();
    assert_eq!(ids, expected_ids);
}

// ---------------------------------------------------------------------------
// 5. An ambiguous judgment stops cleanly and hands off
// ---------------------------------------------------------------------------

/// The ambiguity band in action: the kinetic scene judged against a wrong x-anchor expectation
/// (offset x = 0 where the renderer's baseline anchor sits ≈3.6 px off, y measured) puts every
/// control frame between "clearly matches" and "clearly fails". The accuracy check is Inconclusive, the loop
/// stops before any round with zero mutations, and the pending judgments are preserved and
/// handed to a human.
#[test]
fn an_ambiguous_judgment_stops_cleanly_and_hands_off_to_a_human() {
    let (mut session, kf) = kinetic_session();
    let spec = kinetic_review_spec(&kf, [0.0, -18.2]);
    let before = session_state(&session);
    let run = ReviewRun { spec: &spec, audio: None, scope_before: None, allowed: None, export: None, notes: &[], subjective_issues: &[] };

    let report = run_review(&session, &run).expect("the review runs");
    let accuracy = report.check(CheckId::TargetAccuracy).expect("accuracy");
    assert_eq!(accuracy.status, CheckStatus::Inconclusive, "{}", accuracy.detail);
    assert!(report.has_inconclusive());
    assert!(!accuracy.issues.is_empty(), "the ambiguous judgments are pinpointed issues");
    assert!(accuracy.issues.iter().all(|i| i.property == "transform/position"));
    assert_eq!(session_state(&session), before, "the review mutated nothing");

    // The loop refuses to act on an unclear judgment: it stops before the first round.
    let (_dir, lock) = locked_rework_skill();
    let records_dir = tempfile::tempdir().expect("records dir");
    let task = halo_task(CompId::new(kf.comp_item.0), LayerId::new(kf.layer.0), records_dir.path());
    let ctx = ReworkContext {
        task: &task,
        policy: &policy_of(&task),
        lock: &lock,
        run: ReviewRun { spec: &spec, audio: None, scope_before: None, allowed: Some(&task.scope), export: None, notes: &[], subjective_issues: &[] },
        budget: ReworkBudget { max_rounds: 4, max_operations: 8, max_elapsed_ms: 120_000 },
        baseline_epoch: session.project_epoch,
        baseline_revision: Revision::new(session.revision),
        requires_human_signoff: false,
    };
    let loop_report = run_rework_loop(&mut session, &ctx, &[]).expect("the loop runs");
    assert_eq!(loop_report.outcome, ReviewOutcome::StoppedAmbiguous);
    assert!(loop_report.rounds.is_empty(), "no round ran on an unclear judgment");
    assert!(loop_report.final_report.has_inconclusive());
    let handed = loop_report.issues.iter().filter(|i| i.status == effectcraft_harness::review::IssueStatus::HandedToHuman).count();
    assert_eq!(handed, accuracy.issues.len(), "every pending judgment is preserved for the human");
    assert_eq!(session_state(&session), before, "zero mutations once stopped");
}

// ---------------------------------------------------------------------------
// 6. The human out-of-band edit refreshes the baseline
// ---------------------------------------------------------------------------

/// A human edited the session out-of-band (halo B's in-point moved, the revision advanced) after
/// the task's baseline: the loop detects it, re-samples fresh evidence, refreshes the plan
/// baseline against the live revision and proceeds — without overwriting the human's edit. The
/// scope snapshot is taken after the refresh, so the human's change is never attributed to the
/// harness, and the review passes on the refreshed state.
#[test]
fn a_human_out_of_band_edit_refreshes_the_baseline_without_overwriting() {
    let (mut session, fx) = halo_session(true);
    let comp = comp_of(&fx);
    let (_dir, lock) = locked_rework_skill();
    let records_dir = tempfile::tempdir().expect("records dir");
    let task = halo_task(comp, LayerId::new(fx.halo_a.0), records_dir.path());
    let policy = policy_of(&task);
    let baseline_revision = Revision::new(session.revision);
    let baseline_epoch = session.project_epoch;

    // The human's out-of-band edit: halo B's in-point shifts one frame.
    let frame = FrameRate::FPS_30.frame_duration();
    session
        .edit("human: nudge halo B", None, |p, _| {
            if let Some(layer) = p.comp_mut(ItemId(fx.comp.0)).and_then(|comp| comp.layers.find_mut(|l| l.id == fx.halo_b)) {
                layer.in_point += frame;
            }
            Ok(())
        })
        .expect("the human edit applies");
    let human_revision = session.revision;
    assert_eq!(human_revision, baseline_revision.get() + 1);
    let moved_in_point =
        session.project.comp(ItemId(fx.comp.0)).and_then(|c| c.layer(effectcraft_project::LayerId(fx.halo_b.0)).map(|l| l.in_point)).expect("halo B");

    // The export and the audio for the refreshed review.
    let expected = export_halo_frames(&session, comp, &records_dir.path().join("export"), &policy);
    let audio = halo_audio_input();
    let spec = halo_review_spec(&fx);
    let ctx = ReworkContext {
        task: &task,
        policy: &policy,
        lock: &lock,
        run: ReviewRun {
            spec: &spec,
            audio: Some(&audio),
            scope_before: None,
            allowed: Some(&task.scope),
            export: Some((&records_dir.path().join("export"), &expected)),
            notes: &[],
            subjective_issues: &[],
        },
        budget: ReworkBudget { max_rounds: 2, max_operations: 4, max_elapsed_ms: 120_000 },
        baseline_epoch,
        baseline_revision,
        requires_human_signoff: false,
    };
    let report = run_rework_loop(&mut session, &ctx, &[]).expect("the loop runs");

    // The refresh is recorded: the expected baseline, the found revision, the re-sampled evidence.
    let refresh = report.baseline_refresh.expect("the human edit is detected");
    assert_eq!(refresh.expected_revision, baseline_revision.get());
    assert_eq!(refresh.found_revision, human_revision);
    assert!(refresh.resampled_evidence_items > 0, "fresh evidence was re-sampled: {}", refresh.resampled_evidence_items);
    // The loop proceeded and passed on the refreshed state — no round was needed (the clean
    // scene has no blocking issue), and the human's edit survived untouched.
    assert_eq!(report.outcome, ReviewOutcome::Passed, "{:?}", report.final_report.checks);
    assert!(report.rounds.is_empty());
    assert_eq!(session.revision, human_revision, "the loop mutated nothing beyond the review");
    let now = session.project.comp(ItemId(fx.comp.0)).and_then(|c| c.layer(effectcraft_project::LayerId(fx.halo_b.0)).map(|l| l.in_point)).expect("halo B");
    assert_eq!(now, moved_in_point, "the human's edit was not overwritten");
    // The scope check ran against the post-refresh snapshot: the human's edit is not a violation.
    let scope = report.final_report.check(CheckId::ScopeCompliance).expect("scope");
    assert_eq!(scope.status, CheckStatus::Passed, "{}", scope.detail);
}

// ---------------------------------------------------------------------------
// 7. Restart recovery across a skill upgrade, without chat history
// ---------------------------------------------------------------------------

/// The full restart-recovery acceptance run. Phase A: skill v1.0.0 committed in a real temporary
/// `git init` repository, locked, the initial edit (req-1) committed through the controlled run,
/// the automated review detecting the seeded defect, one local rework (req-2) fixing it, and the
/// `ReviewSessionRecord` persisted (Confinement-checked) inside the write roots next to the saved
/// `.ecproj`. Then every in-memory harness state is dropped — no chat history survives. Phase B:
/// the skill is upgraded to v2.0.0 in the repository and the index rebuilt; a **fresh session**
/// reopens the saved project; the resume runs **from the record alone**: the live session's
/// identity and generation are checked, the originally pinned v1.0.0 content resolves from Git
/// history (never the upgraded v2.0.0), req-1 and req-2 are skipped (zero double-edit: the fresh
/// session's dedup store is empty, so a resubmission would really apply — the resume mutates
/// nothing), the final checks re-run and pass, and the human sign-off settles the record.
/// What phase A leaves behind: the paths that survive the drop of every in-memory harness state.
struct RestartPhaseA {
    repo_dir: std::path::PathBuf,
    out_dir: std::path::PathBuf,
    record_path: std::path::PathBuf,
    project_path: std::path::PathBuf,
    export_dir: std::path::PathBuf,
    rev1: String,
}

/// Phase A: skill v1.0.0 committed in a real temporary `git init` repository and locked; the
/// initial edit (req-1) committed through the controlled run; the automated review detecting the
/// seeded defect; one local rework (req-2) fixing it; the `ReviewSessionRecord` persisted
/// (Confinement-checked) inside the write roots next to the saved `.ecproj`.
fn restart_phase_a(repo_dir: &Path, out_dir: &Path) -> RestartPhaseA {
    let record_path = out_dir.join("review-record.json");
    let project_path = out_dir.join("project.ecproj");
    let export_dir = out_dir.join("export");
    {
        let mut spec = SkillSpec::new(NS, "rework-pulse", "1.0.0", "in-house:rework");
        spec.extra = serde_json::json!({
            "outputs": ["plan.multiply-scale-interval"],
            "required_capabilities": [{ "id": "apply" }],
            "sdk_version": ">=0.1",
        });
        write_skill(repo_dir, "skills/rework/SKILL.md", &spec);
        crate::common::git(repo_dir, &["init", "-q"]);
        let rev1 = crate::common::git_commit(repo_dir, "skill v1.0.0");

        let index = SkillIndex::rebuild_dir(repo_dir).expect("the index rebuilds");
        assert_eq!(index.git_rev(), Some(rev1.as_str()), "the index records the HEAD revision");
        let table = runtime_table();
        let key = SkillKey { namespace: NS.to_string(), id: "rework-pulse".to_string(), source: "in-house:rework".to_string(), status: Status::Candidate };
        let lock = resolve_and_lock(
            &index,
            &[key],
            &ResolveContext { capabilities: &table, sdk_version: "0.26.0", host_extensions: &[], provided_inputs: &[], confirmed_preconditions: &[] },
        )
        .expect("v1.0.0 locks");
        assert_eq!(lock.locked[0].version, "1.0.0");
        assert!(
            matches!(lock.locked[0].pin, effectcraft_harness::resolve::ContentPin::Git { .. }),
            "the pin is the immutable Git revision: {:?}",
            lock.locked[0].pin
        );

        let (mut session_a, fx) = halo_session(false);
        let comp = comp_of(&fx);
        session_a.confine(Confinement::new(&[], &[out_dir.to_path_buf()]).expect("confinement"));
        let task = halo_task(comp, LayerId::new(fx.halo_a.0), out_dir);
        let policy = policy_of(&task);
        let review_spec = halo_review_spec(&fx);
        let audio = halo_audio_input();

        // req-1: the initial edit through the controlled run — the task record comes with it.
        let bundle = sample_evidence(&session_a, &review_spec, None).expect("evidence");
        let requests = vec![PlanRequest {
            skill: SkillRef { namespace: NS.to_string(), id: "rework-pulse".to_string() },
            output: "plan.multiply-scale-interval".to_string(),
            request_id: "req-1".to_string(),
            target: halo_target(&fx),
            operation: PlanOperation::Multiply {
                range: CompFrameRange::new(120, 180).expect("range"),
                channels: ChannelMask::XY,
                factor: 1.2,
                overwrite: false,
            },
        }];
        let plans =
            compile_plans(&task, &bundle, &PlanSource::SkillBound(&lock), &requests, Revision::new(session_a.revision)).expect("compiles under the lock");
        let baseline = Revision::new(session_a.revision);
        let task_record = run_task(
            &mut session_a,
            &plans,
            &RunContext { task: &task, policy: &policy, bundle: &bundle, lock: Some(&lock), before_revision: baseline, candidates_scanned: 3 },
        )
        .expect("req-1 commits");
        assert_eq!(task_record.receipts[0].status, EditStatus::Applied);

        // The review detects the seeded defect; one rework round (req-2) repairs it; the human
        // sign-off is required, so the loop stops at PendingHumanSignoff.
        write_frame_pngs(&session_a, comp, &[0, 126, 150, 239], &export_dir, &policy).expect("the frames export");
        let expected = ExportExpectation { frames: 4, width: 1920, height: 1080 };
        let notes = vec![SubjectiveNote::new(SubjectiveTopic::IntentMatch, comp, None, "the pulse reads as intended".into(), "ana".into())];
        let run = ReviewRun {
            spec: &review_spec,
            audio: Some(&audio),
            scope_before: None,
            allowed: Some(&task.scope),
            export: Some((&export_dir, &expected)),
            notes: &notes,
            subjective_issues: &[],
        };
        let initial = run_review(&session_a, &run).expect("the review runs");
        let issue_ids = open_automated_issue_ids(&initial);
        assert_eq!(issue_ids.len(), 2, "the seeded defect is detected at both control frames");
        let repairs: Vec<RepairRequest> = issue_ids.iter().map(|id| repair(id, "req-2", 0.95, &halo_target(&fx))).collect();
        let ctx = ReworkContext {
            task: &task,
            policy: &policy,
            lock: &lock,
            run,
            budget: ReworkBudget { max_rounds: 2, max_operations: 4, max_elapsed_ms: 120_000 },
            baseline_epoch: session_a.project_epoch,
            baseline_revision: Revision::new(session_a.revision),
            requires_human_signoff: true,
        };
        let loop_report = run_rework_loop(&mut session_a, &ctx, &repairs).expect("the loop runs");
        assert_eq!(loop_report.outcome, ReviewOutcome::PendingHumanSignoff, "repaired; the human confirms");
        assert_eq!(loop_report.rounds.len(), 1);

        // The record: everything the restart needs, saved inside the authorized roots.
        let mut committed: Vec<String> = task_record.receipts.iter().map(|r| r.request_id.0.clone()).collect();
        committed.extend(loop_report.committed_request_ids.iter().cloned());
        let mut evidence_refs = initial.evidence_refs.clone();
        for id in &loop_report.final_report.evidence_refs {
            if !evidence_refs.contains(id) {
                evidence_refs.push(id.clone());
            }
        }
        let mut matrix = HostReviewMatrix::all_untested();
        matrix.mark(
            ReviewHost::InProcessRustSdk,
            ReviewCapability::AutomatedDetection,
            CellStatus::Passed,
            "d05_05::the_six_automated_checks_pass_on_a_clean_deliverable",
        );
        matrix.mark(
            ReviewHost::InProcessRustSdk,
            ReviewCapability::AutomatedLocalRework,
            CellStatus::Passed,
            "d05_05::the_rework_loop_repairs_the_seeded_defect_in_one_round_and_passes",
        );
        let record = ReviewSessionRecord {
            schema: ReviewSessionRecord::SCHEMA,
            task_id: task.task_id.clone(),
            task: task_record,
            skill_lock: lock.clone(),
            spec: review_spec.clone(),
            issues: loop_report.issues.clone(),
            subjective_notes: notes.clone(),
            rounds: loop_report.rounds.clone(),
            committed_request_ids: committed,
            outcome: loop_report.outcome,
            human_signoff: None,
            evidence_refs,
            host_matrix: matrix,
            session_id: session_a.session_id.clone(),
            project_epoch: session_a.project_epoch,
            revision: Revision::new(session_a.revision),
            project_digest: ReviewSessionRecord::digest_of(&session_a).expect("digest"),
        };
        record.save_checked(&record_path, &policy).expect("the record saves inside the roots");
        let saved = session_a.sdk().save(Some(&project_path.to_string_lossy())).expect("the project saves");
        assert!(saved.bytes > 0, "the real .ecproj is on disk");
        RestartPhaseA { repo_dir: repo_dir.to_path_buf(), out_dir: out_dir.to_path_buf(), record_path, project_path, export_dir, rev1 }
    }
}

#[test]
fn restart_recovery_resumes_from_the_record_alone_across_a_skill_upgrade() {
    let repo = tempfile::tempdir().expect("repo dir");
    let repo_dir = repo.path().join("skills-repo");
    std::fs::create_dir_all(&repo_dir).expect("repo dir");
    let out = tempfile::tempdir().expect("out dir");
    let phase = restart_phase_a(&repo_dir, out.path());

    // Phase A's memory is gone — no session, no lock, no harness state, no chat history. What
    // remains: the record JSON, the saved project, the export files and the repository.

    // ---- Phase B: the skill is upgraded to v2.0.0 and the index is rebuilt. ----
    let mut upgraded = SkillSpec::new(NS, "rework-pulse", "2.0.0", "in-house:rework");
    upgraded.extra = serde_json::json!({
        "outputs": ["plan.multiply-scale-interval"],
        "required_capabilities": [{ "id": "apply" }],
        "sdk_version": ">=0.1",
    });
    write_skill(&phase.repo_dir, "skills/rework/SKILL.md", &upgraded);
    let rev2 = crate::common::git_commit(&phase.repo_dir, "skill v2.0.0");
    assert_ne!(phase.rev1, rev2, "the upgrade is a new revision");
    let index2 = SkillIndex::rebuild_dir(&phase.repo_dir).expect("the index rebuilds after the upgrade");
    assert_eq!(index2.git_rev(), Some(rev2.as_str()));
    assert!(index2.find_versions(NS, "rework-pulse").iter().any(|e| e.meta.version == "2.0.0"), "the rebuilt index shows the upgraded version");

    // ---- The restarted process: a fresh session reopens the saved project. ----
    let (mut session_b, _fx_b) = halo_session(false);
    let policy_b = ExecutionPolicy { write_roots: vec![phase.out_dir.to_path_buf()], ..Default::default() };
    session_b.confine(Confinement::new(std::slice::from_ref(&phase.out_dir), std::slice::from_ref(&phase.out_dir)).expect("confinement"));
    let reopened = session_b.sdk().reopen(&phase.project_path.to_string_lossy()).expect("the project reopens");
    let record_b = ReviewSessionRecord::load_json(&phase.record_path).expect("the record loads back");
    assert_eq!(record_b.task_id, "d05-05-halo-rework");
    assert!(reopened.epoch.get() > record_b.project_epoch.get(), "the reopen advanced the generation");
    // The fresh process's dedup store is empty: a resubmitted committed request would really
    // apply — which is exactly what the resume must never do.
    assert!(session_b.sdk_receipts.is_empty());
    assert!(session_b.history.undo.is_empty());
    let state_before = session_state(&session_b);

    // ---- Resume from the record alone. ----
    let expected = ExportExpectation { frames: 4, width: 1920, height: 1080 };
    let signoff = HumanSignoff {
        signed_by: "ana".to_string(),
        note: "reviewed the repaired deliverable".to_string(),
        revision: Revision::new(session_b.revision),
        epoch: session_b.project_epoch,
    };
    let resume = resume_review(
        &session_b,
        &record_b,
        &ResumeOptions { notes: &record_b.subjective_notes, subjective_issues: &[], signoff: Some(signoff), export: Some((&phase.export_dir, &expected)) },
    )
    .expect("the resume runs");

    // Identity and generation: the recorded session and generation, the live new ones.
    assert_eq!(resume.epoch.recorded, record_b.project_epoch);
    assert_eq!(resume.epoch.live, session_b.project_epoch);
    assert!(resume.epoch.transitioned, "the reopen is reported as a generation transition");
    assert_ne!(resume.epoch.recorded_session, resume.epoch.live_session, "the restart runs on a new session identity");
    // Content identity: the recorded edits are present without anything being re-run.
    assert!(resume.content_matches_record, "the reopened project is byte-identical to the recorded state");
    // The original pins resolve from Git history — v1.0.0, never the upgraded v2.0.0.
    assert_eq!(resume.pinned.len(), 1);
    assert_eq!(resume.pinned[0].version, "1.0.0", "the lock still resolves the originally pinned content");
    assert!(resume.pinned[0].pin.starts_with("git "), "resolved from the pinned revision: {}", resume.pinned[0].pin);
    assert_eq!(resume.pinned[0].content_digest, record_b.skill_lock.locked[0].content_digest);
    // The committed requests: skipped by the record, never resubmitted.
    assert_eq!(resume.skipped_committed_requests, vec!["req-1".to_string(), "req-2".to_string()]);
    assert_eq!(resume.resubmitted_requests, 0);
    // The final checks re-run from the record's spec: the repaired state passes.
    for id in [CheckId::DurationTimebase, CheckId::FramingBounds, CheckId::TargetAccuracy, CheckId::ScopeCompliance, CheckId::ExportCompleteness] {
        let check = resume.checks.iter().find(|c| c.id == id).unwrap_or_else(|| panic!("{id:?} is missing"));
        assert_eq!(check.status, CheckStatus::Passed, "{id:?}: {}", check.detail);
    }
    assert_eq!(
        resume.checks.iter().find(|c| c.id == CheckId::AudioVideoSync).expect("audio").status,
        CheckStatus::NotRun,
        "the audio input was not persisted with the record: honestly NotRun, never a silent pass"
    );
    // The sign-off settles the record — cleanly.
    assert!(resume.signoff_recorded);
    assert_eq!(resume.outcome, ReviewOutcome::Passed);
    // Zero double-edit: the resume mutated nothing in the live session.
    assert_eq!(session_state(&session_b), state_before, "no extra revision, no undo-history bump, no receipt");
    // The upgraded index never answers for the locked task: the record's pin still reads the
    // v1.0.0 bytes (with their original body marker) from Git history.
    let content = record_b.skill_lock.load_locked_content(&record_b.skill_lock.locked[0]).expect("the pin resolves");
    assert_eq!(content.skill.meta.version, "1.0.0");
    assert!(content.content.contains("BODY-rework-pulse-1.0.0"), "the pinned bytes are the original v1.0.0 body");

    // The settled record persists and round-trips.
    let mut settled = record_b.clone();
    let outcome = settled.finalize_with_signoff(HumanSignoff {
        signed_by: "ana".to_string(),
        note: "reviewed the repaired deliverable".to_string(),
        revision: Revision::new(session_b.revision),
        epoch: session_b.project_epoch,
    });
    assert_eq!(outcome, ReviewOutcome::Passed);
    settled.save_checked(&phase.record_path, &policy_b).expect("the settled record saves");
    let reloaded = ReviewSessionRecord::load_json(&phase.record_path).expect("the settled record reloads");
    assert_eq!(reloaded, settled);
    assert!(reloaded.human_signoff.is_some());
}

/// A resume whose content diverged from the record (a human edited the reopened project) does
/// not pass: the scope check honestly reports `NotRun` (the divergence cannot be attributed),
/// the sign-off does not settle it, the committed request is still skipped, and the resume
/// mutates nothing.
#[test]
fn a_resume_with_diverged_content_does_not_pass_and_reports_the_gap() {
    let (dir, lock) = locked_rework_skill();
    let out = tempfile::tempdir().expect("out dir");
    let (mut session_a, fx) = halo_session(false);
    let comp = comp_of(&fx);
    session_a.confine(Confinement::new(&[], &[out.path().to_path_buf()]).expect("confinement"));
    let task = halo_task(comp, LayerId::new(fx.halo_a.0), out.path());
    let policy = policy_of(&task);
    let review_spec = halo_review_spec(&fx);
    let bundle = sample_evidence(&session_a, &review_spec, None).expect("evidence");
    let plans = vec![pulse_plan(&halo_target(&fx), "req-1", session_a.revision, 1.2)];
    execute_plans(&mut session_a, &task, &policy, &bundle, &plans).expect("req-1 commits");
    session_a.sdk().save(Some(&out.path().join("project.ecproj").to_string_lossy())).expect("the project saves");

    let record = ReviewSessionRecord {
        schema: ReviewSessionRecord::SCHEMA,
        task_id: task.task_id.clone(),
        task: TaskRecord {
            task_id: task.task_id.clone(),
            goal: task.goal.clone(),
            target: task.target.clone(),
            scope: task.scope.clone(),
            constraints: task.constraints.clone(),
            budgets: task.budgets.clone(),
            media_versions: vec![],
            project_epoch: session_a.project_epoch,
            before_revision: Revision::new(session_a.revision - 1),
            after_revision: Revision::new(session_a.revision),
            skill_lock: lock.clone(),
            plans: vec![],
            previews: vec![],
            receipts: vec![],
            evidence_refs: vec![],
            cost_metrics: effectcraft_harness::plan::CostMetrics::default(),
        },
        skill_lock: lock.clone(),
        spec: review_spec,
        issues: vec![],
        subjective_notes: vec![],
        rounds: vec![],
        committed_request_ids: vec!["req-1".to_string()],
        outcome: ReviewOutcome::PendingHumanSignoff,
        human_signoff: None,
        evidence_refs: vec![],
        host_matrix: HostReviewMatrix::default(),
        session_id: session_a.session_id.clone(),
        project_epoch: session_a.project_epoch,
        revision: Revision::new(session_a.revision),
        project_digest: ReviewSessionRecord::digest_of(&session_a).expect("digest"),
    };
    let record_path = out.path().join("record.json");
    record.save_checked(&record_path, &policy).expect("the record saves");

    // A fresh session reopens — then a human edits it out-of-band before the resume.
    let (mut session_b, fx_b) = halo_session(false);
    session_b.confine(Confinement::new(&[out.path().to_path_buf()], &[out.path().to_path_buf()]).expect("confinement"));
    session_b.sdk().reopen(&out.path().join("project.ecproj").to_string_lossy()).expect("reopen");
    let frame = FrameRate::FPS_30.frame_duration();
    session_b
        .edit("human: nudge halo B", None, |p, _| {
            if let Some(layer) = p.comp_mut(ItemId(fx_b.comp.0)).and_then(|comp| comp.layers.find_mut(|l| l.id == fx_b.halo_b)) {
                layer.in_point += frame;
            }
            Ok(())
        })
        .expect("the human edit applies");
    let record_b = ReviewSessionRecord::load_json(&record_path).expect("the record loads");
    let before = session_state(&session_b);

    let resume = resume_review(
        &session_b,
        &record_b,
        &ResumeOptions {
            notes: &[],
            subjective_issues: &[],
            signoff: Some(HumanSignoff {
                signed_by: "ana".into(),
                note: "signing off".into(),
                revision: Revision::new(session_b.revision),
                epoch: session_b.project_epoch,
            }),
            export: None,
        },
    )
    .expect("the resume runs");

    assert!(!resume.content_matches_record, "the human's edit diverged the content from the record");
    assert_eq!(resume.checks.iter().find(|c| c.id == CheckId::ScopeCompliance).expect("scope").status, CheckStatus::NotRun);
    assert!(!resume.signoff_recorded, "a sign-off does not settle a diverged record");
    assert_eq!(resume.outcome, ReviewOutcome::PendingHumanSignoff, "the outcome is preserved, never auto-passed");
    assert_eq!(resume.skipped_committed_requests, vec!["req-1".to_string()], "the committed request is still skipped");
    assert_eq!(resume.resubmitted_requests, 0);
    assert_eq!(resume.pinned[0].version, "1.0.0");
    assert_eq!(session_state(&session_b), before, "the resume mutated nothing");
    let _ = dir;
}

// ---------------------------------------------------------------------------
// 8. The B6 host matrix
// ---------------------------------------------------------------------------

/// The B6 release-gate matrix: a fresh matrix claims nothing; the combinations this file's runs
/// actually exercised (the in-process Rust SDK, all four capabilities) are marked `Passed` with
/// their evidence; the three untested hosts stay `Untested` in every column — and the four B6
/// columns (manual confirmation, automated detection, automated local rework, restart recovery)
/// are separate statuses, never blended.
#[test]
fn the_host_matrix_marks_only_the_combinations_actually_exercised() {
    let fresh = HostReviewMatrix::all_untested();
    assert_eq!(fresh.cells().len(), 16);
    assert!(fresh.cells().iter().all(|c| c.status == CellStatus::Untested), "a fresh matrix never claims a pass");
    assert!(fresh.cells().iter().all(|c| c.evidence.is_empty()));

    let mut matrix = HostReviewMatrix::all_untested();
    let earned = [
        (
            ReviewCapability::ManualConfirmation,
            "d05_05::restart_recovery_resumes_from_the_record_alone_across_a_skill_upgrade — the human sign-off settles the record",
        ),
        (
            ReviewCapability::AutomatedDetection,
            "d05_05::the_six_automated_checks_pass_on_a_clean_deliverable — the seeded defect is detected in the_checks_detect test",
        ),
        (ReviewCapability::AutomatedLocalRework, "d05_05::the_rework_loop_repairs_the_seeded_defect_in_one_round_and_passes"),
        (
            ReviewCapability::RestartRecovery,
            "d05_05::restart_recovery_resumes_from_the_record_alone_across_a_skill_upgrade — resumed from the record alone across v1.0.0 -> v2.0.0",
        ),
    ];
    for (capability, evidence) in earned {
        matrix.mark(ReviewHost::InProcessRustSdk, capability, CellStatus::Passed, evidence);
    }
    for capability in HostReviewMatrix::CAPABILITIES {
        assert_eq!(matrix.status_of(ReviewHost::InProcessRustSdk, capability), CellStatus::Passed);
        assert!(!matrix.evidence_of(ReviewHost::InProcessRustSdk, capability).is_empty(), "a pass names its evidence");
    }
    for host in [ReviewHost::ExternalAgentMcp, ReviewHost::BrowserViewer, ReviewHost::WindowsHost] {
        for capability in HostReviewMatrix::CAPABILITIES {
            assert_eq!(matrix.status_of(host, capability), CellStatus::Untested, "{host:?}/{capability:?} was never run and must stay untested (B6)");
            assert!(matrix.evidence_of(host, capability).is_empty());
        }
    }
    // The statuses travel inside the record unchanged, and a Failed is recorded as Failed.
    let json = serde_json::to_string(&matrix).expect("serialises");
    let back: HostReviewMatrix = serde_json::from_str(&json).expect("round-trips");
    assert_eq!(back, matrix);
    let mut failed = HostReviewMatrix::all_untested();
    failed.mark(ReviewHost::BrowserViewer, ReviewCapability::RestartRecovery, CellStatus::Failed, "the run crashed");
    assert_eq!(failed.status_of(ReviewHost::BrowserViewer, ReviewCapability::RestartRecovery), CellStatus::Failed);
    assert!(!failed.evidence_of(ReviewHost::BrowserViewer, ReviewCapability::RestartRecovery).is_empty());
}

// ---------------------------------------------------------------------------
// 9. Deterministic checks vs subjective material — strictly separate
// ---------------------------------------------------------------------------

/// Subjective notes and subjective issues never masquerade as automated results: the checks pass
/// on measurements alone, the notes are carried verbatim (never issues), an open subjective
/// blocking issue keeps the outcome from auto-passing, and the loop never repairs it — its
/// repair is offered, recorded as unused, and the session is untouched. A sign-off requirement
/// holds an otherwise clean deliverable at `PendingHumanSignoff` too.
#[test]
fn automated_checks_and_subjective_material_never_mix() {
    let (mut session, fx) = halo_session(true);
    let comp = comp_of(&fx);
    let records_dir = tempfile::tempdir().expect("dir");
    let policy = ExecutionPolicy { write_roots: vec![records_dir.path().to_path_buf()], ..Default::default() };
    let before_json = serde_json::from_str(&session.project.to_file_json().expect("json")).expect("value");
    let export_dir = records_dir.path().join("export");
    let expected = export_halo_frames(&session, comp, &export_dir, &policy);
    let spec = halo_review_spec(&fx);
    let audio = halo_audio_input();
    let notes = vec![
        SubjectiveNote::new(SubjectiveTopic::Pacing, comp, Some(30), "the opening breathes slowly".into(), "ana".into()),
        SubjectiveNote::new(SubjectiveTopic::Narrative, comp, None, "the arc lands".into(), "bo".into()),
        SubjectiveNote::new(SubjectiveTopic::IntentMatch, comp, Some(150), "the pulse matches the intent".into(), "ana".into()),
    ];
    let subjective = ReviewIssue::subjective(
        comp,
        30,
        None,
        "the whole shot".to_string(),
        "pacing".to_string(),
        "the opening feels dragged".into(),
        effectcraft_harness::review::Severity::Blocking,
    );

    let report = run_review(
        &session,
        &ReviewRun {
            spec: &spec,
            audio: Some(&audio),
            scope_before: Some(&before_json),
            allowed: Some(&scene_scope(&spec)),
            export: Some((&export_dir, &expected)),
            notes: &notes,
            subjective_issues: std::slice::from_ref(&subjective),
        },
    )
    .expect("the review runs");

    // All six checks ran and passed on measurements — the subjective material touched none.
    for id in CheckId::ALL {
        let check = report.check(id).expect("check");
        assert_eq!(check.status, CheckStatus::Passed, "{id:?}: {}", check.detail);
        assert!(check.issues.iter().all(|i| i.origin == IssueOrigin::Automated), "{id:?} filed a non-automated issue");
    }
    // The notes are notes: carried verbatim, never check results, never issues.
    assert_eq!(report.notes, notes);
    let subjective_in_report = report.issues.iter().filter(|i| i.origin == IssueOrigin::Subjective).count();
    assert_eq!(subjective_in_report, 1, "the filed subjective issue is carried, distinctly");
    // The open blocking list holds exactly the subjective issue: the human decides.
    let open = report.open_blocking();
    assert_eq!(open.len(), 1);
    assert_eq!(open[0].origin, IssueOrigin::Subjective);
    assert_eq!(open[0].id, subjective.id);

    // The loop never repairs a subjective issue.
    let (_dir, lock) = locked_rework_skill();
    let task = halo_task(comp, LayerId::new(fx.halo_a.0), records_dir.path());
    let repairs = vec![repair(&subjective.id, "req-subj", 1.0, &halo_target(&fx))];
    let before = session_state(&session);
    let ctx = ReworkContext {
        task: &task,
        policy: &policy,
        lock: &lock,
        run: ReviewRun {
            spec: &spec,
            audio: Some(&audio),
            scope_before: None,
            allowed: Some(&task.scope),
            export: Some((&export_dir, &expected)),
            notes: &notes,
            subjective_issues: std::slice::from_ref(&subjective),
        },
        budget: ReworkBudget { max_rounds: 2, max_operations: 4, max_elapsed_ms: 120_000 },
        baseline_epoch: session.project_epoch,
        baseline_revision: Revision::new(session.revision),
        requires_human_signoff: false,
    };
    let loop_report = run_rework_loop(&mut session, &ctx, &repairs).expect("the loop runs");
    assert_eq!(loop_report.outcome, ReviewOutcome::PendingHumanSignoff, "a subjective issue is the human's to decide");
    assert!(loop_report.rounds.is_empty(), "no round ever ran for the subjective issue");
    assert_eq!(loop_report.unused_repairs, vec!["req-subj".to_string()], "the offered repair never ran");
    assert_eq!(session_state(&session), before, "the session was untouched");

    // And a sign-off requirement holds an otherwise clean, fully passed deliverable pending.
    let ctx = ReworkContext {
        task: &task,
        policy: &policy,
        lock: &lock,
        run: ReviewRun {
            spec: &spec,
            audio: Some(&audio),
            scope_before: None,
            allowed: Some(&task.scope),
            export: Some((&export_dir, &expected)),
            notes: &[],
            subjective_issues: &[],
        },
        budget: ReworkBudget { max_rounds: 2, max_operations: 4, max_elapsed_ms: 120_000 },
        baseline_epoch: session.project_epoch,
        baseline_revision: Revision::new(session.revision),
        requires_human_signoff: true,
    };
    let loop_report = run_rework_loop(&mut session, &ctx, &[]).expect("the loop runs");
    assert_eq!(loop_report.outcome, ReviewOutcome::PendingHumanSignoff);
    assert!(loop_report.final_report.all_passed(), "the automated side is fully passed");
}

// ---------------------------------------------------------------------------
// 10. The detection sides: framing, duration and audio sync violations
// ---------------------------------------------------------------------------

/// The checks really detect: a promised region the target leaves is a per-frame framing
/// violation; a wrong duration or frame-rate promise fails the timebase check naming the field;
/// a marker one frame off, a truncated track and a swapped fingerprint each fail the sync check
/// with the pinpointed reason.
#[test]
fn framing_duration_and_audio_checks_detect_real_violations() {
    let (session, fx) = halo_session(true);
    let mut spec = halo_review_spec(&fx);
    let audio = halo_audio_input();
    let run_with = |spec: &ReviewSpec| -> effectcraft_harness::review::ReviewReport {
        let run = ReviewRun { spec, audio: Some(&audio), scope_before: None, allowed: None, export: None, notes: &[], subjective_issues: &[] };
        run_review(&session, &run).expect("the review runs")
    };

    // The clean scene passes.
    let report = run_with(&spec);
    assert_eq!(report.check(CheckId::TargetAccuracy).expect("accuracy").status, CheckStatus::Passed);
    assert_eq!(report.check(CheckId::FramingBounds).expect("framing").status, CheckStatus::Passed);
    assert_eq!(report.check(CheckId::AudioVideoSync).expect("sync").status, CheckStatus::Passed);
    assert_eq!(report.check(CheckId::DurationTimebase).expect("duration").status, CheckStatus::Passed);

    // (3) A promised region the target leaves: one pinpointed violation per control frame.
    spec.target.bounds = Some(BoundingBox { x0: 800, y0: 100, x1: 1200, y1: 600 });
    let report = run_with(&spec);
    let framing = report.check(CheckId::FramingBounds).expect("framing");
    assert_eq!(framing.status, CheckStatus::Failed, "{}", framing.detail);
    let mut frames: Vec<i64> = framing.issues.iter().map(|i| i.frame).collect();
    frames.sort();
    assert_eq!(frames, vec![126, 150]);
    assert!(framing.issues.iter().all(|i| i.property == "framing" && i.layer == Some(spec.target.layer) && i.origin == IssueOrigin::Automated));

    // (1) A wrong duration promise, then a wrong frame-rate promise.
    spec.target.bounds = None;
    spec.timing.frames = 200;
    let report = run_with(&spec);
    let duration = report.check(CheckId::DurationTimebase).expect("duration");
    assert_eq!(duration.status, CheckStatus::Failed);
    assert!(duration.issues.iter().any(|i| i.property == "composition/duration" && i.description.contains("200")), "{:?}", duration.issues);

    spec.timing.frames = 240;
    spec.timing.frame_rate = FrameRate::FPS_24;
    let report = run_with(&spec);
    let duration = report.check(CheckId::DurationTimebase).expect("duration");
    assert_eq!(duration.status, CheckStatus::Failed);
    assert!(duration.issues.iter().any(|i| i.property == "composition/frame_rate"));

    // (2) Audio sync: a marker one frame off, a truncated track, a swapped fingerprint.
    spec.timing.frame_rate = FrameRate::FPS_30;
    let mut sync_spec = spec.clone();
    sync_spec.audio.as_mut().expect("the audio expectation").markers[0].frame = 31;
    let report = run_with(&sync_spec);
    let sync = report.check(CheckId::AudioVideoSync).expect("sync");
    assert_eq!(sync.status, CheckStatus::Failed);
    assert!(sync.issues.iter().any(|i| i.frame == 31 && i.description.contains("not detected")), "{:?}", sync.issues);
    assert!(sync.issues.iter().any(|i| i.description.contains("unexpected")), "the frame-30 marker is now unexpected: {:?}", sync.issues);

    let mut truncated = audio.clone();
    truncated.samples.truncate(380_000 * 2); // 7.9167 s against the video's 8 s.
    let run_truncated = || {
        let run = ReviewRun { spec: &spec, audio: Some(&truncated), scope_before: None, allowed: None, export: None, notes: &[], subjective_issues: &[] };
        run_review(&session, &run).expect("the review runs")
    };
    let report = run_truncated();
    let sync = report.check(CheckId::AudioVideoSync).expect("sync");
    assert_eq!(sync.status, CheckStatus::Failed);
    assert!(sync.issues.iter().any(|i| i.property == "audio/sync"), "{:?}", sync.issues);

    let mut swapped = audio.clone();
    swapped.fingerprint = content_digest(b"different media");
    let run_swapped = || {
        let run = ReviewRun { spec: &spec, audio: Some(&swapped), scope_before: None, allowed: None, export: None, notes: &[], subjective_issues: &[] };
        run_review(&session, &run).expect("the review runs")
    };
    let report = run_swapped();
    let sync = report.check(CheckId::AudioVideoSync).expect("sync");
    assert_eq!(sync.status, CheckStatus::Failed);
    assert!(sync.issues.iter().any(|i| i.property == "audio/media"), "the swapped media is refused as stale");
}

// ---------------------------------------------------------------------------
// 11. Export completeness: real files, decoded count & dimensions
// ---------------------------------------------------------------------------

/// Export completeness meets the export the way a consumer does — from the files on disk: the
/// harness frame-export writes real rendered PNGs inside the write roots (outside refuses and
/// writes nothing); a missing file, an undecodable file and a wrongly sized file are each
/// detected; and the engine's real export pipeline (the host-wired Render Queue encoder) writes
/// all 240 frames, which the same check verifies by decoding every one.
#[test]
fn export_completeness_verifies_real_files_and_detects_gaps() {
    let (session, fx) = halo_session(false);
    let comp = comp_of(&fx);
    let dir = tempfile::tempdir().expect("dir");
    let policy = ExecutionPolicy { write_roots: vec![dir.path().to_path_buf()], ..Default::default() };

    // The harness frame-export path: real rendered frames as real PNG files inside the roots.
    let frames = write_frame_pngs(&session, comp, &[0, 126, 150, 239], &dir.path().join("harness"), &policy).expect("writes");
    assert_eq!(frames.frames.len(), 4);
    assert!(frames.frames.iter().all(|f| f.bytes > 0 && f.path.is_file()), "every file is real on disk");
    let expectation = ExportExpectation { frames: 4, width: 1920, height: 1080 };
    let check = check_export_completeness(&dir.path().join("harness"), &expectation, comp).expect("check");
    assert_eq!(check.status, CheckStatus::Passed, "{}", check.detail);

    // An export outside the write roots writes nothing — with roots or without.
    let elsewhere = tempfile::tempdir().expect("elsewhere");
    let outside = elsewhere.path().join("frames");
    let err = write_frame_pngs(&session, comp, &[0], &outside, &policy).expect_err("outside the roots");
    assert!(matches!(err, effectcraft_harness::review::ReviewError::WriteOutsideRoots { .. }), "got {err:?}");
    assert!(!outside.exists(), "nothing was created outside the roots");
    let err = write_frame_pngs(&session, comp, &[0], &dir.path().join("no-roots"), &ExecutionPolicy::default()).expect_err("no roots");
    assert!(matches!(err, effectcraft_harness::review::ReviewError::WriteOutsideRoots { .. }));

    // The gaps: a missing file, an undecodable file, a wrongly sized file.
    let truncated_dir = dir.path().join("truncated");
    write_frame_pngs(&session, comp, &[0, 1, 2], &truncated_dir, &policy).expect("writes");
    std::fs::remove_file(truncated_dir.join("frame_0002.png")).expect("remove");
    let check = check_export_completeness(&truncated_dir, &ExportExpectation { frames: 3, width: 1920, height: 1080 }, comp).expect("check");
    assert_eq!(check.status, CheckStatus::Failed);
    assert!(check.issues.iter().any(|i| i.property == "export/completeness" && i.description.contains("2 frame file")), "{:?}", check.issues);

    let corrupt_dir = dir.path().join("corrupt");
    write_frame_pngs(&session, comp, &[0, 1], &corrupt_dir, &policy).expect("writes");
    std::fs::write(corrupt_dir.join("frame_0001.png"), b"not a png at all").expect("corrupt");
    let check = check_export_completeness(&corrupt_dir, &ExportExpectation { frames: 2, width: 1920, height: 1080 }, comp).expect("check");
    assert_eq!(check.status, CheckStatus::Failed);
    assert!(check.issues.iter().any(|i| i.property == "export/decodable"));

    let small_dir = dir.path().join("small");
    write_frame_pngs(&session, comp, &[0], &small_dir, &policy).expect("writes");
    let small = image::RgbaImage::from_raw(16, 16, vec![0u8; 16 * 16 * 4]).expect("image");
    small.save(small_dir.join("frame_0000.png")).expect("the 16x16 overwrite");
    let check = check_export_completeness(&small_dir, &ExportExpectation { frames: 1, width: 1920, height: 1080 }, comp).expect("check");
    assert_eq!(check.status, CheckStatus::Failed);
    assert!(check.issues.iter().any(|i| i.property == "export/dimensions"));

    // The engine's real export pipeline: the host-wired encoder writes all 240 frames of the
    // deliverable, and the same completeness check meets them from disk.
    let seq_dir = dir.path().join("engine-seq");
    std::fs::create_dir_all(&seq_dir).expect("dir");
    let mut exporting = Session::default();
    exporting.replace_project(fx.project.clone(), None);
    exporting.confine(Confinement::new(&[], &[dir.path().to_path_buf()]).expect("confinement"));
    exporting.exporter = Some(Arc::new(effectcraft_host::FileExporter::default()));
    let request = effectcraft_engine::sdk::ExportRequest {
        path: seq_dir.join("shot_[0000].png").to_string_lossy().into_owned(),
        format: "png".to_string(),
        audio: false,
        comp: Some(comp),
    };
    let report = exporting.sdk().export(&request).expect("the engine exports");
    assert_eq!(report.frames, 240, "the engine rendered and wrote every frame");
    assert_eq!((report.width, report.height), (1920, 1080));
    let verification = verify_export_dir(&seq_dir).expect("verify");
    assert_eq!(verification.files.len(), 240, "every frame is a real file on disk");
    assert!(verification.unreadable.is_empty(), "{:?}", verification.unreadable);
    let check = check_export_completeness(&seq_dir, &ExportExpectation { frames: 240, width: 1920, height: 1080 }, comp).expect("check");
    assert_eq!(check.status, CheckStatus::Passed, "{}", check.detail);
}

// ---------------------------------------------------------------------------
// 12. The kinetic text scene: frame-to-frame motion, centroid and luma
// ---------------------------------------------------------------------------

/// The animated kinetic-text scene verifies the frame-to-frame motion relation (the glyph
/// centroid tracks the position keys within the motion tolerance), the absolute centroid against
/// the measured baseline-anchor offset, the promised luma band (white glyphs) and the fade-in
/// coverage growth — all from real rendered pixels, with the session untouched.
#[test]
fn the_kinetic_text_scene_verifies_frame_to_frame_motion_centroid_and_luma() {
    let (session, kf) = kinetic_session();
    // The renderer's baseline anchor for this text setup, measured once from the fixture: the
    // glyph centroid sits ≈3.6 px left and ≈18.2 px above the layer position.
    let spec = kinetic_review_spec(&kf, [-3.6, -18.2]);
    let before = session_state(&session);
    let report =
        run_review(&session, &ReviewRun { spec: &spec, audio: None, scope_before: None, allowed: None, export: None, notes: &[], subjective_issues: &[] })
            .expect("the review runs");

    assert_eq!(report.check(CheckId::DurationTimebase).expect("duration").status, CheckStatus::Passed);
    assert_eq!(report.check(CheckId::FramingBounds).expect("framing").status, CheckStatus::Passed);
    let accuracy = report.check(CheckId::TargetAccuracy).expect("accuracy");
    assert_eq!(accuracy.status, CheckStatus::Passed, "{}", accuracy.detail);

    // The real measurements, per control frame.
    let mut by_frame = std::collections::BTreeMap::new();
    for frame in [25i64, 40, 59] {
        let m = accuracy.measurements.iter().find(|m| m.name == format!("frame_{frame}")).unwrap_or_else(|| panic!("frame {frame} is measured"));
        let cx = m.value["centroid"][0].as_f64().expect("centroid x");
        let cy = m.value["centroid"][1].as_f64().expect("centroid y");
        let luma = m.value["luma"].as_f64().expect("luma");
        assert!((0.8..=1.0).contains(&luma), "the glyphs are white: {luma}");
        // The absolute centroid holds at the position plus the measured anchor offset.
        assert!((cx - (expected_position_x(&session, &kf, frame) - 3.6)).abs() <= 2.5, "frame {frame}: cx {cx}");
        assert!((cy - (90.0 - 18.2)).abs() <= 2.5, "frame {frame}: cy {cy}");
        by_frame.insert(frame, cx);
    }
    // The motion relation: the centroid strictly tracks the position across frames, and the
    // frame-to-frame deltas agree within the motion tolerance.
    assert!(by_frame[&25] < by_frame[&40] && by_frame[&40] < by_frame[&59], "the title moves: {by_frame:?}");
    for (a, b) in [(25i64, 40i64), (40, 59)] {
        let delta_pos = expected_position_x(&session, &kf, b) - expected_position_x(&session, &kf, a);
        let delta_centroid = by_frame[&b] - by_frame[&a];
        assert!((delta_centroid - delta_pos).abs() <= 3.5, "frames {a}->{b}: centroid moved {delta_centroid}, position moved {delta_pos}");
    }
    // The fade-in really grew the coverage.
    let growth = accuracy.measurements.iter().find(|m| m.name == "coverage_growth").expect("the growth is measured");
    assert!(growth.value["to_coverage"].as_f64().expect("to") > growth.value["from_coverage"].as_f64().expect("from"));
    assert_eq!(session_state(&session), before, "the review mutated nothing");
}

/// The layer position's x at one comp frame, straight from the property tree.
fn expected_position_x(session: &Session, kf: &KineticFixture, frame: i64) -> f64 {
    let fps = FrameRate::FPS_30;
    let doc = session.project.comp(ItemId(kf.comp_item.0)).expect("the comp");
    let layer = doc.layer(effectcraft_project::LayerId(kf.layer.0)).expect("the layer");
    let tick = fps.tick_of(frame);
    let value = layer.props.find(kf.position_uid).map(|p| p.value_at(layer.layer_time(tick))).expect("the position property");
    match value {
        KeyValue::Vec3(v) => v[0],
        other => panic!("unexpected position {other:?}"),
    }
}
