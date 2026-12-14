//! Shared typed contracts for EffectCraft's native SDK, viewer, entry adapters and the optional
//! FilmCraft coordinator (docs/development/D00-baseline, docs/development/CONTRACTS.md).
//!
//! Everything here is data with no runtime state: identities ([`ids`]), the separate time
//! domains ([`time`]), typed operations and plans ([`ops`]), references ([`refs`]), receipts
//! ([`receipt`]), typed failures ([`error`]), the web-boundary codec ([`codec`]) and the shared
//! acceptance samples ([`samples`]).
//!
//! Internal types keep exact integers; only [`codec`] turns 64-bit ids, revisions and ticks into
//! the decimal strings a web boundary requires.

#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

pub mod codec;
pub mod error;
pub mod ids;
pub mod ops;
pub mod receipt;
pub mod refs;
pub mod samples;
pub mod time;
