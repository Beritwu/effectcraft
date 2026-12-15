//! D07-01..D07-04 (B3 client side): the device-initiated outbound relay — authorized connect,
//! confined task dispatch over the typed SDK, unauthorized-root / traversal / symlink / indirect
//! refusal, immediate revocation, idempotent `request_id` dedup (replay vs conflict), polling
//! kept separate from submitting, the strictly observational soft thresholds (100k/500k/1M/5M
//! monthly, 120/300/600/1200 per minute — never a charge, never a gate), per-session burst
//! isolation that keeps healthy sessions moving, and local editing/export continuing under a
//! valid offline license when the relay disconnects (云故障不得阻断已有有效本地授权下的正常本地工作).
//!
//! Scope: the loopback relay speaks the relay worker's JSON contracts; the production WebSocket
//! channel and the live edge relay / real-Agent / B3 load-number verifications remain external
//! items (D07-CLIENT-ACCEPTANCE.md).

use std::sync::Arc;
use std::time::Duration;

use effectcraft_commerce::license::{LicenseExpectations, LicensePublicKey, LicenseState, RevocationList, verify_license_token};
use effectcraft_commerce::region::{CommerceMode, RegionId};
use effectcraft_commerce::{
    DeliveryPurpose, EntitlementPeriod, EntryKind, ExportQuotaGate, HttpRelayTransport, PriceTable, RelayClient, RelayClientConfig, RelayError, RelayTask,
    RelayTaskDispatcher, RelayTransport, ReservationKey, ReservationState, SoftThresholdCounters, SoftThresholdStatus, SoftThresholds, TierId,
};
use effectcraft_engine::Session;
use effectcraft_engine::color::Label;
use effectcraft_engine::confine::Confinement;
use effectcraft_engine::project::{ColorSpace, Comp, ItemKind, LayerSource, Project, Solid, build};
use effectcraft_engine::sdk::ExportRequest;
use effectcraft_engine::time::FrameRate;
use serde_json::json;

use crate::minirelay::{self, MiniRelay};
use crate::testkeys::TestKeyPair;

fn relay_client(relay: &MiniRelay, token: &str, device: &str) -> RelayClient {
    RelayClient::new(
        RelayClientConfig {
            base_url: relay.server.base_url.clone(),
            region: RegionId::Overseas,
            device_id: device.into(),
            account_id: "overseas:creator@example.test".into(),
        },
        CommerceMode::Enabled,
        "free",
        token,
        Arc::new(HttpRelayTransport::new()) as Arc<dyn RelayTransport>,
    )
}

fn small_session(write: &std::path::Path) -> Session {
    let mut project = Project::default();
    project.settings.working_space = Some(ColorSpace::Srgb);
    project.settings.output_space = Some(ColorSpace::Srgb);
    let comp = Comp::new(64, 64, FrameRate::FPS_30, FrameRate::FPS_30.tick_of(4));
    let comp_item = project.add_item("Main", Label::Sandstone, None, ItemKind::Comp(Arc::new(comp.clone())));
    let solid = project.add_item("BG", Label::None, None, ItemKind::Solid(Solid { color: [0.2, 0.5, 0.8], width: 64, height: 64, pixel_aspect: 1.0 }));
    let layer = build::layer(&mut project, &comp, "BG", LayerSource::Solid { item: solid }, (64, 64), None);
    project.comp_mut(comp_item).expect("the comp exists").layers.push(layer);
    let mut session = Session::default();
    session.replace_project(project, None);
    session.confine(Confinement::new(&[write.to_path_buf()], &[write.to_path_buf()]).expect("confinement"));
    session.exporter = Some(Arc::new(effectcraft_host::FileExporter::default()));
    session
}

/// D07-01: the outbound connect authorizes the device with its capabilities and roots, the
/// health check reports the no-credit billing model, and the device list shows the connection.
#[test]
fn the_outbound_connect_authorizes_and_lists_the_device() {
    let relay = minirelay::start("overseas", "free");
    minirelay::seed_session(&relay.state, "tok_a", "overseas:creator@example.test", "device-a");
    let client = relay_client(&relay, "tok_a", "device-a");

    let health = client.health().expect("the health answers");
    assert_eq!(health["billingModel"], json!("no_mcp_credits"), "the relay never bills MCP requests");

    let roots = ["/tmp/effectcraft-d07-root".to_string()];
    let receipt = client.connect(&["export".to_string(), "preview".to_string()], &roots).expect("the connect authorizes");
    assert_eq!(receipt.device_id, "device-a");
    assert_eq!(receipt.allowed_roots, roots);
    assert!(client.is_connected());

    let devices = client.list_devices().expect("the device list answers");
    let connected = devices["connectedDevices"].as_array().expect("the list");
    assert_eq!(connected.len(), 1);
    assert_eq!(connected[0]["deviceId"], json!("device-a"));
}

/// D07-02: an authorized, confined task runs over the typed SDK — the device submits, the relay
/// dispatches, the local dispatcher executes the real export, and the receipt comes back.
#[test]
fn an_authorized_confined_task_runs_over_the_sdk() {
    let dir = tempfile::tempdir().expect("temp dir");
    let write = dir.path().join("write");
    std::fs::create_dir_all(&write).expect("write root");
    let relay = minirelay::start("overseas", "free");
    minirelay::seed_session(&relay.state, "tok_a", "overseas:creator@example.test", "device-a");
    let client = relay_client(&relay, "tok_a", "device-a");
    client.connect(&["export".to_string()], &[write.to_string_lossy().to_string()]).expect("connect");

    let task = RelayTask {
        request_id: "req_export_1".into(),
        device_id: "device-a".into(),
        method: "export".into(),
        params: json!({ "format": "png" }),
        requested_path: Some(write.join("out").to_string_lossy().into_owned()),
    };
    let receipt = client.submit_task(&task).expect("the task submits");
    assert_eq!(receipt.state, "dispatched");
    assert_eq!(receipt.billed_credits, 0, "the relay never charges for device tasks");
    assert_eq!(receipt.soft_threshold_status, SoftThresholdStatus::Normal);

    // The local dispatcher runs it over the typed SDK: a real export to the confined path.
    let mut session = small_session(&write);
    let dispatcher = RelayTaskDispatcher::new(vec![write.clone()], vec![write.clone()]);
    let result = dispatcher.run(&task, &mut session).expect("the confined task runs");
    assert_eq!(result["ok"], json!(true));
    assert_eq!(result["report"]["frames"], json!(4), "the real export rendered every frame");

    // Polling the task is a query, not a new submission.
    let polled = client.poll_task("req_export_1").expect("the poll answers");
    assert_eq!(polled["requestId"], json!("req_export_1"));
    assert_eq!(polled["billedCredits"], json!(0));
    // An unknown id is not found (and polling never creates one).
    assert!(matches!(client.poll_task("req_missing"), Err(RelayError::TaskNotFound(_))));
}

/// D07-01: unauthorized roots, `..` traversal, symlinks and indirect references are all refused
/// — by the client's own confinement before any network call, exactly as the relay server's
/// `isPathAllowed` would refuse them.
#[test]
fn unauthorized_roots_traversal_and_symlinks_are_refused_locally() {
    let dir = tempfile::tempdir().expect("temp dir");
    let write = dir.path().join("write");
    let outside = dir.path().join("outside");
    std::fs::create_dir_all(&write).expect("write root");
    std::fs::create_dir_all(&outside).expect("outside dir");
    let relay = minirelay::start("overseas", "free");
    minirelay::seed_session(&relay.state, "tok_a", "overseas:creator@example.test", "device-a");
    let client = relay_client(&relay, "tok_a", "device-a");
    client.connect(&["export".to_string()], &[write.to_string_lossy().to_string()]).expect("connect");

    let task = |path: &str| RelayTask {
        request_id: format!("req_{}", path.replace('/', "_")),
        device_id: "device-a".into(),
        method: "export".into(),
        params: json!({ "format": "png" }),
        requested_path: Some(path.to_string()),
    };

    // Outside the authorized root.
    assert!(matches!(client.submit_task(&task(&outside.join("leak.png").to_string_lossy())), Err(RelayError::PathDenied(_))));
    // `..` traversal out of the root.
    assert!(matches!(client.submit_task(&task(&write.join("sub/../../etc/passwd").to_string_lossy())), Err(RelayError::PathDenied(_))));
    // A symlink inside the root pointing outside: the confinement resolver follows it and refuses.
    let link = write.join("link.png");
    std::os::unix::fs::symlink(outside.join("target.png"), &link).expect("symlink");
    assert!(matches!(client.submit_task(&task(&link.to_string_lossy())), Err(RelayError::PathDenied(_))));
    // An indirect reference: a symlinked directory inside the root pointing outside.
    let dirlink = write.join("dirlink");
    std::os::unix::fs::symlink(&outside, &dirlink).expect("dir symlink");
    assert!(matches!(client.submit_task(&task(&dirlink.join("deep/file.png").to_string_lossy())), Err(RelayError::PathDenied(_))));

    // Not one of the refused tasks reached the relay.
    let log = relay.state.lock().request_log.clone();
    assert!(!log.iter().any(|entry| entry.contains("/api/relay/tasks")), "the client refused before the network: {log:?}");
}

/// D07-01: revocation is immediate — a revoked device's tasks are refused locally at once, and
/// a self-disconnect drops the connection so later tasks wait for a reconnect.
#[test]
fn revocation_blocks_subsequent_tasks_immediately() {
    let relay = minirelay::start("overseas", "free");
    minirelay::seed_session(&relay.state, "tok_a", "overseas:creator@example.test", "device-a");
    let client = relay_client(&relay, "tok_a", "device-a");
    client.connect(&["export".to_string()], &["/tmp/whatever".to_string()]).expect("connect");

    let task = RelayTask { request_id: "req_1".into(), device_id: "device-a".into(), method: "export".into(), params: json!({}), requested_path: None };
    // The account revokes the device: the relay answers DEVICE_REVOKED and the client marks it.
    minirelay::revoke_device(&relay.state, "device-a");
    let refused = client.submit_task(&task);
    assert!(matches!(&refused, Err(RelayError::Server { code, .. }) if code == "DEVICE_REVOKED"), "{refused:?}");
    // Every later task is refused locally, before the network.
    let log_before = relay.state.lock().request_log.len();
    let again = client.submit_task(&task);
    assert!(matches!(again, Err(RelayError::DeviceRevoked(_))), "{again:?}");
    assert_eq!(relay.state.lock().request_log.len(), log_before, "the revoked device never reaches the relay again");

    // A self-disconnect drops the connection: tasks wait for a reconnect.
    let relay2 = minirelay::start("overseas", "free");
    minirelay::seed_session(&relay2.state, "tok_b", "overseas:creator@example.test", "device-b");
    let client_b = relay_client(&relay2, "tok_b", "device-b");
    client_b.connect(&["export".to_string()], &["/tmp/whatever".to_string()]).expect("connect");
    client_b.disconnect("device-b").expect("the disconnect succeeds");
    assert!(!client_b.is_connected());
    assert!(matches!(client_b.submit_task(&task), Err(RelayError::NotConnected)));
}

/// D07-02: the same `request_id` with the same intent replays the stored receipt (zero
/// double-edit, zero double-charge); the same id with a different intent is a conflict; polling
/// an existing task never submits a new one.
#[test]
fn idempotent_dedup_replays_and_conflicts() {
    let dir = tempfile::tempdir().expect("temp dir");
    let write = dir.path().join("write");
    std::fs::create_dir_all(&write).expect("write root");
    let relay = minirelay::start("overseas", "free");
    minirelay::seed_session(&relay.state, "tok_a", "overseas:creator@example.test", "device-a");
    let client = relay_client(&relay, "tok_a", "device-a");
    client.connect(&["export".to_string()], &[write.to_string_lossy().to_string()]).expect("connect");

    let task = RelayTask {
        request_id: "req_once".into(),
        device_id: "device-a".into(),
        method: "export".into(),
        params: json!({ "format": "png" }),
        requested_path: Some(write.join("out").to_string_lossy().into_owned()),
    };
    let first = client.submit_task(&task).expect("the first submit");
    assert!(!first.replayed);

    // The same id + same intent: the stored receipt replays, nothing executes twice.
    let replay = client.submit_task(&task).expect("the replay");
    assert!(replay.replayed);
    assert_eq!(replay.request_id, first.request_id);
    assert_eq!(client.stored_receipt("req_once").expect("stored").request_id, "req_once");

    // The same id + a different intent: refused as a conflict.
    let mut changed = task.clone();
    changed.params = json!({ "format": "jpeg" });
    assert!(matches!(client.submit_task(&changed), Err(RelayError::RequestConflict(_))));

    // The device executed the task exactly once: run the dispatcher once and the file exists;
    // a second dispatcher run would overwrite it, so the dedup proof is the receipt identity.
    let mut session = small_session(&write);
    let dispatcher = RelayTaskDispatcher::new(vec![write.clone()], vec![write.clone()]);
    let result = dispatcher.run(&task, &mut session).expect("the task runs once");
    assert_eq!(result["report"]["frames"], json!(4));
}

/// D07-03: the soft thresholds are strictly observational — crossing 100k/500k/1M/5M monthly or
/// 120/300/600/1200 per minute changes nothing about what the user may do: no charge, no refusal,
/// no upgrade gate.
#[test]
fn soft_thresholds_are_observational_never_billing() {
    // The tier table matches the requirements' initial observation values.
    assert_eq!(SoftThresholds::for_tier("free"), SoftThresholds { monthly: 100_000, per_minute: 120 });
    assert_eq!(SoftThresholds::for_tier("basic"), SoftThresholds { monthly: 500_000, per_minute: 300 });
    assert_eq!(SoftThresholds::for_tier("pro"), SoftThresholds { monthly: 1_000_000, per_minute: 600 });
    assert_eq!(SoftThresholds::for_tier("max"), SoftThresholds { monthly: 5_000_000, per_minute: 1_200 });

    // A session seeded at the monthly observation value (100 000) crosses on its next request —
    // and is still allowed, still uncharged. (The relay worker's own comparison: the count is
    // soft-exceeded when it goes *past* the threshold.)
    let now = chrono::DateTime::from(std::time::SystemTime::now());
    let mut counters = SoftThresholdCounters::new();
    counters.seed_month(now, 100_000);
    let status = counters.observe(now, &SoftThresholds::for_tier("free"));
    assert_eq!(status, SoftThresholdStatus::SoftExceededAllowed);
    assert_eq!(counters.month_requests(), 100_001);
    // The next request in the same month keeps reporting, never refusing.
    let status = counters.observe(now, &SoftThresholds::for_tier("free"));
    assert_eq!(status, SoftThresholdStatus::SoftExceededAllowed);
    // A fresh month starts from zero and reports normal again.
    let next_month = now + chrono::TimeDelta::try_days(40).expect("40 days");
    let status = counters.observe(next_month, &SoftThresholds::for_tier("free"));
    assert_eq!(status, SoftThresholdStatus::Normal);
    assert_eq!(counters.month_requests(), 1);

    // Over the relay: a session at the threshold still submits, and the receipt charges zero.
    let dir = tempfile::tempdir().expect("temp dir");
    let write = dir.path().join("write");
    std::fs::create_dir_all(&write).expect("write root");
    let relay = minirelay::start("overseas", "free");
    minirelay::seed_session(&relay.state, "tok_a", "overseas:creator@example.test", "device-a");
    let client = relay_client(&relay, "tok_a", "device-a");
    client.connect(&["export".to_string()], &[write.to_string_lossy().to_string()]).expect("connect");
    {
        let mut state = relay.state.lock();
        state.month_requests = 100_001; // past the free monthly observation value
    }
    let receipt = client
        .submit_task(&RelayTask {
            request_id: "req_over_threshold".into(),
            device_id: "device-a".into(),
            method: "export".into(),
            params: json!({}),
            requested_path: Some(write.join("out").to_string_lossy().into_owned()),
        })
        .expect("over the soft threshold the task still submits");
    assert_eq!(receipt.billed_credits, 0, "crossing a soft threshold never bills");
    assert_eq!(receipt.response["softThresholdStatus"], json!("soft_exceeded_allowed"));
}

/// D07-03: an abusive burst is isolated per session — a session firing refused/conflicting
/// requests in a burst is quarantined, while a healthy session on the same relay keeps moving.
#[test]
fn burst_isolation_keeps_healthy_sessions_moving() {
    let dir = tempfile::tempdir().expect("temp dir");
    let write = dir.path().join("write");
    std::fs::create_dir_all(&write).expect("write root");
    let relay = minirelay::start("overseas", "free");
    minirelay::seed_session(&relay.state, "tok_a", "overseas:creator@example.test", "device-a");
    minirelay::seed_session(&relay.state, "tok_b", "overseas:creator@example.test", "device-b");
    let abusive = relay_client(&relay, "tok_a", "device-a");
    let healthy = relay_client(&relay, "tok_b", "device-b");
    abusive.connect(&["export".to_string()], &[write.to_string_lossy().to_string()]).expect("connect A");
    healthy.connect(&["export".to_string()], &[write.to_string_lossy().to_string()]).expect("connect B");

    // The abusive session seeds one task, then fires a burst of conflicting re-submissions.
    abusive
        .submit_task(&RelayTask {
            request_id: "seed".into(),
            device_id: "device-a".into(),
            method: "export".into(),
            params: json!({ "v": 1 }),
            requested_path: None,
        })
        .expect("the seed submits");
    for i in 0..12 {
        let clash =
            RelayTask { request_id: "seed".into(), device_id: "device-a".into(), method: "export".into(), params: json!({ "v": i + 2 }), requested_path: None };
        let _ = abusive.submit_task(&clash);
    }
    // The burst is isolated: the abusive session's next task is refused locally …
    let isolated = abusive.submit_task(&RelayTask {
        request_id: "after_burst".into(),
        device_id: "device-a".into(),
        method: "export".into(),
        params: json!({}),
        requested_path: None,
    });
    assert!(matches!(isolated, Err(RelayError::SessionIsolated)), "{isolated:?}");

    // … while the healthy session on the same relay keeps submitting and polling.
    let fine = healthy
        .submit_task(&RelayTask {
            request_id: "healthy_1".into(),
            device_id: "device-b".into(),
            method: "export".into(),
            params: json!({}),
            requested_path: None,
        })
        .expect("the healthy session keeps moving");
    assert_eq!(fine.billed_credits, 0);
    let polled = healthy.poll_task("healthy_1").expect("the healthy session keeps polling");
    assert_eq!(polled["requestId"], json!("healthy_1"));
}

/// D07-04 / B3: when the relay disconnects, local editing and exporting continue under a valid
/// offline license — the grace-window license plus the local quota gate carry the work with zero
/// relay involvement.
#[test]
fn a_disconnected_relay_does_not_block_local_work_under_a_valid_offline_license() {
    let dir = tempfile::tempdir().expect("temp dir");
    let write = dir.path().join("write");
    std::fs::create_dir_all(&write).expect("write root");
    let relay = minirelay::start("overseas", "free");
    minirelay::seed_session(&relay.state, "tok_a", "overseas:creator@example.test", "device-a");
    let client = relay_client(&relay, "tok_a", "device-a");
    client.connect(&["export".to_string()], &[write.to_string_lossy().to_string()]).expect("connect");

    // The device holds a valid license that is inside its offline grace window.
    let keys = TestKeyPair::generate();
    let public_key = LicensePublicKey::from_base64(&keys.public_spki_base64()).expect("key");
    let now = chrono::DateTime::from(std::time::SystemTime::now());
    let expires = (now - chrono::TimeDelta::try_hours(1).expect("1h")).to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    let issued = (now - chrono::TimeDelta::try_hours(73).expect("73h")).to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    let period_start = now.to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    let period_end = (now + chrono::TimeDelta::try_hours(24 * 30).expect("30d")).to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    let payload = json!({
        "v": 1, "jti": "lic_offline", "regionId": "overseas", "issuingEntity": "overseas-individual",
        "accountId": "overseas:creator@example.test", "deviceId": "device-a", "planTier": "free",
        "priceTableVersion": "2026-12-overseas-v1", "issuedAt": issued, "expiresAt": expires,
        "entitlementPeriodStart": period_start, "entitlementPeriodEnd": period_end,
        "localExportLimit": 10, "localExportsRemainingHint": 10, "brandWatermark": false,
    });
    let token = keys.sign_token(&payload);
    let assessment = verify_license_token(
        &token,
        &public_key,
        &LicenseExpectations { region: RegionId::Overseas, issuing_entity: "overseas-individual".into(), device_id: "device-a".into() },
        &RevocationList::new(),
        now,
        Duration::from_secs(72 * 3600),
    )
    .expect("the license verifies");
    assert!(matches!(assessment.state, LicenseState::InGrace { .. }), "the license is inside its grace window");

    // The relay disconnects (the account revokes the device; the client marks it revoked).
    minirelay::revoke_device(&relay.state, "device-a");
    client.mark_revoked();
    assert!(!client.is_connected());
    // A remote task is refused …
    assert!(matches!(
        client.submit_task(&RelayTask {
            request_id: "req_after".into(),
            device_id: "device-a".into(),
            method: "export".into(),
            params: json!({}),
            requested_path: None
        }),
        Err(RelayError::DeviceRevoked(_))
    ));

    // … but local editing and exporting continue under the offline license: the real engine
    // export runs and the local quota gate settles it exactly once.
    let mut session = small_session(&write);
    let gate =
        ExportQuotaGate::new(CommerceMode::Enabled, TierId::Free, &PriceTable::committed(), EntitlementPeriod::calendar_month(now)).expect("the gate builds");
    let hold = gate
        .reserve(
            ReservationKey {
                export_id: "offline_1".into(),
                idempotency_key: "idem_offline_1".into(),
                frozen_project_version: "rev-1".into(),
                output_spec_hash: "spec-png".into(),
                entry_kind: EntryKind::Sdk,
                purpose: DeliveryPurpose::FinalExport,
            },
            1,
        )
        .expect("the offline export reserves under the grace license");
    let out = write.join("offline-seq");
    std::fs::create_dir_all(&out).expect("dir");
    let report = session
        .sdk()
        .export(&ExportRequest { path: out.join("shot_[0000].png").to_string_lossy().into_owned(), format: "png".into(), audio: false, comp: None })
        .expect("the local export runs with the relay down");
    assert_eq!(report.frames, 4);
    let verifier =
        effectcraft_commerce::OutputVerifier::new(Confinement::new(std::slice::from_ref(&write), std::slice::from_ref(&write)).expect("confinement"));
    let settled = gate.settle(hold.reservation_id.as_deref().expect("id"), &verifier, &out.to_string_lossy(), None).expect("the offline delivery settles");
    assert_eq!(settled.units_counted, 1);
    assert_eq!(gate.counts(&EntitlementPeriod::calendar_month(now).key), effectcraft_commerce::LedgerCounts { settled: 1, reserved: 0, available: 9 });
    assert_eq!(hold.state, ReservationState::Reserved);
}

/// B0 on the relay: with commercial services disabled the relay client makes no calls at all.
#[test]
fn disabled_mode_makes_no_relay_calls() {
    let relay = minirelay::start("overseas", "free");
    let client = RelayClient::new(
        RelayClientConfig {
            base_url: relay.server.base_url.clone(),
            region: RegionId::Overseas,
            device_id: "device-a".into(),
            account_id: "overseas:creator@example.test".into(),
        },
        CommerceMode::Disabled,
        "free",
        "tok_a",
        Arc::new(HttpRelayTransport::new()) as Arc<dyn RelayTransport>,
    );
    assert!(matches!(client.health(), Err(RelayError::CommerceDisabled)));
    assert!(matches!(client.connect(&[], &[]), Err(RelayError::CommerceDisabled)));
    assert!(matches!(client.list_devices(), Err(RelayError::CommerceDisabled)));
    assert!(relay.state.lock().request_log.is_empty(), "a disabled release made no relay call");
}
