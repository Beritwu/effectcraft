//! The outbound device relay client (D07-01..D07-04, B3 client side).
//!
//! The device initiates every connection outbound; the relay never reaches into the device. This
//! client speaks the relay worker's routes (`kinelume-web/relay/src/relay-worker.ts`):
//! `/api/relay/health`, `/api/relay/device/connect`, `/api/relay/devices`,
//! `/api/relay/devices/disconnect`, `/api/relay/tasks` (submit) and `/api/relay/tasks/:id`
//! (poll). On top of the wire contract the client enforces, **locally and before any network
//! call**:
//!
//! - Account/device/session authorization and [`Confinement`] on every task path: out-of-root
//!   paths, `..` traversal, symlinks and indirect references are refused by the engine's own
//!   confinement resolver, exactly as the relay server's `isPathAllowed` refuses them.
//! - Immediate revocation: a `disconnect` (or a `DEVICE_REVOKED` answer) drops the connection
//!   state at once, and later tasks are refused locally.
//! - Idempotent `request_id` dedup: the same id with the same intent replays the stored receipt
//!   (zero double-edit, zero double-charge); the same id with a different intent is a
//!   `RequestConflict`. Polling an existing task is a separate operation that never submits.
//! - B3 soft thresholds (Free/Basic/Pro/Max: 100k/500k/1M/5M per month, 120/300/600/1200 per
//!   minute) are **strictly observational**: they are counted and reported, never charged, never
//!   a hard quota, never an upgrade gate (商业需求 §3: 阈值只供观测和风控).
//! - Abusive bursts are isolated per session: a session that fires invalid replays or refused
//!   paths in a burst is quarantined locally, while healthy sessions keep working.
//! - When the relay is unreachable or the device is revoked, local editing and exporting continue
//!   under a valid offline license — the relay is an entry point, never a dependency of local
//!   work (云故障不得阻断已有有效本地授权下的正常本地工作).
//!
//! Scope note (honest separation, D07-CLIENT-ACCEPTANCE.md): the production device channel
//! upgrades to a WebSocket after the authorized `connect`; this client's state machine,
//! confinement, dedup and threshold logic are transport-neutral and are proven here against an
//! in-process loopback server speaking the same JSON contracts. The live edge relay, real Agent
//! connections and the B3 load numbers remain external verification items.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, Utc};
use effectcraft_engine::confine::{Access, Confinement};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::api_client::{ApiError, ApiRequest, ApiResponse, HttpMethod};
use crate::region::{CommerceMode, RegionId};

/// Errors of the relay client. Nothing here panics (AGENTS.md rule 13).
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum RelayError {
    /// Commercial services are disabled: the relay is a commercial service and makes no calls.
    #[error("commerce services are disabled for this release: the device relay makes no network calls")]
    CommerceDisabled,
    /// The device is not connected: connect (outbound) first.
    #[error("the relay device is not connected")]
    NotConnected,
    /// The device (or its session) was revoked: every later task is refused.
    #[error("the relay device is revoked: {0}")]
    DeviceRevoked(String),
    /// This session was quarantined after an abusive burst; healthy sessions are unaffected.
    #[error("this relay session is isolated after an abusive burst; reconnect to reset it")]
    SessionIsolated,
    /// The same `request_id` came back with a different intent.
    #[error("request-id conflict: `{0}` was already submitted with a different intent")]
    RequestConflict(String),
    /// A poll named a task this client never submitted and the relay does not know.
    #[error("relay task `{0}` was not found")]
    TaskNotFound(String),
    /// The task's path is outside the device's authorized roots (or a traversal/symlink).
    #[error("task path refused: {0}")]
    PathDenied(String),
    /// The task's parameters are not usable.
    #[error("invalid task parameters: {0}")]
    InvalidParams(String),
    /// The HTTP call failed.
    #[error("relay transport error: {0}")]
    Transport(String),
    /// The relay answered with an error envelope.
    #[error("the relay refused the call: HTTP {status} `{code}` {detail:?}")]
    Server {
        /// The HTTP status.
        status: u16,
        /// The relay's error code.
        code: String,
        /// The relay's detail, when it sent one.
        detail: Option<String>,
    },
    /// The response is not the JSON this client expects.
    #[error("the relay response is not valid JSON: {0}")]
    BadResponse(String),
    /// The confinement check itself could not run.
    #[error("confinement error: {0}")]
    Confinement(String),
}

impl From<ApiError> for RelayError {
    fn from(e: ApiError) -> RelayError {
        RelayError::Transport(e.to_string())
    }
}

/// The transport the relay client sends over: [`HttpRelayTransport`] in production and in the
/// loopback proofs; tests may substitute one.
pub trait RelayTransport: Send + Sync {
    /// Send one request; `Err` only for transport-level failures.
    fn send(&self, req: &ApiRequest) -> Result<ApiResponse, RelayError>;
}

/// The real ureq-backed relay transport.
pub struct HttpRelayTransport {
    agent: ureq::Agent,
}

impl HttpRelayTransport {
    /// A transport with sane timeouts and status codes returned (not raised).
    pub fn new() -> HttpRelayTransport {
        let config = ureq::config::Config::builder()
            .http_status_as_error(false)
            .timeout_global(Some(Duration::from_secs(30)))
            .user_agent(concat!("effectcraft-commerce/", env!("CARGO_PKG_VERSION")))
            .build();
        HttpRelayTransport { agent: ureq::Agent::new_with_config(config) }
    }
}

impl Default for HttpRelayTransport {
    fn default() -> Self {
        HttpRelayTransport::new()
    }
}

impl RelayTransport for HttpRelayTransport {
    fn send(&self, req: &ApiRequest) -> Result<ApiResponse, RelayError> {
        let response = match (req.method, &req.body) {
            (HttpMethod::Get, _) => {
                let mut builder = self.agent.get(req.url.as_str());
                for (name, value) in &req.headers {
                    builder = builder.header(name.as_str(), value.as_str());
                }
                builder.call()
            }
            (HttpMethod::Delete, _) => {
                let mut builder = self.agent.delete(req.url.as_str());
                for (name, value) in &req.headers {
                    builder = builder.header(name.as_str(), value.as_str());
                }
                builder.call()
            }
            (_, Some(body)) => {
                let mut builder = match req.method {
                    HttpMethod::Post => self.agent.post(req.url.as_str()),
                    HttpMethod::Put => self.agent.put(req.url.as_str()),
                    _ => self.agent.post(req.url.as_str()),
                };
                for (name, value) in &req.headers {
                    builder = builder.header(name.as_str(), value.as_str());
                }
                builder.send(body.clone())
            }
            (_, None) => {
                let mut builder = match req.method {
                    HttpMethod::Post => self.agent.post(req.url.as_str()),
                    HttpMethod::Put => self.agent.put(req.url.as_str()),
                    _ => self.agent.post(req.url.as_str()),
                };
                for (name, value) in &req.headers {
                    builder = builder.header(name.as_str(), value.as_str());
                }
                builder.send_empty()
            }
        };
        let response = response.map_err(|e| RelayError::Transport(e.to_string()))?;
        let status = response.status().as_u16();
        let content_type = response.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or_default().to_string();
        let body = response.into_body().read_to_vec().map_err(|e| RelayError::Transport(e.to_string()))?;
        Ok(ApiResponse { status, content_type, body })
    }
}

/// What the device connects with.
#[derive(Clone, Debug)]
pub struct RelayClientConfig {
    /// The relay's base URL.
    pub base_url: String,
    /// The release's region (the relay answers per region; another region's answer is refused).
    pub region: RegionId,
    /// This device's id.
    pub device_id: String,
    /// The account this device belongs to.
    pub account_id: String,
}

/// The B3 soft thresholds of one tier: observational counters only, never a quota, never a bill
/// (商业需求 §3 初始观测值).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SoftThresholds {
    /// The monthly observation value.
    pub monthly: u64,
    /// The per-minute reference value.
    pub per_minute: u64,
}

impl SoftThresholds {
    /// The tier's thresholds: Free 100k/120, Basic 500k/300, Pro 1M/600, Max 5M/1200.
    pub fn for_tier(tier: &str) -> SoftThresholds {
        match tier {
            "basic" => SoftThresholds { monthly: 500_000, per_minute: 300 },
            "pro" => SoftThresholds { monthly: 1_000_000, per_minute: 600 },
            "max" => SoftThresholds { monthly: 5_000_000, per_minute: 1_200 },
            _ => SoftThresholds { monthly: 100_000, per_minute: 120 },
        }
    }
}

/// Where the observational counters stand: crossing a soft threshold changes nothing about what
/// the user may do — it only reports (`soft_exceeded_allowed`, as the relay worker names it).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SoftThresholdStatus {
    /// Below both observation values.
    Normal,
    /// At or above an observation value: still allowed, still uncharged, still no upgrade gate.
    SoftExceededAllowed,
}

/// The per-session observational counters: monthly requests and the current minute's requests,
/// bucketed exactly as the relay worker buckets them (UTC `YYYY-MM` and `YYYY-MM-DDTHH:MM`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SoftThresholdCounters {
    month_key: String,
    month_requests: u64,
    minute_bucket: String,
    minute_requests: u64,
}

impl SoftThresholdCounters {
    /// Empty counters.
    pub fn new() -> SoftThresholdCounters {
        SoftThresholdCounters::default()
    }

    /// Seed the month counter (the relay worker's staging seed hook; observational only).
    pub fn seed_month(&mut self, now: DateTime<Utc>, month_requests: u64) {
        self.month_key = now.format("%Y-%m").to_string();
        self.month_requests = month_requests;
    }

    /// Observe one request at `now` and report where the tier stands. This never charges, never
    /// refuses and never gates: the return value is a report, not a decision.
    pub fn observe(&mut self, now: DateTime<Utc>, thresholds: &SoftThresholds) -> SoftThresholdStatus {
        let month_key = now.format("%Y-%m").to_string();
        let minute_bucket = now.format("%Y-%m-%dT%H:%M").to_string();
        if self.month_key != month_key {
            self.month_key = month_key;
            self.month_requests = 0;
        }
        if self.minute_bucket != minute_bucket {
            self.minute_bucket = minute_bucket;
            self.minute_requests = 0;
        }
        self.month_requests += 1;
        self.minute_requests += 1;
        if self.month_requests > thresholds.monthly || self.minute_requests > thresholds.per_minute {
            SoftThresholdStatus::SoftExceededAllowed
        } else {
            SoftThresholdStatus::Normal
        }
    }

    /// The month count so far.
    pub fn month_requests(&self) -> u64 {
        self.month_requests
    }

    /// The current minute's count.
    pub fn minute_requests(&self) -> u64 {
        self.minute_requests
    }
}

/// What a connect established.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ConnectReceipt {
    /// The device.
    pub device_id: String,
    /// The account.
    pub account_id: String,
    /// When the relay accepted the connection.
    pub connected_at: String,
    /// The capabilities the device announced.
    pub capabilities: Vec<String>,
    /// The authorized roots the device announced (normalized, as the relay stores them).
    pub allowed_roots: Vec<String>,
}

/// One task the device submits or runs.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RelayTask {
    /// The idempotent request id.
    pub request_id: String,
    /// The target device.
    pub device_id: String,
    /// The method (`export`, `project.summary`, …).
    pub method: String,
    /// The method's parameters.
    pub params: Value,
    /// The path the task touches, when it touches one.
    pub requested_path: Option<String>,
}

/// What a submitted task produced.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RelayTaskReceipt {
    /// The request id.
    pub request_id: String,
    /// Whether this call replayed an earlier submission (同号同内容返回既有回执).
    pub replayed: bool,
    /// The relay's state for the task (`dispatched`, `queued`, …).
    pub state: String,
    /// The relay's full answer, verbatim.
    pub response: Value,
    /// The observational threshold status at submission.
    pub soft_threshold_status: SoftThresholdStatus,
    /// The month count at submission.
    pub month_requests: u64,
    /// Credits charged by the relay for this task: always zero (中继不产生账单).
    pub billed_credits: u64,
}

struct TaskRecord {
    intent: String,
    receipt: RelayTaskReceipt,
}

struct BurstGuard {
    minute_bucket: String,
    invalid_strikes: u64,
    quarantined: bool,
}

impl BurstGuard {
    /// Quarantine after this many invalid attempts inside one minute (an abusive burst; a healthy
    /// session never trips it).
    const STRIKE_LIMIT: u64 = 8;

    fn new(now: DateTime<Utc>) -> BurstGuard {
        BurstGuard { minute_bucket: now.format("%Y-%m-%dT%H:%M").to_string(), invalid_strikes: 0, quarantined: false }
    }

    fn note_invalid(&mut self, now: DateTime<Utc>) {
        let bucket = now.format("%Y-%m-%dT%H:%M").to_string();
        if self.minute_bucket != bucket {
            self.minute_bucket = bucket;
            self.invalid_strikes = 0;
        }
        self.invalid_strikes += 1;
        if self.invalid_strikes > Self::STRIKE_LIMIT {
            self.quarantined = true;
        }
    }

    fn is_quarantined(&self) -> bool {
        self.quarantined
    }
}

struct RelayState {
    connected: bool,
    revoked: bool,
    capabilities: Vec<String>,
    allowed_roots: Vec<String>,
    tasks: BTreeMap<String, TaskRecord>,
    counters: SoftThresholdCounters,
    burst: BurstGuard,
}

/// The device-side relay client: outbound connect, authorized and confined task submission,
/// idempotent dedup, immediate revocation, observational thresholds and per-session burst
/// isolation.
pub struct RelayClient {
    transport: Arc<dyn RelayTransport>,
    config: RelayClientConfig,
    mode: CommerceMode,
    plan_tier: String,
    token: String,
    state: Mutex<RelayState>,
}

impl RelayClient {
    /// A client for `config` in `mode`, authenticating with `token`, on the `plan_tier`'s
    /// observational thresholds.
    pub fn new(
        config: RelayClientConfig,
        mode: CommerceMode,
        plan_tier: impl Into<String>,
        token: impl Into<String>,
        transport: Arc<dyn RelayTransport>,
    ) -> RelayClient {
        RelayClient {
            transport,
            config,
            mode,
            plan_tier: plan_tier.into(),
            token: token.into(),
            state: Mutex::new(RelayState {
                connected: false,
                revoked: false,
                capabilities: Vec::new(),
                allowed_roots: Vec::new(),
                tasks: BTreeMap::new(),
                counters: SoftThresholdCounters::new(),
                burst: BurstGuard::new(crate::utc_now()),
            }),
        }
    }

    /// The device id.
    pub fn device_id(&self) -> &str {
        &self.config.device_id
    }

    /// Whether the device currently believes it is connected.
    pub fn is_connected(&self) -> bool {
        self.state.lock().map(|s| s.connected).unwrap_or(false)
    }

    /// The observational counters (never a bill, never a gate).
    pub fn counters(&self) -> Option<SoftThresholdCounters> {
        self.state.lock().map(|s| s.counters.clone()).ok()
    }

    /// Mark the device revoked (the server answered `DEVICE_REVOKED`, or the account revoked
    /// this device): every later task is refused locally at once.
    pub fn mark_revoked(&self) {
        if let Ok(mut state) = self.state.lock() {
            state.revoked = true;
            state.connected = false;
        }
    }

    /// Mark the connection lost (the relay went away): local work continues, remote tasks wait
    /// for a reconnect.
    pub fn mark_disconnected(&self) {
        if let Ok(mut state) = self.state.lock() {
            state.connected = false;
        }
    }

    /// `GET /api/relay/health`: the relay's observational health (billing model `no_mcp_credits`).
    pub fn health(&self) -> Result<Value, RelayError> {
        if !self.mode.is_enabled() {
            return Err(RelayError::CommerceDisabled);
        }
        let value = self.get("/api/relay/health", false)?;
        Ok(value)
    }

    /// `GET /api/relay/device/connect`: the outbound device connection with its announced
    /// capabilities and authorized roots. The production channel upgrades this request to a
    /// WebSocket; the client-side state it establishes is the same.
    pub fn connect(&self, capabilities: &[String], allowed_roots: &[String]) -> Result<ConnectReceipt, RelayError> {
        if !self.mode.is_enabled() {
            return Err(RelayError::CommerceDisabled);
        }
        let normalized: Vec<String> = allowed_roots.iter().map(|r| normalize_root(r)).collect();
        let query = format!(
            "?token={}&capabilities={}&allowedRoots={}",
            url_encode(&self.token),
            url_encode(&capabilities.join(",")),
            url_encode(&normalized.join(",")),
        );
        let value = self.get(&format!("/api/relay/device/connect{query}"), true)?;
        let receipt = ConnectReceipt {
            device_id: self.config.device_id.clone(),
            account_id: self.config.account_id.clone(),
            connected_at: value.get("connectedAt").and_then(Value::as_str).unwrap_or_default().to_string(),
            capabilities: capabilities.to_vec(),
            allowed_roots: normalized,
        };
        if let Ok(mut state) = self.state.lock() {
            state.connected = true;
            state.revoked = false;
            state.capabilities = receipt.capabilities.clone();
            state.allowed_roots = receipt.allowed_roots.clone();
            state.burst = BurstGuard::new(crate::utc_now());
        }
        Ok(receipt)
    }

    /// `GET /api/relay/devices`: the account's connected devices.
    pub fn list_devices(&self) -> Result<Value, RelayError> {
        if !self.mode.is_enabled() {
            return Err(RelayError::CommerceDisabled);
        }
        self.get("/api/relay/devices", false)
    }

    /// `POST /api/relay/devices/disconnect`: drop a device's connection now. Disconnecting this
    /// device drops the local connection state at once — later tasks are refused before the
    /// network (immediate revocation).
    pub fn disconnect(&self, device_id: &str) -> Result<Value, RelayError> {
        if !self.mode.is_enabled() {
            return Err(RelayError::CommerceDisabled);
        }
        let body = json!({ "deviceId": device_id });
        let value = self.post("/api/relay/devices/disconnect", body)?;
        if device_id == self.config.device_id {
            self.mark_disconnected();
        }
        Ok(value)
    }

    /// Submit one task to `device_id` (this device or a sibling of the same account): the path
    /// is confined locally first, the `request_id` is deduped, and the observational counters are
    /// bumped. The same id with the same intent replays the stored receipt; a different intent
    /// is a [`RelayError::RequestConflict`].
    pub fn submit_task(&self, task: &RelayTask) -> Result<RelayTaskReceipt, RelayError> {
        if !self.mode.is_enabled() {
            return Err(RelayError::CommerceDisabled);
        }
        let now = crate::utc_now();
        // 1. Local gates first: revocation, connection, quarantine, confinement — none of these
        //    ever touches the network.
        {
            let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.revoked {
                return Err(RelayError::DeviceRevoked(self.config.device_id.clone()));
            }
            if !state.connected {
                return Err(RelayError::NotConnected);
            }
            if state.burst.is_quarantined() {
                return Err(RelayError::SessionIsolated);
            }
        }
        if let Some(path) = &task.requested_path {
            let roots = self.state.lock().map(|s| s.allowed_roots.clone()).unwrap_or_default();
            // A refused path is an abuse signal: it counts toward burst isolation (a healthy
            // session never fires refused paths in a burst).
            if let Err(e) = self.check_path(path, &task.method, &roots) {
                self.state.lock().unwrap_or_else(|err| err.into_inner()).burst.note_invalid(now);
                return Err(e);
            }
        }
        // 2. Dedup on `request_id`.
        let intent = intent_hash(&task.method, &task.params, task.requested_path.as_deref());
        {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(record) = state.tasks.get(&task.request_id) {
                if record.intent != intent {
                    state.burst.note_invalid(now);
                    return Err(RelayError::RequestConflict(task.request_id.clone()));
                }
                let mut replayed = record.receipt.clone();
                replayed.replayed = true;
                return Ok(replayed);
            }
        }
        // 3. Submit over the wire.
        let body = json!({
            "deviceId": task.device_id,
            "requestId": task.request_id,
            "method": task.method,
            "params": task.params,
            "requestedPath": task.requested_path,
        });
        match self.post("/api/relay/tasks", body) {
            Ok(value) => {
                let thresholds = SoftThresholds::for_tier(&self.plan_tier);
                let status = {
                    let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    state.counters.observe(now, &thresholds)
                };
                let month_requests = self.state.lock().map(|s| s.counters.month_requests()).unwrap_or(0);
                let receipt = RelayTaskReceipt {
                    request_id: task.request_id.clone(),
                    replayed: value.get("replayed").and_then(Value::as_bool).unwrap_or(false),
                    state: value.get("state").and_then(Value::as_str).unwrap_or("queued").to_string(),
                    response: value,
                    soft_threshold_status: status,
                    month_requests,
                    billed_credits: 0,
                };
                if let Ok(mut state) = self.state.lock() {
                    state.tasks.insert(task.request_id.clone(), TaskRecord { intent, receipt: receipt.clone() });
                }
                Ok(receipt)
            }
            Err(e) => {
                // A `DEVICE_REVOKED` answer revokes at once; a path refusal or bad params counts
                // as an invalid attempt toward burst isolation. A transport failure records
                // nothing, so a corrected retry can still go through.
                match &e {
                    RelayError::Server { code, .. } if code == "DEVICE_REVOKED" => self.mark_revoked(),
                    RelayError::Server { code, .. } if code == "PATH_OUT_OF_BOUNDS" || code == "INVALID_TASK_REQUEST" => {
                        self.state.lock().unwrap_or_else(|err| err.into_inner()).burst.note_invalid(now)
                    }
                    _ => {}
                }
                Err(e)
            }
        }
    }

    /// `GET /api/relay/tasks/:id`: poll an existing task. Polling never submits, never dedups
    /// into a new task and never double-charges (区分长任务状态查询与重复派单).
    pub fn poll_task(&self, request_id: &str) -> Result<Value, RelayError> {
        if !self.mode.is_enabled() {
            return Err(RelayError::CommerceDisabled);
        }
        match self.get(&format!("/api/relay/tasks/{}", url_encode(request_id)), false) {
            Err(RelayError::Server { code, .. }) if code == "TASK_NOT_FOUND" => Err(RelayError::TaskNotFound(request_id.to_string())),
            other => other,
        }
    }

    /// The stored receipt of a previously submitted task, if this client holds one.
    pub fn stored_receipt(&self, request_id: &str) -> Option<RelayTaskReceipt> {
        self.state.lock().ok().and_then(|s| s.tasks.get(request_id).map(|r| r.receipt.clone()))
    }

    /// Check `path` against the device's authorized roots with the engine's own confinement
    /// resolver (symlinks and indirect references included).
    fn check_path(&self, path: &str, method: &str, roots: &[String]) -> Result<(), RelayError> {
        let parsed: Vec<std::path::PathBuf> = roots.iter().map(std::path::PathBuf::from).collect();
        let access = if is_write_method(method) { Access::Write } else { Access::Read };
        let confinement = Confinement::new(&parsed, &parsed).map_err(|e| RelayError::Confinement(e.to_string()))?;
        confinement.check(path, access).map_err(|e| RelayError::PathDenied(e.to_string()))?;
        Ok(())
    }

    fn get(&self, path: &str, _query_token: bool) -> Result<Value, RelayError> {
        let url = format!("{}{}", self.config.base_url.trim_end_matches('/'), path);
        let headers = vec![("authorization".to_string(), format!("Bearer {}", self.token))];
        self.send_req(ApiRequest { method: HttpMethod::Get, url, headers, body: None })
    }

    fn post(&self, path: &str, body: Value) -> Result<Value, RelayError> {
        let url = format!("{}{}", self.config.base_url.trim_end_matches('/'), path);
        let headers = vec![("authorization".to_string(), format!("Bearer {}", self.token)), ("content-type".to_string(), "application/json".to_string())];
        let body_bytes = serde_json::to_vec(&body).map_err(|e| RelayError::BadResponse(e.to_string()))?;
        self.send_req(ApiRequest { method: HttpMethod::Post, url, headers, body: Some(body_bytes) })
    }

    fn send_req(&self, req: ApiRequest) -> Result<Value, RelayError> {
        let response = self.transport.send(&req)?;
        let value: Value = serde_json::from_slice(&response.body).map_err(|e| RelayError::BadResponse(format!("HTTP {}: {e}", response.status)))?;
        if response.status >= 400 || value.get("ok").and_then(Value::as_bool) == Some(false) {
            let code = value.get("error").and_then(Value::as_str).unwrap_or("UNKNOWN").to_string();
            let detail = value.get("detail").and_then(Value::as_str).map(str::to_string);
            return Err(RelayError::Server { status: response.status, code, detail });
        }
        if let Some(region) = value.get("region").and_then(Value::as_str)
            && region != self.config.region.slug()
        {
            return Err(RelayError::Transport(format!("region isolation violation: the relay answered for `{region}`")));
        }
        Ok(value)
    }
}

/// Whether a method writes files (its path is checked against the write roots).
fn is_write_method(method: &str) -> bool {
    method.starts_with("export") || method.starts_with("render") || method.starts_with("save") || method.starts_with("write")
}

/// The intent digest the dedup compares: method + params + path.
fn intent_hash(method: &str, params: &Value, path: Option<&str>) -> String {
    use sha2::Digest;
    let joined = format!("{method}\u{1}{}\u{1}{}", serde_json::to_string(params).unwrap_or_default(), path.unwrap_or(""));
    let digest = sha2::Sha256::digest(joined.as_bytes());
    let mut out = String::with_capacity(64);
    use std::fmt::Write;
    for b in digest {
        let _ = write!(out, "{b:02x}");
    }
    out
}

/// Normalize a root the way the relay worker does: forward slashes, no trailing slash.
fn normalize_root(root: &str) -> String {
    let trimmed = root.trim().replace('\\', "/");
    if trimmed.len() > 1 { trimmed.trim_end_matches('/').to_string() } else { trimmed }
}

/// Percent-encode a query value.
fn url_encode(value: &str) -> String {
    let mut out = String::new();
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(byte as char),
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// The confined local task dispatcher: runs an authorized relay task on this device over the
/// engine's typed SDK, with the confinement re-checked at execution time (defense in depth —
/// the client checks before submitting, the dispatcher checks before writing).
pub struct RelayTaskDispatcher {
    read_roots: Vec<std::path::PathBuf>,
    write_roots: Vec<std::path::PathBuf>,
}

impl RelayTaskDispatcher {
    /// A dispatcher over the device's authorized roots.
    pub fn new(read_roots: Vec<std::path::PathBuf>, write_roots: Vec<std::path::PathBuf>) -> RelayTaskDispatcher {
        RelayTaskDispatcher { read_roots, write_roots }
    }

    /// Run `task` on `session`: `export` renders and writes through the typed SDK to a
    /// write-confined path; `project.summary` reads the project. Anything else is refused — the
    /// allow-list is the device's declared capability surface, nothing more.
    pub fn run(&self, task: &RelayTask, session: &mut effectcraft_engine::Session) -> Result<Value, RelayError> {
        let read = Confinement::new(&self.read_roots, &self.write_roots).map_err(|e| RelayError::Confinement(e.to_string()))?;
        match task.method.as_str() {
            "export" => {
                let path = task.requested_path.as_deref().ok_or_else(|| RelayError::InvalidParams("an export task names no path".into()))?;
                let resolved = read.check(path, Access::Write).map_err(|e| RelayError::PathDenied(e.to_string()))?;
                let format = task.params.get("format").and_then(Value::as_str).unwrap_or("png").to_string();
                let request = effectcraft_engine::sdk::ExportRequest { path: resolved.to_string_lossy().into_owned(), format, audio: false, comp: None };
                let report = session.sdk().export(&request).map_err(|e| RelayError::InvalidParams(e.to_string()))?;
                Ok(json!({ "ok": true, "requestId": task.request_id, "report": { "path": report.path, "frames": report.frames, "bytes": report.bytes } }))
            }
            "project.summary" => {
                let summary = session.execute("project.summary", json!({})).map_err(|e| RelayError::InvalidParams(e.to_string()))?;
                Ok(json!({ "ok": true, "requestId": task.request_id, "summary": summary }))
            }
            other => Err(RelayError::InvalidParams(format!("`{other}` is not an authorized relay method on this device"))),
        }
    }
}
