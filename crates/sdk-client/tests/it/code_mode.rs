//! Code Mode (S07's client side, docs/native-sdk.zh-CN.md §1): the batch read, the client-side
//! filter/compose, the validations that refuse before anything is sent, and the budgets and
//! cancellation that publish nothing.

use effectcraft_contracts::error::ErrorCode;
use effectcraft_contracts::ids::RequestId;
use effectcraft_contracts::ops::{ChannelMask, EditPlan, Target};
use effectcraft_contracts::samples::benchmark_keys;
use effectcraft_contracts::time::{CompFrame, CompFrameRange};
use effectcraft_engine::keyframe::Value;
use effectcraft_sdk_client::client::{ClientBudgets, SnapshotTarget};
use effectcraft_sdk_client::code_mode::{ComposerBudgets, PlanComposer};
use effectcraft_sdk_client::server::WireBudgets;
use effectcraft_sdk_client::wire::WireError;

use crate::harness::{bench_target, halo_a_scale, live, second_client, spawn, text_live};

/// The typed refusal's code, asserting the refusal is typed at all.
fn code_of(err: &WireError) -> ErrorCode {
    err.sdk_error().map(|e| e.code).unwrap_or_else(|| panic!("expected a typed refusal, got {err}"))
}

const RANGE: &str = "range";

/// The full Code Mode flow: ONE batch snapshot round trip, the client-side filter, ONE plan and
/// ONE receipt — and the verification read proves the runtime applied exactly that plan.
#[test]
fn batch_read_filter_compose_submit() {
    let (server, mut client, fx) = live();
    let target = bench_target(&fx);
    let mut composer = PlanComposer::new(&mut client, ComposerBudgets::default());
    // ONE batch round trip for both objects (the keyed halo and the unkeyed bench layer).
    let before = composer.counters().round_trips;
    let batch = composer.batch_snapshot(&[SnapshotTarget::new(target.clone(), 126), SnapshotTarget::new(halo_a_scale(&fx), 126)]).expect("the batch read");
    assert_eq!(composer.counters().round_trips - before, 1, "two objects in one round trip");
    // The client-side filter: the unkeyed object is the benchmark target.
    let keyless = batch.snapshots.iter().find(|s| s.raw_keys.is_empty()).expect("the bench layer is unkeyed");
    let keyed = batch.snapshots.iter().find(|s| !s.raw_keys.is_empty()).expect("halo A carries keys");
    composer.observe("bench", keyless).expect("observe the bench layer");
    composer.observe("halo", keyed).expect("observe halo A");
    // Compose: XY × 1.2 on [120,180) on the named bench object.
    composer.add_multiply("bench", CompFrameRange::new(120, 180).expect("range"), ChannelMask::XY, 1.2, false).expect("the operation composes");
    let receipt = composer.submit(RequestId::new("req-code-1")).expect("the submit");
    assert!(receipt.is_applied());
    // The verification read (one more round trip): inside (120,120,100)%, outside (100,100,100)%.
    let verify = composer
        .batch_snapshot(&[SnapshotTarget {
            target: target.clone(),
            frames: vec![CompFrame::new(119), CompFrame::new(126), CompFrame::new(179), CompFrame::new(180)],
        }])
        .expect("the verification read");
    let values: Vec<&Value> = verify.snapshots.iter().map(|s| &s.effective).collect();
    assert_eq!(values[0], &Value::Vec3([100.0, 100.0, 100.0]), "frame 119 is protected");
    assert_eq!(values[1], &Value::Vec3([120.0, 120.0, 100.0]), "frame 126 carries the modifier");
    assert_eq!(values[2], &Value::Vec3([120.0, 120.0, 100.0]), "frame 179 is inside");
    assert_eq!(values[3], &Value::Vec3([100.0, 100.0, 100.0]), "frame 180 is outside");
    // The halo was never touched: its keys are still its own.
    let halo = composer.batch_snapshot(&[SnapshotTarget::new(halo_a_scale(&fx), 126)]).expect("the halo read");
    assert_eq!(halo.snapshots[0].raw_keys.len(), 4);
    assert_eq!(server.journal_len(), 0, "Code Mode never dispatched a legacy command");
    // Three round trips in total: batch read, submit, verification — the loop never called twice.
    assert_eq!(composer.counters().round_trips, 4, "two batch reads and one submit");
}

/// A 60-key grouped write composes and submits in one round trip: the loop body over the keys
/// never calls the runtime (S07).
#[test]
fn sixty_keys_are_one_round_trip() {
    let (server, mut client, fx) = live();
    let target = bench_target(&fx);
    let mut composer = PlanComposer::new(&mut client, ComposerBudgets::default());
    let batch = composer.batch_snapshot(&[SnapshotTarget::new(target.clone(), 0)]).expect("the batch read");
    composer.observe("bench", &batch.snapshots[0]).expect("observe");
    let before = composer.counters().round_trips;
    composer.add_write_keys("bench", benchmark_keys(60), false).expect("the 60 keys compose");
    let receipt = composer.submit(RequestId::new("req-code-60")).expect("the submit");
    assert!(receipt.is_applied());
    assert_eq!(composer.counters().round_trips - before, 1, "60 keys in one round trip");
    let verify = composer.batch_snapshot(&[SnapshotTarget::new(target, 119)]).expect("read back");
    assert_eq!(verify.snapshots[0].raw_keys.len(), 60);
    assert_eq!(verify.snapshots[0].effective, Value::Vec3([104.0, 106.0, 100.0]));
    assert_eq!(server.journal_len(), 0);
}

/// An unobserved name is refused before anything is sent.
#[test]
fn unobserved_name_is_refused_before_sending() {
    let (server, mut client, _fx) = live();
    let mut composer = PlanComposer::new(&mut client, ComposerBudgets::default());
    let before = composer.counters().round_trips;
    let revision = server.revision();
    let err =
        composer.add_multiply("ghost", CompFrameRange::new(120, 180).expect(RANGE), ChannelMask::XY, 1.2, false).expect_err("the unobserved name is refused");
    assert_eq!(code_of(&err), ErrorCode::UnknownTarget);
    assert!(err.sdk_error().is_some_and(|e| e.nothing_published));
    assert_eq!(composer.counters().round_trips, before, "nothing was sent");
    assert_eq!(server.revision(), revision);
    assert_eq!(server.journal_len(), 0);
}

/// A non-numeric object is refused by type before anything is sent; the numeric one composes.
#[test]
fn non_numeric_kind_is_refused() {
    let (_server, mut client, scale, text) = text_live();
    let mut composer = PlanComposer::new(&mut client, ComposerBudgets::default());
    let batch = composer.batch_snapshot(&[SnapshotTarget::new(text.clone(), 0), SnapshotTarget::new(scale.clone(), 0)]).expect("the batch read");
    for snapshot in &batch.snapshots {
        let name = if snapshot.kind == "text" { "title" } else { "scale" };
        composer.observe(name, snapshot).expect("observe");
    }
    let err = composer.add_multiply("title", CompFrameRange::new(10, 20).expect(RANGE), ChannelMask::XY, 1.2, false).expect_err("text cannot be scaled");
    assert_eq!(code_of(&err), ErrorCode::InvalidValue);
    assert!(err.sdk_error().is_some_and(|e| e.nothing_published));
    // The numeric object composes fine.
    composer.add_multiply("scale", CompFrameRange::new(10, 20).expect(RANGE), ChannelMask::XY, 1.2, false).expect("the numeric one");
}

/// Key order and finiteness are validated in the client before anything is sent.
#[test]
fn key_order_and_finiteness_are_validated() {
    let (_server, mut client, scale, _text) = text_live();
    let mut composer = PlanComposer::new(&mut client, ComposerBudgets::default());
    let batch = composer.batch_snapshot(&[SnapshotTarget::new(scale, 0)]).expect("the batch read");
    composer.observe("scale", &batch.snapshots[0]).expect("observe");
    // Descending order.
    let mut keys = benchmark_keys(10);
    keys.reverse();
    let err = composer.add_write_keys("scale", keys, false).expect_err("descending");
    assert_eq!(code_of(&err), ErrorCode::DuplicateKeyTime);
    // A duplicate time (appended out of order).
    let mut keys = benchmark_keys(10);
    keys.push(keys[5].clone());
    let err = composer.add_write_keys("scale", keys, false).expect_err("duplicated");
    assert_eq!(code_of(&err), ErrorCode::DuplicateKeyTime);
    // A non-finite value.
    let mut keys = benchmark_keys(3);
    keys[1].value = Value::Vec3([f64::NAN, 0.0, 0.0]);
    let err = composer.add_write_keys("scale", keys, false).expect_err("NaN");
    assert_eq!(code_of(&err), ErrorCode::InvalidValue);
    // The composition stayed empty: nothing was collected by the refusals.
    assert!(composer.operations().is_empty());
}

/// The composer's budgets refuse before sending: the operation count and the plan size.
#[test]
fn budgets_publish_nothing() {
    let (server, mut client, fx) = live();
    let target = bench_target(&fx);
    // Operation count.
    let tight = ComposerBudgets { max_operations: 1, ..ComposerBudgets::default() };
    let mut composer = PlanComposer::new(&mut client, tight);
    let batch = composer.batch_snapshot(&[SnapshotTarget::new(target.clone(), 0)]).expect("the batch read");
    composer.observe("bench", &batch.snapshots[0]).expect("observe");
    composer.add_multiply("bench", CompFrameRange::new(120, 180).expect(RANGE), ChannelMask::XY, 1.2, false).expect("the first op");
    let err = composer.add_multiply("bench", CompFrameRange::new(10, 20).expect(RANGE), ChannelMask::XY, 1.1, false).expect_err("over the operation budget");
    assert_eq!(code_of(&err), ErrorCode::BudgetExceeded);
    assert!(err.sdk_error().is_some_and(|e| e.nothing_published));
    // Plan size.
    let tiny = ComposerBudgets { max_plan_bytes: 16, ..ComposerBudgets::default() };
    let mut small = PlanComposer::new(&mut client, tiny);
    small.observe("bench", &batch.snapshots[0]).expect("observe");
    small.add_multiply("bench", CompFrameRange::new(120, 180).expect(RANGE), ChannelMask::XY, 1.2, false).expect("the op");
    let err = small.submit(RequestId::new("req-tiny")).expect_err("over the plan-size budget");
    assert_eq!(code_of(&err), ErrorCode::BudgetExceeded);
    // Nothing was published by any refusal.
    assert_eq!(server.revision(), batch.revision.get());
    assert_eq!(server.journal_len(), 0);
    assert_eq!(server.history_depth(), 0);
}

/// A cancelled submission publishes nothing; a fresh request id commits.
#[test]
fn cancel_during_composition_publishes_nothing() {
    let (server, mut client, fx) = live();
    let target = bench_target(&fx);
    let mut composer = PlanComposer::new(&mut client, ComposerBudgets::default());
    let batch = composer.batch_snapshot(&[SnapshotTarget::new(target.clone(), 0)]).expect("the batch read");
    composer.observe("bench", &batch.snapshots[0]).expect("observe");
    composer.add_multiply("bench", CompFrameRange::new(120, 180).expect(RANGE), ChannelMask::XY, 1.2, false).expect("the op");
    let revision = server.revision();
    composer.cancel(Some("req-cancelled")).expect("the cancel arms");
    let err = composer.submit(RequestId::new("req-cancelled")).expect_err("the cancelled submission");
    assert_eq!(code_of(&err), ErrorCode::Cancelled);
    assert!(err.sdk_error().is_some_and(|e| e.nothing_published));
    assert_eq!(server.revision(), revision, "nothing was published");
    assert_eq!(server.journal_len(), 0);
    // The composition survived the refusal: a fresh request id commits it.
    let receipt = composer.submit(RequestId::new("req-fresh")).expect("the fresh submission");
    assert!(receipt.is_applied());
    assert_eq!(server.revision(), revision + 1);
}

/// A plan whose baseline moved on is refused with the typed conflict and publishes nothing.
#[test]
fn stale_baseline_publishes_nothing() {
    let (server, mut client, fx) = live();
    let target = bench_target(&fx);
    let mut composer = PlanComposer::new(&mut client, ComposerBudgets::default());
    let batch = composer.batch_snapshot(&[SnapshotTarget::new(target.clone(), 0)]).expect("the batch read");
    composer.observe("bench", &batch.snapshots[0]).expect("observe");
    composer.add_multiply("bench", CompFrameRange::new(120, 180).expect(RANGE), ChannelMask::XY, 1.2, false).expect("the op");
    let plan = composer.plan(RequestId::new("req-stale")).expect("the plan at the current revision");
    // A second connection advances the revision.
    let mut other = second_client(&server);
    let bump = EditPlan {
        request_id: RequestId::new("req-bump"),
        target: target.clone(),
        expected_revision: composer.revision(),
        operations: vec![effectcraft_contracts::ops::Operation::WriteKeys { keys: benchmark_keys(1), overwrite: false }],
    };
    other.apply_plan(&bump).expect("the unrelated edit");
    let bumped = server.revision();
    drop(composer);
    let err = client.apply_plan(&plan).expect_err("the stale plan");
    assert_eq!(code_of(&err), ErrorCode::VersionConflict);
    assert!(err.sdk_error().is_some_and(|e| e.nothing_published));
    assert_eq!(server.revision(), bumped, "the stale commit published nothing");
    assert_eq!(server.journal_len(), 0);
}

/// One plan edits one property: an operation on a second object is refused as ambiguous.
#[test]
fn one_plan_edits_one_target() {
    let (_server, mut client, fx) = live();
    let mut composer = PlanComposer::new(&mut client, ComposerBudgets::default());
    let batch = composer.batch_snapshot(&[SnapshotTarget::new(bench_target(&fx), 0), SnapshotTarget::new(halo_a_scale(&fx), 0)]).expect("the batch read");
    for (name, snapshot) in [("bench", &batch.snapshots[0]), ("halo", &batch.snapshots[1])] {
        composer.observe(name, snapshot).expect("observe");
    }
    composer.add_multiply("bench", CompFrameRange::new(120, 180).expect(RANGE), ChannelMask::XY, 1.2, false).expect("the first op");
    let err = composer.add_write_keys("halo", benchmark_keys(3), false).expect_err("the other object");
    assert_eq!(code_of(&err), ErrorCode::AmbiguousTarget);
    // The plan still holds exactly the first object's operation.
    assert_eq!(composer.operations().len(), 1);
    let target: Target = bench_target(&fx);
    assert_eq!(composer.plan(RequestId::new("req-one")).expect("the plan").target, target);
}

/// The server's operation budget refuses a composed plan too (the client's default budget allows
/// two operations; the server's does not).
#[test]
fn server_operation_budget_refuses_a_composed_plan() {
    let budgets = WireBudgets { max_operations: 1, ..WireBudgets::default() };
    let (server, mut client, fx) = spawn(budgets, ClientBudgets::default());
    let mut composer = PlanComposer::new(&mut client, ComposerBudgets::default());
    let batch = composer.batch_snapshot(&[SnapshotTarget::new(bench_target(&fx), 0)]).expect("the batch read");
    composer.observe("bench", &batch.snapshots[0]).expect("observe");
    composer.add_multiply("bench", CompFrameRange::new(120, 180).expect(RANGE), ChannelMask::XY, 1.2, false).expect("the first op");
    composer.add_multiply("bench", CompFrameRange::new(10, 20).expect(RANGE), ChannelMask::XY, 1.1, false).expect("the second op");
    let err = composer.submit(RequestId::new("req-server-budget")).expect_err("the server refuses");
    assert_eq!(code_of(&err), ErrorCode::BudgetExceeded);
    assert_eq!(server.journal_len(), 0);
}
