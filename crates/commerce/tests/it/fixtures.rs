//! Test fixtures for the commerce crate: placeholder release configs only.
//!
//! Every name and locator here is an opaque placeholder (`"Entity A"`, `"merchant/overseas/test"`):
//! no real merchant data, account or credential appears in any fixture (AGENTS.md rule 20). The
//! payment-vendor names come from the requirements documents themselves (business requirements
//! §4.1, D06-03), recorded as configuration data, not as an integration.

use effectcraft_commerce::price::PriceTableVersion;
use effectcraft_commerce::region::*;
use effectcraft_commerce::*;

/// The overseas release config: an individual operator, USD prices, a test-environment merchant
/// account of the chosen overseas service. Placeholder names only.
pub fn overseas(mode: CommerceMode) -> RegionConfig {
    RegionConfig {
        region: RegionId::Overseas,
        mode,
        entity: IssuingEntity { kind: EntityKind::Individual, legal_name: "Entity A (placeholder)".into(), jurisdiction: "US".into() },
        identity: ProductIdentity { product_name: "EffectCraft".into(), app_id: "ai.storyteller.effectcraft.overseas".into(), channel: Channel::Stable },
        accounts: AccountNamespace { prefix: "ovs".into() },
        data: DataResidency { allowed_regions: vec!["US".into()], review_required: false },
        agreements: Agreements {
            terms: Some(AgreementRef { id: "terms-overseas".into(), version: "v1".into() }),
            privacy: Some(AgreementRef { id: "privacy-overseas".into(), version: "v1".into() }),
            content_labelling_required: false,
        },
        vendors: vec![Vendor { service: "Creem".into(), role: VendorRole::Payment, verified: false }],
        merchant: Some(MerchantAccountRef { locator: "merchant/overseas/test".into(), test_environment: true }),
        currencies: vec![Currency::Usd],
        settlement: Settlement { currency: Currency::Usd, cadence: SettlementCadence::Monthly, destination_ref: "settlement/overseas/test".into() },
        table_version: PriceTableVersion(1),
    }
}

/// The domestic release config: the existing company, CNY, its own namespace and data gate.
/// Placeholder names only; the domestic launch is not part of the first release.
pub fn domestic(mode: CommerceMode) -> RegionConfig {
    RegionConfig {
        region: RegionId::Domestic,
        mode,
        entity: IssuingEntity { kind: EntityKind::Company, legal_name: "Entity B (placeholder)".into(), jurisdiction: "CN".into() },
        identity: ProductIdentity { product_name: "EffectCraft".into(), app_id: "ai.storyteller.effectcraft.domestic".into(), channel: Channel::Stable },
        accounts: AccountNamespace { prefix: "dom".into() },
        data: DataResidency { allowed_regions: vec!["CN".into()], review_required: true },
        agreements: Agreements {
            terms: Some(AgreementRef { id: "terms-domestic".into(), version: "v1".into() }),
            privacy: Some(AgreementRef { id: "privacy-domestic".into(), version: "v1".into() }),
            content_labelling_required: true,
        },
        vendors: vec![
            Vendor { service: "WeChat Pay".into(), role: VendorRole::Payment, verified: false },
            Vendor { service: "Alipay".into(), role: VendorRole::Payment, verified: false },
        ],
        merchant: Some(MerchantAccountRef { locator: "merchant/domestic/test".into(), test_environment: true }),
        currencies: vec![Currency::Cny],
        settlement: Settlement { currency: Currency::Cny, cadence: SettlementCadence::Monthly, destination_ref: "settlement/domestic/test".into() },
        table_version: PriceTableVersion(1),
    }
}
