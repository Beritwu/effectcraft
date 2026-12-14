//! S07 (docs/native-sdk.zh-CN.md §5): Code Mode batch read, one-request-one-result commits from
//! outside the process, and cancellation / over-budget / expired previews publishing nothing —
//! plus the zero-legacy-dispatch proof (the session's journal stays empty for the whole path).

use effectcraft_contracts::error::ErrorCode;
use effectcraft_contracts::ids::{CompId, LayerId, PropertyUid, RequestId, Revision};
use effectcraft_contracts::ops::{ChannelMask, EditPlan, Operation, Target};
use effectcraft_contracts::refs::CapabilityId;
use effectcraft_contracts::samples::benchmark_keys;
use effectcraft_contracts::time::{CompFrame, CompFrameRange};
use effectcraft_engine::keyframe::Value;
use effectcraft_sdk_client::client::{ClientBudgets, ExternalSdkClient, SnapshotTarget};
use effectcraft_sdk_client::server::{SdkWireServer, WireBudgets};
use effectcraft_sdk_client::wire::{WireError, base64_decode};

use crate::harness::{bench_session, bench_target, connect, live, second_client, spawn};

/// One multiply plan on the bench test layer's scale.
fn multiply_plan(fx_target: &Target, request: &str, baseline: Revision, factor: f64, start: i64, end: i64) -> EditPlan {
    EditPlan {
        request_id: RequestId::new(request),
        target: fx_target.clone(),
        expected_revision: baseline,
        operations: vec![Operation::Multiply {
            range: CompFrameRange::new(start, end).expect("the range is valid"),
            channels: ChannelMask::XY,
            factor,
            overwrite: false,
        }],
    }
}

/// One grouped-write plan of `n` benchmark keys.
fn write_plan(fx_target: &Target, request: &str, baseline: Revision, n: usize) -> EditPlan {
    EditPlan {
        request_id: RequestId::new(request),
        target: fx_target.clone(),
        expected_revision: baseline,
        operations: vec![Operation::WriteKeys { keys: benchmark_keys(n), overwrite: false }],
    }
}

/// The typed refusal's code, asserting the refusal is typed at all.
fn code_of(err: &WireError) -> ErrorCode {
    err.sdk_error().map(|e| e.code).unwrap_or_else(|| panic!("expected a typed refusal, got {err}"))
}

/// The handshake refuses a foreign token: nothing runs, no connection is counted.
#[test]
fn handshake_refuses_a_foreign_token() {
    let (session, _fx) = bench_session();
    let mut server = SdkWireServer::bind(session, WireBudgets::default()).expect("the server binds");
    let revision = server.revision();
    let err = ExternalSdkClient::connect(server.addr(), "not-the-token", ClientBudgets::default()).expect_err("refused");
    assert!(err.to_string().contains("handshake"), "{err}");
    assert_eq!(server.stats().connections, 0, "the refused connection never served");
    assert_eq!(server.revision(), revision);
    assert_eq!(server.journal_len(), 0);
    server.shutdown();
}

/// One connection carries every kind of call (connection reuse), one round trip each, and the
/// journal stays empty: zero legacy dispatches for the whole path (S07).
#[test]
fn one_connection_carries_every_call_with_zero_dispatches() {
    let (server, mut client, fx) = live();
    let target = bench_target(&fx);
    client.capabilities().expect("capabilities");
    client.snapshot_properties(&[SnapshotTarget::new(target.clone(), 126)]).expect("batch read");
    let plan = multiply_plan(&target, "req-reuse", client.revision(), 1.2, 120, 180);
    let preview = client.preview(&plan).expect("preview");
    client.commit_preview(&preview.plan).expect("commit the preview");
    client.undo().expect("undo");
    client.redo().expect("redo");
    assert_eq!(client.counters().round_trips, 6, "one round trip per call, the handshake apart");
    assert_eq!(server.stats().connections, 1, "every call reused the one connection");
    assert_eq!(server.stats().refused, 0);
    assert_eq!(server.journal_len(), 0, "zero legacy command dispatches");
    assert!(client.counters().bytes_sent > 0 && client.counters().bytes_received > 0);
}

/// The capability table is the runtime's truthful one: what it can do, and why it cannot (a
/// missing capability is reported as such, never silently replaced).
#[test]
fn capabilities_are_reported_truthfully() {
    let (_server, mut client, _fx) = live();
    let caps = client.capabilities().expect("capabilities");
    for id in
        [CapabilityId::BatchRead, CapabilityId::Preview, CapabilityId::Apply, CapabilityId::Undo, CapabilityId::IntervalModifier, CapabilityId::GroupedKeys]
    {
        assert!(caps.is_available(id), "{id:?} is available");
    }
    // Frame delivery belongs to the viewer runtime: reported unavailable, with the reason.
    let delivery = caps.get(CapabilityId::FrameDelivery).expect("FrameDelivery is listed");
    assert!(!delivery.available);
    assert!(delivery.reason.as_deref().is_some_and(|r| !r.is_empty()), "the reason says why");
}

/// A batch read is ONE round trip for every target and frame (S07: the loop body never calls the
/// runtime per frame), with the engine's evaluation order and full key metadata.
#[test]
fn batch_read_is_one_round_trip() {
    let (server, mut client, fx) = live();
    let target = bench_target(&fx);
    let halo = crate::harness::halo_a_scale(&fx);
    let halo_uid = halo.property;
    let frames: Vec<CompFrame> = (60..120).map(CompFrame::new).collect();
    let before = client.counters().round_trips;
    let batch = client.snapshot_properties(&[SnapshotTarget { target: target.clone(), frames }, SnapshotTarget::new(halo, 126)]).expect("the batch read");
    assert_eq!(client.counters().round_trips - before, 1, "61 snapshots in one round trip");
    assert_eq!(server.stats().calls, 1, "the server saw one call");
    assert_eq!(batch.snapshots.len(), 61);
    // The bench layer is unkeyed: every frame reads the static (100,100,100)%.
    for snapshot in &batch.snapshots[..60] {
        assert_eq!(snapshot.effective, Value::Vec3([100.0, 100.0, 100.0]));
        assert!(snapshot.raw_keys.is_empty());
        assert_eq!(snapshot.kind, "vec3");
    }
    // Halo A carries its 4 scale keys with their metadata.
    let halo_snapshot = &batch.snapshots[60];
    assert_eq!(halo_snapshot.raw_keys.len(), 4);
    assert_eq!(halo_snapshot.uid, halo_uid);
}

/// One commit is one request and one result however many keys it carries: one round trip, one
/// history step, one revision, one receipt — and a retry answers the original receipt.
#[test]
fn commit_is_one_request_one_result() {
    let (server, mut client, fx) = live();
    let target = bench_target(&fx);
    let revision = client.revision();
    let history = server.history_depth();
    let before = client.counters().round_trips;
    let plan = write_plan(&target, "req-w60", revision, 60);
    let receipt = client.apply_plan(&plan).expect("the 60-key write commits");
    assert!(receipt.is_applied());
    assert_eq!(receipt.before, revision);
    assert_eq!(receipt.after, Revision::new(revision.get() + 1));
    assert_eq!(client.counters().round_trips - before, 1, "60 keys in one round trip");
    assert_eq!(server.history_depth(), history + 1, "one history step");
    assert_eq!(server.revision(), revision.get() + 1, "one revision");
    assert_eq!(server.receipt_count(), 1);
    assert_eq!(server.journal_len(), 0, "zero legacy command dispatches");
    // The 60 keys read back with their values (the contract key group).
    let batch = client.snapshot_properties(&[SnapshotTarget::new(target.clone(), 119)]).expect("read back");
    let snapshot = &batch.snapshots[0];
    assert_eq!(snapshot.raw_keys.len(), 60);
    assert_eq!(snapshot.effective, Value::Vec3([104.0, 106.0, 100.0]), "the last key's value at frame 119");
    // A retry with the same request id answers the original receipt; nothing is re-applied.
    let retry = client.apply_plan(&plan).expect("the retry");
    assert_eq!(retry.request_id, receipt.request_id);
    assert_eq!(retry.after, receipt.after);
    assert_eq!(server.history_depth(), history + 1);
    assert_eq!(server.revision(), revision.get() + 1);
}

/// A cancelled request is refused before it is dispatched: nothing published, no receipt, no
/// journal entry; a later request under a new id commits normally.
#[test]
fn cancel_publishes_nothing() {
    let (server, mut client, fx) = live();
    let target = bench_target(&fx);
    let revision = client.revision();
    let history = server.history_depth();
    client.cancel(Some("req-cancelled")).expect("the cancel arms");
    let plan = multiply_plan(&target, "req-cancelled", revision, 1.2, 120, 180);
    let err = client.apply_plan(&plan).expect_err("the cancelled request is refused");
    assert_eq!(code_of(&err), ErrorCode::Cancelled);
    assert!(err.sdk_error().is_some_and(|e| e.nothing_published));
    assert_eq!(server.revision(), revision.get(), "the revision did not move");
    assert_eq!(server.history_depth(), history);
    assert_eq!(server.receipt_count(), 0);
    assert_eq!(server.journal_len(), 0);
    // The connection still serves: a fresh request commits.
    let fresh = client.apply_plan(&multiply_plan(&target, "req-fresh", revision, 1.2, 120, 180)).expect("the fresh commit");
    assert!(fresh.is_applied());
    assert_eq!(server.revision(), revision.get() + 1);
}

/// A connection-level cancel refuses the next call on that connection only.
#[test]
fn cancel_next_refuses_only_the_next_call() {
    let (server, mut client, _fx) = live();
    let revision = server.revision();
    client.cancel(None).expect("the cancel arms");
    let err = client.capabilities().expect_err("the next call is refused");
    assert_eq!(code_of(&err), ErrorCode::Cancelled);
    assert!(client.capabilities().is_ok(), "the call after it serves");
    assert_eq!(server.revision(), revision);
    assert_eq!(server.journal_len(), 0);
}

/// An over-budget plan (operation count) is refused before dispatch: nothing published.
#[test]
fn over_budget_operations_publish_nothing() {
    let budgets = WireBudgets { max_operations: 1, ..WireBudgets::default() };
    let (server, mut client, fx) = spawn(budgets, ClientBudgets::default());
    let target = bench_target(&fx);
    let revision = client.revision();
    let plan = EditPlan {
        request_id: RequestId::new("req-two-ops"),
        target: target.clone(),
        expected_revision: revision,
        operations: vec![
            Operation::Multiply { range: CompFrameRange::new(120, 180).expect("range"), channels: ChannelMask::XY, factor: 1.2, overwrite: false },
            Operation::Multiply { range: CompFrameRange::new(10, 20).expect("range"), channels: ChannelMask::XY, factor: 1.1, overwrite: false },
        ],
    };
    let err = client.apply_plan(&plan).expect_err("over the operation budget");
    assert_eq!(code_of(&err), ErrorCode::BudgetExceeded);
    assert!(err.sdk_error().is_some_and(|e| e.nothing_published));
    assert_eq!(server.revision(), revision.get());
    assert_eq!(server.journal_len(), 0);
    assert_eq!(server.history_depth(), 0, "nothing was recorded");
}

/// A request past the wall budget is refused before dispatch: nothing published.
#[test]
fn over_budget_duration_publishes_nothing() {
    let budgets = WireBudgets { max_duration_ms: Some(0), ..WireBudgets::default() };
    let (server, mut client, fx) = spawn(budgets, ClientBudgets::default());
    let target = bench_target(&fx);
    let revision = client.revision();
    let err = client.apply_plan(&multiply_plan(&target, "req-slow", revision, 1.2, 120, 180)).expect_err("past the wall budget");
    assert_eq!(code_of(&err), ErrorCode::BudgetExceeded);
    assert!(err.sdk_error().is_some_and(|e| e.nothing_published));
    assert_eq!(server.revision(), revision.get());
    assert_eq!(server.history_depth(), 0, "nothing was recorded");
    assert_eq!(server.journal_len(), 0);
    // Reads are refused too, and they publish nothing whatever happens.
    let err = client.snapshot_properties(&[SnapshotTarget::new(target, 0)]).expect_err("the read is past the budget");
    assert_eq!(code_of(&err), ErrorCode::BudgetExceeded);
}

/// The client's payload budget refuses an over-budget request before anything is sent.
#[test]
fn over_budget_payload_is_refused_before_sending() {
    let (server, mut client, fx) = spawn(WireBudgets::default(), ClientBudgets { max_payload_bytes: 64, ..ClientBudgets::default() });
    let target = bench_target(&fx);
    let revision = client.revision();
    let before = client.counters().round_trips;
    let err = client.apply_plan(&write_plan(&target, "req-huge", revision, 60)).expect_err("over the client's payload budget");
    assert_eq!(code_of(&err), ErrorCode::BudgetExceeded);
    assert_eq!(client.counters().round_trips, before, "nothing was sent");
    assert_eq!(server.revision(), revision.get());
    assert_eq!(server.journal_len(), 0);
}

/// The response budget replaces an over-budget read with a typed refusal (a read publishes
/// nothing whatever happens).
#[test]
fn over_budget_response_is_refused() {
    let budgets = WireBudgets { max_response_bytes: 512, ..WireBudgets::default() };
    let (_server, mut client, fx) = spawn(budgets, ClientBudgets::default());
    let target = bench_target(&fx);
    let frames: Vec<CompFrame> = (0..60).map(CompFrame::new).collect();
    let err = client.snapshot_properties(&[SnapshotTarget { target, frames }]).expect_err("over the response budget");
    assert_eq!(code_of(&err), ErrorCode::BudgetExceeded);
    assert!(err.sdk_error().is_some_and(|e| e.nothing_published));
}

/// An expired preview publishes nothing: the baseline moved on, the commit is refused with the
/// typed stale-plan error and the project is exactly as the other edit left it.
#[test]
fn stale_preview_publishes_nothing() {
    let (server, mut client, fx) = live();
    let target = bench_target(&fx);
    let revision = client.revision();
    let plan = multiply_plan(&target, "req-preview", revision, 1.2, 120, 180);
    let preview = client.preview(&plan).expect("the preview");
    assert_eq!(preview.baseline, revision);
    assert!(!preview.changes.is_empty(), "the preview lists the difference");
    // An unrelated edit advances the revision (and the history).
    let history = server.history_depth();
    client.apply_plan(&write_plan(&target, "req-other", client.revision(), 1)).expect("the unrelated edit");
    assert_eq!(server.revision(), revision.get() + 1);
    let history_after = server.history_depth();
    assert_eq!(history_after, history + 1);
    let err = client.commit_preview(&preview.plan).expect_err("the stale preview is refused");
    assert_eq!(code_of(&err), ErrorCode::StalePlan);
    assert!(err.sdk_error().is_some_and(|e| e.nothing_published));
    assert_eq!(server.revision(), revision.get() + 1, "the stale commit published nothing");
    assert_eq!(server.history_depth(), history_after, "the stale commit added no history");
    assert_eq!(server.journal_len(), 0);
}

/// The plan reference is single-use: a second commit is refused and publishes nothing.
#[test]
fn plan_ref_is_single_use() {
    let (server, mut client, fx) = live();
    let target = bench_target(&fx);
    let plan = multiply_plan(&target, "req-once", client.revision(), 1.2, 120, 180);
    let preview = client.preview(&plan).expect("the preview");
    let receipt = client.commit_preview(&preview.plan).expect("the first commit");
    assert!(receipt.is_applied());
    let revision = server.revision();
    let history = server.history_depth();
    let err = client.commit_preview(&preview.plan).expect_err("the second commit");
    assert_eq!(code_of(&err), ErrorCode::StalePlan);
    assert!(err.sdk_error().is_some_and(|e| e.nothing_published));
    assert_eq!(server.revision(), revision);
    assert_eq!(server.history_depth(), history);
}

/// A replaced project (generation advanced) refuses the earlier generation's plan reference with
/// the precise wrong-epoch code, publishing nothing.
#[test]
fn wrong_epoch_after_replacement_publishes_nothing() {
    let (server, mut client, fx) = live();
    let target = bench_target(&fx);
    let plan = multiply_plan(&target, "req-epoch", client.revision(), 1.2, 120, 180);
    let preview = client.preview(&plan).expect("the preview");
    let epoch = client.project_epoch();
    client.reset().expect("the project is replaced");
    assert_ne!(client.project_epoch(), epoch, "the replacement advanced the generation");
    let revision = server.revision();
    let err = client.commit_preview(&preview.plan).expect_err("the old-generation reference");
    assert_eq!(code_of(&err), ErrorCode::WrongEpoch);
    assert!(err.sdk_error().is_some_and(|e| e.nothing_published));
    assert_eq!(server.revision(), revision, "nothing was published");
}

/// Undo and redo round-trip the whole plan: the effective value returns and comes back. Each
/// history step is itself one published revision (undo bumps, never decrements).
#[test]
fn undo_redo_round_trip() {
    let (server, mut client, fx) = live();
    let target = bench_target(&fx);
    let plan = multiply_plan(&target, "req-undo", client.revision(), 1.2, 120, 180);
    client.apply_plan(&plan).expect("the commit");
    let read = |client: &mut ExternalSdkClient, frame: i64| {
        let batch = client.snapshot_properties(&[SnapshotTarget::new(target.clone(), frame)]).expect("read");
        batch.snapshots[0].effective.clone()
    };
    assert_eq!(read(&mut client, 126), Value::Vec3([120.0, 120.0, 100.0]));
    let before_undo = client.revision();
    let after_undo = client.undo().expect("undo");
    assert_eq!(after_undo.get(), before_undo.get() + 1, "undo is one published step");
    assert_eq!(read(&mut client, 126), Value::Vec3([100.0, 100.0, 100.0]), "the undo removed the modifier");
    client.redo().expect("redo");
    assert_eq!(read(&mut client, 126), Value::Vec3([120.0, 120.0, 100.0]), "the redo restored it");
    assert_eq!(server.journal_len(), 0);
}

/// `render_frame` returns the frame reference and its raw pixels in one round trip.
#[test]
fn render_frame_returns_frameref_and_pixels() {
    let (_server, mut client, fx) = live();
    let rendered = client.render_frame(fx.comp.0, 126, 64).expect("the render");
    assert_eq!(rendered.frame.comp, CompId::new(fx.comp.0));
    assert_eq!(rendered.frame.requested_frame, CompFrame::new(126));
    assert_eq!(rendered.frame.frame, CompFrame::new(126));
    assert_eq!(rendered.frame.tick, 126 * 8_467_200_000);
    assert_eq!((rendered.frame.fps_num, rendered.frame.fps_den), (30, 1));
    assert_eq!(rendered.frame.pixel_format, "rgba8-srgb");
    assert_eq!(rendered.frame.alpha, "straight");
    assert_eq!(rendered.frame.stride, u64::from(rendered.frame.width) * 4);
    assert!(rendered.frame.width <= 64 && rendered.frame.height <= 64);
    let pixels = base64_decode(&rendered.pixels_base64).expect("the pixels decode");
    assert_eq!(pixels.len(), rendered.frame.width as usize * rendered.frame.height as usize * 4);
}

/// Request dedup crosses connections: the same request id with the same plan answers the original
/// receipt on another connection; the same id with a different plan is refused.
#[test]
fn request_dedup_across_connections() {
    let (server, mut client, fx) = live();
    let target = bench_target(&fx);
    let mut second = second_client(&server);
    let plan = multiply_plan(&target, "req-shared", client.revision(), 1.2, 120, 180);
    let first = client.apply_plan(&plan).expect("the first commit");
    let history = server.history_depth();
    let retry = second.apply_plan(&plan).expect("the retry on another connection");
    assert_eq!(retry.request_id, first.request_id);
    assert_eq!(retry.after, first.after, "the original receipt");
    assert_eq!(server.history_depth(), history, "the retry re-applied nothing");
    // The same request id with a different plan is refused.
    let other = multiply_plan(&target, "req-shared", second.revision(), 1.5, 10, 20);
    let err = second.apply_plan(&other).expect_err("the conflict");
    assert_eq!(code_of(&err), ErrorCode::RequestConflict);
    assert!(err.sdk_error().is_some_and(|e| e.nothing_published));
}

/// The harness targets name the fixture's identities, and a second connection on the same server
/// names the same session (a guard against the fixture or the handshake drifting under the tests).
#[test]
fn harness_targets_name_the_fixture() {
    let (_session, fx) = bench_session();
    let target = bench_target(&fx);
    assert_eq!(target.comp, CompId::new(fx.comp.0));
    assert_eq!(target.layer, LayerId::new(fx.test_layer.0));
    assert_eq!(target.property, PropertyUid::new(fx.test_scale));
    let halo = crate::harness::halo_a_scale(&fx);
    assert_eq!(halo.layer, LayerId::new(fx.halo_a.0));
    let (server, client, _fx) = live();
    let again = connect(server.addr(), server.token(), ClientBudgets::default());
    assert_eq!(again.session_id(), client.session_id(), "both connections name the one session");
    assert_eq!(again.project_epoch(), client.project_epoch());
}
