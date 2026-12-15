//! The in-process mini device relay for the D07 loopback proofs: the exact endpoint paths and
//! JSON contracts of `kinelume-web/relay/src/relay-worker.ts` (`/api/relay/health`,
//! `/api/relay/device/connect`, `/api/relay/devices`, `/api/relay/devices/disconnect`,
//! `/api/relay/tasks`, `/api/relay/tasks/:id`), including the server-side `isPathAllowed` check,
//! the `request_id` idempotency table with `IDEMPOTENCY_CONFLICT`, immediate device revocation
//! and the observational soft-threshold counters (`billedCredits: 0` everywhere).
//!
//! Scope note: the production device channel upgrades `connect` to a WebSocket; this mini relay
//! answers the authorized connect with its JSON acceptance, which is exactly what the client's
//! transport-neutral state machine consumes (recorded in D07-CLIENT-ACCEPTANCE.md).

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::SystemTime;

use chrono::{DateTime, Utc};
use serde_json::{Value, json};

use crate::loopback::{LoopbackServer, Request, Shared, TestResponse};

/// The current UTC time.
pub fn relay_now() -> DateTime<Utc> {
    DateTime::from(SystemTime::now())
}

fn rfc3339(dt: DateTime<Utc>) -> String {
    dt.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

pub struct RelaySession {
    account_id: String,
    device_id: String,
    revoked: bool,
}

pub struct RelayDevice {
    account_id: String,
    capabilities: Vec<String>,
    allowed_roots: Vec<String>,
    connected: bool,
    connected_at: Option<String>,
}

pub struct RelayTaskRow {
    request_id: String,
    device_id: String,
    method: String,
    payload_hash: String,
    state: String,
    receipt: Value,
    created_at: String,
}

/// The mini relay's state.
pub struct RelayState {
    pub region: String,
    pub plan_tier: String,
    pub sessions: BTreeMap<String, RelaySession>,
    pub devices: BTreeMap<String, RelayDevice>,
    pub tasks: BTreeMap<String, RelayTaskRow>,
    pub month_key: String,
    pub month_requests: u64,
    pub minute_bucket: String,
    pub minute_requests: u64,
    pub request_log: Vec<String>,
    pub revoked_devices: Vec<String>,
}

impl RelayState {
    fn new(region: &str, plan_tier: &str) -> RelayState {
        RelayState {
            region: region.to_string(),
            plan_tier: plan_tier.to_string(),
            sessions: BTreeMap::new(),
            devices: BTreeMap::new(),
            tasks: BTreeMap::new(),
            month_key: String::new(),
            month_requests: 0,
            minute_bucket: String::new(),
            minute_requests: 0,
            request_log: Vec::new(),
            revoked_devices: Vec::new(),
        }
    }

    fn authenticate(&self, request: &Request<'_>) -> Result<(String, String), (u16, Value)> {
        let header = request.headers.get("authorization").cloned().unwrap_or_default();
        let token = header.strip_prefix("Bearer ").unwrap_or("").trim().to_string();
        // The connect route may carry the token in the query (as the live worker allows).
        let token = if token.is_empty() { request.query.get("token").cloned().unwrap_or_default() } else { token };
        if token.is_empty() {
            return Err((401, json!({ "ok": false, "error": "UNAUTHORIZED" })));
        }
        let Some(session) = self.sessions.get(&token) else {
            return Err((401, json!({ "ok": false, "error": "SESSION_INVALID_OR_EXPIRED" })));
        };
        // The live worker checks the device revocation first (403), then the session (401).
        if self.revoked_devices.contains(&session.device_id) {
            return Err((403, json!({ "ok": false, "error": "DEVICE_REVOKED" })));
        }
        if session.revoked {
            return Err((401, json!({ "ok": false, "error": "SESSION_INVALID_OR_EXPIRED" })));
        }
        Ok((session.account_id.clone(), session.device_id.clone()))
    }

    /// Bump the observational counters and report the tier's soft-threshold status (never a
    /// charge, never a refusal).
    fn bump(&mut self, now: DateTime<Utc>) -> Value {
        let month_key = now.format("%Y-%m").to_string();
        let minute_bucket = now.format("%Y-%m-%dT%H:%M").to_string();
        // The month counter resets on an actual month change; the first bump only adopts the key
        // (so a test-seeded counter survives until the month really rolls over).
        if !self.month_key.is_empty() && self.month_key != month_key {
            self.month_requests = 0;
        }
        self.month_key = month_key;
        if self.minute_bucket != minute_bucket {
            self.minute_bucket = minute_bucket;
            self.minute_requests = 0;
        }
        self.month_requests += 1;
        self.minute_requests += 1;
        let threshold_monthly: u64 = match self.plan_tier.as_str() {
            "basic" => 500_000,
            "pro" => 1_000_000,
            "max" => 5_000_000,
            _ => 100_000,
        };
        let threshold_minute: u64 = match self.plan_tier.as_str() {
            "basic" => 300,
            "pro" => 600,
            "max" => 1_200,
            _ => 120,
        };
        let status = if self.month_requests > threshold_monthly || self.minute_requests > threshold_minute { "soft_exceeded_allowed" } else { "normal" };
        json!({ "softThresholdStatus": status, "monthRequests": self.month_requests, "minuteRequests": self.minute_requests })
    }
}

/// The running mini relay.
pub struct MiniRelay {
    /// The loopback server.
    pub server: LoopbackServer,
    /// The shared state (tests seed sessions, devices and inspect the request log).
    pub state: Shared<RelayState>,
}

/// Seed a session + device pair (the test stands in for the account service's login).
pub fn seed_session(state: &Shared<RelayState>, token: &str, account_id: &str, device_id: &str) {
    let mut s = state.lock();
    s.sessions.insert(token.to_string(), RelaySession { account_id: account_id.to_string(), device_id: device_id.to_string(), revoked: false });
}

/// Revoke a device at the account level: its sessions die and its tasks are refused.
pub fn revoke_device(state: &Shared<RelayState>, device_id: &str) {
    let mut s = state.lock();
    s.revoked_devices.push(device_id.to_string());
    for session in s.sessions.values_mut() {
        if session.device_id == device_id {
            session.revoked = true;
        }
    }
}

/// The relay's `isPathAllowed` (the live worker's string check: no traversal, absolute, inside a
/// root). The client's `Confinement` check is strictly stronger (symlinks included).
fn is_path_allowed(requested: &str, roots: &[String]) -> bool {
    let normalized = requested.trim().replace('\\', "/");
    if normalized.is_empty() || normalized.split('/').any(|c| c == "..") {
        return false;
    }
    if !normalized.starts_with('/') {
        return false;
    }
    if roots.is_empty() {
        return false;
    }
    roots.iter().any(|root| {
        let root = root.trim().replace('\\', "/");
        let root = root.trim_end_matches('/').to_string();
        !root.is_empty() && (normalized == root || normalized.starts_with(&format!("{root}/")))
    })
}

fn payload_hash(method: &str, params: &Value, path: Option<&str>) -> String {
    use sha2::Digest;
    let joined = format!("{method}:{}:{}", serde_json::to_string(params).unwrap_or_default(), path.unwrap_or(""));
    sha2::Sha256::digest(joined.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

/// Fold the observational counter fields into a response body.
fn merge_counters(base: &mut Value, counters: &Value) {
    if let (Some(target), Some(source)) = (base.as_object_mut(), counters.as_object()) {
        for (key, value) in source {
            target.insert(key.clone(), value.clone());
        }
    }
}

/// Start the mini relay for `region`/`plan_tier`.
pub fn start(region: &str, plan_tier: &str) -> MiniRelay {
    let state = Shared::new(RelayState::new(region, plan_tier));
    let handler_state = state.0.clone();
    let server = LoopbackServer::start(Arc::new(move |request: &Request<'_>| {
        let mut state = handler_state.lock().unwrap_or_else(|e| e.into_inner());
        state.request_log.push(format!("{} {}", request.method, request.path));
        route(&mut state, request, relay_now())
    }));
    MiniRelay { server, state }
}

fn route(state: &mut RelayState, request: &Request<'_>, now: DateTime<Utc>) -> TestResponse {
    let (method, path) = (request.method, request.path);

    if path == "/api/relay/health" && method == "GET" {
        return TestResponse::Json(
            200,
            json!({
                "ok": true, "service": "kinelume-relay-loopback-test", "env": "staging", "region": state.region,
                "billingModel": "no_mcp_credits", "maxPayloadBytes": 1_048_576u64, "timestamp": rfc3339(now),
            }),
        );
    }

    let (account_id, caller_device) = match state.authenticate(request) {
        Ok(pair) => pair,
        Err((status, body)) => return TestResponse::Json(status, body),
    };

    if path == "/api/relay/device/connect" && method == "GET" {
        let capabilities: Vec<String> =
            request.query.get("capabilities").map(|v| v.split(',').filter(|s| !s.is_empty()).map(str::to_string).collect()).unwrap_or_default();
        let allowed_roots: Vec<String> = request
            .query
            .get("allowedRoots")
            .map(|v| v.split(',').filter(|s| !s.is_empty()).map(|r| r.trim_end_matches('/').to_string()).collect())
            .unwrap_or_default();
        let device = state.devices.entry(caller_device.clone()).or_insert_with(|| RelayDevice {
            account_id: account_id.clone(),
            capabilities: Vec::new(),
            allowed_roots: Vec::new(),
            connected: false,
            connected_at: None,
        });
        if device.account_id != account_id {
            return TestResponse::Json(403, json!({ "ok": false, "error": "DEVICE_BOUND_TO_OTHER_ACCOUNT" }));
        }
        device.capabilities = capabilities;
        device.allowed_roots = allowed_roots;
        device.connected = true;
        device.connected_at = Some(rfc3339(now));
        return TestResponse::Json(
            200,
            json!({
                "ok": true, "deviceId": caller_device, "accountId": account_id, "connectedAt": device.connected_at,
                "capabilities": device.capabilities, "allowedRoots": device.allowed_roots, "region": state.region,
            }),
        );
    }

    if path == "/api/relay/devices" && method == "GET" {
        let connected: Vec<Value> = state
            .devices
            .iter()
            .filter(|(_, d)| d.account_id == account_id && d.connected)
            .map(|(id, d)| {
                json!({
                    "deviceId": id, "accountId": d.account_id, "capabilities": d.capabilities,
                    "allowedRoots": d.allowed_roots, "connectedAt": d.connected_at,
                })
            })
            .collect();
        return TestResponse::Json(200, json!({ "ok": true, "accountId": account_id, "planTier": state.plan_tier, "connectedDevices": connected }));
    }

    if path == "/api/relay/devices/disconnect" && method == "POST" {
        let body = request.json.clone().unwrap_or(Value::Null);
        let target = body.get("deviceId").and_then(Value::as_str).unwrap_or("").to_string();
        if target.is_empty() {
            return TestResponse::Json(400, json!({ "ok": false, "error": "MISSING_DEVICE_ID" }));
        }
        let mut closed = 0;
        if let Some(device) = state.devices.get_mut(&target)
            && device.account_id == account_id
            && device.connected
        {
            device.connected = false;
            closed = 1;
        }
        return TestResponse::Json(200, json!({ "ok": true, "deviceId": target, "closedCount": closed }));
    }

    if path == "/api/relay/tasks" && method == "POST" {
        let body = request.json.clone().unwrap_or(Value::Null);
        let target_device = body.get("deviceId").and_then(Value::as_str).unwrap_or("").to_string();
        let request_id = body.get("requestId").and_then(Value::as_str).unwrap_or("").to_string();
        let task_method = body.get("method").and_then(Value::as_str).unwrap_or("").to_string();
        let requested_path = body.get("requestedPath").and_then(Value::as_str).map(str::to_string);
        let params = body.get("params").cloned().unwrap_or(Value::Null);
        if target_device.is_empty() || request_id.is_empty() || task_method.is_empty() {
            return TestResponse::Json(400, json!({ "ok": false, "error": "INVALID_TASK_REQUEST" }));
        }
        // The target device belongs to this account and is not revoked (owned copies: the state
        // is mutated below while these facts are consulted).
        let (device_account, device_roots, device_connected, device_revoked) = match state.devices.get(&target_device) {
            Some(device) => (device.account_id.clone(), device.allowed_roots.clone(), device.connected, state.revoked_devices.contains(&target_device)),
            None => return TestResponse::Json(404, json!({ "ok": false, "error": "DEVICE_NOT_FOUND" })),
        };
        if device_account != account_id {
            return TestResponse::Json(403, json!({ "ok": false, "error": "DEVICE_NOT_FOUND" }));
        }
        if device_revoked {
            return TestResponse::Json(403, json!({ "ok": false, "error": "DEVICE_REVOKED" }));
        }
        let hash = payload_hash(&task_method, &params, requested_path.as_deref());
        // Idempotency: the same id with the same intent replays; a different intent conflicts.
        enum Lookup {
            Missing,
            Conflict,
            Replay(Value),
        }
        let lookup = match state.tasks.get(&request_id) {
            None => Lookup::Missing,
            Some(existing) if existing.device_id != target_device || existing.method != task_method || existing.payload_hash != hash => Lookup::Conflict,
            Some(existing) => Lookup::Replay(json!({
                "ok": true, "replayed": true, "requestId": existing.request_id, "deviceId": existing.device_id,
                "state": existing.state, "receipt": existing.receipt, "createdAt": existing.created_at,
                "region": state.region, "billedCredits": 0,
            })),
        };
        match lookup {
            Lookup::Conflict => return TestResponse::Json(409, json!({ "ok": false, "error": "IDEMPOTENCY_CONFLICT", "requestId": request_id })),
            Lookup::Replay(mut out) => {
                let counters = state.bump(now);
                merge_counters(&mut out, &counters);
                return TestResponse::Json(200, out);
            }
            Lookup::Missing => {}
        }
        // The server-side path gate (the live worker's `isPathAllowed`).
        if let Some(requested) = &requested_path
            && !is_path_allowed(requested, &device_roots)
        {
            return TestResponse::Json(
                403,
                json!({ "ok": false, "error": "PATH_OUT_OF_BOUNDS", "detail": "Requested path is outside the device's authorized root directories." }),
            );
        }
        let counters = state.bump(now);
        let now_iso = rfc3339(now);
        let state_name = if device_connected { "dispatched" } else { "queued" };
        state.tasks.insert(
            request_id.clone(),
            RelayTaskRow {
                request_id: request_id.clone(),
                device_id: target_device.clone(),
                method: task_method.clone(),
                payload_hash: hash,
                state: state_name.to_string(),
                receipt: Value::Null,
                created_at: now_iso.clone(),
            },
        );
        let mut body_out = json!({
            "ok": true, "requestId": request_id, "deviceId": target_device, "state": state_name,
            "createdAt": now_iso, "region": state.region, "billedCredits": 0,
        });
        merge_counters(&mut body_out, &counters);
        if !device_connected {
            body_out["retryAfterSeconds"] = json!(5);
        }
        return TestResponse::Json(202, body_out);
    } else if let Some(request_id) = path.strip_prefix("/api/relay/tasks/") {
        if method != "GET" {
            return TestResponse::Json(405, json!({ "ok": false, "error": "METHOD_NOT_ALLOWED" }));
        }
        return match state.tasks.get(request_id) {
            Some(row) => TestResponse::Json(
                200,
                json!({
                    "ok": true, "requestId": row.request_id, "deviceId": row.device_id, "method": row.method,
                    "state": row.state, "receipt": row.receipt, "createdAt": row.created_at,
                    "region": state.region, "billedCredits": 0,
                }),
            ),
            None => TestResponse::Json(404, json!({ "ok": false, "error": "TASK_NOT_FOUND" })),
        };
    }
    TestResponse::Json(404, json!({ "ok": false, "error": "NOT_FOUND" }))
}
