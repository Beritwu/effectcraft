//! Region-isolated release configuration (D06-01, B0): per-region issuing entity, identifiers,
//! account namespace, data, agreements, vendors, merchant-account reference, currency and
//! settlement — all sharing one core, project format and build process.
//!
//! This is configuration only. No credential, secret or real merchant data appears here or in
//! any fixture (AGENTS.md rule 20): [`MerchantAccountRef`] names an account that lives in the
//! server-side secret store; the value it carries is a non-secret locator.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::price::{Currency, PriceTableVersion};

/// A region's identifier. Regions are named by the app itself, never by another company's
/// trademarked product or feature names (AGENTS.md rule 22).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum RegionId {
    /// The overseas release: the individual operator collecting through the chosen overseas
    /// payment service, priced in USD (business requirements §7).
    Overseas,
    /// The domestic release, operated by the existing company. Optional and independent: it has
    /// its own payments, currency, account/tenant namespace, data, settlement, model vendor
    /// configuration and agreements. Not part of the first launch.
    Domestic,
}

impl RegionId {
    /// Every region this crate names.
    pub const ALL: [RegionId; 2] = [RegionId::Overseas, RegionId::Domestic];

    /// The region's stable machine name, as it appears in configs and records.
    pub fn slug(self) -> &'static str {
        match self {
            RegionId::Overseas => "overseas",
            RegionId::Domestic => "domestic",
        }
    }
}

impl fmt::Display for RegionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.slug())
    }
}

/// Whether commercial services run in this build. With [`CommerceMode::Disabled`] the app is the
/// upstream free app: no plan is advertised or charged, and no commercial code path runs (B0:
/// 商业服务关闭时上游基础运行与 SDK 测试不受影响).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum CommerceMode {
    /// Commercial services are on for this release's region.
    Enabled,
    /// Commercial services are off: the upstream free experience only.
    #[default]
    Disabled,
}

impl CommerceMode {
    /// Whether commercial services are on.
    pub fn is_enabled(self) -> bool {
        matches!(self, CommerceMode::Enabled)
    }
}

/// Who issues the release's entitlements and sells its plans.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IssuingEntity {
    /// The entity's legal form. The name itself is release data kept outside this repo's
    /// fixtures (a fixture names it only as an opaque placeholder, e.g. `"Entity A"`).
    pub kind: EntityKind,
    /// The entity's registered commercial name. Test fixtures use placeholders only.
    pub legal_name: String,
    /// The jurisdiction the entity is registered in (an ISO 3166-1 alpha-2 code).
    pub jurisdiction: String,
}

/// The legal form of an issuing entity.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum EntityKind {
    /// A sole trader / individual operator.
    Individual,
    /// A limited company.
    Company,
}

/// The product identifiers of one release: everything a store, listing or support channel needs
/// to tell this release's builds apart, all names the app's own.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProductIdentity {
    /// The product's name, shared by every region (one brand, one core).
    pub product_name: String,
    /// This release's application identifier (its store package/bundle id), unique per region.
    pub app_id: String,
    /// The release channel this identity serves.
    pub channel: Channel,
}

/// A release channel.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Channel {
    /// The stable public release.
    Stable,
    /// The nightly build channel.
    Nightly,
}

/// The account namespace of one region: accounts, devices and tenants of different regions never
/// share an identifier space, so records cannot cross regions even by id (business requirements
/// §7: 账号/租户命名空间独立).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountNamespace {
    /// The namespace's prefix, stamped into every account and record id of the region.
    pub prefix: String,
}

/// Where a region's user data lives and who may process it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DataResidency {
    /// The region(s) user data may be stored and processed in (ISO 3166-1 alpha-2 codes);
    /// cross-region transfer needs the agreements to allow it.
    pub allowed_regions: Vec<String>,
    /// Whether a compliance review gate applies before the region's data services go live.
    /// The domestic release has one; the overseas launch does not wait on it (business
    /// requirements §7).
    pub review_required: bool,
}

/// The agreements a region's release stands on. Which texts exist, in which language and where
/// they are published is release data; this structure records that they are named and versioned,
/// not their content.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Agreements {
    /// The terms of service this region's release offers (a name and version; empty when the
    /// release must not offer one yet).
    pub terms: Option<AgreementRef>,
    /// The privacy policy this region's release offers.
    pub privacy: Option<AgreementRef>,
    /// Whether generated/AI content labelling obligations apply in this region, separate from
    /// any brand watermark (business requirements §4.2, §7: 法定标识与品牌水印分开).
    pub content_labelling_required: bool,
}

/// A named, versioned agreement text.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgreementRef {
    /// The agreement's document id in the region's publishing store.
    pub id: String,
    /// The agreement's version, so a grant can say which terms it accepted.
    pub version: String,
}

/// A third-party service a region's release depends on (payment, cloud, mail…). Its licence and
/// admission are checked before release (business requirements §7); this lists them per region.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Vendor {
    /// The vendor's own product name.
    pub service: String,
    /// What the region uses it for.
    pub role: VendorRole,
    /// Whether the vendor's admission, tax, refund and withdrawal requirements are verified for
    /// this region. An unverified vendor must not take production traffic.
    pub verified: bool,
}

/// What a region uses a vendor for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum VendorRole {
    /// Collects subscription payments (overseas: the chosen merchant of record; domestic: the
    /// domestic payment services, added only before the domestic launch).
    Payment,
    /// Runs cloud compute or storage.
    Cloud,
    /// Any other service role.
    Other,
}

/// A reference to a merchant account that lives outside the app: its server-side locator only.
/// The account's keys and credentials are never in the app, its configs or any fixture
/// (business requirements §4.1: 密钥留在服务器).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MerchantAccountRef {
    /// The merchant account's opaque locator in the server-side store (for example a
    /// `"merchant/overseas/test"` path). Never a credential.
    pub locator: String,
    /// Whether this is a test environment account. Production credentials are isolated from test
    /// environments (B6), and a test account must never be presented as production.
    pub test_environment: bool,
}

/// How a region's revenue is settled: currency, cadence and the account it lands in (again a
/// reference, never an account number or credential).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Settlement {
    /// The currency the region settles in; independent per region, never mechanically converted
    /// from another's price (business requirements §7).
    pub currency: Currency,
    /// The settlement cadence the region agreed with its payment vendor.
    pub cadence: SettlementCadence,
    /// Where settled funds land, as a server-side reference.
    pub destination_ref: String,
}

/// A settlement cadence.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SettlementCadence {
    /// Settled daily.
    Daily,
    /// Settled weekly.
    Weekly,
    /// Settled monthly.
    Monthly,
}

/// One region's complete release configuration: everything that differs between regions. The
/// core, project format and build process are shared and are not named here.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegionConfig {
    /// The region this config is for.
    pub region: RegionId,
    /// Whether commercial services run in this config.
    pub mode: CommerceMode,
    /// Who issues and sells.
    pub entity: IssuingEntity,
    /// This region's product identifiers.
    pub identity: ProductIdentity,
    /// This region's account namespace.
    pub accounts: AccountNamespace,
    /// Where this region's data lives.
    pub data: DataResidency,
    /// The agreements this region's release stands on.
    pub agreements: Agreements,
    /// The third-party vendors this region uses.
    pub vendors: Vec<Vendor>,
    /// This region's merchant account reference (server-side locator only).
    pub merchant: Option<MerchantAccountRef>,
    /// The currencies this region may price and settle in. The committed table prices Overseas in
    /// USD; a CNY price is not committed anywhere yet.
    pub currencies: Vec<Currency>,
    /// How this region settles.
    pub settlement: Settlement,
    /// The price-table version in force for this region's release.
    pub table_version: PriceTableVersion,
}

impl RegionConfig {
    /// The commerce view this config gives with `table` in force: in both modes the table must be
    /// the one this region is configured for and must be committed. With commercial services
    /// disabled the release is the upstream free app running the committed baseline table and
    /// advertises or charges no paid tier (B0), so the region's currencies do not gate the table;
    /// an enabled release additionally needs every committed price in the table to be one the
    /// region prices and settles in.
    pub fn view(&self, table: &crate::PriceTable) -> crate::Result<crate::CommerceView> {
        if self.table_version != table.version {
            return Err(crate::CommerceError::Invalid(format!(
                "region {} is configured for price table {}, but table {} is in force",
                self.region,
                self.table_version.as_u32(),
                table.version.as_u32()
            )));
        }
        if !self.mode.is_enabled() && !table.is_committed() {
            return Err(crate::CommerceError::Invalid(format!(
                "commercial services are disabled for {}, so only the committed price table may run (table {} is not)",
                self.region,
                table.version.as_u32()
            )));
        }
        if self.mode.is_enabled() && !table.is_committed() {
            return Err(crate::CommerceError::Invalid(format!(
                "an enabled release may only advertise committed prices; table {} is not",
                table.version.as_u32()
            )));
        }
        // Currency isolation is the enabled release's rule: a disabled release is the upstream
        // free app running the committed baseline table (B0: 商业服务关闭时上游基础运行与 SDK
        // 测试不受影响), which charges nothing, so its region's settlement currency must not
        // block it — but an enabled release may only run a table priced in its own currencies.
        if self.mode.is_enabled() {
            for plan in &table.plans {
                if plan.monthly.is_committed() && !self.currencies.contains(&plan.monthly.currency) {
                    return Err(crate::CommerceError::Invalid(format!(
                        "region {} does not price or settle in {}, which table {} charges",
                        self.region,
                        plan.monthly.currency,
                        table.version.as_u32()
                    )));
                }
            }
        }
        Ok(crate::CommerceView { mode: self.mode, table: table.clone() })
    }
}

/// What kind of record a [`RegionRecord`] is. Orders, subscriptions and entitlements are
/// modelled apart (business requirements §4.1) and stay apart here.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RecordKind {
    /// A purchase order (identity only; order logic is server-side, D06-03).
    Order,
    /// A subscription term.
    Subscription,
    /// A granted entitlement record.
    Entitlement,
}

/// The region, account namespace and price-table version a record was issued under.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegionBinding {
    pub region: RegionId,
    pub namespace: AccountNamespace,
    pub table: PriceTableVersion,
}

impl RegionBinding {
    /// `Err` when `record`'s binding is not `this`, naming what differs: a record of one region,
    /// namespace or table must never be read, granted or settled under another.
    pub fn require(&self, record: &RegionBinding) -> crate::Result<()> {
        if record.region != self.region {
            return Err(RegionMismatch::Region { expected: self.region, found: record.region }.into());
        }
        if record.namespace != self.namespace {
            return Err(RegionMismatch::Namespace.into());
        }
        if record.table != self.table {
            return Err(RegionMismatch::TableVersion { expected: self.table, found: record.table }.into());
        }
        Ok(())
    }
}

/// Why a record did not stay inside its region.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RegionMismatch {
    /// The record was issued under another region.
    Region { expected: RegionId, found: RegionId },
    /// The record's account namespace is not this region's.
    Namespace,
    /// The record was issued under another price-table version.
    TableVersion { expected: PriceTableVersion, found: PriceTableVersion },
}

impl fmt::Display for RegionMismatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RegionMismatch::Region { expected, found } => write!(f, "the record was issued under region {found}, not {expected}"),
            RegionMismatch::Namespace => write!(f, "the record's account namespace is not this region's"),
            RegionMismatch::TableVersion { expected, found } => {
                write!(f, "the record was issued under price table {}, not {}", found.as_u32(), expected.as_u32())
            }
        }
    }
}

impl std::error::Error for RegionMismatch {}

/// A record bound to the region, namespace and price table it was issued under. The subject is
/// opaque: this crate holds no order fields and no order logic.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegionRecord {
    pub binding: RegionBinding,
    pub kind: RecordKind,
    /// The issuing service's opaque id for the record (an order id, a grant id…).
    pub subject: String,
    /// The plan the record grants or was bought under. An order or subscription names the tier
    /// it purchased; the entitlement gate reads it from entitlement records.
    pub tier: Option<crate::price::TierId>,
}

impl RegionRecord {
    /// A record of `kind` and opaque `subject` issued under `binding`, granting or bought under
    /// `tier`.
    pub fn new(binding: &RegionBinding, kind: RecordKind, subject: impl Into<String>, tier: crate::price::TierId) -> RegionRecord {
        RegionRecord { binding: binding.clone(), kind, subject: subject.into(), tier: Some(tier) }
    }

    /// The plan this record names; `None` for a record that was issued without one, which the
    /// gate refuses to check.
    pub fn tier(&self) -> crate::price::TierId {
        self.tier.unwrap_or(crate::price::TierId::Free)
    }

    /// Whether this record names a plan.
    pub fn has_tier(&self) -> bool {
        self.tier.is_some()
    }

    /// `Err(RegionMismatch)` when the record is not under `binding`.
    pub fn checked_under(&self, binding: &RegionBinding) -> crate::Result<&RegionRecord> {
        binding.require(&self.binding)?;
        Ok(self)
    }
}

/// The engine-facing entitlement check for records of one region and price-table version: the
/// versioned boundary between the server-side order/entitlement store (D06-02, D06-03) and the
/// engine, which sees only this check and the final export interface — never orders, payment
/// events or vendor data.
#[derive(Clone, Debug)]
pub struct EntitlementGate {
    binding: RegionBinding,
    mode: CommerceMode,
    table: crate::PriceTable,
}

impl EntitlementGate {
    /// A gate for `region`'s config with `table` in force.
    pub fn new(region: &RegionConfig, table: crate::PriceTable) -> EntitlementGate {
        EntitlementGate { binding: RegionBinding { region: region.region, namespace: region.accounts.clone(), table: table.version }, mode: region.mode, table }
    }

    /// The binding records for this region carry.
    pub fn binding(&self) -> &RegionBinding {
        &self.binding
    }

    /// `Ok(check)` when `record` is an entitlement of this region, namespace and table;
    /// otherwise the isolation mismatch that stopped it, and never a check. With commercial
    /// services disabled the check comes back unverified: a disabled release grants nothing.
    pub fn check(&self, record: &RegionRecord) -> crate::Result<crate::EntitlementCheck> {
        record.checked_under(&self.binding)?;
        if record.kind != RecordKind::Entitlement {
            return Err(crate::CommerceError::Invalid(format!(
                "a {} record is not an entitlement; the gate checks entitlements only",
                match record.kind {
                    RecordKind::Order => "order",
                    RecordKind::Subscription => "subscription",
                    RecordKind::Entitlement => "entitlement",
                }
            )));
        }
        let tier = record.tier.ok_or_else(|| crate::CommerceError::Invalid("an entitlement record must name the plan it grants".into()))?;
        let mut check = self.table.check(record.binding.table.as_u32(), tier);
        if !self.mode.is_enabled() {
            check = crate::EntitlementCheck {
                table: check.table,
                tier,
                price: crate::price::Known::None,
                entitlements: crate::price::Known::None,
                verified: false,
            };
        }
        Ok(check)
    }
}

/// The client-side guard that orders and data do not mix across regions when a release switches
/// its config (D06-01: 切换配置验证订单与数据不串区).
///
/// The ledger holds only region-bound records — no order fields, no payment logic — enough to
/// prove the isolation rule: a record added under one region can never be read under another,
/// and switching the config leaves the old records unreachable, not merged. The real order store
/// is server-side (D06-03).
#[derive(Clone, Debug)]
pub struct RegionLedger {
    config: RegionConfig,
    records: Vec<RegionRecord>,
}

impl RegionLedger {
    /// A ledger bound to `config`.
    pub fn for_region(config: RegionConfig) -> RegionLedger {
        RegionLedger { config, records: Vec::new() }
    }

    /// The config this ledger is bound to.
    pub fn config(&self) -> &RegionConfig {
        &self.config
    }

    /// The binding records of this ledger's region, namespace and price table carry.
    pub fn binding(&self) -> RegionBinding {
        RegionBinding { region: self.config.region, namespace: self.config.accounts.clone(), table: self.config.table_version }
    }

    /// Append `record`; `Err(RegionMismatch)` — and nothing stored — when the record was issued
    /// under another region, namespace or price table.
    pub fn add(&mut self, record: &RegionRecord) -> crate::Result<()> {
        record.checked_under(&self.binding())?;
        self.records.push(record.clone());
        Ok(())
    }

    /// The records of `kind` this ledger holds.
    pub fn records_of(&self, kind: RecordKind) -> impl Iterator<Item = &RegionRecord> {
        self.records.iter().filter(move |r| r.kind == kind)
    }

    /// Every record this ledger holds.
    pub fn records(&self) -> &[RegionRecord] {
        &self.records
    }
}
