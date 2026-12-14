//! With commercial services disabled the app runs as the upstream free app (B0: 商业服务关闭时
//! 上游基础运行与 SDK 测试不受影响), and no unverified entitlement is ever advertised or charged.
//!
//! "The upstream app still runs" is an integration of the engine (D00-01 baseline), asserted
//! there; what this crate guards is its half of the rule: a disabled release only ever sees the
//! committed table, every plan reads as unverified, and the engine-facing check never verifies.

use effectcraft_commerce::price::*;
use effectcraft_commerce::region::*;
use effectcraft_commerce::*;

use crate::fixtures::{domestic, overseas};

/// A disabled release's commerce view carries the committed table and still prices Free at zero;
/// what the disabled mode withholds is exercised by the gate test below.
#[test]
fn a_disabled_release_runs_the_committed_table() {
    let config = overseas(CommerceMode::Disabled);
    let table = PriceTable::committed();
    let view = config.view(&table).expect("a disabled release runs the committed table");
    assert_eq!(view.mode, CommerceMode::Disabled);
    assert!(!view.mode.is_enabled());
    // The Free tier still resolves its committed USD 0 fee — the free app is unchanged.
    let fee = view.table.monthly_fee(TierId::Free).expect("Free's fee is committed");
    assert!(fee.amount.is_zero(), "Free costs nothing");
}

/// A release whose config and table disagree, or whose table is not committed while its mode is
/// on, is refused instead of running on a guess.
#[test]
fn a_mismatched_config_or_uncommitted_table_is_refused() {
    let table = PriceTable::committed();
    // The region is configured for another table version.
    let mut config = overseas(CommerceMode::Enabled);
    config.table_version = PriceTableVersion(7);
    assert!(config.view(&table).is_err());
    // An enabled release may not advertise an uncommitted table.
    let mut uncommitted = table.clone();
    uncommitted.plans[3].monthly = MonthlyPrice::uncommitted(Currency::Usd);
    let enabled = overseas(CommerceMode::Enabled);
    assert!(enabled.view(&uncommitted).is_err());
    // A disabled release may not run an uncommitted table either.
    let disabled = overseas(CommerceMode::Disabled);
    assert!(disabled.view(&uncommitted).is_err());
}

/// The engine-facing check of a record under a disabled release: the record's own binding still
/// isolates it, and the check it produces never turns an unverified plan into a grant.
#[test]
fn the_gate_of_a_disabled_release_grants_nothing_unverified() {
    let config = overseas(CommerceMode::Disabled);
    let gate = EntitlementGate::new(&config, PriceTable::committed());
    let record = RegionRecord::new(gate.binding(), RecordKind::Entitlement, "grant-1", TierId::Basic);
    let check = gate.check(&record).expect("the record belongs to this region");
    // The gate itself withholds under a disabled release: the check is unverified, so nothing
    // is granted, advertised or charged no matter what else reads the view.
    assert!(!check.verified, "a disabled release's gate verifies nothing");
    assert!(!check.price.is_committed());
    assert!(!check.entitlements.is_committed());
    // And an order record is not an entitlement: the gate refuses it outright.
    let order = RegionRecord::new(gate.binding(), RecordKind::Order, "order-1", TierId::Basic);
    assert!(gate.check(&order).is_err(), "the gate checks entitlements only");
}

/// Every region config and the committed table serialize to and from JSON unchanged, so a
/// release's config is versioned, inspectable data — the shape a server-side loader reads.
#[test]
fn configs_and_tables_round_trip_through_json() {
    for mode in [CommerceMode::Enabled, CommerceMode::Disabled] {
        for config in [overseas(mode), domestic(mode)] {
            let json = serde_json::to_string(&config).expect("a config serializes");
            let parsed: RegionConfig = serde_json::from_str(&json).expect("a config parses");
            assert_eq!(parsed, config);
        }
    }
    let table = PriceTable::committed();
    let json = serde_json::to_string(&table).expect("a table serializes");
    let parsed: PriceTable = serde_json::from_str(&json).expect("a table parses");
    assert_eq!(parsed, table);
    // The serialized form of the committed table still carries the frozen fees: the versioned
    // data on disk and the code agree.
    assert_eq!(parsed.monthly_fee(TierId::Max).expect("Max is priced").amount, MajorMinor::new(100, 0));
}

/// The domestic release runs on its own CNY table: the committed USD table prices in a currency
/// the domestic region does not settle in, so `view` refuses it — the isolation is the currency
/// check, not a silent pass. A domestic-shaped CNY table serves the region.
#[test]
fn a_domestic_release_runs_on_its_own_currency_table() {
    let config = domestic(CommerceMode::Enabled);
    // The committed (USD) table is refused for a CNY-only region.
    assert!(config.view(&PriceTable::committed()).is_err(), "a USD table does not serve a CNY region");
    // A CNY table at the same version serves it.
    let cny = PriceTable::table(config.table_version, Currency::Cny, [0, 20, 68, 268]);
    let view = config.view(&cny).expect("a CNY table serves the domestic region");
    assert_eq!(view.table.version, config.table_version);
    let fee = view.table.monthly_fee(TierId::Basic).expect("Basic has a committed CNY fee");
    assert_eq!(fee.currency, Currency::Cny);
}

/// B0 with commercial services off: every release — the domestic one included — runs the
/// committed baseline table as the upstream free app, so the currency check is the enabled
/// release's isolation rule, not a gate on the free app. The disabled release's gate still
/// verifies nothing for any tier, and an enabled domestic release still refuses the USD table
/// and takes a matching CNY table (the fix must not weaken the enabled half).
#[test]
fn a_disabled_domestic_release_runs_the_committed_baseline_table() {
    let config = domestic(CommerceMode::Disabled);
    let table = PriceTable::committed();
    let view = config.view(&table).expect("a disabled domestic release runs the committed baseline table");
    assert_eq!(view.mode, CommerceMode::Disabled);
    // Its gate verifies no tier: a disabled release grants, advertises and charges nothing.
    let gate = EntitlementGate::new(&config, table.clone());
    for tier in TierId::ALL {
        let record = RegionRecord::new(gate.binding(), RecordKind::Entitlement, "grant-disabled", tier);
        let check = gate.check(&record).expect("the record belongs to this region");
        assert!(!check.verified, "a disabled release's gate verifies nothing for {tier}");
        assert!(!check.price.is_committed());
        assert!(!check.entitlements.is_committed());
    }
    // The enabled domestic release keeps its strict currency isolation.
    let enabled = domestic(CommerceMode::Enabled);
    assert!(enabled.view(&PriceTable::committed()).is_err(), "a USD table does not serve a CNY region");
    let cny = PriceTable::table(enabled.table_version, Currency::Cny, [0, 20, 68, 268]);
    assert!(enabled.view(&cny).is_ok(), "a matching CNY table serves the enabled domestic region");
}
