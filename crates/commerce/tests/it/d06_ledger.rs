//! D06-05 (B2): the local export quota ledger — the atomic reserve/verify/settle/release cycle,
//! the Free 10-per-period rule, released-slot reuse, replay idempotency, zero-rated purposes,
//! paid unlimited tiers, the last-slot race, cross-month settlement and the truthful member
//! center. Every settle here verifies a **real** file on disk (a PNG written by the workspace's
//! own encoder, probed by `effectcraft_media::probe`) through the engine's `Confinement`.

use std::sync::Arc;

use chrono::{DateTime, Utc};
use effectcraft_commerce::ledger::*;
use effectcraft_commerce::price::{PriceTable, TierId};
use effectcraft_commerce::region::CommerceMode;
use effectcraft_engine::confine::Confinement;
use serde_json::{Value, json};

/// A real 8×8 PNG byte sequence from the workspace's own encoder.
fn png_bytes(rgb: [u8; 3]) -> Vec<u8> {
    let rgba = (0..8 * 8).flat_map(|_| [rgb[0], rgb[1], rgb[2], 255u8]).collect::<Vec<u8>>();
    effectcraft_automation::encode_png(8, 8, rgba, 0).expect("the workspace encoder writes a real PNG")
}

struct Harness {
    dir: tempfile::TempDir,
    gate: ExportQuotaGate,
    verifier: OutputVerifier,
    counter: std::sync::atomic::AtomicU32,
}

fn utc(rfc3339: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(rfc3339).expect("a valid RFC 3339 timestamp").with_timezone(&Utc)
}

fn period_2026_12() -> EntitlementPeriod {
    EntitlementPeriod::server("2026-12", utc("2026-12-01T00:00:00Z"), utc("2027-01-01T00:00:00Z"))
}

impl Harness {
    fn new(mode: CommerceMode, tier: TierId) -> Harness {
        let dir = tempfile::tempdir().expect("temp dir");
        let confinement = Confinement::new(&[dir.path().to_path_buf()], &[dir.path().to_path_buf()]).expect("confinement");
        let gate = ExportQuotaGate::new(mode, tier, &PriceTable::committed(), period_2026_12()).expect("the gate builds");
        Harness { dir, gate, verifier: OutputVerifier::new(confinement), counter: std::sync::atomic::AtomicU32::new(0) }
    }

    /// Write a real PNG into the write root and return its path.
    fn write_output(&self, name: Option<&str>) -> String {
        let n = self.counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let name = name.map(str::to_string).unwrap_or_else(|| format!("export_{n:04}.png"));
        let path = self.dir.path().join(&name);
        std::fs::write(&path, png_bytes([n as u8, 40, 200])).expect("the output writes");
        path.to_string_lossy().into_owned()
    }

    /// Reserve + write + verify + settle one final export, returning the receipt.
    fn deliver(&self, export_id: &str, purpose: DeliveryPurpose) -> SettleReceipt {
        let key = ReservationKey {
            export_id: export_id.into(),
            idempotency_key: format!("idem_{export_id}"),
            frozen_project_version: "rev-1".into(),
            output_spec_hash: "spec-h264-1080p".into(),
            entry_kind: EntryKind::Sdk,
            purpose,
        };
        let receipt = self.gate.reserve(key, 1).expect("the reserve succeeds");
        let path = self.write_output(None);
        self.gate.settle(receipt.reservation_id.as_deref().expect("a reservation id"), &self.verifier, &path, None).expect("the settle succeeds")
    }
}

/// Free: ten successful deliveries settle; the eleventh is refused (`QuotaExceeded`) and the
/// refusal deducts nothing.
#[test]
fn free_allows_ten_deliveries_and_refuses_the_eleventh() {
    let h = Harness::new(CommerceMode::Enabled, TierId::Free);
    for i in 0..10 {
        let settled = h.deliver(&format!("exp_{i}"), DeliveryPurpose::FinalExport);
        assert_eq!(settled.units_counted, 1, "delivery {i} counts once");
        assert_eq!(settled.ledger.settled, i + 1);
        assert_eq!(settled.ledger.available, 10 - (i + 1));
    }
    let counts = h.gate.counts("2026-12");
    assert_eq!((counts.settled, counts.reserved, counts.available), (10, 0, 0), "the B2 row 10/0/0");

    let key = ReservationKey {
        export_id: "exp_10".into(),
        idempotency_key: "idem_10".into(),
        frozen_project_version: "rev-1".into(),
        output_spec_hash: "spec-h264-1080p".into(),
        entry_kind: EntryKind::Sdk,
        purpose: DeliveryPurpose::FinalExport,
    };
    let refused = h.gate.reserve(key, 1);
    assert!(matches!(refused, Err(LedgerError::QuotaExceeded { settled: 10, reserved: 0, available: 0, .. })), "{refused:?}");
    // The refusal deducts nothing.
    assert_eq!(h.gate.counts("2026-12").settled, 10);
}

/// A failed or cancelled export releases its reservation with zero deduction, and the released
/// slot is reusable on retry (B2: 失败、取消、核验不合格、未交付分别复跑).
#[test]
fn released_slots_are_reusable_and_late_receipts_do_not_double_release() {
    let h = Harness::new(CommerceMode::Enabled, TierId::Free);
    for i in 0..8 {
        h.deliver(&format!("exp_{i}"), DeliveryPurpose::FinalExport);
    }
    let key = ReservationKey {
        export_id: "exp_hold".into(),
        idempotency_key: "idem_hold".into(),
        frozen_project_version: "rev-1".into(),
        output_spec_hash: "spec-h264-1080p".into(),
        entry_kind: EntryKind::Sdk,
        purpose: DeliveryPurpose::FinalExport,
    };
    let held = h.gate.reserve(key.clone(), 1).expect("the 9th slot reserves");
    assert_eq!(h.gate.counts("2026-12"), LedgerCounts { settled: 8, reserved: 1, available: 1 }, "8/1/1 while held");

    // A failed export: released, zero deduction.
    let release = h.gate.release(held.reservation_id.as_deref().expect("id"), ReleaseReason::Failed("encode error".into())).expect("release");
    assert!(!release.already_released);
    assert_eq!(h.gate.counts("2026-12"), LedgerCounts { settled: 8, reserved: 0, available: 2 }, "8/0/2 after release");
    // A late duplicate release changes nothing.
    let again = h.gate.release(held.reservation_id.as_deref().expect("id"), ReleaseReason::Cancelled).expect("re-release");
    assert!(again.already_released);
    assert_eq!(h.gate.counts("2026-12").reserved, 0);

    // Re-reserving the same key replays the released receipt (the server's semantics): no new
    // hold appears. The retry is a *new* request — a new idempotency key — and takes the
    // released slot.
    let replay = h.gate.reserve(key.clone(), 1).expect("the replay");
    assert!(replay.replayed);
    assert_eq!(replay.state, ReservationState::Released, "the replay reports the released state");
    assert_eq!(h.gate.counts("2026-12").reserved, 0);
    let mut retry_key = key.clone();
    retry_key.idempotency_key = "idem_hold_retry".into();
    let retry = h.gate.reserve(retry_key, 1).expect("the released slot is reusable");
    assert!(!retry.replayed);
    let path = h.write_output(None);
    h.gate.settle(retry.reservation_id.as_deref().expect("id"), &h.verifier, &path, None).expect("the retry settles");
    assert_eq!(h.gate.counts("2026-12"), LedgerCounts { settled: 9, reserved: 0, available: 1 });

    // A settled reservation can never be released; the last slot still takes one more.
    let settled = h.deliver("exp_late", DeliveryPurpose::FinalExport);
    assert!(matches!(h.gate.release(&settled.reservation_id, ReleaseReason::Cancelled), Err(LedgerError::ReservationAlreadySettled(_))));
    assert_eq!(h.gate.counts("2026-12"), LedgerCounts { settled: 10, reserved: 0, available: 0 });
}

/// Replays, downloads, copies and reopens never double-charge: the same request id with the same
/// intent replays its receipt, settling twice settles once, and changing the output path cannot
/// bypass counting (the path is not part of the key).
#[test]
fn replays_and_path_changes_never_double_charge() {
    let h = Harness::new(CommerceMode::Enabled, TierId::Free);
    let key = ReservationKey {
        export_id: "exp_1".into(),
        idempotency_key: "idem_1".into(),
        frozen_project_version: "rev-1".into(),
        output_spec_hash: "spec-h264-1080p".into(),
        entry_kind: EntryKind::Sdk,
        purpose: DeliveryPurpose::FinalExport,
    };
    let first = h.gate.reserve(key.clone(), 1).expect("first reserve");
    assert!(!first.replayed);

    // The same request replays: same id, same state, no new hold.
    let replay = h.gate.reserve(key.clone(), 1).expect("the replay");
    assert!(replay.replayed);
    assert_eq!(replay.reservation_id, first.reservation_id);
    assert_eq!(h.gate.counts("2026-12").reserved, 1, "the replay holds nothing new");

    // The same key with a different intent (a new version) is refused, the original stands.
    let mut changed = key.clone();
    changed.frozen_project_version = "rev-2".into();
    assert!(matches!(h.gate.reserve(changed, 1), Err(LedgerError::RequestConflict { .. })));

    // Settle at one path; settling the same reservation at another path is a no-op replay.
    let path_a = h.write_output(Some("deliverable_a.png"));
    let path_b = h.write_output(Some("deliverable_b_copy.png"));
    let id = first.reservation_id.as_deref().expect("id").to_string();
    let settled = h.gate.settle(&id, &h.verifier, &path_a, None).expect("settle at path A");
    assert_eq!(settled.units_counted, 1);
    let again = h.gate.settle(&id, &h.verifier, &path_b, None).expect("settle at path B");
    assert!(again.already_settled, "a re-settle never counts twice");
    assert_eq!(again.units_counted, 0);
    assert_eq!(h.gate.counts("2026-12"), LedgerCounts { settled: 1, reserved: 0, available: 9 });
}

/// `Preview`, `InternalMaster` (the EC→FC transparent master render) and `CloudArtifactDownload`
/// never consume local export quota (B2: 预览、代理、EC 中间回片、已交付下载不扣次数).
#[test]
fn zero_rated_purposes_never_consume_quota() {
    let h = Harness::new(CommerceMode::Enabled, TierId::Free);
    for (i, purpose) in
        [DeliveryPurpose::Preview, DeliveryPurpose::InternalMaster, DeliveryPurpose::CloudArtifactDownload, DeliveryPurpose::Preview].iter().enumerate()
    {
        let receipt = h.deliver(&format!("zero_{i}"), *purpose).clone();
        assert_eq!(receipt.units_counted, 0, "{purpose:?} never counts");
    }
    assert_eq!(h.gate.counts("2026-12"), LedgerCounts { settled: 0, reserved: 0, available: 10 }, "the B2 row stays 0/0/10");
    // A real final export still counts normally beside them.
    h.deliver("real_1", DeliveryPurpose::FinalExport);
    assert_eq!(h.gate.counts("2026-12").settled, 1);
}

/// Basic / Pro / Max: unlimited local deliveries — never a refusal, never a fabricated remaining
/// count (付费无限本地导出不得展示虚假的剩余量).
#[test]
fn paid_tiers_are_unlimited() {
    for tier in [TierId::Basic, TierId::Pro, TierId::Max] {
        let h = Harness::new(CommerceMode::Enabled, tier);
        for i in 0..15 {
            let receipt = h.gate.reserve(
                ReservationKey {
                    export_id: format!("exp_{i}"),
                    idempotency_key: format!("idem_{i}"),
                    frozen_project_version: "rev-1".into(),
                    output_spec_hash: "spec".into(),
                    entry_kind: EntryKind::Sdk,
                    purpose: DeliveryPurpose::FinalExport,
                },
                1,
            );
            let receipt = receipt.unwrap_or_else(|e| panic!("{tier} delivery {i} refused: {e}"));
            assert!(receipt.unlimited, "{tier} is unlimited");
            assert_eq!(receipt.state, ReservationState::Unlimited);
        }
    }
}

/// A concurrent race on the last slot allows strictly one winner: nine settled, two threads
/// reserve the tenth — exactly one gets it.
#[test]
fn the_last_slot_race_allows_strictly_one_winner() {
    let dir = tempfile::tempdir().expect("temp dir");
    let confinement = Confinement::new(&[dir.path().to_path_buf()], &[dir.path().to_path_buf()]).expect("confinement");
    let gate = Arc::new(ExportQuotaGate::new(CommerceMode::Enabled, TierId::Free, &PriceTable::committed(), period_2026_12()).expect("gate"));
    let verifier = OutputVerifier::new(confinement);
    for i in 0..9 {
        let key = ReservationKey {
            export_id: format!("exp_{i}"),
            idempotency_key: format!("idem_{i}"),
            frozen_project_version: "rev-1".into(),
            output_spec_hash: "spec".into(),
            entry_kind: EntryKind::Sdk,
            purpose: DeliveryPurpose::FinalExport,
        };
        let receipt = gate.reserve(key, 1).expect("reserve");
        let name = format!("export_{i}.png");
        let path = dir.path().join(&name);
        std::fs::write(&path, png_bytes([i as u8, 9, 9])).expect("write");
        gate.settle(receipt.reservation_id.as_deref().expect("id"), &verifier, &path.to_string_lossy(), None).expect("settle");
    }

    let winners = Arc::new(std::sync::atomic::AtomicU32::new(0));
    let mut handles = Vec::new();
    for thread in 0..2 {
        let gate = gate.clone();
        let winners = winners.clone();
        handles.push(
            std::thread::Builder::new()
                .name(format!("racer_{thread}"))
                .spawn(move || {
                    let key = ReservationKey {
                        export_id: format!("race_{thread}"),
                        idempotency_key: format!("race_idem_{thread}"),
                        frozen_project_version: "rev-1".into(),
                        output_spec_hash: "spec".into(),
                        entry_kind: EntryKind::Sdk,
                        purpose: DeliveryPurpose::FinalExport,
                    };
                    if let Ok(receipt) = gate.reserve(key, 1) {
                        assert_eq!(receipt.state, ReservationState::Reserved);
                        winners.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    }
                })
                .expect("spawn"),
        );
    }
    for handle in handles {
        handle.join().expect("the racer finishes");
    }
    assert_eq!(winners.load(std::sync::atomic::Ordering::SeqCst), 1, "strictly one winner on the last slot");
    assert_eq!(gate.counts("2026-12"), LedgerCounts { settled: 9, reserved: 1, available: 0 });
}

/// A cross-month in-flight export settles against its **original** reservation period; the new
/// period starts fresh from zero. Period boundaries use real `chrono` months — a 28-day
/// February, the 29-day leap February, a 30-day and a 31-day month.
#[test]
fn cross_month_settlement_and_real_month_boundaries() {
    let h = Harness::new(CommerceMode::Enabled, TierId::Free);
    // Nine settled in December, one in flight across the boundary.
    for i in 0..9 {
        h.deliver(&format!("exp_{i}"), DeliveryPurpose::FinalExport);
    }
    let key = ReservationKey {
        export_id: "exp_cross".into(),
        idempotency_key: "idem_cross".into(),
        frozen_project_version: "rev-1".into(),
        output_spec_hash: "spec".into(),
        entry_kind: EntryKind::Sdk,
        purpose: DeliveryPurpose::FinalExport,
    };
    let held = h.gate.reserve(key, 1).expect("reserved in December");
    // The month rolls over while the export is in flight.
    h.gate.advance_period(EntitlementPeriod::server("2027-01", utc("2027-01-01T00:00:00Z"), utc("2027-02-01T00:00:00Z")));
    assert_eq!(h.gate.counts("2027-01"), LedgerCounts { settled: 0, reserved: 0, available: 10 }, "January starts fresh");

    // The delivery lands in January but settles against December (its original period).
    let path = h.write_output(None);
    let settled = h.gate.settle(held.reservation_id.as_deref().expect("id"), &h.verifier, &path, None).expect("settle");
    assert_eq!(settled.period_key, "2026-12", "cross-month settles the original period");
    assert_eq!(h.gate.counts("2026-12"), LedgerCounts { settled: 10, reserved: 0, available: 0 });
    assert_eq!(h.gate.counts("2027-01"), LedgerCounts { settled: 0, reserved: 0, available: 10 });

    // Real month boundaries through chrono: 28-day, leap 29-day, 30-day, 31-day months.
    let feb_2027 = EntitlementPeriod::calendar_month(utc("2027-02-14T12:00:00Z"));
    assert_eq!(feb_2027.key, "2027-02");
    assert_eq!(feb_2027.start, utc("2027-02-01T00:00:00Z"));
    assert_eq!(feb_2027.end, utc("2027-03-01T00:00:00Z"), "a 28-day February ends on March 1st");
    let feb_2028 = EntitlementPeriod::calendar_month(utc("2028-02-29T23:59:59Z"));
    assert_eq!(feb_2028.key, "2028-02");
    assert_eq!(feb_2028.end, utc("2028-03-01T00:00:00Z"), "the leap February ends on March 1st");
    let apr = EntitlementPeriod::calendar_month(utc("2026-04-30T00:00:00Z"));
    assert_eq!(apr.key, "2026-04");
    assert_eq!(apr.end, utc("2026-05-01T00:00:00Z"));
    let jan = EntitlementPeriod::calendar_month(utc("2026-01-31T15:00:00Z"));
    assert_eq!(jan.key, "2026-01");
    assert_eq!(jan.end, utc("2026-02-01T00:00:00Z"));
    // A boundary instant belongs to the new period (半开区间).
    let boundary = EntitlementPeriod::calendar_month(utc("2027-03-01T00:00:00Z"));
    assert_eq!(boundary.key, "2027-03");
    assert!(!feb_2027.contains(utc("2027-03-01T00:00:00Z")));
}

/// With commercial services disabled the gate is unmetered and never refuses: fifty reserves all
/// succeed and nothing is ever charged (B0: 商业服务关闭时上游基础运行与 SDK 测试不受影响).
#[test]
fn disabled_mode_is_unmetered_and_never_refuses() {
    let h = Harness::new(CommerceMode::Disabled, TierId::Free);
    for i in 0..50 {
        let receipt = h
            .gate
            .reserve(
                ReservationKey {
                    export_id: format!("exp_{i}"),
                    idempotency_key: format!("idem_{i}"),
                    frozen_project_version: "rev-1".into(),
                    output_spec_hash: "spec".into(),
                    entry_kind: EntryKind::Sdk,
                    purpose: DeliveryPurpose::FinalExport,
                },
                1,
            )
            .unwrap_or_else(|e| panic!("delivery {i} refused under a disabled release: {e}"));
        assert_eq!(receipt.state, ReservationState::Unmetered);
    }
    assert_eq!(h.gate.counts("2026-12").settled, 0, "a disabled release charges nothing");
}

/// The output verification is real: a missing, empty, out-of-root, digest-mismatched or protected
/// output never settles; a real PNG inside the write roots does.
#[test]
fn output_verification_is_real() {
    let h = Harness::new(CommerceMode::Enabled, TierId::Free);
    // Missing.
    assert!(matches!(h.verifier.verify_file(&h.dir.path().join("nope.png").to_string_lossy(), None), Err(LedgerError::OutputNotVerified(_))));
    // Empty.
    let empty = h.dir.path().join("empty.png");
    std::fs::write(&empty, []).expect("write");
    assert!(matches!(h.verifier.verify_file(&empty.to_string_lossy(), None), Err(LedgerError::OutputNotVerified(_))));
    // Outside the write roots.
    let outside = std::env::temp_dir().join("effectcraft-commerce-outside.png");
    std::fs::write(&outside, png_bytes([1, 2, 3])).expect("write");
    assert!(matches!(h.verifier.verify_file(&outside.to_string_lossy(), None), Err(LedgerError::OutputNotVerified(_))));
    let _ = std::fs::remove_file(&outside);
    // A real PNG verifies, with its SHA-256 digest.
    let good = h.write_output(Some("good.png"));
    let verified = h.verifier.verify_file(&good, None).expect("a real PNG verifies");
    assert!(verified.bytes > 0);
    assert_eq!(verified.sha256.len(), 64);
    // The expected digest must match.
    assert!(h.verifier.verify_file(&good, Some("0".repeat(64).as_str())).is_err(), "a wrong digest is refused");
    assert!(h.verifier.verify_file(&good, Some(&verified.sha256)).is_ok());
    // The source-output guard: an output may never be a protected source.
    let mut guarded = OutputVerifier::new(Confinement::new(&[h.dir.path().to_path_buf()], &[h.dir.path().to_path_buf()]).expect("confinement"));
    guarded.protect_source(h.dir.path().join("good.png"));
    assert!(matches!(guarded.verify_file(&good, None), Err(LedgerError::OutputNotVerified(_))));
}

/// A PNG frame sequence verifies as one delivery: every frame present, the first decoding, and
/// the digest covering all frames; an empty directory is nothing delivered.
#[test]
fn png_sequences_verify_as_one_delivery() {
    let dir = tempfile::tempdir().expect("temp dir");
    let confinement = Confinement::new(&[dir.path().to_path_buf()], &[dir.path().to_path_buf()]).expect("confinement");
    let verifier = OutputVerifier::new(confinement);
    let seq = dir.path().join("sequence");
    std::fs::create_dir(&seq).expect("seq dir");
    for frame in 0..3 {
        std::fs::write(seq.join(format!("frame_{frame:05}.png")), png_bytes([frame as u8, 7, 7])).expect("frame");
    }
    let verified = verifier.verify_png_sequence(&seq.to_string_lossy(), None).expect("the sequence verifies");
    assert_eq!(verified.frames, Some(3));
    assert!(verified.bytes > 0);
    // A missing directory or an empty one delivers nothing.
    assert!(verifier.verify_png_sequence(&dir.path().join("missing").to_string_lossy(), None).is_err());
    let empty = dir.path().join("empty-seq");
    std::fs::create_dir(&empty).expect("empty dir");
    assert!(matches!(verifier.verify_png_sequence(&empty.to_string_lossy(), None), Err(LedgerError::OutputNotVerified(_))));
}

/// Two independent final outputs reserve their two slots **atomically** as one group: from
/// 8/0/2 to 8/2/0, one succeeding and the other failing lands on 9/0/1, and with one slot left
/// the whole group is refused with nothing held (整组拒绝); the user's explicit single-output
/// submission then goes through separately.
#[test]
fn image_sequence_groups_reserve_atomically() {
    let h = Harness::new(CommerceMode::Enabled, TierId::Free);
    for i in 0..8 {
        h.deliver(&format!("exp_{i}"), DeliveryPurpose::FinalExport);
    }
    let key = |name: &str| ReservationKey {
        export_id: name.into(),
        idempotency_key: format!("idem_{name}"),
        frozen_project_version: "rev-1".into(),
        output_spec_hash: "spec-h264-1080p".into(),
        entry_kind: EntryKind::Sdk,
        purpose: DeliveryPurpose::FinalExport,
    };
    // The group: two independent outputs, two slots, all or nothing.
    let group = h.gate.reserve_group(&[(key("group_a"), 1), (key("group_b"), 1)]).expect("the group reserves atomically");
    assert_eq!(group.len(), 2);
    assert_eq!(h.gate.counts("2026-12"), LedgerCounts { settled: 8, reserved: 2, available: 0 }, "8/2/0 while held");
    // One succeeds: 9/1/0. The other fails and releases: 9/0/1.
    let path = h.write_output(None);
    h.gate.settle(group[0].reservation_id.as_deref().expect("id"), &h.verifier, &path, None).expect("the first output settles");
    assert_eq!(h.gate.counts("2026-12"), LedgerCounts { settled: 9, reserved: 1, available: 0 });
    h.gate.release(group[1].reservation_id.as_deref().expect("id"), ReleaseReason::Failed("encode error".into())).expect("the second releases");
    assert_eq!(h.gate.counts("2026-12"), LedgerCounts { settled: 9, reserved: 0, available: 1 }, "9/0/1");
    // With one slot left, a two-output group is refused whole — nothing is held.
    let refused = h.gate.reserve_group(&[(key("group_c"), 1), (key("group_d"), 1)]);
    assert!(matches!(refused, Err(LedgerError::QuotaExceeded { .. })), "{refused:?}");
    assert_eq!(h.gate.counts("2026-12"), LedgerCounts { settled: 9, reserved: 0, available: 1 }, "the refused group holds nothing");
    // The user explicitly switching to a single output submits it separately: it succeeds.
    h.deliver("single", DeliveryPurpose::FinalExport);
    assert_eq!(h.gate.counts("2026-12"), LedgerCounts { settled: 10, reserved: 0, available: 0 });
    // A group replay: the same keys replay their receipts without holding anything new.
    let replayed = h.gate.reserve_group(&[(key("group_a"), 1)]).expect("the replay");
    assert!(replayed[0].replayed);
    assert_eq!(h.gate.counts("2026-12").reserved, 0);
}

/// The member center shows the truthful tier and period, Free remaining vs Paid unlimited, the
/// order/subscription status, and the cloud usage slot — never a fabricated balance, and there is
/// no field anywhere for MCP risk-control counters.
#[test]
fn the_member_center_is_truthful() {
    let free_summary: effectcraft_commerce::AccountSummary = serde_json::from_value(json!({
        "ok": true,
        "accountId": "overseas:creator@example.test",
        "deviceId": "device-a",
        "region": "overseas",
        "issuingEntity": "overseas-individual",
        "planTier": "free",
        "priceTableVersion": "2026-12-overseas-v1",
        "periodStart": "2026-12-01T00:00:00Z",
        "periodEnd": "2027-01-01T00:00:00Z",
        "localExports": { "unlimited": false, "periodKey": "2026-12", "limit": 10, "settled": 4, "reserved": 1, "available": 5 },
        "subscriptions": [],
        "orders": [],
        "devices": [],
        "cloudUsage": {
            "status": "active_b4", "availableCredits": 12, "reservedCredits": 3, "settledCredits": 5,
            "creditsBySource": { "trial": 12 }, "activeConcurrency": 1, "maxConcurrency": 1, "queuePriority": "standard",
            "storageUsedBytes": 0, "storageQuotaBytes": 0, "storageOverQuota": false, "storageByCategory": {}
        }
    }))
    .expect("the free summary parses");
    let view = MemberCenterView::from_summary(&free_summary, true);
    assert_eq!(view.tier, TierId::Free);
    assert_eq!(view.period_start, "2026-12-01T00:00:00Z");
    assert_eq!(view.period_end, "2027-01-01T00:00:00Z");
    assert_eq!(view.local_exports, LocalExportsView::Limited { limit: 10, settled: 4, reserved: 1, available: 5 }, "Free shows its truthful remaining");
    assert!(!view.brand_watermark, "no tier carries a brand watermark");
    assert_eq!(view.cloud_usage.available_credits, 12);
    assert_eq!(view.cloud_usage.storage_quota_bytes, 0);

    let paid_summary: effectcraft_commerce::AccountSummary = serde_json::from_value(json!({
        "ok": true,
        "accountId": "overseas:creator@example.test",
        "deviceId": "device-a",
        "region": "overseas",
        "issuingEntity": "overseas-individual",
        "planTier": "pro",
        "priceTableVersion": "2026-12-overseas-v1",
        "periodStart": "2026-12-01T00:00:00Z",
        "periodEnd": "2027-01-01T00:00:00Z",
        "localExports": { "unlimited": true },
        "subscriptions": [{
            "subscription_id": "sub_1", "plan_tier": "pro", "status": "active",
            "current_period_start": "2026-12-01T00:00:00Z", "current_period_end": "2027-01-01T00:00:00Z",
            "cancel_at_period_end": true, "price_table_version": "2026-12-overseas-v1"
        }],
        "orders": [{ "order_id": "ord_1", "sku": "pro_monthly", "amount_cents": 2500, "currency": "USD", "status": "paid", "price_table_version": "2026-12-overseas-v1", "created_at": "2026-12-01T00:00:00Z" }],
        "devices": [],
        "cloudUsage": { "status": "active_b4", "availableCredits": 800, "reservedCredits": 0, "settledCredits": 0, "creditsBySource": {}, "activeConcurrency": 0, "maxConcurrency": 1, "queuePriority": "standard", "storageUsedBytes": 0, "storageQuotaBytes": 26843545600u64, "storageOverQuota": false, "storageByCategory": {} }
    }))
    .expect("the paid summary parses");
    let view = MemberCenterView::from_summary(&paid_summary, true);
    assert_eq!(view.tier, TierId::Pro);
    assert_eq!(view.local_exports, LocalExportsView::Unlimited, "Paid shows unlimited, never a number");
    assert_eq!(view.subscriptions.len(), 1);
    assert!(view.subscriptions[0].cancel_at_period_end, "the renewal status is truthful");
    assert_eq!(view.orders[0].status, "paid");
    assert_eq!(view.orders[0].currency, "USD");
    assert_eq!(view.cloud_usage.available_credits, 800);

    // The offline view from a license: the granted limit and the device's own counts, nothing invented.
    let payload = effectcraft_commerce::LicensePayload {
        v: 1,
        jti: "lic_1".into(),
        region_id: "overseas".into(),
        issuing_entity: "overseas-individual".into(),
        account_id: "overseas:creator@example.test".into(),
        device_id: "device-a".into(),
        plan_tier: "free".into(),
        price_table_version: "2026-12-overseas-v1".into(),
        issued_at: "2026-12-15T00:00:00Z".into(),
        expires_at: "2026-12-18T00:00:00Z".into(),
        entitlement_period_start: "2026-12-01T00:00:00Z".into(),
        entitlement_period_end: "2027-01-01T00:00:00Z".into(),
        local_export_limit: Some(10),
        local_exports_remaining_hint: Some(6),
        brand_watermark: false,
    };
    let offline = MemberCenterView::from_license(&payload, true, LedgerCounts { settled: 3, reserved: 1, available: 6 }, 10);
    assert_eq!(offline.local_exports, LocalExportsView::Limited { limit: 10, settled: 3, reserved: 1, available: 6 });
    assert_eq!(offline.period_end, "2027-01-01T00:00:00Z");

    // A paid license shows unlimited offline too — never a fabricated remaining count.
    let mut paid_payload = payload;
    paid_payload.plan_tier = "max".into();
    paid_payload.local_export_limit = None;
    let offline_paid = MemberCenterView::from_license(&paid_payload, true, LedgerCounts::default(), 0);
    assert_eq!(offline_paid.local_exports, LocalExportsView::Unlimited);

    // The serialized view carries no risk-control field: the type simply has none.
    let serialized: Value = serde_json::to_value(&view).expect("the view serializes");
    assert!(serialized.get("mcpRequests").is_none() && serialized.get("riskCounters").is_none());
}
