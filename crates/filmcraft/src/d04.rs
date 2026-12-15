//! Shared D04 types: the typed refusal the coordinator branches on, the client-side error, and
//! the decimal-string boundary rules for IDs and Ticks (requirements §3: values crossing the web
//! boundary travel as decimal strings; Rust validates type, sign, range and overflow, and the
//! [`effectcraft_contracts::codec`] helpers do the encode/decode on both ends).

use std::fmt;

use serde::{Deserialize, Serialize};

/// A typed refusal. Distinct codes let the coordinator tell the user what to do next; nothing
/// here is a generic failure (requirements §5). Every refusal names its target, says why, names
/// the recoverable revision and lists the actions the user may take instead.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct D04Refusal {
    /// SCREAMING_SNAKE case code, e.g. `OUTSIDE_AUTHORIZED_ROOTS`, `STALE_SELECTION`,
    /// `INSUFFICIENT_HANDLES`, `UNSUPPORTED_MAPPING`, `MASTER_OFFLINE`, `VERSION_CONFLICT`.
    pub code: String,
    /// What the refusal is about: a path, a clip/track/comp id, an op name — ids travel as
    /// decimal strings.
    pub target: String,
    /// Human-readable reason (never a bare "error").
    pub reason: String,
    /// The revision (decimal string) the user can recover to, when one exists.
    pub recoverable_revision: Option<String>,
    /// Actions the user may take instead (`unbind`, `rebind`, `cancel`, `choose_candidate`, …).
    pub allowed_actions: Vec<String>,
}

impl D04Refusal {
    /// Build a refusal with no recoverable revision and no suggested actions.
    pub fn new(code: impl Into<String>, target: impl Into<String>, reason: impl Into<String>) -> Self {
        D04Refusal { code: code.into(), target: target.into(), reason: reason.into(), recoverable_revision: None, allowed_actions: Vec::new() }
    }
    /// Attach the recoverable revision (a session generation or joint revision, decimal string).
    pub fn with_revision(mut self, revision: impl Into<String>) -> Self {
        self.recoverable_revision = Some(revision.into());
        self
    }
    /// Attach the allowed actions.
    pub fn with_actions(mut self, actions: &[&str]) -> Self {
        self.allowed_actions = actions.iter().map(|s| (*s).to_string()).collect();
        self
    }
}

impl fmt::Display for D04Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {} ({})", self.code, self.reason, self.target)?;
        if let Some(r) = &self.recoverable_revision {
            write!(f, ", recoverable at revision {r}")?;
        }
        if !self.allowed_actions.is_empty() {
            write!(f, ", allowed: {}", self.allowed_actions.join(", "))?;
        }
        Ok(())
    }
}

/// Why a D04 call did not produce a result.
#[derive(Debug, thiserror::Error)]
pub enum D04Error {
    /// The worker refused, typed.
    #[error("{0}")]
    Refused(D04Refusal),
    /// The worker's answer is not shaped like this protocol defines.
    #[error("the worker sent a reply this protocol does not define: {0}")]
    Malformed(String),
    /// The transport broke (worker gone, frame error).
    #[error("worker transport: {0}")]
    Transport(String),
    /// The worker process ended before answering (startup refusal, crash).
    #[error("the worker is not running: {0}")]
    WorkerGone(String),
}

impl D04Error {
    /// The typed refusal when this error is one.
    pub fn refusal(&self) -> Option<&D04Refusal> {
        match self {
            D04Error::Refused(r) => Some(r),
            _ => None,
        }
    }
    /// The refusal code when this error is a typed refusal.
    pub fn code(&self) -> Option<&str> {
        self.refusal().map(|r| r.code.as_str())
    }
}

pub type D04Result<T> = Result<T, D04Error>;

/// Decimal-string helpers for the web boundary: ids and Ticks leave Rust as strings and come
/// back validated (ASCII digits, optional sign, range-checked) — [`effectcraft_contracts::codec`]
/// is the single encoder/decoder both ends use.
pub mod boundary {
    use effectcraft_contracts::codec::{self, DecimalError};
    use serde_json::Value;

    /// A decimal-string id as it travels in JSON.
    pub fn id_json(value: u64) -> Value {
        Value::String(codec::DecimalId::new(value).0)
    }

    /// A Tick as a decimal string in JSON.
    pub fn tick_json(tick: i64) -> Value {
        Value::String(tick.to_string())
    }

    /// Parse a decimal-string id from JSON, mapping the codec error to a caller message.
    pub fn parse_id(v: &Value) -> Result<u64, String> {
        v.as_str().ok_or_else(|| format!("expected a decimal-string id, got {v}")).and_then(|s| codec::parse_u64(s).map_err(|e| decode_msg(s, e)))
    }

    /// Parse a decimal-string Tick from JSON.
    pub fn parse_tick(v: &Value) -> Result<i64, String> {
        v.as_str().ok_or_else(|| format!("expected a decimal-string tick, got {v}")).and_then(|s| codec::parse_i64(s).map_err(|e| decode_msg(s, e)))
    }

    fn decode_msg(s: &str, _e: DecimalError) -> String {
        format!("`{s}` is not a decimal integer")
    }

    /// The decimal-string form of a u64 (re-exported for snapshots).
    pub fn id_to_string(value: u64) -> String {
        codec::DecimalId::new(value).0
    }

    /// Parse a decimal-string id held as a plain `&str` (the manifest carries strings).
    pub fn parse_id_str(s: &str) -> Result<u64, String> {
        codec::parse_u64(s).map_err(|_| format!("`{s}` is not a decimal integer"))
    }

    /// Parse a decimal-string Tick held as a plain `&str`.
    pub fn parse_tick_str(s: &str) -> Result<i64, String> {
        codec::parse_i64(s).map_err(|_| format!("`{s}` is not a decimal integer"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refusals_carry_target_reason_revision_and_actions() {
        let r =
            D04Refusal::new("STALE_SELECTION", "7", "the clip belongs to an earlier session generation").with_revision("3").with_actions(&["reopen", "rebind"]);
        assert_eq!(r.code, "STALE_SELECTION");
        assert_eq!(r.recoverable_revision.as_deref(), Some("3"));
        assert_eq!(r.allowed_actions, ["reopen", "rebind"]);
        let text = r.to_string();
        assert!(text.contains("STALE_SELECTION") && text.contains("revision 3"), "{text}");
        // Round-trips through JSON untouched (it crosses the wire).
        let v = serde_json::to_value(&r).unwrap();
        assert_eq!(serde_json::from_value::<D04Refusal>(v).unwrap(), r);
    }

    #[test]
    fn boundary_ids_and_ticks_round_trip_and_reject_non_decimals() {
        assert_eq!(boundary::parse_id(&boundary::id_json(42)).unwrap(), 42);
        assert_eq!(boundary::parse_tick(&boundary::tick_json(-8467200000)).unwrap(), -8467200000);
        // The contracts codec is the one encoder: large u64 survives.
        assert_eq!(boundary::parse_id(&boundary::id_json(u64::MAX)).unwrap(), u64::MAX);
        for bad in [serde_json::json!("12x"), serde_json::json!(" 7"), serde_json::json!(7), serde_json::json!("+3")] {
            assert!(boundary::parse_id(&bad).is_err(), "{bad} must be refused");
        }
        assert!(boundary::parse_tick(&serde_json::json!("99999999999999999999999")).is_err(), "overflow refused");
    }
}
