//! The typed in-process SDK (D01-04/D01-05, docs/native-sdk.zh-CN.md §3–4): one plan in, one
//! native transaction out with zero legacy command dispatches; previews that publish nothing and
//! hand out single-use `PlanRef`s; receipts that dedup by request id; typed errors for every
//! refusal; and the session's confinement enforced on the native path.

use std::sync::Arc;

use effectcraft_contracts::error::ErrorCode;
use effectcraft_contracts::ids::{CompId, InstancePath, InstanceStep, LayerId, PropertyUid, RequestId, Revision, SessionId};
use effectcraft_contracts::ops::{ChannelMask, EditPlan, KeyInterp, KeyWrite, Operation, Target};
use effectcraft_contracts::receipt::EditStatus;
use effectcraft_contracts::refs::CapabilityId;
use effectcraft_contracts::time::{CompFrame, CompFrameRange, LayerTick};
use effectcraft_keyframe::Value;
use effectcraft_project::{Comp, ItemKind, LayerSource, Solid, build};
use effectcraft_time::{FrameRate, Tick};
use serde_json::json;

use crate::Session;
use crate::sdk::{MAX_PREPARED_PLANS, SDK_API_VERSION};

/// A session with a 240-frame comp and one solid layer carrying Transform/Scale, and the typed
/// target of that scale property.
fn session_with_scale() -> (Session, Target) {
    let mut s = Session::default();
    let comp = Comp::new(1920, 1080, FrameRate::FPS_30, FrameRate::FPS_30.tick_of(240));
    let mut project = std::sync::Arc::unwrap_or_clone(s.project.clone());
    let cid = project.add_item("Main", effectcraft_color::Label::Sandstone, None, ItemKind::Comp(comp.clone().into()));
    let sid = project.add_item(
        "Red Solid",
        effectcraft_color::Label::Red,
        None,
        ItemKind::Solid(Solid { color: [1.0, 0.0, 0.0], width: 1920, height: 1080, pixel_aspect: 1.0 }),
    );
    let layer = build::layer(&mut project, &comp, "Halo", LayerSource::Solid { item: sid }, (1920, 1080), None);
    let lid = layer.id;
    let uid = layer.props.sub("transform").and_then(|g| g.get("scale")).expect("Transform/Scale").uid;
    project.comp_mut(cid).expect("comp").layers.push(layer);
    s.project = std::sync::Arc::new(project);
    s.bump();
    (s, Target::new(CompId::new(cid.0), LayerId::new(lid.0), PropertyUid::new(uid)))
}

/// The target's property.
fn prop_of<'a>(s: &'a Session, target: &Target) -> &'a effectcraft_project::Property {
    s.project
        .comp(effectcraft_project::ItemId(target.comp.get()))
        .and_then(|c| c.layer(effectcraft_project::LayerId(target.layer.get())))
        .and_then(|l| l.props.find(target.property.get()))
        .expect("Transform/Scale")
}

/// A multiply plan `[120, 180)` on the target, claiming the session's current revision.
fn multiply_plan(s: &Session, target: &Target, request: &str, factor: f64) -> EditPlan {
    EditPlan {
        request_id: RequestId::new(request),
        target: target.clone(),
        expected_revision: Revision::new(s.revision),
        operations: vec![Operation::Multiply { range: CompFrameRange::new(120, 180).expect("range"), channels: ChannelMask::XY, factor, overwrite: false }],
    }
}

/// An expression host that answers with the keyed value: it proves the snapshot consults the
/// host, nothing more.
struct IdentityExpr;
impl crate::render::ExprHost for IdentityExpr {
    fn eval(
        &self,
        _ctx: &crate::render::EvalCtx,
        _layer: &effectcraft_project::Layer,
        _prop: &effectcraft_project::Property,
        value: &Value,
    ) -> Result<Value, String> {
        Ok(value.clone())
    }
}

/// Attach (or clear) the target's expression.
fn set_expression(s: &mut Session, target: &Target, expr: Option<effectcraft_project::Expression>) {
    let p = Arc::make_mut(&mut s.project);
    let comp = p.comp_mut(effectcraft_project::ItemId(target.comp.get())).expect("comp");
    let layer = comp.layer_mut(effectcraft_project::LayerId(target.layer.get())).expect("layer");
    layer.props.find_mut(target.property.get()).expect("property").expr = expr;
}

/// A static-only property on the target's transform group, and its target.
fn add_static_property(s: &mut Session, target: &Target) -> Target {
    let p = Arc::make_mut(&mut s.project);
    let uid = p.next_id;
    p.next_id += 1;
    let mut pr = effectcraft_project::Property::new(uid, "lockedValue", "Locked", Value::Scalar(1.0));
    pr.static_only = true;
    let comp = p.comp_mut(effectcraft_project::ItemId(target.comp.get())).expect("comp");
    let layer = comp.layer_mut(effectcraft_project::LayerId(target.layer.get())).expect("layer");
    layer.props.sub_mut("transform").expect("transform").children.push(effectcraft_project::Node::Prop(pr));
    Target::new(target.comp, target.layer, PropertyUid::new(uid))
}

/// S02 on the typed path: one fluent plan, one native transaction — one revision bump, one
/// history step, one `ProjectChanged`, one receipt — and the journal stays empty (zero legacy
/// command dispatches, no serialized command strings anywhere).
#[test]
fn a_typed_edit_commits_one_transaction_without_dispatching_commands() {
    let (mut s, target) = session_with_scale();
    let revision = s.revision;
    let history = s.history.undo.len();
    let journal = s.journal.len();
    let receipt = s
        .sdk()
        .edit()
        .request(RequestId::new("req-typed-1"))
        .target(target.clone())
        .multiply(CompFrameRange::new(120, 180).expect("range"), ChannelMask::XY, 1.2, false)
        .commit()
        .expect("commit");
    assert_eq!(receipt.status, EditStatus::Applied);
    assert_eq!(receipt.request_id, RequestId::new("req-typed-1"));
    assert_eq!(receipt.before, Revision::new(revision));
    assert_eq!(receipt.after, Revision::new(revision + 1));
    assert_eq!(s.revision, revision + 1, "one version bump");
    assert_eq!(s.history.undo.len(), history + 1, "one history step");
    assert_eq!(s.journal.len(), journal, "zero legacy command dispatches");
    let events: Vec<_> = s.drain_events().into_iter().filter(|e| matches!(e, crate::Event::ProjectChanged { revision } if *revision == s.revision)).collect();
    assert_eq!(events.len(), 1, "one ProjectChanged");
    // The modifier is in the project with composition-tick bounds and the XY mask only.
    let modifier = &prop_of(&s, &target).modifiers[0];
    assert_eq!(modifier.start, FrameRate::FPS_30.tick_of(120));
    assert_eq!(modifier.end, FrameRate::FPS_30.tick_of(180));
    assert_eq!(modifier.channels, effectcraft_project::IntervalModifier::XY);
    assert_eq!(modifier.factor, 1.2);
    // The receipt names the published change and how to undo the whole step.
    assert_eq!(receipt.changes.len(), 1);
    assert_eq!(receipt.changes[0].target, target);
    assert_eq!(receipt.changes[0].operations, 1);
    assert_eq!(receipt.undo.expect("undo reference").label, "SDK Edit");
    // A repeat of the same request with the same intent answers the original receipt.
    let retry = s
        .sdk()
        .edit()
        .request(RequestId::new("req-typed-1"))
        .target(target.clone())
        .multiply(CompFrameRange::new(120, 180).expect("range"), ChannelMask::XY, 1.2, false)
        .commit()
        .expect("retry");
    assert_eq!((retry.before, retry.after), (receipt.before, receipt.after));
    assert_eq!(s.revision, revision + 1, "the retry published nothing");
    assert_eq!(prop_of(&s, &target).modifiers.len(), 1, "the modifier never stacked");
}

/// S02 operation B on the typed path: 60 specified keys in one grouped write, one transaction.
#[test]
fn sixty_keys_commit_in_one_transaction() {
    let (mut s, target) = session_with_scale();
    let history = s.history.undo.len();
    let keys = effectcraft_contracts::samples::benchmark_keys(60);
    assert_eq!(keys.len(), 60);
    let receipt = s.sdk().edit().request(RequestId::new("req-60")).target(target.clone()).write_keys(keys, false).commit().expect("commit");
    assert_eq!(receipt.status, EditStatus::Applied);
    assert_eq!(receipt.changes[0].keys_written, 60);
    assert_eq!(receipt.changes[0].operations, 1, "one grouped write is one operation");
    assert_eq!(s.history.undo.len(), history + 1, "one history step");
    assert_eq!(s.journal.len(), 0, "zero command dispatches");
    let prop = prop_of(&s, &target);
    assert_eq!(prop.keys.len(), 60);
    assert_eq!(prop.keys[0].time, Tick(60 * 8_467_200_000), "the benchmark's first key time");
    assert_eq!(prop.keys[59].time, Tick(119 * 8_467_200_000), "the benchmark's last key time");
    assert_eq!(prop.keys[0].value, Value::Vec3([101.0, 102.0, 100.0]), "the benchmark's first value");
}

/// A preview is a dry run — the committed project, revision, history, journal, receipts and
/// derived queues are untouched — and its `PlanRef` is single-use.
#[test]
fn preview_is_a_dry_run_and_its_ref_is_single_use() {
    let (mut s, target) = session_with_scale();
    let edit_plan = multiply_plan(&s, &target, "req-preview", 1.2);
    let rev = s.revision;
    let hist = s.history.undo.len();
    let committed = s.project.clone();
    let journal = s.journal.len();
    let receipts = s.sdk_receipts.len();
    let preview = s.sdk().preview(&edit_plan).expect("preview");
    assert!(Arc::ptr_eq(&s.project, &committed), "the committed project is untouched");
    assert_eq!(s.revision, rev, "a preview never bumps the revision");
    assert_eq!(s.history.undo.len(), hist, "a preview records no undo step");
    assert_eq!(s.journal.len(), journal, "a preview dispatches no command");
    assert_eq!(s.sdk_receipts.len(), receipts, "a preview stores no receipt");
    assert!(s.warp_pending.is_empty() && s.camera_pending.is_empty() && s.roto_pending.is_empty(), "a preview queues no todo");
    // The reference binds session, generation and baseline; the report carries the differences.
    assert_eq!(preview.plan.session, s.session_id);
    assert_eq!(preview.plan.epoch, s.project_epoch);
    assert_eq!(preview.baseline, Revision::new(rev));
    assert_eq!(preview.target, target);
    assert_eq!(preview.changes.len(), 1);
    assert_eq!(preview.changes[0].operation, 0);
    assert!(!preview.changes[0].samples.is_empty());
    assert!(preview.affected.as_ref().is_some_and(|r| r.len() == 1 && r[0].len() == 60), "the interval plan bounds its impact");
    // S03's boundary probes: the frame before the range keeps its value; inside, XY scales and
    // Z (outside the channel mask) does not.
    let before_start = preview.control_frames.iter().find(|f| f.frame == CompFrame(119)).expect("probe before the range");
    assert_eq!(before_start.before, before_start.after, "the frame before the range is untouched");
    let at_start = preview.control_frames.iter().find(|f| f.frame == CompFrame(120)).expect("probe at the range start");
    let (b, a) = (at_start.before.clone().expect("before value"), at_start.after.clone().expect("after value"));
    let (bc, ac) = (b.components(), a.components());
    assert!((ac[0] - bc[0] * 1.2).abs() < 1e-9 && (ac[1] - bc[1] * 1.2).abs() < 1e-9, "XY scales by 1.2 inside the range");
    assert!((ac[2] - bc[2]).abs() < 1e-9, "Z keeps its value outside the channel mask");
    // Commit consumes the reference: one transaction, then a second commit is refused.
    let receipt = s.sdk().commit_preview(&preview.plan).expect("commit");
    assert_eq!(receipt.status, EditStatus::Applied);
    assert_eq!(s.revision, rev + 1);
    assert_eq!(s.journal.len(), journal, "the commit dispatched no command");
    let err = s.sdk().commit_preview(&preview.plan).expect_err("single use");
    assert_eq!(err.code, ErrorCode::StalePlan);
    assert_eq!(s.revision, rev + 1, "the refused commit published nothing");
    assert_eq!(prop_of(&s, &target).modifiers.len(), 1);
}

/// A prepared plan expires when the project moves on: the baseline check refuses the commit and
/// names the revision to rebase on.
#[test]
fn a_prepared_plan_goes_stale_when_the_project_moves_on() {
    let (mut s, target) = session_with_scale();
    let edit_plan = multiply_plan(&s, &target, "req-stale", 1.2);
    let preview = s.sdk().preview(&edit_plan).expect("preview");
    // An unrelated real edit moves the project on.
    s.sdk().edit().target(target.clone()).multiply(CompFrameRange::new(0, 10).expect("range"), ChannelMask::Z, 1.5, false).commit().expect("unrelated edit");
    let err = s.sdk().commit_preview(&preview.plan).expect_err("stale");
    assert_eq!(err.code, ErrorCode::StalePlan);
    assert_eq!(err.current, Some(Revision::new(s.revision)), "the error names the revision to rebase on");
    assert_eq!(prop_of(&s, &target).modifiers.len(), 1, "only the unrelated edit's modifier is in the project");
    // The spent reference stays refused.
    assert_eq!(s.sdk().commit_preview(&preview.plan).expect_err("still stale").code, ErrorCode::StalePlan);
}

/// Replacing the project advances its generation: a prepared plan of the earlier generation is
/// refused with `WrongEpoch`, and so is a reference forged for another session.
#[test]
fn project_replacement_and_foreign_sessions_invalidate_prepared_plans() {
    let (mut s, target) = session_with_scale();
    let edit_plan = multiply_plan(&s, &target, "req-epoch", 1.2);
    let preview = s.sdk().preview(&edit_plan).expect("preview");
    let epoch = s.project_epoch;
    // A reference forged for another session is refused before anything else.
    let mut forged = preview.plan.clone();
    forged.session = SessionId::new("another-session");
    let err = s.sdk().commit_preview(&forged).expect_err("wrong session");
    assert_eq!(err.code, ErrorCode::WrongEpoch);
    s.replace_project(effectcraft_project::Project::default(), None);
    assert_eq!(s.project_epoch.get(), epoch.get() + 1, "the generation advanced");
    let err = s.sdk().commit_preview(&preview.plan).expect_err("replaced");
    assert_eq!(err.code, ErrorCode::WrongEpoch, "the reference names the earlier generation");
    // The new project holds no trace of the old plan.
    assert!(s.sdk_receipts.is_empty(), "receipts never answer for another project");
    assert!(s.sdk_plans.is_empty(), "prepared plans of the closed project do not linger");
}

/// D01-05 regression: the session/generation binding is validated before the plan lookup, so a
/// reference from another *real* session — or from an earlier generation after a project
/// replacement cleared the prepared-plan store — answers the precise `WrongEpoch` refusal instead
/// of a generic "unknown plan".
#[test]
fn commit_preview_validates_session_and_epoch_before_the_plan_lookup() {
    let (mut s1, target) = session_with_scale();
    let edit_plan = multiply_plan(&s1, &target, "req-cross", 1.2);
    let preview = s1.sdk().preview(&edit_plan).expect("preview");
    // A distinct session holding the same comp setup: the reference names `s1`, so this commit is
    // refused as the wrong session even though the project looks identical.
    let mut s2 = Session { project: s1.project.clone(), ..Session::default() };
    assert_ne!(s2.session_id, s1.session_id);
    let err = s2.sdk().commit_preview(&preview.plan).expect_err("another session");
    assert_eq!(err.code, ErrorCode::WrongEpoch, "a foreign reference is refused before the plan lookup");
    // After the replacement the prepared plan is gone from the store, but the reference's epoch
    // check still answers the precise `WrongEpoch` — not "unknown, expired or committed".
    s1.replace_project(effectcraft_project::Project::default(), None);
    assert!(s1.sdk_plans.is_empty(), "the replacement drops the old prepared plan");
    let err = s1.sdk().commit_preview(&preview.plan).expect_err("earlier generation");
    assert_eq!(err.code, ErrorCode::WrongEpoch, "the epoch check precedes the plan lookup");
}

/// D01-05 regression: a plan whose baseline moved on is refused at preview time with
/// `VersionConflict` instead of minting a doomed `PlanRef`; the prepared-plan store is unchanged.
#[test]
fn preview_refuses_a_stale_baseline() {
    let (mut s, target) = session_with_scale();
    let edit_plan = multiply_plan(&s, &target, "req-stale-preview", 1.2);
    // An unrelated edit moves the revision past the plan's baseline.
    s.sdk().edit().target(target.clone()).multiply(CompFrameRange::new(0, 10).expect("range"), ChannelMask::Z, 1.5, false).commit().expect("unrelated edit");
    let plans = s.sdk_plans.len();
    let err = s.sdk().preview(&edit_plan).expect_err("stale baseline");
    assert_eq!(err.code, ErrorCode::VersionConflict);
    assert_eq!(err.current, Some(Revision::new(s.revision)), "the error names the revision to re-read");
    assert!(err.nothing_published);
    assert_eq!(s.sdk_plans.len(), plans, "the refusal mints no prepared plan");
    // The same plan re-based on the current revision previews fine.
    let fresh = multiply_plan(&s, &target, "req-stale-preview", 1.2);
    assert!(s.sdk().preview(&fresh).is_ok());
    assert_eq!(s.sdk_plans.len(), plans + 1);
}

/// Undo and redo round-trip the typed edit (modifiers and keys come back whole), and an empty
/// stack is a typed refusal, not a silent success.
#[test]
fn undo_and_redo_round_trip_the_typed_edit() {
    let (mut s, target) = session_with_scale();
    let receipt = s
        .sdk()
        .edit()
        .request(RequestId::new("req-undo"))
        .target(target.clone())
        .multiply(CompFrameRange::new(120, 180).expect("range"), ChannelMask::XY, 1.2, false)
        .commit()
        .expect("commit");
    let after = receipt.after;
    let undone = s.sdk().undo().expect("undo");
    assert!(prop_of(&s, &target).modifiers.is_empty(), "the undo removed the modifier");
    assert_eq!(undone.get(), after.get() + 1, "the undo bumps the revision once");
    let redone = s.sdk().redo().expect("redo");
    assert_eq!(prop_of(&s, &target).modifiers.len(), 1, "the redo restored the modifier");
    assert!(redone.get() > undone.get());
    assert_eq!(receipt.undo.expect("undo reference").label, "SDK Edit");
    let mut fresh = Session::default();
    let err = fresh.sdk().undo().expect_err("nothing to undo");
    assert_eq!(err.code, ErrorCode::InsufficientResources);
    assert!(err.nothing_published);
    let err = fresh.sdk().redo().expect_err("nothing to redo");
    assert_eq!(err.code, ErrorCode::InsufficientResources);
}

/// S05 dedup on the typed path: the same request id with the same intent answers the original
/// receipt (never re-applies, never redoes after an undo); a different intent under it is
/// refused; and the `sdk.edit` command dedups on the same store.
#[test]
fn a_repeated_request_id_returns_the_original_receipt() {
    let (mut s, target) = session_with_scale();
    let r1 = s
        .sdk()
        .edit()
        .request(RequestId::new("req-dup"))
        .target(target.clone())
        .multiply(CompFrameRange::new(120, 180).expect("range"), ChannelMask::XY, 1.2, false)
        .commit()
        .expect("first");
    assert_eq!(r1.status, EditStatus::Applied);
    // Same request id, same intent: the original receipt, nothing published again.
    let r2 = s
        .sdk()
        .edit()
        .request(RequestId::new("req-dup"))
        .target(target.clone())
        .multiply(CompFrameRange::new(120, 180).expect("range"), ChannelMask::XY, 1.2, false)
        .commit()
        .expect("retry");
    assert_eq!((r2.before, r2.after), (r1.before, r1.after));
    assert_eq!(s.revision, r1.after.get(), "the retry published nothing");
    assert_eq!(prop_of(&s, &target).modifiers.len(), 1, "the multiply applied exactly once");
    // Same request id, different intent: refused.
    let err = s
        .sdk()
        .edit()
        .request(RequestId::new("req-dup"))
        .target(target.clone())
        .multiply(CompFrameRange::new(120, 180).expect("range"), ChannelMask::XY, 1.1, false)
        .commit()
        .expect_err("conflict");
    assert_eq!(err.code, ErrorCode::RequestConflict);
    // After an undo, the retry still answers the original receipt and never redoes.
    assert!(s.undo());
    let r3 = s
        .sdk()
        .edit()
        .request(RequestId::new("req-dup"))
        .target(target.clone())
        .multiply(CompFrameRange::new(120, 180).expect("range"), ChannelMask::XY, 1.2, false)
        .commit()
        .expect("retry after undo");
    assert_eq!((r3.before, r3.after), (r1.before, r1.after));
    assert!(prop_of(&s, &target).modifiers.is_empty(), "the retry after an undo does not redo");
    // Cross-surface: the `sdk.edit` command answers the same stored receipt.
    let cmd = s
        .execute(
            "sdk.edit",
            json!({
                "comp": target.comp.get(), "layer": target.layer.get(), "prop": target.property.get(),
                "request": "req-dup",
                "ops": [{"multiply": {"startFrame": 120, "endFrame": 180, "channels": 3, "factor": 1.2}}],
            }),
        )
        .expect("command retry");
    assert_eq!(cmd["request"], "req-dup");
    assert_eq!(cmd["after"], r1.after.get(), "the command returns the original receipt");
    assert_eq!(cmd["applied"], false, "the change was undone; the retry reports it and never redoes");
}

/// The capability table reports what the session really has, with a reason for everything it
/// lacks; linking a host makes the capability real.
#[test]
fn the_capability_table_reports_the_real_state() {
    let mut s = Session::default();
    let table = s.sdk().capabilities();
    for id in
        [CapabilityId::BatchRead, CapabilityId::Preview, CapabilityId::Apply, CapabilityId::Undo, CapabilityId::IntervalModifier, CapabilityId::GroupedKeys]
    {
        assert!(table.is_available(id), "{id:?} is available in a bare session");
    }
    for id in [
        CapabilityId::Expressions,
        CapabilityId::TimeRemap,
        CapabilityId::FrameDelivery,
        CapabilityId::Picking,
        CapabilityId::SelectionRefs,
        CapabilityId::CodeMode,
        CapabilityId::McpAdapter,
        CapabilityId::CliAdapter,
        CapabilityId::FcWorker,
        CapabilityId::GpuRender,
        CapabilityId::FinalExport,
        CapabilityId::Commercial,
    ] {
        let c = table.get(id).expect("listed");
        assert!(!c.available, "{id:?} is not available without the host pieces");
        assert!(c.reason.is_some(), "{id:?} names why");
        assert_eq!(c.since, SDK_API_VERSION);
    }
    // Linking an expression host makes the capability real.
    s.expr = Some(Arc::new(IdentityExpr));
    assert!(s.sdk().capabilities().is_available(CapabilityId::Expressions));
}

/// D01-03 read path: raw keys with metadata, the time record, the modifiers, and the effective
/// value in the renderer's order — with the expression's state reported honestly.
#[test]
fn snapshot_reports_keys_modifiers_and_expression_state() {
    let (mut s, target) = session_with_scale();
    // Keys at frames 0 and 100, then an interval modifier over [120, 180).
    s.sdk()
        .edit()
        .target(target.clone())
        .write_keys(
            vec![
                KeyWrite::linear(Tick(0), Value::Vec3([100.0, 100.0, 100.0])),
                KeyWrite::linear(Tick(FrameRate::FPS_30.tick_of(100).0), Value::Vec3([200.0, 200.0, 100.0])),
            ],
            false,
        )
        .commit()
        .expect("keys");
    s.sdk().edit().target(target.clone()).multiply(CompFrameRange::new(120, 180).expect("range"), ChannelMask::XY, 1.2, false).commit().expect("modifier");
    let inside = s.sdk().snapshot_property(&target, CompFrame(130)).expect("snapshot inside");
    let outside = s.sdk().snapshot_property(&target, CompFrame(50)).expect("snapshot outside");
    assert_eq!(inside.uid, target.property);
    assert_eq!(inside.revision, Revision::new(s.revision));
    assert_eq!(inside.match_id, "scale");
    assert_eq!(inside.time.comp, Some(CompFrame(130)));
    assert_eq!(inside.time.comp_tick, Some(FrameRate::FPS_30.tick_of(130)));
    assert_eq!(inside.time.layer, Some(LayerTick(FrameRate::FPS_30.tick_of(130))));
    assert!(inside.time.sequence.is_none() && inside.time.source.is_none() && inside.time.fc_effect.is_none(), "unbound domains stay empty");
    assert_eq!(inside.raw_keys.len(), 2);
    assert_eq!(inside.raw_keys[0].time, LayerTick(Tick(0)));
    assert_eq!(inside.raw_keys[0].value, Value::Vec3([100.0, 100.0, 100.0]));
    assert_eq!(inside.raw_keys[0].in_interp, KeyInterp::Linear);
    assert_eq!(inside.static_value, Value::Vec3([100.0, 100.0, 100.0]));
    assert_eq!(inside.modifiers.len(), 1);
    assert_eq!(inside.modifiers[0].channels, ChannelMask::XY);
    assert_eq!(inside.modifiers[0].start, FrameRate::FPS_30.tick_of(120));
    assert_eq!(inside.modifiers[0].end, FrameRate::FPS_30.tick_of(180));
    // Frame 130 is inside [120, 180): XY scales 1.2 on the keyed value (200 after the last key),
    // Z keeps its keyed value (outside the channel mask).
    let v = inside.effective.components();
    assert!((v[0] - 240.0).abs() < 1e-9 && (v[1] - 240.0).abs() < 1e-9, "XY = 200 * 1.2");
    assert!((v[2] - 100.0).abs() < 1e-9, "Z is outside the channel mask");
    // Frame 50 is outside the range: the keyed value between the keys (150), no modifier.
    let v = outside.effective.components();
    assert!((v[0] - 150.0).abs() < 1e-9 && (v[2] - 100.0).abs() < 1e-9);
    assert!(!outside.modifiers.is_empty(), "the snapshot lists the stored modifier wherever it reads");
    // An expression with no host linked: reported, never faked.
    set_expression(&mut s, &target, Some(effectcraft_project::Expression { text: "width * 2".into(), enabled: true }));
    let snap = s.sdk().snapshot_property(&target, CompFrame(130)).expect("snapshot");
    assert_eq!(snap.expression.as_deref(), Some("width * 2"));
    assert!(snap.expression_enabled);
    assert!(snap.expression_value.is_none(), "no host: no evaluated value is claimed");
    assert!(snap.expression_error.is_some(), "no host: the missing evaluation is an error");
    let v = snap.effective.components();
    assert!((v[0] - 240.0).abs() < 1e-9, "the effective value falls back to the keyed value with modifiers");
    // With a host linked, the snapshot carries its result and the modifiers still apply on top.
    s.expr = Some(Arc::new(IdentityExpr));
    let snap = s.sdk().snapshot_property(&target, CompFrame(130)).expect("snapshot with host");
    assert_eq!(snap.expression_value, Some(Value::Vec3([200.0, 200.0, 100.0])), "the identity host returns the keyed value");
    assert!(snap.expression_error.is_none());
    let v = snap.effective.components();
    assert!((v[0] - 240.0).abs() < 1e-9);
}

/// Every refusal names its contract code, the failing operation and the target, publishes
/// nothing and dispatches no command.
#[test]
fn typed_errors_name_the_code_the_operation_and_the_target() {
    let (mut s, target) = session_with_scale();
    let rev = s.revision;
    let range = CompFrameRange::new(120, 180).expect("range");
    // An unknown layer: no fallback to a name, a list position or the current selection.
    let mut unknown = target.clone();
    unknown.layer = LayerId::new(999_999);
    let err = s.sdk().edit().target(unknown.clone()).multiply(range, ChannelMask::XY, 1.2, false).commit().expect_err("refused");
    assert_eq!(err.code, ErrorCode::UnknownTarget);
    assert_eq!(err.target.as_deref(), Some(&unknown));
    assert_eq!(err.operation, Some(0));
    assert!(err.nothing_published);
    assert_eq!(err.current, Some(Revision::new(rev)));
    // A static property and a locked layer are not writable.
    let static_target = add_static_property(&mut s, &target);
    let err = s.sdk().edit().target(static_target).multiply(range, ChannelMask::XY, 1.2, false).commit().expect_err("refused");
    assert_eq!(err.code, ErrorCode::NotWritable);
    {
        let p = Arc::make_mut(&mut s.project);
        let comp = p.comp_mut(effectcraft_project::ItemId(target.comp.get())).expect("comp");
        comp.layer_mut(effectcraft_project::LayerId(target.layer.get())).expect("layer").switches.locked = true;
    }
    let err = s.sdk().edit().target(target.clone()).multiply(range, ChannelMask::XY, 1.2, false).commit().expect_err("refused");
    assert_eq!(err.code, ErrorCode::NotWritable);
    {
        let p = Arc::make_mut(&mut s.project);
        let comp = p.comp_mut(effectcraft_project::ItemId(target.comp.get())).expect("comp");
        comp.layer_mut(effectcraft_project::LayerId(target.layer.get())).expect("layer").switches.locked = false;
    }
    // A range past the composition, a non-finite factor and a channel the value lacks.
    let far = CompFrameRange::new(220, 260).expect("range");
    let err = s.sdk().edit().target(target.clone()).multiply(far, ChannelMask::XY, 1.2, false).commit().expect_err("refused");
    assert_eq!(err.code, ErrorCode::InvalidRange);
    let err = s.sdk().edit().target(target.clone()).multiply(range, ChannelMask::XY, f64::INFINITY, false).commit().expect_err("refused");
    assert_eq!(err.code, ErrorCode::InvalidValue);
    let err = s.sdk().edit().target(target.clone()).multiply(range, ChannelMask::W, 1.2, false).commit().expect_err("refused");
    assert_eq!(err.code, ErrorCode::InvalidValue);
    // Two keys at the same layer time in one grouped write.
    let dup = vec![KeyWrite::linear(Tick(10), Value::Vec3([1.0, 1.0, 100.0])), KeyWrite::linear(Tick(10), Value::Vec3([2.0, 1.0, 100.0]))];
    let err = s.sdk().edit().target(target.clone()).write_keys(dup, false).commit().expect_err("refused");
    assert_eq!(err.code, ErrorCode::DuplicateKeyTime);
    // A nested instance path is refused with the reason, never redirected.
    let mut nested = target.clone();
    nested.instance =
        InstancePath(vec![InstanceStep { comp: target.comp, layer: target.layer }, InstanceStep { comp: CompId::new(9), layer: LayerId::new(1) }]);
    let err = s.sdk().edit().target(nested).multiply(range, ChannelMask::XY, 1.2, false).commit().expect_err("refused");
    assert_eq!(err.code, ErrorCode::UnsupportedMapping);
    // A plan without a target or without operations.
    let err = s.sdk().edit().multiply(range, ChannelMask::XY, 1.2, false).commit().expect_err("no target");
    assert_eq!(err.code, ErrorCode::UnknownTarget);
    let err = s.sdk().edit().target(target.clone()).commit().expect_err("no operations");
    assert_eq!(err.code, ErrorCode::InvalidValue);
    // The overwrite policy: a different modifier on the same range is refused unless explicit.
    s.sdk().edit().target(target.clone()).multiply(range, ChannelMask::XY, 1.2, false).commit().expect("first");
    let err = s.sdk().edit().target(target.clone()).multiply(range, ChannelMask::XY, 1.5, false).commit().expect_err("refused");
    assert_eq!(err.code, ErrorCode::NotWritable);
    s.sdk().edit().target(target.clone()).multiply(range, ChannelMask::XY, 1.5, true).commit().expect("overwrite");
    assert_eq!(prop_of(&s, &target).modifiers.len(), 1, "the modifier was replaced, not stacked");
    assert_eq!(prop_of(&s, &target).modifiers[0].factor, 1.5);
    // None of the refusals above moved the project or dispatched a command; only the two
    // published commits (the first multiply and its overwrite) bumped the revision.
    assert_eq!(s.revision, rev + 2);
    assert_eq!(s.journal.len(), 0, "and not one dispatch");
}

/// S05 on the native path: the session's confinement decides every file access the SDK checks.
#[test]
fn confinement_is_enforced_through_the_sdk() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let (read, write, outside) = (tmp.path().join("in"), tmp.path().join("out"), tmp.path().join("elsewhere"));
    for d in [&read, &write, &outside] {
        std::fs::create_dir_all(d).expect("dir");
    }
    let mut s = Session::default();
    s.confine(crate::confine::Confinement::new(std::slice::from_ref(&read), std::slice::from_ref(&write)).expect("roots"));
    let sdk = s.sdk();
    assert!(sdk.check_read_path(&read.join("a.txt").to_string_lossy()).is_ok());
    let err = sdk.check_read_path(&outside.join("secret.txt").to_string_lossy()).expect_err("outside");
    assert_eq!(err.code, ErrorCode::PolicyRefused);
    assert!(sdk.check_write_path(&write.join("out.png").to_string_lossy()).is_ok());
    let err = sdk.check_write_path(&outside.join("x.png").to_string_lossy()).expect_err("outside");
    assert_eq!(err.code, ErrorCode::PolicyRefused);
    // Relative paths are refused under confinement.
    assert!(sdk.check_read_path("a.txt").is_err());
    assert!(sdk.check_write_path("a.txt").is_err());
}

/// D01-04 regression: derived todos join the session queues only with a published edit. A real
/// edit that applies a Warp Stabilizer queues it; a no-op edit and a no-op plan (factor 1.0)
/// leave every queue, the revision and the history untouched.
#[test]
fn derived_todos_are_queued_only_with_a_published_edit() {
    let (mut s, target) = session_with_scale();
    let cid = effectcraft_project::ItemId(target.comp.get());
    let lid = effectcraft_project::LayerId(target.layer.get());
    let effect_group = |uid: effectcraft_project::Uid, match_id: &str, name: &str, kind: effectcraft_project::GroupKind| {
        effectcraft_project::Node::Group(effectcraft_project::PropGroup {
            uid,
            match_id: match_id.into(),
            name: name.into(),
            kind,
            enabled: true,
            label: None,
            children: vec![],
        })
    };
    // A real edit adds an unanalysed Warp Stabilizer: published, and the queue takes it.
    s.edit("add warp", None, |p, _| {
        let has_effects = p.comp(cid).and_then(|c| c.layer(lid)).is_some_and(|l| l.props.sub("effects").is_some());
        if !has_effects {
            let uid = p.next_id;
            p.next_id += 1;
            let comp = p.comp_mut(cid).ok_or(crate::EngineError::NoComp)?;
            let layer = comp.layer_mut(lid).ok_or(crate::EngineError::NoComp)?;
            layer.props.children.push(effect_group(uid, "effects", "Effects", effectcraft_project::GroupKind::Plain));
        }
        let uid = p.next_id;
        p.next_id += 1;
        let comp = p.comp_mut(cid).ok_or(crate::EngineError::NoComp)?;
        let layer = comp.layer_mut(lid).ok_or(crate::EngineError::NoComp)?;
        layer.props.sub_mut("effects").expect("effects").children.push(effect_group(
            uid,
            "1",
            "Warp Stabilizer",
            effectcraft_project::GroupKind::Effect { effect: effectcraft_effects::warp_stab::ID.into() },
        ));
        Ok(())
    })
    .expect("edit");
    assert_eq!(s.warp_pending.len(), 1, "the published edit queued the Warp Stabilizer");
    // A no-op edit leaves every derived queue, the revision and the history untouched.
    let queues = (s.warp_pending.clone(), s.camera_pending.clone(), s.roto_pending.clone());
    let rev = s.revision;
    let hist = s.history.undo.len();
    s.edit("noop", None, |_, _| Ok(())).expect("no-op");
    assert_eq!(s.revision, rev, "a no-op never bumps the revision");
    assert_eq!(s.history.undo.len(), hist, "a no-op records no undo step");
    assert_eq!((s.warp_pending.clone(), s.camera_pending.clone(), s.roto_pending.clone()), queues, "a no-op leaves no ghost todo");
    // A no-op plan through the typed SDK (a factor-1.0 multiply) is a NoOp receipt: nothing
    // moves, nothing is queued, no undo reference is invented.
    let receipt = s
        .sdk()
        .edit()
        .request(RequestId::new("req-noop"))
        .target(target.clone())
        .multiply(CompFrameRange::new(120, 180).expect("range"), ChannelMask::XY, 1.0, false)
        .commit()
        .expect("noop commit");
    assert_eq!(receipt.status, EditStatus::NoOp);
    assert_eq!(s.revision, rev);
    assert_eq!((s.warp_pending.clone(), s.camera_pending.clone(), s.roto_pending.clone()), queues);
    assert!(receipt.changes.is_empty());
    assert!(receipt.undo.is_none());
    assert_eq!(s.journal.len(), 0, "and none of it dispatched a command");
}

/// The prepared-plan store is bounded: past the cap the oldest reference is evicted and fails as
/// any expired one does, while the newest stays committable.
#[test]
fn the_prepared_plan_store_is_bounded() {
    let (mut s, target) = session_with_scale();
    let mut first = None;
    let mut last = None;
    for i in 0..=MAX_PREPARED_PLANS {
        let factor = 1.2 + f64::from(i as u32) / 100.0;
        let edit_plan = EditPlan {
            request_id: RequestId::new(format!("req-lru-{i}")),
            target: target.clone(),
            expected_revision: Revision::new(s.revision),
            operations: vec![Operation::Multiply { range: CompFrameRange::new(120, 180).expect("range"), channels: ChannelMask::XY, factor, overwrite: false }],
        };
        let preview = s.sdk().preview(&edit_plan).expect("preview");
        if i == 0 {
            first = Some(preview.plan.clone());
        }
        last = Some(preview.plan);
    }
    assert_eq!(s.sdk_plans.len(), MAX_PREPARED_PLANS, "the store is bounded");
    let err = s.sdk().commit_preview(&first.expect("first reference")).expect_err("evicted");
    assert_eq!(err.code, ErrorCode::StalePlan);
    let receipt = s.sdk().commit_preview(&last.expect("last reference")).expect("commit");
    assert_eq!(receipt.status, EditStatus::Applied);
    assert_eq!(prop_of(&s, &target).modifiers.len(), 1);
}
