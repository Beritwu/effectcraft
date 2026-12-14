//! The crate's integration tests, one binary (`tests/it/main.rs`; AGENTS.md Rule 30). The D02
//! acceptance runs (A02/A03 against the dual-halo fixture, A08 against the loopback server) live in
//! the modules below; `support` holds the shared session and TCP-client helpers.

mod cache_acceptance;
mod edit_acceptance;
mod server_acceptance;
mod support;
mod viewer_acceptance;
