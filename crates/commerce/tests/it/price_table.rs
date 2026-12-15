//! The committed price table (D06-01: 海外 Free / Basic / Pro / Max 月费依次为 USD 0 / 8 / 25 / 100;
//! 年付、人民币价格、云资源候选值暂不承诺).
//!
//! The monthly figures are frozen requirements, so the committed table is checked against them;
//! everything the requirements leave unfrozen is checked to be *absent* — an uncommitted value
//! must never read as zero and never verify as an entitlement.

use effectcraft_commerce::price::*;
use effectcraft_commerce::*;

use crate::fixtures;

/// The committed overseas monthly fees are exactly the frozen USD 0 / 8 / 25 / 100, one plan per
/// tier, and the Free tier's local export quota is the frozen 10 per entitlement month.
#[test]
fn the_committed_table_carries_the_frozen_monthly_fees() {
    let table = PriceTable::committed();
    assert_eq!(table.plans.len(), TierId::ALL.len(), "one plan per tier");
    let fee_of = |tier| table.monthly_fee(tier).expect("every committed fee resolves");
    for (tier, usd) in TierId::ALL.iter().zip([0u64, 8, 25, 100]) {
        let fee = fee_of(*tier);
        assert_eq!(fee.currency, Currency::Usd, "{tier} prices in USD");
        assert_eq!(fee.amount, MajorMinor::new(usd, 0), "{tier}'s monthly fee");
        // The ordering relation between the tiers, not only the chosen numbers.
        if *tier != TierId::Free {
            let free = fee_of(TierId::Free);
            assert!(fee.amount > free.amount, "{tier} costs more than Free");
        }
    }
    let free = table.entitlements(TierId::Free).expect("Free has entitlements");
    assert_eq!(free.local_export_quota, LocalExportQuota::Limited { count: 10 }, "Free's export quota");
    for tier in [TierId::Basic, TierId::Pro, TierId::Max] {
        let paid = table.entitlements(tier).expect("a paid tier has entitlements");
        assert_eq!(paid.local_export_quota, LocalExportQuota::Unlimited, "{tier} exports are unlimited");
    }
    assert!(table.is_committed(), "the committed table is committed");
}

/// Annual pricing and CNY pricing are not committed: absent, not zero — no price field in the
/// committed table names an uncommitted currency or an annual scheme.
#[test]
fn uncommitted_prices_are_absent_not_zero() {
    let table = PriceTable::committed();
    for plan in &table.plans {
        assert!(plan.annual.is_none(), "{} has no annual scheme yet", plan.tier);
        assert_eq!(plan.monthly.currency, Currency::Usd, "{} is priced in USD only", plan.tier);
        assert!(plan.monthly.amount.is_some(), "{}'s USD price is committed", plan.tier);
    }
    // An uncommitted price reads as absent and is not a zero fee.
    let cny = MonthlyPrice::uncommitted(Currency::Cny);
    assert!(!cny.is_committed());
    assert_eq!(cny.amount, None, "an uncommitted price carries no amount at all");
    // A table with an uncommitted price is not committed and its fee does not resolve.
    let mut partial = PriceTable::committed();
    partial.plans[1].monthly = MonthlyPrice::uncommitted(Currency::Usd);
    assert!(!partial.is_committed());
    assert!(partial.monthly_fee(TierId::Basic).is_err(), "an uncommitted fee never resolves (and never reads as 0)");
}

/// The cloud resource values are cost-model candidates, never committed: every one of them reads
/// as `Candidate` in the committed table and nothing may advertise or charge it.
#[test]
fn cloud_resource_values_are_candidates_not_promises() {
    let table = PriceTable::committed();
    assert!(!table.cloud.committed, "cloud resource values are not committed");
    for entitlement in &table.entitlements {
        assert!(!entitlement.cloud_points.is_committed(), "{}'s cloud points are a candidate", entitlement.tier);
        assert!(!entitlement.cloud_storage.is_committed(), "{}'s storage is a candidate", entitlement.tier);
        assert!(!entitlement.cloud_parallel_tasks.is_committed(), "{}'s concurrency is a candidate", entitlement.tier);
    }
}

/// The versioned entitlement check: verified only for the table version in force, and never for
/// a table that is not committed — an unverified entitlement must not be granted or charged.
#[test]
fn the_check_verifies_only_the_table_in_force() {
    let table = PriceTable::committed();
    let in_force = table.check(table.version.as_u32(), TierId::Basic);
    assert!(in_force.verified);
    assert!(matches!(in_force.price, Known::Committed(())));

    let stale = table.check(table.version.as_u32() + 1, TierId::Basic);
    assert!(!stale.verified, "a version not in force does not verify");
    assert!(matches!(stale.entitlements, Known::None));

    let mut uncommitted = PriceTable::committed();
    uncommitted.plans[2].monthly = MonthlyPrice::uncommitted(Currency::Usd);
    let check = uncommitted.check(uncommitted.version.as_u32(), TierId::Basic);
    assert!(!check.verified, "an uncommitted table verifies nothing, even at its own version");
}

/// The document round-trips through its versioned serialized form, and a document of an unknown
/// format version is refused rather than guessed at.
#[test]
fn the_versioned_document_round_trips_and_refuses_unknown_versions() {
    let mut document = ReleaseDocument::with_committed_table();
    document.insert_region(fixtures::overseas(CommerceMode::Enabled));
    let json = document.to_json().expect("the document serializes");
    let parsed = ReleaseDocument::parse(&json).expect("the document parses");
    assert_eq!(parsed.format, DOCUMENT_FORMAT_VERSION);
    assert_eq!(parsed.table(DOCUMENT_FORMAT_VERSION).map(|t| t.is_committed()), Some(true));
    assert!(parsed.region(RegionId::Overseas).is_some());
    assert!(parsed.region(RegionId::Domestic).is_none());

    // A future format version is refused, not read as today's.
    let mut future = parsed;
    future.format += 1;
    assert!(matches!(future.check_version(), Err(CommerceError::UnsupportedVersion(_))));
    let bumped = json.replacen(&format!("\"format\": {DOCUMENT_FORMAT_VERSION}"), "\"format\": 999", 1);
    assert!(matches!(ReleaseDocument::parse(&bumped), Err(CommerceError::UnsupportedVersion(999))));
}
