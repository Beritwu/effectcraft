//! Test-only Ed25519 license signing, matching the issuing service's `signEd25519Payload`
//! (`kinelume-web/src/worker.ts`) exactly: the payload is JSON-serialized, base64url-encoded
//! **without padding**, and the Ed25519 signature is taken over the ASCII bytes of that
//! base64url string; the token is `${payloadB64}.${signatureB64}`.
//!
//! This is the **only** signing helper in the whole delivery, and it lives in the integration
//! test tree — test-only by construction, because an integration test binary links the library
//! without `cfg(test)` and can never see library-internal test code. The production crate holds
//! no private key and no signing path at all (stricter than a `#[cfg(test)]` gate).

use base64::Engine as _;
use ring::rand::SystemRandom;
use ring::signature::{Ed25519KeyPair, KeyPair as _};
use serde_json::Value;

/// The RFC 8410 SPKI DER prefix of an Ed25519 public key.
const SPKI_PREFIX: [u8; 12] = [0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00];

/// A generated test key pair.
pub struct TestKeyPair {
    key_pair: Ed25519KeyPair,
}

impl TestKeyPair {
    /// Generate a fresh pair (ring's system RNG).
    pub fn generate() -> TestKeyPair {
        let rng = SystemRandom::new();
        let document = Ed25519KeyPair::generate_pkcs8(&rng).expect("ring generates an Ed25519 key pair");
        let key_pair = Ed25519KeyPair::from_pkcs8(document.as_ref()).expect("the generated key pair parses");
        TestKeyPair { key_pair }
    }

    /// The raw 32-byte public key.
    pub fn public_raw(&self) -> [u8; 32] {
        let bytes = self.key_pair.public_key().as_ref();
        let mut raw = [0u8; 32];
        raw.copy_from_slice(bytes);
        raw
    }

    /// The RFC 8410 SPKI DER document of the public key (what `/api/license/public-key` returns
    /// base64-encoded).
    pub fn public_spki_der(&self) -> Vec<u8> {
        let mut der = SPKI_PREFIX.to_vec();
        der.extend_from_slice(&self.public_raw());
        der
    }

    /// The SPKI DER as standard base64.
    pub fn public_spki_base64(&self) -> String {
        base64::engine::general_purpose::STANDARD.encode(self.public_spki_der())
    }

    /// Sign `payload` into a `${payloadB64}.${signatureB64}` token, byte-for-byte the way the
    /// issuing service signs it.
    pub fn sign_token(&self, payload: &Value) -> String {
        let json = serde_json::to_string(payload).expect("the payload serializes");
        let payload_b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(json.as_bytes());
        let signature = self.key_pair.sign(payload_b64.as_bytes());
        let signature_b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(signature.as_ref());
        format!("{payload_b64}.{signature_b64}")
    }
}
