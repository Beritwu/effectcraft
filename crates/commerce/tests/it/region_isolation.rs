//! Region isolation of orders and data (D06-01: 切换配置验证订单与数据不串区).
//!
//! The relations asserted here are structural: a record issued under one region, namespace or
//! price-table version is never readable, grantable or settleable under another, and switching a
//! release's config leaves the previous region's records unreachable rather than merged. The
//! real order store is server-side (D06-03); these tests guard the client-side binding rule.

use effectcraft_commerce::price::PriceTableVersion;
use effectcraft_commerce::region::*;
use effectcraft_commerce::*;

use crate::fixtures::{domestic, overseas};

fn binding_of(config: &RegionConfig) -> RegionBinding {
    RegionBinding { region: config.region, namespace: config.accounts.clone(), table: config.table_version }
}

/// A record added under the overseas release is refused by the domestic ledger, and the reverse:
/// the two regions never see each other's orders.
#[test]
fn orders_of_one_region_are_refused_by_the_other() {
    let overseas = overseas(CommerceMode::Enabled);
    let domestic = domestic(CommerceMode::Enabled);
    let mut ledger = RegionLedger::for_region(domestic.clone());
    let foreign = RegionRecord::new(&binding_of(&overseas), RecordKind::Order, "order-1", TierId::Pro);
    assert!(matches!(ledger.add(&foreign), Err(CommerceError::RegionMismatch(RegionMismatch::Region { .. }))));
    assert!(ledger.records().is_empty(), "the refused record is not stored");

    let mut overseas_ledger = RegionLedger::for_region(overseas);
    let foreign = RegionRecord::new(&binding_of(&domestic), RecordKind::Order, "order-2", TierId::Pro);
    assert!(matches!(overseas_ledger.add(&foreign), Err(CommerceError::RegionMismatch(RegionMismatch::Region { .. }))));
    assert!(overseas_ledger.records().is_empty());
}

/// A record whose account namespace is another region's is refused even when the region matches:
/// namespaces are independent per region (business requirements §7).
#[test]
fn a_foreign_account_namespace_never_mixes_in() {
    let config = overseas(CommerceMode::Enabled);
    let mut ledger = RegionLedger::for_region(config);
    let binding =
        RegionBinding { region: RegionId::Overseas, namespace: AccountNamespace { prefix: "someone-else".into() }, table: ledger.config().table_version };
    let record = RegionRecord::new(&binding, RecordKind::Entitlement, "grant-1", TierId::Basic);
    assert!(matches!(ledger.add(&record), Err(CommerceError::RegionMismatch(RegionMismatch::Namespace))));
    assert!(ledger.records().is_empty());
}

/// A record issued under an older price-table version stays unreachable once the release moves to
/// a new one: the binding includes the version, so a stale grant is never read as current.
#[test]
fn a_record_of_another_price_table_version_is_refused() {
    let mut config = overseas(CommerceMode::Enabled);
    let mut ledger = RegionLedger::for_region(config.clone());
    let old = RegionBinding { table: PriceTableVersion(0), ..binding_of(&config) };
    let record = RegionRecord::new(&old, RecordKind::Subscription, "sub-1", TierId::Basic);
    assert!(matches!(ledger.add(&record), Err(CommerceError::RegionMismatch(RegionMismatch::TableVersion { .. }))));

    // The release moves to a newer table: the old record is still not this release's.
    config.table_version = PriceTableVersion(2);
    let mut moved = RegionLedger::for_region(config);
    assert!(matches!(moved.add(&record), Err(CommerceError::RegionMismatch(RegionMismatch::TableVersion { .. }))));
}

/// Switching the release's region config leaves the old region's records in their own ledger and
/// unreachable from the new one — orders and data do not follow the switch.
#[test]
fn switching_region_configs_does_not_merge_the_old_records() {
    let overseas = overseas(CommerceMode::Enabled);
    let domestic = domestic(CommerceMode::Enabled);
    let mut overseas_ledger = RegionLedger::for_region(overseas.clone());
    let order = RegionRecord::new(&binding_of(&overseas), RecordKind::Order, "order-overseas-1", TierId::Pro);
    overseas_ledger.add(&order).expect("the record is this region's own");

    // The release switches to the domestic config; a fresh ledger starts empty.
    let domestic_ledger = RegionLedger::for_region(domestic);
    assert!(domestic_ledger.records().is_empty(), "the new region sees none of the old region's records");
    // And the old ledger keeps exactly its own.
    assert_eq!(overseas_ledger.records().len(), 1);
    assert_eq!(overseas_ledger.records_of(RecordKind::Order).count(), 1);
    // The record is still refused by the new region's binding.
    assert!(order.checked_under(&domestic_ledger.binding()).is_err());
    // Nor by the old region's after a table move.
    let mut moved = overseas.clone();
    moved.table_version = PriceTableVersion(2);
    assert!(order.checked_under(&RegionLedger::for_region(moved).binding()).is_err());
}

/// The entitlement gate answers only for records of the region and table in force; a foreign
/// record yields the isolation error, never a check.
#[test]
fn the_entitlement_gate_refuses_foreign_records() {
    use effectcraft_commerce::price::{Known, PriceTable};

    let overseas = overseas(CommerceMode::Enabled);
    let gate = EntitlementGate::new(&overseas, PriceTable::committed());
    let own = RegionRecord::new(gate.binding(), RecordKind::Entitlement, "grant-own", TierId::Basic);
    let check = gate.check(&own).expect("the record is under this region and table");
    assert!(check.verified, "a record of the region and the table in force verifies");
    assert!(matches!(check.price, Known::Committed(())));
    assert_eq!(check.tier, TierId::Basic, "the check names the plan it verified");
    assert!(matches!(check.entitlements, Known::Committed(effectcraft_commerce::price::LocalExportQuota::Unlimited)));

    let domestic = domestic(CommerceMode::Enabled);
    let foreign = RegionRecord::new(&binding_of(&domestic), RecordKind::Entitlement, "grant-foreign", TierId::Basic);
    assert!(matches!(gate.check(&foreign), Err(CommerceError::RegionMismatch(RegionMismatch::Region { .. }))));
}
