//! Wire encoding at the web/process boundary. Internal types keep exact numeric ids; a boundary
//! crossing sends 64-bit ids, versions and ticks as decimal strings (CONTRACTS.md), which JSON
//! numbers in a JavaScript client cannot carry losslessly.

use effectcraft_time::Tick;
use serde::{Deserialize, Serialize};

pub use crate::ids::*;

/// A malformed decimal string.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DecimalError;

impl std::fmt::Display for DecimalError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("not a decimal integer")
    }
}

impl std::error::Error for DecimalError {}

/// Parse an unsigned 64-bit decimal string strictly: ASCII digits only, no sign, no whitespace.
pub fn parse_u64(s: &str) -> Result<u64, DecimalError> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return Err(DecimalError);
    }
    s.parse().map_err(|_| DecimalError)
}

/// Parse a signed 64-bit decimal string strictly (an optional leading `-`).
pub fn parse_i64(s: &str) -> Result<i64, DecimalError> {
    let digits = s.strip_prefix('-').unwrap_or(s);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err(DecimalError);
    }
    s.parse().map_err(|_| DecimalError)
}

/// Serialize a `u64` as a decimal string (serde `with =`).
pub fn serialize_u64<S: serde::Serializer>(v: &u64, s: S) -> Result<S::Ok, S::Error> {
    s.serialize_str(&v.to_string())
}

/// Deserialize a `u64` from a decimal string (serde `with =`).
pub fn deserialize_u64<'de, D: serde::Deserializer<'de>>(d: D) -> Result<u64, D::Error> {
    let s = String::deserialize(d)?;
    parse_u64(&s).map_err(serde::de::Error::custom)
}

/// Serialize an `i64` as a decimal string (serde `with =`).
pub fn serialize_i64<S: serde::Serializer>(v: &i64, s: S) -> Result<S::Ok, S::Error> {
    s.serialize_str(&v.to_string())
}

/// Deserialize an `i64` from a decimal string (serde `with =`).
pub fn deserialize_i64<'de, D: serde::Deserializer<'de>>(d: D) -> Result<i64, D::Error> {
    let s = String::deserialize(d)?;
    parse_i64(&s).map_err(serde::de::Error::custom)
}

/// Serialize a [`Tick`] as a decimal string.
pub fn serialize_tick<S: serde::Serializer>(v: &Tick, s: S) -> Result<S::Ok, S::Error> {
    s.serialize_str(&v.0.to_string())
}

/// Deserialize a [`Tick`] from a decimal string.
pub fn deserialize_tick<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Tick, D::Error> {
    let s = String::deserialize(d)?;
    parse_i64(&s).map(Tick).map_err(serde::de::Error::custom)
}

/// The wire form of one typed id: a JSON string carrying decimal digits.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct DecimalId(pub String);

impl DecimalId {
    pub fn new(value: u64) -> Self {
        Self(value.to_string())
    }
    pub fn get(&self) -> Result<u64, DecimalError> {
        parse_u64(&self.0)
    }
}

impl From<u64> for DecimalId {
    fn from(value: u64) -> Self {
        Self::new(value)
    }
}

/// The wire form of a tick.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct DecimalTick(pub String);

impl DecimalTick {
    pub fn new(tick: Tick) -> Self {
        Self(tick.0.to_string())
    }
    pub fn get(&self) -> Result<Tick, DecimalError> {
        parse_i64(&self.0).map(Tick)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn u64_round_trips_above_2_53() {
        let big = u64::MAX;
        let text = big.to_string();
        assert_eq!(parse_u64(&text).expect("parse"), big);
        // JavaScript's safe integer limit is 2^53 - 1: the wire form must not be a JSON number.
        assert!(big > (1u64 << 53));
    }

    #[test]
    fn strict_parse_rejects_signs_and_whitespace() {
        assert!(parse_u64("+5").is_err());
        assert!(parse_u64(" 5").is_err());
        assert!(parse_u64("0x10").is_err());
        assert!(parse_u64("").is_err());
        assert_eq!(parse_i64("-8467200000").expect("parse"), -8_467_200_000);
    }

    #[test]
    fn ids_are_decimal_strings_on_the_wire() {
        let id = DecimalId::new(u64::MAX);
        let json = serde_json::to_string(&id).expect("serialize");
        assert_eq!(json, format!("\"{}\"", u64::MAX));
        let back: DecimalId = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(back.get().expect("parse"), u64::MAX);
    }
}
