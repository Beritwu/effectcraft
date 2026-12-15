//! The client-side commercial bridge (D06-02..D06-07, D07-01..D07-04, D08 client adapters; the
//! B0–B4 client half).
//!
//! A commercial release picks a [`RegionConfig`]: its issuing entity, product identifiers, account
//! namespace, data residency, agreements, vendors, merchant-account reference, currency and
//! settlement — everything a release differs by. All regions share one core, one project format
//! and one build process: nothing here changes engine behaviour, and no default app depends on
//! this crate (`effectcraft`, `effectcraft-cli`, `effectcraft-viewer` and `effectcraft-engine`
//! never do — B0).
//!
//! The modules:
//! - [`price`] / [`region`]: the versioned entitlement price table and the region-isolated
//!   release configuration (D06-01), with the engine-facing [`EntitlementGate`].
//! - [`license`]: offline Ed25519 license verification (D06-04, B1) — the real
//!   `${payloadB64}.${signatureB64}` tokens, region/entity/device binding, bounded grace,
//!   clock-rollback detection, revocation, bounded offline Free reservations with idempotent
//!   reconnect reconciliation, and the preservation rule (expired or downgraded, reading,
//!   editing, previewing, saving and opening existing exports stay allowed).
//! - [`ledger`]: the local export quota ledger and [`MemberCenterView`] (D06-05..D06-07, B2) —
//!   one rule for every commercial exit, atomic reserve before export, verified settle once,
//!   release on failure, zero-rated preview/master/cloud-download purposes.
//! - [`api_client`]: the commerce and cloud HTTP client (D06-02..06, D08; B1/B2/B4) against the
//!   issuing service's exact routes, with the disabled-mode, budget and region-isolation guards.
//! - [`relay_client`]: the outbound device relay client (D07, B3) with confined task dispatch,
//!   idempotent dedup, immediate revocation and strictly observational soft thresholds.
//!
//! The engine sees only two things from this crate's side of the boundary: a versioned
//! [`EntitlementCheck`] (which [`TierId`] a record grants, and what is known and unverified about
//! it) and [`CommerceMode`] — with commercial services disabled the app behaves exactly as the
//! upstream free app. Orders, payment-adapter logic, secrets and any payment-vendor SDK stay on
//! the server; this crate deliberately holds no order logic, no vendor SDK and no credentials
//! (AGENTS.md rule 20). [`MerchantAccountRef`] is a reference to a merchant account held outside
//! the app, never its credentials.
//!
//! The price table ([`PriceTable`]) is versioned; [`PriceTable::committed`] is the table the
//! requirements freeze: overseas monthly Free / Basic / Pro / Max at USD 0 / 8 / 25 / 100. Annual
//! pricing, CNY pricing and cloud resource values are explicitly **not committed** — they are
//! modelled as `None`, never as zero. An unverified entitlement must never be advertised or
//! charged for (business requirements §1, §8), which [`EntitlementCheck`] and
//! [`TierEntitlements`] spell out.
//!
//! Region isolation of orders and data is enforced by [`RegionLedger`] and [`EntitlementGate`]:
//! every record is bound to the [`RegionId`], account namespace and price-table version it was
//! issued under, and a record under one region is never reported under another.
//!
//! The versioned on-disk shape ([`ReleaseDocument`]) puts the numeric format version first; a
//! reader refuses a version it does not know instead of guessing.

#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};

pub mod api_client;
pub mod ledger;
pub mod license;
pub mod price;
pub mod region;
pub mod relay_client;

pub use api_client::{
    AccountSummary, ApiError, ApiRequest, ApiResponse, CloudEstimateRequest, CloudEstimateResponse, CloudHeartbeatRequest, CloudHeartbeatResponse,
    CloudJobSubmitRequest, CloudJobSubmitResponse, CloudSettleRequest, CloudUsageView, CommerceTransport, CreditSummary, DeviceView, DevicesResponse,
    ExportReleaseResponse, ExportReserveRequest, ExportReserveResponse, ExportSettleResponse, HealthResponse, HttpCommerceClient, HttpCommerceTransport,
    HttpMethod, IssueLicenseResponse, OrderRow, PublicKeyResponse, RevokeResponse, ServerLedgerCounts, ServerLocalExports, SessionResponse, SessionToken,
    StorageSignRequest, StorageSignResponse, SubscriptionRow,
};
pub use ledger::{
    DeliveryPurpose, EntitlementPeriod, EntryKind, ExportQuotaGate, LedgerCounts, LedgerError, LocalExportsView, MemberCenterView, OrderSummary,
    OutputVerifier, ReleaseReason, ReleaseReceipt, ReservationKey, ReservationReceipt, ReservationState, ReservationView, SettleReceipt, SubscriptionSummary,
    VerifiedOutput,
};
pub use license::{
    ClockRollback, LicenseAssessment, LicenseClock, LicenseError, LicenseExpectations, LicensePayload, LicensePublicKey, LicenseState, LicenseStore,
    OfflineReservation, OfflineReservationBook, OfflineReservationState, OfflineSettlementReport, PreservedAccess, ReconcileSummary, RevocationList,
    RevocationReason, verify_license_token,
};
pub use price::{
    CloudResources, Currency, EntitlementCheck, Known, LocalExportQuota, MonthlyFee, MonthlyPrice, PriceTable, PriceTableVersion, TierEntitlements, TierId,
    TierPrice,
};
pub use region::{
    AccountNamespace, Agreements, CommerceMode, DataResidency, EntitlementGate, EntityKind, IssuingEntity, MerchantAccountRef, ProductIdentity, RecordKind,
    RegionBinding, RegionConfig, RegionId, RegionLedger, RegionMismatch, RegionRecord, Settlement, Vendor,
};
pub use relay_client::{
    ConnectReceipt, HttpRelayTransport, RelayClient, RelayClientConfig, RelayError, RelayTask, RelayTaskDispatcher, RelayTaskReceipt, RelayTransport,
    SoftThresholdCounters, SoftThresholdStatus, SoftThresholds,
};

/// The numeric format version of [`ReleaseDocument`].
pub const DOCUMENT_FORMAT_VERSION: u32 = 1;

/// The current UTC time from the OS clock. The workspace's `chrono` runs without its `clock`
/// feature, so this is the pure `std` conversion the workspace build exposes; every timestamp,
/// entitlement period, grace window and clock check in this crate is still a `chrono` value
/// (AGENTS.md rule 12: no hand-rolled UTC calendar math).
pub(crate) fn utc_now() -> chrono::DateTime<chrono::Utc> {
    chrono::DateTime::<chrono::Utc>::from(std::time::SystemTime::now())
}

/// Errors this crate reports. Nothing here panics (AGENTS.md rule 13).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CommerceError {
    /// A document's numeric format version is not one this build reads.
    UnsupportedVersion(u32),
    /// A serialized form is not valid data for these types.
    Invalid(String),
    /// A record was issued under a different region, currency or account namespace than the
    /// config in force, so it must not be read, granted or settled here.
    RegionMismatch(RegionMismatch),
}

impl fmt::Display for CommerceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CommerceError::UnsupportedVersion(v) => write!(f, "unsupported commerce document version {v} (this build reads {DOCUMENT_FORMAT_VERSION})"),
            CommerceError::Invalid(what) => write!(f, "invalid commerce document: {what}"),
            CommerceError::RegionMismatch(mismatch) => write!(f, "region isolation violation: {mismatch}"),
        }
    }
}

impl std::error::Error for CommerceError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            CommerceError::RegionMismatch(mismatch) => Some(mismatch),
            _ => None,
        }
    }
}

impl From<RegionMismatch> for CommerceError {
    fn from(mismatch: RegionMismatch) -> CommerceError {
        CommerceError::RegionMismatch(mismatch)
    }
}

impl From<serde_json::Error> for CommerceError {
    fn from(e: serde_json::Error) -> CommerceError {
        CommerceError::Invalid(e.to_string())
    }
}

/// Result alias for this crate.
pub type Result<T> = std::result::Result<T, CommerceError>;

/// The app's view of what it may offer right now, built from a release config and the price table
/// in force. This is the engine-facing surface: with [`CommerceMode::Disabled`] every plan reads
/// as unverified and nothing commercial is advertised or charged; the free app runs unchanged.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommerceView {
    pub mode: CommerceMode,
    pub table: PriceTable,
}

/// The versioned, serde-serializable shape of a release's whole configuration: the format version
/// first, then the region configs and the price tables a build knows. Test fixtures and a future
/// server-side loader read this; no real credentials or merchant data are ever in it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseDocument {
    /// Numeric format version; a reader refuses a version it does not know.
    pub format: u32,
    /// Price tables by version number, each also stamped with its own version.
    pub tables: BTreeMap<u32, PriceTable>,
    /// Region configs by region id.
    pub regions: BTreeMap<RegionId, RegionConfig>,
}

impl ReleaseDocument {
    /// A document holding only the committed price table: the shape every build can start from.
    pub fn with_committed_table() -> ReleaseDocument {
        let table = PriceTable::committed();
        let mut tables = BTreeMap::new();
        tables.insert(table.version.as_u32(), table);
        ReleaseDocument { format: DOCUMENT_FORMAT_VERSION, tables, regions: BTreeMap::new() }
    }

    /// Add (or replace) `table`, keyed by its version.
    pub fn insert_table(&mut self, table: PriceTable) {
        self.tables.insert(table.version.as_u32(), table);
    }

    /// Add (or replace) `config`, keyed by its region.
    pub fn insert_region(&mut self, config: RegionConfig) {
        self.regions.insert(config.region, config);
    }

    /// The table at version `version`.
    pub fn table(&self, version: u32) -> Option<&PriceTable> {
        self.tables.get(&version)
    }

    /// The config of `region`.
    pub fn region(&self, region: RegionId) -> Option<&RegionConfig> {
        self.regions.get(&region)
    }

    /// The commerce view `region`'s config gives with `table` in force.
    pub fn view(&self, region: RegionId, table: &PriceTable) -> Result<CommerceView> {
        let config = self.region(region).ok_or(CommerceError::Invalid(format!("no release config for region {region:?}")))?;
        config.view(table)
    }

    /// Parse a serialized [`ReleaseDocument`], refusing a format version this build does not read.
    pub fn parse(json: &str) -> Result<ReleaseDocument> {
        let document: ReleaseDocument = serde_json::from_str(json)?;
        Ok(document.check_version()?.clone())
    }

    /// This document's serialized form.
    pub fn to_json(&self) -> Result<String> {
        Ok(serde_json::to_string_pretty(self)?)
    }

    /// `Err` when the format version is not [`DOCUMENT_FORMAT_VERSION`].
    pub fn check_version(&self) -> Result<&ReleaseDocument> {
        if self.format == DOCUMENT_FORMAT_VERSION { Ok(self) } else { Err(CommerceError::UnsupportedVersion(self.format)) }
    }
}

/// A currency amount as (major units, minor units): the only arithmetic in this crate.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct MajorMinor {
    pub units: u64,
    pub fraction: u32,
}

impl MajorMinor {
    /// An amount of `units` whole and `fraction` minor units.
    pub const fn new(units: u64, fraction: u32) -> MajorMinor {
        MajorMinor { units, fraction }
    }

    /// This amount in `currency`'s smallest unit; a `fraction` wider than the currency has
    /// saturates instead of wrapping.
    pub fn to_minor(&self, currency: Currency) -> u64 {
        let scale = 10u64.checked_pow(currency.minor_digits()).unwrap_or(u64::MAX);
        self.units.saturating_mul(scale).saturating_add(u64::from(self.fraction).min(scale.saturating_sub(1)))
    }

    /// Whether every part is zero.
    pub fn is_zero(&self) -> bool {
        self.units == 0 && self.fraction == 0
    }
}

impl fmt::Display for MajorMinor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.units)?;
        if self.fraction != 0 {
            let fraction = self.fraction;
            write!(f, ".{fraction:02}")?;
        }
        Ok(())
    }
}
