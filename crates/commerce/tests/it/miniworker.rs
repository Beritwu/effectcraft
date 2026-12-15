//! The in-process mini issuing service for the loopback proofs: the exact endpoint paths, JSON
//! payload and response field names of `kinelume-web/src/worker.ts` and `kinelume-web/src/cloud-b4.ts`
//! (the B1 account/device/license/exports surface and the B4 cloud catalog/estimate/submit/
//! heartbeat/settle/storage-sign surface), served on `127.0.0.1:0` from memory.
//!
//! Two deliberate, documented simplifications versus the live service (both test-only, recorded
//! in D06-ACCEPTANCE.md): the storage signed-token is an opaque server-issued token recorded in
//! the token table instead of the live HMAC envelope carried inside the URL, and the Creem
//! checkout route is out of scope (checkout is a browser flow, D06-03 server-side; the client
//! never calls it).

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use chrono::{DateTime, Utc};
use effectcraft_commerce::EntitlementPeriod;
use serde_json::{Value, json};

use crate::loopback::{LoopbackServer, Request, Shared, TestResponse};
use crate::testkeys::TestKeyPair;

/// The current UTC time (the workspace chrono runs without its `clock` feature).
pub fn now_utc() -> DateTime<Utc> {
    DateTime::from(SystemTime::now())
}

fn rfc3339(dt: DateTime<Utc>) -> String {
    dt.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

fn rfc3339_ms(ms: i64) -> String {
    let secs = ms.div_euclid(1000);
    rfc3339(DateTime::from(SystemTime::UNIX_EPOCH + Duration::from_secs(secs as u64)))
}

fn add_hours(base: DateTime<Utc>, hours: i64) -> DateTime<Utc> {
    base + chrono::TimeDelta::try_hours(hours).expect("a sane hour count")
}

pub struct SessionRec {
    account_id: String,
    device_id: String,
    expires_at: DateTime<Utc>,
    revoked: bool,
}

pub struct DeviceRec {
    account_id: String,
    device_name: String,
    platform: String,
    revoked_at: Option<DateTime<Utc>>,
    last_seen_at: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
}

pub struct LedgerRow {
    reservation_id: String,
    account_id: String,
    period_key: String,
    idempotency_key: String,
    export_id: String,
    project_version: String,
    output_spec_hash: String,
    state: String,
    reason: Option<String>,
    units: u32,
    verified_sha256: Option<String>,
}

/// A cloud credit grant (tests seed trial credits through the shared state).
pub struct GrantRec {
    /// The source (`trial`, `subscription`, `purchased`, `refund_adjustment`).
    pub source_type: String,
    /// The remaining credits.
    pub remaining_credits: u64,
}

pub struct JobRec {
    job_id: String,
    account_id: String,
    idempotency_key: String,
    request_hash: String,
    provider: String,
    sku: String,
    rate_per_minute: u64,
    granularity_sec: u64,
    authorized_max: i64,
    reserved: u64,
    settled: u64,
    released: u64,
    state: String,
    lease_token: String,
    queue_seconds: u64,
    active_seconds: u64,
    receipt_id: Option<String>,
    output_object_key: Option<String>,
    output_sha256: Option<String>,
    outcome: Option<String>,
}

pub struct StoredObject {
    account_id: String,
    bytes: Vec<u8>,
}

#[derive(Clone)]
pub struct StorageTokenRec {
    object_key: String,
    op: String,
    exp_ms: i64,
    account_id: String,
    category: String,
    max_bytes: u64,
}

/// The mini service's state.
pub struct WorkerState {
    pub region: String,
    pub issuing_entity: String,
    pub price_table_version: String,
    pub store_enabled: bool,
    /// The loopback server's own origin, filled in once it is bound (signed URLs are absolute).
    pub origin: String,
    pub sessions: BTreeMap<String, SessionRec>,
    pub devices: BTreeMap<String, DeviceRec>,
    pub tiers: BTreeMap<String, String>,
    pub ledger: Vec<LedgerRow>,
    pub grants: Vec<GrantRec>,
    pub jobs: BTreeMap<String, JobRec>,
    pub objects: BTreeMap<String, StoredObject>,
    pub storage_tokens: BTreeMap<String, StorageTokenRec>,
    pub request_log: Vec<String>,
    pub next_session: u32,
    pub next_jti: u32,
    pub next_job: u32,
    pub next_token: u32,
}

impl WorkerState {
    fn new(region: &str) -> WorkerState {
        WorkerState {
            region: region.to_string(),
            issuing_entity: if region == "overseas" { "overseas-individual" } else { "domestic-company" }.to_string(),
            price_table_version: "2026-12-overseas-v1".to_string(),
            store_enabled: true,
            origin: String::new(),
            sessions: BTreeMap::new(),
            devices: BTreeMap::new(),
            tiers: BTreeMap::new(),
            ledger: Vec::new(),
            grants: Vec::new(),
            jobs: BTreeMap::new(),
            objects: BTreeMap::new(),
            storage_tokens: BTreeMap::new(),
            request_log: Vec::new(),
            next_session: 1,
            next_jti: 1,
            next_job: 1,
            next_token: 1,
        }
    }

    fn tier(&self, account_id: &str) -> String {
        self.tiers.get(account_id).cloned().unwrap_or_else(|| "free".to_string())
    }

    fn counts(&self, account_id: &str, period_key: &str) -> Value {
        let settled: u32 =
            self.ledger.iter().filter(|r| r.account_id == account_id && r.period_key == period_key && r.state == "settled").map(|r| r.units).sum();
        let reserved: u32 =
            self.ledger.iter().filter(|r| r.account_id == account_id && r.period_key == period_key && r.state == "reserved").map(|r| r.units).sum();
        let limit = 10u32;
        json!({ "limit": limit, "settled": settled, "reserved": reserved, "available": limit.saturating_sub(settled + reserved) })
    }

    fn authenticate(&self, request: &Request<'_>, now: DateTime<Utc>) -> Result<(String, String), (u16, Value)> {
        let header = request.headers.get("authorization").cloned().unwrap_or_default();
        let token = header.strip_prefix("Bearer ").unwrap_or("").trim().to_string();
        if token.is_empty() {
            return Err((401, json!({ "ok": false, "error": "UNAUTHORIZED" })));
        }
        let Some(session) = self.sessions.get(&token) else {
            return Err((401, json!({ "ok": false, "error": "SESSION_INVALID_OR_EXPIRED" })));
        };
        // The live service checks the device revocation first (403), then the session (401).
        if let Some(device) = self.devices.get(&session.device_id)
            && device.revoked_at.is_some()
        {
            return Err((403, json!({ "ok": false, "error": "DEVICE_REVOKED" })));
        }
        if session.revoked || session.expires_at <= now {
            return Err((401, json!({ "ok": false, "error": "SESSION_INVALID_OR_EXPIRED" })));
        }
        Ok((session.account_id.clone(), session.device_id.clone()))
    }
}

/// The signing key pair the handler and the test share (the "server" side; the client only ever
/// verifies).
pub struct KeysHolder(pub TestKeyPair);

/// The compute catalog (the B4 candidate SKUs, the staging meter included).
fn catalog_skus() -> Vec<Value> {
    vec![
        json!({ "sku": "sim_1pt_sec", "kind": "simulation", "label": "B4 Deterministic Meter (1 credit/s, 1s granularity, staging-only)", "rateCreditsPerMinute": 60, "billingGranularitySec": 1, "defaultIdleTimeoutSec": 60, "stagingOnly": true }),
        json!({ "sku": "cpu_encode_std", "kind": "cpu", "label": "CPU FFmpeg / Rust Encode (4 credits/min, 15s granularity)", "rateCreditsPerMinute": 4, "billingGranularitySec": 15, "defaultIdleTimeoutSec": 60, "stagingOnly": false }),
        json!({ "sku": "gpu_render_t4", "kind": "gpu", "label": "GPU T4 Cloud Worker (8 credits/min, 15s granularity)", "rateCreditsPerMinute": 8, "billingGranularitySec": 15, "defaultIdleTimeoutSec": 45, "stagingOnly": false }),
    ]
}

fn find_sku(sku: &str) -> Option<Value> {
    catalog_skus().into_iter().find(|s| s["sku"].as_str() == Some(sku))
}

/// Billable seconds and credits at the sku's granularity: whole quanta of `granularity_sec`.
fn billable(active_seconds: u64, rate_per_minute: u64, granularity_sec: u64) -> (u64, u64) {
    if active_seconds == 0 {
        return (0, 0);
    }
    let gran = granularity_sec.max(1);
    let quanta = active_seconds.div_ceil(gran);
    let billable_seconds = quanta * gran;
    let credits = (quanta * rate_per_minute * gran).div_ceil(60);
    (billable_seconds, credits.max(1))
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

/// The running mini service.
pub struct MiniWorker {
    /// The loopback server (kept alive for the test's lifetime).
    pub server: LoopbackServer,
    /// The shared state (tests seed tiers, grants and inspect the request log).
    pub state: Shared<WorkerState>,
    /// The license signing key pair (test-only; the client only ever verifies).
    pub keys: Arc<KeysHolder>,
}

/// Start the mini service for `region`.
pub fn start(region: &str) -> MiniWorker {
    let keys = Arc::new(KeysHolder(TestKeyPair::generate()));
    let state = Shared::new(WorkerState::new(region));
    let handler_state = state.0.clone();
    let handler_keys = keys.clone();
    let server = LoopbackServer::start(Arc::new(move |request: &Request<'_>| {
        let mut state = handler_state.lock().unwrap_or_else(|e| e.into_inner());
        let now = now_utc();
        state.request_log.push(format!("{} {}", request.method, request.path));
        route(&mut state, &handler_keys, request, now)
    }));
    state.lock().origin = server.base_url.clone();
    MiniWorker { server, state, keys }
}

fn route(state: &mut WorkerState, keys: &Arc<KeysHolder>, request: &Request<'_>, now: DateTime<Utc>) -> TestResponse {
    let (method, path) = (request.method, request.path);
    let body = request.json.clone().unwrap_or(Value::Null);

    if path == "/api/health" && method == "GET" {
        return TestResponse::Json(
            200,
            json!({
                "ok": true, "service": "kinelume-loopback-test", "env": "staging", "siteClosed": false,
                "storeEnabled": state.store_enabled, "region": state.region, "priceTableVersion": state.price_table_version,
                "checkoutConfigured": false, "webhookSecretConfigured": false, "licenseSigningConfigured": true,
                "r2Configured": true, "plansConfigured": { "basic": true, "pro": true, "max": true },
                "timestamp": rfc3339(now),
            }),
        );
    }
    if path == "/api/license/public-key" && method == "GET" {
        return TestResponse::Json(
            200,
            json!({
                "ok": true, "algorithm": "Ed25519", "format": "spki-base64",
                "publicKey": keys.0.public_spki_base64(), "region": state.region, "issuingEntity": state.issuing_entity,
            }),
        );
    }
    if path == "/api/store/plans" && method == "GET" {
        return TestResponse::Json(
            200,
            json!({
                "ok": true, "env": "staging", "region": state.region, "issuingEntity": state.issuing_entity,
                "priceTableVersion": state.price_table_version, "siteClosed": false, "storeEnabled": state.store_enabled,
                "plans": [],
            }),
        );
    }
    if path == "/api/auth/session" && method == "POST" {
        return auth_session(state, &body, now);
    }
    // The signed R2 storage transfer endpoints authenticate via their URL token instead of a
    // Bearer session (exactly as the live service does), so they run before the session gate.
    if path == "/api/cloud/storage/object" && (method == "PUT" || method == "GET") {
        return storage_object(state, request, method);
    }

    // Every remaining route authenticates the session.
    let (account_id, device_id) = match state.authenticate(request, now) {
        Ok(pair) => pair,
        Err((status, body)) => return TestResponse::Json(status, body),
    };

    if path == "/api/devices" && method == "GET" {
        let devices: Vec<Value> = state
            .devices
            .iter()
            .filter(|(_, d)| d.account_id == account_id)
            .map(|(id, d)| {
                json!({
                    "deviceId": id, "deviceName": d.device_name, "platform": d.platform,
                    "revokedAt": d.revoked_at.map(rfc3339), "lastSeenAt": d.last_seen_at.map(rfc3339), "createdAt": rfc3339(d.created_at),
                })
            })
            .collect();
        return TestResponse::Json(200, json!({ "ok": true, "accountId": account_id, "devices": devices }));
    }
    if path == "/api/devices/revoke" && method == "POST" {
        let target = body.get("deviceId").and_then(Value::as_str).unwrap_or("").to_string();
        if target.is_empty() {
            return TestResponse::Json(400, json!({ "ok": false, "error": "MISSING_DEVICE_ID" }));
        }
        match state.devices.get_mut(&target) {
            Some(device) if device.account_id == account_id => {
                device.revoked_at = Some(now);
                for session in state.sessions.values_mut() {
                    if session.device_id == target {
                        session.revoked = true;
                    }
                }
                return TestResponse::Json(200, json!({ "ok": true, "deviceId": target, "revokedAt": rfc3339(now) }));
            }
            _ => return TestResponse::Json(404, json!({ "ok": false, "error": "DEVICE_NOT_FOUND" })),
        }
    } else if path == "/api/account/summary" && method == "GET" {
        return account_summary(state, &account_id, &device_id, now);
    } else if path == "/api/license/issue" && method == "POST" {
        return issue_license(state, keys, &account_id, &device_id, now);
    } else if path == "/api/exports/reserve" && method == "POST" {
        return exports_reserve(state, &account_id, &body, now);
    } else if path == "/api/exports/settle" && method == "POST" {
        return exports_settle(state, &account_id, &body);
    } else if path == "/api/exports/release" && method == "POST" {
        return exports_release(state, &account_id, &body);
    } else if path == "/api/cloud/catalog" && method == "GET" {
        return TestResponse::Json(
            200,
            json!({
                "ok": true, "env": "staging", "region": state.region, "priceTableVersion": format!("{}-b4-candidate", state.price_table_version),
                "budgetModelNote": "Internal procurement reference only (100 credits = $1 budget; not cash equivalent, not fixed duration).",
                "skus": catalog_skus(), "tierCandidateLimits": {}, "storageLifecycleDays": {},
                "providers": [{ "id": "runpod", "displayName": "Runpod Serverless GPU", "role": "production_serverless_gpu", "productionAllowed": true, "billingModel": "usd_per_second", "supportsRunpodInvoiceReconciliation": true, "configured": false, "status": "configured_pending_credentials", "note": "test" }],
            }),
        );
    } else if path == "/api/cloud/jobs/estimate" && method == "POST" {
        return cloud_estimate(state, &account_id, &body);
    } else if path == "/api/cloud/jobs/submit" && method == "POST" {
        return cloud_submit(state, &account_id, &body);
    } else if path == "/api/cloud/jobs" && method == "GET" {
        let jobs: Vec<Value> = state
            .jobs
            .values()
            .filter(|j| j.account_id == account_id)
            .map(|j| json!({ "jobId": j.job_id, "state": j.state, "sku": j.sku, "authorizedMaxCredits": j.authorized_max, "reservedCredits": j.reserved, "settledCredits": j.settled, "releasedCredits": j.released }))
            .collect();
        return TestResponse::Json(200, json!({ "ok": true, "jobs": jobs }));
    } else if let Some(rest) = path.strip_prefix("/api/cloud/jobs/") {
        if let Some(id) = rest.strip_suffix("/heartbeat") {
            if method == "POST" {
                return cloud_heartbeat(state, &account_id, id, &body, now);
            }
        } else if let Some(id) = rest.strip_suffix("/settle") {
            if method == "POST" {
                return cloud_settle(state, &account_id, id, &body);
            }
        } else if method == "GET" {
            return match state.jobs.get(rest) {
                Some(job) if job.account_id == account_id => TestResponse::Json(
                    200,
                    json!({ "ok": true, "job": { "jobId": job.job_id, "state": job.state, "sku": job.sku, "provider": job.provider, "authorizedMaxCredits": job.authorized_max, "reservedCredits": job.reserved, "settledCredits": job.settled, "releasedCredits": job.released, "queueSeconds": job.queue_seconds, "activeSeconds": job.active_seconds } }),
                ),
                _ => TestResponse::Json(404, json!({ "ok": false, "error": "JOB_NOT_FOUND" })),
            };
        }
        return TestResponse::Json(404, json!({ "ok": false, "error": "NOT_FOUND" }));
    } else if path == "/api/cloud/storage/sign" && method == "POST" {
        return storage_sign(state, &account_id, &body);
    }
    TestResponse::Json(404, json!({ "ok": false, "error": "NOT_FOUND" }))
}

fn auth_session(state: &mut WorkerState, body: &Value, now: DateTime<Utc>) -> TestResponse {
    if !state.store_enabled {
        return TestResponse::Json(503, json!({ "ok": false, "error": "STORE_CLOSED" }));
    }
    let email = body.get("email").and_then(Value::as_str).unwrap_or("").to_lowercase();
    let device_id = body.get("deviceId").and_then(Value::as_str).unwrap_or("").to_string();
    if email.is_empty() || !email.contains('@') || device_id.is_empty() || device_id.len() > 128 {
        return TestResponse::Json(400, json!({ "ok": false, "error": "INVALID_CREDENTIALS_INPUT" }));
    }
    let account_id = format!("{}:{email}", state.region);
    if let Some(device) = state.devices.get(&device_id) {
        if device.account_id != account_id {
            return TestResponse::Json(409, json!({ "ok": false, "error": "DEVICE_BOUND_TO_OTHER_ACCOUNT" }));
        }
        if device.revoked_at.is_some() {
            return TestResponse::Json(403, json!({ "ok": false, "error": "DEVICE_REVOKED" }));
        }
    }
    state.devices.insert(
        device_id.clone(),
        DeviceRec {
            account_id: account_id.clone(),
            device_name: body.get("deviceName").and_then(Value::as_str).unwrap_or("Desktop Device").to_string(),
            platform: body.get("platform").and_then(Value::as_str).unwrap_or("unknown").to_string(),
            revoked_at: None,
            last_seen_at: Some(now),
            created_at: now,
        },
    );
    let token = format!("kl_sess_test_{}", state.next_session);
    state.next_session += 1;
    let expires_at = add_hours(now, 30 * 24);
    state.sessions.insert(token.clone(), SessionRec { account_id: account_id.clone(), device_id: device_id.clone(), expires_at, revoked: false });
    TestResponse::Json(
        200,
        json!({ "ok": true, "accountId": account_id, "deviceId": device_id, "region": state.region, "sessionToken": token, "expiresAt": rfc3339(expires_at) }),
    )
}

fn account_summary(state: &WorkerState, account_id: &str, device_id: &str, now: DateTime<Utc>) -> TestResponse {
    let tier = state.tier(account_id);
    let period = EntitlementPeriod::calendar_month(now);
    let local_exports = if tier == "free" {
        let counts = state.counts(account_id, &period.key);
        json!({ "unlimited": false, "periodKey": period.key, "limit": counts["limit"], "settled": counts["settled"], "reserved": counts["reserved"], "available": counts["available"] })
    } else {
        json!({ "unlimited": true })
    };
    let available: u64 = state.grants.iter().map(|g| g.remaining_credits).sum();
    let reserved: u64 = state
        .jobs
        .values()
        .filter(|j| j.account_id == account_id && matches!(j.state.as_str(), "queued" | "running" | "paused_budget"))
        .map(|j| j.reserved.saturating_sub(j.settled))
        .sum();
    let settled_total: u64 = state.jobs.values().filter(|j| j.account_id == account_id).map(|j| j.settled).sum();
    let used: u64 = state.objects.values().filter(|o| o.account_id == account_id).map(|o| o.bytes.len() as u64).sum();
    let quota: u64 = match tier.as_str() {
        "pro" => 25 * 1024 * 1024 * 1024,
        "max" => 100 * 1024 * 1024 * 1024,
        _ => 0,
    };
    TestResponse::Json(
        200,
        json!({
            "ok": true, "accountId": account_id, "deviceId": device_id, "region": state.region,
            "issuingEntity": state.issuing_entity, "planTier": tier, "priceTableVersion": state.price_table_version,
            "periodStart": rfc3339(period.start), "periodEnd": rfc3339(period.end),
            "localExports": local_exports, "subscriptions": [], "orders": [], "devices": [],
            "cloudUsage": {
                "status": "active_b4", "availableCredits": available, "reservedCredits": reserved, "settledCredits": settled_total,
                "creditsBySource": { "trial": available },
                "activeConcurrency": state.jobs.values().filter(|j| j.account_id == account_id && matches!(j.state.as_str(), "queued" | "running")).count(),
                "maxConcurrency": 1, "queuePriority": "standard",
                "storageUsedBytes": used, "storageQuotaBytes": quota, "storageOverQuota": used > quota, "storageByCategory": {},
            },
        }),
    )
}

fn issue_license(state: &mut WorkerState, keys: &Arc<KeysHolder>, account_id: &str, device_id: &str, now: DateTime<Utc>) -> TestResponse {
    let tier = state.tier(account_id);
    let period = EntitlementPeriod::calendar_month(now);
    let expires_at = add_hours(now, 72).min(period.end);
    let payload = json!({
        "v": 1,
        "jti": format!("lic_test_{}", state.next_jti),
        "regionId": state.region,
        "issuingEntity": state.issuing_entity,
        "accountId": account_id,
        "deviceId": device_id,
        "planTier": tier,
        "priceTableVersion": state.price_table_version,
        "issuedAt": rfc3339(now),
        "expiresAt": rfc3339(expires_at),
        "entitlementPeriodStart": rfc3339(period.start),
        "entitlementPeriodEnd": rfc3339(period.end),
        "localExportLimit": if tier == "free" { json!(10) } else { Value::Null },
        "localExportsRemainingHint": if tier == "free" { state.counts(account_id, &period.key)["available"].clone() } else { Value::Null },
        "brandWatermark": false,
    });
    state.next_jti += 1;
    let token = keys.0.sign_token(&payload);
    TestResponse::Json(200, json!({ "ok": true, "algorithm": "Ed25519", "token": token, "payload": payload }))
}

fn exports_reserve(state: &mut WorkerState, account_id: &str, body: &Value, now: DateTime<Utc>) -> TestResponse {
    let idempotency_key = body.get("idempotencyKey").and_then(Value::as_str).unwrap_or("").to_string();
    let export_id = body.get("exportId").and_then(Value::as_str).unwrap_or("").to_string();
    let project_version = body.get("projectVersion").and_then(Value::as_str).unwrap_or("").to_string();
    let output_spec_hash = body.get("outputSpecHash").and_then(Value::as_str).unwrap_or("").to_string();
    let units = body.get("units").and_then(Value::as_u64).unwrap_or(1) as u32;
    if idempotency_key.is_empty() || export_id.is_empty() || project_version.is_empty() || output_spec_hash.is_empty() || !(1..=10).contains(&units) {
        return TestResponse::Json(400, json!({ "ok": false, "error": "INVALID_EXPORT_REQUEST" }));
    }
    let tier = state.tier(account_id);
    let period = EntitlementPeriod::calendar_month(now);
    if tier != "free" {
        return TestResponse::Json(
            200,
            json!({ "ok": true, "unlimited": true, "planTier": tier, "reservationId": Value::Null, "state": "unlimited", "exportId": export_id, "periodKey": period.key }),
        );
    }
    if let Some(existing) = state.ledger.iter().find(|r| r.idempotency_key == idempotency_key && r.account_id == account_id) {
        if existing.export_id != export_id
            || existing.project_version != project_version
            || existing.output_spec_hash != output_spec_hash
            || existing.units != units
        {
            return TestResponse::Json(409, json!({ "ok": false, "error": "IDEMPOTENCY_CONFLICT" }));
        }
        let ledger = state.counts(account_id, &existing.period_key);
        return TestResponse::Json(
            200,
            json!({ "ok": true, "unlimited": false, "replayed": true, "reservationId": existing.reservation_id, "state": existing.state, "periodKey": existing.period_key, "units": existing.units, "ledger": ledger }),
        );
    }
    let held: u32 = state
        .ledger
        .iter()
        .filter(|r| r.account_id == account_id && r.period_key == period.key && matches!(r.state.as_str(), "reserved" | "settled"))
        .map(|r| r.units)
        .sum();
    if held + units > 10 {
        let ledger = state.counts(account_id, &period.key);
        return TestResponse::Json(403, json!({ "ok": false, "error": "QUOTA_EXHAUSTED", "periodKey": period.key, "ledger": ledger }));
    }
    let reservation_id = format!("exp_test_{}", state.ledger.len() + 1);
    state.ledger.push(LedgerRow {
        reservation_id: reservation_id.clone(),
        account_id: account_id.to_string(),
        period_key: period.key.clone(),
        idempotency_key,
        export_id,
        project_version,
        output_spec_hash,
        state: "reserved".into(),
        reason: None,
        units,
        verified_sha256: None,
    });
    let ledger = state.counts(account_id, &period.key);
    TestResponse::Json(
        200,
        json!({ "ok": true, "unlimited": false, "reservationId": reservation_id, "state": "reserved", "periodKey": period.key, "units": units, "ledger": ledger }),
    )
}

fn exports_settle(state: &mut WorkerState, account_id: &str, body: &Value) -> TestResponse {
    let reservation_id = body.get("reservationId").and_then(Value::as_str).unwrap_or("").to_string();
    let verified_sha = body.get("verifiedOutputSha256").and_then(Value::as_str).unwrap_or("").to_string();
    let delivered = body.get("delivered").and_then(Value::as_bool) == Some(true);
    if reservation_id.is_empty() || !delivered || verified_sha.is_empty() {
        return TestResponse::Json(400, json!({ "ok": false, "error": "OUTPUT_NOT_VERIFIED" }));
    }
    let Some(index) = state.ledger.iter().position(|r| r.reservation_id == reservation_id && r.account_id == account_id) else {
        return TestResponse::Json(404, json!({ "ok": false, "error": "RESERVATION_NOT_FOUND" }));
    };
    let (period_key, row_state) = (state.ledger[index].period_key.clone(), state.ledger[index].state.clone());
    if row_state == "settled" {
        let ledger = state.counts(account_id, &period_key);
        return TestResponse::Json(200, json!({ "ok": true, "reservationId": reservation_id, "state": "settled", "alreadySettled": true, "ledger": ledger }));
    }
    if row_state == "released" {
        let ledger = state.counts(account_id, &period_key);
        return TestResponse::Json(409, json!({ "ok": false, "error": "RESERVATION_ALREADY_RELEASED", "ledger": ledger }));
    }
    state.ledger[index].state = "settled".into();
    state.ledger[index].verified_sha256 = Some(verified_sha);
    let ledger = state.counts(account_id, &period_key);
    TestResponse::Json(200, json!({ "ok": true, "reservationId": reservation_id, "state": "settled", "ledger": ledger }))
}

fn exports_release(state: &mut WorkerState, account_id: &str, body: &Value) -> TestResponse {
    let reservation_id = body.get("reservationId").and_then(Value::as_str).unwrap_or("").to_string();
    let reason = body.get("reason").and_then(Value::as_str).unwrap_or("cancelled_or_failed").to_string();
    if reservation_id.is_empty() {
        return TestResponse::Json(400, json!({ "ok": false, "error": "MISSING_RESERVATION_ID" }));
    }
    let Some(index) = state.ledger.iter().position(|r| r.reservation_id == reservation_id && r.account_id == account_id) else {
        return TestResponse::Json(404, json!({ "ok": false, "error": "RESERVATION_NOT_FOUND" }));
    };
    let (period_key, row_state) = (state.ledger[index].period_key.clone(), state.ledger[index].state.clone());
    if row_state == "released" {
        let ledger = state.counts(account_id, &period_key);
        return TestResponse::Json(200, json!({ "ok": true, "reservationId": reservation_id, "state": "released", "alreadyReleased": true, "ledger": ledger }));
    }
    if row_state == "settled" {
        let ledger = state.counts(account_id, &period_key);
        return TestResponse::Json(409, json!({ "ok": false, "error": "RESERVATION_ALREADY_SETTLED", "ledger": ledger }));
    }
    state.ledger[index].state = "released".into();
    state.ledger[index].reason = Some(reason);
    let ledger = state.counts(account_id, &period_key);
    TestResponse::Json(200, json!({ "ok": true, "reservationId": reservation_id, "state": "released", "ledger": ledger }))
}

fn cloud_estimate(state: &WorkerState, account_id: &str, body: &Value) -> TestResponse {
    let sku = body.get("sku").and_then(Value::as_str).unwrap_or("").to_string();
    let estimated = body.get("estimatedSeconds").and_then(Value::as_f64).unwrap_or(-1.0);
    if sku.is_empty() || estimated < 0.0 {
        return TestResponse::Json(400, json!({ "ok": false, "error": "INVALID_ESTIMATE_PARAMS" }));
    }
    let Some(spec) = find_sku(&sku) else {
        return TestResponse::Json(400, json!({ "ok": false, "error": "INVALID_SKU" }));
    };
    let (billable_seconds, credits) =
        billable(estimated.ceil() as u64, spec["rateCreditsPerMinute"].as_u64().unwrap_or(1), spec["billingGranularitySec"].as_u64().unwrap_or(1));
    let _ = account_id;
    let available: u64 = state.grants.iter().map(|g| g.remaining_credits).sum();
    TestResponse::Json(
        200,
        json!({
            "ok": true, "priceTableVersion": format!("{}-b4-candidate", state.price_table_version),
            "provider": "runpod", "sku": sku, "rateCreditsPerMinute": spec["rateCreditsPerMinute"], "billingGranularitySec": spec["billingGranularitySec"],
            "idleTimeoutSec": spec["defaultIdleTimeoutSec"], "estimatedBillableSeconds": billable_seconds, "estimatedCredits": credits,
            "availableCredits": available, "requiresExplicitConfirmation": true,
        }),
    )
}

fn cloud_submit(state: &mut WorkerState, account_id: &str, body: &Value) -> TestResponse {
    if body.get("unlimitedBudget").and_then(Value::as_bool) == Some(true) || body.get("autoTopup").and_then(Value::as_bool) == Some(true) {
        return TestResponse::Json(403, json!({ "ok": false, "error": "UNLIMITED_BUDGET_FORBIDDEN" }));
    }
    let idempotency_key = body.get("idempotencyKey").and_then(Value::as_str).unwrap_or("").to_string();
    let provider = body.get("provider").and_then(Value::as_str).unwrap_or("").to_string();
    let sku = body.get("sku").and_then(Value::as_str).unwrap_or("").to_string();
    let authorized_max = body.get("authorizedMaxCredits").and_then(Value::as_i64).unwrap_or(0);
    let budget_confirmed = body.get("budgetConfirmed").and_then(Value::as_bool) == Some(true);
    if idempotency_key.is_empty() || provider.is_empty() || sku.is_empty() {
        return TestResponse::Json(400, json!({ "ok": false, "error": "MISSING_JOB_FIELDS" }));
    }
    if !budget_confirmed || authorized_max <= 0 {
        return TestResponse::Json(400, json!({ "ok": false, "error": "BUDGET_NOT_CONFIRMED" }));
    }
    let Some(spec) = find_sku(&sku) else {
        return TestResponse::Json(400, json!({ "ok": false, "error": "INVALID_SKU" }));
    };
    let request_hash = format!("{provider}|{sku}|{authorized_max}");
    if let Some(existing) = state.jobs.values().find(|j| j.idempotency_key == idempotency_key && j.account_id == account_id) {
        if existing.request_hash != request_hash {
            return TestResponse::Json(409, json!({ "ok": false, "error": "IDEMPOTENCY_CONFLICT" }));
        }
        return TestResponse::Json(
            200,
            json!({ "ok": true, "replayed": true, "jobId": existing.job_id, "provider": existing.provider, "sku": existing.sku, "state": existing.state, "authorizedMaxCredits": existing.authorized_max, "reservedCredits": existing.reserved, "settledCredits": existing.settled, "releasedCredits": existing.released, "leaseToken": existing.lease_token, "leaseExpiresAt": null, "summary": credit_summary(state, account_id) }),
        );
    }
    let available: u64 = state.grants.iter().map(|g| g.remaining_credits).sum();
    if (available as i64) < authorized_max {
        return TestResponse::Json(
            402,
            json!({ "ok": false, "error": "INSUFFICIENT_CREDITS", "availableCredits": available, "requiredCredits": authorized_max }),
        );
    }
    let mut remaining = authorized_max;
    for grant in state.grants.iter_mut() {
        if remaining <= 0 {
            break;
        }
        let take = std::cmp::min(grant.remaining_credits, remaining as u64);
        grant.remaining_credits -= take;
        remaining -= take as i64;
    }
    let job_id = format!("job_test_{}", state.next_job);
    state.next_job += 1;
    let lease_token = format!("lse_test_{}", state.next_job - 1);
    state.jobs.insert(
        job_id.clone(),
        JobRec {
            job_id: job_id.clone(),
            account_id: account_id.to_string(),
            idempotency_key,
            request_hash,
            provider,
            sku: sku.clone(),
            rate_per_minute: spec["rateCreditsPerMinute"].as_u64().unwrap_or(1),
            granularity_sec: spec["billingGranularitySec"].as_u64().unwrap_or(1),
            authorized_max,
            reserved: authorized_max as u64,
            settled: 0,
            released: 0,
            state: "queued".into(),
            lease_token: lease_token.clone(),
            queue_seconds: 0,
            active_seconds: 0,
            receipt_id: None,
            output_object_key: None,
            output_sha256: None,
            outcome: None,
        },
    );
    TestResponse::Json(
        200,
        json!({
            "ok": true, "jobId": job_id, "provider": "runpod", "sku": sku, "queuePriority": "standard", "state": "queued",
            "authorizedMaxCredits": authorized_max, "reservedCredits": authorized_max as u64, "leaseToken": lease_token,
            "leaseExpiresAt": rfc3339(add_hours(now_utc(), 1)), "summary": credit_summary(state, account_id),
        }),
    )
}

fn cloud_heartbeat(state: &mut WorkerState, account_id: &str, job_id: &str, body: &Value, now: DateTime<Utc>) -> TestResponse {
    let lease = body.get("leaseToken").and_then(Value::as_str).unwrap_or("").to_string();
    let Some(job) = state.jobs.get_mut(job_id) else {
        return TestResponse::Json(404, json!({ "ok": false, "error": "JOB_NOT_FOUND" }));
    };
    if job.account_id != account_id {
        return TestResponse::Json(404, json!({ "ok": false, "error": "JOB_NOT_FOUND" }));
    }
    if lease != job.lease_token {
        return TestResponse::Json(403, json!({ "ok": false, "error": "INVALID_LEASE_TOKEN" }));
    }
    if !["queued", "running", "paused_budget"].contains(&job.state.as_str()) {
        return TestResponse::Json(409, json!({ "ok": false, "error": "JOB_ALREADY_TERMINAL", "state": job.state }));
    }
    job.queue_seconds = job.queue_seconds.max(body.get("queueSeconds").and_then(Value::as_u64).unwrap_or(job.queue_seconds));
    job.active_seconds = job.active_seconds.max(body.get("activeSeconds").and_then(Value::as_u64).unwrap_or(job.active_seconds));
    let (_, accrued) = billable(job.active_seconds, job.rate_per_minute, job.granularity_sec);
    let next_step = body.get("nextStepEstimatedCredits").and_then(Value::as_u64).unwrap_or(0);
    let mut pause_reason = Value::Null;
    if (accrued + next_step) as i64 > job.authorized_max {
        job.state = "paused_budget".into();
        pause_reason = json!("BUDGET_CAP_WOULD_EXCEED");
    } else if body.get("status").and_then(Value::as_str) == Some("running") || job.active_seconds > 0 {
        job.state = "running".into();
    }
    TestResponse::Json(
        200,
        json!({
            "ok": true, "jobId": job.job_id, "state": job.state, "pauseReason": pause_reason,
            "queueSeconds": job.queue_seconds, "activeSeconds": job.active_seconds, "accruedCredits": accrued,
            "authorizedMaxCredits": job.authorized_max, "leaseExpiresAt": rfc3339(add_hours(now, 1)),
        }),
    )
}

fn cloud_settle(state: &mut WorkerState, account_id: &str, job_id: &str, body: &Value) -> TestResponse {
    let outcome = body.get("outcome").and_then(Value::as_str).unwrap_or("").to_string();
    let receipt_id = body.get("receiptId").and_then(Value::as_str).unwrap_or("").to_string();
    if !["succeeded", "cancelled", "failed_platform", "failed_user"].contains(&outcome.as_str()) || receipt_id.is_empty() {
        return TestResponse::Json(400, json!({ "ok": false, "error": "INVALID_SETTLE_PARAMS" }));
    }
    let Some(job) = state.jobs.get_mut(job_id) else {
        return TestResponse::Json(404, json!({ "ok": false, "error": "JOB_NOT_FOUND" }));
    };
    if job.account_id != account_id {
        return TestResponse::Json(404, json!({ "ok": false, "error": "JOB_NOT_FOUND" }));
    }
    if !["queued", "running", "paused_budget"].contains(&job.state.as_str()) {
        if job.receipt_id.as_deref() == Some(receipt_id.as_str()) && job.outcome.as_deref() == Some(outcome.as_str()) {
            return TestResponse::Json(
                200,
                json!({ "ok": true, "replayed": true, "jobId": job.job_id, "state": job.state, "settledCredits": job.settled, "releasedCredits": job.released, "summary": credit_summary(state, account_id) }),
            );
        }
        return TestResponse::Json(409, json!({ "ok": false, "error": "RECEIPT_CONFLICT", "state": job.state }));
    }
    job.queue_seconds = job.queue_seconds.max(body.get("queueSeconds").and_then(Value::as_u64).unwrap_or(job.queue_seconds));
    job.active_seconds = job.active_seconds.max(body.get("activeSeconds").and_then(Value::as_u64).unwrap_or(job.active_seconds));
    let (_, accrued) = billable(job.active_seconds, job.rate_per_minute, job.granularity_sec);
    let settled = match outcome.as_str() {
        "succeeded" | "cancelled" => accrued.min(job.authorized_max as u64),
        // Platform failures and queue-only cancels never charge the user.
        _ => 0,
    };
    job.settled = settled;
    job.released = job.reserved.saturating_sub(settled);
    job.state = outcome.clone();
    job.outcome = Some(outcome.clone());
    job.receipt_id = Some(receipt_id);
    job.output_object_key = body.get("outputObjectKey").and_then(Value::as_str).map(str::to_string);
    job.output_sha256 = body.get("outputSha256").and_then(Value::as_str).map(str::to_string);
    // The released portion of the reservation goes back to the account's grants (the settled
    // portion stays consumed): the balance never goes negative and the ledger stays reconcilable.
    if job.released > 0 {
        match state.grants.iter_mut().find(|g| g.source_type == "trial") {
            Some(grant) => grant.remaining_credits += job.released,
            None => state.grants.push(GrantRec { source_type: "refund_adjustment".into(), remaining_credits: job.released }),
        }
    }
    TestResponse::Json(
        200,
        json!({
            "ok": true, "jobId": job.job_id, "state": job.state, "settledCredits": job.settled, "releasedCredits": job.released,
            "billableSeconds": job.active_seconds, "queueSeconds": job.queue_seconds, "activeSeconds": job.active_seconds,
            "outputObjectKey": job.output_object_key, "outputSha256": job.output_sha256, "summary": credit_summary(state, account_id),
        }),
    )
}

fn credit_summary(state: &WorkerState, account_id: &str) -> Value {
    let available: u64 = state.grants.iter().map(|g| g.remaining_credits).sum();
    let reserved: u64 = state
        .jobs
        .values()
        .filter(|j| j.account_id == account_id && matches!(j.state.as_str(), "queued" | "running" | "paused_budget"))
        .map(|j| j.reserved.saturating_sub(j.settled))
        .sum();
    let settled: u64 = state.jobs.values().filter(|j| j.account_id == account_id).map(|j| j.settled).sum();
    json!({
        "availableCredits": available, "reservedCredits": reserved, "settledCredits": settled,
        "bySource": { "trial": available }, "activeGrantsCount": state.grants.len(),
        "activeConcurrency": state.jobs.values().filter(|j| j.account_id == account_id && matches!(j.state.as_str(), "queued" | "running")).count(),
    })
}

fn storage_sign(state: &mut WorkerState, account_id: &str, body: &Value) -> TestResponse {
    let op = body.get("op").and_then(Value::as_str).unwrap_or("").to_string();
    let category = body.get("category").and_then(Value::as_str).unwrap_or("").to_string();
    if op != "put" && op != "get" {
        return TestResponse::Json(400, json!({ "ok": false, "error": "INVALID_STORAGE_OP" }));
    }
    if !["projects", "assets", "preview", "exports", "cache", "tmp"].contains(&category.as_str()) {
        return TestResponse::Json(400, json!({ "ok": false, "error": "INVALID_STORAGE_CATEGORY" }));
    }
    let explicit_key = body.get("objectKey").and_then(Value::as_str);
    let relative = body.get("path").and_then(Value::as_str);
    let object_key = match explicit_key.or(relative) {
        Some(key) if !key.is_empty() && !key.contains("..") => key.to_string(),
        _ => return TestResponse::Json(400, json!({ "ok": false, "error": "MISSING_STORAGE_PATH" })),
    };
    let expected_prefix = format!("tenants/{account_id}/{category}/");
    if !object_key.starts_with(&expected_prefix) {
        return TestResponse::Json(403, json!({ "ok": false, "error": "TENANT_PATH_FORBIDDEN" }));
    }
    let max_bytes = body.get("maxBytes").and_then(Value::as_u64).unwrap_or(64 * 1024 * 1024);
    let ttl = body.get("ttlSeconds").and_then(Value::as_u64).unwrap_or(300).min(900);
    let exp_ms = now_utc().timestamp_millis() + (ttl as i64) * 1000;
    let token = format!("st_{}_", state.next_token) + &sha256_hex(format!("{}|{object_key}|{op}|{exp_ms}|{}", state.region, state.next_token).as_bytes())[..24];
    state.next_token += 1;
    state.storage_tokens.insert(
        token.clone(),
        StorageTokenRec { object_key: object_key.clone(), op: op.clone(), exp_ms, account_id: account_id.to_string(), category: category.clone(), max_bytes },
    );
    let relative_url = format!("/api/cloud/storage/object?token={token}");
    TestResponse::Json(
        200,
        json!({
            "ok": true, "op": op, "objectKey": object_key, "category": category, "maxBytes": max_bytes,
            "expiresAt": rfc3339_ms(exp_ms), "relativeUrl": relative_url, "signedUrl": format!("{}{relative_url}", state.origin),
        }),
    )
}

fn storage_object(state: &mut WorkerState, request: &Request<'_>, method: &str) -> TestResponse {
    let token = request.query.get("token").cloned().unwrap_or_default();
    let Some(record) = state.storage_tokens.get(&token).cloned() else {
        return TestResponse::Json(403, json!({ "ok": false, "error": "INVALID_STORAGE_TOKEN" }));
    };
    if record.op != if method == "PUT" { "put" } else { "get" } {
        return TestResponse::Json(403, json!({ "ok": false, "error": "SIGNED_URL_OP_MISMATCH" }));
    }
    if record.exp_ms <= now_utc().timestamp_millis() {
        return TestResponse::Json(403, json!({ "ok": false, "error": "SIGNED_URL_EXPIRED" }));
    }
    if method == "PUT" {
        if request.body.len() as u64 > record.max_bytes {
            return TestResponse::Json(
                413,
                json!({ "ok": false, "error": "PAYLOAD_TOO_LARGE", "maxBytes": record.max_bytes, "receivedBytes": request.body.len() }),
            );
        }
        let sha = sha256_hex(&request.body);
        state.objects.insert(record.object_key.clone(), StoredObject { account_id: record.account_id.clone(), bytes: request.body.clone() });
        return TestResponse::Json(
            200,
            json!({ "ok": true, "objectKey": record.object_key, "category": record.category, "sizeBytes": request.body.len(), "sha256": sha, "contentType": "image/png", "expiresAt": null }),
        );
    }
    match state.objects.get(&record.object_key) {
        Some(object) if object.account_id == record.account_id => {
            TestResponse::Raw { status: 200, content_type: "image/png".to_string(), body: object.bytes.clone() }
        }
        _ => TestResponse::Json(404, json!({ "ok": false, "error": "OBJECT_NOT_FOUND" })),
    }
}
