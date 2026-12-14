//! The versioned price table (D06-01): the committed overseas monthly fees, and everything the
//! requirements leave unfrozen — annual pricing, CNY pricing, cloud resource values — modelled as
//! absent, never as zero.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::MajorMinor;

/// A currency of the price table. Only ISO 4217 codes with a fixed minor-unit count are listed;
/// an unknown code must be added here (versioned) before any price names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Currency {
    /// United States dollar.
    Usd,
    /// Renminbi yuan. Committed structure only: the CNY prices are not frozen (see
    /// [`TierPrice::monthly`]).
    Cny,
}

impl Currency {
    /// The ISO 4217 code.
    pub fn code(self) -> &'static str {
        match self {
            Currency::Usd => "USD",
            Currency::Cny => "CNY",
        }
    }

    /// The currency's minor-unit exponent (ISO 4217: both USD and CNY use 2).
    pub fn minor_digits(self) -> u32 {
        2
    }
}

impl fmt::Display for Currency {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

/// A plan identifier. The plan names are the product's own (Free/Basic/Pro/Max) and are also the
/// serialized identity, so a display rename is a deliberate, versioned config change.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum TierId {
    /// Free: the upstream-capable tier. Its USD 0 monthly fee is committed.
    Free,
    /// Basic: unlimited local final exports. Its USD 8 monthly fee is committed.
    Basic,
    /// Pro: cloud production convenience. Its USD 25 monthly fee is committed.
    Pro,
    /// Max: scale, concurrency, more compute. Its USD 100 monthly fee is committed.
    Max,
}

impl TierId {
    /// Every plan, in ascending order.
    pub const ALL: [TierId; 4] = [TierId::Free, TierId::Basic, TierId::Pro, TierId::Max];

    /// The plan's product name (the key its translation enters under).
    pub fn name(self) -> &'static str {
        match self {
            TierId::Free => "Free",
            TierId::Basic => "Basic",
            TierId::Pro => "Pro",
            TierId::Max => "Max",
        }
    }
}

impl fmt::Display for TierId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// A monthly price in one currency. `None` means not committed — an absent price, which must
/// never be shown as zero and never charged (business requirements §2: 未冻结项不得先承诺).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MonthlyPrice {
    pub currency: Currency,
    pub amount: Option<MajorMinor>,
}

impl MonthlyPrice {
    /// A committed monthly price of `amount` in `currency`.
    pub const fn committed(currency: Currency, units: u64, fraction: u32) -> MonthlyPrice {
        MonthlyPrice { currency, amount: Some(MajorMinor::new(units, fraction)) }
    }

    /// An uncommitted monthly price in `currency`: not frozen, not advertised, not charged.
    pub const fn uncommitted(currency: Currency) -> MonthlyPrice {
        MonthlyPrice { currency, amount: None }
    }

    /// Whether a price is committed (a decided amount, not an absent one).
    pub fn is_committed(&self) -> bool {
        self.amount.is_some()
    }
}

/// One plan's prices in one table. Annual pricing is not committed anywhere yet: it stays `None`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TierPrice {
    pub tier: TierId,
    pub monthly: MonthlyPrice,
    /// Not committed: no annual scheme is frozen. Always `None` today; the field exists so a
    /// future version can carry it without a format break.
    pub annual: Option<MonthlyPrice>,
}

/// The local final-export quota of the Free tier, per entitlement month. Paid tiers are unlimited.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum LocalExportQuota {
    /// `count` successfully delivered final exports per entitlement month (Free: 10).
    Limited { count: u32 },
    /// Unlimited successfully delivered final exports (every paid tier).
    Unlimited,
}

/// What a plan's entitlements are worth, and what of it is verified.
///
/// A [`Known::Candidate`] value is one the requirements do not freeze (the cloud point, storage
/// and concurrency numbers of business requirements §2 are cost-model candidates): it may be
/// researched, but never advertised or charged for (AGENTS.md, business requirements §1 and §8).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Known<T> {
    /// Decided, versioned and approved for the release this table describes.
    Committed(T),
    /// A candidate value, kept apart from committed ones so no code path can present it as a
    /// promise. `()` carries the candidate's description; the value itself is not modelled until
    /// it is committed.
    Candidate(()),
    /// Not part of this plan at all (for example, no gifted cloud compute on Free).
    None,
}

impl<T> Known<T> {
    /// Whether this entitlement is committed — the only state that may be advertised or charged.
    pub fn is_committed(&self) -> bool {
        matches!(self, Known::Committed(_))
    }
}

/// The entitlements of one plan at one table version.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TierEntitlements {
    pub tier: TierId,
    /// Editing, compositing, animation, effects, preview, partial repair and saving the project
    /// are complete on every tier and are not gated here at all (business requirements §2).
    pub local_export_quota: LocalExportQuota,
    /// Standard cloud compute points per entitlement month: Free and Basic are buy-on-demand or
    /// limited trial, Pro and Max carry candidate values — not committed.
    pub cloud_points: Known<u64>,
    /// Included cloud storage: candidate values only, not committed.
    pub cloud_storage: Known<u64>,
    /// Parallel cloud tasks: candidate values only, not committed.
    pub cloud_parallel_tasks: Known<u32>,
}

/// Cloud resource values attached to a table. Nothing about cloud resource SKUs, per-minute point
/// rates or multipliers is frozen, so the whole set is uncommitted for now.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloudResources {
    /// Not committed (business requirements §5.1: 发布前确定并版本化).
    pub committed: bool,
}

impl CloudResources {
    /// The cloud resource set of today: nothing committed.
    pub const fn uncommitted() -> CloudResources {
        CloudResources { committed: false }
    }
}

/// The numeric version of a price table. A table's version is stamped into every entitlement that
/// a plan's price was issued under, so a price move never rebinds an old grant (business
/// requirements §4.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct PriceTableVersion(pub u32);

impl PriceTableVersion {
    /// The version number.
    pub fn as_u32(self) -> u32 {
        self.0
    }
}

/// A versioned price table for one release. Tables are immutable once published: a change is a
/// new version, never an edit of the old one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PriceTable {
    pub version: PriceTableVersion,
    /// The plans this table prices, ascending.
    pub plans: Vec<TierPrice>,
    /// The plans' entitlements, one per plan.
    pub entitlements: Vec<TierEntitlements>,
    /// Cloud resource values: uncommitted today.
    pub cloud: CloudResources,
}

impl PriceTable {
    /// The table the requirements freeze (business requirements §2): overseas monthly
    /// Free / Basic / Pro / Max at USD 0 / 8 / 25 / 100, annual pricing absent, CNY prices
    /// absent, cloud resource values absent, and the Free tier's 10 local exports per entitlement
    /// month. Every future published table starts from these commitments.
    pub fn committed() -> PriceTable {
        PriceTable::table(PriceTableVersion(1), Currency::Usd, [0, 8, 25, 100])
    }

    /// A table of `version` pricing the four tiers in `currency` at `monthly` units each. The
    /// committed overseas table is `committed()`. The domestic CNY prices are **not frozen yet**
    /// (business requirements §7), so until they are, this constructor is for future frozen
    /// tables and test fixtures only: it must never present unverified candidate prices as a
    /// production table.
    pub fn table(version: PriceTableVersion, currency: Currency, monthly: [u64; 4]) -> PriceTable {
        let plan = |tier, units| TierPrice { tier, monthly: MonthlyPrice::committed(currency, units, 0), annual: None };
        let entitlement = |tier, exports| TierEntitlements {
            tier,
            local_export_quota: exports,
            // Cloud point, storage and concurrency values are cost-model candidates
            // (business requirements §2): never committed, never advertised, never charged.
            cloud_points: Known::Candidate(()),
            cloud_storage: Known::Candidate(()),
            cloud_parallel_tasks: Known::Candidate(()),
        };
        PriceTable {
            version,
            plans: vec![plan(TierId::Free, monthly[0]), plan(TierId::Basic, monthly[1]), plan(TierId::Pro, monthly[2]), plan(TierId::Max, monthly[3])],
            entitlements: vec![
                entitlement(TierId::Free, LocalExportQuota::Limited { count: 10 }),
                entitlement(TierId::Basic, LocalExportQuota::Unlimited),
                entitlement(TierId::Pro, LocalExportQuota::Unlimited),
                entitlement(TierId::Max, LocalExportQuota::Unlimited),
            ],
            cloud: CloudResources::uncommitted(),
        }
    }

    /// Whether every price in the table is committed (a disabled release may only run such a
    /// table, and only to serve Free).
    pub fn is_committed(&self) -> bool {
        self.plans.iter().all(|p| p.monthly.is_committed()) && self.plans.iter().all(|p| p.annual.as_ref().is_none_or(MonthlyPrice::is_committed))
    }

    /// The monthly price of `tier` in this table.
    pub fn price(&self, tier: TierId) -> Option<&TierPrice> {
        self.plans.iter().find(|p| p.tier == tier)
    }

    /// The monthly fee of `tier`: `Err` when the plan has no committed monthly price, so a
    /// missing or unfrozen price can never read as zero.
    pub fn monthly_fee(&self, tier: TierId) -> crate::Result<MonthlyFee> {
        let price = self.price(tier).ok_or_else(|| crate::CommerceError::Invalid(format!("the price table has no plan {tier}")))?;
        let amount = price
            .monthly
            .amount
            .ok_or_else(|| crate::CommerceError::Invalid(format!("the monthly price of {tier} in table {} is not committed", self.version.0)))?;
        Ok(MonthlyFee { currency: price.monthly.currency, amount })
    }

    /// The entitlements of `tier` in this table.
    pub fn entitlements(&self, tier: TierId) -> Option<&TierEntitlements> {
        self.entitlements.iter().find(|e| e.tier == tier)
    }

    /// What the engine may check a record against at table version `version`: the plan's price
    /// and entitlements are only *known* when this table is the one in force and is committed.
    /// A table version that is not in this table, or an uncommitted table, yields an
    /// unverified check — an entitlement that is not verified must not be granted, advertised
    /// or charged.
    pub fn check(&self, version: u32, tier: TierId) -> EntitlementCheck {
        let unverified = EntitlementCheck { table: self.version, tier, price: Known::None, entitlements: Known::None, verified: false };
        if !self.is_committed() || self.version.as_u32() != version {
            return unverified;
        }
        // The tier's own entitlements must exist in this table too: a table that prices a tier
        // but does not carry its entitlements verifies nothing about it.
        let Some(ent) = self.entitlements(tier) else { return unverified };
        EntitlementCheck { table: self.version, tier, price: Known::Committed(()), entitlements: Known::Committed(ent.local_export_quota), verified: true }
    }
}

/// The committed monthly fee of one plan.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MonthlyFee {
    pub currency: Currency,
    pub amount: MajorMinor,
}

/// The engine-facing entitlement check: versioned, and carrying whether what it names is verified.
///
/// `verified == false` means the record's price-table version is not the one in force, or the
/// table is not committed: nothing may be granted, advertised or charged for it. The engine never
/// sees orders, payment events or vendor data — only this check and the final export interface.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntitlementCheck {
    /// The table version the record was issued under.
    pub table: PriceTableVersion,
    /// The plan the record names.
    pub tier: TierId,
    /// Whether the record's plan has a committed price under the table in force.
    pub price: Known<()>,
    /// The record's entitlements under the table in force: the committed local-export quota when
    /// verified, nothing otherwise. Cloud values stay candidates inside the table and are never
    /// presented as granted here.
    pub entitlements: Known<LocalExportQuota>,
    /// Whether the whole check is verified. Only a verified check may gate anything.
    pub verified: bool,
}
