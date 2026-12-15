//! D06-02..D06-06 + D08 (B1/B2/B4) over real HTTP: the real `ureq`-backed
//! [`HttpCommerceClient`] against an in-process `127.0.0.1:0` loopback server speaking the exact
//! `kinelume-web` JSON contracts — login, devices, revoke, the published public key, license
//! issue with a **real Ed25519 verify**, the export reserve/settle/release flow with the Free
//! quota, the B4 catalog/budget-guard/estimate/submit/heartbeat/settle lifecycle and the signed
//! R2 upload/download round trip. No live `kinelume.dev` / `staging.kinelume.dev` is ever hit.

use std::sync::Arc;

use effectcraft_commerce::license::{LicenseExpectations, LicensePublicKey, LicenseState, RevocationList, verify_license_token};
use effectcraft_commerce::region::{CommerceMode, RegionId};
use effectcraft_commerce::{
    ApiError, ApiRequest, CloudEstimateRequest, CloudHeartbeatRequest, CloudJobSubmitRequest, CloudSettleRequest, CommerceTransport, ExportReserveRequest,
    HttpCommerceClient, HttpCommerceTransport, HttpMethod, SessionToken,
};
use serde_json::json;

use crate::fixtures;
use crate::miniworker::{self, MiniWorker};

fn login(_worker: &MiniWorker, client: &HttpCommerceClient, device: &str) -> SessionToken {
    let response = client.auth_session("creator@example.test", device, "Test Device", "linux").expect("the login succeeds");
    SessionToken {
        token: response.session_token,
        region: RegionId::Overseas,
        account_id: response.account_id,
        device_id: response.device_id,
        expires_at: response.expires_at,
    }
}

fn client_for(worker: &MiniWorker) -> HttpCommerceClient {
    HttpCommerceClient::with_transport(
        fixtures::overseas(CommerceMode::Enabled),
        worker.server.base_url.clone(),
        Arc::new(HttpCommerceTransport::new()) as Arc<dyn CommerceTransport>,
    )
}

/// The unauthenticated surface answers over real HTTP: health, the license public key (which the
/// client parses as a real SPKI key) and the plan list.
#[test]
fn health_public_key_and_plans_answer_over_real_http() {
    let worker = miniworker::start("overseas");
    let client = client_for(&worker);

    let health = client.health().expect("health answers");
    assert!(health.ok);
    assert_eq!(health.region, "overseas");
    assert!(health.license_signing_configured);

    let key = client.license_public_key().expect("the public key answers");
    assert_eq!(key.algorithm, "Ed25519");
    assert_eq!(key.format, "spki-base64");
    assert_eq!(key.region, "overseas");
    let parsed = LicensePublicKey::from_base64(&key.public_key).expect("the published key parses");
    assert_eq!(parsed.as_raw(), &worker.keys.0.public_raw());

    let plans = client.store_plans().expect("plans answer");
    assert_eq!(plans["ok"], json!(true));
}

/// Login, the device list, the account summary and immediate device revocation over real HTTP.
#[test]
fn login_devices_summary_and_revocation() {
    let worker = miniworker::start("overseas");
    let mut client = client_for(&worker);

    let token = login(&worker, &client, "device-a");
    client.with_session(token).expect("the token is this region's");

    let devices = client.devices().expect("devices answer");
    assert_eq!(devices.devices.len(), 1);
    assert_eq!(devices.devices[0].device_id, "device-a");

    // A second device of the same account joins the list.
    let token_b = login(&worker, &client, "device-b");
    client.with_session(token_b).expect("the second token is this region's");
    let devices = client.devices().expect("devices answer");
    assert_eq!(devices.devices.len(), 2);

    // The summary: a free account, the truthful period and local-export counts, the cloud slot.
    let summary = client.account_summary().expect("the summary answers");
    assert_eq!(summary.plan_tier, "free");
    assert_eq!(summary.region, "overseas");
    assert!(!summary.local_exports.unlimited);
    assert_eq!(summary.local_exports.limit, Some(10));
    assert_eq!(summary.local_exports.available, Some(10));
    assert_eq!(summary.cloud_usage.status, "active_b4");

    // Revoking device-b kills its sessions at once: the next call is refused.
    let revoked = client.revoke_device("device-b").expect("the revoke succeeds");
    assert_eq!(revoked.device_id, "device-b");
    let after = client.account_summary();
    assert!(matches!(&after, Err(ApiError::Server { code, .. }) if code == "DEVICE_REVOKED"), "{after:?}");
}

/// The full B1 license loop over HTTP: the server signs, the client verifies with the published
/// public key — a real Ed25519 verify of a real `${payloadB64}.${signatureB64}` token.
#[test]
fn a_issued_license_verifies_with_the_published_public_key() {
    let worker = miniworker::start("overseas");
    let mut client = client_for(&worker);
    let token = login(&worker, &client, "device-a");
    client.with_session(token).expect("region match");

    let issued = client.issue_license().expect("the license issues");
    assert_eq!(issued.algorithm, "Ed25519");
    assert!(issued.token.contains('.'), "the token is payload.signature");
    assert!(!issued.payload.brand_watermark);
    assert_eq!(issued.payload.local_export_limit, Some(10));

    let published = client.license_public_key().expect("the public key");
    let key = LicensePublicKey::from_base64(&published.public_key).expect("the key parses");
    let expectations = LicenseExpectations { region: RegionId::Overseas, issuing_entity: published.issuing_entity.clone(), device_id: "device-a".into() };
    let now = chrono::DateTime::from(std::time::SystemTime::now());
    let assessment = verify_license_token(&issued.token, &key, &expectations, &RevocationList::new(), now, std::time::Duration::from_secs(72 * 3600))
        .expect("the issued token verifies");
    assert!(matches!(assessment.state, LicenseState::Active { .. }));
    assert_eq!(assessment.payload.jti, issued.payload.jti);
    assert_eq!(assessment.payload.account_id, "overseas:creator@example.test");
    assert_eq!(assessment.payload.plan_tier, "free");
    // The payload the server returned and the payload inside the token are the same document.
    assert_eq!(serde_json::to_value(&assessment.payload).expect("payload serializes"), serde_json::to_value(&issued.payload).expect("payload serializes"));

    // A token bound to another device is refused by the same verification.
    let wrong_device = LicenseExpectations { region: RegionId::Overseas, issuing_entity: published.issuing_entity, device_id: "device-z".into() };
    assert!(verify_license_token(&issued.token, &key, &wrong_device, &RevocationList::new(), now, std::time::Duration::from_secs(3600)).is_err());
}

/// The B2 export flow over HTTP against the server's own ledger: reserve, replay, conflict,
/// settle-once, release, and the Free 11th refusal (`QUOTA_EXHAUSTED`).
#[test]
fn the_export_flow_and_the_free_quota_over_http() {
    let worker = miniworker::start("overseas");
    let mut client = client_for(&worker);
    let token = login(&worker, &client, "device-a");
    client.with_session(token).expect("region match");

    let reserve = |client: &HttpCommerceClient, export_id: &str, idem: &str| -> effectcraft_commerce::ExportReserveResponse {
        client
            .exports_reserve(&ExportReserveRequest {
                idempotency_key: idem.into(),
                export_id: export_id.into(),
                project_version: "rev-1".into(),
                output_spec_hash: "spec-h264".into(),
                units: None,
            })
            .unwrap_or_else(|e| panic!("the reserve of {export_id} failed: {e}"))
    };

    let first = reserve(&client, "exp_1", "idem_1");
    assert!(!first.unlimited);
    assert!(!first.replayed);
    assert_eq!(first.state, "reserved");
    let reservation = first.reservation_id.clone().expect("a reservation id");
    assert_eq!(first.ledger.as_ref().expect("ledger").available, 9);

    // The same request replays.
    let replay = reserve(&client, "exp_1", "idem_1");
    assert!(replay.replayed);
    assert_eq!(replay.reservation_id, Some(reservation.clone()));

    // The same key with a different intent is refused.
    let conflict = client.exports_reserve(&ExportReserveRequest {
        idempotency_key: "idem_1".into(),
        export_id: "exp_other".into(),
        project_version: "rev-1".into(),
        output_spec_hash: "spec-h264".into(),
        units: None,
    });
    assert!(matches!(&conflict, Err(ApiError::Server { code, .. }) if code == "IDEMPOTENCY_CONFLICT"), "{conflict:?}");

    // Settle once with a verified digest; a second settle is a no-op replay.
    let settled = client.exports_settle(&reservation, &"a".repeat(64)).expect("the settle succeeds");
    assert_eq!(settled.state, "settled");
    assert_eq!(settled.ledger.as_ref().expect("ledger").settled, 1);
    let again = client.exports_settle(&reservation, &"a".repeat(64)).expect("the re-settle");
    assert!(again.already_settled);

    // Reserve + release gives the slot back.
    let held = reserve(&client, "exp_2", "idem_2");
    let held_id = held.reservation_id.clone().expect("id");
    let released = client.exports_release(&held_id, "cancelled_or_failed").expect("the release");
    assert_eq!(released.state, "released");
    assert_eq!(released.ledger.as_ref().expect("ledger").reserved, 0);
    // Releasing again is idempotent; releasing a settled reservation is refused.
    let released_again = client.exports_release(&held_id, "cancelled_or_failed").expect("the re-release");
    assert!(released_again.already_released);
    assert!(matches!(client.exports_release(&reservation, "x"), Err(ApiError::Server { code, .. }) if code == "RESERVATION_ALREADY_SETTLED"));

    // Fill the period: nine more final exports (ten settled in total), then the eleventh is
    // refused.
    for i in 3..=11 {
        let r = reserve(&client, &format!("exp_{i}"), &format!("idem_{i}"));
        let id = r.reservation_id.clone().expect("id");
        client.exports_settle(&id, &"b".repeat(64)).expect("settle");
    }
    let eleventh = client.exports_reserve(&ExportReserveRequest {
        idempotency_key: "idem_12".into(),
        export_id: "exp_12".into(),
        project_version: "rev-1".into(),
        output_spec_hash: "spec-h264".into(),
        units: None,
    });
    assert!(matches!(&eleventh, Err(ApiError::Server { status: 403, code, .. }) if code == "QUOTA_EXHAUSTED"), "{eleventh:?}");
}

/// A paid account's reserve comes back unlimited with no reservation (the server's shape), and
/// the member-center summary shows unlimited — never a count.
#[test]
fn a_paid_account_reserves_unlimited() {
    let worker = miniworker::start("overseas");
    let mut client = client_for(&worker);
    let token = login(&worker, &client, "device-a");
    // Seed the paid tier server-side before the next call.
    worker.state.lock().tiers.insert("overseas:creator@example.test".into(), "pro".into());
    client.with_session(token).expect("region match");

    let reserved = client
        .exports_reserve(&ExportReserveRequest {
            idempotency_key: "idem_paid".into(),
            export_id: "exp_paid".into(),
            project_version: "rev-1".into(),
            output_spec_hash: "spec".into(),
            units: None,
        })
        .expect("the paid reserve succeeds");
    assert!(reserved.unlimited);
    assert_eq!(reserved.reservation_id, None, "unlimited tiers hold nothing");
    assert_eq!(reserved.plan_tier.as_deref(), Some("pro"));

    let summary = client.account_summary().expect("summary");
    assert_eq!(summary.plan_tier, "pro");
    assert!(summary.local_exports.unlimited);
    assert_eq!(summary.local_exports.limit, None, "no fabricated remaining count");
}

/// The B4 client-side budget guard: an unlimited budget, an auto top-up, an unconfirmed budget or
/// a non-positive limit is refused **before** any network call — the server never sees the
/// request (business requirements §5.1: Agent 不得自行开启无限预算、自动购买点数或升级会员).
#[test]
fn the_cloud_budget_guard_never_touches_the_network() {
    let worker = miniworker::start("overseas");
    let mut client = client_for(&worker);
    let token = login(&worker, &client, "device-a");
    client.with_session(token).expect("region match");
    worker.state.lock().request_log.clear();

    let base = CloudJobSubmitRequest {
        idempotency_key: "job_1".into(),
        provider: "runpod".into(),
        sku: "sim_1pt_sec".into(),
        authorized_max_credits: 40,
        budget_confirmed: true,
        unlimited_budget: Some(true),
        auto_topup: None,
        estimated_seconds: Some(25.0),
        input_object_key: None,
        output_spec: None,
    };
    assert!(matches!(client.cloud_submit(&base), Err(ApiError::UnlimitedBudgetForbidden)));

    let mut auto = base.clone();
    auto.unlimited_budget = None;
    auto.auto_topup = Some(true);
    assert!(matches!(client.cloud_submit(&auto), Err(ApiError::AutoTopupForbidden)));

    let mut unconfirmed = base.clone();
    unconfirmed.unlimited_budget = None;
    unconfirmed.budget_confirmed = false;
    assert!(matches!(client.cloud_submit(&unconfirmed), Err(ApiError::BudgetNotConfirmed)));

    let mut zero = base.clone();
    zero.unlimited_budget = None;
    zero.authorized_max_credits = 0;
    assert!(matches!(client.cloud_submit(&zero), Err(ApiError::BudgetNotConfirmed)));

    let mut negative = base;
    negative.unlimited_budget = None;
    negative.authorized_max_credits = -5;
    assert!(matches!(client.cloud_submit(&negative), Err(ApiError::BudgetNotConfirmed)));

    // Not one submit request reached the server.
    let log = worker.state.lock().request_log.clone();
    assert!(!log.iter().any(|entry| entry.contains("/api/cloud/jobs/submit")), "the guard refused before the network: {log:?}");
}

/// The B4 job lifecycle over HTTP: estimate, confirmed submit with an atomic reservation, the
/// lease-guarded heartbeat with the budget cap, and settle-once with the replay — the B4 ledger
/// row (100 available, 40 authorized → 60/40 after reserve; 25 used → 75 available, 25 settled,
/// 15 released).
#[test]
fn the_cloud_job_lifecycle_and_the_b4_ledger_row() {
    let worker = miniworker::start("overseas");
    let mut client = client_for(&worker);
    let token = login(&worker, &client, "device-a");
    client.with_session(token).expect("region match");
    {
        let mut state = worker.state.lock();
        state.grants.push(miniworker::GrantRec { source_type: "trial".into(), remaining_credits: 100 });
    }

    let catalog = client.cloud_catalog().expect("the catalog answers");
    assert_eq!(catalog["ok"], json!(true));
    assert!(catalog["skus"].as_array().is_some_and(|skus| !skus.is_empty()));

    let estimate =
        client.cloud_estimate(&CloudEstimateRequest { sku: "sim_1pt_sec".into(), estimated_seconds: 25.0, provider: None }).expect("the estimate answers");
    assert_eq!(estimate.estimated_credits, 25);
    assert_eq!(estimate.available_credits, 100);
    assert!(estimate.requires_explicit_confirmation);

    // The confirmed submit reserves the authorized maximum atomically.
    let submitted = client
        .cloud_submit(&CloudJobSubmitRequest {
            idempotency_key: "job_1".into(),
            provider: "runpod".into(),
            sku: "sim_1pt_sec".into(),
            authorized_max_credits: 40,
            budget_confirmed: true,
            unlimited_budget: None,
            auto_topup: None,
            estimated_seconds: Some(25.0),
            input_object_key: None,
            output_spec: None,
        })
        .expect("the confirmed submit succeeds");
    assert_eq!(submitted.state, "queued");
    assert_eq!(submitted.reserved_credits, Some(40));
    assert_eq!(submitted.summary.as_ref().expect("summary").available_credits, 60, "100 available, 40 reserved");
    let job_id = submitted.job_id.clone();
    let lease = submitted.lease_token.clone().expect("a lease token");

    // A foreign lease token is refused.
    let bad_lease = client.cloud_heartbeat(
        &job_id,
        &CloudHeartbeatRequest {
            lease_token: "lse_forged".into(),
            status: Some("running".into()),
            queue_seconds: None,
            active_seconds: Some(5),
            next_step_estimated_credits: None,
            provider_job_id: None,
        },
    );
    assert!(matches!(&bad_lease, Err(ApiError::Server { code, .. }) if code == "INVALID_LEASE_TOKEN"), "{bad_lease:?}");

    // 25 active seconds at 1 credit/s: running, 25 accrued.
    let beat = client
        .cloud_heartbeat(
            &job_id,
            &CloudHeartbeatRequest {
                lease_token: lease.clone(),
                status: Some("running".into()),
                queue_seconds: Some(3),
                active_seconds: Some(25),
                next_step_estimated_credits: None,
                provider_job_id: None,
            },
        )
        .expect("the heartbeat");
    assert_eq!(beat.state, "running");
    assert_eq!(beat.accrued_credits, 25);

    // The next step would cross the cap: paused at the safe checkpoint, not silently overspent.
    let capped = client
        .cloud_heartbeat(
            &job_id,
            &CloudHeartbeatRequest {
                lease_token: lease.clone(),
                status: Some("running".into()),
                queue_seconds: None,
                active_seconds: Some(25),
                next_step_estimated_credits: Some(20),
                provider_job_id: None,
            },
        )
        .expect("the capped heartbeat");
    assert_eq!(capped.state, "paused_budget");
    assert_eq!(capped.pause_reason.as_deref(), Some("BUDGET_CAP_WOULD_EXCEED"));

    // Settle once: 25 settled, 15 released, 75 available again.
    let settled = client
        .cloud_settle(
            &job_id,
            &CloudSettleRequest {
                outcome: "succeeded".into(),
                receipt_id: "rcpt_1".into(),
                queue_seconds: Some(3),
                active_seconds: Some(25),
                provider_cost_microusd: None,
                output_object_key: None,
                output_sha256: None,
                error_code: None,
            },
        )
        .expect("the settle succeeds");
    assert_eq!(settled["settledCredits"], json!(25));
    assert_eq!(settled["releasedCredits"], json!(15));
    assert_eq!(settled["summary"]["availableCredits"], json!(75));

    // The same receipt replays; a different one on a terminal job conflicts.
    let replay = client
        .cloud_settle(
            &job_id,
            &CloudSettleRequest {
                outcome: "succeeded".into(),
                receipt_id: "rcpt_1".into(),
                queue_seconds: None,
                active_seconds: None,
                provider_cost_microusd: None,
                output_object_key: None,
                output_sha256: None,
                error_code: None,
            },
        )
        .expect("the replay");
    assert_eq!(replay["replayed"], json!(true));
    let conflict = client.cloud_settle(
        &job_id,
        &CloudSettleRequest {
            outcome: "succeeded".into(),
            receipt_id: "rcpt_2".into(),
            queue_seconds: None,
            active_seconds: None,
            provider_cost_microusd: None,
            output_object_key: None,
            output_sha256: None,
            error_code: None,
        },
    );
    assert!(matches!(&conflict, Err(ApiError::Server { code, .. }) if code == "RECEIPT_CONFLICT"), "{conflict:?}");

    // A queue-only platform failure never charges: a second job settles at zero.
    let mut state = worker.state.lock();
    state.grants.push(miniworker::GrantRec { source_type: "trial".into(), remaining_credits: 40 });
    drop(state);
    let failed = client
        .cloud_submit(&CloudJobSubmitRequest {
            idempotency_key: "job_2".into(),
            provider: "runpod".into(),
            sku: "sim_1pt_sec".into(),
            authorized_max_credits: 40,
            budget_confirmed: true,
            unlimited_budget: None,
            auto_topup: None,
            estimated_seconds: None,
            input_object_key: None,
            output_spec: None,
        })
        .expect("the second submit");
    let platform_failure = client
        .cloud_settle(
            &failed.job_id,
            &CloudSettleRequest {
                outcome: "failed_platform".into(),
                receipt_id: "rcpt_3".into(),
                queue_seconds: Some(5),
                active_seconds: Some(0),
                provider_cost_microusd: None,
                output_object_key: None,
                output_sha256: None,
                error_code: Some("WORKER_LOST".into()),
            },
        )
        .expect("the platform-failure settle");
    assert_eq!(platform_failure["settledCredits"], json!(0), "a platform failure never charges the user");
    assert_eq!(platform_failure["releasedCredits"], json!(40));
}

/// The signed storage flow over real HTTP: sign an upload, PUT real PNG bytes to the signed URL,
/// sign a download, GET the bytes back and match the digest — and an over-limit upload is
/// refused at the signed limit.
#[test]
fn the_signed_storage_round_trip() {
    let worker = miniworker::start("overseas");
    let transport = Arc::new(HttpCommerceTransport::new());
    let mut client = HttpCommerceClient::with_transport(
        fixtures::overseas(CommerceMode::Enabled),
        worker.server.base_url.clone(),
        transport.clone() as Arc<dyn CommerceTransport>,
    );
    let token = login(&worker, &client, "device-a");
    client.with_session(token).expect("region match");

    let account = "overseas:creator@example.test";
    let png = {
        let rgba = (0..4 * 4).flat_map(|_| [10u8, 200, 30, 255]).collect::<Vec<u8>>();
        effectcraft_automation::encode_png(4, 4, rgba, 0).expect("a real PNG")
    };

    // Sign the upload, then PUT the bytes to the signed URL over the same transport.
    let signed = client.storage_sign_upload(&format!("tenants/{account}/exports/shot.png"), "exports", Some(300), Some(1024 * 1024)).expect("the upload signs");
    assert_eq!(signed.op, "put");
    assert_eq!(signed.object_key, format!("tenants/{account}/exports/shot.png"));
    let put = transport
        .send(&ApiRequest {
            method: HttpMethod::Put,
            url: signed.signed_url.clone(),
            headers: vec![("content-type".to_string(), "image/png".to_string())],
            body: Some(png.clone()),
        })
        .expect("the PUT reaches the server");
    assert_eq!(put.status, 200);
    let put_body: serde_json::Value = serde_json::from_slice(&put.body).expect("JSON");
    assert_eq!(put_body["ok"], json!(true));
    let put_sha = put_body["sha256"].as_str().expect("sha256").to_string();

    // Sign the download and GET the bytes back.
    let download = client.storage_sign_download(&signed.object_key, "exports").expect("the download signs");
    assert_eq!(download.op, "get");
    let get = transport
        .send(&ApiRequest { method: HttpMethod::Get, url: download.signed_url.clone(), headers: vec![], body: None })
        .expect("the GET reaches the server");
    assert_eq!(get.status, 200);
    assert_eq!(get.body, png, "the downloaded bytes are the uploaded bytes");
    use sha2::Digest;
    let local_sha: String = sha2::Sha256::digest(&png).iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(local_sha, put_sha, "the digest matches the uploaded content");

    // An over-limit upload is refused at the signed limit.
    let small = client.storage_sign_upload(&format!("tenants/{account}/exports/small.png"), "exports", Some(300), Some(4)).expect("signs");
    let too_big = transport
        .send(&ApiRequest { method: HttpMethod::Put, url: small.signed_url, headers: vec![], body: Some(png.clone()) })
        .expect("the PUT reaches the server");
    assert_eq!(too_big.status, 413);

    // A forged token is refused.
    let forged = transport
        .send(&ApiRequest {
            method: HttpMethod::Get,
            url: format!("{}/api/cloud/storage/object?token=forged", worker.server.base_url),
            headers: vec![],
            body: None,
        })
        .expect("the GET reaches the server");
    assert_eq!(forged.status, 403);
}

/// Region isolation across configs: a disabled release makes no calls at all (B0), a domestic
/// client refuses an overseas token, and an overseas response under a domestic config is a
/// region-isolation violation.
#[test]
fn region_isolation_and_disabled_mode_over_http() {
    let worker = miniworker::start("overseas");

    // B0: with commercial services disabled the client never touches the network.
    let disabled = HttpCommerceClient::with_transport(
        fixtures::overseas(CommerceMode::Disabled),
        worker.server.base_url.clone(),
        Arc::new(HttpCommerceTransport::new()) as Arc<dyn CommerceTransport>,
    );
    assert!(matches!(disabled.health(), Err(ApiError::CommerceDisabled)));
    assert!(matches!(disabled.store_plans(), Err(ApiError::CommerceDisabled)));
    assert!(matches!(disabled.account_summary(), Err(ApiError::CommerceDisabled)));
    assert!(worker.state.lock().request_log.is_empty(), "a disabled release made no commerce call");

    // A domestic client refuses the overseas session token outright.
    let mut domestic = HttpCommerceClient::with_transport(
        fixtures::domestic(CommerceMode::Enabled),
        worker.server.base_url.clone(),
        Arc::new(HttpCommerceTransport::new()) as Arc<dyn CommerceTransport>,
    );
    let overseas_token = SessionToken {
        token: "kl_sess_test_1".into(),
        region: RegionId::Overseas,
        account_id: "overseas:creator@example.test".into(),
        device_id: "device-a".into(),
        expires_at: "2027-01-01T00:00:00Z".into(),
    };
    assert!(matches!(domestic.with_session(overseas_token), Err(ApiError::RegionMismatch { .. })));

    // The domestic client's own calls reach the overseas server, and the overseas answer is
    // refused as a region violation (endpoints, accounts and tokens never mix).
    let health = domestic.health();
    assert!(matches!(health, Err(ApiError::RegionMismatch { expected: RegionId::Domestic, .. })), "{health:?}");
}
