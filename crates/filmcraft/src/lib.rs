//! # effectcraft-filmcraft
//!
//! The optional FilmCraft editing baseline (development node D00-03,
//! `docs/development/D00-baseline/README.md#d00-03`, requirements
//! `docs/filmcraft-editing.zh-CN.md` §2):
//!
//! - [`worker`]: the confined, on-demand FilmCraft worker protocol — a typed sub-plan envelope,
//!   a capability probe and an authorized-root directory check. The worker process (a locked
//!   FilmCraft build, delivered separately; EC's default build carries no FC application layer)
//!   starts only when optional editing mode is on and refuses every sub-plan that touches a
//!   path outside its authorized roots.
//! - [`probe`]: what the probe reports — the locked FilmCraft revision the coordinator expects
//!   and whether the worker's answers are usable.
//! - [`samples`]: the sample generator that resolves the A/B/C roles of
//!   `docs/filmcraft-cases.v1.json` to the actual IDs of a generated test project, exercising
//!   same-source-different-instance, reverse playback, freeze frame, mixed frame rates and large
//!   `Tick` values, and preserving the vectors' null (not-a-hit) entries.
//!
//! Generating the vectors' expected values does **not** mean EffectCraft's engine supports the
//! corresponding mappings; see the `samples` module documentation and `docs/filmcraft-samples.md`.
//!
//! Native only: on wasm32 the crate is empty (there are no processes to start).

#![cfg(not(target_arch = "wasm32"))]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

pub mod probe;
pub mod samples;
pub mod worker;

// D00-04 / D04-01..D04-08: the confined real worker subprocess and the coordinator.
pub mod binding;
pub mod coord;
pub mod d04;
pub mod fcexport;
pub mod fcstate;
pub mod fcverify;
pub mod joint;
pub mod mapping;
pub mod master;
pub mod process;
pub mod safety;
pub mod sha256;
pub mod timeline;
pub mod wire;
pub mod worker_main;
