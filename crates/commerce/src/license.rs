//! Offline license verification (D06-04, B1): real Ed25519 verification of the `${payloadB64}.${signatureB64}`
//! tokens the issuing service signs, with region/entity/device binding, expiry plus a bounded
//! offline grace window, clock-rollback detection, revocation refusal, bounded offline Free export
//! reservations with idempotent reconnect reconciliation — and the preservation rule: reading,
//! editing, previewing, saving projects and opening existing exports stay allowed even when a
//! license is expired, downgraded or revoked (business requirements §4.1: 到期或降级不删除用户工程、
//! 素材或已导出文件，不锁定读、编辑、预览和保存).
//!
//! The token format matches the issuing service exactly (`kinelume-web/src/worker.ts`
//! `signEd25519Payload`): the payload is serialized to JSON, base64url-encoded **without
//! padding**, and the Ed25519 signature is taken over the ASCII bytes of that base64url string
//! (not over the raw JSON), itself base64url without padding. Verification accepts the public key
//! as raw 32 bytes or as an RFC 8410 SPKI DER document (base64), the shape `/api/license/public-key`
//! returns.
//!
//! **This module never holds a private signing key.** Production code only verifies; the only
//! signing helper in the whole delivery lives in the integration-test tree
//! (`crates/commerce/tests/it/testkeys.rs`), which is test-only by construction — stricter than a
//! `#[cfg(test)]` gate inside the library, because an integration test binary cannot see
//! `#[cfg(test)]` library code at all.

use std::collections::BTreeSet;
use std::time::Duration;

use base64::Engine as _;
use chrono::{DateTime, Utc};
use ring::signature::{ED25519, UnparsedPublicKey};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::region::RegionId;

/// The RFC 8410 SPKI DER prefix of an Ed25519 public key: `SEQUENCE { SEQUENCE { OID 1.3.101.112 } BIT STRING }`.
const ED25519_SPKI_PREFIX: [u8; 12] = [0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00];
/// The raw Ed25519 public key length (RFC 8032).
const ED25519_PUBLIC_KEY_LEN: usize = 32;

/// Errors of offline license verification. Nothing here panics (AGENTS.md rule 13).
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum LicenseError {
    /// The token is not `${payloadB64}.${signatureB64}` or a part is not valid base64url data.
    #[error("malformed license token: {0}")]
    Malformed(String),
    /// The payload is not valid JSON or does not carry the fields a license must have.
    #[error("invalid license payload: {0}")]
    InvalidPayload(String),
    /// The Ed25519 signature does not verify under the configured public key.
    #[error("license signature does not verify (wrong key or tampered token)")]
    BadSignature,
    /// The payload's format version is not the one this build reads.
    #[error("unsupported license payload version {0}")]
    UnsupportedVersion(u32),
    /// The token was issued for another region than the release config in force (B0: 跨区令牌拒绝).
    #[error("license region mismatch: token says `{found}`, this release is `{expected}`")]
    RegionMismatch { expected: RegionId, found: String },
    /// The token was issued by another issuing entity than this release's.
    #[error("license issuing-entity mismatch: token says `{found}`, this release expects `{expected}`")]
    EntityMismatch { expected: String, found: String },
    /// The token is bound to another device than this one.
    #[error("license device mismatch: token is bound to `{found}`, this device is `{expected}`")]
    DeviceMismatch { expected: String, found: String },
    /// The device or the token id (`jti`) is on the revocation list.
    #[error("license revoked: {0}")]
    Revoked(RevocationReason),
    /// The system clock moved backwards beyond the tolerated window: a stale-token replay defense.
    #[error("clock rollback detected: last seen {last_seen}, now {now}")]
    ClockRollback { last_seen: DateTime<Utc>, now: DateTime<Utc> },
    /// A timestamp in the payload is not RFC 3339.
    #[error("invalid license timestamp `{value}`: {reason}")]
    BadTimestamp { value: String, reason: String },
}

/// Why a license was refused as revoked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RevocationReason {
    /// The token id (`jti`) was revoked server-side.
    Jti(String),
    /// The bound device was revoked (撤销绑定).
    Device(String),
}

impl std::fmt::Display for RevocationReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RevocationReason::Jti(jti) => write!(f, "token {jti} is revoked"),
            RevocationReason::Device(device) => write!(f, "device {device} is revoked"),
        }
    }
}

/// The Ed25519 public key a release verifies licenses with: raw 32 bytes or an RFC 8410 SPKI DER
/// document, in base64 (standard or URL-safe, padded or not) as `/api/license/public-key` returns.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LicensePublicKey {
    raw: [u8; ED25519_PUBLIC_KEY_LEN],
}

impl LicensePublicKey {
    /// Parse a base64 public key: raw 32 bytes, or a 44-byte RFC 8410 SPKI DER document whose
    /// last 32 bytes are the raw key.
    pub fn from_base64(encoded: &str) -> Result<LicensePublicKey, LicenseError> {
        let cleaned: String = encoded.chars().filter(|c| !c.is_whitespace()).collect();
        let bytes = decode_base64_lenient(&cleaned).ok_or_else(|| LicenseError::Malformed("the public key is not valid base64".into()))?;
        LicensePublicKey::from_bytes(&bytes)
    }

    /// Parse decoded public-key bytes: raw 32, or SPKI DER (12-byte prefix + 32-byte key).
    pub fn from_bytes(bytes: &[u8]) -> Result<LicensePublicKey, LicenseError> {
        if bytes.len() == ED25519_PUBLIC_KEY_LEN {
            let mut raw = [0u8; ED25519_PUBLIC_KEY_LEN];
            raw.copy_from_slice(bytes);
            return Ok(LicensePublicKey { raw });
        }
        if bytes.len() == ED25519_SPKI_PREFIX.len() + ED25519_PUBLIC_KEY_LEN && bytes[..ED25519_SPKI_PREFIX.len()] == ED25519_SPKI_PREFIX {
            let mut raw = [0u8; ED25519_PUBLIC_KEY_LEN];
            raw.copy_from_slice(&bytes[ED25519_SPKI_PREFIX.len()..]);
            return Ok(LicensePublicKey { raw });
        }
        Err(LicenseError::Malformed(format!("the public key is neither 32 raw bytes nor a 44-byte Ed25519 SPKI document (got {} bytes)", bytes.len())))
    }

    /// The raw 32 verification bytes.
    pub fn as_raw(&self) -> &[u8; ED25519_PUBLIC_KEY_LEN] {
        &self.raw
    }
}

/// Decode base64 leniently across the alphabets a key or token may arrive in.
fn decode_base64_lenient(encoded: &str) -> Option<Vec<u8>> {
    use base64::engine::general_purpose::{STANDARD, URL_SAFE, URL_SAFE_NO_PAD};
    URL_SAFE_NO_PAD.decode(encoded).ok().or_else(|| STANDARD.decode(encoded).ok()).or_else(|| URL_SAFE.decode(encoded).ok())
}

/// The license payload exactly as the issuing service signs it (`/api/license/issue`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LicensePayload {
    /// The payload format version; this build reads `1`.
    pub v: u32,
    /// The token id; a revoked `jti` is refused.
    pub jti: String,
    /// The issuing region (`overseas` / `domestic`).
    #[serde(rename = "regionId")]
    pub region_id: String,
    /// The issuing entity id.
    #[serde(rename = "issuingEntity")]
    pub issuing_entity: String,
    /// The account the license was issued to.
    #[serde(rename = "accountId")]
    pub account_id: String,
    /// The device the license is bound to.
    #[serde(rename = "deviceId")]
    pub device_id: String,
    /// The plan tier the license grants.
    #[serde(rename = "planTier")]
    pub plan_tier: String,
    /// The price-table version the grant was issued under.
    #[serde(rename = "priceTableVersion")]
    pub price_table_version: String,
    /// RFC 3339 issuance time.
    #[serde(rename = "issuedAt")]
    pub issued_at: String,
    /// RFC 3339 expiry: the license stops granting new entitlements after this.
    #[serde(rename = "expiresAt")]
    pub expires_at: String,
    /// RFC 3339 start of the entitlement period.
    #[serde(rename = "entitlementPeriodStart")]
    pub entitlement_period_start: String,
    /// RFC 3339 end of the entitlement period.
    #[serde(rename = "entitlementPeriodEnd")]
    pub entitlement_period_end: String,
    /// The Free tier's local export limit for the period; `None` for paid tiers.
    #[serde(rename = "localExportLimit")]
    pub local_export_limit: Option<u32>,
    /// The server's remaining-export hint at issuance (informational only, never authoritative).
    #[serde(rename = "localExportsRemainingHint")]
    pub local_exports_remaining_hint: Option<u32>,
    /// Whether a brand watermark applies: always `false` for every tier (business requirements §2).
    #[serde(rename = "brandWatermark")]
    pub brand_watermark: bool,
}

impl LicensePayload {
    /// Parse a payload from its JSON form, refusing a missing field or unknown version shape.
    pub fn parse(json: &Value) -> Result<LicensePayload, LicenseError> {
        let payload: LicensePayload = serde_json::from_value(json.clone()).map_err(|e| LicenseError::InvalidPayload(e.to_string()))?;
        if payload.v != 1 {
            return Err(LicenseError::UnsupportedVersion(payload.v));
        }
        Ok(payload)
    }
}

/// What this release expects a license to be bound to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LicenseExpectations {
    /// The release's region (B0: a cross-region token is refused).
    pub region: RegionId,
    /// The issuing-entity id this release expects (the id the issuing service stamps).
    pub issuing_entity: String,
    /// This device's id.
    pub device_id: String,
}

/// The revocation list this build refuses: revoked token ids and revoked devices. The app caches
/// it from server responses (`DEVICE_REVOKED`) and from the account's device list; a license bound
/// to a revoked device or carrying a revoked `jti` is refused even inside its validity window.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RevocationList {
    jtis: BTreeSet<String>,
    devices: BTreeSet<String>,
}

impl RevocationList {
    /// An empty list.
    pub fn new() -> RevocationList {
        RevocationList::default()
    }

    /// Refuse the token id `jti` from now on.
    pub fn revoke_jti(&mut self, jti: impl Into<String>) {
        self.jtis.insert(jti.into());
    }

    /// Refuse the device `device_id` from now on (its sessions and licenses die with it).
    pub fn revoke_device(&mut self, device_id: impl Into<String>) {
        self.devices.insert(device_id.into());
    }

    /// Whether the token id is revoked.
    pub fn is_revoked_jti(&self, jti: &str) -> bool {
        self.jtis.contains(jti)
    }

    /// Whether the device is revoked.
    pub fn is_revoked_device(&self, device_id: &str) -> bool {
        self.devices.contains(device_id)
    }
}

/// The monotonic clock guard: the app refuses to accept a license whose timestamps run behind the
/// last time it saw a valid one, beyond a small tolerance (时钟回拨检测). This is a replay defense
/// for stale tokens, not a source of truth for billing time.
#[derive(Clone, Debug)]
pub struct LicenseClock {
    last_seen: Option<DateTime<Utc>>,
    tolerance: Duration,
}

impl LicenseClock {
    /// A clock guard tolerating `tolerance` of backward drift (NTP corrections, DST-adjacent
    /// clock resets); anything beyond it counts as a rollback.
    pub fn new(tolerance: Duration) -> LicenseClock {
        LicenseClock { last_seen: None, tolerance }
    }

    /// The last valid observation, if any.
    pub fn last_seen(&self) -> Option<DateTime<Utc>> {
        self.last_seen
    }

    /// Record `now` as observed; `Err(ClockRollback)` when it runs more than the tolerance behind
    /// the last observation (and nothing is recorded).
    pub fn note(&mut self, now: DateTime<Utc>) -> Result<(), ClockRollback> {
        if let Some(last) = self.last_seen
            && now + self.tolerance < last
        {
            return Err(ClockRollback { last_seen: last, now });
        }
        if self.last_seen.is_none_or(|last| now > last) {
            self.last_seen = Some(now);
        }
        Ok(())
    }
}

/// Why the clock was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClockRollback {
    /// The last valid observation.
    pub last_seen: DateTime<Utc>,
    /// The refused (earlier) observation.
    pub now: DateTime<Utc>,
}

/// What stays allowed no matter what the license says: reading, editing, previewing, saving
/// projects and opening existing exports are never locked by expiry, downgrade or revocation
/// (business requirements §4.1). Every field is always `true` — the type exists so the rule is
/// typed, tested and impossible to forget at a call site.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PreservedAccess {
    /// Open and read projects.
    pub can_read: bool,
    /// Edit projects.
    pub can_edit: bool,
    /// Preview frames.
    pub can_preview: bool,
    /// Save projects.
    pub can_save: bool,
    /// Open files the user already exported.
    pub can_open_existing_exports: bool,
}

impl PreservedAccess {
    /// The always-allowed set.
    pub const ALWAYS: PreservedAccess = PreservedAccess { can_read: true, can_edit: true, can_preview: true, can_save: true, can_open_existing_exports: true };

    /// Whether every preserved capability is allowed (always true; asserted at call sites).
    pub fn all(&self) -> bool {
        self.can_read && self.can_edit && self.can_preview && self.can_save && self.can_open_existing_exports
    }
}

/// Where a verified license stands right now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LicenseState {
    /// Valid: expires after `at`.
    Active { expires_at: DateTime<Utc> },
    /// Expired, but inside the bounded offline grace window that ends at `until`: work continues
    /// offline; new server-side grants wait for reconnection.
    InGrace { expired_at: DateTime<Utc>, until: DateTime<Utc> },
    /// Expired beyond the grace window: preserved capabilities still apply, new grants do not.
    Expired { expired_at: DateTime<Utc> },
}

/// A verified license and what it stands for right now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LicenseAssessment {
    /// The verified payload.
    pub payload: LicensePayload,
    /// Where the license stands.
    pub state: LicenseState,
    /// What stays allowed regardless (always the full preserved set).
    pub preserved: PreservedAccess,
}

impl LicenseAssessment {
    /// Whether the license currently grants entitlements (active or inside grace).
    pub fn grants(&self) -> bool {
        matches!(self.state, LicenseState::Active { .. } | LicenseState::InGrace { .. })
    }

    /// The Free tier's local export limit, when the license names one.
    pub fn local_export_limit(&self) -> Option<u32> {
        self.payload.local_export_limit
    }
}

/// Parse an RFC 3339 timestamp.
fn parse_rfc3339(value: &str) -> Result<DateTime<Utc>, LicenseError> {
    DateTime::parse_from_rfc3339(value)
        .map(|dt| dt.with_timezone(&Utc))
        .map_err(|e| LicenseError::BadTimestamp { value: value.to_string(), reason: e.to_string() })
}

/// Verify one `${payloadB64}.${signatureB64}` license token offline.
///
/// Checks, in order: token shape, the Ed25519 signature over the base64url payload string, the
/// payload version, region, issuing entity, device binding, revocation (device then `jti`), and
/// the expiry/grace state at `now`. A clock rollback is the caller's `LicenseClock` to detect
/// ([`LicenseStore::observe` wires it in]); this function itself is stateless.
pub fn verify_license_token(
    token: &str,
    public_key: &LicensePublicKey,
    expectations: &LicenseExpectations,
    revocations: &RevocationList,
    now: DateTime<Utc>,
    grace: Duration,
) -> Result<LicenseAssessment, LicenseError> {
    let (payload_b64, signature_b64) = token.split_once('.').ok_or_else(|| LicenseError::Malformed("the token is not `payload.signature`".into()))?;
    if payload_b64.is_empty() || signature_b64.is_empty() || signature_b64.contains('.') {
        return Err(LicenseError::Malformed("the token is not `payload.signature`".into()));
    }
    let payload_bytes = decode_base64_lenient(payload_b64).ok_or_else(|| LicenseError::Malformed("the payload part is not valid base64url".into()))?;
    let signature = decode_base64_lenient(signature_b64).ok_or_else(|| LicenseError::Malformed("the signature part is not valid base64url".into()))?;

    // The signature covers the ASCII bytes of the base64url payload string, exactly as the
    // issuing service signs it (signEd25519Payload signs `TextEncoder().encode(payloadB64)`).
    let verdict = UnparsedPublicKey::new(&ED25519, public_key.as_raw()).verify(payload_b64.as_bytes(), &signature);
    if verdict.is_err() {
        return Err(LicenseError::BadSignature);
    }

    let json: Value = serde_json::from_slice(&payload_bytes).map_err(|e| LicenseError::InvalidPayload(e.to_string()))?;
    let payload = LicensePayload::parse(&json)?;

    if payload.region_id != expectations.region.slug() {
        return Err(LicenseError::RegionMismatch { expected: expectations.region, found: payload.region_id.clone() });
    }
    if payload.issuing_entity != expectations.issuing_entity {
        return Err(LicenseError::EntityMismatch { expected: expectations.issuing_entity.clone(), found: payload.issuing_entity.clone() });
    }
    if payload.device_id != expectations.device_id {
        return Err(LicenseError::DeviceMismatch { expected: expectations.device_id.clone(), found: payload.device_id.clone() });
    }
    if revocations.is_revoked_device(&payload.device_id) {
        return Err(LicenseError::Revoked(RevocationReason::Device(payload.device_id.clone())));
    }
    if revocations.is_revoked_jti(&payload.jti) {
        return Err(LicenseError::Revoked(RevocationReason::Jti(payload.jti.clone())));
    }

    let expires_at = parse_rfc3339(&payload.expires_at)?;
    let issued_at = parse_rfc3339(&payload.issued_at)?;
    parse_rfc3339(&payload.entitlement_period_start)?;
    parse_rfc3339(&payload.entitlement_period_end)?;
    if issued_at > now + chrono::Duration::minutes(5) {
        // A token issued far in the future is a tampered or mis-set clock artifact.
        return Err(LicenseError::InvalidPayload("the license was issued in the future".into()));
    }

    let grace_secs = i64::try_from(grace.as_secs()).map_err(|_| LicenseError::InvalidPayload("the grace window is out of range".into()))?;
    let grace_duration = chrono::TimeDelta::try_seconds(grace_secs).ok_or_else(|| LicenseError::InvalidPayload("the grace window is out of range".into()))?;
    let state = if now < expires_at {
        LicenseState::Active { expires_at }
    } else if now < expires_at + grace_duration {
        LicenseState::InGrace { expired_at: expires_at, until: expires_at + grace_duration }
    } else {
        LicenseState::Expired { expired_at: expires_at }
    };
    Ok(LicenseAssessment { payload, state, preserved: PreservedAccess::ALWAYS })
}

/// The state of one offline Free export reservation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum OfflineReservationState {
    /// Reserved offline, not yet delivered or returned.
    Reserved,
    /// Delivered and reconciled against the server strictly once.
    Settled,
    /// Returned offline (failed or cancelled), never charged.
    Released,
}

/// One offline Free export reservation from the license's bounded pool.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OfflineReservation {
    /// The reservation id (the export's idempotency id).
    pub id: String,
    /// The entitlement period key it was reserved under.
    pub period_key: String,
    /// The units reserved (an image sequence counts as its frames' delivery once).
    pub units: u32,
    /// Its state.
    pub state: OfflineReservationState,
}

/// What the server reports about one offline reservation at reconciliation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OfflineSettlementReport {
    /// The reservation id.
    pub reservation_id: String,
    /// Whether the server settled it (delivered) or released it.
    pub settled: bool,
}

/// What a reconciliation pass changed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReconcileSummary {
    /// Reservations moved to Settled by this pass.
    pub settled_now: u32,
    /// Reservations this pass left untouched because they were already Settled (幂等：只结算一次).
    pub already_settled: u32,
    /// Reservations moved to Released by this pass.
    pub released_now: u32,
    /// Reports naming reservations this book does not hold.
    pub unknown: u32,
}

/// The bounded offline Free export reservation book: while offline (or inside the grace window)
/// the app may reserve Free exports up to the license's limit, and at reconnection every
/// reservation is reconciled against the server **strictly once** — a repeated reconciliation
/// changes nothing (同一额度只结算一次).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OfflineReservationBook {
    limit: u32,
    entries: Vec<OfflineReservation>,
}

impl OfflineReservationBook {
    /// A book bounded by `limit` (the license's `localExportLimit`).
    pub fn new(limit: u32) -> OfflineReservationBook {
        OfflineReservationBook { limit, entries: Vec::new() }
    }

    /// The bound.
    pub fn limit(&self) -> u32 {
        self.limit
    }

    /// Every reservation.
    pub fn entries(&self) -> &[OfflineReservation] {
        &self.entries
    }

    /// The reserved (unsettled, unreleased) unit total against the bound.
    pub fn reserved_units(&self) -> u32 {
        self.entries.iter().filter(|e| e.state == OfflineReservationState::Reserved).map(|e| e.units).sum()
    }

    /// Reserve `units` offline; `Err` when the bounded pool is exhausted (离线免费导出采用有界配额预留).
    pub fn reserve(&mut self, id: impl Into<String>, period_key: impl Into<String>, units: u32) -> Result<(), LicenseError> {
        let id = id.into();
        let period_key = period_key.into();
        if units == 0 || units > 10 {
            return Err(LicenseError::InvalidPayload(format!("an offline export reserves 1..=10 units, got {units}")));
        }
        if self.entries.iter().any(|e| e.id == id) {
            return Err(LicenseError::InvalidPayload(format!("the offline reservation {id:?} already exists")));
        }
        if self.reserved_units() + units > self.limit {
            return Err(LicenseError::InvalidPayload(format!("the offline Free export pool is exhausted ({}/{})", self.reserved_units() + units, self.limit)));
        }
        self.entries.push(OfflineReservation { id, period_key, units, state: OfflineReservationState::Reserved });
        Ok(())
    }

    /// Return one reservation offline (failed or cancelled): idempotent, zero charge.
    pub fn release(&mut self, id: &str) {
        if let Some(entry) = self.entries.iter_mut().find(|e| e.id == id)
            && entry.state == OfflineReservationState::Reserved
        {
            entry.state = OfflineReservationState::Released;
        }
    }

    /// Reconcile against the server's reports; each reservation settles or releases **strictly
    /// once** — a report for an already-reconciled reservation changes nothing.
    pub fn reconcile(&mut self, reports: &[OfflineSettlementReport]) -> ReconcileSummary {
        let mut summary = ReconcileSummary::default();
        for report in reports {
            let Some(entry) = self.entries.iter_mut().find(|e| e.id == report.reservation_id) else {
                summary.unknown += 1;
                continue;
            };
            match entry.state {
                OfflineReservationState::Settled => summary.already_settled += 1,
                // Already returned: re-reconciling changes nothing (只结算/释放一次).
                OfflineReservationState::Released => {}
                OfflineReservationState::Reserved => {
                    entry.state = if report.settled { OfflineReservationState::Settled } else { OfflineReservationState::Released };
                    if report.settled {
                        summary.settled_now += 1;
                    } else {
                        summary.released_now += 1;
                    }
                }
            }
        }
        summary
    }
}

/// The app's offline license state: the current assessment, the monotonic clock guard, the
/// revocation cache and the bounded offline reservation book, wired together.
#[derive(Clone, Debug)]
pub struct LicenseStore {
    expectations: LicenseExpectations,
    clock: LicenseClock,
    revocations: RevocationList,
    assessment: Option<LicenseAssessment>,
    offline: Option<OfflineReservationBook>,
}

impl LicenseStore {
    /// A store for `expectations` with a clock guard tolerating `clock_tolerance` of backward
    /// drift.
    pub fn new(expectations: LicenseExpectations, clock_tolerance: Duration) -> LicenseStore {
        LicenseStore { expectations, clock: LicenseClock::new(clock_tolerance), revocations: RevocationList::new(), assessment: None, offline: None }
    }

    /// The expectations this store verifies against.
    pub fn expectations(&self) -> &LicenseExpectations {
        &self.expectations
    }

    /// The revocation cache (revoke a device or `jti` to refuse its licenses from now on).
    pub fn revocations(&self) -> &RevocationList {
        &self.revocations
    }

    /// Refuse the device this store is bound to (the server answered `DEVICE_REVOKED`).
    pub fn revoke_self(&mut self) {
        self.revocations.revoke_device(self.expectations.device_id.clone());
        self.assessment = None;
    }

    /// Verify `token` at `now`, run it past the clock guard, and remember the assessment. On a
    /// clock rollback the previous assessment is kept and the error is returned: a rolled-back
    /// clock never *replaces* valid state with stale state.
    pub fn observe(&mut self, token: &str, public_key: &LicensePublicKey, now: DateTime<Utc>, grace: Duration) -> Result<&LicenseAssessment, LicenseError> {
        self.clock.note(now).map_err(|rollback| LicenseError::ClockRollback { last_seen: rollback.last_seen, now: rollback.now })?;
        let assessment = verify_license_token(token, public_key, &self.expectations, &self.revocations, now, grace)?;
        self.assessment = Some(assessment);
        // The offline pool is created at the license's bound the first time a license is observed
        // and never grows afterwards: a re-observed license with a higher limit does not silently
        // enlarge the pool of an in-flight offline session (a downgrade keeps the smaller bound).
        if self.offline.is_none() {
            let limit = self.assessment.as_ref().and_then(LicenseAssessment::local_export_limit).unwrap_or(0);
            self.offline = Some(OfflineReservationBook::new(limit));
        }
        match self.assessment.as_ref() {
            Some(assessment) => Ok(assessment),
            None => Err(LicenseError::InvalidPayload("the assessment vanished".into())),
        }
    }

    /// The current assessment, if a valid token was observed.
    pub fn assessment(&self) -> Option<&LicenseAssessment> {
        self.assessment.as_ref()
    }

    /// The bounded offline reservation book, if a license was observed.
    pub fn offline_book(&self) -> Option<&OfflineReservationBook> {
        self.offline.as_ref()
    }

    /// The offline reservation book mutably.
    pub fn offline_book_mut(&mut self) -> Option<&mut OfflineReservationBook> {
        self.offline.as_mut()
    }

    /// What stays allowed right now — the full preserved set at every license state, including
    /// after revocation (到期或降级不锁定读、编辑、预览和保存).
    pub fn preserved(&self) -> PreservedAccess {
        PreservedAccess::ALWAYS
    }
}
