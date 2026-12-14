//! The capability probe: the revision the coordinator pins and the identity and capability list
//! the worker must report before any sub-plan runs (development node D00-03, requirements §2.3).

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::worker::{Error, Refusal};

/// The FilmCraft revision this EffectCraft build pins: the `rev` of the eight `filmcraft-*`
/// library dependencies in the root `Cargo.toml`, and the revision `docs/filmcraft-cases.v1.json`
/// was written against. A rev move is its own pull request and updates this constant with it.
pub const FC_REVISION: &str = "e7345f6e04a9bb921c2613a6aa92d162edf39b3b";

/// The sub-plans and operations the locked worker is expected to answer. The coordinator asks
/// for exactly these and refuses anything else, so a newer or older worker cannot silently
/// accept a plan shape this build was not written for.
pub const EXPECTED_CAPABILITIES: &[&str] = &[
    "subPlan.probeMedia",
    "subPlan.inspectSequence",
    "subPlan.placeClip",
    "subPlan.razor",
    "subPlan.speed",
    "subPlan.hold",
    "subPlan.delete",
    "subPlan.saveCopy",
];

/// What the worker answers to the probe.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Capabilities {
    /// The protocol version the worker speaks.
    pub protocol: u32,
    /// The FilmCraft revision the worker was built from.
    pub filmcraft_revision: String,
    /// The sub-plan operations the worker implements.
    pub capabilities: Vec<String>,
}

impl Capabilities {
    /// Check the worker's identity against what the coordinator pinned. A mismatch is a
    /// refusal, never a silent downgrade: a worker that does not implement an operation the
    /// coordinator expects to send is refused here, not failed at the first sub-plan.
    pub fn check_against(&self, expected: &Expected) -> std::result::Result<(), Refusal> {
        if self.protocol != expected.protocol {
            return Err(Refusal::ProtocolMismatch { expected: expected.protocol, actual: self.protocol });
        }
        if self.filmcraft_revision != expected.filmcraft_revision {
            return Err(Refusal::RevisionMismatch { expected: expected.filmcraft_revision.to_owned(), actual: self.filmcraft_revision.clone() });
        }
        let missing = self.missing(expected.capabilities);
        if !missing.is_empty() {
            return Err(Refusal::UnsupportedSubPlan { op: missing.join(", ") });
        }
        Ok(())
    }

    /// The capabilities the worker is missing from what the coordinator expects to send.
    pub fn missing(&self, expected: &[&str]) -> Vec<String> {
        expected.iter().copied().filter(|c| !self.capabilities.iter().any(|have| have == c)).map(str::to_owned).collect()
    }
}

/// The identity the coordinator expects of the worker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Expected {
    pub protocol: u32,
    pub filmcraft_revision: &'static str,
    /// The sub-plan operations the coordinator may send; a worker missing any is refused.
    pub capabilities: &'static [&'static str],
}

impl Expected {
    pub fn new(protocol: u32, filmcraft_revision: &'static str) -> Self {
        Expected { protocol, filmcraft_revision, capabilities: EXPECTED_CAPABILITIES }
    }
}

/// What the coordinator pins: this build's protocol version and the locked FilmCraft revision.
pub fn expected() -> Expected {
    Expected::new(crate::worker::PROTOCOL, FC_REVISION)
}

/// Parse a worker's probe answer and check it, in one step.
pub fn parse_and_check(reply: &Value) -> std::result::Result<Capabilities, Error> {
    let caps: Capabilities = serde_json::from_value(reply.clone()).map_err(|e| Error::Malformed(e.to_string()))?;
    caps.check_against(&expected()).map_err(Error::Refusal)?;
    Ok(caps)
}

/// An example conforming answer (used by the worker side and tests).
pub fn sample_answer() -> Value {
    json!({
        "protocol": crate::worker::PROTOCOL,
        "filmcraftRevision": FC_REVISION,
        "capabilities": EXPECTED_CAPABILITIES,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_worker_at_the_pinned_revision_passes_and_any_other_is_refused() {
        let mut caps: Capabilities = serde_json::from_value(sample_answer()).unwrap();
        assert!(caps.check_against(&expected()).is_ok());
        caps.filmcraft_revision = "0".repeat(40);
        assert!(matches!(caps.check_against(&expected()), Err(Refusal::RevisionMismatch { .. })));
        let mut caps: Capabilities = serde_json::from_value(sample_answer()).unwrap();
        caps.protocol += 1;
        assert!(matches!(caps.check_against(&expected()), Err(Refusal::ProtocolMismatch { .. })));
    }

    #[test]
    fn missing_capabilities_are_listed_not_assumed() {
        let caps: Capabilities = serde_json::from_value(sample_answer()).unwrap();
        assert!(caps.missing(EXPECTED_CAPABILITIES).is_empty());
        let mut caps: Capabilities = serde_json::from_value(sample_answer()).unwrap();
        caps.capabilities.retain(|c| c != "subPlan.hold");
        assert_eq!(caps.missing(EXPECTED_CAPABILITIES), ["subPlan.hold"]);
    }

    #[test]
    fn the_pinned_revision_matches_the_lock_file() {
        // The eight `filmcraft-*` git dependencies in the root Cargo.toml must all carry the
        // revision the coordinator expects; a stale lock or a bumped Cargo.toml fails here.
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.toml");
        let text = std::fs::read_to_string(root).unwrap();
        let pinned = text.lines().filter(|l| l.contains("storytold/filmcraft")).filter(|l| l.starts_with("filmcraft-")).count();
        assert!(pinned >= 8, "root Cargo.toml pins {pinned} filmcraft-* deps, expected at least 8");
        for l in text.lines().filter(|l| l.contains("storytold/filmcraft")).filter(|l| l.starts_with("filmcraft-")) {
            assert!(l.contains(FC_REVISION), "filmcraft dep at a different rev: {l}");
        }
    }
}
