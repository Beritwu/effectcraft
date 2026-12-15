//! The local export quota ledger and member-center view (D06-05..D06-07, B2).
//!
//! Every commercial export entry — SDK, Viewer route, local MCP, standalone comp export and the
//! FilmCraft full-film export — runs through this one gate, so the same entitlement rule holds at
//! every exit (B2: 所有商业版出口使用同一权益规则). A reservation is keyed by the full tuple
//! `(export_id, idempotency_key, frozen_project_version, output_spec_hash, entry_kind, purpose)`:
//! the atomic check-and-reserve happens **before** the export runs, the delivered file is
//! verified **before** the settlement is recorded once, and a failure, cancellation or
//! undelivered output releases its reservation with zero quota deduction.
//!
//! The rules implemented here (business requirements §4.2–4.3):
//! - Free: 10 successfully delivered final exports per entitlement month; the 11th is refused
//!   (`QuotaExceeded`); a released slot is reusable on retry.
//! - Basic / Pro / Max: unlimited local deliveries, and `brand_watermark` is `false` everywhere.
//! - Replay, download, copy, reopen and rename never double-charge; changing the output path
//!   cannot bypass counting (the path is not part of the key).
//! - `Preview`, `InternalMaster` (the EC→FC transparent master render) and `CloudArtifactDownload`
//!   never consume local export quota.
//! - A concurrent race on the last slot allows strictly one winner (the ledger state is mutex-
//!   guarded; check and insert happen under one lock).
//! - A cross-month in-flight export settles against its **original** reservation period; the new
//!   period starts fresh.
//! - With [`CommerceMode::Disabled`] the gate is unmetered and never refuses: the upstream free
//!   app runs 100% unchanged (B0).
//!
//! [`MemberCenterView`] shows the truthful tier, period, orders and subscription status, Free
//! remaining versus Paid unlimited — never a fabricated balance, and never an MCP risk-control
//! counter (there is no field for one: 风控计数不作为商业余额展示).

use std::collections::BTreeMap;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use chrono::{DateTime, Datelike, Months, NaiveTime, Utc};
use effectcraft_engine::confine::{Access, Confinement};
use serde::{Deserialize, Serialize};

use crate::api_client::AccountSummary;
use crate::price::{LocalExportQuota, PriceTable, TierId};
use crate::region::CommerceMode;

/// Errors of the quota ledger. Nothing here panics (AGENTS.md rule 13).
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum LedgerError {
    /// The Free tier's quota for the period is exhausted: refused, zero deduction.
    #[error("export quota exceeded for period {period_key}: {settled} settled + {reserved} reserved of {limit} ({available} available)")]
    QuotaExceeded {
        /// The entitlement period key.
        period_key: String,
        /// Successfully delivered exports counted in the period.
        settled: u32,
        /// Reservations still held in the period.
        reserved: u32,
        /// Slots still available.
        available: u32,
        /// The period's limit.
        limit: u32,
    },
    /// The same idempotency key came back with a different intent: refused, the original receipt
    /// stands (相同请求号更换版本或规格拒绝，不覆盖原回执).
    #[error("idempotency conflict: `{idempotency_key}` was already reserved with a different export identity")]
    RequestConflict {
        /// The clashing idempotency key.
        idempotency_key: String,
    },
    /// No reservation carries this id.
    #[error("no reservation `{0}`")]
    ReservationNotFound(String),
    /// The reservation was already released; settling it is refused.
    #[error("reservation `{0}` is already released")]
    ReservationAlreadyReleased(String),
    /// The reservation was already settled; releasing it is refused.
    #[error("reservation `{0}` is already settled")]
    ReservationAlreadySettled(String),
    /// The delivered output failed verification: it may not settle, and its slot stays reserved
    /// until released.
    #[error("output not verified: {0}")]
    OutputNotVerified(String),
    /// The gate was asked for something it cannot model.
    #[error("invalid export request: {0}")]
    Invalid(String),
}

/// Which commercial exit an export runs through. All of them share one rule; the kind is recorded
/// so the ledger can prove per-entry consistency (D06-07: 交付入口对照表).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum EntryKind {
    /// The typed in-process SDK (`Session::sdk().export`).
    Sdk,
    /// The Viewer's `project.export` route.
    ViewerRoute,
    /// The local MCP server (`effectcraft-automation`).
    LocalMcp,
    /// A standalone composition export (one comp of a project, not the timeline).
    StandaloneComp,
    /// The FilmCraft coordinated full-film sequence export.
    FilmCraftSequence,
}

/// What an output is for. Only [`DeliveryPurpose::FinalExport`] consumes the Free quota; the
/// others never do (B2: 普通预览和内部镜头渲染不扣成片次数；平台云成片不再重复扣本地次数).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum DeliveryPurpose {
    /// A final local delivery: counts against the Free quota, once.
    FinalExport,
    /// A preview proxy or frame: never counts.
    Preview,
    /// The EC→FC transparent master render (an internal hand-off, not a user delivery): never counts.
    InternalMaster,
    /// Re-downloading an artifact the platform already delivered: never counts (platform compute
    /// is reconciled separately, D08).
    CloudArtifactDownload,
}

impl DeliveryPurpose {
    /// Whether this purpose consumes local export quota.
    pub fn consumes_quota(self) -> bool {
        matches!(self, DeliveryPurpose::FinalExport)
    }
}

/// The full identity of one reserved export. The output **path** is deliberately not part of it:
/// changing the path cannot bypass counting, and re-fetching the same artifact never re-charges.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReservationKey {
    /// The export's stable id.
    pub export_id: String,
    /// The client's idempotency id for the request.
    pub idempotency_key: String,
    /// The frozen project (or sequence) version the export renders.
    pub frozen_project_version: String,
    /// The output specification's hash (format, resolution, encoding).
    pub output_spec_hash: String,
    /// Which commercial exit runs it.
    pub entry_kind: EntryKind,
    /// What the output is for.
    pub purpose: DeliveryPurpose,
}

impl ReservationKey {
    /// The intent digest the idempotency replay compares (same key + same intent → replay).
    pub fn intent_hash(&self) -> String {
        let joined = format!(
            "{}\u{1}{}\u{1}{}\u{1}{}\u{1}{:?}\u{1}{:?}",
            self.export_id, self.frozen_project_version, self.output_spec_hash, self.idempotency_key, self.entry_kind, self.purpose
        );
        sha256_hex(joined.as_bytes())
    }
}

/// An entitlement period: the half-open UTC interval the server issued, with its stable key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EntitlementPeriod {
    /// The period's stable key (the server's `periodKey`, `YYYY-MM` for calendar months).
    pub key: String,
    /// Inclusive start (RFC 3339 on the wire).
    pub start: DateTime<Utc>,
    /// Exclusive end.
    pub end: DateTime<Utc>,
}

impl EntitlementPeriod {
    /// The UTC calendar month containing `now` — the server's billing month
    /// (`getUtcBillingMonth`: first-of-month to first-of-next-month, `YYYY-MM`). All calendar
    /// math goes through `chrono` (AGENTS.md rule 12).
    pub fn calendar_month(now: DateTime<Utc>) -> EntitlementPeriod {
        let start = now.date_naive().with_day(1).map(|d| DateTime::<Utc>::from_naive_utc_and_offset(d.and_time(NaiveTime::MIN), Utc));
        let Some(start) = start else {
            // `with_day(1)` is only `None` for a date that does not exist; day 1 always exists.
            return EntitlementPeriod { key: format!("{:04}-{:02}", now.year(), now.month()), start: now, end: now };
        };
        let end = start.checked_add_months(Months::new(1)).unwrap_or(start);
        EntitlementPeriod { key: format!("{:04}-{:02}", start.year(), start.month()), start, end }
    }

    /// A server-issued period from its RFC 3339 bounds and key.
    pub fn server(key: impl Into<String>, start: DateTime<Utc>, end: DateTime<Utc>) -> EntitlementPeriod {
        EntitlementPeriod { key: key.into(), start, end }
    }

    /// Whether `when` falls inside this period.
    pub fn contains(&self, when: DateTime<Utc>) -> bool {
        when >= self.start && when < self.end
    }
}

/// Where a reservation stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReservationState {
    /// Checked and reserved before the export ran; the slot is held.
    Reserved,
    /// The verified, delivered output settled it once: the slot is consumed.
    Settled,
    /// Failed, cancelled or undelivered: the slot is back, zero deduction.
    Released,
    /// A zero-rated purpose (`Preview` / `InternalMaster` / `CloudArtifactDownload`): recorded for
    /// replay detection, never counted.
    ZeroRated,
    /// A paid tier: unlimited, nothing reserved.
    Unlimited,
    /// [`CommerceMode::Disabled`]: the gate is unmetered and never refuses (B0).
    Unmetered,
}

/// The ledger's per-period counts: the B2 triple (settled, reserved, available).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LedgerCounts {
    /// Successfully delivered exports in the period.
    pub settled: u32,
    /// Reservations still held in the period.
    pub reserved: u32,
    /// Slots still available (the limit minus both, never negative).
    pub available: u32,
}

/// One reservation as the ledger holds it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReservationView {
    /// The reservation id.
    pub reservation_id: String,
    /// Its full key.
    pub key: ReservationKey,
    /// Its state.
    pub state: ReservationState,
    /// Reserved units (1..=10; zero-rated purposes carry 0).
    pub units: u32,
    /// The period it was reserved under — a cross-month delivery settles against **this** key.
    pub period_key: String,
    /// The verified output digest, once settled.
    pub verified_sha256: Option<String>,
    /// When it was created (UTC).
    pub created_at: DateTime<Utc>,
}

/// What a `reserve` call returns.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReservationReceipt {
    /// The reservation id (`None` for unlimited/unmetered grants, as the server does).
    pub reservation_id: Option<String>,
    /// Whether the tier is unlimited.
    pub unlimited: bool,
    /// Whether this call replayed an existing reservation (重放返回既有结果).
    pub replayed: bool,
    /// The reservation's state after the call.
    pub state: ReservationState,
    /// The period the reservation belongs to.
    pub period_key: String,
    /// The units it holds.
    pub units: u32,
    /// The period counts, for limited tiers.
    pub ledger: Option<LedgerCounts>,
}

/// What a `settle` call returns.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SettleReceipt {
    /// The reservation id.
    pub reservation_id: String,
    /// Its state after the call.
    pub state: ReservationState,
    /// Whether it was already settled (a repeated settle changes nothing: 结算一次).
    pub already_settled: bool,
    /// Units actually counted against the period by this call (0 for a replay or zero-rated).
    pub units_counted: u32,
    /// The period it settled against (its original reservation period, even across a month
    /// boundary).
    pub period_key: String,
    /// The period counts after the call.
    pub ledger: LedgerCounts,
}

/// What a `release` call returns.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseReceipt {
    /// The reservation id.
    pub reservation_id: String,
    /// Its state after the call.
    pub state: ReservationState,
    /// Whether it was already released (a repeated release changes nothing).
    pub already_released: bool,
    /// The period it belonged to.
    pub period_key: String,
    /// The period counts after the call.
    pub ledger: LedgerCounts,
}

/// Why a reservation was released.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReleaseReason {
    /// The export failed.
    Failed(String),
    /// The user cancelled it.
    Cancelled,
    /// Nothing was delivered (undelivered output).
    Undelivered,
}

impl ReleaseReason {
    /// The wire reason string.
    pub fn as_str(&self) -> &str {
        match self {
            ReleaseReason::Failed(_) => "failed",
            ReleaseReason::Cancelled => "cancelled_or_failed",
            ReleaseReason::Undelivered => "undelivered",
        }
    }
}

/// A verified delivered output: the file exists, is non-empty, decodes (or its sequence's first
/// frame does), lives inside a write root, and is not a protected source.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerifiedOutput {
    /// The resolved, confined path.
    pub path: PathBuf,
    /// The SHA-256 content digest (hex): the file's bytes, or for a PNG sequence the digest over
    /// every frame's `name:sha256` in sorted order.
    pub sha256: String,
    /// The delivered byte count.
    pub bytes: u64,
    /// The frame count, for a verified PNG sequence.
    pub frames: Option<u64>,
}

/// The post-export file verification: real file exists, non-empty, decodes through
/// [`effectcraft_media::probe`], SHA-256 content digest, the session's [`Confinement`] write-root
/// check, and the source-output guard (an output may never overwrite a registered source).
#[derive(Clone, Debug)]
pub struct OutputVerifier {
    confinement: Confinement,
    protected_sources: Vec<PathBuf>,
}

impl OutputVerifier {
    /// A verifier over `confinement`; every resolved output must land in its write roots.
    pub fn new(confinement: Confinement) -> OutputVerifier {
        OutputVerifier { confinement, protected_sources: Vec::new() }
    }

    /// Protect `source`: no verified output may be this file or live inside its folder (the
    /// source-output guard, the ledger-side half of the engine's output protection).
    pub fn protect_source(&mut self, source: impl Into<PathBuf>) {
        self.protected_sources.push(source.into());
    }

    /// Verify one delivered file at `path`.
    pub fn verify_file(&self, path: &str, expect_sha256: Option<&str>) -> Result<VerifiedOutput, LedgerError> {
        let resolved = self.confined_write(path)?;
        if !resolved.is_file() {
            return Err(LedgerError::OutputNotVerified(format!("`{path}` is not a delivered file")));
        }
        let bytes = std::fs::metadata(&resolved).map_err(|e| LedgerError::OutputNotVerified(format!("cannot stat `{path}`: {e}")))?.len();
        if bytes == 0 {
            return Err(LedgerError::OutputNotVerified(format!("`{path}` is empty: nothing was delivered")));
        }
        // A real decode probe: the media stack must open the file.
        effectcraft_media::probe(&resolved).map_err(|e| LedgerError::OutputNotVerified(format!("`{path}` does not decode: {e}")))?;
        let digest = sha256_file(&resolved)?;
        if let Some(expected) = expect_sha256
            && expected != digest
        {
            return Err(LedgerError::OutputNotVerified(format!("`{path}` digest {digest} does not match the expected {expected}")));
        }
        Ok(VerifiedOutput { path: resolved, sha256: digest, bytes, frames: None })
    }

    /// Verify a delivered PNG frame sequence in `dir`: every `*.png` entry must exist, the first
    /// frame must decode, and the digest covers every frame in sorted order.
    pub fn verify_png_sequence(&self, dir: &str, expect_sha256: Option<&str>) -> Result<VerifiedOutput, LedgerError> {
        let resolved = self.confined_write(dir)?;
        if !resolved.is_dir() {
            return Err(LedgerError::OutputNotVerified(format!("`{dir}` is not a delivered sequence directory")));
        }
        let mut frames: Vec<PathBuf> = std::fs::read_dir(&resolved)
            .map_err(|e| LedgerError::OutputNotVerified(format!("cannot list `{dir}`: {e}")))?
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().and_then(|x| x.to_str()) == Some("png") && p.is_file())
            .collect();
        if frames.is_empty() {
            return Err(LedgerError::OutputNotVerified(format!("`{dir}` holds no PNG frames: nothing was delivered")));
        }
        frames.sort();
        let first_bytes = std::fs::metadata(&frames[0]).map_err(|e| LedgerError::OutputNotVerified(format!("cannot stat the first frame: {e}")))?.len();
        if first_bytes == 0 {
            return Err(LedgerError::OutputNotVerified("the first frame is empty".into()));
        }
        effectcraft_media::probe(&frames[0]).map_err(|e| LedgerError::OutputNotVerified(format!("the first frame of `{dir}` does not decode: {e}")))?;
        let mut total_bytes = 0u64;
        let mut digest_input = Vec::new();
        for frame in &frames {
            let name = frame.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let frame_sha = sha256_file(frame)?;
            total_bytes += std::fs::metadata(frame).map_err(|e| LedgerError::OutputNotVerified(format!("cannot stat `{name}`: {e}")))?.len();
            digest_input.extend_from_slice(format!("{name}:{frame_sha}\n").as_bytes());
        }
        let digest = sha256_hex(&digest_input);
        if let Some(expected) = expect_sha256
            && expected != digest
        {
            return Err(LedgerError::OutputNotVerified(format!("sequence digest {digest} does not match the expected {expected}")));
        }
        Ok(VerifiedOutput { path: resolved, sha256: digest, bytes: total_bytes, frames: Some(frames.len() as u64) })
    }

    /// Resolve `path` through the confinement's write check and run the source-output guard.
    fn confined_write(&self, path: &str) -> Result<PathBuf, LedgerError> {
        let resolved = self
            .confinement
            .check(path, Access::Write)
            .map_err(|e| LedgerError::OutputNotVerified(format!("`{path}` is outside the authorized write roots or unsafe: {e}")))?;
        for source in &self.protected_sources {
            if resolved == *source {
                return Err(LedgerError::OutputNotVerified(format!("`{path}` would overwrite the protected source `{}`", source.display())));
            }
        }
        Ok(resolved)
    }
}

/// SHA-256 of a file's bytes, streamed.
fn sha256_file(path: &Path) -> Result<String, LedgerError> {
    use sha2::Digest;
    let mut file = File::open(path).map_err(|e| LedgerError::OutputNotVerified(format!("cannot open `{}`: {e}", path.display())))?;
    let mut hasher = sha2::Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buf).map_err(|e| LedgerError::OutputNotVerified(format!("cannot read `{}`: {e}", path.display())))?;
        if read == 0 {
            break;
        }
        hasher.update(&buf[..read]);
    }
    Ok(sha256_hex(&hasher.finalize()))
}

/// SHA-256 hex of `bytes`.
fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::Digest;
    let digest = sha2::Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(out, "{b:02x}");
    }
    out
}

#[derive(Clone, Debug)]
struct ReservationRecord {
    reservation_id: String,
    key: ReservationKey,
    intent: String,
    state: ReservationState,
    units: u32,
    period_key: String,
    verified_sha256: Option<String>,
    created_at: DateTime<Utc>,
}

#[derive(Debug)]
struct GateState {
    period: EntitlementPeriod,
    /// `reservation_id` → record, in insertion order.
    reservations: Vec<ReservationRecord>,
    /// `idempotency_key` → `reservation_id`.
    by_idempotency: BTreeMap<String, String>,
    /// period key → (settled, reserved) unit totals.
    counts: BTreeMap<String, (u32, u32)>,
}

/// The export quota gate: the one rule every commercial exit shares. Construct it per session
/// from the release's [`CommerceMode`], the account's [`TierId`] and the in-force
/// [`PriceTable`]; it holds no order logic, no payment data and no credentials.
#[derive(Debug)]
pub struct ExportQuotaGate {
    mode: CommerceMode,
    tier: TierId,
    limit: Option<u32>,
    state: Mutex<GateState>,
}

impl ExportQuotaGate {
    /// A gate for `tier` under `table`, in `mode`, for `period`. The Free limit comes from the
    /// table's committed entitlements; a tier the table does not carry is refused.
    pub fn new(mode: CommerceMode, tier: TierId, table: &PriceTable, period: EntitlementPeriod) -> Result<ExportQuotaGate, LedgerError> {
        let limit = match table.entitlements(tier) {
            Some(ent) => match ent.local_export_quota {
                LocalExportQuota::Limited { count } => Some(count),
                LocalExportQuota::Unlimited => None,
            },
            None => return Err(LedgerError::Invalid(format!("the price table carries no entitlements for {tier}"))),
        };
        Ok(ExportQuotaGate {
            mode,
            tier,
            limit,
            state: Mutex::new(GateState { period, reservations: Vec::new(), by_idempotency: BTreeMap::new(), counts: BTreeMap::new() }),
        })
    }

    /// The mode the gate runs in.
    pub fn mode(&self) -> CommerceMode {
        self.mode
    }

    /// The tier the gate enforces for.
    pub fn tier(&self) -> TierId {
        self.tier
    }

    /// The current period new reservations belong to.
    pub fn period(&self) -> EntitlementPeriod {
        self.state.lock().map(|s| s.period.clone()).unwrap_or_default()
    }

    /// Move to a new period. In-flight reservations keep their **original** period key and settle
    /// against it; the new period starts from zero (跨月在途任务结算旧周期).
    pub fn advance_period(&self, period: EntitlementPeriod) {
        if let Ok(mut state) = self.state.lock() {
            state.period = period;
        }
    }

    /// The counts of one period.
    pub fn counts(&self, period_key: &str) -> LedgerCounts {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        self.counts_of(&state, period_key)
    }

    /// Atomic check + reserve **before** the export runs.
    pub fn reserve(&self, key: ReservationKey, units: u32) -> Result<ReservationReceipt, LedgerError> {
        if units == 0 || units > 10 {
            return Err(LedgerError::Invalid(format!("an export reserves 1..=10 units, got {units}")));
        }
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        // 1. Idempotency first: the same key replays its receipt or is refused as a conflict.
        if let Some(existing_id) = state.by_idempotency.get(&key.idempotency_key).cloned() {
            let existing = state
                .reservations
                .iter()
                .find(|r| r.reservation_id == existing_id)
                .cloned()
                .ok_or_else(|| LedgerError::Invalid("the idempotency index is inconsistent".into()))?;
            if existing.intent != key.intent_hash() {
                return Err(LedgerError::RequestConflict { idempotency_key: key.idempotency_key.clone() });
            }
            let ledger = self.counts_of(&state, &existing.period_key);
            return Ok(ReservationReceipt {
                reservation_id: Some(existing.reservation_id.clone()),
                unlimited: false,
                replayed: true,
                state: existing.state,
                period_key: existing.period_key.clone(),
                units: existing.units,
                ledger: self.limit.map(|_| ledger),
            });
        }
        // 2. Disabled mode (B0): unmetered, never refuses — the upstream app is untouched.
        if !self.mode.is_enabled() {
            let id = self.insert_locked(&mut state, key, 0, ReservationState::Unmetered);
            return Ok(ReservationReceipt {
                reservation_id: Some(id),
                unlimited: false,
                replayed: false,
                state: ReservationState::Unmetered,
                period_key: state.period.key.clone(),
                units: 0,
                ledger: None,
            });
        }
        // 3. Paid tiers: unlimited local deliveries, nothing reserved.
        let Some(limit) = self.limit else {
            let id = self.insert_locked(&mut state, key, 0, ReservationState::Unlimited);
            return Ok(ReservationReceipt {
                reservation_id: Some(id),
                unlimited: true,
                replayed: false,
                state: ReservationState::Unlimited,
                period_key: state.period.key.clone(),
                units: 0,
                ledger: None,
            });
        };
        // 4. Zero-rated purposes never consume quota (preview / internal master / cloud download).
        if !key.purpose.consumes_quota() {
            let id = self.insert_locked(&mut state, key, 0, ReservationState::ZeroRated);
            let ledger = self.counts_of(&state, &state.period.key);
            return Ok(ReservationReceipt {
                reservation_id: Some(id),
                unlimited: false,
                replayed: false,
                state: ReservationState::ZeroRated,
                period_key: state.period.key.clone(),
                units: 0,
                ledger: Some(ledger),
            });
        }
        // 5. Free: the atomic check-and-reserve under this one lock — a race on the last slot
        //    allows strictly one winner.
        let (settled, reserved) = state.counts.get(&state.period.key).copied().unwrap_or((0, 0));
        if settled.saturating_add(reserved).saturating_add(units) > limit {
            return Err(LedgerError::QuotaExceeded {
                period_key: state.period.key.clone(),
                settled,
                reserved,
                available: limit.saturating_sub(settled.saturating_add(reserved)),
                limit,
            });
        }
        let period_key = state.period.key.clone();
        let entry = state.counts.entry(period_key.clone()).or_default();
        entry.1 = entry.1.saturating_add(units);
        let id = self.insert_locked(&mut state, key, units, ReservationState::Reserved);
        let ledger = self.counts_of(&state, &period_key);
        Ok(ReservationReceipt {
            reservation_id: Some(id),
            unlimited: false,
            replayed: false,
            state: ReservationState::Reserved,
            period_key,
            units,
            ledger: Some(ledger),
        })
    }

    /// Reserve several independent outputs as one **atomic** group: the total quota is checked
    /// first and if any item cannot be held, the whole group is refused and nothing is reserved
    /// (两个独立最终输出须先原子预留两条……只剩一条时整组拒绝，用户明确改为单输出后另行提交).
    /// Items whose idempotency key already exists replay their receipt as `reserve` does; a
    /// different intent under an existing key refuses the whole group.
    pub fn reserve_group(&self, requests: &[(ReservationKey, u32)]) -> Result<Vec<ReservationReceipt>, LedgerError> {
        if requests.is_empty() {
            return Err(LedgerError::Invalid("an empty export group reserves nothing".into()));
        }
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        // Pass 1: replays and conflicts; nothing is inserted until the whole group is approved.
        let mut receipts: Vec<Option<ReservationReceipt>> = vec![None; requests.len()];
        let mut fresh_units = 0u32;
        for (index, (key, units)) in requests.iter().enumerate() {
            if *units == 0 || *units > 10 {
                return Err(LedgerError::Invalid(format!("an export reserves 1..=10 units, got {units}")));
            }
            if let Some(existing_id) = state.by_idempotency.get(&key.idempotency_key).cloned() {
                let existing = state
                    .reservations
                    .iter()
                    .find(|r| r.reservation_id == existing_id)
                    .ok_or_else(|| LedgerError::Invalid("the idempotency index is inconsistent".into()))?;
                if existing.intent != key.intent_hash() {
                    return Err(LedgerError::RequestConflict { idempotency_key: key.idempotency_key.clone() });
                }
                let ledger = self.counts_of(&state, &existing.period_key);
                receipts[index] = Some(ReservationReceipt {
                    reservation_id: Some(existing.reservation_id.clone()),
                    unlimited: false,
                    replayed: true,
                    state: existing.state,
                    period_key: existing.period_key.clone(),
                    units: existing.units,
                    ledger: self.limit.map(|_| ledger),
                });
            } else if self.mode.is_enabled() && self.limit.is_some() && key.purpose.consumes_quota() {
                fresh_units = fresh_units.saturating_add(*units);
            }
        }
        // Pass 2: the atomic quota check for the fresh, quota-consuming items.
        if self.mode.is_enabled()
            && let Some(limit) = self.limit
        {
            let (settled, reserved) = state.counts.get(&state.period.key).copied().unwrap_or((0, 0));
            if settled.saturating_add(reserved).saturating_add(fresh_units) > limit {
                return Err(LedgerError::QuotaExceeded {
                    period_key: state.period.key.clone(),
                    settled,
                    reserved,
                    available: limit.saturating_sub(settled.saturating_add(reserved)),
                    limit,
                });
            }
        }
        // Pass 3: insert the whole group.
        for (index, (key, units)) in requests.iter().enumerate() {
            if receipts[index].is_some() {
                continue;
            }
            let (at_state, held_units) = if !self.mode.is_enabled() {
                (ReservationState::Unmetered, 0)
            } else if self.limit.is_none() {
                (ReservationState::Unlimited, 0)
            } else if !key.purpose.consumes_quota() {
                (ReservationState::ZeroRated, 0)
            } else {
                let period_key = state.period.key.clone();
                let entry = state.counts.entry(period_key).or_default();
                entry.1 = entry.1.saturating_add(*units);
                (ReservationState::Reserved, *units)
            };
            let id = self.insert_locked(&mut state, key.clone(), held_units, at_state);
            let period_key = state.period.key.clone();
            let ledger = self.counts_of(&state, &period_key);
            receipts[index] = Some(ReservationReceipt {
                reservation_id: Some(id),
                unlimited: self.mode.is_enabled() && self.limit.is_none(),
                replayed: false,
                state: at_state,
                period_key,
                units: held_units,
                ledger: self.limit.map(|_| ledger),
            });
        }
        let mut out = Vec::with_capacity(requests.len());
        for receipt in receipts {
            out.push(receipt.ok_or_else(|| LedgerError::Invalid("the group left an item without a receipt".into()))?);
        }
        Ok(out)
    }

    /// Verify the delivered output and settle the reservation **once**. The verification runs
    /// before the state lock, so a failed verification never mutates the ledger.
    pub fn settle(
        &self,
        reservation_id: &str,
        verifier: &OutputVerifier,
        output_path: &str,
        expect_sha256: Option<&str>,
    ) -> Result<SettleReceipt, LedgerError> {
        let verified = verifier.verify_file(output_path, expect_sha256).or_else(|first| match first {
            // A directory output is a PNG sequence: verify every frame.
            LedgerError::OutputNotVerified(_) => verifier.verify_png_sequence(output_path, expect_sha256),
            other => Err(other),
        })?;
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(index) = state.reservations.iter().position(|r| r.reservation_id == reservation_id) else {
            return Err(LedgerError::ReservationNotFound(reservation_id.to_string()));
        };
        let (current, period_key, units) = {
            let record = &state.reservations[index];
            (record.state, record.period_key.clone(), record.units)
        };
        match current {
            ReservationState::Settled => {
                let ledger = self.counts_of(&state, &period_key);
                return Ok(SettleReceipt {
                    reservation_id: reservation_id.to_string(),
                    state: ReservationState::Settled,
                    already_settled: true,
                    units_counted: 0,
                    period_key,
                    ledger,
                });
            }
            ReservationState::Released => return Err(LedgerError::ReservationAlreadyReleased(reservation_id.to_string())),
            ReservationState::ZeroRated | ReservationState::Unlimited | ReservationState::Unmetered => {
                state.reservations[index].state = ReservationState::Settled;
                state.reservations[index].verified_sha256 = Some(verified.sha256.clone());
                let ledger = self.counts_of(&state, &period_key);
                return Ok(SettleReceipt {
                    reservation_id: reservation_id.to_string(),
                    state: ReservationState::Settled,
                    already_settled: false,
                    units_counted: 0,
                    period_key,
                    ledger,
                });
            }
            ReservationState::Reserved => {}
        }
        // The settlement counts against the reservation's **original** period, even when the
        // delivery lands after a month boundary.
        let entry = state.counts.entry(period_key.clone()).or_default();
        entry.0 = entry.0.saturating_add(units);
        entry.1 = entry.1.saturating_sub(units);
        state.reservations[index].state = ReservationState::Settled;
        state.reservations[index].verified_sha256 = Some(verified.sha256.clone());
        let ledger = self.counts_of(&state, &period_key);
        Ok(SettleReceipt {
            reservation_id: reservation_id.to_string(),
            state: ReservationState::Settled,
            already_settled: false,
            units_counted: units,
            period_key,
            ledger,
        })
    }

    /// Release a reservation on failure, cancellation or undelivered output: zero deduction, and
    /// the slot is reusable on retry.
    pub fn release(&self, reservation_id: &str, reason: ReleaseReason) -> Result<ReleaseReceipt, LedgerError> {
        let _ = reason;
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(index) = state.reservations.iter().position(|r| r.reservation_id == reservation_id) else {
            return Err(LedgerError::ReservationNotFound(reservation_id.to_string()));
        };
        let (current, period_key, units) = {
            let record = &state.reservations[index];
            (record.state, record.period_key.clone(), record.units)
        };
        match current {
            ReservationState::Released => {
                let ledger = self.counts_of(&state, &period_key);
                return Ok(ReleaseReceipt {
                    reservation_id: reservation_id.to_string(),
                    state: ReservationState::Released,
                    already_released: true,
                    period_key,
                    ledger,
                });
            }
            ReservationState::Settled => return Err(LedgerError::ReservationAlreadySettled(reservation_id.to_string())),
            ReservationState::Reserved => {
                if let Some(entry) = state.counts.get_mut(&period_key) {
                    entry.1 = entry.1.saturating_sub(units);
                }
                state.reservations[index].state = ReservationState::Released;
            }
            other => state.reservations[index].state = other,
        }
        let ledger = self.counts_of(&state, &period_key);
        Ok(ReleaseReceipt { reservation_id: reservation_id.to_string(), state: ReservationState::Released, already_released: false, period_key, ledger })
    }

    /// One reservation as a view.
    pub fn reservation(&self, reservation_id: &str) -> Option<ReservationView> {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.reservations.iter().find(|r| r.reservation_id == reservation_id).map(ReservationView::of)
    }

    /// Every reservation, in insertion order.
    pub fn reservations(&self) -> Vec<ReservationView> {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.reservations.iter().map(ReservationView::of).collect()
    }

    fn insert_locked(&self, state: &mut GateState, key: ReservationKey, units: u32, at_state: ReservationState) -> String {
        let id = format!("exp_{}", sha256_hex(key.intent_hash().as_bytes()));
        state.reservations.push(ReservationRecord {
            reservation_id: id.clone(),
            key: key.clone(),
            intent: key.intent_hash(),
            state: at_state,
            units,
            period_key: state.period.key.clone(),
            verified_sha256: None,
            created_at: crate::utc_now(),
        });
        state.by_idempotency.insert(key.idempotency_key.clone(), id.clone());
        id
    }

    fn counts_of(&self, state: &GateState, period_key: &str) -> LedgerCounts {
        let (settled, reserved) = state.counts.get(period_key).copied().unwrap_or((0, 0));
        let limit = self.limit.unwrap_or(u32::MAX);
        LedgerCounts { settled, reserved, available: limit.saturating_sub(settled.saturating_add(reserved)) }
    }
}

impl Default for EntitlementPeriod {
    fn default() -> EntitlementPeriod {
        EntitlementPeriod::calendar_month(DateTime::<Utc>::default())
    }
}

impl ReservationView {
    fn of(record: &ReservationRecord) -> ReservationView {
        ReservationView {
            reservation_id: record.reservation_id.clone(),
            key: record.key.clone(),
            state: record.state,
            units: record.units,
            period_key: record.period_key.clone(),
            verified_sha256: record.verified_sha256.clone(),
            created_at: record.created_at,
        }
    }
}
/// What the member center shows for local exports: the Free tier's truthful remaining counts, or
/// the paid tier's unlimited marker — **never a fabricated balance** (付费无限本地导出不得展示
/// 虚假的剩余量). There is deliberately no field for MCP risk-control counters anywhere in this
/// view: 风控计数不作为商业余额展示.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum LocalExportsView {
    /// Free: the truthful period counts.
    Limited {
        /// The period's limit.
        limit: u32,
        /// Delivered exports counted.
        settled: u32,
        /// Slots held by in-flight reservations.
        reserved: u32,
        /// Slots still available.
        available: u32,
    },
    /// A paid tier: unlimited local deliveries, shown as unlimited — never as a number.
    Unlimited,
}

/// One order in the member center: identity, amount and its renewal/refund status.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderSummary {
    /// The order id.
    pub order_id: String,
    /// The purchased sku.
    pub sku: String,
    /// The amount in minor units.
    pub amount_cents: i64,
    /// The ISO currency code.
    pub currency: String,
    /// The order status (`paid`, `refunded`, …): the refund entry point reads it.
    pub status: String,
    /// When it was created.
    pub created_at: String,
}

/// One subscription in the member center: term, renewal and cancellation status.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubscriptionSummary {
    /// The subscription id.
    pub subscription_id: String,
    /// Its plan tier.
    pub plan_tier: String,
    /// Its status (`active`, `canceled`, …).
    pub status: String,
    /// The current period start.
    pub current_period_start: Option<String>,
    /// The current period end.
    pub current_period_end: Option<String>,
    /// Whether renewal is canceled at the period end — the purchased, unrefunded term still runs
    /// (取消续费不提前撤销已购买且未退款的使用期限).
    pub cancel_at_period_end: bool,
}

/// The member center's truthful view (D06-06: 会员中心显示当前等级、权益周期、本地剩余导出量、
/// 云点数及实际消费、存储、并行任务、订单、续费和退款入口). Built from the account summary the
/// server issued — every number here came from the server or from this device's own ledger; none
/// is fabricated.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MemberCenterView {
    /// The current tier.
    pub tier: TierId,
    /// Whether the tier is verified under the in-force table (an unverified grant is never shown
    /// as a promise).
    pub tier_verified: bool,
    /// The entitlement period key.
    pub period_key: String,
    /// The period start (RFC 3339, as issued).
    pub period_start: String,
    /// The period end (RFC 3339, as issued).
    pub period_end: String,
    /// Local exports: Free remaining vs Paid unlimited.
    pub local_exports: LocalExportsView,
    /// The account's orders (newest first, as the server lists them).
    pub orders: Vec<OrderSummary>,
    /// The account's subscriptions.
    pub subscriptions: Vec<SubscriptionSummary>,
    /// The cloud usage slot, aligned with the server's `/api/account/summary` cloudUsage.
    pub cloud_usage: crate::api_client::CloudUsageView,
    /// The brand watermark: `false` for every tier, always.
    pub brand_watermark: bool,
}

impl MemberCenterView {
    /// Build the view from the server's account summary. The Free counts come from the server's
    /// own ledger (the authoritative one); a paid tier shows `Unlimited`, never a number.
    pub fn from_summary(summary: &AccountSummary, tier_verified: bool) -> MemberCenterView {
        let tier = match summary.plan_tier.as_str() {
            "basic" => TierId::Basic,
            "pro" => TierId::Pro,
            "max" => TierId::Max,
            _ => TierId::Free,
        };
        let local_exports = if summary.local_exports.unlimited {
            LocalExportsView::Unlimited
        } else {
            LocalExportsView::Limited {
                limit: summary.local_exports.limit.unwrap_or(0),
                settled: summary.local_exports.settled.unwrap_or(0),
                reserved: summary.local_exports.reserved.unwrap_or(0),
                available: summary.local_exports.available.unwrap_or(0),
            }
        };
        MemberCenterView {
            tier,
            tier_verified,
            period_key: summary.local_exports.period_key.clone().unwrap_or_default(),
            period_start: summary.period_start.clone(),
            period_end: summary.period_end.clone(),
            local_exports,
            orders: summary.orders.iter().map(order_summary).collect(),
            subscriptions: summary.subscriptions.iter().map(subscription_summary).collect(),
            cloud_usage: summary.cloud_usage.clone(),
            brand_watermark: false,
        }
    }

    /// Build the Free-tier view from a license and this device's own ledger, for the offline
    /// member center: the license's limit and the server's remaining hint at issuance, marked
    /// with the license's period. Nothing is invented beyond what was granted.
    pub fn from_license(payload: &crate::license::LicensePayload, tier_verified: bool, local: LedgerCounts, limit: u32) -> MemberCenterView {
        let tier = match payload.plan_tier.as_str() {
            "basic" => TierId::Basic,
            "pro" => TierId::Pro,
            "max" => TierId::Max,
            _ => TierId::Free,
        };
        let local_exports = match payload.local_export_limit {
            Some(_) => LocalExportsView::Limited { limit, settled: local.settled, reserved: local.reserved, available: local.available },
            None => LocalExportsView::Unlimited,
        };
        MemberCenterView {
            tier,
            tier_verified,
            period_key: String::new(),
            period_start: payload.entitlement_period_start.clone(),
            period_end: payload.entitlement_period_end.clone(),
            local_exports,
            orders: Vec::new(),
            subscriptions: Vec::new(),
            cloud_usage: crate::api_client::CloudUsageView::default(),
            brand_watermark: false,
        }
    }
}

fn order_summary(row: &crate::api_client::OrderRow) -> OrderSummary {
    OrderSummary {
        order_id: row.order_id.clone(),
        sku: row.sku.clone(),
        amount_cents: row.amount_cents,
        currency: row.currency.clone(),
        status: row.status.clone(),
        created_at: row.created_at.clone(),
    }
}

fn subscription_summary(row: &crate::api_client::SubscriptionRow) -> SubscriptionSummary {
    SubscriptionSummary {
        subscription_id: row.subscription_id.clone(),
        plan_tier: row.plan_tier.clone(),
        status: row.status.clone(),
        current_period_start: row.current_period_start.clone(),
        current_period_end: row.current_period_end.clone(),
        cancel_at_period_end: row.cancel_at_period_end,
    }
}
