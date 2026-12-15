//! D06-04 (B1): offline license verification — the real Ed25519 `${payloadB64}.${signatureB64}`
//! tokens signed byte-identically to the issuing service's `signEd25519Payload`, region and
//! entity binding, device binding, expiry with a bounded offline grace window, clock-rollback
//! detection, revoked `jti`/device refusal, the bounded offline Free export pool with idempotent
//! reconnect reconciliation, and the preservation rule (expired or downgraded, reading, editing,
//! previewing, saving and opening existing exports stay allowed).

use std::time::Duration;

use base64::Engine as _;
use chrono::{DateTime, Utc};
use effectcraft_commerce::license::*;
use effectcraft_commerce::region::RegionId;
use serde_json::{Value, json};

use crate::testkeys::TestKeyPair;

fn utc(rfc3339: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(rfc3339).expect("a valid RFC 3339 timestamp").with_timezone(&Utc)
}

/// A license payload fixture: the exact field names and shapes of `/api/license/issue`, with the
/// common overseas values as defaults so each test only names what it varies.
#[derive(Clone)]
struct LicenseFixture {
    jti: &'static str,
    region: &'static str,
    entity: &'static str,
    device: &'static str,
    tier: &'static str,
    issued_at: &'static str,
    expires_at: &'static str,
    local_export_limit: Option<u32>,
}

impl Default for LicenseFixture {
    fn default() -> Self {
        LicenseFixture {
            jti: "lic_default",
            region: "overseas",
            entity: "overseas-individual",
            device: "device-a",
            tier: "free",
            issued_at: "2026-12-15T00:00:00Z",
            expires_at: "2026-12-18T00:00:00Z",
            local_export_limit: Some(10),
        }
    }
}

fn license_payload(f: LicenseFixture) -> Value {
    json!({
        "v": 1,
        "jti": f.jti,
        "regionId": f.region,
        "issuingEntity": f.entity,
        "accountId": format!("{}:creator@example.test", f.region),
        "deviceId": f.device,
        "planTier": f.tier,
        "priceTableVersion": "2026-12-overseas-v1",
        "issuedAt": f.issued_at,
        "expiresAt": f.expires_at,
        "entitlementPeriodStart": "2026-12-01T00:00:00Z",
        "entitlementPeriodEnd": "2027-01-01T00:00:00Z",
        "localExportLimit": f.local_export_limit,
        "localExportsRemainingHint": f.local_export_limit.map(|l| l.saturating_sub(2)),
        "brandWatermark": false,
    })
}

fn expectations(device: &str) -> LicenseExpectations {
    LicenseExpectations { region: RegionId::Overseas, issuing_entity: "overseas-individual".into(), device_id: device.into() }
}

const GRACE: Duration = Duration::from_secs(72 * 3600);

/// The signing matches the issuing service byte-for-byte: the payload is base64url (no padding),
/// the signature covers the ASCII bytes of that base64url string, and verifying against the raw
/// JSON instead fails — the exact contract `signEd25519Payload` implements.
#[test]
fn the_token_format_matches_the_issuing_service_signing() {
    let keys = TestKeyPair::generate();
    let payload = license_payload(LicenseFixture { jti: "lic_1", ..Default::default() });
    let token = keys.sign_token(&payload);
    let (payload_b64, signature_b64) = token.split_once('.').expect("payload.signature shape");

    // The payload part decodes to the exact JSON.
    let decoded = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(payload_b64).expect("base64url payload");
    let parsed: Value = serde_json::from_slice(&decoded).expect("the payload is JSON");
    assert_eq!(parsed, payload);

    // The signature verifies over the base64url string …
    use ring::signature::{ED25519, UnparsedPublicKey};
    let raw = keys.public_raw();
    assert!(
        UnparsedPublicKey::new(&ED25519, raw)
            .verify(payload_b64.as_bytes(), &base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(signature_b64).expect("sig"))
            .is_ok()
    );
    // … and NOT over the raw JSON: signing the wrong bytes is a different signature.
    assert!(
        UnparsedPublicKey::new(&ED25519, raw)
            .verify(
                serde_json::to_string(&payload).expect("json").as_bytes(),
                &base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(signature_b64).expect("sig")
            )
            .is_err()
    );
}

/// A real token verifies offline under both public-key shapes the service can return: the RFC
/// 8410 SPKI base64 of `/api/license/public-key` and the raw 32 bytes.
#[test]
fn a_real_ed25519_token_verifies_under_spki_and_raw_keys() {
    let keys = TestKeyPair::generate();
    let payload = license_payload(LicenseFixture { jti: "lic_2", ..Default::default() });
    let token = keys.sign_token(&payload);
    let now = utc("2026-12-15T12:00:00Z");

    let spki = LicensePublicKey::from_base64(&keys.public_spki_base64()).expect("the SPKI base64 key parses");
    let raw = LicensePublicKey::from_base64(&base64::engine::general_purpose::STANDARD.encode(keys.public_raw())).expect("the raw key parses");
    assert_eq!(spki.as_raw(), raw.as_raw());

    for key in [spki, raw] {
        let assessment = verify_license_token(&token, &key, &expectations("device-a"), &RevocationList::new(), now, GRACE).expect("the token verifies");
        assert_eq!(assessment.payload.jti, "lic_2");
        assert!(matches!(assessment.state, LicenseState::Active { .. }));
        assert!(assessment.grants());
        // The preservation rule holds even for a perfectly valid license.
        assert!(assessment.preserved.all());
        assert_eq!(assessment.local_export_limit(), Some(10));
    }
}

/// A tampered token or a wrong key is refused: the signature is the whole point.
#[test]
fn tampered_tokens_and_wrong_keys_are_refused() {
    let keys = TestKeyPair::generate();
    let other = TestKeyPair::generate();
    let payload = license_payload(LicenseFixture { jti: "lic_3", tier: "basic", local_export_limit: None, ..Default::default() });
    let token = keys.sign_token(&payload);
    let now = utc("2026-12-15T12:00:00Z");

    // One character of the signature flipped.
    let (payload_b64, signature_b64) = token.split_once('.').expect("shape");
    let mut signature_b64 = signature_b64.to_string();
    let first = signature_b64.remove(0);
    let flipped = if first == 'A' { 'B' } else { 'A' };
    signature_b64.insert(0, flipped);
    let tampered = format!("{payload_b64}.{signature_b64}");
    assert!(matches!(
        verify_license_token(
            &tampered,
            &LicensePublicKey::from_base64(&keys.public_spki_base64()).expect("key"),
            &expectations("device-a"),
            &RevocationList::new(),
            now,
            GRACE
        ),
        Err(LicenseError::BadSignature)
    ));

    // A well-formed token under another account's key.
    let foreign = other.sign_token(&payload);
    assert!(matches!(
        verify_license_token(
            &foreign,
            &LicensePublicKey::from_base64(&keys.public_spki_base64()).expect("key"),
            &expectations("device-a"),
            &RevocationList::new(),
            now,
            GRACE
        ),
        Err(LicenseError::BadSignature)
    ));

    // A tampered payload (same signature) also fails: the signature covers the payload string.
    let mut upgraded = payload.clone();
    upgraded["planTier"] = json!("max");
    let retampered_payload = keys.sign_token(&upgraded);
    let (_, sig) = retampered_payload.split_once('.').expect("shape");
    let swapped = format!("{payload_b64}.{sig}");
    assert!(matches!(
        verify_license_token(
            &swapped,
            &LicensePublicKey::from_base64(&keys.public_spki_base64()).expect("key"),
            &expectations("device-a"),
            &RevocationList::new(),
            now,
            GRACE
        ),
        Err(LicenseError::BadSignature)
    ));
}

/// B0 region isolation on the wire: a `Domestic`-issued token is refused by the Overseas release,
/// and so are a foreign issuing entity and another device's token.
#[test]
fn cross_region_entity_and_device_tokens_are_refused() {
    let keys = TestKeyPair::generate();
    let now = utc("2026-12-15T12:00:00Z");
    let key = LicensePublicKey::from_base64(&keys.public_spki_base64()).expect("key");

    let domestic = keys.sign_token(&license_payload(LicenseFixture { jti: "lic_4", region: "domestic", entity: "domestic-company", ..Default::default() }));
    assert!(matches!(
        verify_license_token(&domestic, &key, &expectations("device-a"), &RevocationList::new(), now, GRACE),
        Err(LicenseError::RegionMismatch { expected: RegionId::Overseas, .. })
    ));

    let foreign_entity = keys.sign_token(&license_payload(LicenseFixture { jti: "lic_5", entity: "some-other-company", ..Default::default() }));
    assert!(matches!(
        verify_license_token(&foreign_entity, &key, &expectations("device-a"), &RevocationList::new(), now, GRACE),
        Err(LicenseError::EntityMismatch { .. })
    ));

    let other_device = keys.sign_token(&license_payload(LicenseFixture { jti: "lic_6", device: "device-b", ..Default::default() }));
    assert!(matches!(
        verify_license_token(&other_device, &key, &expectations("device-a"), &RevocationList::new(), now, GRACE),
        Err(LicenseError::DeviceMismatch { .. })
    ));
}

/// Expiry and the bounded offline grace window: valid → active; past expiry within grace →
/// `InGrace` (work continues offline); past the grace window → `Expired`. In **every** state the
/// preserved set is the full one: reading, editing, previewing, saving and opening existing
/// exports are never locked (business requirements §4.1).
#[test]
fn expiry_and_the_bounded_grace_window() {
    let keys = TestKeyPair::generate();
    let key = LicensePublicKey::from_base64(&keys.public_spki_base64()).expect("key");
    let token = keys.sign_token(&license_payload(LicenseFixture {
        jti: "lic_7",
        issued_at: "2026-12-10T00:00:00Z",
        expires_at: "2026-12-15T00:00:00Z",
        ..Default::default()
    }));

    let active = verify_license_token(&token, &key, &expectations("device-a"), &RevocationList::new(), utc("2026-12-14T23:59:59Z"), GRACE).expect("valid");
    assert!(matches!(active.state, LicenseState::Active { .. }));

    let grace = verify_license_token(&token, &key, &expectations("device-a"), &RevocationList::new(), utc("2026-12-16T00:00:00Z"), GRACE)
        .expect("expired but within grace");
    assert!(matches!(grace.state, LicenseState::InGrace { .. }));
    assert!(grace.grants(), "grace keeps granting offline");

    let expired = verify_license_token(&token, &key, &expectations("device-a"), &RevocationList::new(), utc("2026-12-20T00:00:00Z"), GRACE).expect("assessed");
    assert!(matches!(expired.state, LicenseState::Expired { .. }));
    assert!(!expired.grants(), "past grace nothing new is granted");
    // The preservation rule: even expired, everything the user already has stays usable.
    assert!(expired.preserved.all());
    assert!(expired.preserved.can_edit && expired.preserved.can_save && expired.preserved.can_open_existing_exports);
}

/// Clock-rollback detection: the clock guard refuses an observation that runs more than the
/// tolerance behind the last valid one, and the store keeps the previous assessment instead of
/// replacing valid state with stale state.
#[test]
fn clock_rollback_is_detected_and_stale_state_never_replaces_valid_state() {
    let keys = TestKeyPair::generate();
    let key = LicensePublicKey::from_base64(&keys.public_spki_base64()).expect("key");
    let token = keys.sign_token(&license_payload(LicenseFixture {
        jti: "lic_8",
        issued_at: "2026-12-10T00:00:00Z",
        expires_at: "2027-01-15T00:00:00Z",
        ..Default::default()
    }));

    let mut store = LicenseStore::new(expectations("device-a"), Duration::from_secs(300));
    store.observe(&token, &key, utc("2026-12-15T12:00:00Z"), GRACE).expect("the first observation");
    assert!(store.assessment().is_some());

    // A rollback beyond the 5-minute tolerance is refused …
    let rolled_back = store.observe(&token, &key, utc("2026-12-15T11:00:00Z"), GRACE);
    assert!(matches!(rolled_back, Err(LicenseError::ClockRollback { .. })), "{rolled_back:?}");
    // … and the last valid assessment survives.
    assert!(store.assessment().is_some(), "the stale observation never replaced valid state");

    // Within the tolerance (NTP correction) the clock passes.
    store.observe(&token, &key, utc("2026-12-15T11:58:00Z"), GRACE).expect("a small correction is not a rollback");
}

/// A revoked device and a revoked `jti` are refused even inside the validity window.
#[test]
fn revoked_devices_and_jtis_are_refused() {
    let keys = TestKeyPair::generate();
    let key = LicensePublicKey::from_base64(&keys.public_spki_base64()).expect("key");
    let token = keys.sign_token(&license_payload(LicenseFixture { jti: "lic_9", tier: "pro", local_export_limit: None, ..Default::default() }));
    let now = utc("2026-12-15T12:00:00Z");

    let mut revocations = RevocationList::new();
    revocations.revoke_device("device-a");
    assert!(matches!(
        verify_license_token(&token, &key, &expectations("device-a"), &revocations, now, GRACE),
        Err(LicenseError::Revoked(RevocationReason::Device(_)))
    ));

    let mut revocations = RevocationList::new();
    revocations.revoke_jti("lic_9");
    assert!(matches!(
        verify_license_token(&token, &key, &expectations("device-a"), &revocations, now, GRACE),
        Err(LicenseError::Revoked(RevocationReason::Jti(_)))
    ));

    // The store's own revocation path: `revoke_self` refuses later observations, and the
    // preserved capabilities stay true regardless.
    let mut store = LicenseStore::new(expectations("device-a"), Duration::from_secs(300));
    store.observe(&token, &key, now, GRACE).expect("valid before revocation");
    store.revoke_self();
    assert!(matches!(store.observe(&token, &key, now + chrono::Duration::seconds(1), GRACE), Err(LicenseError::Revoked(_))));
    assert!(store.preserved().all(), "revocation never locks reading, editing, previewing or saving");
}

/// The bounded offline Free export pool and idempotent reconnect reconciliation: reservations are
/// bounded by the license's limit, the 11th is refused, and a reconnect settles each reservation
/// **strictly once** — repeating the reconciliation changes nothing.
#[test]
fn offline_free_reservations_are_bounded_and_reconciled_strictly_once() {
    let mut book = OfflineReservationBook::new(10);
    for i in 0..10 {
        book.reserve(format!("exp_{i}"), "2026-12", 1).expect("within the bound");
    }
    assert_eq!(book.reserved_units(), 10);
    assert!(book.reserve("exp_10", "2026-12", 1).is_err(), "the bounded pool refuses the 11th");

    // One reservation fails offline: released, zero charge, slot reusable.
    book.release("exp_3");
    book.reserve("exp_3_retry", "2026-12", 1).expect("the released slot is reusable");

    // Reconnect: the server settled 3, confirms the local release of exp_3, reports the release
    // of the still-reserved exp_4, and knows nothing about the retry.
    let reports = vec![
        OfflineSettlementReport { reservation_id: "exp_0".into(), settled: true },
        OfflineSettlementReport { reservation_id: "exp_1".into(), settled: true },
        OfflineSettlementReport { reservation_id: "exp_2".into(), settled: true },
        OfflineSettlementReport { reservation_id: "exp_3".into(), settled: false },
        OfflineSettlementReport { reservation_id: "exp_4".into(), settled: false },
        OfflineSettlementReport { reservation_id: "exp_unknown".into(), settled: true },
    ];
    let first = book.reconcile(&reports);
    assert_eq!(first.settled_now, 3);
    assert_eq!(first.released_now, 1, "the still-reserved exp_4 is released by the report");
    assert_eq!(first.unknown, 1);
    // The same reports again: nothing changes (同一额度只结算一次).
    let second = book.reconcile(&reports);
    assert_eq!(second.settled_now, 0, "a settled reservation never settles twice");
    assert_eq!(second.already_settled, 3);
    assert_eq!(second.released_now, 0, "a released reservation is not released again");
}

/// The store wires verification, the clock guard and the offline pool together: an observed
/// license creates the bounded pool at its limit, and a paid license (no limit) creates an empty
/// bound.
#[test]
fn the_store_observes_licenses_and_bounds_the_offline_pool() {
    let keys = TestKeyPair::generate();
    let key = LicensePublicKey::from_base64(&keys.public_spki_base64()).expect("key");
    let free = keys.sign_token(&license_payload(LicenseFixture { jti: "lic_free", ..Default::default() }));
    let paid = keys.sign_token(&license_payload(LicenseFixture { jti: "lic_paid", tier: "max", local_export_limit: None, ..Default::default() }));

    let mut store = LicenseStore::new(expectations("device-a"), Duration::from_secs(300));
    let assessment = store.observe(&free, &key, utc("2026-12-15T12:00:00Z"), GRACE).expect("the free license verifies");
    assert!(matches!(assessment.state, LicenseState::Active { .. }));
    assert_eq!(assessment.payload.plan_tier, "free");
    {
        let book = store.offline_book().expect("the offline pool exists");
        assert_eq!(book.limit(), 10);
    }
    store.offline_book_mut().expect("the offline pool exists").reserve("offline-1", "2026-12", 1).expect("within the bound");

    // A re-observed paid license never enlarges the in-flight offline pool.
    store.observe(&paid, &key, utc("2026-12-15T13:00:00Z"), GRACE).expect("the paid license verifies");
    assert_eq!(store.offline_book().expect("the pool persists").limit(), 10, "the bound never grows mid-session");
    assert_eq!(store.offline_book().expect("the pool persists").reserved_units(), 1);
}

/// A malformed token, an unsupported payload version and a future issuance are all refused with
/// typed errors — never a panic.
#[test]
fn malformed_tokens_are_refused_not_panicked() {
    let keys = TestKeyPair::generate();
    let key = LicensePublicKey::from_base64(&keys.public_spki_base64()).expect("key");
    let now = utc("2026-12-15T12:00:00Z");

    assert!(matches!(
        verify_license_token("no-dot-here", &key, &expectations("device-a"), &RevocationList::new(), now, GRACE),
        Err(LicenseError::Malformed(_))
    ));
    assert!(matches!(verify_license_token("a..b", &key, &expectations("device-a"), &RevocationList::new(), now, GRACE), Err(LicenseError::Malformed(_))));

    let mut old_version = license_payload(LicenseFixture { jti: "lic_v", ..Default::default() });
    old_version["v"] = json!(99);
    let token = keys.sign_token(&old_version);
    assert!(matches!(
        verify_license_token(&token, &key, &expectations("device-a"), &RevocationList::new(), now, GRACE),
        Err(LicenseError::UnsupportedVersion(99))
    ));

    let future = keys.sign_token(&license_payload(LicenseFixture {
        jti: "lic_f",
        issued_at: "2027-06-15T00:00:00Z",
        expires_at: "2027-06-18T00:00:00Z",
        ..Default::default()
    }));
    assert!(matches!(verify_license_token(&future, &key, &expectations("device-a"), &RevocationList::new(), now, GRACE), Err(LicenseError::InvalidPayload(_))));
}
