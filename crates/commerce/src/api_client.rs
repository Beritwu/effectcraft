//! The commerce and cloud HTTP client (D06-02..D06-06 + D08 client side; B1/B2/B4 adapters).
//!
//! One client speaks every client-facing route of the issuing service, with the exact endpoint
//! paths, JSON payload and response field names of the server contracts
//! (`kinelume-web/src/worker.ts`, `kinelume-web/src/cloud-b4.ts`):
//! `/api/health`, `/api/license/public-key`, `/api/store/plans`, `/api/auth/session`,
//! `/api/devices`, `/api/devices/revoke`, `/api/account/summary`, `/api/license/issue`,
//! `/api/exports/{reserve,settle,release}` and the B4 cloud routes `/api/cloud/catalog`,
//! `/api/cloud/jobs/estimate`, `/api/cloud/jobs/submit`, `/api/cloud/jobs`,
//! `/api/cloud/jobs/:id`, `/api/cloud/jobs/:id/heartbeat`, `/api/cloud/jobs/:id/settle`,
//! `/api/cloud/storage/sign` (the signed upload/download flow).
//!
//! Three client-side rules are enforced **before** any network call:
//! - [`CommerceMode::Disabled`] refuses every call with [`ApiError::CommerceDisabled`]: with
//!   commercial services off the app makes no commerce traffic at all (B0).
//! - A B4 cloud job requires an explicit `budget_confirmed == true` and a finite, positive
//!   `authorized_max_credits`; `unlimited_budget` or `auto_topup` is refused locally, because an
//!   agent must never open an unlimited budget or auto-buy credits (business requirements §5.1).
//! - Region isolation: the client is bound to one [`RegionConfig`]; a response carrying another
//!   region, or an order in a currency the region does not settle in, is a
//!   [`ApiError::RegionMismatch`] / [`ApiError::CurrencyMismatch`], and a session token issued
//!   under one region is refused by another region's client. Endpoints, accounts, currencies and
//!   tokens never mix across `Overseas` and `Domestic`.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::license::LicensePayload;
use crate::region::{CommerceMode, RegionConfig, RegionId};

/// Errors of the commerce HTTP client. Nothing here panics (AGENTS.md rule 13).
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ApiError {
    /// Commercial services are disabled for this release: no network call is made at all (B0).
    #[error("commerce services are disabled for this release: no commerce network call is made")]
    CommerceDisabled,
    /// A response, account or token belongs to another region than the config in force.
    #[error("region isolation violation: the response is for `{found}`, this client is bound to `{expected}`")]
    RegionMismatch {
        /// The client's region.
        expected: RegionId,
        /// The region the response named.
        found: String,
    },
    /// An order or price names a currency the region does not price or settle in.
    #[error("currency isolation violation: `{0}` is not a currency this region settles in")]
    CurrencyMismatch(String),
    /// The HTTP call itself failed (connection, TLS, timeout).
    #[error("commerce transport error: {0}")]
    Transport(String),
    /// The server answered with an error envelope: `{ok: false, error: CODE}`.
    #[error("the server refused the call: HTTP {status} `{code}` {detail:?}")]
    Server {
        /// The HTTP status.
        status: u16,
        /// The server's error code.
        code: String,
        /// The server's detail, when it sent one.
        detail: Option<String>,
    },
    /// The response is not the JSON this client expects.
    #[error("the commerce response is not valid JSON for this call: {0}")]
    BadResponse(String),
    /// A cloud job was submitted without an explicit, confirmed, finite budget.
    #[error("the cloud job budget was not explicitly confirmed with a finite positive limit")]
    BudgetNotConfirmed,
    /// An unlimited budget was requested: agents must never open one (business requirements §5.1).
    #[error("unlimited budgets are forbidden: an agent must never open an unlimited budget")]
    UnlimitedBudgetForbidden,
    /// Automatic credit top-up was requested: agents must never auto-buy credits.
    #[error("automatic credit top-up is forbidden: an agent must never auto-buy credits")]
    AutoTopupForbidden,
    /// The request could not be built (a bad URL, an unusable body).
    #[error("invalid commerce request: {0}")]
    Invalid(String),
}

/// An HTTP method of the commerce API.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HttpMethod {
    /// GET.
    Get,
    /// POST.
    Post,
    /// PUT.
    Put,
    /// DELETE.
    Delete,
}

/// One outbound commerce API request, transport-neutral.
#[derive(Clone, Debug)]
pub struct ApiRequest {
    /// The method.
    pub method: HttpMethod,
    /// The absolute URL.
    pub url: String,
    /// Extra headers (the client adds `authorization` and `content-type` itself).
    pub headers: Vec<(String, String)>,
    /// The request body bytes, when the method carries one.
    pub body: Option<Vec<u8>>,
}

/// One commerce API response, transport-neutral.
#[derive(Clone, Debug)]
pub struct ApiResponse {
    /// The HTTP status.
    pub status: u16,
    /// The `content-type` header, when sent.
    pub content_type: String,
    /// The raw body bytes.
    pub body: Vec<u8>,
}

/// The transport [`HttpCommerceClient`] sends over: the real one is [`HttpCommerceTransport`]
/// (ureq); tests may substitute an in-process one, but the acceptance proofs run the real HTTP
/// stack against a loopback server.
pub trait CommerceTransport: Send + Sync {
    /// Send one request; `Err` only for transport-level failures — an HTTP error status is a
    /// normal [`ApiResponse`].
    fn send(&self, req: &ApiRequest) -> Result<ApiResponse, ApiError>;
}

/// The real ureq-backed transport.
pub struct HttpCommerceTransport {
    agent: ureq::Agent,
}

impl HttpCommerceTransport {
    /// A transport with sane timeouts and status codes returned (not raised), so the client can
    /// read the server's error envelopes.
    pub fn new() -> HttpCommerceTransport {
        let config = ureq::config::Config::builder()
            .http_status_as_error(false)
            .timeout_global(Some(Duration::from_secs(30)))
            .user_agent(concat!("effectcraft-commerce/", env!("CARGO_PKG_VERSION")))
            .build();
        HttpCommerceTransport { agent: ureq::Agent::new_with_config(config) }
    }
}

impl Default for HttpCommerceTransport {
    fn default() -> Self {
        HttpCommerceTransport::new()
    }
}

impl CommerceTransport for HttpCommerceTransport {
    fn send(&self, req: &ApiRequest) -> Result<ApiResponse, ApiError> {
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
        let response = response.map_err(|e| ApiError::Transport(e.to_string()))?;
        let status = response.status().as_u16();
        let content_type = response.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or_default().to_string();
        let body = response.into_body().read_to_vec().map_err(|e| ApiError::Transport(e.to_string()))?;
        Ok(ApiResponse { status, content_type, body })
    }
}

/// A session token as issued by `/api/auth/session`, bound to the region that issued it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionToken {
    /// The bearer token.
    pub token: String,
    /// The region that issued it (a token never crosses regions).
    pub region: RegionId,
    /// The account it belongs to.
    pub account_id: String,
    /// The device it belongs to.
    pub device_id: String,
    /// RFC 3339 expiry.
    pub expires_at: String,
}

// ---------------------------------------------------------------------------
// Response shapes (the server's exact camelCase field names).
// ---------------------------------------------------------------------------

/// `GET /api/health`.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HealthResponse {
    /// Always true on a served health check.
    pub ok: bool,
    /// The service name.
    pub service: String,
    /// The deployment environment.
    #[serde(default)]
    pub env: String,
    /// Whether the public site is closed.
    #[serde(default)]
    pub site_closed: bool,
    /// Whether the store takes checkout.
    #[serde(default)]
    pub store_enabled: bool,
    /// The serving region.
    pub region: String,
    /// The price-table version in force.
    #[serde(default)]
    pub price_table_version: String,
    /// Whether checkout is configured.
    #[serde(default)]
    pub checkout_configured: bool,
    /// Whether license signing keys are configured.
    #[serde(default)]
    pub license_signing_configured: bool,
    /// Whether the renders bucket is configured.
    #[serde(default)]
    pub r2_configured: bool,
    /// When the check ran.
    #[serde(default)]
    pub timestamp: String,
}

/// `GET /api/license/public-key`.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PublicKeyResponse {
    /// Always true on success.
    pub ok: bool,
    /// The signing algorithm: `Ed25519`.
    pub algorithm: String,
    /// The key format: `spki-base64`.
    pub format: String,
    /// The base64 public key (SPKI DER or raw, per `format`).
    pub public_key: String,
    /// The serving region.
    pub region: String,
    /// The issuing entity id.
    pub issuing_entity: String,
}

/// `POST /api/auth/session`.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionResponse {
    /// Always true on success.
    pub ok: bool,
    /// The account id.
    pub account_id: String,
    /// The device id.
    pub device_id: String,
    /// The region.
    pub region: String,
    /// The bearer session token.
    pub session_token: String,
    /// RFC 3339 expiry.
    pub expires_at: String,
}

/// One device row of `/api/devices` and `/api/account/summary`.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceView {
    /// The device id.
    pub device_id: String,
    /// The device name.
    #[serde(default)]
    pub device_name: Option<String>,
    /// The platform.
    #[serde(default)]
    pub platform: Option<String>,
    /// When it was revoked, if ever.
    #[serde(default)]
    pub revoked_at: Option<String>,
    /// Its last seen time.
    #[serde(default)]
    pub last_seen_at: Option<String>,
    /// When it was created.
    #[serde(default)]
    pub created_at: String,
}

/// `GET /api/devices`.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DevicesResponse {
    /// Always true on success.
    pub ok: bool,
    /// The account.
    pub account_id: String,
    /// Every device of the account.
    #[serde(default)]
    pub devices: Vec<DeviceView>,
}

/// `POST /api/devices/revoke`.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RevokeResponse {
    /// Always true on success.
    pub ok: bool,
    /// The revoked device.
    pub device_id: String,
    /// When it was revoked.
    pub revoked_at: String,
}

/// `POST /api/license/issue`.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IssueLicenseResponse {
    /// Always true on success.
    pub ok: bool,
    /// The signing algorithm: `Ed25519`.
    pub algorithm: String,
    /// The `${payloadB64}.${signatureB64}` token.
    pub token: String,
    /// The signed payload (the same fields the token carries).
    pub payload: LicensePayload,
}

/// The server's local-export counts of one period.
#[derive(Clone, Copy, Debug, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerLedgerCounts {
    /// The period's limit.
    #[serde(default)]
    pub limit: u32,
    /// Settled deliveries.
    #[serde(default)]
    pub settled: u32,
    /// Held reservations.
    #[serde(default)]
    pub reserved: u32,
    /// Available slots.
    #[serde(default)]
    pub available: u32,
}

/// The server's `localExports` block: Free carries counts, paid tiers are unlimited.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerLocalExports {
    /// Whether the tier is unlimited.
    pub unlimited: bool,
    /// The period key (Free).
    #[serde(default)]
    pub period_key: Option<String>,
    /// The limit (Free).
    #[serde(default)]
    pub limit: Option<u32>,
    /// Settled (Free).
    #[serde(default)]
    pub settled: Option<u32>,
    /// Reserved (Free).
    #[serde(default)]
    pub reserved: Option<u32>,
    /// Available (Free).
    #[serde(default)]
    pub available: Option<u32>,
}

/// One order row of `/api/account/summary` (raw server rows: snake_case SQL columns).
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct OrderRow {
    /// The order id.
    pub order_id: String,
    /// The purchased plan sku.
    pub sku: String,
    /// The amount in minor units.
    pub amount_cents: i64,
    /// The ISO currency code.
    pub currency: String,
    /// The order status (paid, refunded, …).
    pub status: String,
    /// The price-table version it was bought under.
    #[serde(default)]
    pub price_table_version: Option<String>,
    /// When it was created.
    #[serde(default)]
    pub created_at: String,
}

/// One subscription row of `/api/account/summary`.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct SubscriptionRow {
    /// The subscription id.
    pub subscription_id: String,
    /// Its plan tier.
    pub plan_tier: String,
    /// Its status (active, canceled, …).
    pub status: String,
    /// The current period start.
    #[serde(default)]
    pub current_period_start: Option<String>,
    /// The current period end.
    #[serde(default)]
    pub current_period_end: Option<String>,
    /// Whether renewal is canceled at the period end (取消续费不提前撤销已购期限).
    #[serde(default)]
    pub cancel_at_period_end: bool,
    /// The price-table version.
    #[serde(default)]
    pub price_table_version: Option<String>,
}

/// The `cloudUsage` block of `/api/account/summary` (the server's
/// `getCloudAccountSummary`): the cloud slot the member center shows, aligned field for field.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudUsageView {
    /// The B4 status marker.
    #[serde(default)]
    pub status: String,
    /// Available credits.
    #[serde(default)]
    pub available_credits: u64,
    /// Reserved credits.
    #[serde(default)]
    pub reserved_credits: u64,
    /// Settled credits.
    #[serde(default)]
    pub settled_credits: u64,
    /// Credits by source (trial, subscription, purchased, refund_adjustment).
    #[serde(default)]
    pub credits_by_source: BTreeMap<String, u64>,
    /// Jobs holding concurrency now.
    #[serde(default)]
    pub active_concurrency: u64,
    /// The tier's concurrency cap.
    #[serde(default)]
    pub max_concurrency: Option<u64>,
    /// The tier's queue priority.
    #[serde(default)]
    pub queue_priority: Option<String>,
    /// Storage used, bytes.
    #[serde(default)]
    pub storage_used_bytes: u64,
    /// Storage quota, bytes.
    #[serde(default)]
    pub storage_quota_bytes: u64,
    /// Whether storage is over quota.
    #[serde(default)]
    pub storage_over_quota: bool,
    /// Storage by category, bytes.
    #[serde(default)]
    pub storage_by_category: BTreeMap<String, u64>,
}

/// `GET /api/account/summary`: the member center's source of truth.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountSummary {
    /// Always true on success.
    pub ok: bool,
    /// The account.
    pub account_id: String,
    /// The calling device.
    pub device_id: String,
    /// The region.
    pub region: String,
    /// The issuing entity.
    pub issuing_entity: String,
    /// The active plan tier.
    pub plan_tier: String,
    /// The price-table version of the grant.
    pub price_table_version: String,
    /// The entitlement period start.
    pub period_start: String,
    /// The entitlement period end.
    pub period_end: String,
    /// The local export counts (Free) or the unlimited marker (paid).
    pub local_exports: ServerLocalExports,
    /// The account's subscriptions.
    #[serde(default)]
    pub subscriptions: Vec<SubscriptionRow>,
    /// The account's orders.
    #[serde(default)]
    pub orders: Vec<OrderRow>,
    /// The account's devices.
    #[serde(default)]
    pub devices: Vec<DeviceView>,
    /// The cloud usage slot.
    #[serde(default)]
    pub cloud_usage: CloudUsageView,
}

/// `POST /api/exports/reserve` request body.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportReserveRequest {
    /// The client's idempotency id.
    pub idempotency_key: String,
    /// The export's stable id.
    pub export_id: String,
    /// The frozen project version.
    pub project_version: String,
    /// The output spec hash.
    pub output_spec_hash: String,
    /// The units (an image sequence delivery counts once; 1..=10).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub units: Option<u32>,
}

/// `POST /api/exports/reserve` response.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportReserveResponse {
    /// Always true on success.
    pub ok: bool,
    /// Whether the tier is unlimited.
    #[serde(default)]
    pub unlimited: bool,
    /// Whether this replayed an existing reservation.
    #[serde(default)]
    pub replayed: bool,
    /// The reservation id (null for unlimited tiers).
    #[serde(default)]
    pub reservation_id: Option<String>,
    /// The reservation state (`reserved`, `unlimited`, …).
    #[serde(default)]
    pub state: String,
    /// The tier (unlimited responses).
    #[serde(default)]
    pub plan_tier: Option<String>,
    /// The export id (unlimited responses).
    #[serde(default)]
    pub export_id: Option<String>,
    /// The period key.
    #[serde(default)]
    pub period_key: Option<String>,
    /// The reserved units.
    #[serde(default)]
    pub units: Option<u32>,
    /// The period counts (limited tiers).
    #[serde(default)]
    pub ledger: Option<ServerLedgerCounts>,
}

/// `POST /api/exports/settle` response.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportSettleResponse {
    /// Always true on success.
    pub ok: bool,
    /// The reservation.
    pub reservation_id: String,
    /// Its state after the call.
    pub state: String,
    /// Whether it was already settled.
    #[serde(default)]
    pub already_settled: bool,
    /// The period counts.
    #[serde(default)]
    pub ledger: Option<ServerLedgerCounts>,
}

/// `POST /api/exports/release` response.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportReleaseResponse {
    /// Always true on success.
    pub ok: bool,
    /// The reservation.
    pub reservation_id: String,
    /// Its state after the call.
    pub state: String,
    /// Whether it was already released.
    #[serde(default)]
    pub already_released: bool,
    /// The period counts.
    #[serde(default)]
    pub ledger: Option<ServerLedgerCounts>,
}

/// `POST /api/cloud/jobs/estimate` request body.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudEstimateRequest {
    /// The compute sku.
    pub sku: String,
    /// The estimated active seconds.
    pub estimated_seconds: f64,
    /// The provider (default `runpod`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
}

/// `POST /api/cloud/jobs/estimate` response.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudEstimateResponse {
    /// Always true on success.
    pub ok: bool,
    /// The B4 price-table version.
    pub price_table_version: String,
    /// The provider.
    pub provider: String,
    /// The sku.
    pub sku: String,
    /// The credit rate per minute.
    pub rate_credits_per_minute: u64,
    /// The billing granularity in seconds.
    pub billing_granularity_sec: u64,
    /// The idle timeout in seconds.
    pub idle_timeout_sec: u64,
    /// The billable seconds the estimate rounds to.
    pub estimated_billable_seconds: u64,
    /// The estimated credits.
    pub estimated_credits: u64,
    /// The account's available credits.
    pub available_credits: u64,
    /// Whether the server requires explicit confirmation (always true).
    pub requires_explicit_confirmation: bool,
}

/// `POST /api/cloud/jobs/submit` request body: the explicit-budget contract.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudJobSubmitRequest {
    /// The client's idempotency id.
    pub idempotency_key: String,
    /// The provider (`runpod`, …).
    pub provider: String,
    /// The compute sku.
    pub sku: String,
    /// The maximum credits this job may spend — finite and positive, confirmed by the user.
    pub authorized_max_credits: i64,
    /// Whether the user explicitly confirmed the budget (must be true).
    pub budget_confirmed: bool,
    /// Whether an unlimited budget was requested (must be false: refused locally).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unlimited_budget: Option<bool>,
    /// Whether credits should auto-top-up (must be false: refused locally).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auto_topup: Option<bool>,
    /// The estimated active seconds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub estimated_seconds: Option<f64>,
    /// The tenant input object key.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input_object_key: Option<String>,
    /// The output specification.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_spec: Option<Value>,
}

/// The credit summary the job responses carry.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreditSummary {
    /// Available credits.
    #[serde(default)]
    pub available_credits: u64,
    /// Reserved credits.
    #[serde(default)]
    pub reserved_credits: u64,
    /// Settled credits.
    #[serde(default)]
    pub settled_credits: u64,
    /// Credits by source.
    #[serde(default)]
    pub by_source: BTreeMap<String, u64>,
    /// Active grants.
    #[serde(default)]
    pub active_grants_count: u64,
    /// Active concurrency.
    #[serde(default)]
    pub active_concurrency: u64,
}

/// `POST /api/cloud/jobs/submit` response.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudJobSubmitResponse {
    /// Always true on success.
    pub ok: bool,
    /// Whether this replayed an existing job.
    #[serde(default)]
    pub replayed: bool,
    /// The job id.
    pub job_id: String,
    /// The provider.
    pub provider: String,
    /// The sku.
    pub sku: String,
    /// The queue priority.
    #[serde(default)]
    pub queue_priority: Option<String>,
    /// The job state (`queued`).
    #[serde(default)]
    pub state: String,
    /// The authorized maximum.
    #[serde(default)]
    pub authorized_max_credits: Option<i64>,
    /// The reserved credits.
    #[serde(default)]
    pub reserved_credits: Option<u64>,
    /// The lease token heartbeats carry.
    #[serde(default)]
    pub lease_token: Option<String>,
    /// The lease expiry.
    #[serde(default)]
    pub lease_expires_at: Option<String>,
    /// The credit summary.
    #[serde(default)]
    pub summary: Option<CreditSummary>,
}

/// `POST /api/cloud/jobs/:id/heartbeat` request body: the lease token plus the actual usage.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudHeartbeatRequest {
    /// The lease token the submit handed out.
    pub lease_token: String,
    /// The reported status (`running`, …).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    /// Queue seconds so far.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub queue_seconds: Option<u64>,
    /// Active seconds so far.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_seconds: Option<u64>,
    /// The next step's estimated credits (the budget-cap probe).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_step_estimated_credits: Option<u64>,
    /// The provider's own job id, once known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider_job_id: Option<String>,
}

/// `POST /api/cloud/jobs/:id/heartbeat` response.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudHeartbeatResponse {
    /// Always true on success.
    pub ok: bool,
    /// The job.
    pub job_id: String,
    /// The state after the heartbeat (`running`, `paused_budget`, …).
    pub state: String,
    /// Why it paused, when it did.
    #[serde(default)]
    pub pause_reason: Option<String>,
    /// Queue seconds so far.
    #[serde(default)]
    pub queue_seconds: u64,
    /// Active seconds so far.
    #[serde(default)]
    pub active_seconds: u64,
    /// The accrued credits at the current granularity.
    #[serde(default)]
    pub accrued_credits: u64,
    /// The authorized maximum.
    #[serde(default)]
    pub authorized_max_credits: Option<i64>,
    /// The renewed lease expiry.
    #[serde(default)]
    pub lease_expires_at: Option<String>,
}

/// `POST /api/cloud/jobs/:id/settle` request body.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudSettleRequest {
    /// The outcome (`succeeded`, `cancelled`, `failed_platform`, `failed_user`).
    pub outcome: String,
    /// The execution receipt id.
    pub receipt_id: String,
    /// Queue seconds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub queue_seconds: Option<u64>,
    /// Active seconds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_seconds: Option<u64>,
    /// The provider cost in micro-USD (internal reconciliation).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider_cost_microusd: Option<i64>,
    /// The delivered output object key.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_object_key: Option<String>,
    /// The output digest.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_sha256: Option<String>,
    /// The error code, for failures.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
}

/// `POST /api/cloud/storage/sign` request body (the signed upload/download flow).
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StorageSignRequest {
    /// `put` (upload) or `get` (download).
    pub op: String,
    /// The storage category.
    pub category: String,
    /// The relative path (or `object_key` for an explicit key).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// An explicit tenant object key.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub object_key: Option<String>,
    /// The token TTL in seconds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ttl_seconds: Option<u64>,
    /// The maximum bytes the token authorizes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_bytes: Option<u64>,
}

/// `POST /api/cloud/storage/sign` response.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StorageSignResponse {
    /// Always true on success.
    pub ok: bool,
    /// The operation.
    pub op: String,
    /// The resolved tenant object key.
    pub object_key: String,
    /// The category.
    pub category: String,
    /// The authorized maximum bytes.
    pub max_bytes: u64,
    /// When the token expires.
    pub expires_at: String,
    /// The origin-relative signed URL.
    pub relative_url: String,
    /// The absolute signed URL.
    pub signed_url: String,
}

/// The commerce client: one [`RegionConfig`], one base URL, one optional session token, and the
/// [`CommerceTransport`] it sends over.
pub struct HttpCommerceClient {
    transport: Arc<dyn CommerceTransport>,
    config: RegionConfig,
    base_url: String,
    session: Option<SessionToken>,
}

impl HttpCommerceClient {
    /// A client bound to `config` at `base_url`, without a session. With
    /// [`CommerceMode::Disabled`] every call is refused with [`ApiError::CommerceDisabled`]
    /// before any network traffic (B0).
    pub fn new(config: RegionConfig, base_url: impl Into<String>) -> HttpCommerceClient {
        HttpCommerceClient { transport: Arc::new(HttpCommerceTransport::new()), config, base_url: base_url.into(), session: None }
    }

    /// A client over an explicit transport (tests substitute loopback stacks here).
    pub fn with_transport(config: RegionConfig, base_url: impl Into<String>, transport: Arc<dyn CommerceTransport>) -> HttpCommerceClient {
        HttpCommerceClient { transport, config, base_url: base_url.into(), session: None }
    }

    /// Attach a session token; `Err(RegionMismatch)` when the token was issued under another
    /// region (tokens never cross regions).
    pub fn with_session(&mut self, token: SessionToken) -> Result<(), ApiError> {
        if token.region != self.config.region {
            return Err(ApiError::RegionMismatch { expected: self.config.region, found: token.region.slug().to_string() });
        }
        self.session = Some(token);
        Ok(())
    }

    /// The region this client is bound to.
    pub fn region(&self) -> RegionId {
        self.config.region
    }

    /// The commerce mode in force.
    pub fn mode(&self) -> CommerceMode {
        self.config.mode
    }

    /// The bound config.
    pub fn config(&self) -> &RegionConfig {
        &self.config
    }

    // -- the endpoint surface ------------------------------------------------

    /// `GET /api/health`.
    pub fn health(&self) -> Result<HealthResponse, ApiError> {
        let value = self.call(HttpMethod::Get, "/api/health", &[], None, false)?;
        parse(&value)
    }

    /// `GET /api/license/public-key`: the key licenses verify under.
    pub fn license_public_key(&self) -> Result<PublicKeyResponse, ApiError> {
        let value = self.call(HttpMethod::Get, "/api/license/public-key", &[], None, false)?;
        parse(&value)
    }

    /// `GET /api/store/plans` (the plan list stays a value: its shapes evolve with the store).
    pub fn store_plans(&self) -> Result<Value, ApiError> {
        self.call(HttpMethod::Get, "/api/store/plans", &[], None, false)
    }

    /// `POST /api/auth/session`: sign in this device.
    pub fn auth_session(&self, email: &str, device_id: &str, device_name: &str, platform: &str) -> Result<SessionResponse, ApiError> {
        let body = serde_json::json!({ "email": email, "deviceId": device_id, "deviceName": device_name, "platform": platform });
        let value = self.call(HttpMethod::Post, "/api/auth/session", &[], Some(body), false)?;
        let response: SessionResponse = parse(&value)?;
        if response.region != self.config.region.slug() {
            return Err(ApiError::RegionMismatch { expected: self.config.region, found: response.region });
        }
        Ok(response)
    }

    /// `GET /api/devices`.
    pub fn devices(&self) -> Result<DevicesResponse, ApiError> {
        let value = self.call(HttpMethod::Get, "/api/devices", &[], None, true)?;
        parse(&value)
    }

    /// `POST /api/devices/revoke`: revoke a device immediately.
    pub fn revoke_device(&self, device_id: &str) -> Result<RevokeResponse, ApiError> {
        let body = serde_json::json!({ "deviceId": device_id });
        let value = self.call(HttpMethod::Post, "/api/devices/revoke", &[], Some(body), true)?;
        parse(&value)
    }

    /// `GET /api/account/summary`: the member center's source of truth, with the region and
    /// currency isolation checks applied to every row.
    pub fn account_summary(&self) -> Result<AccountSummary, ApiError> {
        let value = self.call(HttpMethod::Get, "/api/account/summary", &[], None, true)?;
        let summary: AccountSummary = parse(&value)?;
        self.check_region_str(&summary.region)?;
        if !summary.account_id.starts_with(&format!("{}:", self.config.region.slug())) {
            return Err(ApiError::RegionMismatch { expected: self.config.region, found: summary.account_id.clone() });
        }
        for order in &summary.orders {
            if !self.config.currencies.iter().any(|c| c.code() == order.currency) {
                return Err(ApiError::CurrencyMismatch(order.currency.clone()));
            }
        }
        Ok(summary)
    }

    /// `POST /api/license/issue`: a fresh offline license token for this device.
    pub fn issue_license(&self) -> Result<IssueLicenseResponse, ApiError> {
        let value = self.call(HttpMethod::Post, "/api/license/issue", &[], None, true)?;
        parse(&value)
    }

    /// `POST /api/exports/reserve`.
    pub fn exports_reserve(&self, req: &ExportReserveRequest) -> Result<ExportReserveResponse, ApiError> {
        let body = serde_json::to_value(req).map_err(|e| ApiError::Invalid(e.to_string()))?;
        let value = self.call(HttpMethod::Post, "/api/exports/reserve", &[], Some(body), true)?;
        parse(&value)
    }

    /// `POST /api/exports/settle`: settle once, with the verified output digest.
    pub fn exports_settle(&self, reservation_id: &str, verified_output_sha256: &str) -> Result<ExportSettleResponse, ApiError> {
        let body = serde_json::json!({
            "reservationId": reservation_id,
            "verifiedOutputSha256": verified_output_sha256,
            "delivered": true,
        });
        let value = self.call(HttpMethod::Post, "/api/exports/settle", &[], Some(body), true)?;
        parse(&value)
    }

    /// `POST /api/exports/release`: give a reservation back (failed, cancelled, undelivered).
    pub fn exports_release(&self, reservation_id: &str, reason: &str) -> Result<ExportReleaseResponse, ApiError> {
        let body = serde_json::json!({ "reservationId": reservation_id, "reason": reason });
        let value = self.call(HttpMethod::Post, "/api/exports/release", &[], Some(body), true)?;
        parse(&value)
    }

    /// `GET /api/cloud/catalog` (the B4 resource catalog stays a value: sku lists evolve).
    pub fn cloud_catalog(&self) -> Result<Value, ApiError> {
        self.call(HttpMethod::Get, "/api/cloud/catalog", &[], None, true)
    }

    /// `POST /api/cloud/jobs/estimate`.
    pub fn cloud_estimate(&self, req: &CloudEstimateRequest) -> Result<CloudEstimateResponse, ApiError> {
        let body = serde_json::to_value(req).map_err(|e| ApiError::Invalid(e.to_string()))?;
        let value = self.call(HttpMethod::Post, "/api/cloud/jobs/estimate", &[], Some(body), true)?;
        parse(&value)
    }

    /// `POST /api/cloud/jobs/submit`, behind the client-side budget guard: an unconfirmed,
    /// non-finite or non-positive budget, an unlimited budget or an auto top-up is refused
    /// **before** any network call (business requirements §5.1: Agent 不得自行开启无限预算、
    /// 自动购买点数或升级会员).
    pub fn cloud_submit(&self, req: &CloudJobSubmitRequest) -> Result<CloudJobSubmitResponse, ApiError> {
        if req.unlimited_budget == Some(true) {
            return Err(ApiError::UnlimitedBudgetForbidden);
        }
        if req.auto_topup == Some(true) {
            return Err(ApiError::AutoTopupForbidden);
        }
        if !req.budget_confirmed || req.authorized_max_credits <= 0 || !(req.authorized_max_credits as f64).is_finite() {
            return Err(ApiError::BudgetNotConfirmed);
        }
        let body = serde_json::to_value(req).map_err(|e| ApiError::Invalid(e.to_string()))?;
        let value = self.call(HttpMethod::Post, "/api/cloud/jobs/submit", &[], Some(body), true)?;
        parse(&value)
    }

    /// `GET /api/cloud/jobs` (the job list stays a value: row shapes evolve).
    pub fn cloud_jobs(&self) -> Result<Value, ApiError> {
        self.call(HttpMethod::Get, "/api/cloud/jobs", &[], None, true)
    }

    /// `GET /api/cloud/jobs/:id`.
    pub fn cloud_job(&self, job_id: &str) -> Result<Value, ApiError> {
        self.call(HttpMethod::Get, &format!("/api/cloud/jobs/{job_id}"), &[], None, true)
    }

    /// `POST /api/cloud/jobs/:id/heartbeat`: keep the lease alive and report actual usage.
    pub fn cloud_heartbeat(&self, job_id: &str, req: &CloudHeartbeatRequest) -> Result<CloudHeartbeatResponse, ApiError> {
        let mut body = serde_json::Map::new();
        body.insert("leaseToken".into(), Value::String(req.lease_token.clone()));
        if let Some(status) = &req.status {
            body.insert("status".into(), Value::String(status.clone()));
        }
        if let Some(q) = req.queue_seconds {
            body.insert("queueSeconds".into(), Value::from(q));
        }
        if let Some(a) = req.active_seconds {
            body.insert("activeSeconds".into(), Value::from(a));
        }
        if let Some(next) = req.next_step_estimated_credits {
            body.insert("nextStepEstimatedCredits".into(), Value::from(next));
        }
        if let Some(provider_job_id) = &req.provider_job_id {
            body.insert("providerJobId".into(), Value::String(provider_job_id.clone()));
        }
        let value = self.call(HttpMethod::Post, &format!("/api/cloud/jobs/{job_id}/heartbeat"), &[], Some(Value::Object(body)), true)?;
        parse(&value)
    }

    /// `POST /api/cloud/jobs/:id/settle`: settle the job's credits once, by receipt.
    pub fn cloud_settle(&self, job_id: &str, req: &CloudSettleRequest) -> Result<Value, ApiError> {
        let body = serde_json::to_value(req).map_err(|e| ApiError::Invalid(e.to_string()))?;
        self.call(HttpMethod::Post, &format!("/api/cloud/jobs/{job_id}/settle"), &[], Some(body), true)
    }

    /// `POST /api/cloud/storage/sign` with `op: "put"`: a signed upload URL.
    pub fn storage_sign_upload(&self, path: &str, category: &str, ttl_seconds: Option<u64>, max_bytes: Option<u64>) -> Result<StorageSignResponse, ApiError> {
        let req = StorageSignRequest { op: "put".into(), category: category.into(), path: Some(path.into()), object_key: None, ttl_seconds, max_bytes };
        self.storage_sign(&req)
    }

    /// `POST /api/cloud/storage/sign` with `op: "get"`: a signed download URL.
    pub fn storage_sign_download(&self, object_key: &str, category: &str) -> Result<StorageSignResponse, ApiError> {
        let req = StorageSignRequest {
            op: "get".into(),
            category: category.into(),
            path: None,
            object_key: Some(object_key.into()),
            ttl_seconds: None,
            max_bytes: None,
        };
        self.storage_sign(&req)
    }

    fn storage_sign(&self, req: &StorageSignRequest) -> Result<StorageSignResponse, ApiError> {
        let body = serde_json::to_value(req).map_err(|e| ApiError::Invalid(e.to_string()))?;
        let value = self.call(HttpMethod::Post, "/api/cloud/storage/sign", &[], Some(body), true)?;
        parse(&value)
    }

    // -- the shared call path --------------------------------------------------

    fn session_token(&self) -> Result<&SessionToken, ApiError> {
        self.session.as_ref().ok_or(ApiError::Server { status: 401, code: "UNAUTHORIZED".into(), detail: Some("no session token".into()) })
    }

    fn check_region_str(&self, found: &str) -> Result<(), ApiError> {
        if found != self.config.region.slug() {
            return Err(ApiError::RegionMismatch { expected: self.config.region, found: found.to_string() });
        }
        Ok(())
    }

    /// The one call path: refuse when commerce is disabled, attach the session, send, unfold the
    /// server's `{ok, …}` / `{ok: false, error}` envelopes, and enforce region isolation.
    fn call(&self, method: HttpMethod, path: &str, _query: &[(&str, &str)], body: Option<Value>, auth: bool) -> Result<Value, ApiError> {
        if !self.config.mode.is_enabled() {
            return Err(ApiError::CommerceDisabled);
        }
        let mut headers = Vec::new();
        if auth {
            let token = self.session_token()?;
            headers.push(("authorization".to_string(), format!("Bearer {}", token.token)));
        }
        let body_bytes = match &body {
            Some(value) => {
                headers.push(("content-type".to_string(), "application/json".to_string()));
                Some(serde_json::to_vec(value).map_err(|e| ApiError::Invalid(e.to_string()))?)
            }
            None => None,
        };
        let url = format!("{}{}", self.base_url.trim_end_matches('/'), path);
        let response = self.transport.send(&ApiRequest { method, url, headers, body: body_bytes })?;
        let value: Value = serde_json::from_slice(&response.body).map_err(|e| ApiError::BadResponse(format!("HTTP {}: {e}", response.status)))?;
        if response.status >= 400 || value.get("ok").and_then(Value::as_bool) == Some(false) {
            let code = value.get("error").and_then(Value::as_str).unwrap_or("UNKNOWN").to_string();
            let detail = value.get("detail").and_then(Value::as_str).map(str::to_string);
            return Err(ApiError::Server { status: response.status, code, detail });
        }
        if let Some(region) = value.get("region").and_then(Value::as_str) {
            self.check_region_str(region)?;
        }
        Ok(value)
    }
}

/// Parse a successful response value into its typed shape.
fn parse<T: for<'de> serde::Deserialize<'de>>(value: &Value) -> Result<T, ApiError> {
    serde_json::from_value(value.clone()).map_err(|e| ApiError::BadResponse(e.to_string()))
}
