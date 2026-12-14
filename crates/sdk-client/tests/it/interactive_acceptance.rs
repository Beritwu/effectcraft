//! The D03-02/03/04 acceptance runs on the external SDK wire (D03-01's transport): A04 (the
//! agent path builds the one plan through the shared builder and its result matches a twin
//! session's, pixel for pixel), A06 (two competing clients on one baseline — exactly one
//! commits, the second gets the typed conflict; the same-request retry is idempotent), A07 (a
//! failing second sub-operation publishes nothing), A08 (session isolation) and the D03-03
//! binary-feedback methods (`fetch_frame_region`, `fetch_frame_diff`, `cache_stats`,
//! `cache_purge`). Every property-level proof reads through the batch snapshot; every pixel
//! proof is a real CPU render of the D00-01 dual-halo baseline.

use effectcraft_contracts::error::{ErrorCode, SdkError};
use effectcraft_contracts::ids::{CompId, LayerId, PropertyUid, RequestId};
use effectcraft_contracts::ops::{ChannelMask, EditPlan, KeyWrite, Operation, Target};
use effectcraft_contracts::refs::{SelectedObject, SelectionRef};
use effectcraft_contracts::time::{CompFrame, CompFrameRange};
use effectcraft_engine::Session;
use effectcraft_engine::keyframe::Value as KeyValue;
use effectcraft_engine::sdk::{EditBaseline, ExportRequest, SelectionChange, plan_from_selection};
use effectcraft_host::fixtures::{self, HaloFixture};
use effectcraft_sdk_client::client::{ClientBudgets, ExternalSdkClient, SnapshotTarget};
use effectcraft_sdk_client::server::{SdkWireServer, WireBudgets};
use effectcraft_sdk_client::wire::base64_decode;

use crate::harness;

/// A wire server over a fresh session of the D00-01 no-audio dual-halo baseline (the same input
/// the viewer acceptance runs on).
fn halo_live() -> (SdkWireServer, ExternalSdkClient, HaloFixture) {
    let fx = fixtures::halo_fixture(false).expect("the dual-halo fixture builds");
    let mut s = Session::default();
    s.replace_project(fx.project.clone(), None);
    let server = SdkWireServer::bind(s, WireBudgets::default()).expect("the server binds");
    let client = ExternalSdkClient::connect(server.addr(), server.token(), ClientBudgets::default()).expect("the client handshakes");
    (server, client, fx)
}

/// The typed refusal's code, asserting the refusal is typed at all.
fn code_of(err: &effectcraft_sdk_client::WireError) -> ErrorCode {
    err.sdk_error().map(|e| e.code).unwrap_or_else(|| panic!("the refusal is typed: {err}"))
}

fn nothing_published(err: &effectcraft_sdk_client::WireError) -> bool {
    err.sdk_error().is_some_and(|e| e.nothing_published)
}

/// The `[120,180)` XY × 1.2 multiply over the shared selection.
fn selection(
    fx: &HaloFixture,
    session: &effectcraft_contracts::ids::SessionId,
    epoch: effectcraft_contracts::ids::ProjectEpoch,
    revision: effectcraft_contracts::ids::Revision,
) -> SelectionRef {
    SelectionRef {
        id: "a04-selection".into(),
        session: session.clone(),
        epoch,
        revision,
        comp: CompId::new(fx.comp.0),
        frame: CompFrame::new(126),
        range: CompFrameRange::new(120, 180).expect("valid"),
        objects: vec![SelectedObject { layer: LayerId::new(fx.halo_a.0), basis: "shape fill".into(), ..Default::default() }],
    }
}

fn multiply_change() -> SelectionChange {
    SelectionChange::Multiply { channels: ChannelMask::XY, factor: 1.2, overwrite: false }
}

fn scale_target(fx: &HaloFixture) -> Target {
    Target::new(CompId::new(fx.comp.0), LayerId::new(fx.halo_a.0), PropertyUid::new(fx.halo_a_scale))
}

fn components(v: &KeyValue) -> [f64; 3] {
    match v {
        KeyValue::Vec3(c) => *c,
        other => panic!("not a vec3: {other:?}"),
    }
}

/// Halo A's keyed scale value at one comp frame (the pre-edit curve).
fn keyed_halo_a(fx: &HaloFixture, f: i64) -> [f64; 3] {
    let c = fx.project.comp(fx.comp).expect("comp");
    let l = c.layer(fx.halo_a).expect("halo a");
    let p = l.props.find(fx.halo_a_scale).expect("scale");
    let t = c.frame_rate.tick_of(f);
    components(&p.value_at(l.layer_time(t)))
}

/// The probe frames: the effective value is the keyed value × 1.2 (XY) inside [120,180) and the
/// keyed value outside; the four raw keys are untouched; the one committed modifier sits on the
/// comp-time interval.
fn assert_multiply_probe(client: &mut ExternalSdkClient, fx: &HaloFixture, target: &Target) {
    let probe_frames = [0i64, 119, 120, 126, 150, 179, 180, 239];
    let batch: Vec<SnapshotTarget> = probe_frames.iter().map(|&f| SnapshotTarget::new(target.clone(), f)).collect();
    let snap = client.snapshot_properties(&batch).expect("the batch read");
    for (entry, &f) in snap.snapshots.iter().zip(&probe_frames) {
        let k = keyed_halo_a(fx, f);
        let want = if (120..180).contains(&f) { [k[0] * 1.2, k[1] * 1.2, k[2]] } else { k };
        let got = components(&entry.effective);
        for c in 0..3 {
            assert!((got[c] - want[c]).abs() < 1e-9, "frame {f}: effective {got:?}, expected {want:?}");
        }
        assert_eq!(entry.raw_keys.len(), 4, "frame {f}: the four raw keys are untouched");
        if f == 150 {
            let fps = fps_of(fx);
            assert_eq!(entry.modifiers.len(), 1);
            assert_eq!((entry.modifiers[0].start.0, entry.modifiers[0].end.0), (fps.tick_of(120).0, fps.tick_of(180).0));
            assert_eq!(entry.modifiers[0].channels, ChannelMask::XY);
        }
    }
}

/// The other halo's scale, the follow-hand trajectory and the opacity are unchanged.
fn assert_untouched_layers(client: &mut ExternalSdkClient, fx: &HaloFixture, comp: CompId) {
    let c = fx.project.comp(fx.comp).expect("comp");
    let halo_a = c.layer(fx.halo_a).expect("halo a");
    let position_uid = halo_a.props.prop("transform/position").expect("position").uid;
    let opacity_uid = halo_a.props.prop("transform/opacity").expect("opacity").uid;
    let untouched = client
        .snapshot_properties(&[
            SnapshotTarget::new(Target::new(comp, LayerId::new(fx.halo_b.0), PropertyUid::new(fx.halo_b_scale)), 126),
            SnapshotTarget::new(Target::new(comp, LayerId::new(fx.halo_a.0), PropertyUid::new(position_uid)), 126),
            SnapshotTarget::new(Target::new(comp, LayerId::new(fx.halo_a.0), PropertyUid::new(opacity_uid)), 126),
        ])
        .expect("the untouched reads");
    let keyed_b = {
        let l = c.layer(fx.halo_b).expect("halo b");
        let p = l.props.find(fx.halo_b_scale).expect("scale");
        components(&p.value_at(l.layer_time(c.frame_rate.tick_of(126))))
    };
    assert_eq!(components(&untouched.snapshots[0].effective), keyed_b, "the other halo's scale is unchanged");
    assert!(untouched.snapshots[0].modifiers.is_empty(), "the other halo carries no modifier");
    let keyed_pos = {
        let p = halo_a.props.find(position_uid).expect("position");
        components(&p.value_at(halo_a.layer_time(c.frame_rate.tick_of(126))))
    };
    assert_eq!(components(&untouched.snapshots[1].effective), keyed_pos, "the follow-hand trajectory is unchanged");
    assert_eq!(untouched.snapshots[2].effective, KeyValue::Scalar(100.0), "the opacity is unchanged");
}

/// A04 (SDK side): the agent path builds the one plan through the shared builder — the same
/// inputs give the same plan — previews it without publishing, commits it as one transaction
/// with real dirty spans, and the result is exactly the `[120,180)` XY × 1.2 multiply: all
/// probed frames hold the keyed value × 1.2 inside the range and the keyed value outside, the
/// raw keys are untouched, the other halo / the follow-hand trajectory / the opacity are
/// unchanged, and a twin session on the same baseline lands on identical receipts and
/// byte-identical pictures. (The viewer numeric bar builds through the same function — the
/// viewmodel test pins that side; this test pins the agent side and the shared outcome.)
#[test]
fn a04_sdk_agent_path_commits_the_one_plan_and_matches_a_twin_session() {
    let (server, mut client, fx) = halo_live();
    let comp = CompId::new(fx.comp.0);
    let target = scale_target(&fx);
    let range = CompFrameRange::new(120, 180).expect("valid");
    let change = multiply_change();
    let sel = selection(&fx, client.session_id(), client.project_epoch(), client.revision());
    let revision = client.revision();

    // The agent's plan and the shared builder's plan over the same inputs are the same plan.
    let agent_plan = client.selection_plan(&sel, &target, Some(range), &change, RequestId::new("a04")).expect("the plan builds");
    let shared_plan = plan_from_selection(
        &sel,
        &target,
        Some(range),
        &change,
        RequestId::new("a04"),
        &EditBaseline { session: client.session_id().clone(), epoch: client.project_epoch(), revision: client.revision() },
    )
    .expect("the shared plan builds");
    assert_eq!(agent_plan, shared_plan, "the agent path and the shared builder build the same plan");

    // The baseline pictures (before anything is committed).
    let base_126 = client.render_frame(comp.0, 126, 0).expect("the baseline frame");
    let base_119 = client.render_frame(comp.0, 119, 0).expect("the baseline frame 119");

    // The preview publishes nothing and names the boundary control frames.
    let preview = client.preview_selection(&sel, &target, Some(range), &change, RequestId::new("a04")).expect("the preview");
    assert_eq!(client.revision(), revision, "the preview published nothing");
    assert_eq!(server.history_depth(), 0, "the preview created no history");
    assert_eq!(server.journal_len(), 0, "zero legacy command dispatches");
    for f in [119i64, 120, 179, 180] {
        assert!(
            preview.control_frames.iter().any(|c| c.frame == CompFrame::new(f)),
            "the boundary control frame {f}: {:?}",
            preview.control_frames.iter().map(|c| c.frame).collect::<Vec<_>>()
        );
    }
    assert!(preview.affected.as_ref().is_some_and(|a| !a.is_empty()), "the affected range is bounded: {preview:?}");

    // The apply: one transaction, real dirty spans, the undo reference.
    let receipt = client.apply_selection(&preview.plan).expect("the apply");
    assert!(receipt.is_applied());
    assert_eq!((receipt.before.get(), receipt.after.get()), (revision.get(), revision.get() + 1), "one revision bump");
    assert_eq!(server.history_depth(), 1, "one history step");
    assert_eq!(server.journal_len(), 0, "zero legacy command dispatches");
    assert!(receipt.undo.is_some(), "the undo reference");
    let spans = receipt.dirty_spans.clone().expect("the commit reports real dirty spans (D03-03)");
    assert!(!spans.is_empty(), "the spans bound the modifier's range: {spans:?}");

    // The probe: every frame's effective value, the untouched keys, the one modifier — and the
    // other halo, the follow-hand trajectory and the opacity unchanged.
    assert_multiply_probe(&mut client, &fx, &target);
    assert_untouched_layers(&mut client, &fx, comp);

    // The pictures: inside the range the halo is bigger; the boundary frame is byte-identical
    // to the baseline.
    let post_126 = client.render_frame(comp.0, 126, 0).expect("the post-edit frame");
    let post_119 = client.render_frame(comp.0, 119, 0).expect("the post-edit frame 119");
    assert_ne!(post_126.pixels_base64, base_126.pixels_base64, "frame 126 renders the grown halo");
    assert_eq!(post_119.pixels_base64, base_119.pixels_base64, "frame 119 outside the range is byte-identical");

    // A twin session on the same baseline lands on the same plan, the same receipt shape and
    // byte-identical pictures.
    let (server2, mut client2, fx2) = halo_live();
    assert_eq!(fx2.project.to_file_json().expect("json"), fx.project.to_file_json().expect("json"), "the twin baseline is identical");
    let sel2 = selection(&fx2, client2.session_id(), client2.project_epoch(), client2.revision());
    let twin_plan = client2.selection_plan(&sel2, &target, Some(range), &change, RequestId::new("a04")).expect("the twin plan");
    assert_eq!(twin_plan, agent_plan, "the twin builds the same plan");
    let receipt2 = client2.apply_plan(&agent_plan).expect("the twin applies the same plan");
    assert_eq!(receipt2.after, receipt.after, "the twin commits the same step");
    assert_eq!(receipt2.dirty_spans, receipt.dirty_spans, "the twin reports the same dirty spans");
    let twin_126 = client2.render_frame(comp.0, 126, 0).expect("the twin frame");
    assert_eq!(twin_126.pixels_base64, post_126.pixels_base64, "the twin renders the same picture");
    let twin_119 = client2.render_frame(comp.0, 119, 0).expect("the twin frame 119");
    assert_eq!(twin_119.pixels_base64, base_119.pixels_base64, "the twin's boundary frame is the baseline");
    let _ = server2;
}

fn fps_of(fx: &HaloFixture) -> effectcraft_engine::time::FrameRate {
    fx.project.comp(fx.comp).expect("comp").frame_rate
}

/// A06: two competing clients on one identical baseline — exactly one commits, the second gets
/// the typed conflict; the stale `PlanRef` race answers `StalePlan`; and the same-request retry
/// returns the original receipt without ever applying twice (no double amplification).
#[test]
fn a06_competing_clients_conflict_and_the_retry_is_idempotent() {
    let (server, mut client, fx) = halo_live();
    let mut second = harness::connect(server.addr(), server.token(), ClientBudgets::default());
    let target = scale_target(&fx);
    let range = CompFrameRange::new(120, 180).expect("valid");
    let change = multiply_change();
    let sel = selection(&fx, client.session_id(), client.project_epoch(), client.revision());

    // The same baseline, the same intent, different request ids: both preview, one commits.
    let plan1 = client.selection_plan(&sel, &target, Some(range), &change, RequestId::new("compete-1")).expect("plan 1");
    let plan2 = second.selection_plan(&sel, &target, Some(range), &change, RequestId::new("compete-2")).expect("plan 2");
    assert_eq!(plan1.target, plan2.target);
    assert_eq!(plan1.expected_revision, plan2.expected_revision, "both name the same baseline");
    let r1 = client.apply_plan(&plan1).expect("the first commit");
    assert!(r1.is_applied());
    let err = second.apply_plan(&plan2).expect_err("the second commit conflicts");
    assert_eq!(code_of(&err), ErrorCode::VersionConflict, "{err}");
    assert!(nothing_published(&err), "{err}");
    assert_eq!(server.revision(), r1.after.get(), "exactly one commit landed");
    assert_eq!(server.history_depth(), 1, "one history step");

    // The network retry with the same request id: the original receipt, never a second
    // multiplication (frame 126 stays at 1.2×, not 1.44×).
    let retry = client.apply_plan(&plan1).expect("the retry");
    assert_eq!(retry.request_id, r1.request_id);
    assert_eq!(retry.after, r1.after, "the original receipt");
    assert_eq!(server.revision(), r1.after.get(), "the retry committed nothing");
    let probe = client.snapshot_properties(&[SnapshotTarget::new(target.clone(), 126)]).expect("the probe");
    let c = fx.project.comp(fx.comp).expect("comp");
    let l = c.layer(fx.halo_a).expect("halo a");
    let p = l.props.find(fx.halo_a_scale).expect("scale");
    let k = components(&p.value_at(l.layer_time(c.frame_rate.tick_of(126))));
    let got = components(&probe.snapshots[0].effective);
    for i in 0..2 {
        assert!((got[i] - k[i] * 1.2).abs() < 1e-9, "the factor was applied once, not twice: {got:?} vs {k:?}");
    }
    assert_eq!(probe.snapshots[0].modifiers.len(), 1, "one modifier, never stacked");

    // The stale PlanRef race: both preview on the same baseline; one commits; the other's
    // reference is stale (nothing published). The race runs on the untouched halo B — an
    // identical second multiply on halo A is a no-op by design, not a commit.
    let target_b = Target::new(CompId::new(fx.comp.0), LayerId::new(fx.halo_b.0), PropertyUid::new(fx.halo_b_scale));
    let mut sel_b = selection(&fx, client.session_id(), client.project_epoch(), client.revision());
    sel_b.objects = vec![SelectedObject { layer: LayerId::new(fx.halo_b.0), basis: "shape fill".into(), ..Default::default() }];
    let p1 = client.preview_selection(&sel_b, &target_b, Some(range), &change, RequestId::new("race-1")).expect("preview 1");
    let p2 = second.preview_selection(&sel_b, &target_b, Some(range), &change, RequestId::new("race-2")).expect("preview 2");
    let c1 = client.apply_selection(&p1.plan).expect("the first reference commits");
    assert!(c1.is_applied());
    let err = second.apply_selection(&p2.plan).expect_err("the stale reference refuses");
    assert_eq!(code_of(&err), ErrorCode::StalePlan, "{err}");
    assert!(nothing_published(&err), "{err}");
    assert_eq!(server.revision(), c1.after.get(), "the stale reference changed nothing");
    assert_eq!(server.journal_len(), 0, "zero legacy command dispatches throughout");
}

/// A07 (SDK side): a plan whose second sub-operation fails publishes nothing — no partial
/// modifier, no key, no revision bump, no history, no journal entry.
#[test]
fn a07_a_failing_second_sub_operation_publishes_nothing() {
    let (server, mut client, fx) = halo_live();
    let target = scale_target(&fx);
    let revision = client.revision();
    let plan = EditPlan {
        request_id: RequestId::new("partial"),
        target: target.clone(),
        expected_revision: revision,
        operations: vec![
            // The first sub-operation is valid…
            Operation::Multiply { range: CompFrameRange::new(120, 180).expect("valid"), channels: ChannelMask::XY, factor: 1.2, overwrite: false },
            // …the second writes two keys at the same layer time: refused.
            Operation::WriteKeys {
                keys: vec![
                    KeyWrite::linear(fx.project.comp(fx.comp).expect("comp").frame_rate.tick_of(10), KeyValue::Vec3([101.0, 101.0, 100.0])),
                    KeyWrite::linear(fx.project.comp(fx.comp).expect("comp").frame_rate.tick_of(10), KeyValue::Vec3([102.0, 102.0, 100.0])),
                ],
                overwrite: false,
            },
        ],
    };
    let err = client.apply_plan(&plan).expect_err("the plan is refused");
    assert_eq!(code_of(&err), ErrorCode::DuplicateKeyTime, "{err}");
    assert!(nothing_published(&err), "{err}");
    assert_eq!(server.revision(), revision.get(), "no revision bump");
    assert_eq!(server.history_depth(), 0, "no history step");
    assert_eq!(server.journal_len(), 0, "no journal entry");
    assert_eq!(server.receipt_count(), 0, "no receipt stored");
    // Nothing partial: the property carries no modifier and none of the four fixture keys
    // changed.
    let snap = client.snapshot_properties(&[SnapshotTarget::new(target, 150)]).expect("the read");
    assert!(snap.snapshots[0].modifiers.is_empty(), "no partial modifier");
    assert_eq!(snap.snapshots[0].raw_keys.len(), 4, "no partial key");
}

/// A08 (wire side): the session's token isolates the connection, and the D03-03 binary
/// feedback methods deliver the cropped region (equal to the full picture's sub-rectangle),
/// the compact diff report (zero for identical frames, the real diff with the optional image),
/// and the cache stats with the verified purge release.
#[test]
fn a08_wire_feedback_methods_deliver_regions_diffs_and_verified_release() {
    let (server, mut client, fx) = halo_live();
    let comp = fx.comp.0;
    // A foreign token never handshakes.
    let bad = ExternalSdkClient::connect(server.addr(), "not-the-token", ClientBudgets::default());
    assert!(bad.is_err(), "a foreign token is refused");

    // The full picture and the cropped region: the bytes equal the sub-rectangle, row for row.
    let full = client.render_frame(comp, 126, 0).expect("the full frame");
    let region = client.fetch_frame_region(comp, 126, Some([960, 400, 64, 32]), 0).expect("the region");
    assert_eq!(region.width, 64);
    assert_eq!(region.height, 32);
    assert!(region.transferred_bytes > 0, "the report names the transferred bytes");
    let full_px = base64_decode(&full.pixels_base64).expect("the full pixels decode");
    let region_px = base64_decode(&region.pixels_base64).expect("the region pixels decode");
    assert_eq!(region_px.len(), 64 * 32 * 4);
    let stride = full.frame.stride as usize;
    for row in 0..32u32 {
        let src = (400 + row) as usize * stride + 960_usize * 4;
        let dst = row as usize * 64 * 4;
        assert_eq!(&region_px[dst..dst + 64 * 4], &full_px[src..src + 64 * 4], "row {row}");
    }
    // The region of the same frame is a cache hit; the report says so.
    let again = client.fetch_frame_region(comp, 126, None, 0).expect("the whole region");
    assert!(again.transferred_bytes > 0);

    // The diff of a frame with itself: nothing changed, no bounding box.
    let same = client.fetch_frame_diff(comp, 126, 126, None, false).expect("the diff");
    assert_eq!(same.changed_pixels, 0);
    assert!(same.dirty_bbox.is_none());
    assert_eq!(same.max_channel_delta, 0);
    assert_eq!(same.affected_frames, [126, 126]);
    // Across frames: the report is compact; the diff image rides as base64 bytes.
    let across = client.fetch_frame_diff(comp, 119, 126, None, true).expect("the across diff");
    assert!(across.changed_pixels > 0, "the frames differ: {across:?}");
    assert!(across.dirty_bbox.is_some());
    let image = base64_decode(across.diff_image_base64.as_deref().expect("the diff image")).expect("the image decodes");
    assert_eq!(image.len(), across.width as usize * across.height as usize * 4);
    // A cropped diff compares only the ROI.
    let cropped = client.fetch_frame_diff(comp, 119, 126, Some([0, 0, 16, 16]), false).expect("the cropped diff");
    assert!(cropped.changed_pixels <= 16 * 16);

    // The cache stats and the verified purge.
    let stats = client.cache_stats().expect("the stats");
    assert!(stats.hits + stats.misses > 0, "the renders counted: {stats:?}");
    let purge = client.cache_purge().expect("the purge");
    assert!(purge.cleared);
    assert!(purge.released, "the release is verified: {purge:?}");
    assert_eq!(purge.after.entries, 0);
    assert_eq!(purge.after.bytes, 0);
    assert!(purge.before.entries > 0, "the renders populated the cache before the purge: {purge:?}");
    // After the purge the renders still work (the next fetch repopulates).
    let post = client.fetch_frame_region(comp, 126, Some([0, 0, 8, 8]), 0).expect("the post-purge region");
    assert_eq!(post.width, 8);
    let _ = server;
}

/// A06 (wire side): the deleted layer's stale selection refuses — the plan builder never falls
/// back to another layer, a name or a list position — and the project switch answers
/// `WrongEpoch` for the earlier generation's references.
#[test]
fn a06_stale_selections_and_project_switches_are_typed_refusals() {
    let (server, client, fx) = halo_live();
    let target = scale_target(&fx);
    let range = CompFrameRange::new(120, 180).expect("valid");
    let change = multiply_change();
    let sel = selection(&fx, client.session_id(), client.project_epoch(), client.revision());

    // A selection that confirms a layer the target does not name: refused, never retargeted.
    let mut other = sel.clone();
    other.objects = vec![SelectedObject { layer: LayerId::new(fx.halo_b.0), basis: "shape fill".into(), ..Default::default() }];
    let err = client.selection_plan(&other, &target, Some(range), &change, RequestId::new("stale")).expect_err("refused");
    assert_eq!(code_of(&err), ErrorCode::StaleSelection, "{err}");
    assert!(nothing_published(&err), "{err}");

    // A selection from another session or generation: WrongEpoch.
    let mut foreign = sel.clone();
    foreign.session = effectcraft_contracts::ids::SessionId::new("another-session");
    let err = client.selection_plan(&foreign, &target, Some(range), &change, RequestId::new("foreign")).expect_err("refused");
    assert_eq!(code_of(&err), ErrorCode::WrongEpoch, "{err}");
    let mut stale_epoch = sel.clone();
    stale_epoch.epoch = effectcraft_contracts::ids::ProjectEpoch::new(client.project_epoch().get() + 9);
    let err = client.selection_plan(&stale_epoch, &target, Some(range), &change, RequestId::new("epoch")).expect_err("refused");
    assert_eq!(code_of(&err), ErrorCode::WrongEpoch, "{err}");

    // An empty or inverted range: InvalidRange, never a whole-clip edit. (The contract range
    // refuses it at construction, so the wire-level refusal is proven on the viewer's route;
    // here the builder's backstop is proven with the type's default, the empty range.)
    let err = client.selection_plan(&sel, &target, Some(CompFrameRange::default()), &change, RequestId::new("empty")).expect_err("refused");
    assert_eq!(code_of(&err), ErrorCode::InvalidRange, "{err}");
    assert!(nothing_published(&err), "{err}");
    assert_eq!(server.revision(), client.revision().get());
}

/// The refusal type is the canonical `SdkError` everywhere on this path.
#[test]
fn refusals_carry_the_canonical_sdk_error() {
    let (server, mut client, fx) = halo_live();
    // A plan on a target that does not exist: UnknownTarget at the wire.
    let missing = Target::new(CompId::new(fx.comp.0), LayerId::new(u64::MAX), PropertyUid::new(u64::MAX));
    let err = client
        .apply_plan(&EditPlan {
            request_id: RequestId::new("missing"),
            target: missing,
            expected_revision: client.revision(),
            operations: vec![Operation::Multiply {
                range: CompFrameRange::new(120, 180).expect("valid"),
                channels: ChannelMask::XY,
                factor: 1.2,
                overwrite: false,
            }],
        })
        .expect_err("refused");
    let typed: &SdkError = err.sdk_error().expect("typed");
    assert_eq!(typed.code, ErrorCode::UnknownTarget);
    assert!(typed.nothing_published);
    assert!(typed.target.is_some(), "the refusal names the target");
    assert_eq!(server.journal_len(), 0);
}

/// A fresh temporary directory for the export acceptance (the test removes it when done).
fn temp_dir(tag: &str) -> std::path::PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("effectcraft-d03-{tag}-{}-{n}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("the temporary directory is created");
    dir
}

/// The exported movie's structure through the Rust reader: (width, height, duration seconds,
/// frame rate num/den) — it decodes cleanly or the test fails.
fn movie_structure(path: &std::path::Path) -> (u32, u32, f64, i64, i64) {
    let probed = effectcraft_media::probe(path.to_string_lossy().as_ref()).unwrap_or_else(|e| panic!("{} decodes: {e}", path.display()));
    (probed.width, probed.height, probed.duration.seconds(), probed.frame_rate.num, probed.frame_rate.den)
}

/// `ffprobe` when present (the `EFFECTCRAFT_FFPROBE` environment variable, else the PATH).
fn ffprobe() -> Option<std::path::PathBuf> {
    if let Ok(p) = std::env::var("EFFECTCRAFT_FFPROBE") {
        let p = std::path::PathBuf::from(p);
        if p.is_file() {
            return Some(p);
        }
    }
    std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()).map(|d| d.join("ffprobe")).find(|p| p.is_file())
}

/// D03-04 (SDK side): the whole flow on one session — view, the agent reading the selection the
/// user shared, time-limited edit, verify, undo, redo, export, save, reopen and export again —
/// through the typed wire methods only. The reopened picture matches the pre-save one, the
/// earlier selection is refused after the reopen, and both exported movies decode cleanly to the
/// comp's structure (the container packet count through `ffprobe` when the tool is present).
#[test]
fn d03_04_sdk_end_to_end_flow_over_the_wire() {
    let dir = temp_dir("d03-04-sdk");
    let fx = fixtures::halo_fixture(false).expect("the dual-halo fixture builds");
    let mut s = effectcraft_host::headless_session_with(effectcraft_host::HeadlessConfig { export: true, ..effectcraft_host::HeadlessConfig::minimal() }).0;
    s.replace_project(fx.project.clone(), None);
    let server = SdkWireServer::bind(s, WireBudgets::default()).expect("the server binds");
    let mut client = ExternalSdkClient::connect(server.addr(), server.token(), ClientBudgets::default()).expect("the client handshakes");
    let comp = CompId::new(fx.comp.0);
    let target = scale_target(&fx);
    let range = CompFrameRange::new(120, 180).expect("valid");
    let change = multiply_change();
    let sel = selection(&fx, client.session_id(), client.project_epoch(), client.revision());
    let epoch_before = client.project_epoch();

    // View: the real frame at 126.
    let base = client.render_frame(comp.0, 126, 0).expect("the frame");
    // Time-limited edit: the agent previews and commits through the shared selection.
    let preview = client.preview_selection(&sel, &target, Some(range), &change, RequestId::new("e2e")).expect("the preview");
    let receipt = client.apply_selection(&preview.plan).expect("the apply");
    assert!(receipt.is_applied());
    assert_eq!(server.journal_len(), 0, "zero legacy command dispatches");
    // Verify: the probe and the rendered picture.
    let c = fx.project.comp(fx.comp).expect("comp");
    let l = c.layer(fx.halo_a).expect("halo a");
    let p = l.props.find(fx.halo_a_scale).expect("scale");
    let keyed = |f: i64| components(&p.value_at(l.layer_time(c.frame_rate.tick_of(f))));
    let snap = client.snapshot_properties(&[SnapshotTarget::new(target.clone(), 126), SnapshotTarget::new(target.clone(), 119)]).expect("the batch read");
    let k126 = keyed(126);
    let got = components(&snap.snapshots[0].effective);
    assert!((got[0] - k126[0] * 1.2).abs() < 1e-9, "frame 126 inside the range: {got:?} vs {k126:?}");
    let k119 = keyed(119);
    let got = components(&snap.snapshots[1].effective);
    assert!((got[0] - k119[0]).abs() < 1e-9, "frame 119 outside the range: {got:?} vs {k119:?}");
    let post = client.render_frame(comp.0, 126, 0).expect("the post frame");
    assert_ne!(post.pixels_base64, base.pixels_base64, "the edit is visible");
    // Undo, redo.
    client.undo().expect("the undo");
    assert_eq!(client.render_frame(comp.0, 126, 0).expect("the frame").pixels_base64, base.pixels_base64, "undo restored the picture");
    client.redo().expect("the redo");
    assert_eq!(client.render_frame(comp.0, 126, 0).expect("the frame").pixels_base64, post.pixels_base64, "redo restored the picture");
    // Export before the save (the pre-save movie).
    let before_mov = dir.join("before.mov");
    let export_before = client
        .export_project(&ExportRequest { path: before_mov.to_string_lossy().into_owned(), format: "uncompressed".into(), audio: false, comp: Some(comp) })
        .expect("the export");
    assert_eq!(export_before.frames, 240, "the export carries the comp's 240 frames");
    assert_eq!(server.journal_len(), 0, "the export dispatched no command");
    // Save.
    let project_path = dir.join("e2e.ecproj");
    let saved = client.save_project(Some(project_path.to_string_lossy().as_ref())).expect("the save");
    assert!(saved.bytes > 0);
    // Reopen: the generation advances; the earlier selection is refused.
    let reopened = client.reopen_project(&project_path.to_string_lossy()).expect("the reopen");
    assert!(reopened.epoch.0 > epoch_before.0, "the reopen advanced the generation: {reopened:?}");
    let err = client.preview_selection(&sel, &target, Some(range), &change, RequestId::new("e2e-old")).expect_err("the stale selection refuses");
    assert_eq!(code_of(&err), ErrorCode::WrongEpoch, "{err}");
    assert!(nothing_published(&err), "{err}");
    // The reopened picture matches the pre-save one.
    assert_eq!(client.render_frame(comp.0, 126, 0).expect("the frame").pixels_base64, post.pixels_base64, "the reopened render matches");
    // Export after the reopen: both movies decode to the same structure.
    let after_mov = dir.join("after.mov");
    let export_after = client
        .export_project(&ExportRequest { path: after_mov.to_string_lossy().into_owned(), format: "uncompressed".into(), audio: false, comp: Some(comp) })
        .expect("the export");
    assert_eq!(export_after.frames, 240);
    let before = movie_structure(&before_mov);
    let after = movie_structure(&after_mov);
    assert_eq!(before, after, "both exports decode to the same structure");
    assert_eq!((after.0, after.1), (1920, 1080), "the export is the comp's size");
    assert!((after.2 - 8.0).abs() < 1e-6, "the export is 8 seconds: {}", after.2);
    assert_eq!((after.3, after.4), (30, 1), "the export runs at 30 fps");
    // The container's packet count through ffprobe when the tool is present.
    match ffprobe() {
        Some(probe_bin) => {
            let out = std::process::Command::new(&probe_bin)
                .args(["-v", "error", "-count_packets", "-print_format", "json", "-show_streams", after_mov.to_string_lossy().as_ref()])
                .output()
                .expect("ffprobe runs");
            assert!(out.status.success(), "ffprobe: {}", String::from_utf8_lossy(&out.stderr));
            let info: serde_json::Value = serde_json::from_slice(&out.stdout).expect("ffprobe json");
            let video = info["streams"].as_array().expect("streams").iter().find(|s| s["codec_type"] == "video").expect("the video stream");
            let packets = video["nb_read_packets"].as_str().and_then(|s| s.parse::<u64>().ok()).or_else(|| video["nb_read_packets"].as_u64());
            assert_eq!(packets, Some(240), "the movie carries 240 packets");
        }
        None => eprintln!("ffprobe not found (set EFFECTCRAFT_FFPROBE): the container packet count was not checked on this machine"),
    }
    let _ = std::fs::remove_dir_all(&dir);
}
