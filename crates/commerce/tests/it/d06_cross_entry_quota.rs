//! D06-06 + D06-07: the same B2 quota vector across **every** commercial exit, on real engine
//! artifacts — the typed in-process SDK export, the Viewer's export route, the local MCP server
//! (`effectcraft-automation`), a standalone composition export and the FilmCraft coordinated
//! full-film sequence export — plus the zero-rated EC internal master, the Free 10th/11th rule,
//! the paid unlimited tiers, failure releasing its slot, and `CommerceMode::Disabled` leaving the
//! upstream SDK and Viewer paths 100% functional (B0).
//!
//! Every delivery here is a real file written by the real engine encoder (or the real FilmCraft
//! compositor) and verified by the real media probe before it settles; nothing is stubbed.

use std::sync::Arc;

use effectcraft_commerce::ledger::*;
use effectcraft_commerce::price::{PriceTable, TierId};
use effectcraft_commerce::region::CommerceMode;
use effectcraft_contracts::ids::CompId;
use effectcraft_engine::Session;
use effectcraft_engine::color::Label;
use effectcraft_engine::confine::Confinement;
use effectcraft_engine::project::{ColorSpace, Comp, ItemId, ItemKind, LayerSource, Project, Solid, build};
use effectcraft_engine::sdk::ExportRequest;
use effectcraft_engine::time::FrameRate;
use effectcraft_filmcraft::fcstate::{FcState, TaskView};
use serde_json::json;

/// The 64×64 / 32×32 two-comp project every fast entry renders: real engine items, real layers,
/// real encoder output — small enough that a dozen exports stay quick.
fn two_comp_project() -> (Project, ItemId, ItemId) {
    let mut project = Project::default();
    project.settings.working_space = Some(ColorSpace::Srgb);
    project.settings.output_space = Some(ColorSpace::Srgb);
    let main = Comp::new(64, 64, FrameRate::FPS_30, FrameRate::FPS_30.tick_of(4));
    let main_item = project.add_item("Main", Label::Sandstone, None, ItemKind::Comp(Arc::new(main.clone())));
    let solo = Comp::new(32, 32, FrameRate::FPS_30, FrameRate::FPS_30.tick_of(2));
    let solo_item = project.add_item("Solo", Label::Cyan, None, ItemKind::Comp(Arc::new(solo.clone())));
    let solid = project.add_item("BG", Label::None, None, ItemKind::Solid(Solid { color: [0.2, 0.5, 0.8], width: 64, height: 64, pixel_aspect: 1.0 }));
    let layer = build::layer(&mut project, &main, "BG", LayerSource::Solid { item: solid }, (64, 64), None);
    project.comp_mut(main_item).expect("the main comp exists").layers.push(layer);
    let solid2 = project.add_item("BG Solo", Label::None, None, ItemKind::Solid(Solid { color: [0.8, 0.4, 0.2], width: 32, height: 32, pixel_aspect: 1.0 }));
    let layer2 = build::layer(&mut project, &solo, "BG", LayerSource::Solid { item: solid2 }, (32, 32), None);
    project.comp_mut(solo_item).expect("the solo comp exists").layers.push(layer2);
    (project, main_item, solo_item)
}

/// A confined export session with the host's real file exporter wired (the way every frontend
/// wires it): the SDK export path is the engine's real pipeline.
fn export_session(write: &std::path::Path, project: Project) -> Session {
    let mut session = Session::default();
    session.replace_project(project, None);
    session.confine(Confinement::new(&[write.to_path_buf()], &[write.to_path_buf()]).expect("the confinement builds"));
    session.exporter = Some(Arc::new(effectcraft_host::FileExporter::default()));
    session
}

fn reservation_key(export_id: &str, entry: EntryKind, purpose: DeliveryPurpose) -> ReservationKey {
    ReservationKey {
        export_id: export_id.into(),
        idempotency_key: format!("idem_{export_id}"),
        frozen_project_version: "rev-1".into(),
        output_spec_hash: "spec-png".into(),
        entry_kind: entry,
        purpose,
    }
}

fn free_gate() -> ExportQuotaGate {
    ExportQuotaGate::new(CommerceMode::Enabled, TierId::Free, &PriceTable::committed(), EntitlementPeriod::calendar_month(crate::miniworker::now_utc()))
        .expect("the gate builds")
}

/// The first PNG file the engine's sequence writer produced in `dir` (the writer numbers frames
/// itself; the tests never assume its padding).
fn first_png(dir: &std::path::Path) -> std::path::PathBuf {
    let mut files: Vec<std::path::PathBuf> = std::fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("cannot list `{}`: {e}", dir.display()))
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().and_then(|x| x.to_str()) == Some("png") && path.is_file())
        .collect();
    files.sort();
    files.into_iter().next().unwrap_or_else(|| panic!("`{}` holds no PNG frame", dir.display()))
}

/// The whole B2 vector on one pass per exit: SDK, Viewer route, local MCP, standalone comp and
/// the FilmCraft full-film export each deliver once and settle once (5 counted deliveries), while
/// the EC internal master, a preview and a cloud-artifact download stay at zero quota — the exact
/// D06-07 rule (EC 回片不计次、FC 成片仅结算一次、预览与云成片下载不扣本地次数).
#[test]
fn the_same_b2_quota_vector_runs_across_every_commercial_exit() {
    let dir = tempfile::tempdir().expect("temp dir");
    let read = dir.path().join("read");
    let write = dir.path().join("write");
    std::fs::create_dir_all(&read).expect("read root");
    std::fs::create_dir_all(&write).expect("write root");
    let gate = free_gate();
    let verifier = OutputVerifier::new(Confinement::new(&[read.clone(), write.clone()], std::slice::from_ref(&write)).expect("confinement"));
    let (project, main_item, solo_item) = two_comp_project();
    let period = gate_period_key();

    // --- Entry 1: the typed in-process SDK export (active comp, PNG sequence). ---
    let mut session_sdk = export_session(&write, project.clone());
    let sdk_hold = gate.reserve(reservation_key("sdk_1", EntryKind::Sdk, DeliveryPurpose::FinalExport), 1).expect("the SDK reserves");
    let sdk_dir = write.join("sdk-seq");
    std::fs::create_dir_all(&sdk_dir).expect("sdk dir");
    let report = session_sdk
        .sdk()
        .export(&ExportRequest { path: sdk_dir.join("shot_[0000].png").to_string_lossy().into_owned(), format: "png".into(), audio: false, comp: None })
        .expect("the SDK exports");
    assert_eq!(report.frames, 4, "the engine rendered every frame");
    gate.settle(sdk_hold.reservation_id.as_deref().expect("id"), &verifier, &sdk_dir.to_string_lossy(), None).expect("the SDK delivery settles");

    // --- Entry 2: the Viewer's export route (the same typed operation the `project.export` RPC runs). ---
    let mut session_viewer = export_session(&write, project.clone());
    let viewer_hold = gate.reserve(reservation_key("viewer_1", EntryKind::ViewerRoute, DeliveryPurpose::FinalExport), 1).expect("the Viewer reserves");
    let viewer_dir = write.join("viewer-seq");
    std::fs::create_dir_all(&viewer_dir).expect("viewer dir");
    let report = effectcraft_viewer::export_project(
        &mut session_viewer,
        &ExportRequest { path: viewer_dir.join("shot_[0000].png").to_string_lossy().into_owned(), format: "png".into(), audio: false, comp: None },
    )
    .expect("the Viewer route exports");
    assert_eq!(report.frames, 4);
    gate.settle(viewer_hold.reservation_id.as_deref().expect("id"), &verifier, &viewer_dir.to_string_lossy(), None).expect("the Viewer delivery settles");

    // --- Entry 3: the local MCP server (effectcraft-automation) writing a real frame file. ---
    let session_mcp = export_session(&write, project.clone());
    let mut backend = effectcraft_automation::Backend::headless(session_mcp);
    backend.confine(Confinement::new(&[read.clone(), write.clone()], std::slice::from_ref(&write)).expect("confinement"));
    let mcp_hold = gate.reserve(reservation_key("mcp_1", EntryKind::LocalMcp, DeliveryPurpose::FinalExport), 1).expect("the MCP reserves");
    let mcp_frame = write.join("mcp-frame.png");
    let _reply = effectcraft_automation::tools::run(
        &mut backend,
        "render_frame",
        &json!({ "path": mcp_frame.to_string_lossy(), "max_side": 0, "comp": main_item.0, "inline": false }),
    )
    .expect("the MCP tool runs");
    assert!(mcp_frame.is_file(), "the MCP wrote a real frame file");
    gate.settle(mcp_hold.reservation_id.as_deref().expect("id"), &verifier, &mcp_frame.to_string_lossy(), None).expect("the MCP delivery settles");

    // --- Entry 4: the standalone composition export (one comp of the project, not the timeline). ---
    let mut session_standalone = export_session(&write, project.clone());
    let solo_hold = gate.reserve(reservation_key("solo_1", EntryKind::StandaloneComp, DeliveryPurpose::FinalExport), 1).expect("the standalone reserves");
    let solo_dir = write.join("solo-seq");
    std::fs::create_dir_all(&solo_dir).expect("solo dir");
    let report = session_standalone
        .sdk()
        .export(&ExportRequest {
            path: solo_dir.join("solo_[0000].png").to_string_lossy().into_owned(),
            format: "png".into(),
            audio: false,
            comp: Some(CompId::new(solo_item.0)),
        })
        .expect("the standalone comp exports");
    assert_eq!(report.frames, 2, "the solo comp is its own length");
    gate.settle(solo_hold.reservation_id.as_deref().expect("id"), &verifier, &solo_dir.to_string_lossy(), None).expect("the standalone delivery settles");

    // --- Entry 5: the FilmCraft coordinated full-film export over real engine-rendered stills. ---
    let plate = read.join("media").join("plate.png");
    std::fs::create_dir_all(plate.parent().expect("parent")).expect("media dir");
    std::fs::copy(first_png(&sdk_dir), &plate).expect("the plate is copied into the read root");
    let mut fc = FcState::new(std::slice::from_ref(&read), std::slice::from_ref(&write)).expect("the FC state builds");
    let created = fc.call("create", &json!({ "name": "CrossEntry", "width": 64, "height": 64, "fps_num": 30, "fps_den": 1, "video_tracks": 1, "audio_tracks": 0, "sample_rate": 48000 })).expect("the project creates");
    let sequence = created["sequence"].as_str().expect("the sequence id").to_string();
    let generation = created["generation"].clone();
    let imported = fc.call("import_media", &json!({ "items": [{ "role": "plate", "path": plate.to_string_lossy() }] })).expect("the media imports");
    let item = imported["items"]["plate"]["item"].as_str().expect("the item id").to_string();
    fc.call(
        "place",
        &json!({ "sequence": sequence, "item": item, "time": "0", "source_in": "0", "duration": FrameRate::FPS_30.tick_of(4).0.to_string(), "new_track": true, "expect_generation": generation }),
    )
    .expect("the clip places");
    let fc_hold = gate.reserve(reservation_key("fc_1", EntryKind::FilmCraftSequence, DeliveryPurpose::FinalExport), 1).expect("the FC reserves");
    let delivery = write.join("fc-delivery");
    std::fs::create_dir_all(&delivery).expect("delivery dir");
    let task = fc.spawn("export_sequence", &json!({ "sequence": sequence, "output_dir": delivery.to_string_lossy() })).expect("the export spawns");
    let mut receipt = None;
    for _ in 0..120 {
        match fc.task_state(&task, Some(2_000)) {
            Some(TaskView::Done(value)) => {
                receipt = Some(value);
                break;
            }
            Some(TaskView::Failed { refusal }) => panic!("the FC export failed: {refusal:?}"),
            _ => {}
        }
    }
    let receipt = receipt.expect("the FC export reaches its terminal state");
    assert_eq!(receipt["frames"]["count"], json!(4), "the full sequence exported");
    gate.settle(fc_hold.reservation_id.as_deref().expect("id"), &verifier, &delivery.join("frames").to_string_lossy(), None).expect("the FC delivery settles");

    // --- Zero-rated: the EC→FC internal master, a preview, and a cloud-artifact download. ---
    // The internal master render (a transparent master for the FC hand-off) never counts.
    let master_hold = gate.reserve(reservation_key("master_1", EntryKind::Sdk, DeliveryPurpose::InternalMaster), 1).expect("the master reserves");
    let master_dir = write.join("master-seq");
    std::fs::create_dir_all(&master_dir).expect("master dir");
    session_sdk
        .sdk()
        .export(&ExportRequest { path: master_dir.join("master_[0000].png").to_string_lossy().into_owned(), format: "png".into(), audio: false, comp: None })
        .expect("the master renders");
    let master_settled =
        gate.settle(master_hold.reservation_id.as_deref().expect("id"), &verifier, &master_dir.to_string_lossy(), None).expect("the master settles");
    assert_eq!(master_settled.units_counted, 0, "the EC internal master never counts");

    // A preview frame through the MCP never counts.
    let preview_hold = gate.reserve(reservation_key("preview_1", EntryKind::LocalMcp, DeliveryPurpose::Preview), 1).expect("the preview reserves");
    let preview_frame = write.join("preview.png");
    let _reply = effectcraft_automation::tools::run(
        &mut backend,
        "render_frame",
        &json!({ "path": preview_frame.to_string_lossy(), "max_side": 32, "comp": main_item.0, "inline": false }),
    )
    .expect("the preview renders");
    let preview_settled =
        gate.settle(preview_hold.reservation_id.as_deref().expect("id"), &verifier, &preview_frame.to_string_lossy(), None).expect("the preview settles");
    assert_eq!(preview_settled.units_counted, 0, "a preview never counts");

    // Re-downloading an already-delivered artifact never counts (platform compute reconciles separately).
    let download_hold = gate.reserve(reservation_key("download_1", EntryKind::Sdk, DeliveryPurpose::CloudArtifactDownload), 1).expect("the download reserves");
    let downloaded = write.join("downloaded.png");
    std::fs::copy(&mcp_frame, &downloaded).expect("the artifact downloads");
    let download_settled =
        gate.settle(download_hold.reservation_id.as_deref().expect("id"), &verifier, &downloaded.to_string_lossy(), None).expect("the download settles");
    assert_eq!(download_settled.units_counted, 0, "a cloud-artifact download never counts");

    // --- The vector's result: exactly the five final deliveries counted, the rest at zero. ---
    assert_eq!(gate.counts(&period), LedgerCounts { settled: 5, reserved: 0, available: 5 }, "five entries counted once each, zero-rated entries at zero");
    let views = gate.reservations();
    assert_eq!(views.len(), 8, "every attempt is on the ledger");
    for entry in [EntryKind::Sdk, EntryKind::ViewerRoute, EntryKind::LocalMcp, EntryKind::StandaloneComp, EntryKind::FilmCraftSequence] {
        assert!(views.iter().any(|v| v.key.entry_kind == entry && v.state == ReservationState::Settled), "{entry:?} settled");
    }
    assert!(views.iter().filter(|v| v.key.purpose != DeliveryPurpose::FinalExport).all(|v| v.units == 0), "zero-rated purposes hold no units");
}

/// The Free tier's 10th success and 11th refusal across rotating entry kinds on real exports, and
/// the paid tiers' unlimited deliveries on the same vector.
#[test]
fn the_free_tenth_succeeds_and_the_eleventh_is_refused() {
    let dir = tempfile::tempdir().expect("temp dir");
    let write = dir.path().join("write");
    std::fs::create_dir_all(&write).expect("write root");
    let gate = free_gate();
    let verifier = OutputVerifier::new(Confinement::new(std::slice::from_ref(&write), std::slice::from_ref(&write)).expect("confinement"));
    let (project, _, _) = two_comp_project();
    let mut session = export_session(&write, project);
    let entries = [EntryKind::Sdk, EntryKind::ViewerRoute, EntryKind::LocalMcp, EntryKind::StandaloneComp, EntryKind::FilmCraftSequence];

    for i in 0..10u32 {
        let entry = entries[(i as usize) % entries.len()];
        let hold =
            gate.reserve(reservation_key(&format!("vec_{i}"), entry, DeliveryPurpose::FinalExport), 1).unwrap_or_else(|e| panic!("delivery {i} refused: {e}"));
        let out = write.join(format!("vec-seq-{i}"));
        std::fs::create_dir_all(&out).expect("dir");
        session
            .sdk()
            .export(&ExportRequest { path: out.join("shot_[0000].png").to_string_lossy().into_owned(), format: "png".into(), audio: false, comp: None })
            .expect("the engine exports");
        gate.settle(hold.reservation_id.as_deref().expect("id"), &verifier, &out.to_string_lossy(), None).expect("the delivery settles");
    }
    assert_eq!(gate.counts(&gate_period_key()), LedgerCounts { settled: 10, reserved: 0, available: 0 }, "10/0/0 after ten deliveries");

    // The eleventh is refused, and the refusal deducts nothing.
    let refused = gate.reserve(reservation_key("vec_10", EntryKind::Sdk, DeliveryPurpose::FinalExport), 1);
    assert!(matches!(refused, Err(LedgerError::QuotaExceeded { settled: 10, available: 0, .. })), "{refused:?}");
    assert_eq!(gate.counts(&gate_period_key()).settled, 10);

    // A released slot is reusable on retry (a new request takes it).
    // (Nothing is held here — the vector ended settled — so the retry simply cannot happen on
    // Free; the release path is proven in the failure test below.)

    // The paid tiers run the same vector without ever refusing.
    for tier in [TierId::Basic, TierId::Pro, TierId::Max] {
        let paid = ExportQuotaGate::new(CommerceMode::Enabled, tier, &PriceTable::committed(), EntitlementPeriod::calendar_month(crate::miniworker::now_utc()))
            .expect("the paid gate builds");
        for i in 0..12 {
            let hold = paid
                .reserve(reservation_key(&format!("paid_{tier}_{i}"), EntryKind::Sdk, DeliveryPurpose::FinalExport), 1)
                .unwrap_or_else(|e| panic!("{tier} delivery {i} refused: {e}"));
            assert!(hold.unlimited, "{tier} is unlimited");
            let out = write.join(format!("paid-seq-{tier}-{i}"));
            std::fs::create_dir_all(&out).expect("dir");
            session
                .sdk()
                .export(&ExportRequest { path: out.join("shot_[0000].png").to_string_lossy().into_owned(), format: "png".into(), audio: false, comp: None })
                .expect("the engine exports");
            paid.settle(hold.reservation_id.as_deref().expect("id"), &verifier, &out.to_string_lossy(), None).expect("the paid delivery settles");
        }
    }
}

/// A failed export releases its slot with zero deduction and the retry settles; a delivery that
/// fails verification never settles and its slot stays held until released.
#[test]
fn failures_release_their_slots_and_verification_guards_the_settlement() {
    let dir = tempfile::tempdir().expect("temp dir");
    let read = dir.path().join("read");
    let write = dir.path().join("write");
    std::fs::create_dir_all(&read).expect("read root");
    std::fs::create_dir_all(&write).expect("write root");
    let gate = free_gate();
    let verifier = OutputVerifier::new(Confinement::new(&[read.clone(), write.clone()], std::slice::from_ref(&write)).expect("confinement"));
    let (project, _, _) = two_comp_project();
    let mut session = export_session(&write, project.clone());
    let period = gate_period_key();

    // A failed export: the engine refuses the out-of-root output before anything is written.
    let hold = gate.reserve(reservation_key("fail_1", EntryKind::Sdk, DeliveryPurpose::FinalExport), 1).expect("reserve");
    let outside = std::env::temp_dir().join("effectcraft-commerce-cross-entry-outside.png");
    let failure = session.sdk().export(&ExportRequest { path: outside.to_string_lossy().into_owned(), format: "png".into(), audio: false, comp: None });
    assert!(failure.is_err(), "the engine refuses an out-of-root output");
    let _ = std::fs::remove_file(&outside);
    gate.release(hold.reservation_id.as_deref().expect("id"), ReleaseReason::Failed("the engine refused the path".into())).expect("release");
    assert_eq!(gate.counts(&period), LedgerCounts { settled: 0, reserved: 0, available: 10 }, "zero deduction on failure");

    // A delivery that fails verification (a wrong expected digest) never settles; the slot stays
    // held, and releasing it gives the slot back for the retry.
    let hold = gate.reserve(reservation_key("verify_1", EntryKind::Sdk, DeliveryPurpose::FinalExport), 1).expect("reserve");
    let out = write.join("verify-seq");
    std::fs::create_dir_all(&out).expect("dir");
    session
        .sdk()
        .export(&ExportRequest { path: out.join("shot_[0000].png").to_string_lossy().into_owned(), format: "png".into(), audio: false, comp: None })
        .expect("the engine exports");
    let bad = gate.settle(hold.reservation_id.as_deref().expect("id"), &verifier, &out.to_string_lossy(), Some(&"0".repeat(64)));
    assert!(matches!(bad, Err(LedgerError::OutputNotVerified(_))), "{bad:?}");
    assert_eq!(gate.counts(&period), LedgerCounts { settled: 0, reserved: 1, available: 9 }, "the held slot is not consumed");
    gate.release(hold.reservation_id.as_deref().expect("id"), ReleaseReason::Undelivered).expect("release");
    assert_eq!(gate.counts(&period).reserved, 0);
    // The retry (a new request) settles cleanly.
    let retry = gate.reserve(reservation_key("verify_retry", EntryKind::Sdk, DeliveryPurpose::FinalExport), 1).expect("the retry reserves");
    gate.settle(retry.reservation_id.as_deref().expect("id"), &verifier, &out.to_string_lossy(), None).expect("the retry settles");
    assert_eq!(gate.counts(&period), LedgerCounts { settled: 1, reserved: 0, available: 9 });
}

/// B0: with commercial services disabled the gate is unmetered and the upstream SDK and Viewer
/// export paths run 100% unchanged — real exports, real files, zero quota logic in the way.
#[test]
fn disabled_mode_leaves_the_upstream_sdk_and_viewer_paths_untouched() {
    let dir = tempfile::tempdir().expect("temp dir");
    let write = dir.path().join("write");
    std::fs::create_dir_all(&write).expect("write root");
    let gate =
        ExportQuotaGate::new(CommerceMode::Disabled, TierId::Free, &PriceTable::committed(), EntitlementPeriod::calendar_month(crate::miniworker::now_utc()))
            .expect("the gate builds");
    let verifier = OutputVerifier::new(Confinement::new(std::slice::from_ref(&write), std::slice::from_ref(&write)).expect("confinement"));
    let (project, _, _) = two_comp_project();
    let mut session = export_session(&write, project.clone());

    // The SDK export path works exactly as upstream: no commerce in the way.
    let out = write.join("disabled-sdk");
    std::fs::create_dir_all(&out).expect("dir");
    let report = session
        .sdk()
        .export(&ExportRequest { path: out.join("shot_[0000].png").to_string_lossy().into_owned(), format: "png".into(), audio: false, comp: None })
        .expect("the upstream SDK export runs");
    assert_eq!(report.frames, 4);

    // The Viewer export path too.
    let out2 = write.join("disabled-viewer");
    std::fs::create_dir_all(&out2).expect("dir");
    let report = effectcraft_viewer::export_project(
        &mut session,
        &ExportRequest { path: out2.join("shot_[0000].png").to_string_lossy().into_owned(), format: "png".into(), audio: false, comp: None },
    )
    .expect("the upstream Viewer export runs");
    assert_eq!(report.frames, 4);

    // And the gate itself never refuses or counts under a disabled release.
    for i in 0..12 {
        let hold = gate
            .reserve(reservation_key(&format!("disabled_{i}"), EntryKind::Sdk, DeliveryPurpose::FinalExport), 1)
            .unwrap_or_else(|e| panic!("disabled delivery {i} refused: {e}"));
        assert_eq!(hold.state, ReservationState::Unmetered);
        gate.settle(hold.reservation_id.as_deref().expect("id"), &verifier, &out.to_string_lossy(), None).expect("settle");
    }
    assert_eq!(gate.counts(&gate_period_key()).settled, 0, "a disabled release charges nothing");
}

/// The D00-01 halo artifact (the fixture every engine acceptance runs on) exports through the
/// gate as a real 240-frame delivery: the artifact, the encoder and the verifier all real.
#[test]
fn the_d00_01_halo_artifact_delivers_through_the_gate() {
    let dir = tempfile::tempdir().expect("temp dir");
    let write = dir.path().join("write");
    std::fs::create_dir_all(&write).expect("write root");
    let gate = free_gate();
    let verifier = OutputVerifier::new(Confinement::new(std::slice::from_ref(&write), std::slice::from_ref(&write)).expect("confinement"));
    let fx = effectcraft_host::fixtures::halo_fixture(false).expect("the D00-01 fixture builds");
    let mut session = export_session(&write, fx.project.clone());

    let hold = gate.reserve(reservation_key("halo_1", EntryKind::Sdk, DeliveryPurpose::FinalExport), 1).expect("reserve");
    let out = write.join("halo-seq");
    std::fs::create_dir_all(&out).expect("dir");
    let comp = CompId::new(fx.comp.0);
    let report = session
        .sdk()
        .export(&ExportRequest { path: out.join("halo_[0000].png").to_string_lossy().into_owned(), format: "png".into(), audio: false, comp: Some(comp) })
        .expect("the halo comp exports");
    assert_eq!(report.frames, 240, "the full D00-01 comp renders");
    assert_eq!((report.width, report.height), (1920, 1080));
    let settled = gate.settle(hold.reservation_id.as_deref().expect("id"), &verifier, &out.to_string_lossy(), None).expect("the halo delivery settles");
    assert_eq!(settled.units_counted, 1, "one final delivery counts once");
    assert_eq!(gate.counts(&gate_period_key()), LedgerCounts { settled: 1, reserved: 0, available: 9 });
}

/// The FilmCraft coordinated full-film export delivers through the gate exactly once: a real
/// FC project over real engine-rendered stills, the real FC compositor writing the real delivery,
/// and the frames directory verified as one delivery (FC 成片仅结算一次).
#[test]
fn the_filmcraft_full_film_export_settles_exactly_once() {
    let dir = tempfile::tempdir().expect("temp dir");
    let read = dir.path().join("read");
    let write = dir.path().join("write");
    std::fs::create_dir_all(&read).expect("read root");
    std::fs::create_dir_all(&write).expect("write root");
    let gate = free_gate();
    let verifier = OutputVerifier::new(Confinement::new(&[read.clone(), write.clone()], std::slice::from_ref(&write)).expect("confinement"));

    // Real still media, rendered by the real engine from the real project.
    let (project, _, _) = two_comp_project();
    let mut session = export_session(&write, project);
    let media_dir = write.join("media-src");
    std::fs::create_dir_all(&media_dir).expect("media dir");
    session
        .sdk()
        .export(&ExportRequest { path: media_dir.join("plate_[0000].png").to_string_lossy().into_owned(), format: "png".into(), audio: false, comp: None })
        .expect("the still media renders");
    let plate = read.join("media").join("plate.png");
    std::fs::create_dir_all(plate.parent().expect("parent")).expect("media dir");
    std::fs::copy(first_png(&media_dir), &plate).expect("the plate is copied into the read root");

    // The real FC worker state machine over the confined roots.
    let mut fc = FcState::new(std::slice::from_ref(&read), std::slice::from_ref(&write)).expect("the FC state builds");
    let created = fc.call("create", &json!({ "name": "CrossEntry", "width": 64, "height": 64, "fps_num": 30, "fps_den": 1, "video_tracks": 1, "audio_tracks": 0, "sample_rate": 48000 })).expect("the project creates");
    let sequence = created["sequence"].as_str().expect("the sequence id").to_string();
    let generation = created["generation"].clone();
    let imported = fc.call("import_media", &json!({ "items": [{ "role": "plate", "path": plate.to_string_lossy() }] })).expect("the media imports");
    let item = imported["items"]["plate"]["item"].as_str().expect("the item id").to_string();
    let four_frames = FrameRate::FPS_30.tick_of(4).0;
    fc.call(
        "place",
        &json!({ "sequence": sequence, "item": item, "time": "0", "source_in": "0", "duration": four_frames.to_string(), "new_track": true, "expect_generation": generation }),
    )
    .expect("the clip places");

    // Reserve, run the real export task, wait for its terminal state, verify and settle once.
    let hold = gate.reserve(reservation_key("fc_1", EntryKind::FilmCraftSequence, DeliveryPurpose::FinalExport), 1).expect("reserve");
    let delivery = write.join("fc-delivery");
    std::fs::create_dir_all(&delivery).expect("delivery dir");
    let task = fc.spawn("export_sequence", &json!({ "sequence": sequence, "output_dir": delivery.to_string_lossy() })).expect("the export spawns");
    let mut receipt = None;
    for _ in 0..120 {
        match fc.task_state(&task, Some(2_000)) {
            Some(TaskView::Done(value)) => {
                receipt = Some(value);
                break;
            }
            Some(TaskView::Failed { refusal }) => panic!("the FC export failed: {refusal:?}"),
            _ => {}
        }
    }
    let receipt = receipt.expect("the FC export reaches its terminal state");
    assert_eq!(receipt["frames"]["count"], json!(4), "the full sequence exported");
    assert!(first_png(&delivery.join("frames")).is_file(), "the frames are real files");
    assert!(delivery.join("export_receipt.json").is_file(), "the receipt is real");

    let settled =
        gate.settle(hold.reservation_id.as_deref().expect("id"), &verifier, &delivery.join("frames").to_string_lossy(), None).expect("the FC delivery settles");
    assert_eq!(settled.units_counted, 1, "the full film counts exactly once");
    assert_eq!(gate.counts(&gate_period_key()), LedgerCounts { settled: 1, reserved: 0, available: 9 });

    // A second settle of the same reservation is a replay, never a second charge.
    let again = gate.settle(hold.reservation_id.as_deref().expect("id"), &verifier, &delivery.join("frames").to_string_lossy(), None).expect("the re-settle");
    assert!(again.already_settled);
    assert_eq!(gate.counts(&gate_period_key()).settled, 1);
}

/// The gate's current period key (the tests all run inside one UTC month).
fn gate_period_key() -> String {
    EntitlementPeriod::calendar_month(crate::miniworker::now_utc()).key
}
